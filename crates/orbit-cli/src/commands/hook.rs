//! Ingest hook telemetry without changing the task revision or emitting normal CLI output.
use crate::cli::{Cli, HookCommands, HookReport};
use orbit_core::{
    OrbitError,
    common::sanitize_line,
    root::resolve_root,
    v5::{
        acp_events::now_epoch_ms,
        evaluate_pid_liveness,
        schema::LivenessState,
        seat_status::{SeatRuntimeState, SeatRuntimeStatus, SeatStatusSource, upsert_seat_status},
        sessions::{SessionRecord, list_sessions, refresh_seat_runtime, should_preserve_pane_pid},
    },
};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Read, Seek, Write},
    path::{Path, PathBuf},
};

fn canonical(h: &str) -> String {
    orbit_core::v5::acp_catalog::canonicalize_harness_id(h)
        .unwrap_or_else(|| h.trim().to_ascii_lowercase())
}

fn field<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key)?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn normalize<'a>(args: &'a HookReport, data: &'a Value) -> Option<(SeatRuntimeState, &'a str)> {
    use SeatRuntimeState::*;
    let native = field(data, "hook_event_name")
        .or_else(|| field(data, "hookEventName"))
        .or_else(|| field(data, "event"));
    let subagent = |s: &str| matches!(s, "SubagentStop" | "SubagentStart");
    if field(data, "agent_id").is_some()
        || native.is_some_and(subagent)
        || args.event.as_deref().is_some_and(subagent)
    {
        return None;
    }
    let event = args.event.as_deref().or(native).unwrap_or("");
    let state = args.state.as_deref().or_else(|| field(data, "state"));
    let (default, name) = match event {
        "SessionStart" if field(data, "source") == Some("compact") => (Idle, "compact"),
        "SessionStart" => (Idle, "session_start"),
        "PreCompact" | "session_before_compact" | "compact" => (Working, "compact"),
        "PostCompact" | "session.compacted" => (Idle, "post_compact"),
        "session_compact" if state == Some("working") => (Working, event),
        "session_compact" => (Idle, "compact"),
        "session_compact_failed" => (Working, "compact_failed"),
        "wake_ack" | "heartbeat" | "turn_start" | "tool_execution_start" => (Working, event),
        "SessionEnd" | "session_shutdown" | "exited" => (Idle, "session_end"),
        "Stop" | "StopFailure" | "Interrupt" | "agent_end" => (Idle, "stop"),
        "PreInvocation" | "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "agent_start"
        | "working" => (Working, event),
        "Notification" => match field(data, "notification_type").or_else(|| field(data, "type")) {
            Some("permission_prompt" | "elicitation_dialog") => (Blocked, event),
            Some("idle_prompt") => (Idle, event),
            None if canonical(&args.harness) == "claude-code" => (Blocked, event),
            Some(_) | None => return None,
        },
        "PermissionRequest" | "Elicitation" | "blocked" => (Blocked, event),
        "idle" => (Idle, event),
        _ if matches!(state, Some("idle" | "blocked" | "working" | "exited")) => {
            (Idle, if event.is_empty() { state? } else { event })
        }
        _ => return None,
    };
    let state = match state {
        Some("exited") => return Some((Idle, "session_end")),
        Some("working") => Working,
        Some("blocked") => Blocked,
        Some("idle") => Idle,
        _ => default,
    };
    Some((state, args.last_event.as_deref().unwrap_or(name)))
}

fn push_handle_variants(result: &mut Vec<String>, raw: &str) {
    let mut push = |val: String| {
        if !val.is_empty() && !result.contains(&val) {
            result.push(val);
        }
    };
    if let Some(rest) = raw.strip_prefix("termd://") {
        push(raw.to_owned());
        if !rest.is_empty() {
            push(rest.to_owned());
        }
    } else if let Some(rest) = raw.strip_prefix("rex://") {
        push(raw.to_owned());
        push(rest.to_owned());
    } else if raw.starts_with("block:") {
        push(format!("rex://{raw}"));
        push(raw.to_owned());
    } else if let Some(rest) = raw.strip_prefix("herdr://") {
        push(raw.to_owned());
        if let Some((_, pane)) = rest.split_once('/')
            && !pane.is_empty()
        {
            push(format!("herdr://{pane}"));
        }
    } else {
        push(raw.to_owned());
    }
}

fn handles(explicit: Option<&str>, get: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut result = Vec::new();
    if let Some(h) = explicit {
        push_handle_variants(&mut result, h);
        // When an explicit `termd://` handle is supplied, never mix in outer mux env vars.
        if h.trim().starts_with("termd://") {
            return result;
        }
    }
    // `ORBIT_TERMD_TERM_ID` short-circuits inherited outer-mux env vars so launching `termd`
    // from inside tmux/Herdr/Rex never triggers `SelectOutcome::Ambiguous`.
    if let Some(t) = get("ORBIT_TERMD_TERM_ID") {
        let prefixed = if t.starts_with("termd://") {
            t
        } else {
            format!("termd://{t}")
        };
        result.clear();
        push_handle_variants(&mut result, &prefixed);
        return result;
    }
    if let Some(p) = get("TMUX_PANE") {
        push_handle_variants(&mut result, &p);
    }
    if let Some(p) = get("REX_BLOCK") {
        let prefixed = if p.starts_with("rex://") {
            p
        } else {
            format!("rex://{p}")
        };
        push_handle_variants(&mut result, &prefixed);
    }
    if let Some(p) = get("HERDR_PANE_ID") {
        if let Some(s) = get("HERDR_SESSION") {
            push_handle_variants(&mut result, &format!("herdr://{s}/{p}"));
        }
        push_handle_variants(&mut result, &format!("herdr://{p}"));
    }
    result
}

