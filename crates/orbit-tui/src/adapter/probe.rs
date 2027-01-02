use super::*;

/// Probe the bound seat's local harness session transcript (progressive tail-only `256 KiB`–`1 MiB`,
/// `< 0.5ms`) to detect live interactive turns in real time (outside `orbitd` ACP wakes and without
/// relying on agents manually toggling `state.md` on read-only/planning turns).
pub fn probe_harness_session_working(seat: &SessionRecord) -> bool {
    probe_harness_session_working_with_claimed(seat, &HashSet::new(), None)
}

/// Multi-task aware transcript probe: uses exact `acp_session_id` when present, and falls back
/// for `tmux_pane` / `orbit_pty` seats (which lack `acp_session_id`) by scanning the newest
/// unclaimed session transcript matching `seat.harness` + `seat.cwd`.
pub fn probe_harness_session_working_with_claimed(
    seat: &SessionRecord,
    claimed_sids: &HashSet<String>,
    fallback_root: Option<&Path>,
) -> bool {
    probe_harness_session_working_scoped(seat, claimed_sids, &HashSet::new(), fallback_root)
}

/// Multi-seat ambiguity-guarded transcript probe: refuses unclaimed fallback when `ambiguous_buckets`
/// marks this seat's `(harness, cwd)` bucket as shared by 2+ unbound live seats.
pub fn probe_harness_session_working_scoped(
    seat: &SessionRecord,
    claimed_sids: &HashSet<String>,
    ambiguous_buckets: &HashSet<String>,
    fallback_root: Option<&Path>,
) -> bool {
    probe_harness_session_state_scoped(seat, claimed_sids, ambiguous_buckets, fallback_root)
        == HarnessTurnState::Working
}

/// Rich 4-valued transcript state probe (`Working` / `WaitingUser` / `Idle` / `Unavailable`).
///
/// Uses exact `acp_session_id` on local seats even when OS PID liveness is `Unverifiable`
/// (e.g. `rex_block`/`herdr_pane`/`tmux_pane` bound inside a sandbox), and falls back to the
/// newest unclaimed transcript only for `Live` seats in unambiguous `(harness, cwd)` buckets.
pub fn probe_harness_session_state_scoped(
    seat: &SessionRecord,
    claimed_sids: &HashSet<String>,
    ambiguous_buckets: &HashSet<String>,
    fallback_root: Option<&Path>,
) -> HarnessTurnState {
    if !orbit_core::v5::acp_catalog::is_local_host(seat.host.as_deref()) {
        return HarnessTurnState::Unavailable;
    }
    let Some(home) = orbit_core::v5::pi_sessions::resolve_harness_home() else {
        return HarnessTurnState::Unavailable;
    };
    let harness_raw = seat
        .harness
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let harness =
        orbit_core::v5::acp_catalog::canonicalize_harness_id(&harness_raw).unwrap_or(harness_raw);
    if let Some(sid) = seat
        .acp_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return match harness.as_str() {
            "antigravity" | "agy" => probe_antigravity_transcript_state(&home, sid),
            "pi" => probe_pi_session_state(&home, seat.cwd.as_deref(), sid),
            "claude-code" | "claude" => probe_claude_session_state(&home, sid),
            _ => HarnessTurnState::Unavailable,
        };
    }
    if seat.liveness != LivenessState::Live {
        return HarnessTurnState::Unavailable;
    }
    if let Some(bucket) = unclaimed_fallback_bucket(seat, fallback_root)
        && ambiguous_buckets.contains(&bucket)
    {
        return HarnessTurnState::Unavailable;
    }
    let effective_cwd: Option<String> = seat
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| fallback_root.map(|r| r.to_string_lossy().to_string()));
    match harness.as_str() {
        "pi" => probe_latest_unclaimed_pi_session_state(
            &home,
            effective_cwd.as_deref(),
            claimed_sids,
            Some(&seat.bound_at),
        ),
        "antigravity" | "agy" => {
            probe_latest_unclaimed_antigravity_transcript_state(&home, claimed_sids)
        }
        "claude-code" | "claude" => probe_latest_unclaimed_claude_session_state(
            &home,
            effective_cwd.as_deref(),
            claimed_sids,
        ),
        _ => HarnessTurnState::Unavailable,
    }
}

fn file_mtime_age(path: &Path) -> Option<Duration> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    Some(
        SystemTime::now()
            .duration_since(mtime)
            .unwrap_or(Duration::ZERO),
    )
}

