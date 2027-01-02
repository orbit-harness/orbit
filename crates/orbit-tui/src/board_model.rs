//! Canonical multi-task Board & Left-Rail state model (`board_model`).
//!
//! Keeps **every** task in the workspace synchronized through a single read-only pass
//! (`sync_all_tasks_live`) instead of tracking only `selected_task`, eliminating split-brain
//! drift between the Left Rail, Role Seat Roster, and Board overview — while ensuring
//! `views/rail.rs` performs zero disk I/O during `render()`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use orbit_core::model::{GlobalStatus, TaskSummary};
use orbit_core::v5::schema::TaskStateV5;
use orbit_core::v5::sessions::SessionRecord;

use crate::i18n::UiLang;
use crate::v5_adapter::{
    LiveRuntimeState, RoleActivity, collect_claimed_session_ids,
    compute_ambiguous_unclaimed_buckets_with_reports, compute_stage_progress_for_path,
    compute_task_live_runtime, load_all_sessions, load_daemon_runtime_snapshot,
    load_v5_task_detail, parse_stage_file_header, stage_is_completed_with_progress_and_header,
    stage_number_from_stem,
};

/// Pre-computed stage row badge metadata for `views/rail.rs` (zero I/O at render time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageBadgeInfo {
    pub done: bool,
    /// In-progress ratio such as `"3/5"` when slices or stage header report partial completion.
    pub ratio: Option<String>,
    /// Fallback task state label for an active stage without slices (e.g. `"ready"`, `"review"`).
    pub active_state: Option<String>,
}

impl StageBadgeInfo {
    /// Resolve the human-facing right-aligned badge string for a stage row.
    pub fn display_badge(&self, lang: UiLang, is_active_stage: bool) -> String {
        if self.done {
            lang.stage_done_badge().to_string()
        } else if let Some(ref ratio) = self.ratio {
            ratio.clone()
        } else if is_active_stage {
            self.active_state.clone().unwrap_or_default()
        } else {
            String::new()
        }
    }
}

/// Unified per-task live snapshot shared by both Board and Left Rail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskLiveSnapshot {
    pub v5: Option<TaskStateV5>,
    pub sessions: Vec<SessionRecord>,
    pub runtime: LiveRuntimeState,
    pub stage_badges: BTreeMap<PathBuf, StageBadgeInfo>,
}

impl TaskLiveSnapshot {
    /// Whether any role bound to this task is currently actively working.
    pub fn is_working(&self) -> bool {
        self.runtime.is_any_role_working()
    }

    /// Whether any role bound to this task is paused awaiting human choice or command approval.
    pub fn is_waiting_user(&self) -> bool {
        self.runtime.is_any_role_waiting_user()
    }

    /// Ordered list of currently working role names (`planner`, `executor`, etc.).
    pub fn working_roles(&self) -> Vec<&str> {
        self.runtime
            .role_activity
            .iter()
            .filter_map(|(role, act)| (*act == RoleActivity::Working).then_some(role.as_str()))
            .collect()
    }
}

/// Deterministic Left Rail triage classification (static fallback without live snapshots).
pub fn classify_tasks(
    status: &GlobalStatus,
) -> (Vec<&TaskSummary>, Vec<&TaskSummary>, Vec<&TaskSummary>) {
    classify_tasks_with_live(status, &BTreeMap::new())
}

/// Live-aware Left Rail triage classification:
/// - `CLOSED`: `done`, `cancelled`, `archived`
/// - `NEEDS YOU`: `blocked`, unanswered pending `DecisionCard`, unassigned planner/owner,
///   stale claims, or `review` when **no** bound role is actively `working`
/// - `ACTIVE`: `ready`, `running`, or `review` while a role is actively `working` (with no
///   pending Decision Card / blocker) so Left Rail never contradicts Board's live working badge.
pub fn classify_tasks_with_live<'a>(
    status: &'a GlobalStatus,
    task_live: &BTreeMap<String, TaskLiveSnapshot>,
) -> (
    Vec<&'a TaskSummary>,
    Vec<&'a TaskSummary>,
    Vec<&'a TaskSummary>,
) {
    let stale_tasks: HashSet<&str> = status
        .claims
        .iter()
        .filter(|c| !c.stale_hints.is_empty())
        .map(|c| c.task.as_str())
        .collect();
    let mut attention = Vec::new();
    let mut active = Vec::new();
    let mut closed = Vec::new();
    for t in &status.tasks {
        let st = t.state.trim().to_ascii_lowercase();
        if st == "done" || st == "cancelled" || st == "archived" || t.archived_only == Some(true) {
            closed.push(t);
        } else {
            let holder = if t.mode == "solo" {
                t.owner.trim()
            } else {
                t.planner.trim()
            };
            let unassigned = holder.is_empty() || holder.eq_ignore_ascii_case("(unassigned)");
            let snap = task_live.get(&t.task);
            let is_waiting_user = snap.is_some_and(TaskLiveSnapshot::is_waiting_user);
            let is_live_working =
                !is_waiting_user && snap.is_some_and(TaskLiveSnapshot::is_working);
            let has_pending_card = snap
                .and_then(|s| s.v5.as_ref())
                .is_some_and(|v| !v.pending_cards().is_empty());
            if st == "blocked"
                || has_pending_card
                || is_waiting_user
                || unassigned
                || stale_tasks.contains(t.task.as_str())
                || (st == "review" && !is_live_working)
            {
                attention.push(t);
            } else {
                active.push(t);
            }
        }
    }
    (attention, active, closed)
}

