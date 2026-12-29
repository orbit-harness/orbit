use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleActivity {
    Working,
    Review,
    Queued,
    Idle,
    Exited,
    Unverifiable,
    Unbound,
}

impl RoleActivity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Review => "review",
            Self::Queued => "queued",
            Self::Idle => "idle",
            Self::Exited => "exited",
            Self::Unverifiable => "unverif",
            Self::Unbound => "unbound",
        }
    }
}

/// Live per-seat turn state inferred from local harness session transcripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessTurnState {
    /// Actively thinking, streaming, or executing a non-gated tool.
    Working,
    /// Blocked waiting for human choice or command authorization (e.g. `ask_question`,
    /// `AskUserQuestion`, `ExitPlanMode`, or `run_command` with `BypassSandbox: true`).
    WaitingUser,
    /// Verified local session transcript exists and its latest turn has finished.
    Idle,
    /// Transcript file unavailable, remote host, unsupported harness, or ambiguous bucket.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredWakeInfo {
    pub ticket_id: String,
    pub task_id: String,
    pub target_role: String,
    pub reason: String,
    pub detail: String,
    pub deferred_since_ms: Option<u64>,
    pub next_retry_at_ms: Option<u64>,
    pub consecutive_defers: Option<u32>,
}

impl DeferredWakeInfo {
    pub fn compact_label(&self, now_ms: u64, daemon_running: bool, ascii: bool) -> String {
        let sep = if ascii { " | " } else { " · " };
        let retry = if !daemon_running {
            "daemon stopped".to_string()
        } else {
            match self.next_retry_at_ms {
                Some(at) if at > now_ms => {
                    let rem_ms = at.saturating_sub(now_ms);
                    if rem_ms < 1000 {
                        format!("retry in {rem_ms}ms")
                    } else {
                        format!("retry in {}s", rem_ms.div_ceil(1000))
                    }
                }
                Some(_) => "retry soon".to_string(),
                None => "waiting".to_string(),
            }
        };
        format!("deferred ({}){sep}{retry}", self.reason)
    }

    pub fn short_inline_label(&self, now_ms: u64, daemon_running: bool) -> String {
        if !daemon_running {
            return format!("{} paused", self.reason);
        }
        match self.next_retry_at_ms {
            Some(at) if at > now_ms => {
                let rem_ms = at.saturating_sub(now_ms);
                if rem_ms < 1000 {
                    format!("{} {}ms", self.reason, rem_ms)
                } else {
                    format!("{} {}s", self.reason, rem_ms.div_ceil(1000))
                }
            }
            _ => format!("{} soon", self.reason),
        }
    }