fn read_tail_json_lines(path: &Path, initial_bytes: u64) -> Vec<Value> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return Vec::new();
    };
    // Progressive tail read: start with `initial_bytes` (e.g. 256 KiB); if a single massive tool
    // result line spans the whole window, expand up to 1 MiB so we never falsely drop to idle.
    let windows: [u64; 2] = [initial_bytes, initial_bytes.max(1024 * 1024)];
    for (idx, max_bytes) in windows.into_iter().enumerate() {
        let start = len.saturating_sub(max_bytes);
        if file.seek(SeekFrom::Start(start)).is_err() {
            return Vec::new();
        }
        let mut buf = Vec::with_capacity((len - start).min(max_bytes) as usize);
        if file.read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&buf);
        let mut out = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('{')
                && let Ok(val) = serde_json::from_str::<Value>(trimmed)
            {
                out.push(val);
            }
        }
        if !out.is_empty() || start == 0 || idx == 1 {
            return out;
        }
    }
    Vec::new()
}

fn antigravity_tool_call_name(tc: &Value) -> &str {
    tc.get("name")
        .and_then(Value::as_str)
        .or_else(|| {
            tc.get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
}

fn antigravity_tool_call_args(
    tc: &Value,
) -> Option<std::borrow::Cow<'_, serde_json::Map<String, Value>>> {
    let raw = tc.get("args").or_else(|| tc.get("arguments"))?;
    if let Some(obj) = raw.as_object() {
        return Some(std::borrow::Cow::Borrowed(obj));
    }
    if let Some(s) = raw.as_str()
        && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(s.trim())
    {
        return Some(std::borrow::Cow::Owned(obj));
    }
    None
}

fn json_val_is_truthy(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
        || v.as_str().is_some_and(|s| {
            matches!(
                s.trim()
                    .trim_matches('"')
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "true" | "1" | "yes"
            )
        })
}

fn antigravity_tool_call_bypass_sandbox(tc: &Value) -> bool {
    let Some(args) = antigravity_tool_call_args(tc) else {
        return false;
    };
    args.get("BypassSandbox")
        .or_else(|| args.get("bypass_sandbox"))
        .is_some_and(json_val_is_truthy)
}

fn antigravity_tool_call_wait_ms(tc: &Value) -> u64 {
    let Some(args) = antigravity_tool_call_args(tc) else {
        return 10_000;
    };
    let raw = args
        .get("WaitMsBeforeAsync")
        .or_else(|| args.get("wait_ms_before_async"));
    let parsed = raw.and_then(|v| {
        v.as_u64().or_else(|| {
            v.as_str()
                .and_then(|s| s.trim().trim_matches('"').trim().parse::<u64>().ok())
        })
    });
    parsed.unwrap_or(10_000).clamp(500, 10_000)
}

/// Waiting-for-user states stay visible for up to 30 minutes even if the user steps away.
const WAITING_USER_MAX_AGE: Duration = Duration::from_secs(1800);
/// Brief grace window before flipping `BypassSandbox: true` to `WaitingUser`, so instant
/// "always allowed" commands (<2s) never flicker to review.
const BYPASS_SANDBOX_APPROVAL_GRACE: Duration = Duration::from_secs(2);

fn classify_antigravity_transcript(path: &Path, working_max_age: Duration) -> HarnessTurnState {
    let Some(age) = file_mtime_age(path) else {
        return HarnessTurnState::Unavailable;
    };
    if age > WAITING_USER_MAX_AGE {
        return HarnessTurnState::Idle;
    }
    let entries = read_tail_json_lines(path, 256 * 1024);
    let Some(last) = entries.last() else {
        return HarnessTurnState::Idle;
    };
    let ty = last.get("type").and_then(Value::as_str).unwrap_or("");
    let status = last.get("status").and_then(Value::as_str).unwrap_or("");

    // Explicit running/pending statuses are always Working while within `working_max_age`.
    if status.eq_ignore_ascii_case("RUNNING")
        || status.eq_ignore_ascii_case("IN_PROGRESS")
        || status.eq_ignore_ascii_case("PENDING")
    {
        return if age <= working_max_age {
            HarnessTurnState::Working
        } else {
            HarnessTurnState::Idle
        };
    }
    // Canceled turns are immediately idle.
    if status.eq_ignore_ascii_case("CANCELED") || status.eq_ignore_ascii_case("CANCELLED") {
        return HarnessTurnState::Idle;
    }

    // Inspect pending (unresolved) tool calls from the latest PLANNER_RESPONSE only when the
    // transcript tail is still inside a PLANNER_RESPONSE/GENERIC tool execution window. Any
    // other boundary (USER_INPUT, CHECKPOINT, ERROR_MESSAGE, SYSTEM_MESSAGE) stops the scan so
    // an older interrupted turn can never falsely stick in WaitingUser.
    let mut generic_after = 0usize;
    let mut any_running_after = false;
    let mut latest_planner: Option<&Value> = None;
    if matches!(ty, "PLANNER_RESPONSE" | "GENERIC") {
        for entry in entries.iter().rev() {
            let ety = entry.get("type").and_then(Value::as_str).unwrap_or("");
            let est = entry.get("status").and_then(Value::as_str).unwrap_or("");
            match ety {
                "PLANNER_RESPONSE" => {
                    if !est.eq_ignore_ascii_case("ERROR")
                        && !est.eq_ignore_ascii_case("INVALID")
                        && !est.eq_ignore_ascii_case("CANCELED")
                        && !est.eq_ignore_ascii_case("CANCELLED")
                    {
                        latest_planner = Some(entry);
                    }
                    break;
                }
                "GENERIC" => {
                    generic_after += 1;
                    if est.eq_ignore_ascii_case("RUNNING")
                        || est.eq_ignore_ascii_case("IN_PROGRESS")
                    {
                        any_running_after = true;
                    }
                }
                _ => break,
            }
        }
    }

    if let Some(planner) = latest_planner
        && let Some(calls) = planner.get("tool_calls").and_then(Value::as_array)
        && !calls.is_empty()
        && generic_after < calls.len()
        && !any_running_after
    {
        let has_ask_user = calls.iter().any(|tc| {
            matches!(
                antigravity_tool_call_name(tc).to_ascii_lowercase().as_str(),
                "ask_question" | "askuserquestion"
            )
        });
        if has_ask_user {
            return HarnessTurnState::WaitingUser;
        }
        let has_bypass_cmd = calls.iter().any(|tc| {
            antigravity_tool_call_name(tc).eq_ignore_ascii_case("run_command")
                && antigravity_tool_call_bypass_sandbox(tc)
        });
        if has_bypass_cmd {
            return if age >= BYPASS_SANDBOX_APPROVAL_GRACE {
                HarnessTurnState::WaitingUser
            } else {
                HarnessTurnState::Working
            };
        }
        // In strict/non-sandbox approval mode, even a regular `run_command` without
        // `BypassSandbox: true` can pause at an authorization prompt. Since non-prompted
        // `run_command` always returns or backgrounds within `WaitMsBeforeAsync` (<=10s),
        // staying frozen past `max(wait_s, 5) + 6` seconds without any GENERIC entry signals
        // a human authorization prompt.
        let max_cmd_wait_ms = calls
            .iter()
            .filter(|tc| antigravity_tool_call_name(tc).eq_ignore_ascii_case("run_command"))
            .map(antigravity_tool_call_wait_ms)
            .max();
        if let Some(wait_ms) = max_cmd_wait_ms {
            let approval_grace = Duration::from_secs((wait_ms / 1000).max(5) + 6);
            if age >= approval_grace {
                return HarnessTurnState::WaitingUser;
            }
        }
        return if age <= working_max_age {
            HarnessTurnState::Working
        } else {
            HarnessTurnState::Idle
        };
    }

    if age > working_max_age {
        return HarnessTurnState::Idle;
    }

    match ty {
        "USER_INPUT" => HarnessTurnState::Working,
        // `GENERIC` (`DONE` or `ERROR` tool result) is emitted right before the next
        // `PLANNER_RESPONSE` (usually <10s), or occasionally as a trailing idle event.
        // Cap its working window to 15s so finished/errored turns flip promptly back to `idle`.
        "GENERIC" => {
            if age <= Duration::from_secs(15) {
                HarnessTurnState::Working
            } else {
                HarnessTurnState::Idle
            }
        }
        "PLANNER_RESPONSE" => HarnessTurnState::Idle,
        _ => HarnessTurnState::Idle,
    }
}

fn probe_antigravity_transcript_state(home: &Path, sid: &str) -> HarnessTurnState {
    let path = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join(sid)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    classify_antigravity_transcript(&path, Duration::from_secs(300))
}

fn probe_latest_unclaimed_antigravity_transcript_state(
    home: &Path,
    claimed_sids: &HashSet<String>,
) -> HarnessTurnState {
    let brain_dir = home.join(".gemini").join("antigravity-cli").join("brain");
    let Ok(entries) = fs::read_dir(&brain_dir) else {
        return HarnessTurnState::Unavailable;
    };
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for ent in entries.flatten() {
        let Some(sid) = ent.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if claimed_sids.contains(&sid) {
            continue;
        }
        let path = ent
            .path()
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if SystemTime::now()
            .duration_since(mtime)
            .is_ok_and(|age| age > WAITING_USER_MAX_AGE)
        {
            continue;
        }
        if newest.as_ref().is_none_or(|(best, _)| mtime > *best) {
            newest = Some((mtime, path));
        }
    }
    newest
        .map(|(_, path)| classify_antigravity_transcript(&path, Duration::from_secs(180)))
        .unwrap_or(HarnessTurnState::Unavailable)
}

/// Grace window after a seat's `bound_at` minute timestamp (`YYYY-MM-DD HH:MM` has up to 59s
/// truncation plus startup flush latency). Unclaimed Pi sessions created strictly after this
/// window belong to a newer Pi process and must never bleed onto an older bound seat.
const PI_UNCLAIMED_POST_BIND_GRACE_MS: i64 = 120_000;

fn classify_pi_session_file(path: &Path, max_age: Duration) -> HarnessTurnState {
    let Some(age) = file_mtime_age(path) else {
        return HarnessTurnState::Unavailable;
    };
    if age > WAITING_USER_MAX_AGE {
        return HarnessTurnState::Idle;
    }
    let entries = read_tail_json_lines(path, 256 * 1024);
    let Some(last_msg) = entries
        .iter()
        .rev()
        .find(|v| v.get("type").and_then(Value::as_str) == Some("message"))
    else {
        return HarnessTurnState::Idle;
    };
    let Some(msg) = last_msg.get("message") else {
        return HarnessTurnState::Idle;
    };
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
    let stop = msg.get("stopReason").and_then(Value::as_str);
    if role == "assistant"
        && stop == Some("toolUse")
        && let Some(content) = msg.get("content").and_then(Value::as_array)
        && content.iter().any(|b| {
            b.get("type").and_then(Value::as_str) == Some("toolCall")
                && b.get("name").and_then(Value::as_str).is_some_and(|n| {
                    matches!(
                        n.to_ascii_lowercase().as_str(),
                        "ask_question" | "askuserquestion"
                    )
                })
        })
    {
        return HarnessTurnState::WaitingUser;
    }
    if age > max_age {
        return HarnessTurnState::Idle;
    }
    match role {
        "user" | "toolResult" => HarnessTurnState::Working,
        "assistant" if stop.is_none() || stop == Some("toolUse") => HarnessTurnState::Working,
        _ => HarnessTurnState::Idle,
    }
}

fn probe_pi_session_state(home: &Path, cwd: Option<&str>, sid: &str) -> HarnessTurnState {
    let Some(path) = orbit_core::v5::pi_sessions::find_pi_session_file(home, cwd, sid) else {
        return HarnessTurnState::Unavailable;
    };
    classify_pi_session_file(&path, Duration::from_secs(300))
}

fn probe_latest_unclaimed_pi_session_state(
    home: &Path,
    cwd: Option<&str>,
    claimed_sids: &HashSet<String>,
    bound_at: Option<&str>,
) -> HarnessTurnState {
    let Some(cwd_str) = cwd else {
        return HarnessTurnState::Unavailable;
    };
    let dir = orbit_core::v5::pi_sessions::pi_sessions_dir_for_cwd(home, cwd_str);
    let Ok(entries) = fs::read_dir(&dir) else {
        return HarnessTurnState::Unavailable;
    };
    let bound_at_ms =
        bound_at.and_then(orbit_core::v5::pi_sessions::parse_board_timestamp_epoch_ms);
    let now = SystemTime::now();
    let mut eligible: Vec<(SystemTime, PathBuf)> = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".jsonl") {
            continue;
        }
        let Some(meta) = orbit_core::v5::pi_sessions::read_pi_session_meta(&path) else {
            continue;
        };
        // Canonical session identity is valid header `id` (filename fallback only when absent).
        if claimed_sids.contains(&meta.session_id) {
            continue;
        }
        // Guard against Pi slug collisions (e.g. `/tmp/alpha` vs `/tmp-alpha` both mapping to
        // `--tmp-alpha--`): when the session header records `cwd`, require an exact cwd match.
        if let Some(ref transcript_cwd) = meta.cwd
            && !orbit_core::v5::pi_sessions::pi_cwd_matches(transcript_cwd, cwd_str)
        {
            continue;
        }
        // Reject unclaimed transcripts created strictly after this seat was bound (e.g. another
        // task or ad-hoc Pi pane launched later in the same directory).
        if let (Some(created_ms), Some(bound_ms)) = (meta.created_at_epoch_ms, bound_at_ms)
            && created_ms > bound_ms + PI_UNCLAIMED_POST_BIND_GRACE_MS
        {
            continue;
        }
        if now
            .duration_since(meta.mtime)
            .is_ok_and(|age| age > WAITING_USER_MAX_AGE)
        {
            continue;
        }
        eligible.push((meta.mtime, path));
    }
    if eligible.is_empty() {
        return HarnessTurnState::Unavailable;
    }
    // Sort newest first by mtime.
    eligible.sort_by_key(|a| std::cmp::Reverse(a.0));
    // A single Pi process can only run one active turn at a time; if 2+ unclaimed transcripts
    // in the same directory are simultaneously active, refuse to guess.
    let mut newest_state: Option<HarnessTurnState> = None;
    let mut active_count = 0usize;
    for (idx, (_, path)) in eligible.iter().enumerate() {
        let st = classify_pi_session_file(path, Duration::from_secs(300));
        if idx == 0 {
            newest_state = Some(st);
        }
        if matches!(
            st,
            HarnessTurnState::Working | HarnessTurnState::WaitingUser
        ) {
            active_count += 1;
            if active_count > 1 {
                return HarnessTurnState::Unavailable;
            }
        }
    }
    newest_state.unwrap_or(HarnessTurnState::Unavailable)
}

