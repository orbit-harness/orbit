use super::*;
use orbit_core::v5::seat_status::{
    SeatRuntimeState, SeatRuntimeStatus, SeatStatusSource, list_seat_statuses,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleActivity {
    Working,
    Blocked,
    Stalled,
    Crashed,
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
            Self::Blocked => "blocked",
            Self::Stalled => "stalled",
            Self::Crashed => "crashed",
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
    pub target_seat: Option<String>,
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

type RuntimeIndex = std::sync::Arc<BTreeMap<String, Vec<SeatRuntimeStatus>>>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveRuntimeState {
    /// Shared across tasks and the Live sidebar for one refresh.
    pub seat_reports: RuntimeIndex,
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    pub seat_status_detail: BTreeMap<String, SeatRuntimeStatus>,
    pub role_activity: BTreeMap<String, RoleActivity>,
    pub pending_inbox: BTreeMap<String, usize>,
    pub deferred_wakes: BTreeMap<String, DeferredWakeInfo>,
    /// Repo-wide active deferred wakes keyed by `(task_id, role or seat)` for multi-task Live views.
    pub all_deferred_wakes: BTreeMap<(String, String), DeferredWakeInfo>,
    pub in_flight_roles: Vec<String>,
    pub waiting_user_roles: Vec<String>,
    pub settled_tickets: BTreeSet<String>,
    pub in_flight_tickets: BTreeSet<String>,
}

impl LiveRuntimeState {
    pub fn attention(&self) -> Option<RoleActivity> {
        [
            RoleActivity::Crashed,
            RoleActivity::Stalled,
            RoleActivity::Blocked,
        ]
        .into_iter()
        .find(|a| self.role_activity.values().any(|v| v == a))
    }
    pub fn is_any_role_working(&self) -> bool {
        self.role_activity
            .values()
            .any(|a| *a == RoleActivity::Working)
            || !self.in_flight_roles.is_empty()
    }

    pub fn is_any_role_waiting_user(&self) -> bool {
        self.needs_review() || self.attention().is_some()
    }

    pub fn needs_review(&self) -> bool {
        self.role_activity
            .values()
            .any(|a| *a == RoleActivity::Review)
            || !self.waiting_user_roles.is_empty()
    }
}

/// Repo-wide daemon + inbox snapshot read once per sync tick and shared across all tasks.
#[derive(Debug, Clone, Default)]
pub struct DaemonRuntimeSnapshot {
    /// Shared across tasks and the Live sidebar for one refresh.
    pub seat_reports: RuntimeIndex,
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    /// `ticket_id -> (task_id, target_role, latest_status)`
    pub ticket_latest_status: BTreeMap<String, (String, String, String)>,
    /// `ticket_id -> latest DeferredWakeInfo` (for active non-terminal `deferred` tickets)
    pub deferred_by_ticket: BTreeMap<String, DeferredWakeInfo>,
    pub settled_tickets: BTreeSet<String>,
    pub in_flight_tickets: BTreeSet<String>,
    /// `(task_id, role) -> pending_wake_count`
    pub pending_by_task_role: BTreeMap<(String, String), usize>,
    /// Visible errors from unreadable/oversized `.orbit/inbox/<role>.jsonl` files.
    pub inbox_errors: Vec<String>,
}

/// Discover valid role inbox tokens from `.orbit/inbox/*.jsonl` (union with built-in roles)
/// so custom roles (e.g. `tracker`, `security_reviewer`) are scanned without hardcoding.
fn discover_inbox_role_names(root: &Path) -> Vec<String> {
    let mut roles: BTreeSet<String> = orbit_core::v5::roles::builtin_roles()
        .into_iter()
        .map(|s| s.id)
        .collect();
    let inbox_dir = root.join(orbit_core::v5::schema::V5_INBOX_DIR);
    if let Ok(entries) = fs::read_dir(&inbox_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if stem.is_empty() || stem.starts_with('.') {
                continue;
            }
            if orbit_core::v5::roles::is_valid_inbox_role(stem) {
                roles.insert(stem.to_string());
            }
        }
    }
    roles.into_iter().collect()
}

/// Dynamic role/seat keys relevant for live runtime rendering: built-in roles, bound seat keys,
/// task seat map entries, and daemon ticket roles for the active task.
fn live_role_keys(
    sessions: &[SessionRecord],
    v5: Option<&TaskStateV5>,
    daemon: &DaemonRuntimeSnapshot,
    task_id: Option<&str>,
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for spec in orbit_core::v5::roles::builtin_roles() {
        keys.push(spec.id);
    }
    for s in sessions {
        let key = s.seat_key();
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    if let Some(t) = v5 {
        for seat in t.seats.values() {
            let key = seat.seat_key();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    for (task, role, _) in daemon.ticket_latest_status.values() {
        if task_id.is_none_or(|t| t == task) && !keys.contains(role) {
            keys.push(role.clone());
        }
    }
    for dw in daemon.deferred_by_ticket.values() {
        if task_id.is_none_or(|t| t == dw.task_id) && !keys.contains(&dw.target_role) {
            keys.push(dw.target_role.clone());
        }
    }
    for (task, role) in daemon.pending_by_task_role.keys() {
        if task_id.is_none_or(|t| t == task) && !keys.contains(role) {
            keys.push(role.clone());
        }
    }
    keys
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
                    target_seat: rec.session_id.clone(),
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
        } else if status == "in_flight" && snap.daemon_running {
            snap.in_flight_tickets.insert(ticket_id.clone());
        }
    }

    // 3. Scan `.orbit/inbox/<role>.jsonl` via `Storage::read_inbox` (enforces safe size bounds)
    match JsonlDirStorage::open(root, OpenMode::ReadOnly) {
        Ok(ro) => {
            for role in discover_inbox_role_names(root) {
                match ro.read_inbox(&role) {
                    Ok(msgs) => {
                        for msg in msgs.into_iter().filter(|m| {
                            matches!(m.kind.as_str(), "wake" | "notify")
                                && !snap.settled_tickets.contains(&m.id)
                        }) {
                            *snap
                                .pending_by_task_role
                                .entry((msg.task_id, role.clone()))
                                .or_insert(0) += 1;
                        }
                    }
                    Err(e) => snap.inbox_errors.push(format!("{role}: {e}")),
                }
            }
        }
        Err(e) => snap.inbox_errors.push(format!("storage: {e}")),
    }

    let mut reports = BTreeMap::new();
    for seat in load_all_sessions(root) {
        reports
            .entry(seat.task_id)
            .or_insert_with_key(|tid| list_seat_statuses(root, tid).unwrap_or_default());
    }
    snap.seat_reports = reports.into();
    snap
}

/// Lookup the hook/termd-reported `agent_session_id` persisted in `daemon.seat_reports` for
/// an exact `(task_id, seat_key, session_id)` match (even after the 10-minute freshness TTL).
fn reported_agent_session_id<'a>(
    seat: &SessionRecord,
    daemon: &'a DaemonRuntimeSnapshot,
) -> Option<&'a str> {
    let key = seat.seat_key();
    daemon
        .seat_reports
        .get(&seat.task_id)?
        .iter()
        .find(|s| s.seat_key == key && s.session_id == seat.session_id)
        .and_then(|s| s.agent_session_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Collect all claimed harness session IDs across `all_sessions`, combining explicit
/// `seat.acp_session_id` values with matching hook-reported `seat_status.agent_session_id`
/// values so stale (>10m idle) hooked seats stay pinned and never bleed onto other seats.
pub fn collect_claimed_session_ids(
    all_sessions: &[SessionRecord],
    daemon: &DaemonRuntimeSnapshot,
) -> HashSet<String> {
    let mut claimed = HashSet::new();
    for seat in all_sessions {
        if let Some(sid) = seat
            .acp_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            claimed.insert(sid.to_string());
        }
        if let Some(agent_sid) = reported_agent_session_id(seat, daemon) {
            claimed.insert(agent_sid.to_string());
        }
    }
    claimed
}

/// Compute unclaimed-transcript fallback buckets that have **2 or more** live seats lacking
/// an explicit `acp_session_id`. When a bucket is ambiguous, we must NOT broadcast a single
/// newest unclaimed transcript's `working` state across multiple unrelated tasks/panes.
pub fn compute_ambiguous_unclaimed_buckets(
    all_sessions: &[SessionRecord],
    fallback_root: Option<&Path>,
) -> HashSet<String> {
    compute_ambiguous_unclaimed_buckets_with_reports(
        all_sessions,
        &DaemonRuntimeSnapshot::default(),
        fallback_root,
    )
}

/// Like [`compute_ambiguous_unclaimed_buckets`], also excluding live seats whose exact
/// harness session ID is already known via a matching `seat_status.agent_session_id`.
pub fn compute_ambiguous_unclaimed_buckets_with_reports(
    all_sessions: &[SessionRecord],
    daemon: &DaemonRuntimeSnapshot,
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
            .is_some_and(|s| !s.is_empty())
            || reported_agent_session_id(seat, daemon).is_some();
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
        "pi" => Some(format!(
            "pi:{}",
            orbit_core::v5::pi_sessions::pi_cwd_slug(&cwd)
        )),
        "claude-code" | "claude" => Some(format!("claude:{cwd}")),
        _ => None,
    }
}