type AgentSessions = HashMap<(String, String, String), String>;

enum SelectOutcome<'a> {
    Matched(&'a SessionRecord),
    NoMatch,
    Ambiguous,
}

const DROP_LOG: &str = ".orbit/daemon/hook-drops.log";

fn append_drop(path: &Path, line: &str) -> io::Result<()> {
    use std::fs::OpenOptions;
    const LIMIT: u64 = 64 * 1024;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    if !file.metadata()?.is_file() || file.try_lock().is_err() {
        return Ok(());
    }
    if file
        .seek(io::SeekFrom::End(0))?
        .saturating_add(line.len() as u64)
        > LIMIT
    {
        file.set_len(0)?;
        file.rewind()?;
    }
    file.write_all(line.as_bytes())
}

#[allow(clippy::too_many_arguments)]
fn log_drop(
    root: Option<&Path>,
    reason: &str,
    harness: &str,
    event: &str,
    handles: &[String],
    agent: Option<&str>,
    pid: Option<u32>,
    cwd: &Path,
) {
    let line = format!(
        "{} reason={} harness={} event={} handles={} agent_session_id={} pid={} cwd={}\n",
        now_epoch_ms(),
        reason,
        sanitize_line(harness, 64),
        sanitize_line(event, 96),
        sanitize_line(&handles.join(","), 256),
        sanitize_line(agent.unwrap_or("-"), 128),
        pid.map_or_else(|| "-".into(), |p| p.to_string()),
        sanitize_line(&cwd.to_string_lossy(), 384)
    );
    if let Some(root) = root
        && let Ok(path) = orbit_core::root::safe_relative_path(root, DROP_LOG, true)
    {
        let _ = append_drop(&path, &line);
    }
    if let Some(path) = std::env::var_os("ORBIT_HOOK_DEBUG_LOG").filter(|p| !p.is_empty()) {
        let _ = append_drop(Path::new(&path), &line);
    }
}

#[allow(clippy::too_many_arguments)]
fn select<'a>(
    sessions: &'a [SessionRecord],
    known: &AgentSessions,
    harness: &str,
    handles: &[String],
    agent: Option<&str>,
    pid: Option<u32>,
    cwd: &Path,
    allow_exited: bool,
) -> SelectOutcome<'a> {
    let cwd = cwd.canonicalize().ok();
    let target_harness = canonical(harness);
    // When the hook identifies a native `termd://` session, require an exact handle match
    // (rank 4) only: never fall back to agent/PID/cwd ranking and hijack an outer mux seat
    // during startup before bind or after unbind.
    let native_termd_only = handles.iter().any(|h| h.starts_with("termd://"));
    // Keep ties ambiguous until a strictly stronger identifier resolves them.
    // Prefer Live seats over Exited seats at the same rank so a stale Exited seat on
    // another active task sharing the same pane handle cannot shadow a Live seat.
    let mut best: (u8, bool) = (0, false);
    let mut found = None;
    for s in sessions {
        let harness_matches =
            s.harness.as_deref().map(canonical).as_deref() == Some(target_harness.as_str());
        let harness_conflicts = s
            .harness
            .as_deref()
            .is_some_and(|h| canonical(h) != target_harness);
        if harness_conflicts {
            continue;
        }
        let exited = s.liveness == LivenessState::Exited;
        if exited && !allow_exited {
            continue;
        }
        // A hook from a known terminal pane must never hijack a seat bound to a different pane.
        let handle_conflicts = !handles.is_empty()
            && s.handle
                .as_deref()
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .is_some_and(|h| !handles.iter().any(|cand| cand == h));
        if handle_conflicts {
            continue;
        }
        let known_agent = known
            .get(&(s.task_id.clone(), s.seat_key(), s.session_id.clone()))
            .map(String::as_str);
        let agent_conflicts = agent.is_some()
            && (s
                .acp_session_id
                .as_deref()
                .is_some_and(|id| Some(id) != agent)
                || known_agent.is_some_and(|id| Some(id) != agent));
        let pid_conflicts = pid.is_some()
            && s.pid.is_some()
            && s.pid != pid
            && evaluate_pid_liveness(s.pid, s.host.as_deref()) == LivenessState::Live
            && !should_preserve_pane_pid(s.pid, pid, s.host.as_deref());
        let rank: u8 = if s.handle.as_ref().is_some_and(|h| handles.contains(h)) {
            4
        } else if native_termd_only {
            continue;
        } else if agent.is_some() && (s.acp_session_id.as_deref() == agent || known_agent == agent)
        {
            3
        } else if !exited && pid.is_some() && s.pid == pid {
            2
        } else if !exited
            && !agent_conflicts
            && !pid_conflicts
            && harness_matches
            && s.liveness == LivenessState::Live
            && cwd.is_some()
            && s.cwd
                .as_ref()
                .and_then(|c| Path::new(c).canonicalize().ok())
                == cwd
        {
            1
        } else {
            continue;
        };
        let score = (rank, !exited);
        if score > best {
            best = score;
            found = Some(s)
        } else if score == best {
            found = None
        }
    }
    match found {
        Some(seat) => SelectOutcome::Matched(seat),
        None if best.0 > 0 => SelectOutcome::Ambiguous,
        None => SelectOutcome::NoMatch,
    }
}

