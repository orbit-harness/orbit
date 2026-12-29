//! Transparent v5/v4 storage adapter for `orbit-tui`.
//!
//! Guarantees (RFC 0002 §2.2 & Slice 2C):
//! - Passive reads ALWAYS open `JsonlDirStorage` in `OpenMode::ReadOnly` (never mutating disk
//!   or truncating torn JSONL tails).
//! - On v5 tasks/repos, mutations (`handoff`, `decide`, `release`, `answer_card`) execute
//!   natively in Rust via `JsonlDirStorage` with ZERO `coord.py` subprocess spawning.
//! - Unmigrated v4 repos continue to load via native Rust v4 reader and mutate via `CoordBridge`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orbit_actions::{
    AnswerCardAction as SharedAnswerCardAction, DecideAction, HandoffAction, ModeAction,
    ReleaseAction, WakeRoleAction as SharedWakeRoleAction, WakeRoleOutcome, WakeTriggerPolicy,
};
use orbit_core::OrbitError;
use orbit_core::effects::{EffectJournal, EffectStatus, infer_defer_reason};
use orbit_core::model::GlobalStatus;
use orbit_core::root::STATE_DIR;
use orbit_core::storage::{JsonlDirStorage, OpenMode, Storage};
use orbit_core::v4::reader::{is_valid_session, is_valid_task_id, sha256_hex};
use orbit_core::v4::{
    CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest, read_global_status,
};
use orbit_core::v5::evaluate_pid_liveness;
use orbit_core::v5::schema::{
    CardStatus, ExecutionMode, LivenessState, TaskStateV5, V5_CLAIMS_REL, V5_SESSIONS_REL,
    V5_STATE_FILE, WorkState,
};
use orbit_core::v5::sessions::{SessionRecord, UnbindRoleRequest, list_sessions};
use serde_json::Value;