// The writer arbitrates ACP vs hook and sequence-checks watchdog transitions.
// Never revive a replaced session, or let a probe-only delivery stamp hide a transcript.
pub(crate) fn runtime_activity(s: &SeatRuntimeStatus, now: u64) -> Option<RoleActivity> {
    if s.state == SeatRuntimeState::Idle && s.last_event == "session_end" {
        return Some(RoleActivity::Exited);
    }
    if s.source == SeatStatusSource::Daemon {
        return match s.state {
            SeatRuntimeState::Crashed => Some(RoleActivity::Crashed),
            SeatRuntimeState::Stalled => Some(RoleActivity::Stalled),
            _ => None,
        };
    }
    if !orbit_core::v5::seat_status::is_seat_status_fresh(s, now)
        || (s.source == SeatStatusSource::Probe && s.last_event.is_empty())
    {
        return None;
    }
    Some(match s.state {
        SeatRuntimeState::Working => RoleActivity::Working,
        SeatRuntimeState::Blocked => RoleActivity::Blocked,
        SeatRuntimeState::Idle => RoleActivity::Idle,
        SeatRuntimeState::Stalled => RoleActivity::Stalled,
        SeatRuntimeState::Crashed => RoleActivity::Crashed,
    })
}

fn with_transcript(
    direct: Option<RoleActivity>,
    agy_permission: bool,
    probe: impl FnOnce() -> HarnessTurnState,
) -> Option<RoleActivity> {
    if direct.is_some() && !agy_permission {
        return direct;
    }
    match probe() {
        HarnessTurnState::WaitingUser => Some(RoleActivity::Review),
        HarnessTurnState::Working => Some(RoleActivity::Working),
        HarnessTurnState::Idle if !agy_permission => Some(RoleActivity::Idle),
        _ => direct,
    }
}