fn report(
    root: Option<&Path>,
    args: &HookReport,
    data: &Value,
    handles: &[String],
) -> Result<(), OrbitError> {
    let Some((state, event)) = normalize(args, data) else {
        return Ok(());
    };
    let Some(cwd) = args
        .cwd
        .clone()
        .or_else(|| field(data, "cwd").map(PathBuf::from))
        .or_else(|| {
            data.get("workspacePaths")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| std::env::current_dir().ok())
    else {
        return Ok(());
    };
    let agent = args
        .agent_session_id
        .as_deref()
        .or_else(|| field(data, "conversationId"))
        .or_else(|| field(data, "session_id"));
    let pid = args
        .pid
        .or_else(|| data["pid"].as_u64().and_then(|p| p.try_into().ok()));
    let Ok(root) = resolve_root(root, Some(&cwd)) else {
        log_drop(
            None,
            "no_root",
            &args.harness,
            event,
            handles,
            agent,
            pid,
            &cwd,
        );
        return Ok(());
    };
    let active_tasks: std::collections::HashSet<String> =
        orbit_core::storage::JsonlDirStorage::open(&root, orbit_core::storage::OpenMode::ReadOnly)
            .ok()
            .and_then(|ro| orbit_core::storage::Storage::list_tasks(&ro, false).ok())
            .map(|tasks| {
                tasks
                    .into_iter()
                    .filter(|t| !t.state.is_terminal())
                    .map(|t| t.task_id)
                    .collect()
            })
            .unwrap_or_default();
    let sessions: Vec<SessionRecord> = list_sessions(&root, None)?
        .into_iter()
        .filter(|s| active_tasks.is_empty() || active_tasks.contains(&s.task_id))
        .collect();
    let allow_exited = event != "session_end";
    let mut known = AgentSessions::new();
    if agent.is_some() {
        for s in &sessions {
            if let Ok(Some(status)) =
                orbit_core::v5::seat_status::read_seat_status(&root, &s.task_id, &s.seat_key())
                && status.session_id == s.session_id
                && let Some(id) = status.agent_session_id
            {
                known.insert((s.task_id.clone(), s.seat_key(), s.session_id.clone()), id);
            }
        }
    }
    let seat = match select(
        &sessions,
        &known,
        &args.harness,
        handles,
        agent,
        pid,
        &cwd,
        allow_exited,
    ) {
        SelectOutcome::Matched(seat) => seat,
        outcome => {
            let reason = if matches!(outcome, SelectOutcome::Ambiguous) {
                "ambiguous_seat"
            } else {
                "no_matching_seat"
            };
            log_drop(
                Some(&root),
                reason,
                &args.harness,
                event,
                handles,
                agent,
                pid,
                &cwd,
            );
            return Ok(());
        }
    };
    // Generation-pinned seats (`seat.termd_generation = Some(expected_gen)`) fail closed
    // whenever the reported generation is missing, malformed, or mismatched; legacy unpinned
    // seats (`None`) keep existing behavior.
    if let Some(expected_gen) = seat.termd_generation {
        let reported_generation = args.generation.or_else(|| {
            std::env::var("ORBIT_TERMD_GENERATION")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
        });
        if reported_generation != Some(expected_gen) {
            log_drop(
                Some(&root),
                "generation_mismatch",
                &args.harness,
                event,
                handles,
                agent,
                pid,
                &cwd,
            );
            return Ok(());
        }
    }
    let canonical_harness = canonical(&args.harness);
    let cwd_str = cwd.to_str().filter(|s| !s.trim().is_empty());
    let effective_pid = if should_preserve_pane_pid(seat.pid, pid, seat.host.as_deref()) {
        seat.pid
    } else {
        pid
    };
    let pid_changed = effective_pid.is_some()
        && effective_pid != seat.pid
        && evaluate_pid_liveness(effective_pid, seat.host.as_deref()) == LivenessState::Live;
    let runtime_updated = if allow_exited
        && (pid_changed
            || cwd_str.is_some_and(|s| Some(s) != seat.cwd.as_deref())
            || seat.liveness == LivenessState::Exited
            || seat.harness.is_none())
    {
        refresh_seat_runtime(
            &root,
            &seat.task_id,
            &seat.seat_key(),
            &seat.session_id,
            effective_pid,
            cwd_str,
            Some(&canonical_harness),
            2.0,
        )
        .unwrap_or(false)
    } else {
        false
    };
    if matches!(
        event,
        "PreToolUse" | "PostToolUse" | "heartbeat" | "turn_start" | "tool_execution_start"
    ) && state == SeatRuntimeState::Working
        && !runtime_updated
    {
        let interval = std::env::var("ORBIT_HOOK_HEARTBEAT_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(12)
            .saturating_mul(1000);
        if let Ok(Some(old)) =
            orbit_core::v5::seat_status::read_seat_status(&root, &seat.task_id, &seat.seat_key())
            && old.session_id == seat.session_id
            && old.source == SeatStatusSource::Hook
            && old.state == SeatRuntimeState::Working
            && old.last_event != "compact"
            && now_epoch_ms().saturating_sub(old.updated_at_ms) < interval
        {
            return Ok(());
        }
    }
    let mut status = SeatRuntimeStatus::new(seat, state, SeatStatusSource::Hook, now_epoch_ms());
    if status.harness.is_empty() {
        status.harness = canonical_harness;
    }
    status.last_event = sanitize_line(event, 96);
    status.detail = sanitize_line(
        args.detail
            .as_deref()
            .or_else(|| field(data, "detail"))
            .unwrap_or_default(),
        512,
    );
    status.agent_session_id = agent.map(str::to_owned).or(status.agent_session_id);
    // Keep only hook-reported agent PIDs here so upsert preserves an earlier agent PID
    // instead of overwriting it with the multiplexer shell PID from `sessions.json`.
    status.pid = effective_pid;
    upsert_seat_status(&root, status)?;
    Ok(())
}

fn is_session_start_event(args: &HookReport, data: &Value) -> bool {
    let native = field(data, "hook_event_name")
        .or_else(|| field(data, "hookEventName"))
        .or_else(|| field(data, "event"));
    let event = args.event.as_deref().or(native).unwrap_or("");
    event == "SessionStart"
}

fn is_safe_token(raw: &str, allow_colon: bool) -> bool {
    !raw.is_empty()
        && raw.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') || (allow_colon && b == b':')
        })
}