use crate::app::MutationOutcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToggleModeAction {
    pub task_id: String,
    pub target_mode: ExecutionMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeRoleAction {
    pub task_id: String,
    pub role: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnbindSeatAction {
    pub task_id: String,
    pub role: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardAnswerAction {
    pub task_id: String,
    pub card_id: String,
    pub actor: String,
    pub status: CardStatus,
    pub value: Value,
    pub note: Option<String>,
}

pub fn is_v5_task(root: &Path, task_id: &str) -> bool {
    root.join(STATE_DIR)
        .join("tasks")
        .join(task_id)
        .join(V5_STATE_FILE)
        .is_file()
}

pub fn is_v5_repo(root: &Path) -> bool {
    if root.join(V5_CLAIMS_REL).is_file() {
        return true;
    }
    let tasks_dir = root.join(STATE_DIR).join("tasks");
    if let Ok(entries) = fs::read_dir(tasks_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && entry.file_name().to_str().is_some_and(is_valid_task_id)
                && path.join(V5_STATE_FILE).is_file()
            {
                return true;
            }
        }
    }
    false
}

/// Load `GlobalStatus` using v5 `JsonlDirStorage(ReadOnly)` when v5 is present,
/// falling back cleanly to the v4 Markdown reader on unmigrated repos.
pub fn load_status_auto(root: &Path) -> Result<GlobalStatus, OrbitError> {
    if is_v5_repo(root) {
        let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
        ro.global_status(true, false)
    } else {
        read_global_status(root, true, false)
    }
}

/// Load rich v5 task metadata (`cards`, `slices`, `seats`, `execution_mode`) strictly read-only.
pub fn load_v5_task_detail(root: &Path, task_id: &str) -> Option<TaskStateV5> {
    if !is_v5_task(root, task_id) {
        return None;
    }
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).ok()?;
    ro.get_task(task_id).ok()
}

/// Strictly read-only listing of bound `.orbit/sessions.json` seats for a task with live 3-valued liveness.
pub fn load_task_sessions(root: &Path, task_id: &str) -> Vec<SessionRecord> {
    if !is_v5_task(root, task_id) {
        return Vec::new();
    }
    list_sessions(root, Some(task_id)).unwrap_or_default()
}

/// Strictly read-only listing of all bound `.orbit/sessions.json` seats across tasks.
pub fn load_all_sessions(root: &Path) -> Vec<SessionRecord> {
    list_sessions(root, None).unwrap_or_default()
}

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

fn unclaimed_fallback_bucket(seat: &SessionRecord, fallback_root: Option<&Path>) -> Option<String> {
    let harness = seat
        .harness
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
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

/// Live slice-backed progress summary for a numbered stage (`stages/NN_*.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageProgress {
    pub stage_num: u32,
    pub total: usize,
    pub done: usize,
    pub running_codes: Vec<String>,
    pub blocked_codes: Vec<String>,
    pub first_code: String,
    pub last_code: String,
}

impl StageProgress {
    pub fn is_all_done(&self) -> bool {
        self.total > 0 && self.done == self.total
    }

    pub fn short_ratio(&self) -> String {
        format!("{}/{}", self.done, self.total)
    }

    pub fn header_badge(&self, ascii: bool) -> String {
        let dash = if ascii { "-" } else { "–" };
        if !self.running_codes.is_empty() {
            format!(
                "Stage {:02}: {}/{} (running {})",
                self.stage_num,
                self.done,
                self.total,
                self.running_codes.join(",")
            )
        } else if !self.blocked_codes.is_empty() {
            format!(
                "Stage {:02}: {}/{} (blocked {})",
                self.stage_num,
                self.done,
                self.total,
                self.blocked_codes.join(",")
            )
        } else if self.done == self.total {
            let range = if self.first_code == self.last_code {
                self.first_code.clone()
            } else {
                format!("{}{dash}{}", self.first_code, self.last_code)
            };
            format!(
                "Stage {:02}: {}/{} done ({range})",
                self.stage_num, self.done, self.total
            )
        } else {
            format!(
                "Stage {:02}: {}/{} done",
                self.stage_num, self.done, self.total
            )
        }
    }
}

pub fn stage_number_from_stem(stem: &str) -> Option<u32> {
    let digits: String = stem
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok()
}

fn short_slice_code(slice_id: &str) -> String {
    let body = slice_id.strip_prefix("slice_").unwrap_or(slice_id);
    let head = body.split('_').next().unwrap_or(body);
    head.to_ascii_uppercase()
}

fn slice_belongs_to_stage(slice_id: &str, stage_num: u32) -> bool {
    let lower = slice_id.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("slice_") else {
        return false;
    };
    let prefix = stage_num.to_string();
    let Some(after) = rest.strip_prefix(&prefix) else {
        return false;
    };
    // Avoid `slice_10_...` matching Stage 1.
    after.chars().next().is_none_or(|c| !c.is_ascii_digit())
}

/// Derive live stage progress from `v5.slices` for a stage stem (e.g. `05_tui_live_acp_tab`).
pub fn compute_stage_progress(v5: &TaskStateV5, stage_stem: &str) -> Option<StageProgress> {
    compute_stage_progress_for_path(v5, None, stage_stem)
}

/// Parse optional `- **Status:** done|completed` and `- **Progress:** k/n` from the top
/// metadata lines of a stage Markdown file (`stages/NN_*.md`) as a clean fallback when
/// formal `v5.slices` records are absent for that stage.
pub fn parse_stage_file_header(path: &Path) -> (bool, Option<(usize, usize)>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return (false, None);
    };
    let mut header_done = false;
    let mut header_ratio: Option<(usize, usize)> = None;
    for line in raw.lines().take(24) {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("status:") {
            let after = lower
                .split_once("status:")
                .map(|(_, r)| r)
                .unwrap_or("")
                .replace(['*', '`'], " ");
            let first_word = after
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                .find(|w| !w.is_empty())
                .unwrap_or("");
            if matches!(first_word, "done" | "completed" | "complete" | "finished") {
                header_done = true;
            }
        }
        if header_ratio.is_none() && lower.contains("progress:") {
            let after = lower
                .split_once("progress:")
                .map(|(_, r)| r)
                .unwrap_or("")
                .replace(['*', '`'], " ");
            for tok in after.split(|c: char| !(c.is_ascii_digit() || c == '/')) {
                if let Some((a, b)) = tok.split_once('/')
                    && !a.is_empty()
                    && !b.is_empty()
                    && !b.contains('/')
                    && let (Ok(done), Ok(total)) = (a.parse::<usize>(), b.parse::<usize>())
                    && total > 0
                    && done <= total
                {
                    header_ratio = Some((done, total));
                    break;
                }
            }
        }
    }
    (header_done, header_ratio)
}

