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

use orbit_core::OrbitError;
use orbit_core::model::GlobalStatus;
use orbit_core::root::STATE_DIR;
use orbit_core::storage::{
    AnswerCardRequest, DecisionV5Request, HandoffV5Request, JsonlDirStorage, OpenCardRequest,
    OpenMode, ReleaseClaimRequest, Storage,
};
use orbit_core::v4::reader::{is_valid_session, is_valid_task_id, sha256_hex};
use orbit_core::v4::{
    CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest, read_global_status,
};
use orbit_core::v5::policy::is_root_trusted;
use orbit_core::v5::schema::{
    CardStatus, DecisionCardKind, ExecutionMode, InboxMessage, LivenessState, TaskStateV5,
    V5_CLAIMS_REL, V5_SESSIONS_REL, V5_STATE_FILE, WorkState,
};
use orbit_core::v5::sessions::{
    SessionRecord, UnbindRoleRequest, increment_task_hop_count, list_sessions,
    set_task_execution_policy, unbind_role,
};
use orbit_core::v5::{evaluate_pid_liveness, now_board_timestamp};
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
            Self::Queued => "queued",
            Self::Idle => "idle",
            Self::Exited => "exited",
            Self::Unverifiable => "unverif",
            Self::Unbound => "unbound",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveRuntimeState {
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    pub role_activity: BTreeMap<String, RoleActivity>,
    pub pending_inbox: BTreeMap<String, usize>,
    pub in_flight_roles: Vec<String>,
    pub settled_tickets: BTreeSet<String>,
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
    let mut rt = LiveRuntimeState::default();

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
        rt.daemon_pid = pid;
        rt.daemon_running =
            pid.is_some() && evaluate_pid_liveness(pid, host) == LivenessState::Live;
    }

    // 2. Scan `.orbit/daemon/effects.jsonl` to find currently `in_flight` tickets and settled tickets
    let mut ticket_latest_status: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    let effects_path = root.join(STATE_DIR).join("daemon").join("effects.jsonl");
    if let Ok(raw) = fs::read_to_string(&effects_path) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed)
                && let (Some(tid), Some(role), Some(status), Some(task)) = (
                    val.get("ticket_id").and_then(Value::as_str),
                    val.get("target_role").and_then(Value::as_str),
                    val.get("status").and_then(Value::as_str),
                    val.get("task_id").and_then(Value::as_str),
                )
            {
                ticket_latest_status.insert(
                    tid.to_string(),
                    (task.to_string(), role.to_string(), status.to_string()),
                );
            }
        }
    }

    let mut in_flight_roles: HashSet<String> = HashSet::new();
    let mut settled_tickets: BTreeSet<String> = BTreeSet::new();
    for (ticket_id, (etask, role, status)) in &ticket_latest_status {
        if status == "in_flight" {
            // Only treat `in_flight` effects as actively running when `orbitd` itself is live;
            // if the daemon stopped or crashed, stale `in_flight` rows must not show ghost activity.
            if rt.daemon_running && task_id.is_none_or(|t| t == etask) {
                in_flight_roles.insert(role.clone());
            }
        } else {
            settled_tickets.insert(ticket_id.clone());
        }
    }
    rt.settled_tickets = settled_tickets.clone();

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
    // `.jsonl`, Claude Code `.jsonl`) for bound live seats so interactive turns — even outside
    // `orbitd` ACP wakes and on read-only/planning turns — immediately reflect real `working`
    // vs `idle` activity on Board and Role Seat Roster!
    for seat in sessions {
        if seat.liveness == LivenessState::Live && probe_harness_session_working(seat) {
            in_flight_roles.insert(seat.role.clone());
        }
    }

    let mut sorted_in_flight: Vec<String> = in_flight_roles.iter().cloned().collect();
    sorted_in_flight.sort();
    rt.in_flight_roles = sorted_in_flight;

    // 3. Scan `.orbit/inbox/<role>.jsonl` for un-settled wake messages on this task
    for role in ["planner", "executor", "reviewer", "solo"] {
        let inbox_path = root
            .join(STATE_DIR)
            .join("inbox")
            .join(format!("{role}.jsonl"));
        let mut pending = 0usize;
        if let Ok(raw) = fs::read_to_string(&inbox_path) {
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(msg) = serde_json::from_str::<InboxMessage>(trimmed) {
                    if msg.kind != "wake" {
                        continue;
                    }
                    if task_id.is_some_and(|t| t != msg.task_id) {
                        continue;
                    }
                    if !settled_tickets.contains(&msg.id) {
                        pending += 1;
                    }
                }
            }
        }
        if pending > 0 {
            rt.pending_inbox.insert(role.to_string(), pending);
        }
    }

    // 4. Derive live activity per role combining OS PID liveness, daemon effects, inbox & task state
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
        let activity = match liveness {
            None => RoleActivity::Unbound,
            Some(LivenessState::Exited) => RoleActivity::Exited,
            Some(LivenessState::Unverifiable) => RoleActivity::Unverifiable,
            Some(LivenessState::Live) => {
                let owns_running_slice = v5.is_some_and(|t| {
                    t.slices.iter().any(|s| {
                        s.state == WorkState::Running
                            && s.owner
                                .as_deref()
                                .is_some_and(|o| o.eq_ignore_ascii_case(role))
                    })
                });
                let owns_running_next = task_running && next_role_hint.starts_with(role);
                if in_flight_roles.contains(role) || owns_running_slice || owns_running_next {
                    RoleActivity::Working
                } else if rt.pending_inbox.get(role).copied().unwrap_or(0) > 0 {
                    RoleActivity::Queued
                } else {
                    RoleActivity::Idle
                }
            }
        };
        rt.role_activity.insert(role.to_string(), activity);
    }

    rt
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