fn classify_claude_session_file(path: &Path, max_age: Duration) -> HarnessTurnState {
    let Some(age) = file_mtime_age(path) else {
        return HarnessTurnState::Unavailable;
    };
    if age > WAITING_USER_MAX_AGE {
        return HarnessTurnState::Idle;
    }
    let entries = read_tail_json_lines(path, 256 * 1024);
    let Some(last) = entries.last() else {
        return HarnessTurnState::Idle;
    };
    let ty = last.get("type").and_then(Value::as_str).unwrap_or("");
    let stop = last
        .get("message")
        .and_then(|m| m.get("stop_reason"))
        .and_then(Value::as_str);
    if stop == Some("tool_use")
        && let Some(content) = last
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)
        && content.iter().any(|b| {
            b.get("type").and_then(Value::as_str) == Some("tool_use")
                && b.get("name").and_then(Value::as_str).is_some_and(|n| {
                    matches!(
                        n.to_ascii_lowercase().as_str(),
                        "askuserquestion" | "ask_question" | "exitplanmode"
                    )
                })
        })
    {
        return HarnessTurnState::WaitingUser;
    }
    if age > max_age {
        return HarnessTurnState::Idle;
    }
    if ty == "user" || stop == Some("tool_use") {
        HarnessTurnState::Working
    } else {
        HarnessTurnState::Idle
    }
}