/// Derive live stage progress for a stage file (`stages/NN_*.md`).
///
/// Primary match: slices from `v5.slices` explicitly referenced by `slice_id` inside `stage_path`
/// (accurately handles track-named slices such as `slice_3b1_*` inside `04_acp_always_on.md`
/// without lumping them into Stage 03).
/// Fallback 1: numeric `slice_<stage_num>*` prefix matching when the file references no slice IDs.
/// Fallback 2: explicit `- **Progress:** k/n` header line inside `stage_path`.
pub fn compute_stage_progress_for_path(
    v5: &TaskStateV5,
    stage_path: Option<&Path>,
    stage_stem: &str,
) -> Option<StageProgress> {
    let stage_num = stage_number_from_stem(stage_stem)?;
    let mut matching: Vec<_> = if let Some(path) = stage_path
        && let Ok(content) = fs::read_to_string(path)
    {
        v5.slices
            .iter()
            .filter(|s| content.contains(&s.slice_id))
            .collect()
    } else {
        Vec::new()
    };
    if matching.is_empty() {
        matching = v5
            .slices
            .iter()
            .filter(|s| slice_belongs_to_stage(&s.slice_id, stage_num))
            .collect();
    }
    if matching.is_empty() {
        if let Some(path) = stage_path
            && let (_, Some((done, total))) = parse_stage_file_header(path)
        {
            return Some(StageProgress {
                stage_num,
                total,
                done,
                running_codes: Vec::new(),
                blocked_codes: Vec::new(),
                first_code: format!("{stage_num}"),
                last_code: format!("{stage_num}"),
            });
        }
        return None;
    }
    let total = matching.len();
    let done = matching
        .iter()
        .filter(|s| s.state == WorkState::Done)
        .count();
    let running_codes: Vec<String> = matching
        .iter()
        .filter(|s| s.state == WorkState::Running)
        .map(|s| short_slice_code(&s.slice_id))
        .collect();
    let blocked_codes: Vec<String> = matching
        .iter()
        .filter(|s| s.state == WorkState::Blocked)
        .map(|s| short_slice_code(&s.slice_id))
        .collect();
    let first_code = short_slice_code(&matching.first()?.slice_id);
    let last_code = short_slice_code(&matching.last()?.slice_id);
    Some(StageProgress {
        stage_num,
        total,
        done,
        running_codes,
        blocked_codes,
        first_code,
        last_code,
    })
}

/// Whether a stage file (`stages/NN_*.md`) should show a completed `✓` mark in Rail/Board.
pub fn stage_is_completed(v5: &TaskStateV5, stage_stem: &str) -> bool {
    stage_is_completed_for_path(v5, None, stage_stem)
}

/// Path-aware completion check matching [`compute_stage_progress_for_path`].
pub fn stage_is_completed_for_path(
    v5: &TaskStateV5,
    stage_path: Option<&Path>,
    stage_stem: &str,
) -> bool {
    let prog = compute_stage_progress_for_path(v5, stage_path, stage_stem);
    let header_done = stage_path.is_some_and(|p| parse_stage_file_header(p).0);
    stage_is_completed_with_progress_and_header(v5, stage_stem, prog.as_ref(), header_done)
}

/// Zero-I/O completion check reusing an already-computed [`StageProgress`].
pub fn stage_is_completed_with_progress(
    v5: &TaskStateV5,
    stage_stem: &str,
    prog: Option<&StageProgress>,
) -> bool {
    stage_is_completed_with_progress_and_header(v5, stage_stem, prog, false)
}