fn bound_seat_context_message(
    resolved_root: Option<&Path>,
    get: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let root = resolved_root?;
    let raw_task = get("ORBIT_TASK_ID")?;
    let task_id = sanitize_line(&raw_task, 96);
    if !is_safe_token(&task_id, false) {
        return None;
    }
    // Verify the task actually exists in the current coordination root so inherited outer
    // env vars never leak a task binding into an unrelated repository.
    if !root
        .join(".orbit/tasks")
        .join(&task_id)
        .join("state.md")
        .is_file()
    {
        return None;
    }
    let raw_seat = get("ORBIT_SEAT_KEY").or_else(|| get("ORBIT_ROLE"))?;
    let seat_key = sanitize_line(&raw_seat, 64);
    if !is_safe_token(&seat_key, true) {
        return None;
    }
    let session_part = get("ORBIT_SESSION_ID")
        .map(|s| sanitize_line(&s, 96))
        .filter(|s| !s.is_empty() && !s.contains(".."))
        .map(|s| format!(" session={s}"))
        .unwrap_or_default();
    Some(format!(
        "[Orbit bound seat: task={task_id} role={seat_key}{session_part}] Already bound by Orbit; for task work read .orbit/tasks/{task_id}/state.md directly without asking which task or role to bind."
    ))
}

fn session_start_hook_stdout(
    harness: &str,
    resolved_root: Option<&Path>,
    args: &HookReport,
    data: &Value,
    get: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let canonical_harness = canonical(harness);
    let ctx_msg = if is_session_start_event(args, data) && field(data, "agent_id").is_none() {
        bound_seat_context_message(resolved_root, get)
    } else {
        None
    };
    match canonical_harness.as_str() {
        "antigravity" => {
            if let Some(msg) = ctx_msg {
                let payload = serde_json::json!({
                    "injectSteps": [{
                        "systemMessage": {
                            "systemMessage": msg
                        }
                    }]
                });
                Some(payload.to_string())
            } else {
                Some("{}".to_string())
            }
        }
        "claude-code" | "codex" => ctx_msg.map(|msg| {
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": msg
                }
            })
            .to_string()
        }),
        _ => None,
    }
}