fn probe_claude_session_state(home: &Path, sid: &str) -> HarnessTurnState {
    let base = home.join(".claude").join("projects");
    let target = format!("{sid}.jsonl");
    let Ok(dirs) = fs::read_dir(&base) else {
        return HarnessTurnState::Unavailable;
    };
    for ent in dirs.flatten() {
        let candidate = ent.path().join(&target);
        if candidate.is_file() {
            return classify_claude_session_file(&candidate, Duration::from_secs(120));
        }
    }
    HarnessTurnState::Unavailable
}

fn probe_latest_unclaimed_claude_session_state(
    home: &Path,
    cwd: Option<&str>,
    claimed_sids: &HashSet<String>,
) -> HarnessTurnState {
    let Some(cwd_str) = cwd else {
        return HarnessTurnState::Unavailable;
    };
    let slug = format!("-{}", cwd_str.trim().trim_matches('/').replace('/', "-"));
    let dir = home.join(".claude").join("projects").join(slug);
    let Ok(entries) = fs::read_dir(&dir) else {
        return HarnessTurnState::Unavailable;
    };
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(stem) = path.file_stem().and_then(|n| n.to_str()) else {
            continue;
        };
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") || claimed_sids.contains(stem)
        {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if SystemTime::now()
            .duration_since(mtime)
            .is_ok_and(|age| age > WAITING_USER_MAX_AGE)
        {
            continue;
        }
        if newest.as_ref().is_none_or(|(best, _)| mtime > *best) {
            newest = Some((mtime, path));
        }
    }
    newest
        .map(|(_, path)| classify_claude_session_file(&path, Duration::from_secs(120)))
        .unwrap_or(HarnessTurnState::Unavailable)
}