/// Completion check combining live slice progress, active stage number, and optional stage header `Status: done|completed`.
pub fn stage_is_completed_with_progress_and_header(
    v5: &TaskStateV5,
    stage_stem: &str,
    prog: Option<&StageProgress>,
    header_done: bool,
) -> bool {
    let Some(num) = stage_number_from_stem(stage_stem) else {
        return false;
    };
    if let Some(prog) = prog {
        if !prog.is_all_done() {
            return false;
        }
        // Completed if all slices are done AND either it's an earlier stage, header marks done, or task is done/review.
        let active_num = stage_number_from_stem(&v5.stage);
        return header_done
            || active_num.is_none_or(|a| num < a)
            || matches!(v5.state, WorkState::Done | WorkState::Review);
    }
    header_done || stage_number_from_stem(&v5.stage).is_some_and(|active_num| num < active_num)
}

/// Deprecated compatibility helper (`trust.json` has been sunset; `always-on` is enabled directly).
pub fn load_repo_trusted(_root: &Path) -> bool {
    true
}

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
    let Some(home) = std::env::var_os("ORBIT_HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
    else {
        return HarnessTurnState::Unavailable;
    };
    let harness = seat
        .harness
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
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
        "pi" => {
            probe_latest_unclaimed_pi_session_state(&home, effective_cwd.as_deref(), claimed_sids)
        }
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

fn pi_cwd_slug(cwd: &str) -> String {
    let trimmed = cwd.trim().trim_matches('/');
    let slug = trimmed.replace('/', "-");
    format!("--{slug}--")
}

fn find_pi_session_file(home: &Path, cwd: Option<&str>, sid: &str) -> Option<PathBuf> {
    let base = home.join(".pi").join("agent").join("sessions");
    let suffix_under = format!("_{sid}.jsonl");
    let exact = format!("{sid}.jsonl");
    let scan_dir = |dir: &Path| -> Option<PathBuf> {
        let entries = fs::read_dir(dir).ok()?;
        for ent in entries.flatten() {
            let p = ent.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str())
                && (name.ends_with(&suffix_under) || name == exact)
            {
                return Some(p);
            }
        }
        None
    };
    if let Some(c) = cwd
        && let Some(found) = scan_dir(&base.join(pi_cwd_slug(c)))
    {
        return Some(found);
    }
    let dirs = fs::read_dir(&base).ok()?;
    for ent in dirs.flatten() {
        let p = ent.path();
        if p.is_dir()
            && let Some(found) = scan_dir(&p)
        {
            return Some(found);
        }
    }
    None
}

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
    let Some(path) = find_pi_session_file(home, cwd, sid) else {
        return HarnessTurnState::Unavailable;
    };
    classify_pi_session_file(&path, Duration::from_secs(300))
}

fn probe_latest_unclaimed_pi_session_state(
    home: &Path,
    cwd: Option<&str>,
    claimed_sids: &HashSet<String>,
) -> HarnessTurnState {
    let Some(cwd_str) = cwd else {
        return HarnessTurnState::Unavailable;
    };
    let dir = home
        .join(".pi")
        .join("agent")
        .join("sessions")
        .join(pi_cwd_slug(cwd_str));
    let Ok(entries) = fs::read_dir(&dir) else {
        return HarnessTurnState::Unavailable;
    };
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".jsonl") {
            continue;
        }
        if claimed_sids.iter().any(|sid| name.contains(sid.as_str())) {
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
        .map(|(_, path)| classify_pi_session_file(&path, Duration::from_secs(300)))
        .unwrap_or(HarnessTurnState::Unavailable)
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

/// GPFS/NFS-safe mtime/size signature covering both v4 Markdown, v5 JSON SSOT, daemon & inbox files.
pub fn compute_watch_signature(root: &Path) -> String {
    let v4_sig = orbit_core::v4::compute_signature(root);
    if !is_v5_repo(root) {
        return v4_sig;
    }
    let mut parts = vec![v4_sig];
    for rel in [
        V5_CLAIMS_REL,
        V5_SESSIONS_REL,
        ".orbit/daemon/pid.json",
        ".orbit/daemon/effects.jsonl",
        ".orbit/inbox/planner.jsonl",
        ".orbit/inbox/executor.jsonl",
        ".orbit/inbox/reviewer.jsonl",
        ".orbit/inbox/solo.jsonl",
    ] {
        let p = root.join(rel);
        if let Ok(meta) = fs::metadata(&p) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            parts.push(format!("{rel}:{}:{}", meta.len(), mtime));
        }
    }
    let tasks_dir = root.join(STATE_DIR).join("tasks");
    if let Ok(entries) = fs::read_dir(tasks_dir) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| is_valid_task_id(n))
            .collect();
        names.sort();
        for tid in names {
            let sj = root
                .join(STATE_DIR)
                .join("tasks")
                .join(&tid)
                .join(V5_STATE_FILE);
            if let Ok(meta) = fs::metadata(&sj) {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                parts.push(format!("{tid}/state.json:{}:{}", meta.len(), mtime));
            }
        }
    }
    sha256_hex(parts.join("|").as_bytes())
}