fn merge_seat_status(rt: &mut LiveRuntimeState, s: SeatRuntimeStatus) {
    if let Some(d) = &s.deferred
        && !rt.settled_tickets.contains(&d.ticket_id)
        && !rt.in_flight_tickets.contains(&d.ticket_id)
    {
        let role = s
            .seat_key
            .split(':')
            .next()
            .unwrap_or(&s.seat_key)
            .to_owned();
        let dw = DeferredWakeInfo {
            ticket_id: d.ticket_id.clone(),
            task_id: s.task_id.clone(),
            target_role: role.clone(),
            target_seat: Some(s.session_id.clone()),
            reason: d.reason.clone(),
            detail: d.detail.clone(),
            deferred_since_ms: Some(d.deferred_since_ms),
            next_retry_at_ms: Some(d.next_retry_at_ms),
            consecutive_defers: Some(d.consecutive_defers),
        };
        rt.deferred_wakes.retain(|_, v| v.ticket_id != d.ticket_id);
        rt.deferred_wakes.insert(s.seat_key.clone(), dw.clone());
        for key in [role, s.seat_key.clone()] {
            let k = (s.task_id.clone(), key);
            if rt
                .all_deferred_wakes
                .get(&k)
                .is_none_or(|v| v.ticket_id == d.ticket_id || v.sort_key() <= dw.sort_key())
            {
                rt.all_deferred_wakes.insert(k, dw.clone());
            }
        }
    }
    let now = orbit_core::v5::acp_events::now_epoch_ms();
    if orbit_core::v5::seat_status::is_seat_status_fresh(&s, now)
        || orbit_core::v5::seat_status::is_unacked_fresh(&s, now)
    {
        rt.seat_status_detail.insert(s.seat_key.clone(), s);
    }
}

