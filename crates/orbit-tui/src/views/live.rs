//! `Live` (`2`) Tab — real-time multi-task ACP transcript viewer.
//!
//! Reads append-only structured `.orbit/tasks/<task>/runs/<ticket_id>/acp_events.jsonl`
//! incrementally via byte offsets (100% pure sync Rust, SSH/GPFS-safe, zero hardcoded colors).
//! Supports a collapsible `Task -> Role (xN) -> Seat` sidebar tree, `Single` and `Merged` (`m`)
//! transcript views, global `[THOUGHT]` toggle (`v` + settings), auto-scroll with `↓ N new`
//! indicator (`End`/`G` resume), configurable history ring buffer (default 500 lines),
//! tool call fold/expand (`t`/`Enter`/click), and inline `[PERM]` `a`/`y`/`n` approval.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use orbit_core::install::{DEFAULT_LIVE_HISTORY_LINES, DEFAULT_LIVE_SHOW_THOUGHTS};
use orbit_core::v5::acp_events::{
    AcpLiveEvent, AcpLiveEventKind, AcpRoleRunRef, AcpTranscriptBlock, coalesce_acp_events,
    coalesce_acp_events_merged, discover_role_runs, discover_task_runs, now_epoch_ms,
    read_acp_events_incremental,
};
use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, FocusPane, SearchPane};
use crate::layout::{Divider, UiLayout};
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::v5_adapter::{LiveRuntimeState, RoleActivity};
use crate::views::{
    apply_search_highlight_line, render_pane_frame, render_scrollbar_track, render_search_bar,
    truncate_display,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LiveFocus {
    Roles,
    #[default]
    Transcript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LiveViewMode {
    #[default]
    Single,
    Merged,
}

impl LiveViewMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Single => Self::Merged,
            Self::Merged => Self::Single,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "Single",
            Self::Merged => "Merged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveRoleStatus {
    Running { elapsed_secs: u64 },
    Connecting,
    WaitingPerm { card_id: Option<String> },
    Idle { last_end_ts: Option<String> },
    NonAcp { detail: String },
}

impl LiveRoleStatus {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Running { .. } | Self::Connecting | Self::WaitingPerm { .. }
        )
    }

    pub fn is_waiting_perm(&self) -> bool {
        matches!(self, Self::WaitingPerm { .. })
    }

    pub fn short_label(&self) -> String {
        match self {
            Self::Running { elapsed_secs } => format!("running · {elapsed_secs}s"),
            Self::Connecting => "connecting...".to_string(),
            Self::WaitingPerm { .. } => "waiting · perm".to_string(),
            Self::Idle {
                last_end_ts: Some(ts),
            } => format!("idle · {ts}"),
            Self::Idle { last_end_ts: None } => "idle".to_string(),
            Self::NonAcp { detail } => detail.clone(),
        }
    }
}

/// Backward-compatible seat/role descriptor used by Single view, Board Roster jump, and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRoleEntry {
    pub task_id: String,
    pub role: String,
    pub harness: Option<String>,
    pub transport: Option<String>,
    pub session_id: Option<String>,
    pub seat_label: String,
    pub acp_session_id: Option<String>,
    pub model: Option<String>,
    pub is_acp: bool,
    pub status: LiveRoleStatus,
    pub runs: Vec<AcpRoleRunRef>,
}