/// Compute pre-cached [`StageBadgeInfo`] for every `stages/*.md` file under `task_id`.
pub fn compute_task_stage_badges(
    root: &Path,
    task_id: &str,
    v5: Option<&TaskStateV5>,
    summary: Option<&TaskSummary>,
) -> BTreeMap<PathBuf, StageBadgeInfo> {
    let mut badges = BTreeMap::new();
    let stages_dir = root.join(format!(".orbit/tasks/{task_id}/stages"));
    let Ok(entries) = fs::read_dir(&stages_dir) else {
        return badges;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".md") || !path.is_file() {
            continue;
        }
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let (header_done, header_ratio) = parse_stage_file_header(&path);
        let stage_prog = v5.and_then(|v| compute_stage_progress_for_path(v, Some(&path), &stem));
        let done = if let Some(v) = v5 {
            stage_is_completed_with_progress_and_header(v, &stem, stage_prog.as_ref(), header_done)
        } else {
            header_done
                || summary
                    .and_then(|t| stage_number_from_stem(&t.stage))
                    .zip(stage_number_from_stem(&stem))
                    .is_some_and(|(active_num, num)| num < active_num)
        };
        let ratio = stage_prog
            .as_ref()
            .map(|p| p.short_ratio())
            .or_else(|| header_ratio.map(|(d, tot)| format!("{d}/{tot}")));
        let active_state = v5
            .map(|v| v.state.as_str().to_string())
            .or_else(|| summary.map(|t| t.state.clone()));
        badges.insert(
            path,
            StageBadgeInfo {
                done,
                ratio,
                active_state,
            },
        );
    }
    badges
}

/// Synchronize live v5 state, bound seats, role activity, and stage badges across **every**
/// task in `status.tasks` in a single shared-I/O pass (`O(1)` daemon/session reads).
///
/// Updates `status.tasks` summary fields (`state`, `stage`, `next`, `board_revision`) in place
/// so the Left Rail triage buckets (`NEEDS YOU` / `ACTIVE` / `CLOSED`) and task rows always
/// mirror ground truth even for unselected background tasks and while unfocused.
pub fn sync_all_tasks_live(
    root: &Path,
    status: &mut GlobalStatus,
    prev: &BTreeMap<String, TaskLiveSnapshot>,
) -> (BTreeMap<String, TaskLiveSnapshot>, bool) {
    let daemon = load_daemon_runtime_snapshot(root);
    let all_sessions = load_all_sessions(root);
    let all_claimed_sids = collect_claimed_session_ids(&all_sessions, &daemon);
    let ambiguous_buckets =
        compute_ambiguous_unclaimed_buckets_with_reports(&all_sessions, &daemon, Some(root));

    let mut sessions_by_task: BTreeMap<String, Vec<SessionRecord>> = BTreeMap::new();
    for s in all_sessions {
        sessions_by_task
            .entry(s.task_id.clone())
            .or_default()
            .push(s);
    }

    let mut next_map = BTreeMap::new();
    let mut changed = prev.len() != status.tasks.len();

    for summary in &mut status.tasks {
        let tid = summary.task.clone();
        let fresh_v5 = load_v5_task_detail(root, &tid);
        if let Some(ref v5) = fresh_v5 {
            let new_state = v5.state.as_str().to_string();
            if summary.state != new_state
                || summary.stage != v5.stage
                || summary.next != v5.next
                || summary.board_revision != v5.board_revision
            {
                summary.state = new_state;
                summary.stage = v5.stage.clone();
                summary.next = v5.next.clone();
                summary.board_revision = v5.board_revision.clone();
                changed = true;
            }
        }
        let task_sessions = sessions_by_task.remove(&tid).unwrap_or_default();
        let runtime = compute_task_live_runtime(
            root,
            Some(&tid),
            fresh_v5.as_ref(),
            &task_sessions,
            &daemon,
            &all_claimed_sids,
            &ambiguous_buckets,
        );
        let stage_badges = compute_task_stage_badges(root, &tid, fresh_v5.as_ref(), Some(summary));
        let snap = TaskLiveSnapshot {
            v5: fresh_v5,
            sessions: task_sessions,
            runtime,
            stage_badges,
        };
        if prev.get(&tid) != Some(&snap) {
            changed = true;
        }
        next_map.insert(tid, snap);
    }

    (next_map, changed)
}