fn normalize_v5_actor(by: &str) -> String {
    if is_valid_session(by) {
        by.to_string()
    } else {
        "solo/orbit-tui".to_string()
    }
}

pub fn execute_handoff(root: &Path, req: &HandoffRequest) -> MutationOutcome {
    if is_v5_task(root, &req.task) {
        let res = (|| -> Result<(), OrbitError> {
            let parsed_state = match req.state.as_deref() {
                Some(s) => Some(WorkState::parse_str(s)?),
                None => None,
            };
            let actor = normalize_v5_actor(&req.by);
            let _ = orbit_actions::handoff(
                root,
                HandoffAction {
                    task_id: req.task.clone(),
                    actor,
                    msg: req.msg.clone(),
                    expected_revision: req.expected.clone(),
                    state: parsed_state,
                    stage: req.stage.clone(),
                    next: req.next.clone(),
                    blocked_by: req.blocker.clone(),
                    decisions: req.decisions.clone(),
                    op_id: req.op_id.clone(),
                    inbox_target_role: None,
                    // RFC 0003 guarantee: TUI Save records the handoff only (no unintended wake).
                    wake_policy: WakeTriggerPolicy::NoWake,
                    next_role: None,
                    trust_file: None,
                },
                2.0,
            )?;
            Ok(())
        })();
        return match res {
            Ok(()) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "handoff".into(),
                message: format!("Recorded v5 handoff on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "handoff".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.handoff(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "handoff".into(),
            message: format!("Recorded handoff on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "handoff".into(),
            message: e.message,
        },
    }
}

pub fn execute_decide(root: &Path, req: &DecideRequest) -> MutationOutcome {
    if is_v5_task(root, &req.task) {
        let actor = normalize_v5_actor(&req.by);
        return match orbit_actions::decide(
            root,
            DecideAction {
                task_id: req.task.clone(),
                actor,
                msg: req.msg.clone(),
                expected_revision: req.expected.clone(),
                kind: req.kind.clone(),
                op_id: req.op_id.clone(),
            },
            2.0,
        ) {
            Ok(_) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "decide".into(),
                message: format!("Recorded v5 decision on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "decide".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.decide(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "decide".into(),
            message: format!("Recorded decision on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "decide".into(),
            message: e.message,
        },
    }
}

pub fn execute_release(root: &Path, req: &ReleaseRequest) -> MutationOutcome {
    if is_v5_repo(root) {
        return match orbit_actions::release(
            root,
            ReleaseAction {
                claim_id: req.claim.clone(),
                session: req.session.clone(),
                force: false,
            },
            2.0,
        ) {
            Ok(_) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "release".into(),
                message: format!("Released v5 claim on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "release".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.release(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "release".into(),
            message: format!("Released claim on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "release".into(),
            message: e.message,
        },
    }
}

pub fn execute_answer_card(root: &Path, req: &CardAnswerAction) -> MutationOutcome {
    let actor = normalize_v5_actor(&req.actor);
    match orbit_actions::answer_card(
        root,
        SharedAnswerCardAction {
            task_id: req.task_id.clone(),
            card_id: req.card_id.clone(),
            actor,
            status: req.status,
            value: req.value.clone(),
            note: req.note.clone(),
            op_id: None,
        },
        2.0,
    ) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "card".into(),
            message: format!("Updated decision card {} ({:?})", req.card_id, req.status),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "card".into(),
            message: e.message,
        },
    }
}

pub fn execute_toggle_mode(root: &Path, req: &ToggleModeAction) -> MutationOutcome {
    match orbit_actions::toggle_mode(
        root,
        ModeAction {
            task_id: req.task_id.clone(),
            actor: "solo/orbit-tui".to_string(),
            execution_mode: Some(req.target_mode),
            acp_permission_policy: None,
            max_hops: None,
            restart_limit: None,
            confirm_wake: None,
            reset_hops: false,
            trust_file: None,
        },
        2.0,
    ) {
        Ok(state) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "mode".into(),
            message: format!(
                "Task {} execution mode -> {}",
                state.task_id,
                state.execution_mode.display_str()
            ),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "mode".into(),
            message: e.message,
        },
    }
}

pub fn execute_wake_role(root: &Path, req: &WakeRoleAction) -> MutationOutcome {
    match orbit_actions::wake_role(
        root,
        SharedWakeRoleAction {
            task_id: req.task_id.clone(),
            actor: "solo/orbit-tui".to_string(),
            target_role: req.role.clone(),
            summary: req.summary.clone(),
            ticket_prefix: Some("wake_tui_".to_string()),
            trust_file: None,
            force: false,
        },
        2.0,
    ) {
        Ok(WakeRoleOutcome::Enqueued {
            ticket_id,
            target_role,
            session_id,
            hop_count,
            max_hops,
        }) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "wake".into(),
            message: format!(
                "Enqueued wake {ticket_id} for {session_id} ({target_role}) [hops={hop_count}/{max_hops}]"
            ),
        },
        Ok(WakeRoleOutcome::HumanGateCard {
            reason_code,
            card_id,
            detail,
        }) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "wake".into(),
            message: format!("Wake blocked ({reason_code}) -> opened card {card_id}: {detail}"),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "wake".into(),
            message: e.message,
        },
    }
}

pub fn execute_unbind_seat(root: &Path, req: &UnbindSeatAction) -> MutationOutcome {
    match orbit_actions::unbind_seat(
        root,
        UnbindRoleRequest {
            task_id: req.task_id.clone(),
            role: req.role.clone(),
            session_id: Some(req.session_id.clone()),
            force: true,
        },
        2.0,
    ) {
        Ok(removed) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "unbind".into(),
            message: format!(
                "Unbound role '{}' ({}) from task {}",
                removed.role, removed.session_id, removed.task_id
            ),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "unbind".into(),
            message: e.message,
        },
    }
}

