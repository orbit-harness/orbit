//! Ingest hook telemetry without changing the task revision or emitting normal CLI output.
use crate::cli::{Cli, HookCommands, HookContext, HookReport};
use orbit_core::{
    OrbitError,
    common::{is_valid_session, is_valid_task_id, sanitize_line},
    root::resolve_root,
    v5::{
        acp_events::now_epoch_ms,
        evaluate_pid_liveness,
        roles::SeatKey,
        schema::LivenessState,
        seat_status::{SeatRuntimeState, SeatRuntimeStatus, SeatStatusSource, upsert_seat_status},
        sessions::{
            SessionRecord, TransportKind, is_shared_agent_daemon_pid, list_sessions,
            refresh_seat_runtime, should_preserve_pane_pid,
        },
    },
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{self, IsTerminal, Read, Seek, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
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

fn is_inherited_pane_env(key: &str) -> bool {
    matches!(
        key,
        "ORBIT_TERMD_TERM_ID"
            | "ORBIT_TERMD_GENERATION"
            | "ORBIT_TASK_ID"
            | "ORBIT_SEAT_KEY"
            | "ORBIT_ROLE"
            | "ORBIT_SESSION_ID"
            | "TMUX_PANE"
            | "REX_BLOCK"
            | "HERDR_PANE_ID"
            | "HERDR_SESSION"
    )
}

fn resolve_handles(
    explicit: Option<&str>,
    shared_daemon: bool,
    get: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    if shared_daemon {
        let mut result = Vec::new();
        if let Some(h) = explicit {
            push_handle_variants(&mut result, h);
        }
        return result;
    }
    handles(explicit, get)
}

type AgentSessions = HashMap<(String, String, String), String>;

enum SelectOutcome<'a> {
    Matched { seat: &'a SessionRecord, rank: u8 },
    NoMatch,
    Ambiguous,
}

const SPAWN_BIND_RETRY_BUDGET: Duration = Duration::from_millis(600);
const SPAWN_BIND_RETRY_STEP: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, PartialEq, Eq)]
struct VerifiedBoundSeat {
    task_id: String,
    seat_key: String,
    session_id: String,
}

impl VerifiedBoundSeat {
    fn context_message(&self) -> String {
        format!(
            "[Orbit bound seat: task={} role={} session={}] Already bound by Orbit; for task work read .orbit/tasks/{}/state.md directly without asking which task or role to bind.",
            self.task_id, self.seat_key, self.session_id, self.task_id
        )
    }
}

enum LookupOutcome {
    Matched { seat: Box<SessionRecord>, rank: u8 },
    NoMatch,
    Ambiguous,
}

struct SeatLookup {
    root: PathBuf,
    active_tasks: HashSet<String>,
    outcome: LookupOutcome,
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
        Some(seat) => SelectOutcome::Matched { seat, rank: best.0 },
        None if best.0 > 0 => SelectOutcome::Ambiguous,
        None => SelectOutcome::NoMatch,
    }
}

fn resolve_event_cwd(explicit_cwd: Option<&Path>, data: &Value) -> Option<PathBuf> {
    explicit_cwd
        .map(Path::to_path_buf)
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
}