impl LiveRoleEntry {
    pub fn seat_key(&self) -> String {
        self.session_id
            .clone()
            .unwrap_or_else(|| format!("{}/{}", self.role, self.seat_label))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRoleGroup {
    pub role: String,
    pub seats: Vec<LiveRoleEntry>,
}

impl LiveRoleGroup {
    pub fn active_count(&self) -> usize {
        self.seats.iter().filter(|s| s.status.is_active()).count()
    }

    pub fn has_waiting_perm(&self) -> bool {
        self.seats.iter().any(|s| s.status.is_waiting_perm())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTaskGroup {
    pub task_id: String,
    pub roles: Vec<LiveRoleGroup>,
}

impl LiveTaskGroup {
    pub fn active_count(&self) -> usize {
        self.roles.iter().map(LiveRoleGroup::active_count).sum()
    }

    pub fn has_waiting_perm(&self) -> bool {
        self.roles.iter().any(LiveRoleGroup::has_waiting_perm)
    }

    pub fn acp_count(&self) -> usize {
        self.roles
            .iter()
            .flat_map(|r| r.seats.iter())
            .filter(|s| s.is_acp)
            .count()
    }
}

/// Target carried by every clickable/selectable row in the left `Tasks` sidebar tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveNavTarget {
    Task {
        task_id: String,
    },
    Role {
        task_id: String,
        role: String,
    },
    Seat {
        task_id: String,
        role: String,
        seat_key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveNavRow {
    pub target: LiveNavTarget,
    pub label: String,
    pub count_badge: Option<String>,
    pub active: bool,
    pub waiting_perm: bool,
    pub expanded: bool,
    pub indent: usize,
    pub status_hint: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LiveState {
    /// Multi-task hierarchy: `Task -> Role -> Seat`.
    pub tasks: Vec<LiveTaskGroup>,
    /// Flat seats of `selected_task_id` (kept synchronized for compatibility & quick lookup).
    pub roles: Vec<LiveRoleEntry>,
    pub collapsed_tasks: HashSet<String>,
    pub collapsed_roles: HashSet<(String, String)>,
    pub selected_task_id: Option<String>,
    pub selected_role: Option<String>,
    pub selected_seat_key: Option<String>,
    pub nav_cursor: usize,
    pub nav_scroll: usize,
    pub view_mode: LiveViewMode,
    /// Optional role filter in `Merged` view (`None` = All roles).
    pub merged_role_filter: Option<String>,
    /// Whether `[THOUGHT]` blocks are rendered across all roles (shortcut `v` + config).
    pub show_thoughts: bool,
    /// Configurable in-memory line cap for the `Live` viewport (default `500`).
    pub history_lines: usize,
    /// `None` = follow latest run for the selected seat; `Some(idx)` = pinned historical run.
    pub selected_run_idx: Option<usize>,
    pub events: Vec<AcpLiveEvent>,
    pub blocks: Vec<AcpTranscriptBlock>,
    pub loaded_path: Option<PathBuf>,
    pub loaded_offset: u64,
    /// Non-destructive view clear offset (`c` hides events prior to this index).
    pub cleared_count: usize,
    /// Merged view state (chronologically combined across all runs of `selected_task_id`).
    pub merged_task_id: Option<String>,
    pub merged_offsets: BTreeMap<PathBuf, u64>,
    pub merged_events: Vec<AcpLiveEvent>,
    pub merged_blocks: Vec<AcpTranscriptBlock>,
    pub merged_cleared_count: usize,
    pub follow: bool,
    /// Unseen event/block count accumulated while `follow == false` (`↓ N new`).
    pub new_while_paused: usize,
    pub focus: LiveFocus,
    pub sidebar_visible: bool,
    pub sidebar_divider: Divider,
    pub scroll: usize,
    pub max_scroll: usize,
    pub rendered_lines: usize,
    pub viewport_height: usize,
    pub collapse_tool_details: bool,
    pub collapsed_tools: HashSet<String>,
    pub transcript_cursor: usize,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            tasks: Vec::new(),
            roles: Vec::new(),
            collapsed_tasks: HashSet::new(),
            collapsed_roles: HashSet::new(),
            selected_task_id: None,
            selected_role: None,
            selected_seat_key: None,
            nav_cursor: 0,
            nav_scroll: 0,
            view_mode: LiveViewMode::Single,
            merged_role_filter: None,
            show_thoughts: DEFAULT_LIVE_SHOW_THOUGHTS,
            history_lines: DEFAULT_LIVE_HISTORY_LINES,
            selected_run_idx: None,
            events: Vec::new(),
            blocks: Vec::new(),
            loaded_path: None,
            loaded_offset: 0,
            cleared_count: 0,
            merged_task_id: None,
            merged_offsets: BTreeMap::new(),
            merged_events: Vec::new(),
            merged_blocks: Vec::new(),
            merged_cleared_count: 0,
            follow: true,
            new_while_paused: 0,
            focus: LiveFocus::Transcript,
            sidebar_visible: true,
            sidebar_divider: Divider::default(),
            scroll: 0,
            max_scroll: 0,
            rendered_lines: 0,
            viewport_height: 1,
            collapse_tool_details: true,
            collapsed_tools: HashSet::new(),
            transcript_cursor: 0,
        }
    }
}

/// Inner content layout of the right Transcript pane (2-line header + 1-line rule + body + optional search).
pub struct LiveTranscriptAreas {
    pub header_line1: Rect,
    pub header_line2: Rect,
    pub divider_line: Option<Rect>,
    pub body: Rect,
    pub search: Option<Rect>,
}

pub fn split_transcript_inner(inner: Rect, search_open: bool) -> LiveTranscriptAreas {
    let header_h: u16 = if inner.height >= 5 { 3 } else { 0 };
    let (h1, h2, div) = if header_h == 3 {
        (
            Rect::new(inner.x, inner.y, inner.width, 1),
            Rect::new(inner.x, inner.y.saturating_add(1), inner.width, 1),
            Some(Rect::new(
                inner.x,
                inner.y.saturating_add(2),
                inner.width,
                1,
            )),
        )
    } else {
        (
            Rect::new(inner.x, inner.y, 0, 0),
            Rect::new(inner.x, inner.y, 0, 0),
            None,
        )
    };
    let rem_y = inner.y.saturating_add(header_h);
    let rem_h = inner.height.saturating_sub(header_h);
    let (body, search) = if search_open && rem_h >= 2 {
        (
            Rect::new(inner.x, rem_y, inner.width, rem_h - 1),
            Some(Rect::new(
                inner.x,
                rem_y.saturating_add(rem_h - 1),
                inner.width,
                1,
            )),
        )
    } else {
        (Rect::new(inner.x, rem_y, inner.width, rem_h), None)
    };
    LiveTranscriptAreas {
        header_line1: h1,
        header_line2: h2,
        divider_line: div,
        body,
        search,
    }
}

impl LiveState {
    pub fn has_running_role(&self) -> bool {
        if !self.tasks.is_empty() {
            self.tasks.iter().any(|t| t.active_count() > 0)
        } else {
            self.roles.iter().any(|r| r.status.is_active())
        }
    }

    pub fn connected_acp_count(&self) -> usize {
        if !self.tasks.is_empty() {
            self.tasks.iter().map(LiveTaskGroup::acp_count).sum()
        } else {
            self.roles.iter().filter(|r| r.is_acp).count()
        }
    }

    /// Multi-task footer summaries `(task_id, active_count, waiting_perm)`.
    pub fn task_footer_summaries(&self) -> Vec<(String, usize, bool)> {
        self.tasks
            .iter()
            .map(|t| (t.task_id.clone(), t.active_count(), t.has_waiting_perm()))
            .collect()
    }

    pub fn selected_task_group(&self) -> Option<&LiveTaskGroup> {
        let tid = self.selected_task_id.as_deref()?;
        self.tasks.iter().find(|t| t.task_id == tid)
    }

    pub fn selected_entry(&self) -> Option<&LiveRoleEntry> {
        if let Some(seat_key) = self.selected_seat_key.as_deref()
            && let Some(found) = self.roles.iter().find(|r| r.seat_key() == seat_key)
        {
            return Some(found);
        }
        let sel = self.selected_role.as_deref()?;
        self.roles.iter().find(|r| r.role == sel)
    }

    pub fn selected_run(&self) -> Option<(&AcpRoleRunRef, usize, usize)> {
        let entry = self.selected_entry()?;
        if entry.runs.is_empty() {
            return None;
        }
        let total = entry.runs.len();
        let idx = self
            .selected_run_idx
            .map(|i| i.min(total - 1))
            .unwrap_or(total - 1);
        Some((&entry.runs[idx], idx, total))
    }

    pub fn active_blocks(&self) -> &[AcpTranscriptBlock] {
        match self.view_mode {
            LiveViewMode::Single => &self.blocks,
            LiveViewMode::Merged => &self.merged_blocks,
        }
    }

    pub fn pending_perm_card_id(&self) -> Option<&str> {
        if self.view_mode == LiveViewMode::Single
            && let Some(entry) = self.selected_entry()
            && let LiveRoleStatus::WaitingPerm {
                card_id: Some(ref cid),
            } = entry.status
        {
            return Some(cid.as_str());
        }
        self.active_blocks().iter().rev().find_map(|b| {
            if b.kind == AcpLiveEventKind::Perm && b.status.as_deref() == Some("pending") {
                b.card_id.as_deref()
            } else {
                None
            }
        })
    }

    /// Build the visible flattened rows for the left `Task -> Role -> Seat` tree.
    pub fn build_nav_rows(&self) -> Vec<LiveNavRow> {
        let mut rows = Vec::new();
        for task in &self.tasks {
            let t_expanded = !self.collapsed_tasks.contains(&task.task_id);
            let t_active = task.active_count() > 0;
            rows.push(LiveNavRow {
                target: LiveNavTarget::Task {
                    task_id: task.task_id.clone(),
                },
                label: task.task_id.clone(),
                count_badge: None,
                active: t_active,
                waiting_perm: task.has_waiting_perm(),
                expanded: t_expanded,
                indent: 0,
                status_hint: None,
            });
            if !t_expanded {
                continue;
            }
            for rg in &task.roles {
                let r_key = (task.task_id.clone(), rg.role.clone());
                let r_expanded = !self.collapsed_roles.contains(&r_key);
                let count_badge = if rg.seats.is_empty() {
                    None
                } else {
                    Some(format!("×{}", rg.seats.len()))
                };
                rows.push(LiveNavRow {
                    target: LiveNavTarget::Role {
                        task_id: task.task_id.clone(),
                        role: rg.role.clone(),
                    },
                    label: rg.role.clone(),
                    count_badge,
                    active: rg.active_count() > 0,
                    waiting_perm: rg.has_waiting_perm(),
                    expanded: r_expanded,
                    indent: 1,
                    status_hint: None,
                });
                if !r_expanded {
                    continue;
                }
                for seat in &rg.seats {
                    rows.push(LiveNavRow {
                        target: LiveNavTarget::Seat {
                            task_id: task.task_id.clone(),
                            role: rg.role.clone(),
                            seat_key: seat.seat_key(),
                        },
                        label: seat.seat_label.clone(),
                        count_badge: None,
                        active: seat.status.is_active(),
                        waiting_perm: seat.status.is_waiting_perm(),
                        expanded: false,
                        indent: 2,
                        status_hint: Some(seat.status.short_label()),
                    });
                }
            }
        }
        rows
    }

    pub fn select_task_merged(&mut self, task_id: &str) {
        let changed_task = self.selected_task_id.as_deref() != Some(task_id);
        self.selected_task_id = Some(task_id.to_string());
        self.sync_roles_for_selected_task();
        self.view_mode = LiveViewMode::Merged;
        self.merged_role_filter = None;
        if changed_task {
            self.selected_role = self.roles.first().map(|r| r.role.clone());
            self.selected_seat_key = self.roles.first().map(LiveRoleEntry::seat_key);
            self.merged_task_id = None;
            self.merged_offsets.clear();
            self.merged_events.clear();
            self.merged_blocks.clear();
            self.merged_cleared_count = 0;
        }
        self.scroll = 0;
        self.follow = true;
        self.new_while_paused = 0;
        self.sync_nav_cursor_to_selection();
    }

    pub fn select_seat(&mut self, task_id: &str, role: &str, seat_key: &str) {
        let changed = self.selected_task_id.as_deref() != Some(task_id)
            || self.selected_role.as_deref() != Some(role)
            || self.selected_seat_key.as_deref() != Some(seat_key);
        self.selected_task_id = Some(task_id.to_string());
        self.sync_roles_for_selected_task();
        self.view_mode = LiveViewMode::Single;
        if changed {
            self.selected_role = Some(role.to_string());
            self.selected_seat_key = Some(seat_key.to_string());
            self.selected_run_idx = None;
            self.loaded_path = None;
            self.loaded_offset = 0;
            self.cleared_count = 0;
            self.events.clear();
            self.blocks.clear();
            self.scroll = 0;
            self.follow = true;
            self.new_while_paused = 0;
            self.sync_selected_stream();
        }
        self.sync_nav_cursor_to_selection();
    }

    pub fn select_role(&mut self, role: &str) {
        let seat_key = self
            .roles
            .iter()
            .find(|r| r.role == role)
            .map(LiveRoleEntry::seat_key);
        let changed = self.selected_role.as_deref() != Some(role)
            || (seat_key.is_some() && self.selected_seat_key != seat_key);
        self.view_mode = LiveViewMode::Single;
        if changed {
            self.selected_role = Some(role.to_string());
            self.selected_seat_key = seat_key;
            self.selected_run_idx = None;
            self.loaded_path = None;
            self.loaded_offset = 0;
            self.cleared_count = 0;
            self.events.clear();
            self.blocks.clear();
            self.scroll = 0;
            self.follow = true;
            self.new_while_paused = 0;
            self.sync_selected_stream();
        }
        self.sync_nav_cursor_to_selection();
    }

    pub fn toggle_task_fold(&mut self, task_id: &str) {
        if !self.collapsed_tasks.remove(task_id) {
            self.collapsed_tasks.insert(task_id.to_string());
        }
    }

    pub fn toggle_role_fold(&mut self, task_id: &str, role: &str) {
        let key = (task_id.to_string(), role.to_string());
        if !self.collapsed_roles.remove(&key) {
            self.collapsed_roles.insert(key);
        }
    }

    pub fn activate_nav_target(&mut self, target: &LiveNavTarget) {
        match target {
            LiveNavTarget::Task { task_id } => {
                self.select_task_merged(task_id);
            }
            LiveNavTarget::Role { task_id, role } => {
                self.toggle_role_fold(task_id, role);
                self.selected_task_id = Some(task_id.clone());
                self.sync_roles_for_selected_task();
                if self.view_mode == LiveViewMode::Merged {
                    self.merged_role_filter = if self.merged_role_filter.as_deref() == Some(role) {
                        None
                    } else {
                        Some(role.clone())
                    };
                }
            }
            LiveNavTarget::Seat {
                task_id,
                role,
                seat_key,
            } => {
                self.select_seat(task_id, role, seat_key);
            }
        }
    }

    pub fn step_nav(&mut self, delta: isize) {
        let rows = self.build_nav_rows();
        if rows.is_empty() {
            self.nav_cursor = 0;
            return;
        }
        let cur = self.nav_cursor.min(rows.len() - 1);
        let next = (cur as isize + delta).clamp(0, rows.len() as isize - 1) as usize;
        self.nav_cursor = next;
    }

    pub fn step_role(&mut self, delta: isize) {
        if self.roles.is_empty() {
            return;
        }
        let cur = self
            .selected_entry()
            .and_then(|sel| {
                self.roles
                    .iter()
                    .position(|r| r.seat_key() == sel.seat_key())
            })
            .unwrap_or(0);
        let next = (cur as isize + delta).clamp(0, self.roles.len() as isize - 1) as usize;
        let target = self.roles[next].clone();
        self.select_seat(&target.task_id, &target.role, &target.seat_key());
    }

    pub fn step_run(&mut self, delta: isize) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        if entry.runs.is_empty() {
            return;
        }
        let total = entry.runs.len();
        let cur = self
            .selected_run_idx
            .map(|i| i.min(total - 1))
            .unwrap_or(total - 1);
        let next = (cur as isize + delta).clamp(0, total as isize - 1) as usize;
        self.selected_run_idx = if next + 1 == total { None } else { Some(next) };
        self.loaded_path = None;
        self.loaded_offset = 0;
        self.cleared_count = 0;
        self.events.clear();
        self.blocks.clear();
        self.scroll = 0;
        self.follow = self.selected_run_idx.is_none();
        self.new_while_paused = 0;
        self.sync_selected_stream();
    }

    pub fn toggle_view_mode(&mut self) {
        self.view_mode = self.view_mode.toggle();
        self.scroll = 0;
        self.follow = true;
        self.new_while_paused = 0;
        self.sync_nav_cursor_to_selection();
    }

    pub fn toggle_thoughts(&mut self) {
        self.show_thoughts = !self.show_thoughts;
    }

    pub fn cycle_merged_role_filter(&mut self) {
        let mut choices: Vec<Option<String>> = vec![None];
        for role in ["planner", "executor", "reviewer", "solo"] {
            if self.roles.iter().any(|r| r.role == role) {
                choices.push(Some(role.to_string()));
            }
        }
        for r in &self.roles {
            if !choices
                .iter()
                .any(|c| c.as_deref() == Some(r.role.as_str()))
            {
                choices.push(Some(r.role.clone()));
            }
        }
        if choices.len() <= 1 {
            self.merged_role_filter = None;
            return;
        }
        let idx = choices
            .iter()
            .position(|c| c == &self.merged_role_filter)
            .unwrap_or(0);
        self.merged_role_filter = choices[(idx + 1) % choices.len()].clone();
    }

    pub fn clear_view(&mut self) {
        match self.view_mode {
            LiveViewMode::Single => {
                self.cleared_count = self.events.len();
                self.blocks.clear();
            }
            LiveViewMode::Merged => {
                self.merged_cleared_count = self.merged_events.len();
                self.merged_blocks.clear();
            }
        }
        self.scroll = 0;
        self.new_while_paused = 0;
    }

    pub fn jump_to_bottom(&mut self) {
        self.follow = true;
        self.scroll = self.max_scroll;
        self.new_while_paused = 0;
    }

    pub fn toggle_follow(&mut self) {
        self.follow = !self.follow;
        if self.follow {
            self.scroll = self.max_scroll;
            self.new_while_paused = 0;
        }
    }

    fn sync_roles_for_selected_task(&mut self) {
        self.roles = self
            .selected_task_group()
            .map(|t| {
                t.roles
                    .iter()
                    .flat_map(|rg| rg.seats.iter().cloned())
                    .collect()
            })
            .unwrap_or_default();
    }

    fn sync_nav_cursor_to_selection(&mut self) {
        let rows = self.build_nav_rows();
        if rows.is_empty() {
            self.nav_cursor = 0;
            return;
        }
        let found = match self.view_mode {
            LiveViewMode::Merged => self.selected_task_id.as_deref().and_then(|tid| {
                rows.iter().position(
                    |r| matches!(&r.target, LiveNavTarget::Task { task_id } if task_id == tid),
                )
            }),
            LiveViewMode::Single => {
                let tid = self.selected_task_id.as_deref();
                let skey = self.selected_seat_key.as_deref();
                rows.iter().position(|r| {
                    matches!(
                        &r.target,
                        LiveNavTarget::Seat { task_id, seat_key, .. }
                            if tid == Some(task_id.as_str()) && skey == Some(seat_key.as_str())
                    )
                })
            }
        };
        if let Some(i) = found {
            self.nav_cursor = i;
        } else {
            self.nav_cursor = self.nav_cursor.min(rows.len() - 1);
        }
    }

    /// Single-task compatibility refresh (delegates to `refresh_multi`).
    pub fn refresh(
        &mut self,
        root: &Path,
        task_id: Option<&str>,
        sessions: &[SessionRecord],
        live_runtime: &LiveRuntimeState,
    ) {
        let task_ids: Vec<String> = task_id.into_iter().map(str::to_string).collect();
        self.refresh_multi(root, task_id, &task_ids, sessions, live_runtime);
    }

    /// Multi-task refresh: builds `Task -> Role -> Seat` tree across all active tasks,
    /// keeps `roles` synchronized for the selected task, and incrementally tails both
    /// `Single` and `Merged` streams.
    pub fn refresh_multi(
        &mut self,
        root: &Path,
        active_task_id: Option<&str>,
        task_ids: &[String],
        all_sessions: &[SessionRecord],
        live_runtime: &LiveRuntimeState,
    ) {
        let now_ms = now_epoch_ms();

        // Collect deduplicated task IDs preserving active task + configured tasks + any session task.
        let mut ordered_tasks: Vec<String> = Vec::new();
        for tid in task_ids {
            if !ordered_tasks.iter().any(|x| x == tid) {
                ordered_tasks.push(tid.clone());
            }
        }
        if let Some(tid) = active_task_id
            && !ordered_tasks.iter().any(|x| x == tid)
        {
            ordered_tasks.insert(0, tid.to_string());
        }
        for s in all_sessions {
            if !ordered_tasks.iter().any(|x| x == &s.task_id) {
                ordered_tasks.push(s.task_id.clone());
            }
        }

        let mut task_groups: Vec<LiveTaskGroup> = Vec::with_capacity(ordered_tasks.len());
        for tid in &ordered_tasks {
            let task_sessions: Vec<&SessionRecord> =
                all_sessions.iter().filter(|s| s.task_id == *tid).collect();
            let mut runs_by_role = discover_role_runs(root, tid);
            let is_active_task = active_task_id == Some(tid.as_str());

            let mut role_names: Vec<String> = Vec::new();
            for std_role in ["planner", "executor", "reviewer", "solo"] {
                let has_seat = task_sessions.iter().any(|s| s.role == std_role);
                let has_runs = runs_by_role.contains_key(std_role);
                if has_seat || has_runs {
                    role_names.push(std_role.to_string());
                }
            }
            for extra in runs_by_role.keys() {
                if !role_names.iter().any(|r| r == extra) {
                    role_names.push(extra.clone());
                }
            }

            let mut role_groups: Vec<LiveRoleGroup> = Vec::with_capacity(role_names.len());
            for role in role_names {
                let role_seats: Vec<&SessionRecord> = task_sessions
                    .iter()
                    .copied()
                    .filter(|s| s.role == role)
                    .collect();
                let all_role_runs = runs_by_role.remove(&role).unwrap_or_default();
                let activity = if is_active_task {
                    live_runtime
                        .role_activity
                        .get(&role)
                        .copied()
                        .unwrap_or(RoleActivity::Idle)
                } else {
                    RoleActivity::Idle
                };

                let mut seat_entries: Vec<LiveRoleEntry> = Vec::new();
                let mut matched_ticket_ids: HashSet<String> = HashSet::new();

                for (seat_idx, seat) in role_seats.iter().enumerate() {
                    let matching_runs: Vec<AcpRoleRunRef> = if role_seats.len() == 1 {
                        all_role_runs.clone()
                    } else {
                        all_role_runs
                            .iter()
                            .filter(|r| {
                                r.session_id.as_deref() == Some(seat.session_id.as_str())
                                    || (r.acp_session_id.is_some()
                                        && r.acp_session_id == seat.acp_session_id)
                                    || (seat_idx == 0 && r.session_id.is_none())
                            })
                            .cloned()
                            .collect()
                    };
                    for r in &matching_runs {
                        matched_ticket_ids.insert(r.ticket_id.clone());
                    }
                    seat_entries.push(build_seat_entry(
                        tid,
                        &role,
                        Some(seat),
                        matching_runs,
                        activity,
                        now_ms,
                    ));
                }

                // When no seat is bound for `role` in `sessions.json` (e.g., historical runs
                // or file-only fixtures), create synthetic seat entries grouped by `session_id`.
                if role_seats.is_empty() {
                    let mut orphan_by_sid: BTreeMap<String, Vec<AcpRoleRunRef>> = BTreeMap::new();
                    for run in all_role_runs {
                        if matched_ticket_ids.contains(&run.ticket_id) {
                            continue;
                        }
                        let key = run
                            .session_id
                            .clone()
                            .unwrap_or_else(|| format!("{role}/acp"));
                        orphan_by_sid.entry(key).or_default().push(run);
                    }
                    for (sid, runs) in orphan_by_sid {
                        let mut entry = build_seat_entry(tid, &role, None, runs, activity, now_ms);
                        if entry.session_id.is_none() {
                            entry.session_id = Some(sid.clone());
                            entry.seat_label = short_seat_label(&sid, &role);
                        }
                        seat_entries.push(entry);
                    }
                }

                // Sort active seats first inside each role group.
                seat_entries.sort_by(|a, b| {
                    let rank = |s: &LiveRoleEntry| match s.status {
                        LiveRoleStatus::WaitingPerm { .. } => 0u8,
                        LiveRoleStatus::Running { .. } => 1,
                        LiveRoleStatus::Connecting => 2,
                        LiveRoleStatus::Idle { .. } => 3,
                        LiveRoleStatus::NonAcp { .. } => 4,
                    };
                    rank(a)
                        .cmp(&rank(b))
                        .then_with(|| a.seat_label.cmp(&b.seat_label))
                });

                role_groups.push(LiveRoleGroup {
                    role,
                    seats: seat_entries,
                });
            }

            task_groups.push(LiveTaskGroup {
                task_id: tid.clone(),
                roles: role_groups,
            });
        }

        // Keep tasks with active roles first while preserving stable order among peers.
        task_groups.sort_by(|a, b| {
            let a_active = a.active_count() > 0;
            let b_active = b.active_count() > 0;
            b_active.cmp(&a_active)
        });

        self.tasks = task_groups;

        // Ensure `selected_task_id` stays valid (prefer explicit active_task_id on first load).
        let sel_task_valid = self
            .selected_task_id
            .as_deref()
            .is_some_and(|tid| self.tasks.iter().any(|t| t.task_id == tid));
        if !sel_task_valid {
            self.selected_task_id = active_task_id
                .filter(|tid| self.tasks.iter().any(|t| t.task_id == *tid))
                .map(str::to_string)
                .or_else(|| self.tasks.first().map(|t| t.task_id.clone()));
        }

        self.sync_roles_for_selected_task();

        // Ensure selected seat/role stays valid for `selected_task_id`.
        let sel_valid = self.selected_entry().is_some();
        if !sel_valid {
            let best = self
                .roles
                .iter()
                .find(|r| r.status.is_active())
                .or_else(|| self.roles.iter().find(|r| r.is_acp))
                .or_else(|| self.roles.first());
            self.selected_role = best.map(|r| r.role.clone());
            self.selected_seat_key = best.map(LiveRoleEntry::seat_key);
            self.selected_run_idx = None;
            self.loaded_path = None;
            self.loaded_offset = 0;
            self.cleared_count = 0;
            self.events.clear();
            self.blocks.clear();
        }

        self.sync_selected_stream();
        if let Some(tid) = self.selected_task_id.clone() {
            self.sync_merged_stream(root, &tid);
        }
        if self.focus != LiveFocus::Roles {
            self.sync_nav_cursor_to_selection();
        } else {
            let max_idx = self.build_nav_rows().len().saturating_sub(1);
            self.nav_cursor = self.nav_cursor.min(max_idx);
        }
    }

    pub fn sync_selected_stream(&mut self) {
        let target_path = self.selected_run().map(|(r, _, _)| r.events_path.clone());
        match target_path {
            None => {
                self.loaded_path = None;
                self.loaded_offset = 0;
                self.events.clear();
                self.blocks.clear();
            }
            Some(path) => {
                let switched = self.loaded_path.as_ref() != Some(&path);
                if switched {
                    self.loaded_path = Some(path.clone());
                    self.loaded_offset = 0;
                    self.cleared_count = 0;
                    self.events.clear();
                    self.blocks.clear();
                    self.new_while_paused = 0;
                }
                let prev_blocks = self.blocks.len();
                let new_events = read_acp_events_incremental(&path, &mut self.loaded_offset);
                if !new_events.is_empty() || self.blocks.is_empty() {
                    let had_new = !new_events.is_empty();
                    let new_count = new_events.len();
                    self.events.extend(new_events);
                    let slice_start = self.cleared_count.min(self.events.len());
                    self.blocks = coalesce_acp_events(&self.events[slice_start..]);
                    if !switched
                        && had_new
                        && !self.follow
                        && self.view_mode == LiveViewMode::Single
                    {
                        let block_delta = self.blocks.len().saturating_sub(prev_blocks);
                        self.new_while_paused = self
                            .new_while_paused
                            .saturating_add(block_delta.max(new_count.min(1)));
                    }
                }
            }
        }
    }

    fn sync_merged_stream(&mut self, root: &Path, task_id: &str) {
        let switched = self.merged_task_id.as_deref() != Some(task_id);
        if switched {
            self.merged_task_id = Some(task_id.to_string());
            self.merged_offsets.clear();
            self.merged_events.clear();
            self.merged_blocks.clear();
            self.merged_cleared_count = 0;
            if self.view_mode == LiveViewMode::Merged {
                self.new_while_paused = 0;
            }
        }
        let runs = discover_task_runs(root, task_id);
        let prev_blocks = self.merged_blocks.len();
        let mut appended = 0usize;
        for run in &runs {
            let offset = self
                .merged_offsets
                .entry(run.events_path.clone())
                .or_insert(0);
            let new_evs = read_acp_events_incremental(&run.events_path, offset);
            if !new_evs.is_empty() {
                appended += new_evs.len();
                self.merged_events.extend(new_evs);
            }
        }
        if appended > 0 || (self.merged_blocks.is_empty() && !self.merged_events.is_empty()) {
            let start = self.merged_cleared_count.min(self.merged_events.len());
            self.merged_blocks = coalesce_acp_events_merged(&self.merged_events[start..]);
            if !switched && appended > 0 && !self.follow && self.view_mode == LiveViewMode::Merged {
                let block_delta = self.merged_blocks.len().saturating_sub(prev_blocks);
                self.new_while_paused = self.new_while_paused.saturating_add(block_delta.max(1));
            }
        }
    }

    /// Build rendered `Line`s for the current view (`Single` or `Merged`).
    pub fn build_transcript_lines(
        &self,
        theme: &Theme,
        sym: &SymbolSet,
        ascii: bool,
        width: usize,
        search_query: Option<&str>,
    ) -> Vec<Line<'static>> {
        self.build_transcript_lines_with_tools(theme, sym, ascii, width, search_query)
            .0
    }

    /// Build rendered `Line`s alongside a parallel map of line index -> `tool_key` for `[TOOL]`
    /// header lines (enables clicking or pressing `Enter`/`Space` to toggle tool call details).
    pub fn build_transcript_lines_with_tools(
        &self,
        theme: &Theme,
        sym: &SymbolSet,
        ascii: bool,
        width: usize,
        search_query: Option<&str>,
    ) -> (Vec<Line<'static>>, Vec<Option<String>>) {
        let mut out: Vec<Line<'static>> = Vec::new();
        let mut tool_meta: Vec<Option<String>> = Vec::new();
        let bg = theme.panel_bg;
        let muted = Style::default().fg(theme.muted).bg(bg);

        let is_merged = self.view_mode == LiveViewMode::Merged;

        if !is_merged {
            let Some(entry) = self.selected_entry() else {
                out.push(Line::styled("No active ACP sessions", muted));
                out.push(Line::styled(
                    "Bind a role with `orbit bind --transport acp --latest` to stream live turns here.",
                    muted,
                ));
                return lines_without_tools(out);
            };

            if self.blocks.is_empty() {
                if self.cleared_count > 0 {
                    out.push(Line::styled(
                        "View cleared (press r to reload full transcript from disk).",
                        muted,
                    ));
                    return lines_without_tools(out);
                }
                let msg = match &entry.status {
                    LiveRoleStatus::Connecting => "connecting...".to_string(),
                    LiveRoleStatus::Running { elapsed_secs } => {
                        format!("running · {elapsed_secs}s (waiting for first ACP update...)")
                    }
                    LiveRoleStatus::Idle {
                        last_end_ts: Some(ts),
                    } => format!("Last run ended at {ts} · idle"),
                    LiveRoleStatus::Idle { last_end_ts: None } => {
                        "idle · No ACP turns recorded for this seat yet.".to_string()
                    }
                    LiveRoleStatus::WaitingPerm { .. } => {
                        "waiting · perm (press a to answer Decision Card)".to_string()
                    }
                    LiveRoleStatus::NonAcp { detail } => format!("bound via {detail}"),
                };
                out.push(Line::styled(msg, muted));
                if !entry.is_acp {
                    out.push(Line::styled(
                        "Live streaming displays ACP sessions. Rebind with `--transport acp` to stream here.",
                        muted,
                    ));
                } else {
                    let resume_cmd = resume_hint_for_seat(
                        entry.harness.as_deref(),
                        entry.acp_session_id.as_deref(),
                        &entry.task_id,
                        &entry.role,
                    );
                    out.push(Line::styled(
                        format!("Full agent context lives in session · resume: {resume_cmd}"),
                        muted,
                    ));
                }
                return lines_without_tools(out);
            }
        } else if self.merged_blocks.is_empty() {
            if self.merged_cleared_count > 0 {
                out.push(Line::styled(
                    "Merged view cleared (press r to reload task timeline from disk).",
                    muted,
                ));
            } else {
                out.push(Line::styled(
                    "No ACP events recorded for this task yet.",
                    muted,
                ));
            }
            return lines_without_tools(out);
        }

        let blocks = self.active_blocks();
        let pending_perm = self.pending_perm_card_id().map(str::to_string);

        let mut last_was_blank = true;
        let mut last_was_compact = false;
        let mut last_merged_seat: Option<String> = None;

        let push_raw = |out: &mut Vec<Line<'static>>,
                        tool_meta: &mut Vec<Option<String>>,
                        last_blank: &mut bool,
                        line: Line<'static>,
                        toggle_key: Option<String>| {
            *last_blank = false;
            out.push(line);
            tool_meta.push(toggle_key);
        };

        let push_blank = |out: &mut Vec<Line<'static>>,
                          tool_meta: &mut Vec<Option<String>>,
                          last_blank: &mut bool| {
            if !*last_blank {
                out.push(Line::styled("", Style::default().bg(bg)));
                tool_meta.push(None);
                *last_blank = true;
            }
        };

        let mut shown_any = false;
        let mut hidden_thoughts = 0usize;

        for (block_idx, block) in blocks.iter().enumerate() {
            if block.kind == AcpLiveEventKind::Thought && !self.show_thoughts {
                hidden_thoughts += 1;
                continue;
            }
            if is_merged
                && let Some(ref role_filter) = self.merged_role_filter
                && block.role != *role_filter
            {
                continue;
            }
            shown_any = true;

            let role_color = role_accent_color(&block.role, theme);
            let bar_glyph = if ascii { " | " } else { " ▎ " };
            let make_bar = || Span::styled(bar_glyph, Style::default().fg(role_color).bg(bg));
            let seat_display = block
                .session_id
                .as_deref()
                .unwrap_or(block.role.as_str())
                .to_string();

            let is_auto_perm = block.kind == AcpLiveEventKind::Perm
                && block.status.as_deref() == Some("approved")
                && block
                    .result
                    .as_deref()
                    .is_some_and(|r| r.contains("workspace_auto"));

            let tool_key = block
                .tool_id
                .clone()
                .unwrap_or_else(|| format!("tool_{block_idx}"));
            let tool_collapsed =
                self.collapse_tool_details ^ self.collapsed_tools.contains(&tool_key);

            let is_compact_block = matches!(
                block.kind,
                AcpLiveEventKind::Start | AcpLiveEventKind::Attach | AcpLiveEventKind::Config
            ) || is_auto_perm
                || (block.kind == AcpLiveEventKind::Tool && tool_collapsed);

            // In Merged mode, show the role/seat header once per contiguous seat run
            // with a colored left stripe (`▎`) to visually separate roles cleanly.
            if is_merged {
                let seat_changed = last_merged_seat.as_deref() != Some(seat_display.as_str());
                if seat_changed {
                    push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                    let seat_hdr = Line::from(vec![
                        make_bar(),
                        Span::styled(
                            format!("{}  ", block.ts),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            seat_display.clone(),
                            Style::default()
                                .fg(role_color)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]);
                    push_raw(
                        &mut out,
                        &mut tool_meta,
                        &mut last_was_blank,
                        apply_search_highlight_line(&seat_hdr, search_query, theme),
                        None,
                    );
                    last_merged_seat = Some(seat_display.clone());
                } else if !is_compact_block && last_was_compact {
                    push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                }
            } else if !is_compact_block && last_was_compact {
                push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
            }

            let prefix_spans = |show_ts: bool| -> Vec<Span<'static>> {
                if is_merged {
                    vec![make_bar(), Span::styled(" ", Style::default().bg(bg))]
                } else if show_ts {
                    vec![Span::styled(
                        format!("{}  ", block.ts),
                        Style::default().fg(theme.muted).bg(bg),
                    )]
                } else {
                    vec![Span::styled("  ", Style::default().bg(bg))]
                }
            };

            let body_wrap_w = width.saturating_sub(if is_merged { 6 } else { 4 }).max(16);

            match block.kind {
                AcpLiveEventKind::Start | AcpLiveEventKind::Attach | AcpLiveEventKind::Config => {
                    let tag = format!("[{}]", block.kind.tag());
                    let mut spans = prefix_spans(true);
                    spans.push(Span::styled(
                        format!("{tag} "),
                        Style::default().fg(theme.muted).bg(bg),
                    ));
                    spans.push(Span::styled(
                        truncate_display(
                            &single_line_summary(&block.text),
                            width.saturating_sub(22),
                            ascii,
                        ),
                        Style::default().fg(theme.muted).bg(bg),
                    ));
                    push_raw(
                        &mut out,
                        &mut tool_meta,
                        &mut last_was_blank,
                        apply_search_highlight_line(&Line::from(spans), search_query, theme),
                        None,
                    );
                    last_was_compact = true;
                }
                AcpLiveEventKind::Thought => {
                    // `[THOUGHT]` visibility is controlled solely by `v` / `live_show_thoughts`
                    // (no per-block mouse or keyboard fold/unfold).
                    let clean_lines = trim_block_lines(wrap_block_text(&block.text, body_wrap_w));
                    let thought_style = Style::default()
                        .fg(theme.muted)
                        .bg(bg)
                        .add_modifier(Modifier::ITALIC);
                    let mut hdr_spans = prefix_spans(true);
                    hdr_spans.push(Span::styled("[THOUGHT]", thought_style));
                    push_raw(
                        &mut out,
                        &mut tool_meta,
                        &mut last_was_blank,
                        apply_search_highlight_line(&Line::from(hdr_spans), search_query, theme),
                        None,
                    );
                    for wrapped in clean_lines {
                        let mut bspans = prefix_spans(false);
                        bspans.push(Span::styled(wrapped, thought_style));
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(&Line::from(bspans), search_query, theme),
                            None,
                        );
                    }
                    push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                    last_was_compact = false;
                }
                AcpLiveEventKind::Tool => {
                    let raw_name = block.tool_name.as_deref().unwrap_or("tool");
                    let clean_name = single_line_summary(raw_name);
                    let st = block.status.as_deref().unwrap_or("running");
                    let (st_icon, st_color) = match st {
                        "completed" | "done" | "ok" => (sym.done, theme.success),
                        "failed" | "error" => (sym.error, theme.error),
                        _ => (sym.running, theme.accent),
                    };
                    let max_title_w = width
                        .saturating_sub(if is_merged { 28 } else { 34 })
                        .max(12);
                    let short_name = truncate_display(&clean_name, max_title_w, ascii);
                    let title_was_truncated = short_name != clean_name;
                    let pretty_args = block.args.as_deref().and_then(pretty_tool_args);
                    let pretty_res = block.result.as_deref().and_then(pretty_tool_result);
                    let has_details =
                        title_was_truncated || pretty_args.is_some() || pretty_res.is_some();

                    let fold_glyph = if has_details {
                        if tool_collapsed {
                            format!("{} ", sym.fold_closed)
                        } else {
                            format!("{} ", sym.fold_open)
                        }
                    } else {
                        String::new()
                    };
                    let mut hdr_spans = prefix_spans(true);
                    hdr_spans.push(Span::styled(
                        fold_glyph,
                        Style::default().fg(theme.muted).bg(bg),
                    ));
                    hdr_spans.push(Span::styled(
                        "[TOOL] ",
                        Style::default()
                            .fg(theme.info)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    hdr_spans.push(Span::styled(
                        short_name,
                        Style::default()
                            .fg(theme.fg)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    hdr_spans.push(Span::styled("  ", Style::default().bg(bg)));
                    hdr_spans.push(Span::styled(
                        format!("{st_icon} {st}"),
                        Style::default()
                            .fg(st_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    push_raw(
                        &mut out,
                        &mut tool_meta,
                        &mut last_was_blank,
                        apply_search_highlight_line(&Line::from(hdr_spans), search_query, theme),
                        Some(tool_key.clone()),
                    );
                    if !tool_collapsed {
                        if title_was_truncated {
                            for wrapped in trim_block_lines(wrap_block_text(
                                &format!("cmd: {clean_name}"),
                                body_wrap_w,
                            )) {
                                let mut aspans = prefix_spans(false);
                                aspans.push(Span::styled(
                                    wrapped,
                                    Style::default().fg(theme.muted).bg(bg),
                                ));
                                push_raw(
                                    &mut out,
                                    &mut tool_meta,
                                    &mut last_was_blank,
                                    apply_search_highlight_line(
                                        &Line::from(aspans),
                                        search_query,
                                        theme,
                                    ),
                                    None,
                                );
                            }
                        }
                        if let Some(args) = pretty_args {
                            // Avoid duplicating exact command already printed above.
                            if !title_was_truncated || !args.starts_with("cmd: ") {
                                for wrapped in trim_block_lines(wrap_block_text(&args, body_wrap_w))
                                {
                                    let mut aspans = prefix_spans(false);
                                    aspans.push(Span::styled(
                                        wrapped,
                                        Style::default().fg(theme.muted).bg(bg),
                                    ));
                                    push_raw(
                                        &mut out,
                                        &mut tool_meta,
                                        &mut last_was_blank,
                                        apply_search_highlight_line(
                                            &Line::from(aspans),
                                            search_query,
                                            theme,
                                        ),
                                        None,
                                    );
                                }
                            }
                        }
                        if let Some(res) = pretty_res {
                            let summary = format!(
                                "{} {} ({})",
                                sym.arrow,
                                st,
                                truncate_display(&res, width.saturating_sub(22), ascii)
                            );
                            let mut rspans = prefix_spans(false);
                            rspans
                                .push(Span::styled(summary, Style::default().fg(st_color).bg(bg)));
                            push_raw(
                                &mut out,
                                &mut tool_meta,
                                &mut last_was_blank,
                                apply_search_highlight_line(
                                    &Line::from(rspans),
                                    search_query,
                                    theme,
                                ),
                                None,
                            );
                        }
                        push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                        last_was_compact = false;
                    } else {
                        last_was_compact = true;
                    }
                }
                AcpLiveEventKind::Agent | AcpLiveEventKind::Plan => {
                    let is_plan = block.kind == AcpLiveEventKind::Plan;
                    let (tag_str, tag_color) = if is_plan {
                        ("[PLAN]", theme.warning)
                    } else {
                        ("[AGENT]", theme.accent)
                    };
                    let block_key = format!("block_{block_idx}");

                    // Render `[AGENT]` Markdown cleanly (bold, inline code, links, lists, tables,
                    // syntax-highlighted code blocks) via Orbit's shared Markdown engine!
                    let styled_body_lines: Vec<Vec<Span<'static>>> = if !is_plan {
                        let md = crate::markdown::render_markdown_cached(
                            block.text.trim(),
                            body_wrap_w,
                            true,
                            theme,
                            ascii,
                            crate::highlight::is_ready(),
                        );
                        let mut wrapped_md: Vec<Vec<Span<'static>>> = Vec::new();
                        for line in md.lines {
                            for chunk in crate::views::wrap_styled_spans(&line.spans, body_wrap_w) {
                                wrapped_md.push(
                                    chunk
                                        .into_iter()
                                        .map(|s| Span::styled(s.content, s.style.bg(bg)))
                                        .collect(),
                                );
                            }
                        }
                        trim_styled_lines(wrapped_md)
                    } else {
                        let body_style = Style::default().fg(theme.warning).bg(bg);
                        trim_block_lines(wrap_block_text(&block.text, body_wrap_w))
                            .into_iter()
                            .map(|l| vec![Span::styled(l, body_style)])
                            .collect()
                    };

                    let needs_trunc = styled_body_lines.len() > LONG_OUTPUT_PREVIEW_LINES;
                    let expanded = !needs_trunc || self.collapsed_tools.contains(&block_key);

                    let mut hdr_spans = prefix_spans(true);
                    if needs_trunc {
                        hdr_spans.push(Span::styled(
                            format!(
                                "{} ",
                                if expanded {
                                    sym.fold_open
                                } else {
                                    sym.fold_closed
                                }
                            ),
                            Style::default().fg(theme.muted).bg(bg),
                        ));
                    }
                    hdr_spans.push(Span::styled(
                        tag_str,
                        Style::default()
                            .fg(tag_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    push_raw(
                        &mut out,
                        &mut tool_meta,
                        &mut last_was_blank,
                        apply_search_highlight_line(&Line::from(hdr_spans), search_query, theme),
                        needs_trunc.then(|| block_key.clone()),
                    );

                    let visible_count = if expanded {
                        styled_body_lines.len()
                    } else {
                        LONG_OUTPUT_PREVIEW_LINES
                    };
                    for body_spans in styled_body_lines.iter().take(visible_count) {
                        let mut bspans = prefix_spans(false);
                        bspans.extend(body_spans.iter().cloned());
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(&Line::from(bspans), search_query, theme),
                            None,
                        );
                    }
                    if needs_trunc && !expanded {
                        let hidden_n = styled_body_lines.len() - LONG_OUTPUT_PREVIEW_LINES;
                        let ellipsis = if ascii { "..." } else { "…" };
                        let mut more_spans = prefix_spans(false);
                        more_spans.push(Span::styled(
                            format!(
                                "{} {ellipsis} (+{hidden_n} more lines · Enter/click to expand)",
                                sym.fold_closed
                            ),
                            Style::default()
                                .fg(theme.accent)
                                .bg(bg)
                                .add_modifier(Modifier::ITALIC),
                        ));
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(
                                &Line::from(more_spans),
                                search_query,
                                theme,
                            ),
                            Some(block_key),
                        );
                    }
                    push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                    last_was_compact = false;
                }
                AcpLiveEventKind::Perm => {
                    if is_auto_perm {
                        // Opt B: quiet 1-line muted note for workspace_auto approvals so real
                        // pending/human permission prompts jump off the screen.
                        let mut spans = prefix_spans(true);
                        spans.push(Span::styled(
                            format!("{} auto-approved ", sym.done),
                            Style::default().fg(theme.muted).bg(bg),
                        ));
                        spans.push(Span::styled(
                            truncate_display(
                                &single_line_summary(&block.text),
                                width.saturating_sub(28),
                                ascii,
                            ),
                            Style::default().fg(theme.muted).bg(bg),
                        ));
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(&Line::from(spans), search_query, theme),
                            None,
                        );
                        last_was_compact = true;
                    } else {
                        let st = block.status.as_deref().unwrap_or("pending");
                        let (color, suffix) = match st {
                            "approved" => (theme.success, format!("{} approved", sym.done)),
                            "cancelled" | "denied" => {
                                (theme.error, format!("{} cancelled", sym.error))
                            }
                            _ => (theme.warning, format!("{} pending", sym.blocked)),
                        };
                        let mut hdr_spans = prefix_spans(true);
                        hdr_spans.push(Span::styled(
                            "[PERM] ",
                            Style::default()
                                .fg(color)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                        hdr_spans.push(Span::styled(
                            truncate_display(
                                &single_line_summary(&block.text),
                                width.saturating_sub(22),
                                ascii,
                            ),
                            Style::default()
                                .fg(theme.warning)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(
                                &Line::from(hdr_spans),
                                search_query,
                                theme,
                            ),
                            None,
                        );
                        let has_pending_perm = st == "pending"
                            && block.card_id.as_deref().is_some()
                            && block.card_id.as_deref() == pending_perm.as_deref();
                        let hint = if has_pending_perm {
                            "  ·  a choose · y allow once · n cancel"
                        } else {
                            ""
                        };
                        let detail_text = match block.result.as_deref() {
                            Some(res) if !res.is_empty() => format!("{suffix} ({res}){hint}"),
                            _ => format!("{suffix}{hint}"),
                        };
                        let mut dspans = prefix_spans(false);
                        dspans.push(Span::styled(
                            detail_text,
                            Style::default()
                                .fg(color)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(&Line::from(dspans), search_query, theme),
                            None,
                        );
                        push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                        last_was_compact = false;
                    }
                }
                AcpLiveEventKind::End | AcpLiveEventKind::Error => {
                    let is_err = block.kind == AcpLiveEventKind::Error;
                    let color = if is_err { theme.error } else { theme.success };
                    let tag = if is_err { "[ERROR] " } else { "[END] " };
                    let mut hdr_spans = prefix_spans(true);
                    hdr_spans.push(Span::styled(
                        tag,
                        Style::default()
                            .fg(color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    hdr_spans.push(Span::styled(
                        truncate_display(
                            &single_line_summary(&block.text),
                            width.saturating_sub(22),
                            ascii,
                        ),
                        Style::default().fg(color).bg(bg),
                    ));
                    push_raw(
                        &mut out,
                        &mut tool_meta,
                        &mut last_was_blank,
                        apply_search_highlight_line(&Line::from(hdr_spans), search_query, theme),
                        None,
                    );
                    push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                    last_was_compact = false;
                }
            }
        }

        // Trim any trailing blank separator line so scrolling to the bottom lands directly
        // on the last line of content rather than wasted empty padding.
        while out
            .last()
            .is_some_and(|l| l.spans.iter().all(|s| s.content.is_empty()))
        {
            out.pop();
            tool_meta.pop();
        }

        if !shown_any && hidden_thoughts > 0 {
            out.push(Line::styled(
                format!("({hidden_thoughts} [THOUGHT] block(s) hidden · press v to show thoughts)"),
                muted,
            ));
            tool_meta.push(None);
        }

        // Enforce configurable in-memory history cap (default 500 lines) keeping newest lines.
        let cap = self.history_lines.max(20);
        if out.len() > cap {
            let dropped = out.len() - cap;
            out.drain(0..dropped);
            tool_meta.drain(0..dropped);
            let resume_cmd = self
                .selected_entry()
                .map(|e| {
                    resume_hint_for_seat(
                        e.harness.as_deref(),
                        e.acp_session_id.as_deref(),
                        &e.task_id,
                        &e.role,
                    )
                })
                .unwrap_or_else(|| "orbit acp logs".to_string());
            let banner = Line::styled(
                format!(
                    "{} truncated {dropped} older lines (cap {cap}) · full history: {resume_cmd}",
                    if ascii { "..." } else { "···" }
                ),
                Style::default()
                    .fg(theme.muted)
                    .bg(theme.subtle_bg)
                    .add_modifier(Modifier::ITALIC),
            );
            out.insert(0, banner);
            tool_meta.insert(0, None);
        }

        (out, tool_meta)
    }
}

fn build_seat_entry(
    task_id: &str,
    role: &str,
    seat: Option<&SessionRecord>,
    runs: Vec<AcpRoleRunRef>,
    activity: RoleActivity,
    now_ms: u64,
) -> LiveRoleEntry {
    let latest_run = runs.last();
    let is_acp = seat.is_some_and(|s| s.transport == TransportKind::Acp)
        || (seat.is_none() && latest_run.is_some());

    let status = if let Some(run) = latest_run {
        if let Some(cid) = run.pending_perm_card_id.clone() {
            LiveRoleStatus::WaitingPerm { card_id: Some(cid) }
        } else if run.running {
            let started = run.started_ms.unwrap_or(now_ms);
            let elapsed_secs = now_ms.saturating_sub(started) / 1000;
            LiveRoleStatus::Running { elapsed_secs }
        } else if is_acp && activity == RoleActivity::Working {
            LiveRoleStatus::Connecting
        } else {
            LiveRoleStatus::Idle {
                last_end_ts: run.ended_ts.clone(),
            }
        }
    } else if is_acp {
        if activity == RoleActivity::Working {
            LiveRoleStatus::Connecting
        } else {
            LiveRoleStatus::Idle { last_end_ts: None }
        }
    } else if let Some(s) = seat {
        let handle = s
            .handle
            .as_deref()
            .map(|h| format!(" {h}"))
            .unwrap_or_default();
        LiveRoleStatus::NonAcp {
            detail: format!("{}{handle}", s.transport.as_str()),
        }
    } else {
        LiveRoleStatus::Idle { last_end_ts: None }
    };

    let harness = seat
        .and_then(|s| s.harness.clone())
        .or_else(|| latest_run.and_then(|r| r.harness.clone()));
    let transport = seat
        .map(|s| s.transport.as_str().to_string())
        .or_else(|| is_acp.then(|| "acp".to_string()));
    let session_id = seat
        .map(|s| s.session_id.clone())
        .or_else(|| latest_run.and_then(|r| r.session_id.clone()));
    let seat_label = session_id
        .as_deref()
        .map(|sid| short_seat_label(sid, role))
        .unwrap_or_else(|| role.to_string());
    let acp_session_id = seat
        .and_then(|s| s.acp_session_id.clone())
        .or_else(|| latest_run.and_then(|r| r.acp_session_id.clone()));
    let model = seat.and_then(|s| s.model.clone());

    LiveRoleEntry {
        task_id: task_id.to_string(),
        role: role.to_string(),
        harness,
        transport,
        session_id,
        seat_label,
        acp_session_id,
        model,
        is_acp,
        status,
        runs,
    }
}

fn short_seat_label(session_id: &str, role: &str) -> String {
    session_id
        .strip_prefix(&format!("{role}/"))
        .or_else(|| session_id.rsplit('/').next())
        .filter(|s| !s.is_empty())
        .unwrap_or(session_id)
        .to_string()
}

fn role_accent_color(role: &str, theme: &Theme) -> Color {
    match role {
        "planner" => theme.accent,
        "executor" => theme.success,
        "reviewer" => theme.warning,
        "solo" => theme.info,
        _ => theme.fg,
    }
}

pub fn resume_hint_for_seat(
    harness: Option<&str>,
    acp_session_id: Option<&str>,
    task_id: &str,
    role: &str,
) -> String {
    if let Some(sid) = acp_session_id.filter(|s| !s.trim().is_empty()) {
        match harness.unwrap_or("") {
            "antigravity" | "agy" => return format!("agy --resume {sid}"),
            "claude-code" | "claude" => return format!("claude --resume {sid}"),
            "codex" => return format!("codex resume {sid}"),
            "gemini" => return format!("gemini --resume {sid}"),
            "pi" => return format!("pi --session {sid}"),
            _ => {}
        }
    }
    format!("orbit acp logs --task {task_id} --role {role}")
}

fn lines_without_tools(lines: Vec<Line<'static>>) -> (Vec<Line<'static>>, Vec<Option<String>>) {
    let meta = vec![None; lines.len()];
    (lines, meta)
}

/// Word/char-safe text wrapping preserving explicit newlines.
fn wrap_block_text(text: &str, max_width: usize) -> Vec<String> {
    let cap = max_width.max(12);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let trimmed_end = raw_line.trim_end_matches('\r');
        if trimmed_end.is_empty() {
            lines.push(String::new());
            continue;
        }
        if UnicodeWidthStr::width(trimmed_end) <= cap {
            lines.push(trimmed_end.to_string());
            continue;
        }
        let mut cur = String::new();
        let mut cur_w = 0usize;
        for word in trimmed_end.split_inclusive(char::is_whitespace) {
            let ww = UnicodeWidthStr::width(word);
            if cur_w > 0 && cur_w + ww > cap {
                lines.push(cur.trim_end().to_string());
                cur.clear();
                cur_w = 0;
            }
            if ww > cap {
                for ch in word.chars() {
                    let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                    if cur_w + cw > cap && !cur.is_empty() {
                        lines.push(cur.clone());
                        cur.clear();
                        cur_w = 0;
                    }
                    cur.push(ch);
                    cur_w += cw;
                }
            } else {
                cur.push_str(word);
                cur_w += ww;
            }
        }
        if !cur.trim_end().is_empty() {
            lines.push(cur.trim_end().to_string());
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Render the `Live` (`2`) tab: left collapsible `Task -> Role -> Seat` tree + right
/// `Single` / `Merged` transcript stream.
pub fn render(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);

    // 1. Left `Tasks` tree sidebar (`Task -> Role (×N) -> Seat`)
    if let Some(roles_area) = ui.live_roles_area {
        let focused = state.focus == FocusPane::Main && state.live.focus == LiveFocus::Roles;
        let inner = render_pane_frame(state, frame, roles_area, "Tasks", focused);
        if inner.width > 0 && inner.height > 0 {
            let nav_rows = state.live.build_nav_rows();
            let mut lines: Vec<Line<'static>> = Vec::new();
            if nav_rows.is_empty() {
                lines.push(Line::styled(
                    " No active ACP sessions",
                    Style::default().fg(theme.muted).bg(theme.panel_bg),
                ));
            } else {
                let w = inner.width as usize;
                let vp = inner.height as usize;
                let cursor = state.live.nav_cursor.min(nav_rows.len().saturating_sub(1));
                let start = if vp == 0 || nav_rows.len() <= vp {
                    0
                } else if cursor < state.live.nav_scroll {
                    cursor
                } else if cursor >= state.live.nav_scroll + vp {
                    cursor + 1 - vp
                } else {
                    state.live.nav_scroll.min(nav_rows.len().saturating_sub(vp))
                };
                for (abs_idx, row) in nav_rows.iter().enumerate().skip(start).take(vp) {
                    let is_cursor = focused && abs_idx == cursor;
                    let is_active_sel = is_nav_row_selected(&state.live, &row.target);
                    let highlighted = if focused { is_cursor } else { is_active_sel };
                    let row_bg = if highlighted {
                        theme.selected_bg
                    } else {
                        theme.panel_bg
                    };
                    let (dot, dot_color) = if row.waiting_perm {
                        (sym.blocked, theme.warning)
                    } else if row.active {
                        (sym.running, theme.accent)
                    } else {
                        (sym.dot_off, theme.muted)
                    };
                    let indent_str = "  ".repeat(row.indent);
                    let fg = if highlighted {
                        theme.selected_fg
                    } else if is_active_sel {
                        theme.accent
                    } else if row.indent == 0 || row.active {
                        theme.fg
                    } else {
                        theme.muted
                    };
                    let mut text_style = Style::default().fg(fg).bg(row_bg);
                    if row.indent == 0 || highlighted || is_active_sel {
                        text_style = text_style.add_modifier(Modifier::BOLD);
                    }
                    let lead = if is_cursor { sym.cursor } else { " " };
                    let prefix = format!("{lead}{indent_str}{dot} ");
                    let suffix = row
                        .count_badge
                        .as_deref()
                        .map(|c| format!(" {c}"))
                        .unwrap_or_default();
                    let avail = w.saturating_sub(UnicodeWidthStr::width(prefix.as_str()));
                    let full_lbl = format!("{}{}", row.label, suffix);
                    let shown =
                        pad_to_width(&truncate_display(&full_lbl, avail, state.ascii), avail);
                    lines.push(Line::from(vec![
                        Span::styled(prefix, Style::default().fg(dot_color).bg(row_bg)),
                        Span::styled(shown, text_style),
                    ]));
                }
            }
            frame.render_widget(Paragraph::new(lines).style(theme.panel_style()), inner);
        }
    }

    // 2. Right Transcript pane (`Single` or `Merged`)
    let transcript_area = ui.live_transcript_area.unwrap_or(ui.main_area);
    let focused = state.focus == FocusPane::Main && state.live.focus == LiveFocus::Transcript;
    let pane_title = match state.live.view_mode {
        LiveViewMode::Single => "Live · Single",
        LiveViewMode::Merged => "Live · Merged",
    };

    let inner = render_pane_frame(state, frame, transcript_area, pane_title, focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let search_open = state.search.open && state.search.pane == Some(SearchPane::Live);
    let areas = split_transcript_inner(inner, search_open);

    // Header Line 1 & 2 + Divider (when vertical space allows)
    if areas.header_line1.height > 0 {
        let w = areas.header_line1.width as usize;
        let mode_pill = format!("[{}]", state.live.view_mode.label());
        let thoughts_pill = if state.live.show_thoughts {
            String::new()
        } else {
            " [thoughts:off]".to_string()
        };
        let right_l1 = format!("{mode_pill}{thoughts_pill}");
        let left_l1 = match state.live.view_mode {
            LiveViewMode::Single => {
                if let Some(entry) = state.live.selected_entry() {
                    format!(" {} / {} / {}", entry.task_id, entry.role, entry.seat_label)
                } else {
                    format!(
                        " {}",
                        state
                            .live
                            .selected_task_id
                            .as_deref()
                            .unwrap_or("(no task)")
                    )
                }
            }
            LiveViewMode::Merged => {
                let tid = state
                    .live
                    .selected_task_id
                    .as_deref()
                    .unwrap_or("(no task)");
                match state.live.merged_role_filter.as_deref() {
                    Some(rf) => format!(" {tid} · role:{rf}"),
                    None => format!(" {tid}"),
                }
            }
        };
        let l1_avail = w.saturating_sub(UnicodeWidthStr::width(right_l1.as_str()) + 2);
        let l1_trim = truncate_display(&left_l1, l1_avail, state.ascii);
        let l1_pad = w.saturating_sub(
            UnicodeWidthStr::width(l1_trim.as_str())
                + UnicodeWidthStr::width(right_l1.as_str())
                + 1,
        );
        let mut l1_spans = vec![
            Span::styled(
                l1_trim,
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ".repeat(l1_pad), theme.panel_style()),
            Span::styled(
                mode_pill,
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        if !thoughts_pill.is_empty() {
            l1_spans.push(Span::styled(
                thoughts_pill,
                Style::default().fg(theme.warning).bg(theme.panel_bg),
            ));
        }
        l1_spans.push(Span::styled(" ", theme.panel_style()));
        frame.render_widget(
            Paragraph::new(Line::from(l1_spans)).style(theme.panel_style()),
            areas.header_line1,
        );

        // Header Line 2: live status on left; `[auto-scroll]` or `↓ N new` on right.
        let (left_l2, status_color) = match state.live.view_mode {
            LiveViewMode::Single => {
                if let Some(entry) = state.live.selected_entry() {
                    let run_part = match state.live.selected_run() {
                        Some((_, idx, total)) if total > 1 => format!(" · Run {}/{total}", idx + 1),
                        _ => String::new(),
                    };
                    let col = match entry.status {
                        LiveRoleStatus::Running { .. } => theme.accent,
                        LiveRoleStatus::Connecting => theme.info,
                        LiveRoleStatus::WaitingPerm { .. } => theme.warning,
                        _ => theme.muted,
                    };
                    (format!(" {}{run_part}", entry.status.short_label()), col)
                } else {
                    (" idle".to_string(), theme.muted)
                }
            }
            LiveViewMode::Merged => {
                let active = state
                    .live
                    .selected_task_group()
                    .map(LiveTaskGroup::active_count)
                    .unwrap_or(0);
                if active > 0 {
                    (format!(" {active} running"), theme.accent)
                } else {
                    (" idle".to_string(), theme.muted)
                }
            }
        };
        let (right_l2, right_l2_style) = if state.live.follow {
            (
                "[auto-scroll]".to_string(),
                Style::default().fg(theme.success).bg(theme.panel_bg),
            )
        } else if state.live.new_while_paused > 0 {
            let arrow = if state.ascii { "v" } else { "↓" };
            (
                format!("{arrow} {} new", state.live.new_while_paused),
                Style::default()
                    .fg(theme.warning)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            (
                "[paused]".to_string(),
                Style::default().fg(theme.muted).bg(theme.panel_bg),
            )
        };
        let l2_avail = w.saturating_sub(UnicodeWidthStr::width(right_l2.as_str()) + 2);
        let l2_trim = truncate_display(&left_l2, l2_avail, state.ascii);
        let l2_pad = w.saturating_sub(
            UnicodeWidthStr::width(l2_trim.as_str())
                + UnicodeWidthStr::width(right_l2.as_str())
                + 1,
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    l2_trim,
                    Style::default().fg(status_color).bg(theme.panel_bg),
                ),
                Span::styled(" ".repeat(l2_pad), theme.panel_style()),
                Span::styled(right_l2, right_l2_style),
                Span::styled(" ", theme.panel_style()),
            ]))
            .style(theme.panel_style()),
            areas.header_line2,
        );

        if let Some(div) = areas.divider_line {
            let rule = sym.h_rule.repeat(div.width as usize);
            frame.render_widget(
                Paragraph::new(Line::styled(
                    rule,
                    Style::default().fg(theme.border).bg(theme.panel_bg),
                ))
                .style(theme.panel_style()),
                div,
            );
        }
    }

    let body_area = areas.body;
    if body_area.width == 0 || body_area.height == 0 {
        return;
    }

    let query = if state.search.pane == Some(SearchPane::Live) && !state.search.query.is_empty() {
        Some(state.search.query.as_str())
    } else {
        None
    };

    // Reserve 1 column on right for scrollbar so wrapped text never overlaps it.
    let content_w = (body_area.width as usize).saturating_sub(1).max(16);
    let lines = state
        .live
        .build_transcript_lines(theme, &sym, state.ascii, content_w, query);
    let total = lines.len();
    let vp = body_area.height as usize;
    let max_scroll = total.saturating_sub(vp);
    let scroll = if state.live.follow {
        max_scroll
    } else {
        state.live.scroll.min(max_scroll)
    };

    let visible_end = (scroll + vp).min(total);
    let visible_lines: Vec<Line<'static>> = if scroll < total {
        lines[scroll..visible_end].to_vec()
    } else {
        Vec::new()
    };

    let text_area = Rect::new(
        body_area.x,
        body_area.y,
        body_area.width.saturating_sub(1).max(1),
        body_area.height,
    );
    frame.render_widget(
        Paragraph::new(visible_lines).style(theme.panel_style()),
        text_area,
    );

    if let Some(sb) = ui.live_transcript_scrollbar
        && total > vp
    {
        render_scrollbar_track(frame, sb.track, state, total, vp, scroll, focused);
    }

    if let Some(sa) = areas.search {
        render_search_bar(state, frame, sa, SearchPane::Live);
    }
}

fn is_nav_row_selected(live: &LiveState, target: &LiveNavTarget) -> bool {
    match (live.view_mode, target) {
        (LiveViewMode::Merged, LiveNavTarget::Task { task_id }) => {
            live.selected_task_id.as_deref() == Some(task_id.as_str())
        }
        (
            LiveViewMode::Single,
            LiveNavTarget::Seat {
                task_id, seat_key, ..
            },
        ) => {
            live.selected_task_id.as_deref() == Some(task_id.as_str())
                && live.selected_seat_key.as_deref() == Some(seat_key.as_str())
        }
        _ => false,
    }
}

const LONG_OUTPUT_PREVIEW_LINES: usize = 3;

fn single_line_summary(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn trim_block_lines(mut lines: Vec<String>) -> Vec<String> {
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn trim_styled_lines(mut lines: Vec<Vec<Span<'static>>>) -> Vec<Vec<Span<'static>>> {
    let is_blank = |line: &Vec<Span<'static>>| line.iter().all(|s| s.content.trim().is_empty());
    while lines.first().is_some_and(is_blank) {
        lines.remove(0);
    }
    while lines.last().is_some_and(is_blank) {
        lines.pop();
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    lines
}

fn pretty_tool_args(args: &str) -> Option<String> {
    let trimmed = args.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(trimmed)
    {
        if let Some(cmd) = map.get("CommandLine").and_then(|v| v.as_str()) {
            let clean = single_line_summary(cmd);
            if !clean.is_empty() {
                return Some(format!("cmd: {clean}"));
            }
        }
        if let Some(path) = map
            .get("Path")
            .or_else(|| map.get("path"))
            .and_then(|v| v.as_str())
        {
            return Some(format!("path: {path}"));
        }
        if let Some(q) = map
            .get("Query")
            .or_else(|| map.get("query"))
            .and_then(|v| v.as_str())
        {
            return Some(format!("query: {q}"));
        }
        let mut parts = Vec::new();
        for (k, v) in map {
            if matches!(
                k.as_str(),
                "WaitMsBeforeAsync" | "BypassSandbox" | "toolSummary"
            ) {
                continue;
            }
            let val_s = match v {
                serde_json::Value::String(s) => single_line_summary(&s),
                other => other.to_string(),
            };
            if !val_s.is_empty() {
                parts.push(format!("{k}: {val_s}"));
            }
        }
        if !parts.is_empty() {
            return Some(parts.join(" · "));
        }
    }
    Some(trimmed.to_string())
}

fn pretty_tool_result(res: &str) -> Option<String> {
    let trimmed = res.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(trimmed)
    {
        let exit = map.get("exit_code").and_then(|v| v.as_i64());
        let first_out = map.get("output").and_then(|v| v.as_str()).and_then(|o| {
            o.lines()
                .map(str::trim)
                .find(|l| {
                    !l.is_empty()
                        && !l.starts_with("Command exited with code")
                        && *l != "Command output:"
                })
                .map(str::to_string)
        });
        match (exit, first_out) {
            (Some(code), Some(line)) => return Some(format!("exit {code} · {line}")),
            (Some(code), None) => return Some(format!("exit {code}")),
            (None, Some(line)) => return Some(line),
            (None, None) => return None,
        }
    }
    Some(single_line_summary(trimmed))
}

fn pad_to_width(s: &str, width: usize) -> String {
    let cur = UnicodeWidthStr::width(s);
    if cur >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - cur))
    }
}
