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
use crate::views::shell::{
    dim_area_cells, render_main_frame, render_main_header, render_sidebar_frame,
    render_surface_card, selection_bar_span,
};
use crate::views::{
    apply_search_highlight_line, render_scrollbar_track, render_search_bar, truncate_display,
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
    Running {
        elapsed_secs: u64,
    },
    Connecting,
    WaitingPerm {
        card_id: Option<String>,
    },
    Idle {
        last_end_ts: Option<String>,
    },
    Observed {
        activity: RoleActivity,
        detail: String,
    },
}

impl LiveRoleStatus {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Running { .. }
                | Self::Connecting
                | Self::WaitingPerm { .. }
                | Self::Observed {
                    activity: RoleActivity::Working,
                    ..
                }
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
            Self::Observed { detail, .. } => detail.clone(),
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
    pub handle: Option<String>,
    pub termd_generation: Option<u64>,
    pub pid: Option<u32>,
    pub cwd: Option<String>,
    pub session_id: Option<String>,
    pub seat_label: String,
    pub acp_session_id: Option<String>,
    pub model: Option<String>,
    pub is_acp: bool,
    pub is_native_termd: bool,
    pub is_deferred: bool,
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
    Spacer,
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
    pub deferred: bool,
    pub is_native_termd: bool,
    pub transport_tag: Option<String>,
    pub role_name: Option<String>,
    pub seat_count: usize,
    pub active_count: usize,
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
    pub seen_tasks: HashSet<String>,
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
            seen_tasks: HashSet::new(),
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

/// Inner content layout of the right Agents pane (unified 1-line header + body + optional search).
pub struct LiveTranscriptAreas {
    pub header_line1: Rect,
    pub header_line2: Rect,
    pub divider_line: Option<Rect>,
    pub body: Rect,
    pub search: Option<Rect>,
}

pub fn split_transcript_inner(inner: Rect, search_open: bool) -> LiveTranscriptAreas {
    let header_h: u16 = if inner.height >= 2 { 1 } else { 0 };
    let h1 = if header_h == 1 {
        Rect::new(inner.x, inner.y, inner.width, 1)
    } else {
        Rect::new(inner.x, inner.y, 0, 0)
    };
    let h2 = Rect::new(inner.x, inner.y, 0, 0);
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
        divider_line: None,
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
        for (task_idx, task) in self.tasks.iter().enumerate() {
            if task_idx > 0 {
                // Visual breathing spacer between tasks (matching Board mode left rail rhythm).
                rows.push(LiveNavRow {
                    target: LiveNavTarget::Spacer,
                    label: String::new(),
                    count_badge: None,
                    active: false,
                    waiting_perm: false,
                    deferred: false,
                    is_native_termd: false,
                    transport_tag: None,
                    role_name: None,
                    seat_count: 0,
                    active_count: 0,
                    expanded: false,
                    indent: 0,
                    status_hint: None,
                });
            }
            let t_expanded = !self.collapsed_tasks.contains(&task.task_id);
            let t_active_count = task.active_count();
            let t_seat_count: usize = task.roles.iter().map(|rg| rg.seats.len()).sum();
            let t_deferred = task
                .roles
                .iter()
                .flat_map(|rg| rg.seats.iter())
                .any(|s| s.is_deferred);
            let task_badge = if !t_expanded && t_seat_count > 0 {
                if t_active_count > 0 {
                    Some(format!("{t_active_count}/{t_seat_count}"))
                } else {
                    Some(format!("{t_seat_count}"))
                }
            } else {
                None
            };
            rows.push(LiveNavRow {
                target: LiveNavTarget::Task {
                    task_id: task.task_id.clone(),
                },
                label: task.task_id.clone(),
                count_badge: task_badge,
                active: t_active_count > 0,
                waiting_perm: task.has_waiting_perm(),
                deferred: t_deferred,
                is_native_termd: false,
                transport_tag: None,
                role_name: None,
                seat_count: t_seat_count,
                active_count: t_active_count,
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
                // Omit noisy `×1` badge; only show `×N` for multi-seat role groups (`N > 1`).
                let count_badge = if rg.seats.len() > 1 {
                    Some(format!("×{}", rg.seats.len()))
                } else {
                    None
                };
                let r_deferred = rg.seats.iter().any(|s| s.is_deferred);
                rows.push(LiveNavRow {
                    target: LiveNavTarget::Role {
                        task_id: task.task_id.clone(),
                        role: rg.role.clone(),
                    },
                    label: rg.role.clone(),
                    count_badge,
                    active: rg.active_count() > 0,
                    waiting_perm: rg.has_waiting_perm(),
                    deferred: r_deferred,
                    is_native_termd: false,
                    transport_tag: None,
                    role_name: Some(rg.role.clone()),
                    seat_count: rg.seats.len(),
                    active_count: rg.active_count(),
                    expanded: r_expanded,
                    indent: 1,
                    status_hint: None,
                });
                if !r_expanded {
                    continue;
                }
                for seat in &rg.seats {
                    let transport_tag = if seat.is_native_termd {
                        None
                    } else {
                        seat.transport.as_deref().map(short_transport_tag)
                    };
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
                        deferred: seat.is_deferred,
                        is_native_termd: seat.is_native_termd,
                        transport_tag,
                        role_name: Some(rg.role.clone()),
                        seat_count: 1,
                        active_count: usize::from(seat.status.is_active()),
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
        self.seen_tasks.insert(task_id.to_string());
        self.collapsed_tasks.remove(task_id);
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
        self.seen_tasks.insert(task_id.to_string());
        self.collapsed_tasks.remove(task_id);
        self.collapsed_roles
            .remove(&(task_id.to_string(), role.to_string()));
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
        self.seen_tasks.insert(task_id.to_string());
        if !self.collapsed_tasks.remove(task_id) {
            self.collapsed_tasks.insert(task_id.to_string());
        }
        self.anchor_nav_cursor_to(&LiveNavTarget::Task {
            task_id: task_id.to_string(),
        });
    }

    pub fn toggle_role_fold(&mut self, task_id: &str, role: &str) {
        let key = (task_id.to_string(), role.to_string());
        if !self.collapsed_roles.remove(&key) {
            self.collapsed_roles.insert(key);
        }
        self.anchor_nav_cursor_to(&LiveNavTarget::Role {
            task_id: task_id.to_string(),
            role: role.to_string(),
        });
    }

    pub fn anchor_nav_cursor_to(&mut self, target: &LiveNavTarget) {
        let rows = self.build_nav_rows();
        if rows.is_empty() {
            self.nav_cursor = 0;
            self.nav_scroll = 0;
            return;
        }
        if let Some(pos) = rows.iter().position(|r| &r.target == target) {
            self.nav_cursor = pos;
        } else {
            self.nav_cursor = self.nav_cursor.min(rows.len() - 1);
        }
    }

    /// Pure effective scroll offset for the left `Agents` sidebar tree, shared identically
    /// between layout hit-testing (`layout.rs`), mouse click dispatch (`mouse.rs`), and rendering.
    pub fn effective_nav_scroll(&self, total_rows: usize, viewport_h: usize) -> usize {
        if viewport_h == 0 || total_rows <= viewport_h {
            return 0;
        }
        let max_scroll = total_rows.saturating_sub(viewport_h);
        let cursor = self.nav_cursor.min(total_rows - 1);
        let cur = self.nav_scroll.min(max_scroll);
        if cursor < cur {
            cursor
        } else if cursor >= cur + viewport_h {
            (cursor + 1 - viewport_h).min(max_scroll)
        } else {
            cur
        }
    }

    /// Standard tree Left-arrow behavior in the `Agents` sidebar:
    /// collapse an expanded Task/Role, or jump up to its parent row.
    pub fn fold_or_parent_nav(&mut self) {
        let rows = self.build_nav_rows();
        let Some(row) = rows.get(self.nav_cursor).cloned() else {
            return;
        };
        match row.target {
            LiveNavTarget::Spacer => {}
            LiveNavTarget::Task { task_id } => {
                if row.expanded {
                    self.seen_tasks.insert(task_id.clone());
                    self.collapsed_tasks.insert(task_id.clone());
                    self.anchor_nav_cursor_to(&LiveNavTarget::Task { task_id });
                }
            }
            LiveNavTarget::Role { task_id, role } => {
                if row.expanded {
                    self.collapsed_roles.insert((task_id.clone(), role.clone()));
                    self.anchor_nav_cursor_to(&LiveNavTarget::Role { task_id, role });
                } else {
                    self.anchor_nav_cursor_to(&LiveNavTarget::Task { task_id });
                }
            }
            LiveNavTarget::Seat { task_id, role, .. } => {
                self.anchor_nav_cursor_to(&LiveNavTarget::Role { task_id, role });
            }
        }
    }

    /// Standard tree Right-arrow behavior in the `Agents` sidebar:
    /// expand a collapsed Task/Role (`true`), or signal caller to move focus to right pane (`false`).
    pub fn unfold_or_focus_right(&mut self) -> bool {
        let rows = self.build_nav_rows();
        let Some(row) = rows.get(self.nav_cursor).cloned() else {
            return false;
        };
        match row.target {
            LiveNavTarget::Task { task_id } if !row.expanded => {
                self.seen_tasks.insert(task_id.clone());
                self.collapsed_tasks.remove(&task_id);
                self.anchor_nav_cursor_to(&LiveNavTarget::Task { task_id });
                true
            }
            LiveNavTarget::Role { task_id, role } if !row.expanded => {
                self.collapsed_roles
                    .remove(&(task_id.clone(), role.clone()));
                self.anchor_nav_cursor_to(&LiveNavTarget::Role { task_id, role });
                true
            }
            _ => false,
        }
    }

    pub fn activate_nav_target(&mut self, target: &LiveNavTarget) {
        match target {
            LiveNavTarget::Spacer => {}
            LiveNavTarget::Task { task_id } => {
                self.toggle_task_fold(task_id);
            }
            LiveNavTarget::Role { task_id, role } => {
                self.toggle_role_fold(task_id, role);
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
        let step = if delta >= 0 { 1isize } else { -1isize };
        let mut idx = self.nav_cursor.min(rows.len() - 1) as isize;
        for _ in 0..rows.len() {
            let cand = (idx + step).clamp(0, rows.len() as isize - 1);
            if cand == idx {
                break;
            }
            idx = cand;
            if !matches!(rows[idx as usize].target, LiveNavTarget::Spacer) {
                self.nav_cursor = idx as usize;
                return;
            }
        }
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
        for role in ["planner", "executor", "reviewer", "tracker", "solo"] {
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

            // The selected task already has the complete adapter snapshot.
            let background = (!is_active_task)
                .then(|| crate::v5_adapter::background_runtime(tid, &task_sessions, live_runtime));
            let live_runtime = background.as_ref().unwrap_or(live_runtime);
            let mut role_names: Vec<String> = Vec::new();
            for std_role in ["planner", "executor", "reviewer", "tracker", "solo"] {
                let has_seat = task_sessions.iter().any(|s| s.role == std_role);
                let has_runs = runs_by_role.contains_key(std_role);
                if has_seat || has_runs {
                    role_names.push(std_role.to_string());
                }
            }
            for s in &task_sessions {
                if !role_names.iter().any(|r| r == &s.role) {
                    role_names.push(s.role.clone());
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
                    let seat_activity = live_runtime
                        .role_activity
                        .get(&seat.seat_key())
                        .or_else(|| live_runtime.role_activity.get(&role))
                        .copied()
                        .unwrap_or(activity);
                    seat_entries.push(build_seat_entry(
                        tid,
                        &role,
                        Some(seat),
                        matching_runs,
                        seat_activity,
                        live_runtime,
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
                        let mut entry = build_seat_entry(
                            tid,
                            &role,
                            None,
                            runs,
                            activity,
                            live_runtime,
                            now_ms,
                        );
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
                        LiveRoleStatus::Observed {
                            activity: RoleActivity::Working,
                            ..
                        } => 1,
                        LiveRoleStatus::Observed { .. } => 4,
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

        // Default fold policy applied ONCE per newly discovered task:
        // expand ONLY the currently selected task; collapse other tasks to 1 row.
        // Subsequent refreshes NEVER override the user's manual fold/unfold choices.
        for t in &self.tasks {
            if self.seen_tasks.insert(t.task_id.clone()) {
                if self.selected_task_id.as_deref() == Some(t.task_id.as_str()) {
                    self.collapsed_tasks.remove(&t.task_id);
                } else {
                    self.collapsed_tasks.insert(t.task_id.clone());
                }
            }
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
        let bg = theme.surface_0;
        let muted = Style::default().fg(theme.muted).bg(bg);

        let is_merged = self.view_mode == LiveViewMode::Merged;

        if !is_merged {
            let Some(entry) = self.selected_entry() else {
                out.push(Line::styled("No agent seats", muted));
                out.push(Line::styled(
                    "Press [n] to spawn & bind a native interactive agent, or run:",
                    muted,
                ));
                out.push(Line::styled(
                    "  orbit bind --transport native_termd --new-session",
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
                    LiveRoleStatus::Observed { detail, .. } => detail.clone(),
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
        let mut seat_turn_start_ms: BTreeMap<String, u64> = BTreeMap::new();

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

        let mut hidden_thoughts = 0usize;
        let mut visible: Vec<(usize, &AcpTranscriptBlock)> = Vec::with_capacity(blocks.len());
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
            visible.push((block_idx, block));
        }

        let shown_any = !visible.is_empty();
        let sep_dot = if ascii { " | " } else { " · " };
        let bar_glyph = if ascii { " | " } else { " ▎ " };
        let rule_ch = sym.h_rule;
        let rail_glyph = if ascii { "| " } else { "│ " };

        let mut vi = 0usize;
        while vi < visible.len() {
            let (block_idx, block) = visible[vi];
            let role_color = role_accent_color(&block.role, theme);
            let make_bar = || Span::styled(bar_glyph, Style::default().fg(role_color).bg(bg));
            let seat_display = block
                .session_id
                .as_deref()
                .unwrap_or(block.role.as_str())
                .to_string();

            seat_turn_start_ms
                .entry(seat_display.clone())
                .or_insert(block.epoch_ms);

            // Fold contiguous lifecycle events (`Start` / `Attach` / `Config`) for the same seat
            // into one clean bracketless turn header: `── planner/agy-acp · 20:02:11 ──`.
            if matches!(
                block.kind,
                AcpLiveEventKind::Start | AcpLiveEventKind::Attach | AcpLiveEventKind::Config
            ) {
                let mut end_vi = vi + 1;
                while end_vi < visible.len() {
                    let (_, nb) = visible[end_vi];
                    let nseat = nb.session_id.as_deref().unwrap_or(nb.role.as_str());
                    if nseat == seat_display.as_str()
                        && matches!(
                            nb.kind,
                            AcpLiveEventKind::Start
                                | AcpLiveEventKind::Attach
                                | AcpLiveEventKind::Config
                        )
                    {
                        end_vi += 1;
                    } else {
                        break;
                    }
                }
                seat_turn_start_ms.insert(seat_display.clone(), block.epoch_ms);
                push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                let turn_hdr = build_turn_header_line(
                    is_merged,
                    bar_glyph,
                    rule_ch,
                    sep_dot,
                    &seat_display,
                    &block.ts,
                    role_color,
                    theme,
                    width,
                );
                push_raw(
                    &mut out,
                    &mut tool_meta,
                    &mut last_was_blank,
                    apply_search_highlight_line(&turn_hdr, search_query, theme),
                    None,
                );
                last_merged_seat = Some(seat_display);
                last_was_compact = false;
                vi = end_vi;
                continue;
            }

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

            let is_compact_block =
                is_auto_perm || (block.kind == AcpLiveEventKind::Tool && tool_collapsed);

            // In Merged mode, emit a clean turn/seat header when the seat changes without a `Start`.
            if is_merged {
                let seat_changed = last_merged_seat.as_deref() != Some(seat_display.as_str());
                if seat_changed {
                    push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                    let turn_hdr = build_turn_header_line(
                        true,
                        bar_glyph,
                        rule_ch,
                        sep_dot,
                        &seat_display,
                        &block.ts,
                        role_color,
                        theme,
                        width,
                    );
                    push_raw(
                        &mut out,
                        &mut tool_meta,
                        &mut last_was_blank,
                        apply_search_highlight_line(&turn_hdr, search_query, theme),
                        None,
                    );
                    last_merged_seat = Some(seat_display.clone());
                } else if !is_compact_block && last_was_compact {
                    push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                }
            } else if !is_compact_block && last_was_compact {
                push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
            }

            let prefix_spans = |indent_body: bool| -> Vec<Span<'static>> {
                if is_merged {
                    if indent_body {
                        vec![make_bar(), Span::styled("  ", Style::default().bg(bg))]
                    } else {
                        vec![make_bar()]
                    }
                } else if indent_body {
                    vec![Span::styled("  ", Style::default().bg(bg))]
                } else {
                    Vec::new()
                }
            };

            let body_wrap_w = width.saturating_sub(if is_merged { 6 } else { 4 }).max(16);

            // Group runs of 2+ consecutive completed `Tool` calls for the same seat into a single
            // expandable summary row (`▸ ✓ Ran 4 commands · Read 2 files`), while keeping any
            // running or failed tool individually visible!
            if is_completed_tool_block(block) {
                let mut end_vi = vi + 1;
                while end_vi < visible.len() {
                    let (_, nb) = visible[end_vi];
                    let nseat = nb.session_id.as_deref().unwrap_or(nb.role.as_str());
                    if nseat == seat_display.as_str() && is_completed_tool_block(nb) {
                        end_vi += 1;
                    } else {
                        break;
                    }
                }
                if end_vi - vi >= 2 {
                    let group_key = format!("toolgrp_{tool_key}");
                    let group_collapsed =
                        self.collapse_tool_details ^ self.collapsed_tools.contains(&group_key);
                    let group_slice = &visible[vi..end_vi];
                    let summary = summarize_tool_group(group_slice, ascii);
                    if group_collapsed {
                        let mut gspans = prefix_spans(false);
                        gspans.push(Span::styled(
                            format!("{} ", sym.fold_closed),
                            Style::default().fg(theme.muted).bg(bg),
                        ));
                        gspans.push(Span::styled(
                            format!("{} ", sym.done),
                            Style::default()
                                .fg(theme.success)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                        gspans.push(Span::styled(
                            truncate_display(&summary, width.saturating_sub(24), ascii),
                            Style::default()
                                .fg(theme.fg)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                        gspans.push(Span::styled(
                            "  (t / click)",
                            Style::default().fg(theme.muted).bg(bg),
                        ));
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(&Line::from(gspans), search_query, theme),
                            Some(group_key),
                        );
                        last_was_compact = true;
                        vi = end_vi;
                        continue;
                    } else if self.collapse_tool_details {
                        // User expanded this specific group while global collapse is on:
                        // emit a quiet clickable fold-back header, then render each tool inside.
                        let mut gspans = prefix_spans(false);
                        gspans.push(Span::styled(
                            format!("{} ", sym.fold_open),
                            Style::default().fg(theme.muted).bg(bg),
                        ));
                        gspans.push(Span::styled(
                            format!("{} ", sym.done),
                            Style::default().fg(theme.success).bg(bg),
                        ));
                        gspans.push(Span::styled(
                            summary,
                            Style::default().fg(theme.muted).bg(bg),
                        ));
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(&Line::from(gspans), search_query, theme),
                            Some(group_key),
                        );
                        for &(sub_idx, sub_block) in group_slice {
                            let sub_key = sub_block
                                .tool_id
                                .clone()
                                .unwrap_or_else(|| format!("tool_{sub_idx}"));
                            let sub_collapsed = self.collapse_tool_details
                                ^ self.collapsed_tools.contains(&sub_key);
                            render_single_tool_block(
                                sub_block,
                                &sub_key,
                                sub_collapsed,
                                is_merged,
                                bar_glyph,
                                role_color,
                                body_wrap_w,
                                width,
                                theme,
                                sym,
                                ascii,
                                search_query,
                                &mut out,
                                &mut tool_meta,
                                &mut last_was_blank,
                                &mut last_was_compact,
                            );
                        }
                        vi = end_vi;
                        continue;
                    }
                    // When global `t` expand-all is active, render every tool in the run expanded.
                    for &(sub_idx, sub_block) in group_slice {
                        let sub_key = sub_block
                            .tool_id
                            .clone()
                            .unwrap_or_else(|| format!("tool_{sub_idx}"));
                        let sub_collapsed =
                            self.collapse_tool_details ^ self.collapsed_tools.contains(&sub_key);
                        render_single_tool_block(
                            sub_block,
                            &sub_key,
                            sub_collapsed,
                            is_merged,
                            bar_glyph,
                            role_color,
                            body_wrap_w,
                            width,
                            theme,
                            sym,
                            ascii,
                            search_query,
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            &mut last_was_compact,
                        );
                    }
                    vi = end_vi;
                    continue;
                }
            }

            match block.kind {
                AcpLiveEventKind::Start | AcpLiveEventKind::Attach | AcpLiveEventKind::Config => {
                    // Handled above by contiguous lifecycle folding.
                }
                AcpLiveEventKind::Thought => {
                    // Subtle dimmed `│` rail; visibility controlled strictly by `v` / `live_show_thoughts`
                    // (no per-block mouse or keyboard fold/unfold).
                    let thought_w = body_wrap_w.saturating_sub(2).max(14);
                    let clean_lines = trim_block_lines(wrap_block_text(&block.text, thought_w));
                    let rail_style = Style::default().fg(theme.border).bg(bg);
                    let thought_style = Style::default()
                        .fg(theme.muted)
                        .bg(bg)
                        .add_modifier(Modifier::ITALIC);
                    for wrapped in clean_lines {
                        let mut bspans = prefix_spans(false);
                        bspans.push(Span::styled(rail_glyph, rail_style));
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
                    render_single_tool_block(
                        block,
                        &tool_key,
                        tool_collapsed,
                        is_merged,
                        bar_glyph,
                        role_color,
                        body_wrap_w,
                        width,
                        theme,
                        sym,
                        ascii,
                        search_query,
                        &mut out,
                        &mut tool_meta,
                        &mut last_was_blank,
                        &mut last_was_compact,
                    );
                }
                AcpLiveEventKind::Agent | AcpLiveEventKind::Plan => {
                    let is_plan = block.kind == AcpLiveEventKind::Plan;
                    let block_key = format!("block_{block_idx}");

                    // Render prose-first Markdown cleanly via Orbit's shared Markdown engine
                    // (no noisy `[AGENT]` bracket tag line).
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

                    if is_plan {
                        let mut hdr_spans = prefix_spans(false);
                        hdr_spans.push(Span::styled(
                            "Plan",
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
                            needs_trunc.then(|| block_key.clone()),
                        );
                    }

                    let visible_count = if expanded {
                        styled_body_lines.len()
                    } else {
                        LONG_OUTPUT_PREVIEW_LINES
                    };
                    for (line_i, body_spans) in
                        styled_body_lines.iter().take(visible_count).enumerate()
                    {
                        let mut bspans = prefix_spans(is_plan);
                        bspans.extend(body_spans.iter().cloned());
                        let toggle = if !is_plan && needs_trunc && line_i == 0 {
                            Some(block_key.clone())
                        } else {
                            None
                        };
                        push_raw(
                            &mut out,
                            &mut tool_meta,
                            &mut last_was_blank,
                            apply_search_highlight_line(&Line::from(bspans), search_query, theme),
                            toggle,
                        );
                    }
                    if needs_trunc && !expanded {
                        let hidden_n = styled_body_lines.len() - LONG_OUTPUT_PREVIEW_LINES;
                        let ellipsis = if ascii { "..." } else { "…" };
                        let mut more_spans = prefix_spans(is_plan);
                        more_spans.push(Span::styled(
                            format!(
                                "{} {ellipsis} +{hidden_n} lines (Enter/click to expand)",
                                sym.fold_closed
                            ),
                            Style::default()
                                .fg(theme.muted)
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
                        // Quiet 1-line muted note for `workspace_auto` approvals so real
                        // pending human permission prompts jump off the screen.
                        let mut spans = prefix_spans(false);
                        spans.push(Span::styled(
                            format!("{} auto-approved ", sym.done),
                            Style::default().fg(theme.muted).bg(bg),
                        ));
                        spans.push(Span::styled(
                            truncate_display(
                                &single_line_summary(&block.text),
                                width.saturating_sub(24),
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
                        let (color, lead_label) = match st {
                            "approved" => {
                                (theme.success, format!("{} Permission approved: ", sym.done))
                            }
                            "cancelled" | "denied" => {
                                (theme.error, format!("{} Permission cancelled: ", sym.error))
                            }
                            _ => (
                                theme.warning,
                                format!("{} Permission required: ", sym.blocked),
                            ),
                        };
                        let mut hdr_spans = prefix_spans(false);
                        hdr_spans.push(Span::styled(
                            lead_label,
                            Style::default()
                                .fg(color)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                        hdr_spans.push(Span::styled(
                            truncate_display(
                                &single_line_summary(&block.text),
                                width.saturating_sub(28),
                                ascii,
                            ),
                            Style::default()
                                .fg(theme.fg)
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
                        if has_pending_perm {
                            let mut dspans = prefix_spans(true);
                            dspans.push(Span::styled(
                                "a choose · y allow once · n cancel",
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
                                    &Line::from(dspans),
                                    search_query,
                                    theme,
                                ),
                                None,
                            );
                        } else if let Some(res) = block.result.as_deref().filter(|r| !r.is_empty())
                        {
                            let mut dspans = prefix_spans(true);
                            dspans.push(Span::styled(
                                res.to_string(),
                                Style::default().fg(color).bg(bg),
                            ));
                            push_raw(
                                &mut out,
                                &mut tool_meta,
                                &mut last_was_blank,
                                apply_search_highlight_line(
                                    &Line::from(dspans),
                                    search_query,
                                    theme,
                                ),
                                None,
                            );
                        }
                        push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                        last_was_compact = false;
                    }
                }
                AcpLiveEventKind::End | AcpLiveEventKind::Error => {
                    let is_err = block.kind == AcpLiveEventKind::Error;
                    let summary = single_line_summary(&block.text);
                    if is_err {
                        let mut hdr_spans = prefix_spans(false);
                        hdr_spans.push(Span::styled(
                            format!("{} Error: ", sym.error),
                            Style::default()
                                .fg(theme.error)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                        hdr_spans.push(Span::styled(
                            truncate_display(&summary, width.saturating_sub(16), ascii),
                            Style::default().fg(theme.error).bg(bg),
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
                    } else {
                        let dur_part = seat_turn_start_ms
                            .get(&seat_display)
                            .and_then(|start| {
                                let secs = block.epoch_ms.saturating_sub(*start) / 1000;
                                (secs > 0).then(|| format!("{sep_dot}{secs}s"))
                            })
                            .unwrap_or_default();
                        let detail_part = if summary.is_empty()
                            || summary.eq_ignore_ascii_case("stopReason=end_turn")
                            || summary.eq_ignore_ascii_case("end_turn")
                        {
                            String::new()
                        } else {
                            format!(
                                "{sep_dot}{}",
                                truncate_display(&summary, width.saturating_sub(28), ascii)
                            )
                        };
                        let mut hdr_spans = prefix_spans(false);
                        hdr_spans.push(Span::styled(
                            format!("{} Turn complete", sym.done),
                            Style::default().fg(theme.success).bg(bg),
                        ));
                        if !dur_part.is_empty() || !detail_part.is_empty() {
                            hdr_spans.push(Span::styled(
                                format!("{dur_part}{detail_part}"),
                                Style::default().fg(theme.muted).bg(bg),
                            ));
                        }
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
                    }
                    push_blank(&mut out, &mut tool_meta, &mut last_was_blank);
                    last_was_compact = false;
                }
            }
            vi += 1;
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
    live_runtime: &LiveRuntimeState,
    now_ms: u64,
) -> LiveRoleEntry {
    let latest_run = runs.last();
    let is_acp = seat.is_some_and(|s| s.transport == TransportKind::Acp)
        || (seat.is_none() && latest_run.is_some());

    let daemon_known_dead = live_runtime.daemon_pid.is_some() && !live_runtime.daemon_running;
    let observation = seat.and_then(|s| live_runtime.seat_status_detail.get(&s.seat_key()));
    let overridden =
        observation.is_some_and(|s| crate::v5_adapter::runtime_activity(s, now_ms).is_some());
    let status = if is_acp
        && matches!(
            activity,
            RoleActivity::Crashed | RoleActivity::Stalled | RoleActivity::Blocked
        )
        && !(activity == RoleActivity::Blocked
            && latest_run.is_some_and(|r| r.running && r.pending_perm_card_id.is_some()))
    {
        LiveRoleStatus::Observed {
            activity,
            detail: activity.label().into(),
        }
    } else if is_acp && let Some(run) = latest_run {
        let ticket_settled = live_runtime.settled_tickets.contains(&run.ticket_id);
        let run_is_live = run.running
            && !ticket_settled
            && !daemon_known_dead
            && !(overridden && activity == RoleActivity::Idle);
        if run_is_live && let Some(cid) = run.pending_perm_card_id.clone() {
            LiveRoleStatus::WaitingPerm { card_id: Some(cid) }
        } else if run_is_live {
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
        let seat_key = s.seat_key();
        let defer_suffix = live_runtime
            .deferred_wakes
            .get(&seat_key)
            .filter(|dw| dw.task_id == task_id)
            .or_else(|| {
                live_runtime
                    .all_deferred_wakes
                    .get(&(task_id.to_string(), role.to_string()))
                    .filter(|dw| {
                        dw.target_seat
                            .as_deref()
                            .is_none_or(|ts| ts == s.session_id || ts == seat_key)
                    })
            })
            .or_else(|| {
                live_runtime.deferred_wakes.get(role).filter(|dw| {
                    dw.task_id == task_id
                        && dw
                            .target_seat
                            .as_deref()
                            .is_none_or(|ts| ts == s.session_id || ts == seat_key)
                })
            })
            .map(|dw| {
                format!(
                    " | {}",
                    dw.compact_label(now_ms, live_runtime.daemon_running, true)
                )
            })
            .unwrap_or_default();
        let warning = if observation.is_some_and(|s| s.unacked) {
            " [unacked wake]"
        } else {
            ""
        };
        LiveRoleStatus::Observed {
            activity,
            detail: format!(
                "{}{warning}{defer_suffix} | {}{handle}",
                activity.label(),
                s.transport.as_str()
            ),
        }
    } else {
        LiveRoleStatus::Idle { last_end_ts: None }
    };

    let is_deferred = seat.is_some_and(|s| {
        let seat_key = s.seat_key();
        live_runtime
            .deferred_wakes
            .get(&seat_key)
            .is_some_and(|dw| dw.task_id == task_id)
            || live_runtime
                .all_deferred_wakes
                .get(&(task_id.to_string(), role.to_string()))
                .is_some_and(|dw| {
                    dw.target_seat
                        .as_deref()
                        .is_none_or(|ts| ts == s.session_id || ts == seat_key)
                })
            || live_runtime.deferred_wakes.get(role).is_some_and(|dw| {
                dw.task_id == task_id
                    && dw
                        .target_seat
                        .as_deref()
                        .is_none_or(|ts| ts == s.session_id || ts == seat_key)
            })
    });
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
    let handle = seat.and_then(|s| s.handle.clone());
    let termd_generation = seat.and_then(|s| s.termd_generation);
    let pid = seat.and_then(|s| s.pid);
    let cwd = seat.and_then(|s| s.cwd.clone());
    let is_native_termd = seat.is_some_and(|s| s.transport == TransportKind::NativeTermd);

    LiveRoleEntry {
        task_id: task_id.to_string(),
        role: role.to_string(),
        harness,
        transport,
        handle,
        termd_generation,
        pid,
        cwd,
        session_id,
        seat_label,
        acp_session_id,
        model,
        is_acp,
        is_native_termd,
        is_deferred,
        status,
        runs,
    }
}

fn short_transport_tag(raw: &str) -> String {
    match raw {
        "rex_block" => "rex".to_string(),
        "herdr_pane" => "herdr".to_string(),
        "tmux_pane" => "tmux".to_string(),
        "native_termd" => "termd".to_string(),
        "pi_rpc" => "pi".to_string(),
        "orbit_pty" => "pty".to_string(),
        other => other.to_string(),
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
    theme.role_color(role)
}

pub fn resume_hint_for_seat(
    harness: Option<&str>,
    acp_session_id: Option<&str>,
    task_id: &str,
    role: &str,
) -> String {
    if let Some(sid) = acp_session_id.filter(|s| !s.trim().is_empty())
        && let Some(cmd) =
            orbit_core::v5::acp_catalog::format_cold_resume_command(harness.unwrap_or(""), sid)
    {
        return cmd;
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

/// Render the `Agents` (`2`) tab: left collapsible `Task -> Role -> Seat` tree + right
/// embedded native `termd` terminal, external seat summary card, or ACP transcript stream.
pub fn render(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let in_passthrough =
        state.term_input.mode == crate::input_router::TerminalInputMode::Passthrough;

    // 1. Left `Agents` tree sidebar (`surface_1` rounded frame, dimmed in `TERMINAL` mode)
    if let Some(roles_area) = ui.live_roles_area {
        let focused = !in_passthrough
            && state.focus == FocusPane::Main
            && state.live.focus == LiveFocus::Roles;
        let right_hint = if roles_area.width >= 30 {
            "[n] new · [u] retire"
        } else {
            "[n] new"
        };
        let inner = render_sidebar_frame(state, frame, roles_area, "Agents", right_hint, focused);
        if inner.width > 0 && inner.height > 0 {
            let nav_rows = state.live.build_nav_rows();
            let mut lines: Vec<Line<'static>> = Vec::new();
            if nav_rows.is_empty() {
                lines.push(Line::styled(
                    format!(" {}", state.lang.live_no_sessions()),
                    Style::default().fg(theme.muted).bg(theme.surface_1),
                ));
                lines.push(Line::styled(
                    format!(" [{}] Spawn & Bind Agent", state.keymap.spawn_seat.label),
                    Style::default().fg(theme.accent).bg(theme.surface_1),
                ));
            } else {
                let w = inner.width as usize;
                let vp = inner.height as usize;
                let cursor = state.live.nav_cursor.min(nav_rows.len().saturating_sub(1));
                let start = state.live.effective_nav_scroll(nav_rows.len(), vp);
                for (abs_idx, row) in nav_rows.iter().enumerate().skip(start).take(vp) {
                    if matches!(row.target, LiveNavTarget::Spacer) {
                        lines.push(Line::styled("", Style::default().bg(theme.surface_1)));
                        continue;
                    }
                    let is_cursor = focused && abs_idx == cursor;
                    let is_active_sel = is_nav_row_selected(&state.live, &row.target);
                    let highlighted = if focused { is_cursor } else { is_active_sel };
                    let row_bg = if highlighted {
                        theme.surface_2
                    } else {
                        theme.surface_1
                    };
                    let role_col = row
                        .role_name
                        .as_deref()
                        .map(|r| theme.role_color(r))
                        .unwrap_or(theme.accent);
                    let bar = selection_bar_span(highlighted, role_col, row_bg, state.ascii);

                    let observed = row
                        .status_hint
                        .as_deref()
                        .and_then(|hint| hint.split_whitespace().next())
                        .filter(|k| {
                            matches!(
                                *k,
                                "working"
                                    | "blocked"
                                    | "stalled"
                                    | "crashed"
                                    | "exited"
                                    | "unverif"
                                    | "queued"
                                    | "review"
                            )
                        });

                    let (dot, dot_color) = if matches!(row.target, LiveNavTarget::Task { .. }) {
                        // Always show the fold chevron (`▾`/`▸`) on Task rows so fold state
                        // never disappears behind an active spinner or deferred icon.
                        let fold = if row.expanded {
                            sym.fold_open
                        } else {
                            sym.fold_closed
                        };
                        let col = if row.active || highlighted {
                            theme.accent
                        } else if row.deferred || row.waiting_perm {
                            theme.warning
                        } else {
                            theme.muted
                        };
                        (fold, col)
                    } else if matches!(row.target, LiveNavTarget::Role { .. }) {
                        let fold = if row.expanded {
                            sym.fold_open
                        } else {
                            sym.fold_closed
                        };
                        (fold, role_col)
                    } else if row.active || observed == Some("working") {
                        (sym.working_spinner(state.anim_frame), role_col)
                    } else if row.deferred || row.waiting_perm {
                        (sym.deferred, theme.warning)
                    } else if let Some(k) = observed {
                        (sym.state_icon(k), theme.state_color(k))
                    } else if row.is_native_termd {
                        (sym.dot_on, theme.success)
                    } else {
                        (sym.dot_off, theme.muted)
                    };

                    let indent_str = " ".repeat(row.indent);
                    let fg = if highlighted {
                        theme.selected_fg
                    } else if is_active_sel {
                        role_col
                    } else if row.indent == 0 {
                        theme.fg
                    } else if row.indent == 1 {
                        role_col
                    } else if row.is_native_termd || row.active {
                        theme.fg
                    } else {
                        theme.muted
                    };
                    let mut text_style = Style::default().fg(fg).bg(row_bg);
                    if row.indent == 0 || highlighted || is_active_sel {
                        text_style = text_style.add_modifier(Modifier::BOLD);
                    }
                    let prefix = format!("{indent_str}{dot} ");

                    let (right_tag, right_color) =
                        if matches!(row.target, LiveNavTarget::Task { .. }) {
                            let state_glyph = if row.active {
                                Some((sym.working_spinner(state.anim_frame), theme.accent))
                            } else if row.deferred || row.waiting_perm {
                                Some((sym.deferred, theme.warning))
                            } else {
                                None
                            };
                            match (state_glyph, &row.count_badge) {
                                (Some((g, col)), Some(badge)) => (format!(" {g} {badge}"), col),
                                (Some((g, col)), None) => (format!(" {g}"), col),
                                (None, Some(badge)) => (format!(" {badge}"), theme.muted),
                                (None, None) => (String::new(), theme.muted),
                            }
                        } else if let Some(ref badge) = row.count_badge {
                            (format!(" {badge}"), theme.muted)
                        } else if let Some(k) = observed
                            && k != "working"
                        {
                            (format!(" {k}"), theme.state_color(k))
                        } else if let Some(ref tag) = row.transport_tag {
                            (format!(" {tag}"), theme.muted)
                        } else if matches!(row.target, LiveNavTarget::Seat { .. })
                            && !row.active
                            && !row.deferred
                            && !row.waiting_perm
                            && !row.is_native_termd
                        {
                            (format!(" {}", sym.idle_dot), theme.muted)
                        } else {
                            (String::new(), theme.muted)
                        };

                    let lead_w = 1 + UnicodeWidthStr::width(prefix.as_str());
                    let right_w = UnicodeWidthStr::width(right_tag.as_str());
                    let avail = w.saturating_sub(lead_w + right_w).max(1);
                    let lbl = truncate_display(&row.label, avail, state.ascii);
                    let pad =
                        w.saturating_sub(lead_w + UnicodeWidthStr::width(lbl.as_str()) + right_w);
                    let mut spans = vec![
                        bar,
                        Span::styled(prefix, Style::default().fg(dot_color).bg(row_bg)),
                        Span::styled(lbl, text_style),
                    ];
                    if pad > 0 {
                        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
                    }
                    if !right_tag.is_empty() {
                        spans.push(Span::styled(
                            right_tag,
                            Style::default().fg(right_color).bg(row_bg),
                        ));
                    }
                    lines.push(Line::from(spans));
                }
            }
            frame.render_widget(Paragraph::new(lines).style(theme.surface_1_style()), inner);
        }
        if in_passthrough {
            dim_area_cells(frame, roles_area);
        }
    }

    // 2. Right Viewport pane (`surface_0` rounded frame + unified 1-line `surface_1` header)
    let transcript_area = ui.live_transcript_area.unwrap_or(ui.main_area);
    let focused = in_passthrough
        || (state.focus == FocusPane::Main && state.live.focus == LiveFocus::Transcript);
    let inner = render_main_frame(state, frame, transcript_area, focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let search_open = state.search.open && state.search.pane == Some(SearchPane::Live);
    let areas = split_transcript_inner(inner, search_open);

    if let Some(term_id) = state.selected_native_term_id() {
        render_native_terminal_pane(state, frame, &areas, &term_id, theme, &sym);
        return;
    }

    if state.live.view_mode == LiveViewMode::Single
        && let Some(entry) = state.live.selected_entry()
        && !entry.is_native_termd
        && !entry.is_acp
        && state.live.blocks.is_empty()
    {
        render_external_seat_pane(state, frame, &areas, entry, theme, &sym);
        return;
    }

    // Unified 1-line header for ACP Single / Merged views (`surface_1` bg).
    if areas.header_line1.height > 0 {
        let sep = if state.ascii { " | " } else { " · " };
        let mut left_spans: Vec<Span<'static>> = Vec::new();
        match state.live.view_mode {
            LiveViewMode::Single => {
                if let Some(entry) = state.live.selected_entry() {
                    let role_col = theme.role_color(&entry.role);
                    let run_part = match state.live.selected_run() {
                        Some((_, idx, total)) if total > 1 => {
                            format!("{sep}Run {}/{total}", idx + 1)
                        }
                        _ => String::new(),
                    };
                    left_spans.push(Span::styled(
                        format!(" [{}]", entry.role),
                        Style::default()
                            .fg(role_col)
                            .bg(theme.surface_1)
                            .add_modifier(Modifier::BOLD),
                    ));
                    left_spans.push(Span::styled(
                        format!(" {}{run_part}", entry.seat_label),
                        Style::default()
                            .fg(theme.fg)
                            .bg(theme.surface_1)
                            .add_modifier(Modifier::BOLD),
                    ));
                    let st_col = match entry.status {
                        LiveRoleStatus::Running { .. } => theme.accent,
                        LiveRoleStatus::Connecting => theme.info,
                        LiveRoleStatus::WaitingPerm { .. } => theme.warning,
                        LiveRoleStatus::Observed { activity, .. } => {
                            theme.state_color(activity.label())
                        }
                        _ => theme.muted,
                    };
                    left_spans.push(Span::styled(
                        format!("{sep}{}", entry.status.short_label()),
                        Style::default().fg(st_col).bg(theme.surface_1),
                    ));
                } else {
                    let tid = state
                        .live
                        .selected_task_id
                        .as_deref()
                        .unwrap_or("(no task)");
                    left_spans.push(Span::styled(
                        format!(" {tid}"),
                        Style::default()
                            .fg(theme.fg)
                            .bg(theme.surface_1)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
            }
            LiveViewMode::Merged => {
                let tid = state
                    .live
                    .selected_task_id
                    .as_deref()
                    .unwrap_or("(no task)");
                let filter_str = state
                    .live
                    .merged_role_filter
                    .as_deref()
                    .map(|rf| format!("{sep}role:{rf}"))
                    .unwrap_or_default();
                left_spans.push(Span::styled(
                    format!(" {tid}{filter_str}"),
                    Style::default()
                        .fg(theme.fg)
                        .bg(theme.surface_1)
                        .add_modifier(Modifier::BOLD),
                ));
            }
        }

        let mut right_spans: Vec<Span<'static>> = Vec::new();
        if !state.live.follow && state.live.new_while_paused > 0 {
            let arrow = if state.ascii { "v" } else { "↓" };
            right_spans.push(Span::styled(
                format!(" {arrow} {} new ", state.live.new_while_paused),
                Style::default()
                    .fg(theme.accent_fg)
                    .bg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ));
            right_spans.push(Span::styled(" ", Style::default().bg(theme.surface_1)));
        }
        if !state.live.show_thoughts {
            right_spans.push(Span::styled(
                "[thoughts:off] ",
                Style::default().fg(theme.muted).bg(theme.surface_1),
            ));
        }
        right_spans.push(Span::styled(
            format!(" [{}] ", state.live.view_mode.label()),
            Style::default()
                .fg(theme.accent)
                .bg(theme.surface_2)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::styled(" ", Style::default().bg(theme.surface_1)));

        render_main_header(frame, areas.header_line1, left_spans, right_spans, theme);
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
        Paragraph::new(visible_lines).style(theme.surface_0_style()),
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

fn render_external_seat_pane(
    state: &AppState,
    frame: &mut Frame,
    areas: &LiveTranscriptAreas,
    entry: &LiveRoleEntry,
    theme: &Theme,
    sym: &SymbolSet,
) {
    let sep = if state.ascii { " | " } else { " · " };
    let transport_short = entry
        .transport
        .as_deref()
        .map(short_transport_tag)
        .unwrap_or_else(|| "external".to_string());
    let role_col = theme.role_color(&entry.role);
    let seat_id = entry
        .session_id
        .as_deref()
        .unwrap_or(entry.seat_label.as_str());

    if areas.header_line1.height > 0 {
        let left_spans = vec![
            Span::styled(
                format!(" [{}]", entry.role),
                Style::default()
                    .fg(role_col)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {seat_id} ({transport_short})"),
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{sep}{} external", sym.dot_off),
                Style::default().fg(theme.muted).bg(theme.surface_1),
            ),
        ];
        let right_spans = vec![
            Span::styled(
                format!(" {} ", transport_short.to_uppercase()),
                Style::default().fg(theme.muted).bg(theme.surface_2),
            ),
            Span::styled(" ", Style::default().bg(theme.surface_1)),
        ];
        render_main_header(frame, areas.header_line1, left_spans, right_spans, theme);
    }

    let body = areas.body;
    if body.width < 12 || body.height < 6 {
        return;
    }
    let card_w = body.width.saturating_sub(4).clamp(28, 72);
    let card_h = body.height.saturating_sub(2).clamp(6, 13);
    let card_x = body.x + body.width.saturating_sub(card_w) / 2;
    let card_y = body.y + body.height.saturating_sub(card_h) / 3;
    let card_rect = Rect::new(card_x, card_y, card_w, card_h);
    let inner = render_surface_card(
        state,
        frame,
        card_rect,
        &format!("External Seat · {transport_short}"),
        "[i] details · [u] retire",
        role_col,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let bg = theme.surface_1;
    let handle_str = entry.handle.as_deref().unwrap_or("-");
    let harness_str = entry.harness.as_deref().unwrap_or("-");
    let status_str = entry.status.short_label();
    let cta_label = match state.lang {
        crate::i18n::UiLang::Zh => "[n] 在此任务新建 termd 席位",
        crate::i18n::UiLang::En => "[n] Spawn native termd seat in this task",
    };
    let note_label = match state.lang {
        crate::i18n::UiLang::Zh => "该席位运行在外部终端中，无法直接在 Orbit TUI 内嵌交互。",
        crate::i18n::UiLang::En => "This seat runs in an external terminal outside orbit-tui.",
    };
    let lines = vec![
        Line::from(vec![
            Span::styled("  Seat:      ", Style::default().fg(theme.muted).bg(bg)),
            Span::styled(
                format!("{seat_id} ({})", entry.role),
                Style::default()
                    .fg(role_col)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("  Transport: ", Style::default().fg(theme.muted).bg(bg)),
            Span::styled(
                format!("{transport_short}{sep}handle: {handle_str}"),
                Style::default().fg(theme.fg).bg(bg),
            ),
        ]),
        Line::from(vec![
            Span::styled("  Harness:   ", Style::default().fg(theme.muted).bg(bg)),
            Span::styled(
                format!("{harness_str}{sep}status: {status_str}"),
                Style::default().fg(theme.fg).bg(bg),
            ),
        ]),
        Line::default(),
        Line::styled(
            format!("  {note_label}"),
            Style::default().fg(theme.muted).bg(bg),
        ),
        Line::default(),
        Line::from(vec![
            Span::styled("  ", Style::default().bg(bg)),
            Span::styled(format!(" {cta_label} "), theme.accent_pill_style()),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).style(theme.surface_1_style()), inner);
}

fn render_native_terminal_pane(
    state: &AppState,
    frame: &mut Frame,
    areas: &LiveTranscriptAreas,
    term_id: &str,
    theme: &Theme,
    sym: &SymbolSet,
) {
    let mirror = state.term_mirrors.get(term_id);
    let sep = if state.ascii { " | " } else { " · " };

    // Compressed 1-line main header (`surface_1` bg):
    // Left: `[role] <seat_id> (<harness>) · ● live`
    // Right: solid `TERMINAL · ctrl+] Esc` (passthrough) or soft `NAV · Enter` (navigation)
    // Low-level `termd://...`, `colsxrows`, `gen N` live cleanly in the `i` Seat Details modal.
    if areas.header_line1.height > 0 {
        let mut left_spans: Vec<Span<'static>> = Vec::new();
        if let Some(entry) = state.live.selected_entry() {
            let role_col = theme.role_color(&entry.role);
            let seat_id = entry
                .session_id
                .as_deref()
                .unwrap_or(entry.seat_label.as_str());
            let harness = entry
                .harness
                .as_deref()
                .map(|h| format!(" ({h})"))
                .unwrap_or_default();
            left_spans.push(Span::styled(
                format!(" [{}]", entry.role),
                Style::default()
                    .fg(role_col)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ));
            left_spans.push(Span::styled(
                format!(" {seat_id}{harness}"),
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            left_spans.push(Span::styled(
                format!(" {term_id}"),
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let (live_txt, live_col) = if let Some(m) = mirror {
            if let Some((code, ref sig)) = m.exited {
                let clean = code == Some(0) && sig.is_none();
                let reason = match (code, sig.as_deref()) {
                    (Some(c), _) => format!("code {c}"),
                    (None, Some(s)) => format!("sig {s}"),
                    (None, None) => "exited".to_string(),
                };
                if clean {
                    (
                        format!("{sep}{} exited ({reason}) [r/u]", sym.dot_off),
                        theme.muted,
                    )
                } else {
                    (
                        format!("{sep}{} exited ({reason}) [r/u]", sym.error),
                        theme.warning,
                    )
                }
            } else if m.new_lines_while_scrolled > 0 {
                let arrow = if state.ascii { "v" } else { "↓" };
                (
                    format!("{sep}{arrow} {} new", m.new_lines_while_scrolled),
                    theme.warning,
                )
            } else if m.scroll_offset > 0 {
                (format!("{sep}scroll -{}", m.scroll_offset), theme.warning)
            } else if state.readonly {
                (format!("{sep}{} observer", sym.dot_off), theme.muted)
            } else {
                (format!("{sep}{} live", sym.dot_on), theme.success)
            }
        } else {
            (format!("{sep}{} connecting...", sym.dot_off), theme.muted)
        };
        left_spans.push(Span::styled(
            live_txt,
            Style::default().fg(live_col).bg(theme.surface_1),
        ));

        let pfx = state.term_input.prefix.label.as_str();
        let mut right_spans = Vec::new();
        let effective_vt_rows = if (state.inline || mirror.is_some_and(|m| m.exited.is_some()))
            && areas.body.height >= 2
        {
            areas.body.height.saturating_sub(1)
        } else {
            areas.body.height
        };
        if areas.header_line1.width >= 56
            && let Some(m) = mirror
            && m.channel_id.is_some()
        {
            let (pc, pr) = m.pty_size();
            let vc = areas.body.width;
            let vr = effective_vt_rows;
            if vc >= 20 && vr >= 6 && (pc != vc || pr != vr) {
                let times = if state.ascii { "x" } else { "×" };
                right_spans.push(Span::styled(
                    format!(" PTY {pc}{times}{pr} "),
                    Style::default().fg(theme.muted).bg(theme.surface_2),
                ));
                right_spans.push(Span::styled(" ", Style::default().bg(theme.surface_1)));
            }
        }
        let mode_spans = if state.term_input.prefix_pending {
            vec![
                Span::styled(
                    format!(" PREFIX {pfx} ... "),
                    Style::default()
                        .fg(theme.accent_fg)
                        .bg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ", Style::default().bg(theme.surface_1)),
            ]
        } else {
            match state.term_input.mode {
                crate::input_router::TerminalInputMode::Passthrough => vec![
                    Span::styled(
                        state.term_input.mode.badge_with_keys(
                            pfx,
                            &state.keymap.focus_terminal.label,
                            &state.keymap.exit_terminal.label,
                            state.ascii,
                        ),
                        theme.accent_pill_style(),
                    ),
                    Span::styled(" ", Style::default().bg(theme.surface_1)),
                ],
                crate::input_router::TerminalInputMode::CopyScrollback => vec![
                    Span::styled(
                        state.term_input.mode.badge_with_keys(
                            pfx,
                            &state.keymap.focus_terminal.label,
                            &state.keymap.exit_terminal.label,
                            state.ascii,
                        ),
                        Style::default()
                            .fg(theme.accent_fg)
                            .bg(theme.warning)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ", Style::default().bg(theme.surface_1)),
                ],
                crate::input_router::TerminalInputMode::Navigation => {
                    let focus_key = state.keymap.focus_terminal.label.as_str();
                    let nav_hint = match state.lang {
                        crate::i18n::UiLang::Zh => format!(" NAV{sep}{focus_key} 聚焦 "),
                        crate::i18n::UiLang::En => state.term_input.mode.badge_with_keys(
                            pfx,
                            focus_key,
                            &state.keymap.exit_terminal.label,
                            state.ascii,
                        ),
                    };
                    vec![
                        Span::styled(nav_hint, theme.soft_pill_style()),
                        Span::styled(" ", Style::default().bg(theme.surface_1)),
                    ]
                }
            }
        };
        right_spans.extend(mode_spans);
        render_main_header(frame, areas.header_line1, left_spans, right_spans, theme);
    }

    let mut vt_area = areas.body;
    if vt_area.width == 0 || vt_area.height == 0 {
        return;
    }

    if state.inline && vt_area.height >= 2 {
        let notice = Rect::new(vt_area.x, vt_area.y, vt_area.width, 1);
        vt_area = Rect::new(
            vt_area.x,
            vt_area.y.saturating_add(1),
            vt_area.width,
            vt_area.height - 1,
        );
        frame.render_widget(
            Paragraph::new(Line::styled(
                " --inline mode: interactive terminal passthrough disabled (run full-screen `orbit tui` to type)",
                Style::default()
                    .fg(theme.warning)
                    .bg(theme.surface_2)
                    .add_modifier(Modifier::BOLD),
            ))
            .style(Style::default().bg(theme.surface_2)),
            notice,
        );
    }

    if let Some(m) = mirror {
        let _ = m.render_into_frame(frame, vt_area, state.term_input.mode, theme, state.ascii);
    } else {
        let placeholder = vec![
            Line::styled(
                format!(" Attaching to native termd session termd://{term_id}..."),
                Style::default().fg(theme.muted).bg(theme.surface_0),
            ),
            Line::styled(
                " Press Enter or click inside the terminal once attached to enter TERMINAL mode.",
                Style::default().fg(theme.muted).bg(theme.surface_0),
            ),
        ];
        frame.render_widget(
            Paragraph::new(placeholder).style(theme.surface_0_style()),
            vt_area,
        );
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

const LONG_OUTPUT_PREVIEW_LINES: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolVerb {
    Command,
    Read,
    Edit,
    Search,
    Other,
}

#[derive(Debug, Clone)]
struct ToolPresentation {
    verb: ToolVerb,
    /// Verb-peeled concise header (e.g. `Read orbit_opt/state.md`, `$ cargo test --offline`).
    label: String,
    /// Full un-truncated command/title when expanded details need to show it.
    full_cmd: Option<String>,
}

fn is_completed_tool_block(block: &AcpTranscriptBlock) -> bool {
    block.kind == AcpLiveEventKind::Tool
        && matches!(block.status.as_deref(), Some("completed" | "done" | "ok"))
}

fn is_generic_tool_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "" | "tool"
            | "bash"
            | "shell"
            | "sh"
            | "zsh"
            | "execute"
            | "exec"
            | "terminal"
            | "run_cmd"
            | "run_command"
            | "run_shell_command"
    ) || lower.starts_with("call_")
        || lower.starts_with("tc_")
        || lower.starts_with("toolu_")
}

fn short_target_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    let clean = trimmed
        .strip_prefix("path:")
        .or_else(|| trimmed.strip_prefix("file_path:"))
        .unwrap_or(trimmed)
        .trim();
    let parts: Vec<&str> = clean.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        clean.to_string()
    } else {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    }
}

fn extract_arg_field(args: Option<&str>, keys: &[&str]) -> Option<String> {
    let trimmed = args?.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(trimmed)
    {
        for k in keys {
            if let Some(v) = map.get(*k).and_then(|v| v.as_str()) {
                let s = single_line_summary(v);
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    for k in keys {
        let prefix = format!("{k}:");
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let s = single_line_summary(rest);
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

fn format_tool_presentation(block: &AcpTranscriptBlock) -> ToolPresentation {
    let raw_name = block.tool_name.as_deref().unwrap_or("tool");
    let clean_name = single_line_summary(raw_name);
    let lower = clean_name.to_ascii_lowercase();
    let args_ref = block.args.as_deref();

    // 1. Read-like tools
    if matches!(
        lower.as_str(),
        "read_file" | "read" | "view_file" | "open_file" | "cat"
    ) || lower.starts_with("read ")
    {
        let target = extract_arg_field(args_ref, &["Path", "path", "file_path", "file"])
            .or_else(|| clean_name.strip_prefix("read ").map(str::to_string))
            .or_else(|| clean_name.strip_prefix("Read ").map(str::to_string))
            .or_else(|| args_ref.map(single_line_summary).filter(|s| !s.is_empty()));
        let label = match target {
            Some(t) => format!("Read {}", short_target_path(&t)),
            None => "Read".to_string(),
        };
        return ToolPresentation {
            verb: ToolVerb::Read,
            label,
            full_cmd: None,
        };
    }

    // 2. Edit / Write tools
    if matches!(
        lower.as_str(),
        "write_file" | "edit_file" | "edit" | "write" | "replace_file_content" | "patch_file"
    ) || lower.starts_with("edit ")
        || lower.starts_with("write ")
    {
        let verb_word = if lower.starts_with("write") {
            "Write"
        } else {
            "Edit"
        };
        let target = extract_arg_field(args_ref, &["Path", "path", "file_path", "file"])
            .or_else(|| clean_name.split_once(' ').map(|(_, r)| r.to_string()))
            .or_else(|| args_ref.map(single_line_summary).filter(|s| !s.is_empty()));
        let label = match target {
            Some(t) => format!("{verb_word} {}", short_target_path(&t)),
            None => verb_word.to_string(),
        };
        return ToolPresentation {
            verb: ToolVerb::Edit,
            label,
            full_cmd: None,
        };
    }

    // 3. Search tools
    if matches!(
        lower.as_str(),
        "grep" | "rg" | "grep_search" | "find_by_name" | "glob" | "search" | "list_dir"
    ) {
        let query = extract_arg_field(args_ref, &["Query", "query", "pattern", "path", "Path"])
            .or_else(|| args_ref.map(single_line_summary).filter(|s| !s.is_empty()));
        let label = match query {
            Some(q) => format!("Search {q}"),
            None => "Search".to_string(),
        };
        return ToolPresentation {
            verb: ToolVerb::Search,
            label,
            full_cmd: None,
        };
    }

    // 4. Generic shell/command tools (e.g. pi-acp `"bash"` / `"call_00_..."` / `"run_cmd"`)
    if is_generic_tool_name(&clean_name) {
        if let Some(cmd) = extract_arg_field(args_ref, &["CommandLine", "command", "cmd"]) {
            return ToolPresentation {
                verb: ToolVerb::Command,
                label: format!("$ {cmd}"),
                full_cmd: Some(cmd),
            };
        }
        if let Some(path) = extract_arg_field(args_ref, &["Path", "path", "file_path"]) {
            return ToolPresentation {
                verb: ToolVerb::Read,
                label: format!("Read {}", short_target_path(&path)),
                full_cmd: None,
            };
        }
        if let Some(raw_arg) = args_ref.map(single_line_summary).filter(|s| !s.is_empty())
            && !raw_arg.starts_with('{')
        {
            return ToolPresentation {
                verb: ToolVerb::Command,
                label: format!("$ {raw_arg}"),
                full_cmd: Some(raw_arg),
            };
        }
        return ToolPresentation {
            verb: ToolVerb::Command,
            label: if clean_name.is_empty() {
                "$ command".to_string()
            } else {
                clean_name
            },
            full_cmd: None,
        };
    }

    // 5. Shell-like raw titles (e.g. `"git status && ..."`, `"cargo test"`)
    if lower.starts_with("git ")
        || lower.starts_with("cargo ")
        || lower.starts_with("python")
        || lower.starts_with("pytest")
        || lower.starts_with("orbit ")
        || lower.starts_with("ls ")
        || lower.starts_with("rg ")
        || lower.starts_with("grep ")
        || lower.starts_with("npm ")
        || lower.starts_with("npx ")
    {
        return ToolPresentation {
            verb: ToolVerb::Command,
            label: format!("$ {clean_name}"),
            full_cmd: Some(clean_name),
        };
    }

    ToolPresentation {
        verb: ToolVerb::Other,
        label: clean_name,
        full_cmd: None,
    }
}

fn summarize_tool_group(group: &[(usize, &AcpTranscriptBlock)], ascii: bool) -> String {
    let mut commands = 0usize;
    let mut reads = 0usize;
    let mut edits = 0usize;
    let mut searches = 0usize;
    let mut others = 0usize;
    for (_, b) in group {
        match format_tool_presentation(b).verb {
            ToolVerb::Command => commands += 1,
            ToolVerb::Read => reads += 1,
            ToolVerb::Edit => edits += 1,
            ToolVerb::Search => searches += 1,
            ToolVerb::Other => others += 1,
        }
    }
    let mut parts = Vec::new();
    if commands > 0 {
        parts.push(format!(
            "Ran {commands} {}",
            if commands == 1 { "command" } else { "commands" }
        ));
    }
    if reads > 0 {
        parts.push(format!(
            "Read {reads} {}",
            if reads == 1 { "file" } else { "files" }
        ));
    }
    if edits > 0 {
        parts.push(format!(
            "Edited {edits} {}",
            if edits == 1 { "file" } else { "files" }
        ));
    }
    if searches > 0 {
        parts.push(format!(
            "{searches} {}",
            if searches == 1 { "search" } else { "searches" }
        ));
    }
    if others > 0 {
        parts.push(format!(
            "Ran {others} {}",
            if others == 1 { "tool" } else { "tools" }
        ));
    }
    let sep = if ascii { " | " } else { " · " };
    parts.join(sep)
}

#[allow(clippy::too_many_arguments)]
fn build_turn_header_line(
    is_merged: bool,
    bar_glyph: &'static str,
    rule_ch: &'static str,
    sep_dot: &'static str,
    seat_display: &str,
    ts: &str,
    role_color: Color,
    theme: &Theme,
    width: usize,
) -> Line<'static> {
    let bg = theme.panel_bg;
    let rule_style = Style::default().fg(theme.border).bg(bg);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    if is_merged {
        spans.push(Span::styled(
            bar_glyph,
            Style::default().fg(role_color).bg(bg),
        ));
        used += UnicodeWidthStr::width(bar_glyph);
    }
    let lead = format!("{rule_ch}{rule_ch} ");
    used += UnicodeWidthStr::width(lead.as_str());
    spans.push(Span::styled(lead, rule_style));

    spans.push(Span::styled(
        seat_display.to_string(),
        Style::default()
            .fg(role_color)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    ));
    used += UnicodeWidthStr::width(seat_display);

    let ts_part = format!("{sep_dot}{ts} ");
    used += UnicodeWidthStr::width(ts_part.as_str());
    spans.push(Span::styled(
        ts_part,
        Style::default().fg(theme.muted).bg(bg),
    ));

    let rem = width.saturating_sub(used).clamp(2, 48);
    spans.push(Span::styled(rule_ch.repeat(rem), rule_style));
    Line::from(spans)
}

#[allow(clippy::too_many_arguments)]
fn render_single_tool_block(
    block: &AcpTranscriptBlock,
    tool_key: &str,
    tool_collapsed: bool,
    is_merged: bool,
    bar_glyph: &'static str,
    role_color: Color,
    body_wrap_w: usize,
    width: usize,
    theme: &Theme,
    sym: &SymbolSet,
    ascii: bool,
    search_query: Option<&str>,
    out: &mut Vec<Line<'static>>,
    tool_meta: &mut Vec<Option<String>>,
    last_was_blank: &mut bool,
    last_was_compact: &mut bool,
) {
    let bg = theme.panel_bg;
    let make_prefix = |indent: bool| -> Vec<Span<'static>> {
        if is_merged {
            let bar = Span::styled(bar_glyph, Style::default().fg(role_color).bg(bg));
            if indent {
                vec![bar, Span::styled("  ", Style::default().bg(bg))]
            } else {
                vec![bar]
            }
        } else if indent {
            vec![Span::styled("  ", Style::default().bg(bg))]
        } else {
            Vec::new()
        }
    };

    let pres = format_tool_presentation(block);
    let st = block.status.as_deref().unwrap_or("running");
    let (st_icon, st_color) = match st {
        "completed" | "done" | "ok" => (sym.done, theme.success),
        "failed" | "error" => (sym.error, theme.error),
        _ => (sym.running, theme.accent),
    };
    let max_title_w = width
        .saturating_sub(if is_merged { 14 } else { 12 })
        .max(14);
    let short_label = truncate_display(&pres.label, max_title_w, ascii);
    let title_was_truncated = short_label != pres.label;
    let pretty_args = block.args.as_deref().and_then(pretty_tool_args);
    let pretty_res = block.result.as_deref().and_then(pretty_tool_result);
    let has_details = title_was_truncated || pretty_args.is_some() || pretty_res.is_some();

    let fold_glyph = if has_details {
        if tool_collapsed {
            format!("{} ", sym.fold_closed)
        } else {
            format!("{} ", sym.fold_open)
        }
    } else {
        "  ".to_string()
    };

    let mut hdr_spans = make_prefix(false);
    hdr_spans.push(Span::styled(
        fold_glyph,
        Style::default().fg(theme.muted).bg(bg),
    ));
    hdr_spans.push(Span::styled(
        format!("{st_icon} "),
        Style::default()
            .fg(st_color)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    ));
    hdr_spans.push(Span::styled(
        short_label,
        Style::default()
            .fg(if st == "failed" || st == "error" {
                theme.error
            } else {
                theme.fg
            })
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    ));
    *last_was_blank = false;
    out.push(apply_search_highlight_line(
        &Line::from(hdr_spans),
        search_query,
        theme,
    ));
    tool_meta.push(Some(tool_key.to_string()));

    if !tool_collapsed {
        if let Some(full_cmd) = pres.full_cmd.as_deref().filter(|_| title_was_truncated) {
            for wrapped in
                trim_block_lines(wrap_block_text(&format!("cmd: {full_cmd}"), body_wrap_w))
            {
                let mut aspans = make_prefix(true);
                aspans.push(Span::styled(
                    wrapped,
                    Style::default().fg(theme.muted).bg(bg),
                ));
                *last_was_blank = false;
                out.push(apply_search_highlight_line(
                    &Line::from(aspans),
                    search_query,
                    theme,
                ));
                tool_meta.push(None);
            }
        }
        if let Some(args) = pretty_args
            && (!title_was_truncated || !args.starts_with("cmd: "))
        {
            for wrapped in trim_block_lines(wrap_block_text(&args, body_wrap_w)) {
                let mut aspans = make_prefix(true);
                aspans.push(Span::styled(
                    wrapped,
                    Style::default().fg(theme.muted).bg(bg),
                ));
                *last_was_blank = false;
                out.push(apply_search_highlight_line(
                    &Line::from(aspans),
                    search_query,
                    theme,
                ));
                tool_meta.push(None);
            }
        }
        if let Some(res) = pretty_res {
            let summary = format!(
                "{} {}",
                sym.arrow,
                truncate_display(&res, width.saturating_sub(14), ascii)
            );
            let mut rspans = make_prefix(true);
            rspans.push(Span::styled(summary, Style::default().fg(st_color).bg(bg)));
            *last_was_blank = false;
            out.push(apply_search_highlight_line(
                &Line::from(rspans),
                search_query,
                theme,
            ));
            tool_meta.push(None);
        }
        if !*last_was_blank {
            out.push(Line::styled("", Style::default().bg(bg)));
            tool_meta.push(None);
            *last_was_blank = true;
        }
        *last_was_compact = false;
    } else {
        *last_was_compact = true;
    }
}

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