pub(crate) fn dispatch(
    cli: &Cli,
    HookCommands::Report(args): HookCommands,
) -> Result<i32, OrbitError> {
    let stdin = io::stdin();
    let data = if !args.no_stdin && !stdin.is_terminal() {
        serde_json::from_reader(stdin.lock().take(4 * 1024 * 1024)).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let env_get = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
    let targets = handles(args.handle.as_deref(), env_get);
    let result = report(cli.root.as_deref(), &args, &data, &targets);
    let cwd = args
        .cwd
        .clone()
        .or_else(|| field(&data, "cwd").map(PathBuf::from))
        .or_else(|| std::env::current_dir().ok());
    let resolved_root = resolve_root(cli.root.as_deref(), cwd.as_deref()).ok();
    let stdout_line = session_start_hook_stdout(
        &args.harness,
        resolved_root.as_deref(),
        &args,
        &data,
        env_get,
    );
    if canonical(&args.harness) == "antigravity" {
        println!("{}", stdout_line.as_deref().unwrap_or("{}"));
        return Ok(0);
    }
    if let Some(line) = stdout_line {
        println!("{line}");
    }
    result?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::{
        storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage},
        v5::{
            seat_status::{
                LiveDeferralState, list_seat_statuses, read_seat_status, write_seat_status,
            },
            sessions::{BindRoleRequest, TransportKind, bind_role},
        },
    };
    use serde_json::json;

    fn args(h: &str) -> HookReport {
        HookReport {
            harness: h.to_string(),
            event: None,
            state: None,
            last_event: None,
            detail: None,
            pid: None,
            agent_session_id: None,
            cwd: None,
            handle: None,
            generation: None,
            no_stdin: false,
        }
    }

    #[test]
    fn native_events() {
        use SeatRuntimeState::*;
        for (h, data, expected) in [
            (
                "agy",
                json!({"hookEventName":"PreInvocation"}),
                (Working, "PreInvocation"),
            ),
            (
                "antigravity",
                json!({"hookEventName":"Stop"}),
                (Idle, "stop"),
            ),
            (
                "pi",
                json!({"event":"session_before_compact"}),
                (Working, "compact"),
            ),
            (
                "pi",
                json!({"event":"session_shutdown"}),
                (Idle, "session_end"),
            ),
            (
                "codex",
                json!({"hook_event_name":"PreCompact"}),
                (Working, "compact"),
            ),
            (
                "codex",
                json!({"hook_event_name":"SessionStart","source":"compact"}),
                (Idle, "compact"),
            ),
            (
                "claude-code",
                json!({"hook_event_name":"PermissionRequest"}),
                (Blocked, "PermissionRequest"),
            ),
            (
                "claude-code",
                json!({"hook_event_name":"SessionEnd"}),
                (Idle, "session_end"),
            ),
            (
                "opencode",
                json!({"event":"session.compacted"}),
                (Idle, "post_compact"),
            ),
            (
                "pi",
                json!({"event":"session_compact","state":"working"}),
                (Working, "session_compact"),
            ),
            (
                "pi",
                json!({"event":"session_compact","state":"idle"}),
                (Idle, "compact"),
            ),
            (
                "pi",
                json!({"event":"session_compact_failed","state":"idle"}),
                (Idle, "compact_failed"),
            ),
        ] {
            assert_eq!(normalize(&args(h), &data), Some(expected));
        }
    }

    #[test]
    fn route_same_cwd_and_ack_only_primary_agent() {
        let dir = std::env::temp_dir().join(format!(
            "orbit-hook-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("hooks", "test", "planner/p"))
            .unwrap();
        let mut args = args("claude-code");
        args.cwd = Some(root.clone());
        let targets = [
            ("TMUX_PANE", "%1", "%1", TransportKind::TmuxPane),
            (
                "REX_BLOCK",
                "block:test",
                "rex://block:test",
                TransportKind::RexBlock,
            ),
            (
                "HERDR_PANE_ID",
                "pane",
                "herdr://s/pane",
                TransportKind::HerdrPane,
            ),
        ];
        for (i, (_, _, handle, transport)) in targets.iter().enumerate() {
            bind_role(
                &root,
                BindRoleRequest {
                    task_id: "hooks".into(),
                    role: format!("executor:s{i}"),
                    session_id: format!("executor/e{i}"),
                    harness: Some(args.harness.clone()),
                    transport: *transport,
                    handle: Some(handle.to_string()),
                    acp_session_id: None,
                    cwd: Some(root.display().to_string()),
                    model: None,
                    thinking: None,
                    host: None,
                    pid: None,
                    replace: false,
                    liveness_override: Some(LivenessState::Live),
                },
                2.0,
            )
            .unwrap();
        }
        let revision = db.get_task("hooks").unwrap().board_revision;
        let send = |payload: Value, h: &[String]| report(Some(&root), &args, &payload, h).unwrap();
        let start = json!({"hook_event_name":"UserPromptSubmit","session_id":"native"});
        send(start.clone(), &[]);
        assert!(list_seat_statuses(&root, "hooks").unwrap().is_empty());
        for (i, (key, value, _, _)) in targets.iter().enumerate() {
            let h = handles(None, |k| {
                if k == *key {
                    Some(value.to_string())
                } else if k == "HERDR_SESSION" {
                    Some("s".into())
                } else {
                    None
                }
            });
            let read = || {
                read_seat_status(&root, "hooks", &format!("executor:s{i}"))
                    .unwrap()
                    .unwrap()
            };
            send(json!({"hook_event_name":"Stop"}), &h);
            let mut status = read();
            assert_eq!(status.state, SeatRuntimeState::Idle);
            assert_eq!(list_seat_statuses(&root, "hooks").unwrap().len(), i + 1);
            status.pending_ack_ticket_id = Some("t".into());
            status.delivered_at_ms = Some(10);
            status.unacked = true;
            status.deferred = Some(LiveDeferralState {
                ticket_id: "next".into(),
                reason: "busy".into(),
                detail: String::new(),
                deferred_since_ms: 1,
                next_retry_at_ms: 2,
                consecutive_defers: 1,
            });
            write_seat_status(&root, &status).unwrap();
            send(
                json!({"hook_event_name":"UserPromptSubmit","agent_id":"sub"}),
                &h,
            );
            send(
                json!({"hook_event_name":"SubagentStop","state":"working"}),
                &h,
            );
            assert_eq!(read(), status);
            send(start.clone(), &h);
            let updated = read();
            assert_eq!(updated.agent_session_id.as_deref(), Some("native"));
            assert_eq!(updated.state, SeatRuntimeState::Working);
            assert_eq!(updated.acked_ticket_id, status.pending_ack_ticket_id);
            assert!(updated.pending_ack_ticket_id.is_none() && !updated.unacked);
            assert_eq!(updated.delivered_at_ms, status.delivered_at_ms);
            assert_eq!(updated.deferred, status.deferred);
        }
        // A different harness has no eligible seats even when cwd matches.
        let mut unmatched = self::args("codex");
        unmatched.cwd = Some(root.clone());
        report(Some(&root), &unmatched, &start, &[]).unwrap();
        let log = root.join(DROP_LOG);
        assert!(
            std::fs::read_to_string(&log)
                .unwrap()
                .contains("reason=no_matching_seat")
        );
        std::fs::write(&log, vec![b'x'; 64 * 1024]).unwrap();
        send(start.clone(), &[]);
        let diagnostic = std::fs::read_to_string(&log).unwrap();
        assert!(diagnostic.len() < 4096 && diagnostic.contains("reason=ambiguous_seat"));
        assert_eq!(diagnostic.lines().count(), 1);
        send(
            json!({"event":"PermissionRequest","session_id":"unique"}),
            &["%1".into()],
        );
        let read = || {
            read_seat_status(&root, "hooks", "executor:s0")
                .unwrap()
                .unwrap()
        };
        assert_eq!(read().state, SeatRuntimeState::Blocked);
        args.cwd = Some(root.join("elsewhere"));
        let route = |data: Value| report(Some(&root), &args, &data, &[]).unwrap();
        route(json!({"event":"PostToolUse","session_id":"unique"}));
        assert_eq!(read().state, SeatRuntimeState::Working);
        for (kind, expected) in [
            ("permission_prompt", SeatRuntimeState::Blocked),
            ("idle_prompt", SeatRuntimeState::Idle),
            ("elicitation_dialog", SeatRuntimeState::Blocked),
        ] {
            route(json!({"event":"Notification","notification_type":kind,"session_id":"unique"}));
            assert_eq!(read().state, expected);
        }
        let before = read();
        route(json!({"event":"Notification","type":"auth_success","session_id":"unique"}));
        assert_eq!(read(), before);
        assert_eq!(
            handles(Some("herdr://sess1/pane2"), |_| None),
            vec!["herdr://sess1/pane2", "herdr://pane2"]
        );
        assert_eq!(
            handles(Some("rex://block:abc"), |_| None),
            vec!["rex://block:abc", "block:abc"]
        );
        assert_eq!(
            handles(Some("%9"), |k| match k {
                "TMUX_PANE" => Some("%9".into()),
                "REX_BLOCK" => Some("block:live".into()),
                _ => None,
            }),
            vec!["%9", "rex://block:live", "block:live"]
        );
        assert_eq!(db.get_task("hooks").unwrap().board_revision, revision);
        // Unbound foreign pane in the exact same cwd must never hijack a bound pane via Rank-1 cwd.
        let mut foreign = self::args("antigravity");
        foreign.cwd = Some(root.clone());
        let bound_seat = orbit_core::v5::sessions::bind_role(
            &root,
            orbit_core::v5::sessions::BindRoleRequest {
                task_id: "hooks".into(),
                role: "planner".into(),
                session_id: "planner/agy-bound".into(),
                harness: Some("antigravity".into()),
                transport: orbit_core::v5::sessions::TransportKind::RexBlock,
                handle: Some("rex://block:bound-pane".into()),
                acp_session_id: None,
                cwd: Some(root.to_string_lossy().into_owned()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            2.0,
        )
        .unwrap();
        let bound_handle = handles(Some("rex://block:bound-pane"), |_| None);
        report(
            Some(&root),
            &foreign,
            &json!({"hookEventName":"Stop","conversationId":"conv-bound"}),
            &bound_handle,
        )
        .unwrap();
        let planner_idle = read_seat_status(&root, "hooks", "planner")
            .unwrap()
            .unwrap();
        assert_eq!(planner_idle.state, SeatRuntimeState::Idle);
        let foreign_handle = handles(Some("rex://block:unbound-pane"), |_| None);
        report(
            Some(&root),
            &foreign,
            &json!({"hookEventName":"PreInvocation","conversationId":"conv-unbound"}),
            &foreign_handle,
        )
        .unwrap();
        assert_eq!(
            read_seat_status(&root, "hooks", "planner")
                .unwrap()
                .unwrap(),
            planner_idle,
            "unbound foreign pane sharing cwd must not hijack bound seat into working"
        );
        // Even without a pane handle, a conflicting conversationId must not hijack via Rank-1 cwd.
        report(
            Some(&root),
            &foreign,
            &json!({"hookEventName":"PreInvocation","conversationId":"conv-unbound"}),
            &[],
        )
        .unwrap();
        assert_eq!(
            read_seat_status(&root, "hooks", "planner")
                .unwrap()
                .unwrap(),
            planner_idle,
            "conflicting agent_session_id must not hijack bound seat via cwd fallback"
        );
        let _ = bound_seat;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn handle_matches_unspecified_harness_and_preserves_agent_pid() {
        let dir = std::env::temp_dir().join(format!(
            "orbit-hook-pid-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("hooks2", "test", "planner/p"))
            .unwrap();
        bind_role(
            &root,
            BindRoleRequest {
                task_id: "hooks2".into(),
                role: "executor".into(),
                session_id: "executor/e0".into(),
                harness: None,
                transport: TransportKind::TmuxPane,
                handle: Some("%99".into()),
                acp_session_id: None,
                cwd: Some(root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()), // live shell PID in sessions.json
                replace: false,
                liveness_override: Some(LivenessState::Live),
            },
            2.0,
        )
        .unwrap();
        let mut a = args("codex");
        a.cwd = Some(root.clone());
        a.pid = Some(4242);
        let h = handles(Some("%99"), |_| None);
        report(
            Some(&root),
            &a,
            &json!({"hook_event_name":"UserPromptSubmit"}),
            &h,
        )
        .unwrap();
        let first = read_seat_status(&root, "hooks2", "executor")
            .unwrap()
            .unwrap();
        assert_eq!(first.harness, "codex");
        assert_eq!(first.pid, Some(4242));
        let snapshot = || {
            read_seat_status(&root, "hooks2", "executor")
                .unwrap()
                .unwrap()
        };
        for name in [
            "PreToolUse",
            "PostToolUse",
            "turn_start",
            "tool_execution_start",
            "heartbeat",
        ] {
            report(Some(&root), &a, &json!({"event":name}), &h).unwrap();
            assert_eq!(snapshot(), first);
        }
        let mut old = first.clone();
        old.updated_at_ms -= 30_000;
        old.state_since_ms = old.updated_at_ms;
        write_seat_status(&root, &old).unwrap();
        let send = |name: &str| report(Some(&root), &a, &json!({"event":name}), &h).unwrap();
        send("PreToolUse");
        assert!(snapshot().updated_at_ms > old.updated_at_ms);
        send("PermissionRequest");
        assert_eq!(snapshot().state, SeatRuntimeState::Blocked);
        send("PostToolUse");
        assert_eq!(snapshot().state, SeatRuntimeState::Working);
        send("PostCompact");
        assert_eq!(snapshot().state, SeatRuntimeState::Working);
        assert_eq!(snapshot().last_event, "compact");
        send("turn_start");
        assert_eq!(snapshot().last_event, "turn_start");
        send("wake_ack");
        assert_eq!(snapshot().last_event, "wake_ack");

        // Follow-up hook without --pid must NOT overwrite agent PID 4242 with shell PID 1000.
        a.pid = None;
        report(Some(&root), &a, &json!({"hook_event_name":"Stop"}), &h).unwrap();
        let second = read_seat_status(&root, "hooks2", "executor")
            .unwrap()
            .unwrap();
        assert_eq!(second.state, SeatRuntimeState::Idle);
        assert_eq!(second.pid, Some(4242));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn antigravity_workspace_paths_fallback_resolves_root_when_cwd_absent() {
        let dir = std::env::temp_dir().join(format!(
            "orbit-hook-agy-ws-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("hooks3", "test", "planner/p"))
            .unwrap();
        bind_role(
            &root,
            BindRoleRequest {
                task_id: "hooks3".into(),
                role: "planner".into(),
                session_id: "planner/agy".into(),
                harness: Some("antigravity".into()),
                transport: TransportKind::RexBlock,
                handle: Some("rex://block:agy1".into()),
                acp_session_id: None,
                cwd: Some(root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: None,
                replace: false,
                liveness_override: Some(LivenessState::Live),
            },
            2.0,
        )
        .unwrap();
        let a = args("antigravity");
        let h = handles(Some("rex://block:agy1"), |_| None);
        report(
            None,
            &a,
            &json!({
                "hookEventName": "PreInvocation",
                "conversationId": "conv-123",
                "workspacePaths": [root.display().to_string()]
            }),
            &h,
        )
        .unwrap();
        let saved = read_seat_status(&root, "hooks3", "planner")
            .unwrap()
            .unwrap();
        assert_eq!(saved.state, SeatRuntimeState::Working);
        assert_eq!(saved.agent_session_id.as_deref(), Some("conv-123"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reopened_agent_in_same_pane_recovers_exited_seat_and_refreshes_pid() {
        let dir = std::env::temp_dir().join(format!(
            "orbit-hook-reopen-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("reopen", "test", "planner/p"))
            .unwrap();
        // Bind seat with a dead PID so list_sessions evaluates liveness == Exited.
        bind_role(
            &root,
            BindRoleRequest {
                task_id: "reopen".into(),
                role: "executor".into(),
                session_id: "executor/pi1".into(),
                harness: Some("pi".into()),
                transport: TransportKind::RexBlock,
                handle: Some("rex://block:reopen-1".into()),
                acp_session_id: None,
                cwd: Some(root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(999_999),
                replace: false,
                liveness_override: Some(LivenessState::Exited),
            },
            2.0,
        )
        .unwrap();
        let rev_before = db.get_task("reopen").unwrap().board_revision;
        assert_eq!(
            list_sessions(&root, Some("reopen")).unwrap()[0].liveness,
            LivenessState::Exited
        );

        let h = handles(Some("rex://block:reopen-1"), |_| None);
        // Clean session_end must NOT revive an exited seat.
        let mut exit_args = args("pi");
        exit_args.cwd = Some(root.clone());
        exit_args.pid = Some(std::process::id());
        report(
            Some(&root),
            &exit_args,
            &json!({"hook_event_name": "session_shutdown"}),
            &h,
        )
        .unwrap();
        assert_eq!(
            list_sessions(&root, Some("reopen")).unwrap()[0].liveness,
            LivenessState::Exited
        );

        // Reopening Pi in the exact same Rex block fires SessionStart with the new live PID.
        let mut reopen_args = args("pi");
        reopen_args.cwd = Some(root.clone());
        reopen_args.pid = Some(std::process::id());
        report(
            Some(&root),
            &reopen_args,
            &json!({"hook_event_name": "SessionStart"}),
            &h,
        )
        .unwrap();

        let refreshed = &list_sessions(&root, Some("reopen")).unwrap()[0];
        assert_eq!(refreshed.liveness, LivenessState::Live);
        assert_eq!(refreshed.pid, Some(std::process::id()));
        let saved = read_seat_status(&root, "reopen", "executor")
            .unwrap()
            .unwrap();
        assert_eq!(saved.state, SeatRuntimeState::Idle);
        assert_eq!(saved.last_event, "session_start");
        assert_eq!(saved.pid, Some(std::process::id()));
        #[cfg(unix)]
        {
            use std::process::{Command, Stdio};
            let mut shell = Command::new("/bin/sh")
                .args(["-c", "read input"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            let new_dir = root.join("worktree");
            std::fs::create_dir(&new_dir).unwrap();
            report(
                Some(&root),
                &reopen_args,
                &json!({"event":"agent_start"}),
                &h,
            )
            .unwrap();
            refresh_seat_runtime(
                &root,
                "reopen",
                "executor",
                "executor/pi1",
                Some(shell.id()),
                None,
                None,
                2.0,
            )
            .unwrap();
            assert_eq!(
                list_sessions(&root, Some("reopen")).unwrap()[0].pid,
                Some(shell.id())
            );
            reopen_args.cwd = Some(new_dir.clone());
            report(
                Some(&root),
                &reopen_args,
                &json!({"event":"PreToolUse"}),
                &h,
            )
            .unwrap();
            let updated = list_sessions(&root, Some("reopen")).unwrap().remove(0);
            assert_eq!(updated.pid, Some(std::process::id()));
            assert_eq!(updated.cwd.as_deref(), new_dir.to_str());
            exit_args.pid = Some(shell.id());
            report(
                Some(&root),
                &exit_args,
                &json!({"event":"session_shutdown"}),
                &h,
            )
            .unwrap();
            assert_eq!(list_sessions(&root, Some("reopen")).unwrap()[0], updated);
            drop(shell.stdin.take());
            shell.wait().unwrap();
        }
        assert_eq!(
            db.get_task("reopen").unwrap().board_revision,
            rev_before,
            "in-place PID recovery must not churn board_revision"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn live_seat_beats_exited_seat_sharing_same_pane_handle_on_other_task() {
        let dir = std::env::temp_dir().join(format!(
            "orbit-hook-live-over-exited-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("old_task", "old", "planner/p"))
            .unwrap();
        db.create_task(CreateTaskRequest::simple("new_task", "new", "planner/p"))
            .unwrap();
        let shared_handle = "rex://block:shared-pane-1";
        bind_role(
            &root,
            BindRoleRequest {
                task_id: "old_task".into(),
                role: "executor".into(),
                session_id: "executor/old".into(),
                harness: Some("pi".into()),
                transport: TransportKind::RexBlock,
                handle: Some(shared_handle.into()),
                acp_session_id: None,
                cwd: Some(root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(999_999),
                replace: false,
                liveness_override: Some(LivenessState::Exited),
            },
            2.0,
        )
        .unwrap();
        bind_role(
            &root,
            BindRoleRequest {
                task_id: "new_task".into(),
                role: "executor".into(),
                session_id: "executor/new".into(),
                harness: Some("pi".into()),
                transport: TransportKind::RexBlock,
                handle: Some(shared_handle.into()),
                acp_session_id: None,
                cwd: Some(root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: false,
                liveness_override: Some(LivenessState::Live),
            },
            2.0,
        )
        .unwrap();

        let h = handles(Some(shared_handle), |_| None);
        let mut a = args("pi");
        a.cwd = Some(root.clone());
        a.pid = Some(std::process::id());
        report(
            Some(&root),
            &a,
            &json!({"hook_event_name": "agent_start"}),
            &h,
        )
        .unwrap();

        assert!(
            read_seat_status(&root, "old_task", "executor")
                .unwrap()
                .is_none(),
            "stale exited seat on old_task must not shadow live seat"
        );
        let saved = read_seat_status(&root, "new_task", "executor")
            .unwrap()
            .unwrap();
        assert_eq!(saved.state, SeatRuntimeState::Working);
        assert_eq!(saved.session_id, "executor/new");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn session_start_injects_bound_seat_context_per_harness_and_validates_root() {
        let root = std::env::temp_dir().join(format!(
            "orbit-hook-ctx-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let task_dir = root.join(".orbit/tasks/demo_task");
        std::fs::create_dir_all(&task_dir).unwrap();
        std::fs::write(task_dir.join("state.md"), "# Task: demo_task\n").unwrap();

        let bound_env = |key: &str| match key {
            "ORBIT_TASK_ID" => Some("demo_task".to_string()),
            "ORBIT_SEAT_KEY" => Some("executor:2".to_string()),
            "ORBIT_SESSION_ID" => Some("executor/abc123".to_string()),
            _ => None,
        };
        let ss = json!({"hook_event_name": "SessionStart"});

        // Antigravity: strict protojson `injectSteps[].systemMessage.systemMessage`
        let agy_out = session_start_hook_stdout(
            "antigravity",
            Some(&root),
            &args("antigravity"),
            &ss,
            bound_env,
        )
        .expect("antigravity stdout");
        let agy_json: Value = serde_json::from_str(&agy_out).unwrap();
        let agy_msg = agy_json["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .expect("antigravity systemMessage");
        assert!(agy_msg.contains("task=demo_task"));
        assert!(agy_msg.contains("role=executor:2"));
        assert!(agy_msg.contains("session=executor/abc123"));

        // Claude Code & Codex: `hookSpecificOutput.additionalContext`
        for h in ["claude-code", "codex"] {
            let out = session_start_hook_stdout(h, Some(&root), &args(h), &ss, bound_env)
                .expect("hookSpecificOutput stdout");
            let v: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
            let ctx = v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .expect("additionalContext");
            assert!(ctx.contains("task=demo_task role=executor:2"));
        }

        // Pi & OpenCode stay silent on CLI stdout (their extensions/plugins inject directly).
        assert!(
            session_start_hook_stdout("pi", Some(&root), &args("pi"), &ss, bound_env).is_none()
        );
        assert!(
            session_start_hook_stdout("opencode", Some(&root), &args("opencode"), &ss, bound_env)
                .is_none()
        );

        // Non-SessionStart, subagent, missing task in root, and unsafe task_id stay silent / `{}`.
        let tool_ev = json!({"hook_event_name": "PreToolUse"});
        assert_eq!(
            session_start_hook_stdout(
                "antigravity",
                Some(&root),
                &args("antigravity"),
                &tool_ev,
                bound_env
            )
            .as_deref(),
            Some("{}")
        );
        assert!(
            session_start_hook_stdout("codex", Some(&root), &args("codex"), &tool_ev, bound_env)
                .is_none()
        );
        let sub_ev = json!({"hook_event_name": "SessionStart", "agent_id": "sub1"});
        assert!(
            session_start_hook_stdout("codex", Some(&root), &args("codex"), &sub_ev, bound_env)
                .is_none()
        );
        let wrong_task_env = |key: &str| match key {
            "ORBIT_TASK_ID" => Some("other_repo_task".to_string()),
            "ORBIT_SEAT_KEY" => Some("planner".to_string()),
            _ => None,
        };
        assert!(
            session_start_hook_stdout("codex", Some(&root), &args("codex"), &ss, wrong_task_env)
                .is_none(),
            "inherited task_id missing from current root must not leak across repos"
        );
        let bad_task_env = |key: &str| match key {
            "ORBIT_TASK_ID" => Some("../escape".to_string()),
            "ORBIT_SEAT_KEY" => Some("planner".to_string()),
            _ => None,
        };
        assert!(
            session_start_hook_stdout("codex", Some(&root), &args("codex"), &ss, bad_task_env)
                .is_none()
        );

        let _ = std::fs::remove_dir_all(root);
    }
}