fn reported_termd_generation(
    explicit: Option<u64>,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Option<u64> {
    explicit
        .or_else(|| env_get("ORBIT_TERMD_GENERATION").and_then(|v| v.trim().parse::<u64>().ok()))
}

fn load_active_tasks(root: &Path) -> Option<HashSet<String>> {
    let ro =
        orbit_core::storage::JsonlDirStorage::open(root, orbit_core::storage::OpenMode::ReadOnly)
            .ok()?;
    let tasks = orbit_core::storage::Storage::list_tasks(&ro, false).ok()?;
    Some(
        tasks
            .into_iter()
            .filter(|t| !t.state.is_terminal())
            .map(|t| t.task_id)
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn lookup_seat_once(
    root: &Path,
    active_tasks: &HashSet<String>,
    harness: &str,
    handles: &[String],
    agent: Option<&str>,
    pid: Option<u32>,
    cwd: &Path,
    allow_exited: bool,
) -> Result<LookupOutcome, OrbitError> {
    let sessions: Vec<SessionRecord> = list_sessions(root, None)?
        .into_iter()
        .filter(|s| active_tasks.contains(&s.task_id))
        .collect();
    let mut known = AgentSessions::new();
    if agent.is_some() {
        for s in &sessions {
            if let Ok(Some(status)) =
                orbit_core::v5::seat_status::read_seat_status(root, &s.task_id, &s.seat_key())
                && status.session_id == s.session_id
                && let Some(id) = status.agent_session_id
            {
                known.insert((s.task_id.clone(), s.seat_key(), s.session_id.clone()), id);
            }
        }
    }
    Ok(
        match select(
            &sessions,
            &known,
            harness,
            handles,
            agent,
            pid,
            cwd,
            allow_exited,
        ) {
            SelectOutcome::Matched { seat, rank } => LookupOutcome::Matched {
                seat: Box::new(seat.clone()),
                rank,
            },
            SelectOutcome::Ambiguous => LookupOutcome::Ambiguous,
            SelectOutcome::NoMatch => LookupOutcome::NoMatch,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn lookup_seat(
    cli_root: Option<&Path>,
    cwd: &Path,
    harness: &str,
    handles: &[String],
    agent: Option<&str>,
    pid: Option<u32>,
    allow_exited: bool,
    retry_budget: Duration,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<SeatLookup>, OrbitError> {
    let Ok(root) = resolve_root(cli_root, Some(cwd)) else {
        return Ok(None);
    };
    let active_tasks = load_active_tasks(&root).unwrap_or_default();
    let mut outcome = lookup_seat_once(
        &root,
        &active_tasks,
        harness,
        handles,
        agent,
        pid,
        cwd,
        allow_exited,
    )?;
    // Handle the `spawn-before-bind` window when a freshly spawned native `termd` PTY fires
    // `SessionStart` or queries bound context milliseconds before `bind_seat_with_generation`
    // finishes persisting `sessions.json`. Only retry when the caller carries a `termd://`
    // handle AND `ORBIT_TASK_ID` is an active task in this canonical root.
    let should_retry = matches!(outcome, LookupOutcome::NoMatch)
        && !retry_budget.is_zero()
        && handles.iter().any(|h| h.starts_with("termd://"))
        && env_get("ORBIT_TASK_ID").is_some_and(|task| active_tasks.contains(&task));
    if should_retry {
        let deadline = Instant::now() + retry_budget;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(SPAWN_BIND_RETRY_STEP.min(remaining));
            outcome = lookup_seat_once(
                &root,
                &active_tasks,
                harness,
                handles,
                agent,
                pid,
                cwd,
                allow_exited,
            )?;
            if !matches!(outcome, LookupOutcome::NoMatch) {
                break;
            }
        }
    }
    Ok(Some(SeatLookup {
        root,
        active_tasks,
        outcome,
    }))
}

#[allow(clippy::too_many_arguments)]
fn verify_bound_seat_for_context(
    root: &Path,
    active_tasks: &HashSet<String>,
    seat: &SessionRecord,
    rank: u8,
    explicit_generation: Option<u64>,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Option<VerifiedBoundSeat> {
    // Require strong seat identity (exact handle=4, agent_session_id=3, or live pid=2);
    // never assert bound-seat identity from a weak cwd-only fallback (rank 1).
    if rank < 2 {
        return None;
    }
    if !is_valid_task_id(&seat.task_id) || !active_tasks.contains(&seat.task_id) {
        return None;
    }
    if !root
        .join(".orbit/tasks")
        .join(&seat.task_id)
        .join("state.md")
        .is_file()
    {
        return None;
    }
    let seat_key = seat.seat_key();
    if SeatKey::parse(&seat_key).is_err() || !is_valid_session(&seat.session_id) {
        return None;
    }
    if seat.liveness != LivenessState::Live {
        return None;
    }
    if let Some(expected_gen) = seat.termd_generation
        && reported_termd_generation(explicit_generation, env_get) != Some(expected_gen)
    {
        return None;
    }
    if let Some(env_task) = env_get("ORBIT_TASK_ID")
        && env_task != seat.task_id
    {
        return None;
    }
    if let Some(env_seat) = env_get("ORBIT_SEAT_KEY")
        && env_seat != seat_key
    {
        return None;
    }
    if let Some(env_role) = env_get("ORBIT_ROLE")
        && env_role != seat.role
        && env_role != seat_key
    {
        return None;
    }
    if let Some(env_session) = env_get("ORBIT_SESSION_ID")
        && (!is_valid_session(&env_session) || env_session != seat.session_id)
    {
        return None;
    }
    Some(VerifiedBoundSeat {
        task_id: seat.task_id.clone(),
        seat_key,
        session_id: seat.session_id.clone(),
    })
}

#[cfg(test)]
fn report_with_env(
    root: Option<&Path>,
    args: &HookReport,
    data: &Value,
    handles: &[String],
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<VerifiedBoundSeat>, OrbitError> {
    report_with_env_and_daemon(root, args, data, handles, false, env_get)
}

fn report_with_env_and_daemon(
    root: Option<&Path>,
    args: &HookReport,
    data: &Value,
    handles: &[String],
    shared_daemon: bool,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<VerifiedBoundSeat>, OrbitError> {
    let Some((state, event)) = normalize(args, data) else {
        return Ok(None);
    };
    let Some(cwd) = resolve_event_cwd(args.cwd.as_deref(), data) else {
        return Ok(None);
    };
    let agent = args
        .agent_session_id
        .as_deref()
        .or_else(|| field(data, "conversationId"))
        .or_else(|| field(data, "session_id"));
    let raw_pid = args
        .pid
        .or_else(|| data["pid"].as_u64().and_then(|p| p.try_into().ok()));
    // A shared background harness daemon (e.g. `codex app-server --managed-daemon`) is not a
    // per-seat process: never use its PID for Rank-2 matching, Rank-1 pid_conflicts,
    // `sessions.json` updates, or seat-status PID attribution (keep `raw_pid` for drop logs only).
    // `shared_daemon` is resolved once in `dispatch()` before deriving handles, sanitized env, and
    // `seat_pid` so all three stay consistent.
    let seat_pid = (!shared_daemon).then_some(raw_pid).flatten();
    let allow_exited = event != "session_end";
    let session_start = is_session_start_event(args, data);
    let retry_budget = if session_start {
        SPAWN_BIND_RETRY_BUDGET
    } else {
        Duration::ZERO
    };
    let Some(lookup) = lookup_seat(
        root,
        &cwd,
        &args.harness,
        handles,
        agent,
        seat_pid,
        allow_exited,
        retry_budget,
        env_get,
    )?
    else {
        log_drop(
            None,
            "no_root",
            &args.harness,
            event,
            handles,
            agent,
            raw_pid,
            &cwd,
        );
        return Ok(None);
    };
    let root = lookup.root;
    let active_tasks = lookup.active_tasks;
    let (seat, rank) = match lookup.outcome {
        LookupOutcome::Matched { seat, rank } => (seat, rank),
        outcome => {
            let reason = if matches!(outcome, LookupOutcome::Ambiguous) {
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
                raw_pid,
                &cwd,
            );
            return Ok(None);
        }
    };
    // Generation-pinned seats (`seat.termd_generation = Some(expected_gen)`) fail closed
    // whenever the reported generation is missing, malformed, or mismatched; legacy unpinned
    // seats (`None`) keep existing behavior.
    if let Some(expected_gen) = seat.termd_generation
        && reported_termd_generation(args.generation, env_get) != Some(expected_gen)
    {
        log_drop(
            Some(&root),
            "generation_mismatch",
            &args.harness,
            event,
            handles,
            agent,
            raw_pid,
            &cwd,
        );
        return Ok(None);
    }
    let canonical_harness = canonical(&args.harness);
    let cwd_str = cwd.to_str().filter(|s| !s.trim().is_empty());
    let effective_pid = if shared_daemon {
        None
    } else if should_preserve_pane_pid(seat.pid, seat_pid, seat.host.as_deref()) {
        seat.pid
    } else {
        seat_pid
    };
    let pid_changed = effective_pid.is_some()
        && effective_pid != seat.pid
        && evaluate_pid_liveness(effective_pid, seat.host.as_deref()) == LivenessState::Live;
    let runtime_updated = if allow_exited
        && (pid_changed
            || cwd_str.is_some_and(|s| Some(s) != seat.cwd.as_deref())
            || (seat.liveness == LivenessState::Exited && !shared_daemon)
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
    let verified_context = if session_start {
        let confirmed_live_seat: Option<SessionRecord> = if seat.liveness == LivenessState::Live {
            Some((*seat).clone())
        } else if runtime_updated && seat.transport != TransportKind::NativeTermd {
            // Confirm `refresh_seat_runtime` actually revived this exact seat to Live rather
            // than only mutating metadata (e.g. `cwd` or `harness`) on an still-exited seat.
            list_sessions(&root, Some(&seat.task_id))
                .ok()
                .and_then(|rows| {
                    rows.into_iter().find(|s| {
                        s.task_id == seat.task_id
                            && s.seat_key() == seat.seat_key()
                            && s.session_id == seat.session_id
                            && s.liveness == LivenessState::Live
                    })
                })
        } else {
            None
        };
        confirmed_live_seat.as_ref().and_then(|live_seat| {
            verify_bound_seat_for_context(
                &root,
                &active_tasks,
                live_seat,
                rank,
                args.generation,
                env_get,
            )
        })
    } else {
        None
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
            return Ok(verified_context);
        }
    }
    let mut status = SeatRuntimeStatus::new(&seat, state, SeatStatusSource::Hook, now_epoch_ms());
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
    Ok(verified_context)
}

#[cfg(test)]
fn report(
    root: Option<&Path>,
    args: &HookReport,
    data: &Value,
    handles: &[String],
) -> Result<(), OrbitError> {
    let env_get = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
    let _ = report_with_env(root, args, data, handles, &env_get)?;
    Ok(())
}

fn is_session_start_event(args: &HookReport, data: &Value) -> bool {
    if field(data, "agent_id").is_some() {
        return false;
    }
    let native = field(data, "hook_event_name")
        .or_else(|| field(data, "hookEventName"))
        .or_else(|| field(data, "event"));
    let event = args.event.as_deref().or(native).unwrap_or("");
    event == "SessionStart"
}

fn session_start_hook_stdout(
    harness: &str,
    verified_seat: Option<&VerifiedBoundSeat>,
) -> Option<String> {
    let canonical_harness = canonical(harness);
    let ctx_msg = verified_seat.map(VerifiedBoundSeat::context_message);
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

#[cfg(test)]
fn resolve_verified_context(
    cli_root: Option<&Path>,
    args: &HookContext,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<VerifiedBoundSeat>, OrbitError> {
    resolve_verified_context_with_daemon(cli_root, args, false, env_get)
}

fn resolve_verified_context_with_daemon(
    cli_root: Option<&Path>,
    args: &HookContext,
    shared_daemon: bool,
    env_get: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<VerifiedBoundSeat>, OrbitError> {
    let Some(cwd) = args.cwd.clone().or_else(|| std::env::current_dir().ok()) else {
        return Ok(None);
    };
    let targets = resolve_handles(args.handle.as_deref(), shared_daemon, env_get);
    let seat_pid = (!shared_daemon).then_some(args.pid).flatten();
    let Some(lookup) = lookup_seat(
        cli_root,
        &cwd,
        &args.harness,
        &targets,
        args.agent_session_id.as_deref(),
        seat_pid,
        false,
        SPAWN_BIND_RETRY_BUDGET,
        env_get,
    )?
    else {
        return Ok(None);
    };
    let LookupOutcome::Matched { seat, rank } = lookup.outcome else {
        return Ok(None);
    };
    Ok(verify_bound_seat_for_context(
        &lookup.root,
        &lookup.active_tasks,
        &seat,
        rank,
        args.generation,
        env_get,
    ))
}

pub(crate) fn dispatch(cli: &Cli, action: HookCommands) -> Result<i32, OrbitError> {
    let env_get = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
    match action {
        HookCommands::Report(args) => {
            let stdin = io::stdin();
            let data = if !args.no_stdin && !stdin.is_terminal() {
                serde_json::from_reader(stdin.lock().take(4 * 1024 * 1024)).unwrap_or(Value::Null)
            } else {
                Value::Null
            };
            let incoming_pid = args
                .pid
                .or_else(|| data["pid"].as_u64().and_then(|p| p.try_into().ok()));
            let shared_daemon = is_shared_agent_daemon_pid(incoming_pid);
            let sanitized_env = |key: &str| {
                if shared_daemon && is_inherited_pane_env(key) {
                    None
                } else {
                    env_get(key)
                }
            };
            let targets = resolve_handles(args.handle.as_deref(), shared_daemon, sanitized_env);
            let result = report_with_env_and_daemon(
                cli.root.as_deref(),
                &args,
                &data,
                &targets,
                shared_daemon,
                &sanitized_env,
            );
            let verified_seat = result.as_ref().ok().and_then(Option::as_ref);
            let stdout_line = session_start_hook_stdout(&args.harness, verified_seat);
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
        HookCommands::Context(args) => {
            let shared_daemon = is_shared_agent_daemon_pid(args.pid);
            let sanitized_env = |key: &str| {
                if shared_daemon && is_inherited_pane_env(key) {
                    None
                } else {
                    env_get(key)
                }
            };
            if let Some(verified) = resolve_verified_context_with_daemon(
                cli.root.as_deref(),
                &args,
                shared_daemon,
                &sanitized_env,
            )? {
                println!("{}", verified.context_message());
            }
            Ok(0)
        }
    }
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
    fn session_start_verifies_bound_seat_generation_session_id_and_repo_isolation() {
        let base = std::env::temp_dir().join(format!(
            "orbit-hook-ctx-verify-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let root_a = base.join("repo_a");
        let root_b = base.join("repo_b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let root_a = root_a.canonicalize().unwrap();
        let root_b = root_b.canonicalize().unwrap();

        let mut db_a = JsonlDirStorage::open(&root_a, OpenMode::ReadWrite).unwrap();
        db_a.create_task(CreateTaskRequest::simple("demo_task", "a", "planner/p"))
            .unwrap();
        let mut db_b = JsonlDirStorage::open(&root_b, OpenMode::ReadWrite).unwrap();
        db_b.create_task(CreateTaskRequest::simple("demo_task", "b", "planner/p"))
            .unwrap();

        // Use a valid >96-char session ID (130 chars <= 160 max) to verify no 96-char truncation.
        let long_session_id = format!("executor/{}", "a".repeat(120));
        assert!(is_valid_session(&long_session_id));
        assert!(long_session_id.len() > 96);

        orbit_core::v5::sessions::bind_role_with_generation(
            &root_a,
            BindRoleRequest {
                task_id: "demo_task".into(),
                role: "executor:2".into(),
                session_id: long_session_id.clone(),
                harness: Some("codex".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_bound_a".into()),
                acp_session_id: None,
                cwd: Some(root_a.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: false,
                liveness_override: Some(LivenessState::Live),
            },
            Some(7),
            2.0,
        )
        .unwrap();

        let env_a = |key: &str| match key {
            "ORBIT_TASK_ID" => Some("demo_task".to_string()),
            "ORBIT_SEAT_KEY" => Some("executor:2".to_string()),
            "ORBIT_ROLE" => Some("executor".to_string()),
            "ORBIT_SESSION_ID" => Some(long_session_id.clone()),
            "ORBIT_TERMD_TERM_ID" => Some("term_bound_a".to_string()),
            "ORBIT_TERMD_GENERATION" => Some("7".to_string()),
            _ => None,
        };
        let ss = json!({"hook_event_name": "SessionStart"});

        // 1. Positive: exact bound seat in repo A with matching handle + generation + long session ID.
        let mut a = args("codex");
        a.cwd = Some(root_a.clone());
        let h_a = handles(None, env_a);
        let verified = report_with_env(None, &a, &ss, &h_a, &env_a)
            .unwrap()
            .expect("verified bound seat in repo A");
        assert_eq!(verified.task_id, "demo_task");
        assert_eq!(verified.seat_key, "executor:2");
        assert_eq!(verified.session_id, long_session_id);
        let codex_out = session_start_hook_stdout("codex", Some(&verified)).unwrap();
        let v: Value = serde_json::from_str(&codex_out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
        assert!(
            v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .contains(&format!("session={long_session_id}")),
            "valid >96-char session_id must not be truncated"
        );

        // Antigravity formats the verified seat using strict protojson injectSteps.
        let agy_out = session_start_hook_stdout("antigravity", Some(&verified)).unwrap();
        let agy_json: Value = serde_json::from_str(&agy_out).unwrap();
        assert!(
            agy_json["injectSteps"][0]["systemMessage"]["systemMessage"]
                .as_str()
                .unwrap()
                .contains("task=demo_task role=executor:2")
        );
        assert!(session_start_hook_stdout("pi", Some(&verified)).is_none());
        assert!(session_start_hook_stdout("opencode", Some(&verified)).is_none());

        // 2. Negative: repo B has the SAME `demo_task` name with zero seats + inherited repo A env.
        let mut b = args("codex");
        b.cwd = Some(root_b.clone());
        assert!(
            report_with_env(None, &b, &ss, &h_a, &env_a)
                .unwrap()
                .is_none(),
            "repo B with same task name but zero bound seats must never inject"
        );

        // 3. Negative: mismatched termd_generation fails closed.
        let bad_gen_env = |key: &str| match key {
            "ORBIT_TERMD_GENERATION" => Some("8".to_string()),
            other => env_a(other),
        };
        assert!(
            report_with_env(None, &a, &ss, &h_a, &bad_gen_env)
                .unwrap()
                .is_none(),
            "mismatched termd generation must not inject"
        );

        // 4. Negative: mismatched or invalid ORBIT_SESSION_ID fails closed.
        let bad_sess_env = |key: &str| match key {
            "ORBIT_SESSION_ID" => Some("executor/bad session!".to_string()),
            other => env_a(other),
        };
        assert!(
            report_with_env(None, &a, &ss, &h_a, &bad_sess_env)
                .unwrap()
                .is_none(),
            "invalid ORBIT_SESSION_ID must not inject"
        );

        // 5. Negative: weak rank-1 cwd-only fallback (no matching handle/pid/agent) must not inject.
        assert!(
            report_with_env(None, &a, &ss, &[], &|_| None)
                .unwrap()
                .is_none(),
            "weak cwd-only fallback must never assert bound-seat identity"
        );

        // 6. Negative: non-SessionStart and subagent events never inject.
        assert!(
            report_with_env(
                None,
                &a,
                &json!({"hook_event_name": "PreToolUse"}),
                &h_a,
                &env_a
            )
            .unwrap()
            .is_none()
        );
        assert!(
            report_with_env(
                None,
                &a,
                &json!({"hook_event_name": "SessionStart", "agent_id": "sub1"}),
                &h_a,
                &env_a
            )
            .unwrap()
            .is_none()
        );

        // 7. Negative: raw session_id failing common::is_valid_session is rejected directly.
        let mut bad_seat = list_sessions(&root_a, Some("demo_task")).unwrap().remove(0);
        bad_seat.session_id = "arbitrary bad text".to_string();
        let active_a = load_active_tasks(&root_a).unwrap();
        assert!(
            verify_bound_seat_for_context(&root_a, &active_a, &bad_seat, 4, Some(7), &|_| None)
                .is_none(),
            "non-is_valid_session seat.session_id must be rejected"
        );

        // 8. Spawn-before-bind race: delayed bind finishes 80ms after lookup starts.
        let delayed_root = root_a.clone();
        let binder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            orbit_core::v5::sessions::bind_role_with_generation(
                &delayed_root,
                BindRoleRequest {
                    task_id: "demo_task".into(),
                    role: "reviewer".into(),
                    session_id: "reviewer/delayed1".into(),
                    harness: Some("pi".into()),
                    transport: TransportKind::NativeTermd,
                    handle: Some("termd://term_delayed".into()),
                    acp_session_id: None,
                    cwd: Some(delayed_root.display().to_string()),
                    model: None,
                    thinking: None,
                    host: None,
                    pid: Some(std::process::id()),
                    replace: false,
                    liveness_override: Some(LivenessState::Live),
                },
                Some(9),
                2.0,
            )
            .unwrap();
        });
        let delayed_env = |key: &str| match key {
            "ORBIT_TASK_ID" => Some("demo_task".to_string()),
            "ORBIT_SEAT_KEY" => Some("reviewer".to_string()),
            "ORBIT_ROLE" => Some("reviewer".to_string()),
            "ORBIT_SESSION_ID" => Some("reviewer/delayed1".to_string()),
            "ORBIT_TERMD_TERM_ID" => Some("term_delayed".to_string()),
            "ORBIT_TERMD_GENERATION" => Some("9".to_string()),
            _ => None,
        };
        let ctx_args = HookContext {
            harness: "pi".to_string(),
            pid: Some(std::process::id()),
            agent_session_id: None,
            cwd: Some(root_a.clone()),
            handle: Some("termd://term_delayed".to_string()),
            generation: Some(9),
        };
        let delayed_verified = resolve_verified_context(None, &ctx_args, &delayed_env)
            .unwrap()
            .expect("spawn-before-bind bounded retry should resolve newly bound seat");
        binder.join().unwrap();
        assert_eq!(delayed_verified.task_id, "demo_task");
        assert_eq!(delayed_verified.seat_key, "reviewer");
        assert_eq!(delayed_verified.session_id, "reviewer/delayed1");

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn shared_daemon_ignores_inherited_mux_env_and_prevents_cross_task_codex_hijack() {
        let poisoned_env = |key: &str| match key {
            "REX_BLOCK" => Some("block:pane-issue45".into()),
            "TMUX_PANE" => Some("%12".into()),
            "HERDR_PANE_ID" => Some("w1:p2".into()),
            "ORBIT_TERMD_TERM_ID" => Some("term_old".into()),
            _ => None,
        };
        assert!(
            resolve_handles(None, true, poisoned_env).is_empty(),
            "shared daemon must drop inherited mux env vars"
        );
        assert_eq!(
            resolve_handles(Some("rex://block:explicit"), true, poisoned_env),
            vec!["rex://block:explicit", "block:explicit"]
        );

        let root = std::env::temp_dir().join(format!(
            "orbit-hook-shared-daemon-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("task_a", "a", "planner/a"))
            .unwrap();
        db.create_task(CreateTaskRequest::simple("task_b", "b", "planner/b"))
            .unwrap();

        bind_role(
            &root,
            BindRoleRequest {
                task_id: "task_a".into(),
                role: "executor".into(),
                session_id: "executor/a".into(),
                harness: Some("codex".into()),
                transport: TransportKind::RexBlock,
                handle: Some("rex://block:pane-issue45".into()),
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
        bind_role(
            &root,
            BindRoleRequest {
                task_id: "task_b".into(),
                role: "reviewer".into(),
                session_id: "reviewer/b".into(),
                harness: Some("codex".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_0010".into()),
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

        let h = resolve_handles(None, true, poisoned_env);
        let mut a = args("codex");
        a.cwd = Some(root.clone());
        a.agent_session_id = Some("01a2d3ea-task-b".into());
        report_with_env_and_daemon(
            Some(&root),
            &a,
            &json!({"hook_event_name": "UserPromptSubmit"}),
            &h,
            true,
            &|_| None,
        )
        .unwrap();

        assert!(
            read_seat_status(&root, "task_a", "executor")
                .unwrap()
                .is_none(),
            "shared Codex daemon hook for task_b must NOT hijack task_a/executor via inherited REX_BLOCK"
        );
        let drops = std::fs::read_to_string(root.join(DROP_LOG)).unwrap_or_default();
        assert!(
            drops.contains("reason=ambiguous_seat"),
            "ambiguous shared-daemon Codex hook must log ambiguous_seat drop: {drops}"
        );

        orbit_core::v5::sessions::unbind_role(
            &root,
            orbit_core::v5::sessions::UnbindRoleRequest {
                task_id: "task_b".into(),
                role: "reviewer".into(),
                session_id: Some("reviewer/b".into()),
                force: true,
            },
            2.0,
        )
        .unwrap();
        let mut a_own = args("codex");
        a_own.cwd = Some(root.clone());
        a_own.agent_session_id = Some("01a2ccc7-task-a".into());
        report_with_env_and_daemon(
            Some(&root),
            &a_own,
            &json!({"hook_event_name": "UserPromptSubmit"}),
            &h,
            true,
            &|_| None,
        )
        .unwrap();
        let saved = read_seat_status(&root, "task_a", "executor")
            .unwrap()
            .unwrap();
        assert_eq!(saved.state, SeatRuntimeState::Working);
        assert_eq!(saved.agent_session_id.as_deref(), Some("01a2ccc7-task-a"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_daemon_ignores_pid_and_inherited_pane_env_for_report_and_context() {
        let poisoned_env = |key: &str| match key {
            "ORBIT_TERMD_GENERATION" => Some("1".into()),
            "ORBIT_TASK_ID" => Some("task_a".into()),
            "ORBIT_SEAT_KEY" => Some("executor".into()),
            "ORBIT_ROLE" => Some("executor".into()),
            "ORBIT_SESSION_ID" => Some("executor/a".into()),
            "REX_BLOCK" => Some("block:pane-a".into()),
            _ => None,
        };
        let sanitized = |key: &str| {
            if is_inherited_pane_env(key) {
                None
            } else {
                poisoned_env(key)
            }
        };
        assert_eq!(reported_termd_generation(None, &sanitized), None);
        assert_eq!(reported_termd_generation(Some(4), &sanitized), Some(4));
        assert_eq!(reported_termd_generation(None, &poisoned_env), Some(1));

        let root = std::env::temp_dir().join(format!(
            "orbit-hook-shared-pid-gen-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let dir_a = root.join("wt_a");
        let dir_b = root.join("wt_b");
        let dir_c = root.join("wt_c");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::create_dir_all(&dir_c).unwrap();
        let root = root.canonicalize().unwrap();
        let dir_a = dir_a.canonicalize().unwrap();
        let dir_b = dir_b.canonicalize().unwrap();
        let dir_c = dir_c.canonicalize().unwrap();

        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("task_a", "a", "planner/a"))
            .unwrap();
        db.create_task(CreateTaskRequest::simple("task_b", "b", "planner/b"))
            .unwrap();
        db.create_task(CreateTaskRequest::simple("task_c", "c", "planner/c"))
            .unwrap();

        let daemon_pid = std::process::id();

        bind_role(
            &root,
            BindRoleRequest {
                task_id: "task_a".into(),
                role: "executor".into(),
                session_id: "executor/a".into(),
                harness: Some("codex".into()),
                transport: TransportKind::RexBlock,
                handle: Some("rex://block:pane-a".into()),
                acp_session_id: None,
                cwd: Some(dir_a.display().to_string()),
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

        bind_role(
            &root,
            BindRoleRequest {
                task_id: "task_b".into(),
                role: "executor".into(),
                session_id: "executor/b".into(),
                harness: Some("codex".into()),
                transport: TransportKind::RexBlock,
                handle: Some("rex://block:pane-b".into()),
                acp_session_id: None,
                cwd: Some(dir_b.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(daemon_pid),
                replace: false,
                liveness_override: Some(LivenessState::Live),
            },
            2.0,
        )
        .unwrap();

        orbit_core::v5::sessions::bind_role_with_generation(
            &root,
            BindRoleRequest {
                task_id: "task_c".into(),
                role: "reviewer".into(),
                session_id: "reviewer/c".into(),
                harness: Some("codex".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_c".into()),
                acp_session_id: None,
                cwd: Some(dir_c.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: None,
                replace: false,
                liveness_override: Some(LivenessState::Live),
            },
            Some(1),
            2.0,
        )
        .unwrap();

        // 1. Shared-daemon hook for Task A (`cwd = dir_a`, `pid = Some(daemon_pid)`):
        //    must NOT hijack Task B via Rank-2 `s.pid == daemon_pid`, must match Task A by cwd,
        //    and must NOT write `daemon_pid` into Task A's sessions.json or seat-status.
        let mut a = args("codex");
        a.cwd = Some(dir_a.clone());
        a.pid = Some(daemon_pid);
        a.agent_session_id = Some("sess-task-a".into());
        report_with_env_and_daemon(
            Some(&root),
            &a,
            &json!({"hook_event_name": "UserPromptSubmit"}),
            &[],
            true,
            &sanitized,
        )
        .unwrap();

        assert!(
            read_seat_status(&root, "task_b", "executor")
                .unwrap()
                .is_none(),
            "shared-daemon PID must NOT hijack task_b/executor via Rank-2 PID match"
        );
        let status_a = read_seat_status(&root, "task_a", "executor")
            .unwrap()
            .expect("task_a/executor should match via Rank-1 cwd");
        assert_eq!(status_a.state, SeatRuntimeState::Working);
        assert_eq!(
            status_a.pid, None,
            "shared-daemon PID must NOT be written into seat-status.pid"
        );
        let session_a = list_sessions(&root, Some("task_a"))
            .unwrap()
            .into_iter()
            .find(|s| s.seat_key() == "executor")
            .unwrap();
        assert_eq!(
            session_a.pid, None,
            "shared-daemon PID must NOT poison sessions.json pid"
        );

        // 2. Shared-daemon hook for Task C (generation-pinned native_termd seat) with sanitized
        //    env (inherited ORBIT_TERMD_GENERATION=1 masked): must fail closed with
        //    `generation_mismatch` and keep raw `daemon_pid` in drop log.
        let mut c = args("codex");
        c.cwd = Some(dir_c.clone());
        c.pid = Some(daemon_pid);
        c.agent_session_id = Some("sess-task-c".into());
        let ctx_c = report_with_env_and_daemon(
            Some(&root),
            &c,
            &json!({"hook_event_name": "SessionStart"}),
            &[],
            true,
            &sanitized,
        )
        .unwrap();
        assert!(
            ctx_c.is_none(),
            "shared daemon must not inject bound-seat context on generation_mismatch"
        );
        assert!(
            read_seat_status(&root, "task_c", "reviewer")
                .unwrap()
                .is_none(),
            "inherited ORBIT_TERMD_GENERATION must not satisfy generation-pinned seat for shared daemon"
        );
        let drops = std::fs::read_to_string(root.join(DROP_LOG)).unwrap_or_default();
        assert!(
            drops.contains("reason=generation_mismatch")
                && drops.contains(&format!("pid={daemon_pid}")),
            "expected generation_mismatch drop retaining diagnostic raw pid={daemon_pid}: {drops}"
        );

        // 3. `HookCommands::Context` under shared daemon must also ignore inherited env & PID
        //    and never leak Task B's bound context via Rank-2 `s.pid == daemon_pid`.
        let ctx_req = HookContext {
            harness: "codex".into(),
            pid: Some(daemon_pid),
            agent_session_id: None,
            cwd: Some(dir_a.clone()),
            handle: None,
            generation: None,
        };
        assert!(
            resolve_verified_context_with_daemon(Some(&root), &ctx_req, true, &sanitized)
                .unwrap()
                .is_none(),
            "shared-daemon hook context must not hijack via Rank-2 PID or weak cwd fallback"
        );

        std::fs::remove_dir_all(root).unwrap();
    }
}