/// Strictly read-only trust check against `~/.config/orbit/trust.json` (`ORBIT_TRUST_FILE` override).
pub fn load_repo_trusted(root: &Path) -> bool {
    is_root_trusted(root, None).unwrap_or(false)
}

/// Probe the bound seat's local harness session transcript (tail-only `<= 32 KiB`, `< 0.5ms`)
/// to detect live interactive turns in real time (outside `orbitd` ACP wakes and without relying
/// on agents manually toggling `state.md` on read-only/planning turns).
pub fn probe_harness_session_working(seat: &SessionRecord) -> bool {
    let Some(sid) = seat
        .acp_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let Some(home) = std::env::var_os("ORBIT_HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
    else {
        return false;
    };
    let harness = seat
        .harness
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match harness.as_str() {
        "antigravity" | "agy" => probe_antigravity_transcript(&home, sid),
        "pi" => probe_pi_session(&home, seat.cwd.as_deref(), sid),
        "claude-code" | "claude" => probe_claude_session(&home, sid),
        _ => false,
    }
}

fn file_mtime_within(path: &Path, max_age: Duration) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let Ok(mtime) = meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(mtime)
        .map(|age| age <= max_age)
        .unwrap_or(true)
}

fn read_tail_json_lines(path: &Path, max_bytes: u64) -> Vec<Value> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return Vec::new();
    };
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
    out
}