/// Start `orbitd` in the background via the current `orbit` executable.
pub fn execute_start_daemon(root: &Path) -> MutationOutcome {
    run_orbit_daemon_subcommand(root, &["daemon", "start", "--background"], "orbitd")
}

/// Stop `orbitd` cleanly via the current `orbit` executable.
pub fn execute_stop_daemon(root: &Path) -> MutationOutcome {
    run_orbit_daemon_subcommand(root, &["daemon", "stop"], "orbitd")
}

fn run_orbit_daemon_subcommand(root: &Path, args: &[&str], label: &str) -> MutationOutcome {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            return MutationOutcome {
                ok: false,
                exit_code: 1,
                label: label.into(),
                message: format!("Failed to locate orbit binary: {e}"),
            };
        }
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .arg("--root")
        .arg(root)
        .args(["--format", "text"]);
    match cmd.output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let message = if !stdout.is_empty() {
                stdout.lines().next().unwrap_or(&stdout).to_string()
            } else if !stderr.is_empty() {
                stderr.lines().next().unwrap_or(&stderr).to_string()
            } else if out.status.success() {
                "orbitd updated".to_string()
            } else {
                format!("orbitd command exited with {}", out.status)
            };
            MutationOutcome {
                ok: out.status.success(),
                exit_code: out.status.code().unwrap_or(1),
                label: label.into(),
                message,
            }
        }
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: 1,
            label: label.into(),
            message: format!("Failed to run orbit daemon command: {e}"),
        },
    }
}
