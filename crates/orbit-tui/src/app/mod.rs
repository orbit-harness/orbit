use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use orbit_core::model::{ClaimItem, GlobalStatus, TaskSummary};
use orbit_core::v4::{
    DecideRequest, HandoffRequest, ReleaseRequest, build_pickup_prompt, is_protected_path,
    resolve_stage_file,
};
use orbit_core::v5::schema::{
    CardStatus, DecisionCard, DecisionCardKind, ExecutionMode, TaskStateV5,
};
use orbit_core::v5::sessions::SessionRecord;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::graphics::GraphicsProtocol;
use crate::layout::{
    Divider, LOGS_LIMITS, RAIL_LIMITS, UiLayout, compute_layout, inner_rect, main_body_rect,
    pane_inner_rect, rect_contains, scrollbar_click_to_offset, shell_sidebar_default_width,
    sidebar_body_rect,
};
use crate::theme::{BorderMode, Theme, ThemeKind};
use crate::v5_adapter::{
    CardAnswerAction, LiveRuntimeState, ToggleModeAction, UnbindSeatAction, WakeRoleAction,
    compute_watch_signature, is_v5_repo, load_all_sessions, load_daemon_runtime_snapshot,
    load_live_runtime, load_repo_trusted, load_task_sessions, load_v5_task_detail,
};
use crate::views::diff::{DiffScope, DiffState, workspace_path_for};
use crate::views::files::{FilesState, GrepHit, fuzzy_filter_files, grep_workspace};
use crate::views::live::{LiveFocus, LiveState, LiveViewMode, split_transcript_inner};

mod board;
mod daemon;
mod files;
mod keys;
mod live;
mod modal;
mod modal_keys;
mod mouse;
mod reduce;
mod state;

use board::{dedupe_v5_board_markdown, load_worktree_summaries};

pub use modal::*;
pub use state::*;

pub struct AppState {
    pub root: PathBuf,
    pub status: GlobalStatus,
    pub v5_active: bool,
    pub selected_v5_task: Option<TaskStateV5>,
    /// Canonical per-task live state (v5 snapshot, bound sessions, role activity, and
    /// pre-computed stage badges) shared across Board and Left Rail for ALL tasks.
    pub task_live: BTreeMap<String, crate::board_model::TaskLiveSnapshot>,
    pub selected_task_sessions: Vec<SessionRecord>,
    pub live_runtime: LiveRuntimeState,
    pub repo_trusted: bool,
    pub selected_task: Option<String>,
    pub open_tabs: Vec<String>,
    pub active_mode: ViewMode,
    pub focus: FocusPane,
    pub active_doc: BoardDocKind,
    pub doc_content: String,
    pub doc_path: Option<PathBuf>,
    pub main_scroll: u16,
    pub main_h_scroll: u16,
    pub wrap_lines: bool,
    pub show_all_slices: bool,
    pub rail_visible: bool,
    pub rail_user_override: Option<bool>,
    pub narrow_auto_collapse_cols: u16,
    pub board_click_enters_terminal: bool,
    pub keymap: crate::keymap::Keymap,
    pub rail_cursor: usize,
    pub rail_divider: Divider,
    pub logs_divider: Divider,
    pub dragging_scrollbar: Option<ScrollbarPane>,
    pub show_closed: bool,
    pub show_worktrees: bool,
    pub show_claims: bool,
    pub worktrees: Vec<WorktreeSummary>,
    pub expanded_tasks: HashSet<String>,
    pub expanded_stages: HashSet<String>,
    pub expanded_task_dirs: HashSet<String>,
    pub logs: LogTailState,
    pub files: FilesState,
    pub diff: DiffState,
    pub live: LiveState,
    pub term_input: crate::input_router::InputRouter,
    pub term_mirrors: BTreeMap<String, crate::terminal_view::TerminalMirror>,
    pub attached_term_id: Option<String>,
    pub termd_connected: bool,
    pub pending_spawn_select: Option<(String, String, String)>,
    /// `(task_id, remaining_immediate_refetches)` armed when creating a task from `Agents` mode.
    pub pending_spawn_after_create: Option<(String, u8)>,
    pub pending_auto_passthrough: Option<String>,
    pub search: PaneSearch,
    pub pending_bracket: Option<char>,
    pub modal: Option<ModalState>,
    pub readonly: bool,
    pub inline: bool,
    pub ascii: bool,
    pub lang: crate::i18n::UiLang,
    pub theme: Theme,
    pub border_mode: BorderMode,
    pub graphics_protocol: GraphicsProtocol,
    pub mouse_capture: bool,
    pub dirty: bool,
    pub focused: bool,
    /// Subtle 4-frame orbital spinner counter advanced on `TickLog` only while a role is working.
    pub anim_frame: u64,
    pub terminal_size: (u16, u16),
    pub last_watch_sig: String,
    pub cas_badge: CasBadge,
    pub toast: Option<Toast>,
    pub should_quit: bool,
}