fn probe_antigravity_transcript(home: &Path, sid: &str) -> bool {
    let path = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join(sid)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    if !file_mtime_within(&path, Duration::from_secs(300)) {
        return false;
    }
    let entries = read_tail_json_lines(&path, 32 * 1024);
    let Some(last) = entries.last() else {
        return false;
    };
    let ty = last.get("type").and_then(Value::as_str).unwrap_or("");
    let status = last.get("status").and_then(Value::as_str).unwrap_or("");
    let has_tool_calls = last
        .get("tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if !status.is_empty() && !status.eq_ignore_ascii_case("DONE") {
        return true;
    }
    matches!(ty, "USER_INPUT" | "GENERIC") || (ty == "PLANNER_RESPONSE" && has_tool_calls)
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

fn probe_pi_session(home: &Path, cwd: Option<&str>, sid: &str) -> bool {
    let Some(path) = find_pi_session_file(home, cwd, sid) else {
        return false;
    };
    if !file_mtime_within(&path, Duration::from_secs(300)) {
        return false;
    }
    let entries = read_tail_json_lines(&path, 32 * 1024);
    let Some(last_msg) = entries
        .iter()
        .rev()
        .find(|v| v.get("type").and_then(Value::as_str) == Some("message"))
    else {
        return false;
    };
    let Some(msg) = last_msg.get("message") else {
        return false;
    };
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
    let stop = msg.get("stopReason").and_then(Value::as_str);
    match role {
        "user" | "toolResult" => true,
        "assistant" => stop.is_none() || stop == Some("toolUse"),
        _ => false,
    }
}

fn probe_claude_session(home: &Path, sid: &str) -> bool {
    let base = home.join(".claude").join("projects");
    let target = format!("{sid}.jsonl");
    let Ok(dirs) = fs::read_dir(&base) else {
        return false;
    };
    for ent in dirs.flatten() {
        let candidate = ent.path().join(&target);
        if candidate.is_file() {
            if !file_mtime_within(&candidate, Duration::from_secs(120)) {
                return false;
            }
            let entries = read_tail_json_lines(&candidate, 32 * 1024);
            let Some(last) = entries.last() else {
                return false;
            };
            let ty = last.get("type").and_then(Value::as_str).unwrap_or("");
            let stop = last
                .get("message")
                .and_then(|m| m.get("stop_reason"))
                .and_then(Value::as_str);
            return ty == "user" || stop == Some("tool_use");
        }
    }
    false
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
            let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
            let parsed_state = match req.state.as_deref() {
                Some(s) => Some(WorkState::parse_str(s)?),
                None => None,
            };
            let actor = normalize_v5_actor(&req.by);
            let (mut cur, _) = rw.apply_handoff(HandoffV5Request {
                task_id: req.task.clone(),
                actor: actor.clone(),
                msg: req.msg.clone(),
                expected_revision: req.expected.clone(),
                state: parsed_state,
                stage: req.stage.clone(),
                next: req.next.clone(),
                blocked_by: req.blocker.clone(),
                evidence: Vec::new(),
                op_id: req.op_id.clone(),
                inbox_target_role: None,
            })?;
            for dec in &req.decisions {
                let (next_state, _) = rw.apply_decision(DecisionV5Request {
                    task_id: req.task.clone(),
                    actor: actor.clone(),
                    msg: dec.clone(),
                    expected_revision: Some(cur.board_revision.clone()),
                    kind: Some("decision".to_string()),
                    evidence: Vec::new(),
                    op_id: None,
                })?;
                cur = next_state;
            }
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
        let res = (|| -> Result<(), OrbitError> {
            let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
            let actor = normalize_v5_actor(&req.by);
            let _ = rw.apply_decision(DecisionV5Request {
                task_id: req.task.clone(),
                actor,
                msg: req.msg.clone(),
                expected_revision: req.expected.clone(),
                kind: req.kind.clone(),
                evidence: Vec::new(),
                op_id: req.op_id.clone(),
            })?;
            Ok(())
        })();
        return match res {
            Ok(()) => MutationOutcome {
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
        let res = (|| -> Result<(), OrbitError> {
            let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
            let _ = rw.release_claim(ReleaseClaimRequest {
                claim_id: req.claim.clone(),
                session: req.session.clone(),
                force: false,
            })?;
            Ok(())
        })();
        return match res {
            Ok(()) => MutationOutcome {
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
    let res = (|| -> Result<(), OrbitError> {
        let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
        let actor = normalize_v5_actor(&req.actor);
        let _ = rw.answer_card(AnswerCardRequest {
            task_id: req.task_id.clone(),
            card_id: req.card_id.clone(),
            actor,
            status: req.status,
            value: req.value.clone(),
            note: req.note.clone(),
            op_id: None,
        })?;
        Ok(())
    })();
    match res {
        Ok(()) => MutationOutcome {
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
    match set_task_execution_policy(
        root,
        &req.task_id,
        "solo/orbit-tui",
        req.target_mode,
        None,
        None,
        None,
        false,
        None,
        2.0,
    ) {
        Ok(state) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "mode".into(),
            message: format!(
                "Task {} execution mode -> {}",
                state.task_id,
                state.execution_mode.as_str()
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
    let res = (|| -> Result<String, OrbitError> {
        let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
        let task = ro.get_task(&req.task_id)?;
        let sessions = list_sessions(root, Some(&req.task_id))?;
        let seat = sessions.into_iter().find(|s| s.role == req.role);
        let trusted = is_root_trusted(root, None).unwrap_or(false);

        let fail_reason = if !trusted {
            Some((
                "untrusted_project",
                "Project root is not trusted; run `orbit trust add` before waking roles"
                    .to_string(),
            ))
        } else if task.execution_mode != ExecutionMode::AlwaysOn {
            Some((
                "manual_mode",
                "Task is in manual mode; press M to enable always-on first".to_string(),
            ))
        } else if task.hop_count >= task.max_hops {
            Some((
                "max_hops_exceeded",
                format!(
                    "Task reached max_hops ({}/{}); reset hops before waking",
                    task.hop_count, task.max_hops
                ),
            ))
        } else {
            match seat.as_ref() {
                None => Some((
                    "role_unbound",
                    format!(
                        "Role '{}' is unbound on task '{}'; run `/bind-task` (Orbit never spawns agents)",
                        req.role, req.task_id
                    ),
                )),
                Some(s) if s.liveness == LivenessState::Exited => Some((
                    "seat_offline",
                    format!(
                        "Seat '{}' for role '{}' has exited; rebind via `/bind-task` or `orbit bind --replace`",
                        s.session_id, req.role
                    ),
                )),
                Some(s) if s.liveness == LivenessState::Unverifiable => Some((
                    "seat_unverifiable",
                    format!(
                        "Seat '{}' for role '{}' has unverifiable liveness",
                        s.session_id, req.role
                    ),
                )),
                Some(_) => None,
            }
        };

        let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
        if let Some((reason, detail)) = fail_reason {
            let (_st, card) = rw.open_card(OpenCardRequest {
                task_id: req.task_id.clone(),
                actor: "solo/orbit-tui".to_string(),
                slice_id: None,
                title: format!("Wake gate ({reason}) for role '{}'", req.role),
                prompt: detail.clone(),
                context_refs: vec![format!("wake:{reason}")],
                kind: DecisionCardKind::Confirm {
                    default: Some(false),
                    confirm_label: Some("Acknowledge".to_string()),
                    cancel_label: Some("Cancel".to_string()),
                },
                timeout_at: None,
                op_id: None,
            })?;
            return Ok(format!(
                "Wake blocked ({reason}) -> opened card {}: {detail}",
                card.id
            ));
        }

        let seat = seat.expect("live seat verified above");
        let ts = now_board_timestamp();
        let ticket_seed = format!(
            "{}:{}:{}:{}",
            req.task_id, req.role, task.board_revision, req.summary
        );
        let ticket_id = format!("wake_tui_{}", &sha256_hex(ticket_seed.as_bytes())[..12]);
        rw.append_inbox(
            &req.role,
            InboxMessage {
                id: ticket_id.clone(),
                ts,
                task_id: req.task_id.clone(),
                slice_id: None,
                from_actor: "solo/orbit-tui".to_string(),
                target_role: req.role.clone(),
                kind: "wake".to_string(),
                summary: req.summary.clone(),
                board_revision: task.board_revision,
                op_id: None,
            },
        )?;
        let updated = increment_task_hop_count(root, &req.task_id, 2.0)?;
        Ok(format!(
            "Enqueued wake {} for {} ({}) [hops={}/{}]",
            ticket_id, seat.session_id, req.role, updated.hop_count, updated.max_hops
        ))
    })();

    match res {
        Ok(msg) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "wake".into(),
            message: msg,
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
    match unbind_role(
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