pub(crate) fn background_runtime(
    tid: &str,
    seats: &[&SessionRecord],
    selected: &LiveRuntimeState,
) -> LiveRuntimeState {
    let mut rt = LiveRuntimeState {
        daemon_running: selected.daemon_running,
        daemon_pid: selected.daemon_pid,
        settled_tickets: selected.settled_tickets.clone(),
        in_flight_tickets: selected.in_flight_tickets.clone(),
        ..Default::default()
    };
    let now = orbit_core::v5::acp_events::now_epoch_ms();
    for s in selected.seat_reports.get(tid).into_iter().flatten() {
        if let Some(seat) = seats
            .iter()
            .find(|seat| seat.session_id == s.session_id && seat.seat_key() == s.seat_key)
        {
            let activity = match runtime_activity(s, now) {
                Some(a @ (RoleActivity::Crashed | RoleActivity::Stalled)) => a,
                _ if seat.liveness == LivenessState::Exited => RoleActivity::Exited,
                a => a.unwrap_or(RoleActivity::Idle),
            };
            rt.role_activity.insert(s.seat_key.clone(), activity);
            merge_seat_status(&mut rt, s.clone());
        }
    }
    for (key, d) in &selected.all_deferred_wakes {
        if key.0 == tid {
            rt.all_deferred_wakes
                .entry(key.clone())
                .or_insert_with(|| d.clone());
        }
    }
    rt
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
        seat_reports: daemon.seat_reports.clone(),
        daemon_running: daemon.daemon_running,
        daemon_pid: daemon.daemon_pid,
        settled_tickets: daemon.settled_tickets.clone(),
        in_flight_tickets: daemon.in_flight_tickets.clone(),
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
            let defer_key = dw
                .target_seat
                .as_deref()
                .and_then(|ts| {
                    sessions
                        .iter()
                        .find(|s| s.session_id == ts || s.seat_key() == ts)
                        .map(SessionRecord::seat_key)
                })
                .unwrap_or_else(|| dw.target_role.clone());
            let replace = rt
                .deferred_wakes
                .get(&defer_key)
                .is_none_or(|cur| dw.sort_key() >= cur.sort_key());
            if replace {
                rt.deferred_wakes.insert(defer_key, dw.clone());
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

    let mut matched_agent_sids: BTreeMap<String, String> = BTreeMap::new();
    if let Some(tid) = task_id
        && !v5.is_some_and(|t| t.state.is_terminal())
    {
        let reports = daemon
            .seat_reports
            .get(tid)
            .cloned()
            .unwrap_or_else(|| list_seat_statuses(root, tid).unwrap_or_default());
        for mut s in reports {
            if s.deferred.as_ref().is_some_and(|d| {
                daemon
                    .ticket_latest_status
                    .get(&d.ticket_id)
                    .is_some_and(|(task, _, state)| task != tid || state != "deferred")
            }) {
                s.deferred = None;
            }
            let bound = sessions
                .iter()
                .find(|seat| seat.task_id == tid && seat.seat_key() == s.seat_key)
                .map(|seat| &seat.session_id)
                .or_else(|| v5?.seats.get(&s.seat_key).map(|seat| &seat.session_id));
            if bound == Some(&s.session_id) {
                if let Some(agent_sid) = s
                    .agent_session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    matched_agent_sids.insert(s.seat_key.clone(), agent_sid.to_string());
                }
                merge_seat_status(&mut rt, s)
            }
        }
    }
    let now = orbit_core::v5::acp_events::now_epoch_ms();
    let mut verified: BTreeMap<_, _> = rt
        .seat_status_detail
        .iter()
        .filter_map(|(key, s)| runtime_activity(s, now).map(|a| (key.clone(), a)))
        .collect();
    let mut waiting_user_roles = HashSet::new();
    for seat in sessions {
        let key = seat.seat_key();
        let direct = verified.get(&key).copied();
        let agy_permission = direct == Some(RoleActivity::Working)
            && rt.seat_status_detail.get(&key).is_some_and(|st| {
                st.source == SeatStatusSource::Hook
                    && matches!(
                        seat.harness.as_deref().unwrap_or(st.harness.as_str()),
                        "antigravity" | "agy"
                    )
            });
        if seat.liveness != LivenessState::Exited
            && let Some(a) = with_transcript(direct, agy_permission, || {
                // If `seat.acp_session_id` is unset (typical for local terminal / native_termd
                // seats) and a matching hook-reported `agent_session_id` is persisted in
                // `.orbit/seat-status/`, reuse it for exact transcript lookup even after the
                // 10-minute freshness TTL expires.
                let has_explicit_sid = seat
                    .acp_session_id
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                if !has_explicit_sid
                    && let Some(agent_sid) = matched_agent_sids
                        .get(&key)
                        .map(String::as_str)
                        .or_else(|| reported_agent_session_id(seat, daemon))
                {
                    let mut pinned = seat.clone();
                    pinned.acp_session_id = Some(agent_sid.to_string());
                    return probe_harness_session_state_scoped(
                        &pinned,
                        all_claimed_sids,
                        ambiguous_unclaimed_buckets,
                        Some(root),
                    );
                }
                probe_harness_session_state_scoped(
                    seat,
                    all_claimed_sids,
                    ambiguous_unclaimed_buckets,
                    Some(root),
                )
            })
        {
            verified.insert(key.clone(), a);
        }
        if let Some(activity) = verified.get(&key) {
            if *activity == RoleActivity::Working && seat.liveness != LivenessState::Exited {
                in_flight_roles.insert(key.clone());
            } else {
                in_flight_roles.remove(&key);
            }
            if *activity == RoleActivity::Review {
                waiting_user_roles.insert(key);
            }
        }
    }
    // A role-level journal entry cannot overrule verified slotted seats.
    in_flight_roles.retain(|key| {
        !sessions.iter().any(|s| s.role == *key && s.slot.is_some())
            || sessions
                .iter()
                .any(|s| s.role == *key && !verified.contains_key(&s.seat_key()))
            || verified.get(key) == Some(&RoleActivity::Working)
    });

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

    let role_keys = live_role_keys(sessions, v5, daemon, task_id);
    let pending_for = |role_key: &str| -> usize {
        if let Some(tid) = task_id {
            if let Some(count) = daemon
                .pending_by_task_role
                .get(&(tid.to_string(), role_key.to_string()))
            {
                return *count;
            }
            let base = role_key.split(':').next().unwrap_or(role_key);
            return daemon
                .pending_by_task_role
                .get(&(tid.to_string(), base.to_string()))
                .copied()
                .unwrap_or(0);
        }
        let base = role_key.split(':').next().unwrap_or(role_key);
        daemon
            .pending_by_task_role
            .iter()
            .filter(|((_, r), _)| r == role_key || r == base)
            .map(|(_, c)| *c)
            .sum()
    };
    for role in &role_keys {
        let pending = pending_for(role);
        if pending > 0 {
            rt.pending_inbox.insert(role.clone(), pending);
        }
    }

    // Derive live activity per role/seat combining OS PID liveness, local transcript state,
    // daemon effects, inbox & task state.
    let task_running = v5.is_some_and(|t| t.state == WorkState::Running);
    let next_role_hint = v5
        .and_then(|t| t.next.split_whitespace().next())
        .unwrap_or_default()
        .trim_end_matches(':')
        .to_ascii_lowercase();

    for role in &role_keys {
        let base_role = role.split(':').next().unwrap_or(role.as_str());
        let live_rec = sessions.iter().find(|s| s.seat_key() == *role);
        let seat_fb = v5.and_then(|t| t.seats.get(role));
        let liveness = if let Some(rec) = live_rec {
            Some(rec.liveness)
        } else {
            seat_fb.map(|s| s.liveness)
        };

        let owns_running_slice = v5.is_some_and(|t| {
            t.slices.iter().any(|s| {
                s.state == WorkState::Running
                    && s.owner.as_deref().is_some_and(|o| {
                        o.eq_ignore_ascii_case(role) || o.eq_ignore_ascii_case(base_role)
                    })
            })
        });
        let owns_running_next = task_running
            && (next_role_hint == *role
                || live_rec.is_some_and(|s| s.session_id.eq_ignore_ascii_case(&next_role_hint)));
        let pending = rt.pending_inbox.get(role).copied().unwrap_or(0);
        let is_in_flight = in_flight_roles.contains(role) || in_flight_roles.contains(base_role);

        let is_waiting_user =
            waiting_user_roles.contains(role) || waiting_user_roles.contains(base_role);
        let observed = verified.get(role).copied();
        let activity = match (liveness, observed) {
            (None, _) => RoleActivity::Unbound,
            (_, Some(a @ (RoleActivity::Crashed | RoleActivity::Stalled))) => a,
            (Some(LivenessState::Exited), _) | (_, Some(RoleActivity::Exited)) => {
                RoleActivity::Exited
            }
            _ if is_waiting_user => RoleActivity::Review,
            (_, Some(RoleActivity::Idle)) if is_in_flight => RoleActivity::Working,
            (_, Some(RoleActivity::Idle)) if pending > 0 => RoleActivity::Queued,
            (_, Some(a)) => a,
            _ if is_in_flight => RoleActivity::Working,
            (Some(LivenessState::Live), _) if owns_running_slice || owns_running_next => {
                RoleActivity::Working
            }
            _ if pending > 0 => RoleActivity::Queued,
            (Some(LivenessState::Unverifiable), _) => RoleActivity::Unverifiable,
            (Some(LivenessState::Live), _) => RoleActivity::Idle,
        };
        rt.role_activity.insert(role.clone(), activity);
    }

    // For base role keys (no `:`) with no direct seat entry, aggregate activity from any bound
    // slotted seats (`<role>:<slot>`) so Live-tab role groups never falsely render `Unbound`.
    let activity_rank = |a: RoleActivity| -> u8 {
        match a {
            RoleActivity::Working => 9,
            RoleActivity::Crashed => 8,
            RoleActivity::Stalled => 7,
            RoleActivity::Blocked => 6,
            RoleActivity::Review => 5,
            RoleActivity::Queued => 4,
            RoleActivity::Idle => 3,
            RoleActivity::Unverifiable => 2,
            RoleActivity::Exited => 1,
            RoleActivity::Unbound => 0,
        }
    };
    let slotted_entries: Vec<(String, RoleActivity)> = rt
        .role_activity
        .iter()
        .filter(|(k, _)| k.contains(':'))
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    for (seat_key, act) in slotted_entries {
        if let Some((base, _)) = seat_key.split_once(':') {
            let cur = rt
                .role_activity
                .get(base)
                .copied()
                .unwrap_or(RoleActivity::Unbound);
            if !sessions.iter().any(|s| s.seat_key() == base)
                && activity_rank(act) > activity_rank(cur)
            {
                rt.role_activity.insert(base.to_string(), act);
            }
        }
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
    fn push_unique(roles: &mut Vec<String>, raw: &str) {
        let role = raw.trim();
        if !role.is_empty() && !roles.iter().any(|r| r == role) {
            roles.push(role.to_string());
        }
    }
    let mut roles = Vec::new();
    for card in v5.pending_cards() {
        let title_lower = card.title.to_ascii_lowercase();
        if let Some(rest) = title_lower.strip_prefix("acp permission (")
            && let Some((role_raw, _)) = rest.split_once(')')
        {
            push_unique(&mut roles, role_raw);
            continue;
        }
        let prompt_lower = card.prompt.to_ascii_lowercase();
        if let Some(idx) = prompt_lower.find("(role '") {
            let after = &prompt_lower[idx + "(role '".len()..];
            if let Some(end) = after.find('\'') {
                push_unique(&mut roles, &after[..end]);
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
    let all_claimed_sids = collect_claimed_session_ids(&all_sessions, &daemon);
    let ambiguous_buckets =
        compute_ambiguous_unclaimed_buckets_with_reports(&all_sessions, &daemon, Some(root));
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

#[cfg(test)]
mod runtime_tests {
    use super::*;
    use orbit_core::{
        storage::CreateTaskRequest,
        v5::{
            acp_events::now_epoch_ms,
            seat_status::{LiveDeferralState, upsert_seat_status, write_seat_status},
            sessions::{BindRoleRequest, TransportKind, bind_role},
        },
    };

    #[test]
    fn runtime_separates_slots_and_overrides_frozen_countdowns() {
        let dir = std::env::temp_dir().join(format!(
            "orbit-seat-ui-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("demo", "runtime", "planner/p"))
            .unwrap();
        let seats = ["a", "b"].map(|slot| {
            bind_role(
                &root,
                BindRoleRequest {
                    task_id: "demo".into(),
                    role: format!("executor:{slot}"),
                    session_id: format!("executor/{slot}"),
                    transport: TransportKind::TmuxPane,
                    harness: Some("codex".into()),
                    pid: Some(std::process::id()),
                    cwd: Some(root.display().to_string()),
                    handle: None,
                    host: None,
                    acp_session_id: None,
                    model: None,
                    thinking: None,
                    replace: false,
                    liveness_override: None,
                },
                2.0,
            )
            .unwrap()
        });
        let mut task = db.get_task("demo").unwrap();
        let now = now_epoch_ms();
        let mut a = SeatRuntimeStatus::new(
            &seats[0],
            SeatRuntimeState::Working,
            SeatStatusSource::Hook,
            now,
        );
        let mut b = SeatRuntimeStatus::new(
            &seats[1],
            SeatRuntimeState::Idle,
            SeatStatusSource::Hook,
            now,
        );
        a.deferred = Some(LiveDeferralState {
            ticket_id: "ticket".into(),
            reason: "busy".into(),
            detail: "busy".into(),
            deferred_since_ms: now - 30000,
            next_retry_at_ms: now + 3000,
            consecutive_defers: 10,
        });
        write_seat_status(&root, &a).unwrap();
        write_seat_status(&root, &b).unwrap();
        let mut daemon = DaemonRuntimeSnapshot {
            daemon_running: true,
            ..Default::default()
        };
        daemon.deferred_by_ticket.insert(
            "ticket".into(),
            DeferredWakeInfo {
                ticket_id: "ticket".into(),
                task_id: "demo".into(),
                target_role: "executor".into(),
                target_seat: Some(seats[0].session_id.clone()),
                reason: "busy".into(),
                detail: String::new(),
                deferred_since_ms: Some(now - 30000),
                next_retry_at_ms: Some(now - 5000),
                consecutive_defers: Some(1),
            },
        );
        let snapshot = |task: &TaskStateV5| {
            compute_task_live_runtime(
                &root,
                Some("demo"),
                Some(task),
                &seats,
                &daemon,
                &HashSet::new(),
                &HashSet::from(["codex".into()]),
            )
        };
        let rt = snapshot(&task);
        assert_eq!(rt.role_activity["executor:a"], RoleActivity::Working);
        assert_eq!(rt.role_activity["executor:b"], RoleActivity::Idle);
        assert_eq!(rt.role_activity["executor"], RoleActivity::Working);
        assert_eq!(
            rt.deferred_wakes["executor:a"].compact_label(now, true, false),
            "deferred (busy) · retry in 3s"
        );
        assert_eq!(
            rt.all_deferred_wakes[&("demo".into(), "executor".into())].consecutive_defers,
            Some(10)
        );
        // Once a previously deferred ticket transitions to in_flight, suppress the stale deferred badge.
        let mut in_flight_daemon = daemon.clone();
        in_flight_daemon.deferred_by_ticket.remove("ticket");
        in_flight_daemon.in_flight_tickets.insert("ticket".into());
        let rt_in_flight = compute_task_live_runtime(
            &root,
            Some("demo"),
            Some(&task),
            &seats,
            &in_flight_daemon,
            &HashSet::new(),
            &HashSet::from(["codex".into()]),
        );
        assert!(
            !rt_in_flight.deferred_wakes.contains_key("executor:a"),
            "in-flight ticket must not keep showing stale deferred badge from seat-status"
        );
        task.next = "executor:b — run".into();
        task.state = WorkState::Running;
        assert_eq!(
            snapshot(&task).role_activity["executor:b"],
            RoleActivity::Idle
        );
        a.source = SeatStatusSource::Acp;
        a.state = SeatRuntimeState::Blocked;
        assert!(upsert_seat_status(&root, a.clone()).unwrap());
        a.source = SeatStatusSource::Hook;
        a.state = SeatRuntimeState::Working;
        assert!(!upsert_seat_status(&root, a).unwrap());
        assert_eq!(
            snapshot(&task).role_activity["executor:a"],
            RoleActivity::Blocked
        );
        let direct = runtime_activity(&b, now);
        assert_eq!(
            with_transcript(direct, false, || panic!("fresh hook must bypass probe")),
            Some(RoleActivity::Idle)
        );
        b.updated_at_ms = 0;
        b.unacked = true;
        b.delivered_at_ms = Some(now.saturating_sub(30_000));
        write_seat_status(&root, &b).unwrap();
        assert!(
            snapshot(&task)
                .seat_status_detail
                .get("executor:b")
                .is_some_and(|st| st.unacked),
            "recently delivered unacked wake on long-idle seat must remain visible"
        );
        b.delivered_at_ms = None;
        write_seat_status(&root, &b).unwrap();
        assert!(
            !snapshot(&task)
                .seat_status_detail
                .contains_key("executor:b")
        );
        assert_eq!(
            with_transcript(runtime_activity(&b, now), false, || {
                HarnessTurnState::Working
            }),
            Some(RoleActivity::Working)
        );
        assert_eq!(
            with_transcript(Some(RoleActivity::Working), true, || {
                HarnessTurnState::WaitingUser
            }),
            Some(RoleActivity::Review)
        );
        b.session_id = "executor/old".into();
        b.state = SeatRuntimeState::Crashed;
        b.source = SeatStatusSource::Daemon;
        write_seat_status(&root, &b).unwrap();
        assert!(
            !snapshot(&task)
                .seat_status_detail
                .contains_key("executor:b")
        );
        assert_eq!(
            db.get_task("demo").unwrap().board_revision,
            task.board_revision
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