impl AppState {
    pub fn new(
        root: PathBuf,
        status: GlobalStatus,
        initial_task: Option<String>,
        readonly: bool,
        ascii: bool,
        terminal_size: (u16, u16),
    ) -> Self {
        let cas_badge = if readonly {
            CasBadge::ReadOnly
        } else {
            CasBadge::Ok
        };
        let narrow_auto_collapse_cols =
            orbit_core::settings::resolve_tui_narrow_auto_collapse_cols(Some(&root));
        let board_click_enters_terminal =
            orbit_core::settings::resolve_tui_board_click_enters_terminal(Some(&root));
        let keymap = crate::keymap::Keymap::from_settings(
            &orbit_core::settings::resolve_tui_keybindings(Some(&root)),
        );
        let rail_visible = terminal_size.0 >= narrow_auto_collapse_cols;
        let v5_active = is_v5_repo(&root);
        let repo_trusted = load_repo_trusted(&root);
        let lang = crate::i18n::UiLang::resolve(Some(&root));
        let worktrees = load_worktree_summaries(&root, &status.tasks);
        let term_prefix = keymap.terminal_prefix.clone();
        let live_state = LiveState {
            sidebar_visible: rail_visible,
            ..Default::default()
        };
        let diff_state = DiffState {
            sidebar_visible: rail_visible,
            ..Default::default()
        };
        let mut app = Self {
            root,
            status,
            v5_active,
            selected_v5_task: None,
            task_live: BTreeMap::new(),
            selected_task_sessions: Vec::new(),
            live_runtime: LiveRuntimeState::default(),
            repo_trusted,
            selected_task: None,
            open_tabs: Vec::new(),
            active_mode: ViewMode::Board,
            focus: if rail_visible {
                FocusPane::Rail
            } else {
                FocusPane::Main
            },
            active_doc: BoardDocKind::State,
            doc_content: String::new(),
            doc_path: None,
            main_scroll: 0,
            main_h_scroll: 0,
            wrap_lines: true,
            show_all_slices: false,
            rail_visible,
            rail_user_override: None,
            narrow_auto_collapse_cols,
            board_click_enters_terminal,
            keymap,
            rail_cursor: 0,
            rail_divider: Divider::default(),
            logs_divider: Divider::default(),
            dragging_scrollbar: None,
            show_closed: false,
            show_worktrees: false,
            show_claims: false,
            worktrees,
            expanded_tasks: HashSet::new(),
            expanded_stages: HashSet::new(),
            expanded_task_dirs: HashSet::new(),
            logs: LogTailState::default(),
            files: FilesState::default(),
            diff: diff_state,
            live: live_state,
            term_input: crate::input_router::InputRouter::from_prefix(term_prefix),
            term_mirrors: BTreeMap::new(),
            attached_term_id: None,
            termd_connected: false,
            pending_spawn_select: None,
            pending_spawn_after_create: None,
            pending_auto_passthrough: None,
            search: PaneSearch::default(),
            pending_bracket: None,
            modal: None,
            readonly,
            inline: false,
            ascii,
            lang,
            theme: Theme::default(),
            border_mode: BorderMode::Auto,
            graphics_protocol: GraphicsProtocol::None,
            mouse_capture: true,
            dirty: true,
            focused: true,
            anim_frame: 0,
            terminal_size,
            last_watch_sig: String::new(),
            cas_badge,
            toast: None,
            should_quit: false,
        };
        let live_cfg = orbit_core::install::resolve_live_display_config(Some(&app.root));
        app.live.show_thoughts = live_cfg.show_thoughts;
        app.live.history_lines = live_cfg.history_lines;
        app.diff.sync_auto_layout(terminal_size.0);
        app.sync_all_tasks_live_state();
        app.seed_tabs_and_selection(initial_task);
        app.reload_active_doc();
        app.sync_rail_cursor_to_selected();
        if !app.keymap.warnings.is_empty() {
            let msg = format!("Keybindings: {}", app.keymap.warnings.join("; "));
            app.set_toast(ToastLevel::Warn, msg);
        }
        app
    }

    /// Whether ANY task in the workspace (selected or unselected) currently has a working role.
    pub fn has_working_role(&self) -> bool {
        self.task_live.values().any(|s| s.is_working())
            || self.live_runtime.is_any_role_working()
            || self.live.has_running_role()
    }

    pub fn set_theme_kind(&mut self, kind: ThemeKind) {
        self.theme = Theme::from_kind(kind);
        self.dirty = true;
    }