    fn sort_key(&self) -> (u64, u64) {
        (
            self.deferred_since_ms.unwrap_or(0),
            self.next_retry_at_ms.unwrap_or(0),
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveRuntimeState {
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    pub role_activity: BTreeMap<String, RoleActivity>,
    pub pending_inbox: BTreeMap<String, usize>,
    pub deferred_wakes: BTreeMap<String, DeferredWakeInfo>,
    /// Repo-wide active deferred wakes keyed by `(task_id, role)` for multi-task Live views.
    pub all_deferred_wakes: BTreeMap<(String, String), DeferredWakeInfo>,
    pub in_flight_roles: Vec<String>,
    pub waiting_user_roles: Vec<String>,
    pub settled_tickets: BTreeSet<String>,
}

impl LiveRuntimeState {
    pub fn is_any_role_working(&self) -> bool {
        self.role_activity
            .values()
            .any(|a| *a == RoleActivity::Working)
            || !self.in_flight_roles.is_empty()
    }

    pub fn is_any_role_waiting_user(&self) -> bool {
        self.role_activity
            .values()
            .any(|a| *a == RoleActivity::Review)
            || !self.waiting_user_roles.is_empty()
    }
}

/// Repo-wide daemon + inbox snapshot read once per sync tick and shared across all tasks.
#[derive(Debug, Clone, Default)]
pub struct DaemonRuntimeSnapshot {
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    /// `ticket_id -> (task_id, target_role, latest_status)`
    pub ticket_latest_status: BTreeMap<String, (String, String, String)>,
    /// `ticket_id -> latest DeferredWakeInfo` (for active non-terminal `deferred` tickets)
    pub deferred_by_ticket: BTreeMap<String, DeferredWakeInfo>,
    pub settled_tickets: BTreeSet<String>,
    /// `(task_id, role) -> pending_wake_count`
    pub pending_by_task_role: BTreeMap<(String, String), usize>,
    /// Visible errors from unreadable/oversized `.orbit/inbox/<role>.jsonl` files.
    pub inbox_errors: Vec<String>,
}

/// Read `.orbit/daemon/pid.json`, `.orbit/daemon/effects.jsonl`, and `.orbit/inbox/*.jsonl`
/// once for the whole workspace (`O(1)` file reads regardless of task count).
pub fn load_daemon_runtime_snapshot(root: &Path) -> DaemonRuntimeSnapshot {
    let mut snap = DaemonRuntimeSnapshot::default();

    // 1. Live orbitd daemon liveness from `.orbit/daemon/pid.json`
    let pid_path = root.join(STATE_DIR).join("daemon").join("pid.json");
    if let Ok(raw) = fs::read_to_string(&pid_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        let pid = val
            .get("pid")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        let host = val.get("host").and_then(Value::as_str);
        snap.daemon_pid = pid;
        snap.daemon_running =
            pid.is_some() && evaluate_pid_liveness(pid, host) == LivenessState::Live;
    }

    // 2. Scan `.orbit/daemon/effects.jsonl` once for latest ticket statuses
    for rec in EffectJournal::read_best_effort(root) {
        snap.ticket_latest_status.insert(
            rec.ticket_id.clone(),
            (
                rec.task_id.clone(),
                rec.target_role.clone(),
                rec.status.as_str().to_string(),
            ),
        );
        if rec.status == EffectStatus::Deferred {
            let detail = rec.detail.clone();
            let reason = rec
                .defer_reason
                .clone()
                .unwrap_or_else(|| infer_defer_reason(&detail, None));
            snap.deferred_by_ticket.insert(
                rec.ticket_id.clone(),
                DeferredWakeInfo {
                    ticket_id: rec.ticket_id.clone(),
                    task_id: rec.task_id.clone(),
                    target_role: rec.target_role.clone(),
                    reason,
                    detail,
                    deferred_since_ms: rec.deferred_since_ms,
                    next_retry_at_ms: rec.next_retry_at_ms,
                    consecutive_defers: rec.consecutive_defers,
                },
            );
        } else {
            snap.deferred_by_ticket.remove(&rec.ticket_id);
        }
    }

    for (ticket_id, (_, _, status)) in &snap.ticket_latest_status {
        if matches!(
            status.as_str(),
            "delivered" | "superseded" | "failed" | "unverifiable"
        ) {
            snap.settled_tickets.insert(ticket_id.clone());
        }
    }

    // 3. Scan `.orbit/inbox/<role>.jsonl` via `Storage::read_inbox` (enforces safe size bounds)
    match JsonlDirStorage::open(root, OpenMode::ReadOnly) {
        Ok(ro) => {
            for role in ["planner", "executor", "reviewer", "solo"] {
                match ro.read_inbox(role) {
                    Ok(msgs) => {
                        for msg in msgs
                            .into_iter()
                            .filter(|m| m.kind == "wake" && !snap.settled_tickets.contains(&m.id))
                        {
                            *snap
                                .pending_by_task_role
                                .entry((msg.task_id, role.to_string()))
                                .or_insert(0) += 1;
                        }
                    }
                    Err(e) => snap.inbox_errors.push(format!("{role}: {e}")),
                }
            }
        }
        Err(e) => snap.inbox_errors.push(format!("storage: {e}")),
    }

    snap
}

/// Compute unclaimed-transcript fallback buckets that have **2 or more** live seats lacking
/// an explicit `acp_session_id`. When a bucket is ambiguous, we must NOT broadcast a single
/// newest unclaimed transcript's `working` state across multiple unrelated tasks/panes.
pub fn compute_ambiguous_unclaimed_buckets(
    all_sessions: &[SessionRecord],
    fallback_root: Option<&Path>,
) -> HashSet<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for seat in all_sessions {
        if seat.liveness != LivenessState::Live {
            continue;
        }
        let has_sid = seat
            .acp_session_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        if has_sid {
            continue;
        }
        if let Some(bucket) = unclaimed_fallback_bucket(seat, fallback_root) {
            *counts.entry(bucket).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .filter_map(|(k, n)| (n > 1).then_some(k))
        .collect()
}

pub(super) fn unclaimed_fallback_bucket(
    seat: &SessionRecord,
    fallback_root: Option<&Path>,
) -> Option<String> {
    let harness_raw = seat
        .harness
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let harness =
        orbit_core::v5::acp_catalog::canonicalize_harness_id(&harness_raw).unwrap_or(harness_raw);
    let cwd = seat
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| fallback_root.map(|r| r.to_string_lossy().to_string()))
        .unwrap_or_default();
    match harness.as_str() {
        // Antigravity stores transcripts under `~/.gemini/antigravity-cli/brain/<id>` with no
        // cwd slug in the path, so multiple unbound Antigravity seats share one global bucket.
        "antigravity" | "agy" => Some("antigravity".to_string()),
        "pi" => Some(format!("pi:{cwd}")),
        "claude-code" | "claude" => Some(format!("claude:{cwd}")),
        _ => None,
    }
}

/// Strictly read-only live runtime probe (`<1ms`) for a single task, reusing a pre-loaded
/// [`DaemonRuntimeSnapshot`], repo-wide `all_claimed_sids`, and `ambiguous_unclaimed_buckets`.
pub fn compute_task_live_runtime(
    root: &Path,
    task_id: Option<&str>,
    v5: Option<&TaskStateV5>,
    sessions: &[SessionRecord],
    daemon: &DaemonRuntimeSnapshot,
    all_claimed_sids: &HashSet<String>,
    ambiguous_unclaimed_buckets: &HashSet<String>,
) -> LiveRuntimeState {
    let mut rt = LiveRuntimeState {
        daemon_running: daemon.daemon_running,
        daemon_pid: daemon.daemon_pid,
        settled_tickets: daemon.settled_tickets.clone(),
        ..LiveRuntimeState::default()
    };

    let mut in_flight_roles: HashSet<String> = HashSet::new();
    for (etask, role, status) in daemon.ticket_latest_status.values() {
        if status == "in_flight" && daemon.daemon_running && task_id.is_none_or(|t| t == etask) {
            in_flight_roles.insert(role.clone());
        }
    }
    for dw in daemon.deferred_by_ticket.values() {
        let all_key = (dw.task_id.clone(), dw.target_role.clone());
        let replace_all = rt
            .all_deferred_wakes
            .get(&all_key)
            .is_none_or(|cur| dw.sort_key() >= cur.sort_key());
        if replace_all {
            rt.all_deferred_wakes.insert(all_key, dw.clone());
        }
        if task_id.is_none_or(|t| t == dw.task_id) {
            let replace = rt
                .deferred_wakes
                .get(&dw.target_role)
                .is_none_or(|cur| dw.sort_key() >= cur.sort_key());
            if replace {
                rt.deferred_wakes.insert(dw.target_role.clone(), dw.clone());
            }
        }
    }

    // Avoid double-`working` overlap from daemon wake handoffs: when a sender role calls
    // `orbit handoff` mid-turn before its own ACP turn finishes, `effects.jsonl` briefly has
    // both sender and target `in_flight`. Suppress the sender once a different target role
    // is actively `in_flight` in `effects.jsonl`.
    if in_flight_roles.len() > 1
        && let Some(tid) = task_id
        && let Some(sender_role) = last_handoff_actor_role(root, tid)
        && in_flight_roles.contains(&sender_role)
    {
        in_flight_roles.remove(&sender_role);
    }

    // Probe local harness session transcript files (Antigravity `transcript.jsonl`, Pi session
    // `.jsonl`, Claude Code `.jsonl`) for non-exited seats — using exact `acp_session_id` even
    // when OS PID liveness is `Unverifiable` (e.g. `rex_block`/`herdr_pane`/`tmux_pane` bound
    // inside a sandbox), or unclaimed fallback for `Live` seats when unambiguous.
    let mut transcript_states: BTreeMap<String, HarnessTurnState> = BTreeMap::new();
    let mut waiting_user_roles: HashSet<String> = HashSet::new();
    for seat in sessions {
        if seat.liveness == LivenessState::Exited {
            continue;
        }
        let t_state = probe_harness_session_state_scoped(
            seat,
            all_claimed_sids,
            ambiguous_unclaimed_buckets,
            Some(root),
        );
        transcript_states.insert(seat.role.clone(), t_state);
        match t_state {
            HarnessTurnState::Working => {
                in_flight_roles.insert(seat.role.clone());
            }
            HarnessTurnState::WaitingUser => {
                in_flight_roles.remove(&seat.role);
                waiting_user_roles.insert(seat.role.clone());
            }
            HarnessTurnState::Idle | HarnessTurnState::Unavailable => {}
        }
    }

    // Any role blocked on a pending ACP permission Decision Card is waiting for human approval
    // (`RoleActivity::Review`), NOT actively working — even though `effects.jsonl` keeps the
    // ACP wake ticket `in_flight` while awaiting the card answer.
    if let Some(task) = v5 {
        for role in pending_acp_permission_roles(task) {
            in_flight_roles.remove(&role);
            waiting_user_roles.insert(role);
        }
    }

    in_flight_roles.retain(|r| !waiting_user_roles.contains(r));

    let mut sorted_in_flight: Vec<String> = in_flight_roles.iter().cloned().collect();
    sorted_in_flight.sort();
    rt.in_flight_roles = sorted_in_flight;

    let mut sorted_waiting: Vec<String> = waiting_user_roles.iter().cloned().collect();
    sorted_waiting.sort();
    rt.waiting_user_roles = sorted_waiting;

    for role in ["planner", "executor", "reviewer", "solo"] {
        let pending = if let Some(tid) = task_id {
            daemon
                .pending_by_task_role
                .get(&(tid.to_string(), role.to_string()))
                .copied()
                .unwrap_or(0)
        } else {
            daemon
                .pending_by_task_role
                .iter()
                .filter(|((_, r), _)| r == role)
                .map(|(_, c)| *c)
                .sum()
        };
        if pending > 0 {
            rt.pending_inbox.insert(role.to_string(), pending);
        }
    }

    // Derive live activity per role combining OS PID liveness, local transcript state,
    // daemon effects, inbox & task state.
    let task_running = v5.is_some_and(|t| t.state == WorkState::Running);
    let next_role_hint = v5.map(|t| t.next.to_ascii_lowercase()).unwrap_or_default();

    for role in ["planner", "executor", "reviewer", "solo"] {
        let live_rec = sessions.iter().find(|s| s.role == role);
        let seat_fb = v5.and_then(|t| t.seats.get(role));
        let liveness = if let Some(rec) = live_rec {
            Some(rec.liveness)
        } else {
            seat_fb.map(|s| s.liveness)
        };
        let t_state = transcript_states
            .get(role)
            .copied()
            .unwrap_or(HarnessTurnState::Unavailable);
        let owns_running_slice = v5.is_some_and(|t| {
            t.slices.iter().any(|s| {
                s.state == WorkState::Running
                    && s.owner
                        .as_deref()
                        .is_some_and(|o| o.eq_ignore_ascii_case(role))
            })
        });
        let owns_running_next = task_running && next_role_hint.starts_with(role);
        let pending = rt.pending_inbox.get(role).copied().unwrap_or(0);

        let is_waiting_user = waiting_user_roles.contains(role);
        let activity = match liveness {
            None => RoleActivity::Unbound,
            Some(LivenessState::Exited) => RoleActivity::Exited,
            Some(LivenessState::Unverifiable) => {
                if is_waiting_user {
                    RoleActivity::Review
                } else {
                    match t_state {
                        HarnessTurnState::WaitingUser => RoleActivity::Review,
                        HarnessTurnState::Working => RoleActivity::Working,
                        HarnessTurnState::Idle => {
                            if in_flight_roles.contains(role) {
                                RoleActivity::Working
                            } else if pending > 0 {
                                RoleActivity::Queued
                            } else {
                                RoleActivity::Idle
                            }
                        }
                        HarnessTurnState::Unavailable => {
                            if in_flight_roles.contains(role) {
                                RoleActivity::Working
                            } else if pending > 0 {
                                RoleActivity::Queued
                            } else {
                                RoleActivity::Unverifiable
                            }
                        }
                    }
                }
            }
            Some(LivenessState::Live) => {
                if is_waiting_user {
                    RoleActivity::Review
                } else {
                    match t_state {
                        HarnessTurnState::WaitingUser => RoleActivity::Review,
                        HarnessTurnState::Working => RoleActivity::Working,
                        HarnessTurnState::Idle => {
                            if in_flight_roles.contains(role) {
                                RoleActivity::Working
                            } else if pending > 0 {
                                RoleActivity::Queued
                            } else {
                                RoleActivity::Idle
                            }
                        }
                        HarnessTurnState::Unavailable => {
                            if in_flight_roles.contains(role)
                                || owns_running_slice
                                || owns_running_next
                            {
                                RoleActivity::Working
                            } else if pending > 0 {
                                RoleActivity::Queued
                            } else {
                                RoleActivity::Idle
                            }
                        }
                    }
                }
            }
        };
        rt.role_activity.insert(role.to_string(), activity);
    }

    rt
}

/// Whether a pending Decision Card is an ACP tool-permission prompt (which renders inline
/// with `[PERM]` `a/y/n` controls inside Tab `2` (`Live`) rather than cluttering Board mode).
pub fn is_acp_permission_card(card: &orbit_core::v5::schema::DecisionCard) -> bool {
    let title_lower = card.title.to_ascii_lowercase();
    let prompt_lower = card.prompt.to_ascii_lowercase();
    title_lower.starts_with("acp permission (") || prompt_lower.starts_with("acp agent '")
}

/// Pending Decision Cards that should render on the Board overview (excludes ACP permission
/// prompts, which live exclusively in Tab `2` (`Live`) to keep Board uncluttered).
pub fn board_pending_cards(v5: &TaskStateV5) -> Vec<&orbit_core::v5::schema::DecisionCard> {
    v5.pending_cards()
        .into_iter()
        .filter(|c| !is_acp_permission_card(c))
        .collect()
}

/// Extract roles blocked on a pending ACP permission Decision Card (`ACP permission (<role>): ...`).
pub fn pending_acp_permission_roles(v5: &TaskStateV5) -> Vec<String> {
    let mut roles = Vec::new();
    for card in v5.pending_cards() {
        let title_lower = card.title.to_ascii_lowercase();
        if let Some(rest) = title_lower.strip_prefix("acp permission (")
            && let Some((role_raw, _)) = rest.split_once(')')
        {
            let role = role_raw.trim();
            if matches!(role, "planner" | "executor" | "reviewer" | "solo")
                && !roles.iter().any(|r| r == role)
            {
                roles.push(role.to_string());
                continue;
            }
        }
        let prompt_lower = card.prompt.to_ascii_lowercase();
        for role in ["planner", "executor", "reviewer", "solo"] {
            if prompt_lower.contains(&format!("(role '{role}'")) && !roles.iter().any(|r| r == role)
            {
                roles.push(role.to_string());
            }
        }
    }
    roles
}

/// Strictly read-only live runtime probe (`<1ms`): checks `.orbit/daemon/pid.json`,
/// `.orbit/daemon/effects.jsonl`, `.orbit/inbox/<role>.jsonl`, and freshly evaluated OS PIDs
/// in `sessions` + active task/slice state.
pub fn load_live_runtime(
    root: &Path,
    task_id: Option<&str>,
    v5: Option<&TaskStateV5>,
    sessions: &[SessionRecord],
) -> LiveRuntimeState {
    let daemon = load_daemon_runtime_snapshot(root);
    let mut all_sessions = load_all_sessions(root);
    for s in sessions {
        if !all_sessions
            .iter()
            .any(|e| e.task_id == s.task_id && e.role == s.role && e.session_id == s.session_id)
        {
            all_sessions.push(s.clone());
        }
    }
    let all_claimed_sids: HashSet<String> = all_sessions
        .iter()
        .filter_map(|s| s.acp_session_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let ambiguous_buckets = compute_ambiguous_unclaimed_buckets(&all_sessions, Some(root));
    compute_task_live_runtime(
        root,
        task_id,
        v5,
        sessions,
        &daemon,
        &all_claimed_sids,
        &ambiguous_buckets,
    )
}

fn last_handoff_actor_role(root: &Path, task_id: &str) -> Option<String> {
    let ev_path = root
        .join(STATE_DIR)
        .join("tasks")
        .join(task_id)
        .join("events.jsonl");
    let raw = fs::read_to_string(&ev_path).ok()?;
    for line in raw.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed)
            && val.get("kind").and_then(Value::as_str) == Some("handoff")
            && let Some(actor) = val.get("actor").and_then(Value::as_str)
        {
            let role = actor
                .split('/')
                .next()
                .unwrap_or(actor)
                .trim()
                .to_ascii_lowercase();
            if !role.is_empty() {
                return Some(role);
            }
        }
    }
    None
}