    pub fn set_border_mode(&mut self, mode: BorderMode) {
        self.border_mode = mode;
        self.dirty = true;
    }

    pub fn use_borders(&self) -> bool {
        self.border_mode.use_borders(self.theme.kind, self.ascii)
    }

    /// Bound seats to display in the unified Role Seat Roster (preserving multi-seat keys
    /// like `executor:backend` and custom roles like `tracker`/`security_reviewer`).
    pub fn displayed_roster_roles(&self) -> Vec<String> {
        let mut keys: Vec<String> = Vec::new();
        for s in &self.selected_task_sessions {
            let key = s.seat_key();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        if let Some(v5) = &self.selected_v5_task {
            for key in v5.seats.keys() {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
        if keys.is_empty() {
            return vec!["planner".to_string(), "executor".to_string()];
        }
        let priority = |key: &str| -> (usize, String) {
            let base = key.split(':').next().unwrap_or(key);
            let idx = match base {
                "planner" => 0,
                "executor" => 1,
                "reviewer" => 2,
                "tracker" => 3,
                "solo" => 4,
                _ => 5,
            };
            (idx, key.to_string())
        };
        keys.sort_by_key(|k| priority(k));
        keys
    }

    /// Return slices visible in the unified Board overview (non-done slices first; `z` toggles all).
    pub fn visible_board_slices_count(&self) -> usize {
        let Some(v5) = self.selected_v5_task.as_ref() else {
            return 0;
        };
        if self.show_all_slices {
            return v5.slices.len();
        }
        v5.slices
            .iter()
            .filter(|s| s.state.as_str() != "done")
            .count()
    }

    /// Build the Board document string for rendering:
    /// - When viewing `state.md` on a v5 task, strips sections already rendered natively
    ///   (`## Active slices`, `## Pending decisions`) and shows newest handoffs first
    ///   (leaving `state.md` on disk untouched).
    pub fn board_document_for_render(&self) -> String {
        if !matches!(self.active_doc, BoardDocKind::State) || self.selected_v5_task.is_none() {
            return self.doc_content.clone();
        }
        dedupe_v5_board_markdown(&self.doc_content)
    }

    /// Usable text width inside `board_body` (reserving 1 column for the scrollbar track).
    pub fn board_content_width(area_width: u16) -> u16 {
        area_width.saturating_sub(1).max(1)
    }

    /// Render the active Board document through the bounded Markdown cache (or `syntect` for
    /// non-Markdown assets under `assets/`), pre-wrapping lines to `viewport_width` when
    /// `wrap_lines` is enabled so `lines.len()` matches exact visual rows.
    pub fn render_document(&self, viewport_width: u16) -> ratatui::text::Text<'static> {
        let is_markdown = self
            .doc_path
            .as_ref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_none_or(|ext| {
                ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
            });
        let raw = if !is_markdown {
            let hint = self
                .doc_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let lines = crate::highlight::highlight_lines_if_ready(&hint, &self.doc_content);
            ratatui::text::Text::from(lines)
        } else {
            let body = self.board_document_for_render();
            crate::markdown::render_markdown_cached(
                &body,
                viewport_width as usize,
                self.wrap_lines,
                &self.theme,
                self.ascii,
                crate::highlight::is_ready(),
            )
        };
        if !self.wrap_lines {
            return raw;
        }
        let wrap_w = viewport_width.max(1) as usize;
        let mut wrapped = Vec::with_capacity(raw.lines.len());
        for line in raw.lines {
            let chunks = if is_markdown {
                crate::views::wrap_markdown_line_spans(&line.spans, wrap_w)
            } else {
                crate::views::wrap_styled_spans(&line.spans, wrap_w)
            };
            for chunk in chunks {
                wrapped.push(ratatui::text::Line::from(chunk));
            }
        }
        ratatui::text::Text::from(wrapped)
    }

    pub fn set_graphics_protocol(&mut self, proto: GraphicsProtocol) {
        self.graphics_protocol = proto;
    }

    pub fn set_toast(&mut self, level: ToastLevel, text: impl Into<String>) {
        self.toast = Some(Toast {
            level,
            text: text.into(),
            remaining_ticks: 4,
        });
    }
}

fn stepped_index(cur: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    if delta >= 0 {
        (cur + delta as usize).min(len - 1)
    } else {
        cur.saturating_sub((-delta) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_normalizes_multiline_and_checks_limit() {
        let mut c = TextComposer::new("first line");
        c.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        c.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
        c.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        assert_eq!(c.normalized_single_line().unwrap(), "first line ok");

        let huge = TextComposer::new(&"a".repeat(MAX_MSG_CHARS + 1));
        assert!(huge.normalized_single_line().is_err());
    }
}
