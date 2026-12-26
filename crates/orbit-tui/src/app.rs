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
    Divider, LOGS_LIMITS, RAIL_LIMITS, UiLayout, compute_layout, inner_rect, pane_inner_rect,
    rect_contains, scrollbar_click_to_offset,
};
use crate::theme::{BorderMode, Theme, ThemeKind};
use crate::v5_adapter::{
    CardAnswerAction, LiveRuntimeState, ToggleModeAction, UnbindSeatAction, WakeRoleAction,
    compute_watch_signature, is_v5_repo, load_all_sessions, load_live_runtime, load_repo_trusted,
    load_task_sessions, load_v5_task_detail,
};
use crate::views::diff::{DiffScope, DiffState, workspace_path_for};
use crate::views::files::{FilesState, GrepHit, fuzzy_filter_files, grep_workspace};
use crate::views::live::{LiveFocus, LiveState, LiveViewMode, split_transcript_inner};

pub const MAX_MSG_CHARS: usize = 1024;
pub const MAX_OPEN_TABS: usize = 6;
pub const HANDOFF_STATES: &[&str] = &["(keep)", "ready", "running", "blocked", "review"];
pub const SET_STATES: &[&str] = &["ready", "running", "blocked", "review"];
pub const DECIDE_KINDS: &[&str] = &["decision", "correction"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Board,
    Files,
    Diff,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Rail,
    Main,
    Logs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarPane {
    Rail,
    Board,
    FilesTree,
    FilesCode,
    Diff,
    DiffFiles,
    LiveTranscript,
    Logs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchPane {
    Board,
    Files,
    Diff,
    Live,
    Logs,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneSearch {
    pub open: bool,
    pub pane: Option<SearchPane>,
    pub query: String,
    pub confirmed: bool,
    pub matches: Vec<usize>,
    pub match_idx: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardDocKind {
    State,
    Stage(PathBuf),
    Readme,
    History,
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailRow {
    SearchBar,
    Spacer,
    SectionHeader(String),
    Task {
        task_id: String,
        needs_attention: bool,
        closed: bool,
    },
    TaskDoc {
        task_id: String,
        label: String,
        doc: BoardDocKind,
    },
    StagesToggle {
        task_id: String,
        count: usize,
    },
    TaskDirToggle {
        task_id: String,
        dir_key: String,
        label: String,
        count: usize,
        depth: usize,
    },
    TaskSubFile {
        task_id: String,
        path: PathBuf,
        label: String,
        depth: usize,
        is_active_stage: bool,
    },
    ClosedToggle,
    ClaimsToggle,
    ClaimRow(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub level: ToastLevel,
    pub text: String,
    pub remaining_ticks: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasBadge {
    Ok,
    Busy,
    Stale,
    ReadOnly,
    Error(String),
}

/// Self-contained UTF-8 multiline composer normalizing to a single <=1024-char line on submit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextComposer {
    pub lines: Vec<String>,
    pub row: usize,
    pub col: usize, // char index within current line
}

impl TextComposer {
    pub fn new(initial: &str) -> Self {
        let mut lines: Vec<String> = if initial.is_empty() {
            vec![String::new()]
        } else {
            initial.lines().map(str::to_string).collect()
        };
        if lines.is_empty() {
            lines.push(String::new());
        }
        let row = lines.len() - 1;
        let col = lines[row].chars().count();
        Self { lines, row, col }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let byte_idx = char_to_byte_idx(&self.lines[self.row], self.col);
                self.lines[self.row].insert(byte_idx, c);
                self.col += 1;
            }
            KeyCode::Enter => {
                let byte_idx = char_to_byte_idx(&self.lines[self.row], self.col);
                let tail = self.lines[self.row].split_off(byte_idx);
                self.row += 1;
                self.lines.insert(self.row, tail);
                self.col = 0;
            }
            KeyCode::Backspace => {
                if self.col > 0 {
                    let prev = char_to_byte_idx(&self.lines[self.row], self.col - 1);
                    let cur = char_to_byte_idx(&self.lines[self.row], self.col);
                    self.lines[self.row].drain(prev..cur);
                    self.col -= 1;
                } else if self.row > 0 {
                    let cur_line = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = self.lines[self.row].chars().count();
                    self.lines[self.row].push_str(&cur_line);
                }
            }
            KeyCode::Delete => {
                let len = self.lines[self.row].chars().count();
                if self.col < len {
                    let cur = char_to_byte_idx(&self.lines[self.row], self.col);
                    let next = char_to_byte_idx(&self.lines[self.row], self.col + 1);
                    self.lines[self.row].drain(cur..next);
                } else if self.row + 1 < self.lines.len() {
                    let next_line = self.lines.remove(self.row + 1);
                    self.lines[self.row].push_str(&next_line);
                }
            }
            KeyCode::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = self.lines[self.row].chars().count();
                }
            }
            KeyCode::Right => {
                let len = self.lines[self.row].chars().count();
                if self.col < len {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up => {
                if self.row > 0 {
                    self.row -= 1;
                    self.col = self.col.min(self.lines[self.row].chars().count());
                }
            }
            KeyCode::Down => {
                if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = self.col.min(self.lines[self.row].chars().count());
                }
            }
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = self.lines[self.row].chars().count(),
            _ => {}
        }
    }

    pub fn normalized_single_line(&self) -> Result<String, String> {
        let joined = self
            .lines
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if joined.is_empty() {
            return Err("message cannot be empty".to_string());
        }
        let count = joined.chars().count();
        if count > MAX_MSG_CHARS {
            return Err(format!(
                "message exceeds {MAX_MSG_CHARS} characters ({count}/{MAX_MSG_CHARS})"
            ));
        }
        Ok(joined)
    }

    pub fn normalized_char_count(&self) -> usize {
        self.lines
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .count()
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerField {
    StateOrKind,
    Next,
    Message,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerCardModal {
    pub task_id: String,
    pub card: DecisionCard,
    pub selected_idx: usize,
    pub multi_selected: Vec<String>,
    pub confirm_value: bool,
    pub input_text: String,
    pub editor: TextComposer,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalState {
    Handoff {
        task: String,
        expected_rev: String,
        state_idx: usize,
        next_input: String,
        msg: TextComposer,
        active_field: ComposerField,
        error: Option<String>,
    },
    Decide {
        task: String,
        expected_rev: String,
        kind_idx: usize,
        msg: TextComposer,
        active_field: ComposerField,
        error: Option<String>,
    },
    SetState {
        task: String,
        expected_rev: String,
        state_idx: usize,
        next_input: String,
        msg: TextComposer,
        active_field: ComposerField,
        error: Option<String>,
    },
    ConfirmRelease {
        claim: ClaimItem,
    },
    CommandPalette {
        query: String,
        selected: usize,
    },
    FuzzyFiles {
        query: String,
        selected: usize,
    },
    LiveGrep {
        query: String,
        hits: Vec<GrepHit>,
        selected: usize,
        executed: bool,
    },
    Help {
        scroll: u16,
    },
    AnswerCard(Box<AnswerCardModal>),
    ConfirmWake {
        task_id: String,
        roles: Vec<String>,
        selected_idx: usize,
        summary: String,
    },
    ConfirmUnbind {
        task_id: String,
        seats: Vec<SessionRecord>,
        selected_idx: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogTailState {
    pub visible: bool,
    pub path: Option<PathBuf>,
    pub offset: u64,
    pub lines: Vec<String>,
    pub scroll: usize,
    pub follow: bool,
}

impl Default for LogTailState {
    fn default() -> Self {
        Self {
            visible: false,
            path: None,
            offset: 0,
            lines: Vec::new(),
            scroll: 0,
            follow: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MutationOutcome {
    pub ok: bool,
    pub exit_code: i32,
    pub label: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Resize(u16, u16),
    FocusGained,
    FocusLost,
    TickWatch,
    TickLog,
    RefreshDone(Result<GlobalStatus, String>),
    MutationDone(MutationOutcome),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    FetchStatus,
    RunHandoff(HandoffRequest),
    RunDecide(DecideRequest),
    RunRelease(ReleaseRequest),
    RunAnswerCard(CardAnswerAction),
    RunToggleMode(ToggleModeAction),
    RunWakeRole(WakeRoleAction),
    RunUnbindSeat(UnbindSeatAction),
    CopyOsc52(String),
    OpenExternalEditor(PathBuf),
    SetMouseCapture(bool),
    Quit,
}

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub id: String,
    pub label: String,
    pub hint: String,
}

pub struct AppState {
    pub root: PathBuf,
    pub status: GlobalStatus,
    pub v5_active: bool,
    pub selected_v5_task: Option<TaskStateV5>,
    /// Cached `TaskStateV5` snapshots for all visible tasks so Board Rail stage progress
    /// badges (`done`, `3/5`) render accurately for every expanded task, not just `selected_task`.
    pub v5_tasks: BTreeMap<String, TaskStateV5>,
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
    pub rail_cursor: usize,
    pub rail_divider: Divider,
    pub logs_divider: Divider,
    pub dragging_scrollbar: Option<ScrollbarPane>,
    pub show_closed: bool,
    pub show_claims: bool,
    pub expanded_tasks: HashSet<String>,
    pub expanded_stages: HashSet<String>,
    pub expanded_task_dirs: HashSet<String>,
    pub logs: LogTailState,
    pub files: FilesState,
    pub diff: DiffState,
    pub live: LiveState,
    pub search: PaneSearch,
    pub pending_bracket: Option<char>,
    pub modal: Option<ModalState>,
    pub readonly: bool,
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
        let rail_visible = terminal_size.0 >= 72;
        let v5_active = is_v5_repo(&root);
        let repo_trusted = load_repo_trusted(&root);
        let lang = crate::i18n::UiLang::resolve(Some(&root));
        let mut app = Self {
            root,
            status,
            v5_active,
            selected_v5_task: None,
            v5_tasks: BTreeMap::new(),
            selected_task_sessions: Vec::new(),
            live_runtime: LiveRuntimeState::default(),
            repo_trusted,
            selected_task: None,
            open_tabs: Vec::new(),
            active_mode: ViewMode::Board,
            focus: FocusPane::Rail,
            active_doc: BoardDocKind::State,
            doc_content: String::new(),
            doc_path: None,
            main_scroll: 0,
            main_h_scroll: 0,
            wrap_lines: true,
            show_all_slices: false,
            rail_visible,
            rail_user_override: None,
            rail_cursor: 0,
            rail_divider: Divider::default(),
            logs_divider: Divider::default(),
            dragging_scrollbar: None,
            show_closed: false,
            show_claims: false,
            expanded_tasks: HashSet::new(),
            expanded_stages: HashSet::new(),
            expanded_task_dirs: HashSet::new(),
            logs: LogTailState::default(),
            files: FilesState::default(),
            diff: DiffState::default(),
            live: LiveState::default(),
            search: PaneSearch::default(),
            pending_bracket: None,
            modal: None,
            readonly,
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
        app.refresh_v5_tasks_cache();
        app.seed_tabs_and_selection(initial_task);
        app.reload_active_doc();
        app.sync_rail_cursor_to_selected();
        app
    }

    /// Whether any role on the active Board or Live view is currently working (drives subtle spinner).
    pub fn has_working_role(&self) -> bool {
        self.live_runtime
            .role_activity
            .values()
            .any(|a| *a == crate::v5_adapter::RoleActivity::Working)
            || !self.live_runtime.in_flight_roles.is_empty()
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

    /// Bound roles to display in the unified Role Seat Roster (hiding unbound optional roles
    /// unless no roles are bound at all).
    pub fn displayed_roster_roles(&self) -> Vec<&'static str> {
        let mut roles = Vec::new();
        for role in ["planner", "executor", "reviewer", "solo"] {
            let has_session = self.selected_task_sessions.iter().any(|s| s.role == role);
            let has_seat = self
                .selected_v5_task
                .as_ref()
                .is_some_and(|v5| v5.seats.contains_key(role));
            if has_session || has_seat {
                roles.push(role);
            }
        }
        if roles.is_empty() {
            roles.push("planner");
            roles.push("executor");
        }
        roles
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
            for chunk in crate::views::wrap_styled_spans(&line.spans, wrap_w) {
                wrapped.push(ratatui::text::Line::from(chunk));
            }
        }
        ratatui::text::Text::from(wrapped)
    }

    pub fn search_query_for(&self, pane: SearchPane) -> Option<&str> {
        if self.search.open
            && self.search.pane == Some(pane)
            && !self.search.query.trim().is_empty()
        {
            Some(self.search.query.as_str())
        } else {
            None
        }
    }

    pub fn clear_search(&mut self) {
        self.search = PaneSearch::default();
    }

    fn open_search_for_context(&mut self) {
        let pane = if self.focus == FocusPane::Logs {
            SearchPane::Logs
        } else {
            match self.active_mode {
                ViewMode::Board => SearchPane::Board,
                ViewMode::Files => SearchPane::Files,
                ViewMode::Diff => SearchPane::Diff,
                ViewMode::Live => SearchPane::Live,
            }
        };
        self.search = PaneSearch {
            open: true,
            pane: Some(pane),
            query: String::new(),
            confirmed: false,
            matches: Vec::new(),
            match_idx: 0,
        };
        if pane == SearchPane::Logs {
            self.focus = FocusPane::Logs;
        } else {
            self.focus = FocusPane::Main;
        }
    }

    fn collect_search_lines(&self, pane: SearchPane, query: &str) -> Vec<usize> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let q_lower = q.to_ascii_lowercase();
        let contains = |text: &str| text.to_ascii_lowercase().contains(&q_lower);
        match pane {
            SearchPane::Board => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let rendered = self.render_document(Self::board_content_width(ui.board_body.width));
                rendered
                    .lines
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, line)| {
                        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                        contains(&text).then_some(idx)
                    })
                    .collect()
            }
            SearchPane::Files => self
                .files
                .open_content
                .lines()
                .enumerate()
                .filter_map(|(idx, line)| contains(line).then_some(idx))
                .collect(),
            SearchPane::Diff => self
                .diff
                .rows
                .iter()
                .enumerate()
                .filter_map(|(idx, row)| {
                    (contains(&row.old_text) || contains(&row.new_text)).then_some(idx)
                })
                .collect(),
            SearchPane::Live => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let tr_w = ui
                    .live_transcript_area
                    .map(|r| pane_inner_rect(r, ui.bordered).width as usize)
                    .unwrap_or(80)
                    .saturating_sub(1)
                    .max(16);
                let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
                self.live
                    .build_transcript_lines(&self.theme, &sym, self.ascii, tr_w, None)
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, line)| {
                        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                        contains(&text).then_some(idx)
                    })
                    .collect()
            }
            SearchPane::Logs => self
                .logs
                .lines
                .iter()
                .enumerate()
                .filter_map(|(idx, line)| contains(line).then_some(idx))
                .collect(),
        }
    }

    fn confirm_search(&mut self) {
        let Some(pane) = self.search.pane else {
            self.clear_search();
            return;
        };
        let query = self.search.query.clone();
        let matches = self.collect_search_lines(pane, &query);
        self.search.matches = matches;
        self.search.confirmed = true;
        self.search.match_idx = 0;
        if let Some(&line) = self.search.matches.first() {
            self.jump_to_search_line(pane, line);
        } else if !query.trim().is_empty() {
            self.set_toast(ToastLevel::Info, format!("No matches for '{query}'"));
        }
    }

    fn step_search(&mut self, direction: isize) {
        let Some(pane) = self.search.pane else {
            return;
        };
        if self.search.matches.is_empty() {
            let query = self.search.query.clone();
            self.search.matches = self.collect_search_lines(pane, &query);
            if self.search.matches.is_empty() {
                self.set_toast(ToastLevel::Info, "No search matches");
                return;
            }
        }
        let n = self.search.matches.len();
        let next = if direction >= 0 {
            (self.search.match_idx + 1) % n
        } else {
            (self.search.match_idx + n - 1) % n
        };
        self.search.match_idx = next;
        let line = self.search.matches[next];
        self.jump_to_search_line(pane, line);
    }

    fn jump_to_search_line(&mut self, pane: SearchPane, line_idx: usize) {
        match pane {
            SearchPane::Board => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let total = self.board_total_lines(ui.board_body.width);
                let viewport = ui.board_body.height.saturating_sub(1) as usize;
                let max_scroll = total.saturating_sub(viewport);
                let target = line_idx.saturating_sub(2).min(max_scroll);
                self.main_scroll = target.min(u16::MAX as usize) as u16;
            }
            SearchPane::Files => {
                let total = self.files.open_content.lines().count();
                if total > 0 {
                    self.files.focus_code = true;
                    self.files.code_cursor = line_idx.min(total - 1);
                    self.files.code_scroll = line_idx.saturating_sub(5);
                }
            }
            SearchPane::Diff => {
                if line_idx < self.diff.rows.len() {
                    self.diff.focus_sidebar = false;
                    self.diff.cursor = line_idx;
                    self.diff.scroll = line_idx.saturating_sub(2);
                }
            }
            SearchPane::Live => {
                self.live.focus = LiveFocus::Transcript;
                self.live.follow = false;
                self.live.scroll = line_idx.saturating_sub(2);
            }
            SearchPane::Logs => {
                if line_idx < self.logs.lines.len() {
                    self.logs.follow = false;
                    self.logs.scroll = line_idx;
                }
            }
        }
    }

    fn open_diff_current_in_files(&mut self) {
        let Some((path, line)) = self.diff.current_file_and_line() else {
            self.set_toast(ToastLevel::Info, "No diff file selected");
            return;
        };
        self.ensure_files_loaded();
        self.active_mode = ViewMode::Files;
        self.focus = FocusPane::Main;
        self.clear_search();
        self.files.open_file(&path, line);
        self.files.focus_code = true;
        self.set_toast(ToastLevel::Info, format!("Opened {path} in Files"));
    }

    pub fn set_graphics_protocol(&mut self, proto: GraphicsProtocol) {
        self.graphics_protocol = proto;
    }

    /// Return ordered `(label, doc_kind)` tabs for the currently selected task.
    pub fn selected_task_docs(&self) -> Vec<(String, BoardDocKind)> {
        let Some(t) = self.selected_task_summary() else {
            return Vec::new();
        };
        let mut docs = vec![("state.md".to_string(), BoardDocKind::State)];
        if let Some(sr) = resolve_stage_file(&self.root, &t.task, &t.stage)
            && sr.exists
        {
            let p = PathBuf::from(&sr.path);
            let label = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "stage.md".to_string());
            docs.push((label, BoardDocKind::Stage(p)));
        }
        let (rec_label, rec_path) = self.resolve_task_record_file(&t.task);
        if rec_path.is_file() {
            docs.push((rec_label, BoardDocKind::Readme));
        }
        let hist = self
            .root
            .join(format!(".orbit/tasks/{}/history.md", t.task));
        if hist.is_file() {
            docs.push(("history.md".to_string(), BoardDocKind::History));
        }
        docs
    }

    pub fn select_board_doc(&mut self, doc: BoardDocKind) {
        self.active_doc = doc;
        self.main_scroll = 0;
        self.main_h_scroll = 0;
        self.reload_active_doc();
        self.dirty = true;
    }

    pub fn rail_width(&self) -> u16 {
        if !self.rail_visible {
            return 0;
        }
        let cols = self.terminal_size.0;
        if cols >= 120 {
            34
        } else if cols >= 90 {
            26
        } else {
            20
        }
    }

    pub fn selected_task_summary(&self) -> Option<&TaskSummary> {
        let tid = self.selected_task.as_deref()?;
        self.status.tasks.iter().find(|t| t.task == tid)
    }

    pub fn classified_tasks(&self) -> (Vec<&TaskSummary>, Vec<&TaskSummary>, Vec<&TaskSummary>) {
        let stale_tasks: HashSet<&str> = self
            .status
            .claims
            .iter()
            .filter(|c| !c.stale_hints.is_empty())
            .map(|c| c.task.as_str())
            .collect();
        let mut attention = Vec::new();
        let mut active = Vec::new();
        let mut closed = Vec::new();
        for t in &self.status.tasks {
            let st = t.state.trim().to_ascii_lowercase();
            if st == "done"
                || st == "cancelled"
                || st == "archived"
                || t.archived_only == Some(true)
            {
                closed.push(t);
            } else {
                let holder = if t.mode == "solo" {
                    t.owner.trim()
                } else {
                    t.planner.trim()
                };
                let unassigned = holder.is_empty() || holder.eq_ignore_ascii_case("(unassigned)");
                if st == "blocked"
                    || st == "review"
                    || unassigned
                    || stale_tasks.contains(t.task.as_str())
                {
                    attention.push(t);
                } else {
                    active.push(t);
                }
            }
        }
        (attention, active, closed)
    }

    pub fn build_rail_rows(&self) -> Vec<RailRow> {
        let (attention, active, closed) = self.classified_tasks();
        let mut rows = vec![RailRow::SearchBar, RailRow::Spacer];

        if !attention.is_empty() {
            rows.push(RailRow::SectionHeader(format!(
                "NEEDS YOU ({})",
                attention.len()
            )));
            for (idx, t) in attention.iter().enumerate() {
                rows.push(RailRow::Task {
                    task_id: t.task.clone(),
                    needs_attention: true,
                    closed: false,
                });
                if self.expanded_tasks.contains(&t.task) {
                    self.push_task_doc_rows(&mut rows, t);
                    if idx + 1 < attention.len() {
                        rows.push(RailRow::Spacer);
                    }
                }
            }
            rows.push(RailRow::Spacer);
        }

        rows.push(RailRow::SectionHeader(format!("ACTIVE ({})", active.len())));
        for (idx, t) in active.iter().enumerate() {
            rows.push(RailRow::Task {
                task_id: t.task.clone(),
                needs_attention: false,
                closed: false,
            });
            if self.expanded_tasks.contains(&t.task) {
                self.push_task_doc_rows(&mut rows, t);
                if idx + 1 < active.len() {
                    rows.push(RailRow::Spacer);
                }
            }
        }

        rows.push(RailRow::Spacer);
        rows.push(RailRow::ClosedToggle);
        if self.show_closed {
            for t in &closed {
                rows.push(RailRow::Task {
                    task_id: t.task.clone(),
                    needs_attention: false,
                    closed: true,
                });
            }
        }

        rows.push(RailRow::Spacer);
        rows.push(RailRow::ClaimsToggle);
        if self.show_claims {
            for idx in 0..self.status.claims.len() {
                rows.push(RailRow::ClaimRow(idx));
            }
        }

        rows
    }

    fn push_task_doc_rows(&self, rows: &mut Vec<RailRow>, t: &TaskSummary) {
        let task_dir = self.root.join(format!(".orbit/tasks/{}", t.task));
        rows.push(RailRow::TaskDoc {
            task_id: t.task.clone(),
            label: "state.md".to_string(),
            doc: BoardDocKind::State,
        });
        let (rec_label, rec_path) = self.resolve_task_record_file(&t.task);
        if rec_path.is_file() {
            rows.push(RailRow::TaskDoc {
                task_id: t.task.clone(),
                label: rec_label,
                doc: BoardDocKind::Readme,
            });
        }
        let hist = task_dir.join("history.md");
        if hist.is_file() {
            rows.push(RailRow::TaskDoc {
                task_id: t.task.clone(),
                label: "history.md".to_string(),
                doc: BoardDocKind::History,
            });
        }
        for extra in list_extra_task_md_files(&task_dir) {
            let label = extra
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            rows.push(RailRow::TaskDoc {
                task_id: t.task.clone(),
                label,
                doc: BoardDocKind::File(extra),
            });
        }

        // Collapsible `stages/ (N)` listing ALL stage markdown files (active stage marked)
        let stages = list_task_stage_files(&task_dir);
        if !stages.is_empty() {
            rows.push(RailRow::StagesToggle {
                task_id: t.task.clone(),
                count: stages.len(),
            });
            if self.expanded_stages.contains(&t.task) {
                let active_path = resolve_stage_file(&self.root, &t.task, &t.stage)
                    .filter(|sr| sr.exists)
                    .map(|sr| PathBuf::from(sr.path));
                for sp in stages {
                    let label = sp
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "stage.md".to_string());
                    let is_active = active_path.as_ref().is_some_and(|ap| {
                        fs::canonicalize(ap).ok() == fs::canonicalize(&sp).ok() || ap == &sp
                    });
                    rows.push(RailRow::TaskSubFile {
                        task_id: t.task.clone(),
                        path: sp,
                        label,
                        depth: 1,
                        is_active_stage: is_active,
                    });
                }
            }
        }

        // Collapsible `assets/` (sorted first) + any custom task subdirs up to depth 3
        for dir_name in list_task_custom_dirs(&task_dir) {
            let abs_dir = task_dir.join(&dir_name);
            let (child_dirs, child_files) = list_task_subdir_entries(&abs_dir);
            let dir_key = format!("{}/{dir_name}", t.task);
            rows.push(RailRow::TaskDirToggle {
                task_id: t.task.clone(),
                dir_key: dir_key.clone(),
                label: format!("{dir_name}/"),
                count: child_dirs.len() + child_files.len(),
                depth: 0,
            });
            if self.expanded_task_dirs.contains(&dir_key) {
                self.push_task_subdir_rows(rows, &t.task, &abs_dir, &dir_name, 1);
            }
        }
    }

    fn push_task_subdir_rows(
        &self,
        rows: &mut Vec<RailRow>,
        task_id: &str,
        abs_dir: &Path,
        rel_sub: &str,
        depth: usize,
    ) {
        if depth > 3 {
            return;
        }
        let (subdirs, files) = list_task_subdir_entries(abs_dir);
        for d in subdirs {
            let child_abs = abs_dir.join(&d);
            let (gd, gf) = list_task_subdir_entries(&child_abs);
            let child_rel = format!("{rel_sub}/{d}");
            let dir_key = format!("{task_id}/{child_rel}");
            rows.push(RailRow::TaskDirToggle {
                task_id: task_id.to_string(),
                dir_key: dir_key.clone(),
                label: format!("{d}/"),
                count: gd.len() + gf.len(),
                depth,
            });
            if self.expanded_task_dirs.contains(&dir_key) {
                self.push_task_subdir_rows(rows, task_id, &child_abs, &child_rel, depth + 1);
            }
        }
        for f in files {
            let full = abs_dir.join(&f);
            rows.push(RailRow::TaskSubFile {
                task_id: task_id.to_string(),
                path: full,
                label: f,
                depth,
                is_active_stage: false,
            });
        }
    }

    fn seed_tabs_and_selection(&mut self, explicit: Option<String>) {
        let (tabs, selected) = {
            let (attention, active, closed) = self.classified_tasks();
            let mut tabs = Vec::new();
            for t in attention.iter().chain(active.iter()) {
                if tabs.len() < MAX_OPEN_TABS && !tabs.contains(&t.task) {
                    tabs.push(t.task.clone());
                }
            }
            if let Some(ref tid) = explicit
                && !tabs.contains(tid)
            {
                if tabs.len() >= MAX_OPEN_TABS {
                    tabs.remove(0);
                }
                tabs.push(tid.clone());
            }
            let selected = explicit
                .filter(|id| self.status.tasks.iter().any(|t| &t.task == id))
                .or_else(|| attention.first().map(|t| t.task.clone()))
                .or_else(|| active.first().map(|t| t.task.clone()))
                .or_else(|| closed.first().map(|t| t.task.clone()));
            (tabs, selected)
        };
        self.open_tabs = tabs;
        self.selected_task = selected;
        if let Some(ref tid) = self.selected_task {
            self.expanded_tasks.insert(tid.clone());
            self.expanded_stages.insert(tid.clone());
        }
    }

    fn ensure_tab(&mut self, tid: &str) {
        if self.open_tabs.iter().any(|t| t == tid) {
            return;
        }
        if self.open_tabs.len() >= MAX_OPEN_TABS {
            self.open_tabs.remove(0);
        }
        self.open_tabs.push(tid.to_string());
    }

    pub fn active_workspace_dir(&self) -> PathBuf {
        let raw = self
            .selected_task_summary()
            .map(|t| t.workspace.as_str())
            .unwrap_or("");
        workspace_path_for(&self.root, raw)
    }

    pub fn ensure_files_loaded(&mut self) {
        let ws = self.active_workspace_dir();
        if self.files.workspace_dir != ws || self.files.entries.is_empty() {
            self.files.load_workspace(ws);
        } else {
            self.files.git_status = crate::views::files::load_git_status(&ws);
        }
    }

    pub fn reload_diff(&mut self) {
        self.diff.sync_auto_layout(self.terminal_size.0);
        let ws = self.active_workspace_dir();
        self.diff.load(ws);
    }

    pub fn enter_diff_mode(&mut self) {
        self.active_mode = ViewMode::Diff;
        self.focus = FocusPane::Main;
        self.clear_search();
        self.diff.sync_auto_layout(self.terminal_size.0);
        let ws = self.active_workspace_dir();
        self.diff.load_smart(ws);
    }

    pub fn enter_live_mode(&mut self) {
        self.active_mode = ViewMode::Live;
        self.focus = FocusPane::Main;
        self.clear_search();
        self.refresh_live_state();
        self.sync_live_viewport_scroll();
    }

    pub fn enter_live_mode_for_role(&mut self, role: &str) {
        self.enter_live_mode();
        if self.live.roles.iter().any(|r| r.role == role) {
            self.live.select_role(role);
        } else {
            self.live.selected_role = Some(role.to_string());
            self.live.selected_run_idx = None;
            self.live.loaded_path = None;
            self.live.loaded_offset = 0;
            self.live.events.clear();
            self.live.blocks.clear();
            self.live.scroll = 0;
            self.live.follow = true;
        }
        self.live.focus = LiveFocus::Transcript;
        self.sync_live_viewport_scroll();
    }

    fn live_transcript_content_width(&self, ui: &UiLayout) -> usize {
        let area = ui.live_transcript_area.unwrap_or(ui.main_area);
        let inner = pane_inner_rect(area, ui.bordered);
        (inner.width as usize).saturating_sub(1).max(16)
    }

    fn live_transcript_query(&self) -> Option<&str> {
        if self.search.pane == Some(SearchPane::Live) && !self.search.query.is_empty() {
            Some(self.search.query.as_str())
        } else {
            None
        }
    }

    fn live_transcript_line_at_row(&self, ui: &UiLayout, row: u16) -> Option<usize> {
        let area = ui.live_transcript_area.unwrap_or(ui.main_area);
        let inner = pane_inner_rect(area, ui.bordered);
        let search_open = self.search.open && self.search.pane == Some(SearchPane::Live);
        let body = split_transcript_inner(inner, search_open).body;
        if row < body.y || row >= body.bottom() {
            return None;
        }
        let content_w = self.live_transcript_content_width(ui);
        let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
        let lines = self.live.build_transcript_lines(
            &self.theme,
            &sym,
            self.ascii,
            content_w,
            self.live_transcript_query(),
        );
        let total = lines.len();
        let vp = body.height as usize;
        let max_scroll = total.saturating_sub(vp);
        let scroll = if self.live.follow {
            max_scroll
        } else {
            self.live.scroll.min(max_scroll)
        };
        let idx = scroll + (row - body.y) as usize;
        (idx < total).then_some(idx)
    }

    fn toggle_live_tool_key(&mut self, key: &str) {
        if !self.live.collapsed_tools.remove(key) {
            self.live.collapsed_tools.insert(key.to_string());
        }
        self.sync_live_viewport_scroll();
    }

    fn toggle_live_tool_at_cursor(&mut self) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let content_w = self.live_transcript_content_width(&ui);
        let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
        let (lines, tools) = self.live.build_transcript_lines_with_tools(
            &self.theme,
            &sym,
            self.ascii,
            content_w,
            self.live_transcript_query(),
        );
        if lines.is_empty() {
            return;
        }
        let cur = self.live.transcript_cursor.min(lines.len() - 1);
        let found = (cur..tools.len())
            .find_map(|i| tools[i].as_ref().map(|k| (i, k.clone())))
            .or_else(|| {
                (0..cur)
                    .rev()
                    .find_map(|i| tools[i].as_ref().map(|k| (i, k.clone())))
            });
        if let Some((idx, key)) = found {
            self.live.transcript_cursor = idx;
            self.toggle_live_tool_key(&key);
        }
    }

    fn live_pending_perm_card(&self) -> Option<DecisionCard> {
        let cid = self.live.pending_perm_card_id()?;
        let v5 = self.selected_v5_task.as_ref()?;
        v5.cards
            .iter()
            .find(|c| c.id == cid && c.status == CardStatus::Pending)
            .cloned()
    }

    fn submit_live_perm_decision(&mut self, allow: bool) -> Vec<AppAction> {
        let Some(v5) = self.selected_v5_task.as_ref() else {
            return Vec::new();
        };
        let Some(card) = self.live_pending_perm_card() else {
            self.set_toast(
                ToastLevel::Info,
                "No pending ACP permission card for the selected role",
            );
            return Vec::new();
        };
        let value = if allow {
            match &card.kind {
                DecisionCardKind::Select { options, .. } => options
                    .iter()
                    .find(|o| {
                        let label = o.label.to_ascii_lowercase();
                        o.id == "allow_once"
                            || label.contains("allow_once")
                            || label.contains("allow once")
                    })
                    .map(|o| o.id.clone())
                    .unwrap_or_else(|| "allow_once".to_string()),
                _ => "allow_once".to_string(),
            }
        } else {
            "cancel".to_string()
        };
        let action = CardAnswerAction {
            task_id: v5.task_id.clone(),
            card_id: card.id.clone(),
            actor: "solo/orbit-tui".to_string(),
            status: CardStatus::Answered,
            value: Value::String(value),
            note: Some(if allow {
                "live quick allow once".to_string()
            } else {
                "live quick cancel".to_string()
            }),
        };
        vec![AppAction::RunAnswerCard(action)]
    }

    pub fn refresh_live_state(&mut self) {
        let mut task_ids: Vec<String> = self
            .status
            .tasks
            .iter()
            .filter(|t| {
                !t.archived_only.unwrap_or(false)
                    && !matches!(t.state.as_str(), "done" | "cancelled")
            })
            .map(|t| t.task.clone())
            .collect();
        if let Some(sel) = self.selected_task.as_ref()
            && !task_ids.iter().any(|t| t == sel)
        {
            task_ids.insert(0, sel.clone());
        }
        let mut all_sessions = load_all_sessions(&self.root);
        if all_sessions.is_empty() && !self.selected_task_sessions.is_empty() {
            all_sessions = self.selected_task_sessions.clone();
        }
        self.live.refresh_multi(
            &self.root,
            self.selected_task.as_deref(),
            &task_ids,
            &all_sessions,
            &self.live_runtime,
        );
    }

    fn live_transcript_metrics(&self, ui: &UiLayout) -> (usize, usize) {
        let inner = ui
            .live_transcript_area
            .map(|r| pane_inner_rect(r, ui.bordered))
            .unwrap_or(ui.main_inner);
        let search_open = self.search.open && self.search.pane == Some(SearchPane::Live);
        let body = split_transcript_inner(inner, search_open).body;
        let vp = body.height as usize;
        let content_w = (body.width as usize).saturating_sub(1).max(16);
        let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
        let total = self
            .live
            .build_transcript_lines(&self.theme, &sym, self.ascii, content_w, None)
            .len();
        (total, vp)
    }

    fn sync_live_viewport_scroll(&mut self) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let (total, vp) = self.live_transcript_metrics(&ui);
        let max_scroll = total.saturating_sub(vp);
        self.live.rendered_lines = total;
        self.live.viewport_height = vp.max(1);
        self.live.max_scroll = max_scroll;
        self.live.transcript_cursor = self.live.transcript_cursor.min(total.saturating_sub(1));
        if self.live.follow {
            self.live.scroll = max_scroll;
        } else {
            self.live.scroll = self.live.scroll.min(max_scroll);
        }
    }

    fn scroll_live_transcript_by(&mut self, delta: isize) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let (total, vp) = self.live_transcript_metrics(&ui);
        let max_scroll = total.saturating_sub(vp);
        self.live.rendered_lines = total;
        self.live.viewport_height = vp.max(1);
        self.live.max_scroll = max_scroll;
        if max_scroll == 0 {
            self.live.scroll = 0;
            self.live.follow = true;
            self.live.new_while_paused = 0;
            return;
        }
        if delta < 0 {
            self.live.follow = false;
            self.live.scroll = self.live.scroll.saturating_sub(delta.unsigned_abs());
        } else {
            let next = self
                .live
                .scroll
                .saturating_add(delta as usize)
                .min(max_scroll);
            self.live.scroll = next;
            if next >= max_scroll {
                self.live.follow = true;
                self.live.new_while_paused = 0;
            }
        }
    }

    pub fn select_task(&mut self, tid: String) {
        self.selected_task = Some(tid.clone());
        self.ensure_tab(&tid);
        self.expanded_tasks.insert(tid.clone());
        self.expanded_stages.insert(tid);
        self.active_doc = BoardDocKind::State;
        self.main_scroll = 0;
        self.main_h_scroll = 0;
        self.clear_search();
        self.reload_active_doc();
        if self.active_mode == ViewMode::Files {
            self.ensure_files_loaded();
        } else if self.active_mode == ViewMode::Diff {
            self.diff.sync_auto_layout(self.terminal_size.0);
            let ws = self.active_workspace_dir();
            self.diff.load_smart(ws);
        }
        if self.logs.visible {
            self.refresh_log_target();
        }
    }

    /// Look up cached `TaskStateV5` for any task (selected task first, then multi-task cache).
    pub fn v5_task(&self, task_id: &str) -> Option<&TaskStateV5> {
        if let Some(sel) = self
            .selected_v5_task
            .as_ref()
            .filter(|v5| v5.task_id == task_id)
        {
            return Some(sel);
        }
        self.v5_tasks.get(task_id)
    }

    /// Refresh read-only `TaskStateV5` snapshots for all tasks listed in `self.status.tasks`.
    pub fn refresh_v5_tasks_cache(&mut self) {
        self.v5_tasks.clear();
        for t in &self.status.tasks {
            if let Some(v5) = load_v5_task_detail(&self.root, &t.task) {
                self.v5_tasks.insert(t.task.clone(), v5);
            }
        }
    }

    pub fn reload_active_doc(&mut self) {
        self.repo_trusted = load_repo_trusted(&self.root);
        let Some(tid) = self.selected_task.clone() else {
            self.selected_v5_task = None;
            self.selected_task_sessions.clear();
            self.doc_path = None;
            self.doc_content =
                "# No Orbit tasks found\n\nRun `coord.py init-task` to create one.\n".to_string();
            return;
        };
        self.selected_v5_task = load_v5_task_detail(&self.root, &tid);
        if let Some(ref v5) = self.selected_v5_task {
            self.v5_tasks.insert(tid.clone(), v5.clone());
        }
        self.selected_task_sessions = load_task_sessions(&self.root, &tid);
        self.live_runtime = load_live_runtime(
            &self.root,
            Some(&tid),
            self.selected_v5_task.as_ref(),
            &self.selected_task_sessions,
        );
        self.refresh_live_state();
        let path = match &self.active_doc {
            BoardDocKind::State => self.root.join(format!(".orbit/tasks/{tid}/state.md")),
            BoardDocKind::Stage(p) | BoardDocKind::File(p) => p.clone(),
            BoardDocKind::Readme => self.resolve_task_record_file(&tid).1,
            BoardDocKind::History => self.root.join(format!(".orbit/tasks/{tid}/history.md")),
        };
        self.doc_path = Some(path.clone());
        self.doc_content = read_doc_content_safe(&path);
    }

    pub fn cycle_board_doc(&mut self) {
        let Some(t) = self.selected_task_summary().cloned() else {
            return;
        };
        let mut docs = vec![BoardDocKind::State];
        if let Some(sr) = resolve_stage_file(&self.root, &t.task, &t.stage)
            && sr.exists
        {
            docs.push(BoardDocKind::Stage(PathBuf::from(sr.path)));
        }
        let (_, rec_path) = self.resolve_task_record_file(&t.task);
        if rec_path.is_file() {
            docs.push(BoardDocKind::Readme);
        }
        let hist = self
            .root
            .join(format!(".orbit/tasks/{}/history.md", t.task));
        if hist.is_file() {
            docs.push(BoardDocKind::History);
        }
        let idx = docs.iter().position(|d| d == &self.active_doc).unwrap_or(0);
        self.active_doc = docs[(idx + 1) % docs.len()].clone();
        self.main_scroll = 0;
        self.reload_active_doc();
    }

    fn resolve_task_record_file(&self, task_id: &str) -> (String, PathBuf) {
        let task_dir = self.root.join(format!(".orbit/tasks/{task_id}"));
        let records = task_dir.join("records.md");
        if records.is_file() {
            return ("records.md".to_string(), records);
        }
        let readme = task_dir.join("README.md");
        if readme.is_file() {
            return ("README.md".to_string(), readme);
        }
        ("records.md".to_string(), records)
    }

    pub fn refresh_log_target(&mut self) {
        let Some(tid) = self.selected_task.as_deref() else {
            self.logs.path = None;
            self.logs.lines.clear();
            self.logs.offset = 0;
            return;
        };
        let runs_dir = self.root.join(format!(".orbit/tasks/{tid}/runs"));
        let newest = find_newest_log_file(&runs_dir);
        if newest != self.logs.path {
            self.logs.path = newest;
            self.logs.offset = 0;
            self.logs.lines.clear();
            self.logs.scroll = 0;
            self.logs.follow = true;
        }
        self.poll_log_append();
    }

    /// Incrementally read newly appended bytes from `self.logs.path` without re-reading the entire file.
    pub fn poll_log_append(&mut self) {
        let Some(ref path) = self.logs.path else {
            return;
        };
        let Ok(meta) = fs::metadata(path) else {
            return;
        };
        let len = meta.len();
        if len < self.logs.offset {
            // File truncated or rotated; reset from start.
            self.logs.offset = 0;
            self.logs.lines.clear();
        }
        if len == self.logs.offset {
            return;
        }
        let Ok(mut file) = File::open(path) else {
            return;
        };
        if file.seek(SeekFrom::Start(self.logs.offset)).is_err() {
            return;
        }
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() {
            return;
        }
        self.logs.offset += buf.len() as u64;
        let chunk = String::from_utf8_lossy(&buf);
        for line in chunk.lines() {
            self.logs.lines.push(line.to_string());
        }
        if self.logs.lines.len() > 5000 {
            let drain = self.logs.lines.len() - 5000;
            self.logs.lines.drain(0..drain);
        }
        if self.logs.follow {
            self.logs.scroll = self.logs.lines.len().saturating_sub(1);
        }
    }

    pub fn set_toast(&mut self, level: ToastLevel, text: impl Into<String>) {
        self.toast = Some(Toast {
            level,
            text: text.into(),
            remaining_ticks: 4,
        });
    }

    pub fn palette_items(&self, query: &str) -> Vec<PaletteItem> {
        let mut all = vec![
            PaletteItem {
                id: "act:handoff".into(),
                label: "Handoff selected task".into(),
                hint: "h".into(),
            },
            PaletteItem {
                id: "act:decide".into(),
                label: "Record decision".into(),
                hint: "D".into(),
            },
            PaletteItem {
                id: "act:state".into(),
                label: "Set task state".into(),
                hint: "S".into(),
            },
            PaletteItem {
                id: "act:answer_card".into(),
                label: "Answer pending Decision Card".into(),
                hint: "a".into(),
            },
            PaletteItem {
                id: "act:copy".into(),
                label: "Copy pickup prompt (OSC 52)".into(),
                hint: "p".into(),
            },
            PaletteItem {
                id: "act:logs".into(),
                label: "Toggle live runs/*.log split".into(),
                hint: "l".into(),
            },
            PaletteItem {
                id: "act:editor".into(),
                label: "Open active doc in $EDITOR".into(),
                hint: "e".into(),
            },
            PaletteItem {
                id: "act:refresh".into(),
                label: "Force board refresh".into(),
                hint: "r".into(),
            },
            PaletteItem {
                id: "act:help".into(),
                label: "Open help cheatsheet".into(),
                hint: "?".into(),
            },
            PaletteItem {
                id: "act:quit".into(),
                label: "Quit orbit-tui".into(),
                hint: "q".into(),
            },
        ];
        for t in &self.status.tasks {
            all.push(PaletteItem {
                id: format!("task:{}", t.task),
                label: format!("Switch task: {}", t.task),
                hint: format!("[{}]", t.state),
            });
        }
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|item| {
                item.label.to_ascii_lowercase().contains(&q)
                    || item.hint.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    fn sync_rail_cursor_to_selected(&mut self) {
        let rows = self.build_rail_rows();
        if let Some(ref tid) = self.selected_task
            && let Some(pos) = rows
                .iter()
                .position(|r| matches!(r, RailRow::Task { task_id, .. } if task_id == tid))
        {
            self.rail_cursor = pos;
            return;
        }
        self.rail_cursor = self.rail_cursor.min(rows.len().saturating_sub(1));
    }

    fn move_rail_cursor(&mut self, delta: isize) {
        let rows = self.build_rail_rows();
        if rows.is_empty() {
            self.rail_cursor = 0;
            return;
        }
        let mut idx = self.rail_cursor.min(rows.len() - 1) as isize;
        for _ in 0..rows.len() {
            idx = (idx + delta).clamp(0, (rows.len() - 1) as isize);
            if !matches!(
                rows[idx as usize],
                RailRow::SectionHeader(_) | RailRow::Spacer
            ) {
                self.rail_cursor = idx as usize;
                return;
            }
            if idx == 0 || idx as usize == rows.len() - 1 {
                break;
            }
        }
    }

    /// Pure Elm state transition function. Returns side-effect `AppAction`s for `runtime.rs`.
    pub fn reduce(&mut self, event: AppEvent) -> Vec<AppAction> {
        match event {
            AppEvent::Resize(cols, rows) => {
                self.terminal_size = (cols, rows);
                if self.rail_user_override.is_none() {
                    self.rail_visible = cols >= 72;
                }
                if self.diff.side_by_side_auto {
                    self.diff.sync_auto_layout(cols);
                }
                let ui = compute_layout(self, Rect::new(0, 0, cols, rows));
                if let Some(code_area) = ui.files_code_area {
                    let inner = pane_inner_rect(code_area, ui.bordered);
                    let search_h = if self.search.open
                        && self.search.pane == Some(SearchPane::Files)
                        && inner.height > 1
                    {
                        1
                    } else {
                        0
                    };
                    self.files.clamp_code_scroll(
                        self.wrap_lines,
                        inner.width as usize,
                        inner.height.saturating_sub(search_h) as usize,
                    );
                }
                self.dirty = true;
                Vec::new()
            }
            AppEvent::FocusLost => {
                self.focused = false;
                Vec::new()
            }
            AppEvent::FocusGained => {
                self.focused = true;
                self.dirty = true;
                vec![AppAction::FetchStatus]
            }
            AppEvent::TickWatch => {
                if let Some(ref mut toast) = self.toast {
                    if toast.remaining_ticks <= 1 {
                        self.toast = None;
                        self.dirty = true;
                    } else {
                        toast.remaining_ticks -= 1;
                    }
                }
                if !self.focused {
                    return Vec::new();
                }
                // Live role/daemon liveness poll: detects dead PIDs or stopped orbitd even when
                // no coordination files changed on disk.
                if let Some(tid) = self.selected_task.clone() {
                    let fresh_sessions = load_task_sessions(&self.root, &tid);
                    let fresh_rt = load_live_runtime(
                        &self.root,
                        Some(&tid),
                        self.selected_v5_task.as_ref(),
                        &fresh_sessions,
                    );
                    if fresh_sessions != self.selected_task_sessions
                        || fresh_rt != self.live_runtime
                    {
                        self.selected_task_sessions = fresh_sessions;
                        self.live_runtime = fresh_rt;
                        self.dirty = true;
                    }
                    let prev_running = self.live.has_running_role();
                    let prev_events = self.live.events.len();
                    let prev_merged = self.live.merged_events.len();
                    self.refresh_live_state();
                    if self.live.has_running_role() != prev_running
                        || self.live.events.len() != prev_events
                        || self.live.merged_events.len() != prev_merged
                    {
                        self.dirty = true;
                    }
                }
                let sig = compute_watch_signature(&self.root);
                if !self.last_watch_sig.is_empty() && sig != self.last_watch_sig {
                    self.last_watch_sig = sig;
                    return vec![AppAction::FetchStatus];
                }
                self.last_watch_sig = sig;
                Vec::new()
            }
            AppEvent::TickLog => {
                if self.logs.visible {
                    let prev_len = self.logs.lines.len();
                    let prev_off = self.logs.offset;
                    self.poll_log_append();
                    if self.logs.lines.len() != prev_len || self.logs.offset != prev_off {
                        self.dirty = true;
                    }
                }
                if self.active_mode == ViewMode::Board
                    && let Some(tid) = self.selected_task.clone()
                {
                    // Refresh live v5 state, sessions, effects, and Rail task summary on TickLog
                    // even when unfocused (e.g., side-by-side terminal pane while Planner/Executor works).
                    let fresh_v5 = load_v5_task_detail(&self.root, &tid);
                    let fresh_sessions = load_task_sessions(&self.root, &tid);
                    let fresh_rt = load_live_runtime(
                        &self.root,
                        Some(&tid),
                        fresh_v5.as_ref().or(self.selected_v5_task.as_ref()),
                        &fresh_sessions,
                    );
                    let v5_changed = fresh_v5
                        .as_ref()
                        .map(|t| (&t.board_revision, t.hop_count, t.state, &t.next))
                        != self
                            .selected_v5_task
                            .as_ref()
                            .map(|t| (&t.board_revision, t.hop_count, t.state, &t.next));
                    if v5_changed
                        || fresh_sessions != self.selected_task_sessions
                        || fresh_rt != self.live_runtime
                    {
                        if let Some(ref v5) = fresh_v5
                            && let Some(summary) =
                                self.status.tasks.iter_mut().find(|t| t.task == tid)
                        {
                            summary.state = v5.state.as_str().to_string();
                            summary.stage = v5.stage.clone();
                            summary.next = v5.next.clone();
                            summary.board_revision = v5.board_revision.clone();
                        }
                        if let Some(ref v5) = fresh_v5 {
                            self.v5_tasks.insert(tid.clone(), v5.clone());
                        }
                        self.selected_v5_task = fresh_v5;
                        self.selected_task_sessions = fresh_sessions;
                        self.live_runtime = fresh_rt;
                        if matches!(self.active_doc, BoardDocKind::State) {
                            let path = self.root.join(format!(".orbit/tasks/{tid}/state.md"));
                            self.doc_content = read_doc_content_safe(&path);
                        }
                        self.dirty = true;
                    }
                    let prev_running = self.live.has_running_role();
                    self.refresh_live_state();
                    if self.live.has_running_role() != prev_running {
                        self.dirty = true;
                    }
                    if self.has_working_role() {
                        self.anim_frame = self.anim_frame.wrapping_add(1);
                        self.dirty = true;
                    }
                }
                if self.active_mode == ViewMode::Live {
                    let prev_events = self.live.events.len();
                    let prev_merged = self.live.merged_events.len();
                    let was_active = self.live.has_running_role();
                    self.refresh_live_state();
                    self.sync_live_viewport_scroll();
                    if self.live.events.len() != prev_events
                        || self.live.merged_events.len() != prev_merged
                        || was_active
                        || self.live.has_running_role()
                    {
                        self.dirty = true;
                    }
                }
                Vec::new()
            }
            AppEvent::RefreshDone(Ok(fresh)) => {
                self.dirty = true;
                self.status = fresh;
                self.v5_active = is_v5_repo(&self.root);
                self.refresh_v5_tasks_cache();
                if self.selected_task.is_none()
                    || !self
                        .status
                        .tasks
                        .iter()
                        .any(|t| Some(&t.task) == self.selected_task.as_ref())
                {
                    self.seed_tabs_and_selection(self.selected_task.clone());
                }
                // Update expected_rev in open composer modals after stale refresh.
                if let Some(
                    ModalState::Handoff {
                        task, expected_rev, ..
                    }
                    | ModalState::Decide {
                        task, expected_rev, ..
                    }
                    | ModalState::SetState {
                        task, expected_rev, ..
                    },
                ) = self.modal.as_mut()
                    && let Some(t) = self.status.tasks.iter().find(|t| &t.task == task)
                {
                    *expected_rev = t.board_revision.clone();
                }
                self.reload_active_doc();
                Vec::new()
            }
            AppEvent::RefreshDone(Err(msg)) => {
                self.dirty = true;
                self.cas_badge = CasBadge::Error(msg.clone());
                self.set_toast(ToastLevel::Error, format!("refresh failed: {msg}"));
                Vec::new()
            }
            AppEvent::MutationDone(outcome) => {
                self.dirty = true;
                if outcome.ok {
                    self.modal = None;
                    self.cas_badge = if self.readonly {
                        CasBadge::ReadOnly
                    } else {
                        CasBadge::Ok
                    };
                    self.set_toast(ToastLevel::Info, outcome.message);
                    return vec![AppAction::FetchStatus];
                }
                match outcome.exit_code {
                    3 => {
                        self.cas_badge = CasBadge::Stale;
                        let notice = format!(
                            "Stale revision/conflict ({}) — refreshed; review and retry",
                            outcome.message
                        );
                        self.set_modal_error(&notice);
                        self.set_toast(ToastLevel::Warn, notice);
                        vec![AppAction::FetchStatus]
                    }
                    4 => {
                        self.cas_badge = CasBadge::Busy;
                        let notice = "Coordination lock busy; retry shortly".to_string();
                        self.set_modal_error(&notice);
                        self.set_toast(ToastLevel::Warn, notice);
                        Vec::new()
                    }
                    _ => {
                        let notice = format!("{}: {}", outcome.label, outcome.message);
                        self.set_modal_error(&notice);
                        self.set_toast(ToastLevel::Error, notice);
                        Vec::new()
                    }
                }
            }
            AppEvent::Mouse(m) => {
                self.dirty = true;
                self.handle_mouse(m)
            }
            AppEvent::Key(key) => {
                if key.kind == KeyEventKind::Release {
                    return Vec::new();
                }
                self.dirty = true;
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('q') | KeyCode::Char('c'))
                {
                    self.should_quit = true;
                    return vec![AppAction::Quit];
                }
                if self.modal.is_some() {
                    return self.reduce_modal_key(key);
                }
                self.reduce_normal_key(key)
            }
        }
    }

    fn set_modal_error(&mut self, msg: &str) {
        if let Some(ref mut modal) = self.modal {
            match modal {
                ModalState::Handoff { error, .. }
                | ModalState::Decide { error, .. }
                | ModalState::SetState { error, .. } => {
                    *error = Some(msg.to_string());
                }
                ModalState::AnswerCard(card_modal) => {
                    card_modal.error = Some(msg.to_string());
                }
                ModalState::ConfirmRelease { .. } => {
                    self.modal = None;
                }
                _ => {}
            }
        }
    }

    fn scroll_focused(&mut self, delta: isize) {
        match self.focus {
            FocusPane::Rail => self.scroll_rail_by(delta),
            FocusPane::Main => match self.active_mode {
                ViewMode::Board => self.scroll_board_by(delta),
                ViewMode::Files => {
                    if self.files.focus_code {
                        self.scroll_files_code_by(delta);
                    } else {
                        self.scroll_files_tree_by(delta);
                    }
                }
                ViewMode::Diff => self.scroll_diff_by(delta),
                ViewMode::Live => {
                    if self.live.focus == LiveFocus::Roles {
                        self.live.step_nav(if delta >= 0 { 1 } else { -1 });
                        self.refresh_live_state();
                        self.sync_live_viewport_scroll();
                    } else {
                        self.scroll_live_transcript_by(delta);
                    }
                }
            },
            FocusPane::Logs => self.scroll_logs_by(delta),
        }
    }

    fn scroll_rail_by(&mut self, delta: isize) {
        self.move_rail_cursor(if delta >= 0 { 1 } else { -1 });
    }

    fn scroll_board_by(&mut self, delta: isize) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let max_scroll = self.board_max_scroll(&ui);
        if delta >= 0 {
            self.main_scroll = self
                .main_scroll
                .saturating_add(delta as u16)
                .min(max_scroll);
        } else {
            self.main_scroll = self.main_scroll.saturating_sub((-delta) as u16);
        }
    }

    pub fn board_viewport_height(&self, ui: &UiLayout) -> usize {
        let search_open = self.search.open && self.search.pane == Some(SearchPane::Board);
        let h = ui.board_body.height;
        if search_open && h > 1 {
            (h - 1) as usize
        } else {
            h as usize
        }
    }

    pub fn board_max_scroll(&self, ui: &UiLayout) -> u16 {
        let total = self.board_total_lines(ui.board_body.width);
        let viewport = self.board_viewport_height(ui);
        total.saturating_sub(viewport).min(u16::MAX as usize) as u16
    }

    pub fn clamp_board_scroll(&mut self) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let max_scroll = self.board_max_scroll(&ui);
        if self.main_scroll > max_scroll {
            self.main_scroll = max_scroll;
        }
    }

    fn scroll_files_tree_by(&mut self, delta: isize) {
        if self.files.tree_rows.is_empty() && !self.files.entries.is_empty() {
            self.files.rebuild_tree_rows();
        }
        self.files.move_tree_cursor(delta);
    }

    fn scroll_files_code_by(&mut self, delta: isize) {
        let total = self.files.open_content.lines().count();
        if total == 0 {
            return;
        }
        let next = if delta >= 0 {
            (self.files.code_cursor + delta as usize).min(total - 1)
        } else {
            self.files.code_cursor.saturating_sub((-delta) as usize)
        };
        self.files.code_cursor = next;
        if next < self.files.code_scroll {
            self.files.code_scroll = next;
        } else if next >= self.files.code_scroll + 20 {
            self.files.code_scroll = next.saturating_sub(15);
        }
    }

    fn scroll_diff_by(&mut self, delta: isize) {
        let total = self.diff.rows.len();
        if total == 0 {
            return;
        }
        let next = if delta >= 0 {
            (self.diff.cursor + delta as usize).min(total - 1)
        } else {
            self.diff.cursor.saturating_sub((-delta) as usize)
        };
        self.diff.cursor = next;
        if next < self.diff.scroll {
            self.diff.scroll = next;
        } else if next >= self.diff.scroll + 20 {
            self.diff.scroll = next.saturating_sub(15);
        }
    }

    fn scroll_logs_by(&mut self, delta: isize) {
        if delta >= 0 {
            let max_idx = self.logs.lines.len().saturating_sub(1);
            self.logs.scroll = (self.logs.scroll + delta as usize).min(max_idx);
            if self.logs.scroll >= max_idx {
                self.logs.follow = true;
            }
        } else {
            self.logs.follow = false;
            self.logs.scroll = self.logs.scroll.saturating_sub((-delta) as usize);
        }
    }

    fn scroll_board_horizontal(&mut self, delta: isize) {
        if self.wrap_lines {
            return;
        }
        if delta >= 0 {
            self.main_h_scroll = self.main_h_scroll.saturating_add(delta as u16);
        } else {
            self.main_h_scroll = self.main_h_scroll.saturating_sub((-delta) as u16);
        }
    }

    fn handle_mouse(&mut self, m: MouseEvent) -> Vec<AppAction> {
        let area = Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1);
        let ui = compute_layout(self, area);
        match m.kind {
            MouseEventKind::ScrollDown => self.handle_mouse_wheel(m, &ui, 3),
            MouseEventKind::ScrollUp => self.handle_mouse_wheel(m, &ui, -3),
            MouseEventKind::ScrollLeft => {
                self.handle_mouse_horizontal_wheel(m.column, m.row, &ui, -4)
            }
            MouseEventKind::ScrollRight => {
                self.handle_mouse_horizontal_wheel(m.column, m.row, &ui, 4)
            }
            MouseEventKind::Down(MouseButton::Left) => self.handle_left_down(m, &ui),
            MouseEventKind::Drag(MouseButton::Left) => {
                self.handle_left_drag(m, &ui);
                Vec::new()
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.rail_divider.end_drag();
                self.logs_divider.end_drag();
                self.dragging_scrollbar = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_mouse_horizontal_wheel(
        &mut self,
        col: u16,
        row: u16,
        ui: &UiLayout,
        delta: isize,
    ) -> Vec<AppAction> {
        if self.modal.is_some() {
            return Vec::new();
        }
        if self.active_mode == ViewMode::Board
            && rect_contains(ui.main_area, col, row)
            && !self.wrap_lines
        {
            self.scroll_board_horizontal(delta);
        }
        Vec::new()
    }

    fn handle_mouse_wheel(&mut self, m: MouseEvent, ui: &UiLayout, delta: isize) -> Vec<AppAction> {
        let col = m.column;
        let row = m.row;
        if self.modal.is_some() {
            if ui
                .modal_popup
                .is_some_and(|popup| rect_contains(popup, col, row))
            {
                self.scroll_modal_by(delta);
            }
            return Vec::new();
        }
        if m.modifiers.contains(KeyModifiers::SHIFT)
            && self.active_mode == ViewMode::Board
            && rect_contains(ui.main_area, col, row)
        {
            self.scroll_board_horizontal(if delta >= 0 { 4 } else { -4 });
            return Vec::new();
        }
        if let Some(rail) = ui.rail_area
            && rect_contains(rail, col, row)
        {
            self.scroll_rail_by(delta);
            return Vec::new();
        }
        if let Some(logs) = ui.logs_area
            && rect_contains(logs, col, row)
        {
            self.scroll_logs_by(delta);
            return Vec::new();
        }
        if rect_contains(ui.main_area, col, row) {
            match self.active_mode {
                ViewMode::Board => self.scroll_board_by(delta),
                ViewMode::Files => {
                    if let Some(tree) = ui.files_tree_area
                        && rect_contains(tree, col, row)
                    {
                        self.scroll_files_tree_by(delta);
                    } else if ui
                        .files_code_area
                        .is_some_and(|code| rect_contains(code, col, row))
                    {
                        self.scroll_files_code_by(delta);
                    }
                }
                ViewMode::Diff => {
                    if let Some(panel) = ui.diff_files_area
                        && rect_contains(panel, col, row)
                    {
                        self.diff.move_panel_cursor(delta);
                    } else {
                        self.scroll_diff_by(delta);
                    }
                }
                ViewMode::Live => {
                    if let Some(roles) = ui.live_roles_area
                        && rect_contains(roles, col, row)
                    {
                        self.live.step_role(if delta >= 0 { 1 } else { -1 });
                        self.sync_live_viewport_scroll();
                    } else {
                        self.scroll_live_transcript_by(delta);
                    }
                }
            }
        }
        Vec::new()
    }

    fn handle_left_down(&mut self, m: MouseEvent, ui: &UiLayout) -> Vec<AppAction> {
        let col = m.column;
        let row = m.row;
        if self.modal.is_some() {
            let Some(popup) = ui.modal_popup else {
                self.modal = None;
                return Vec::new();
            };
            let on_close = ui
                .modal_close
                .is_some_and(|close| rect_contains(close, col, row));
            if on_close || !rect_contains(popup, col, row) {
                self.modal = None;
                return Vec::new();
            }
            return self.handle_modal_click(col, row, popup);
        }

        // Draggable rail divider.
        if let Some(divider_x) = ui.rail_divider_x {
            let body_top = ui.top_bar.bottom();
            let body_bottom = ui.status_bar.y;
            if col == divider_x && row >= body_top && row < body_bottom {
                self.rail_divider.start_drag(col, divider_x);
                return Vec::new();
            }
        }
        // Draggable logs divider.
        if let Some(divider_y) = ui.logs_divider_y
            && row == divider_y
            && col >= ui.right_area.x
            && col < ui.right_area.right()
        {
            self.logs_divider.start_drag(row, divider_y);
            return Vec::new();
        }
        // Native scrollbar grab zones.
        if let Some(pane) = self.scrollbar_pane_at(ui, col, row) {
            self.dragging_scrollbar = Some(pane);
            self.apply_scrollbar_at(pane, row, ui);
            return Vec::new();
        }
        // Top bar task tabs and view mode pills.
        for (rect, task_id) in &ui.task_tabs {
            if rect_contains(*rect, col, row) {
                let tid = task_id.clone();
                self.select_task(tid);
                return Vec::new();
            }
        }
        for (rect, mode) in &ui.mode_pills {
            if rect_contains(*rect, col, row) {
                self.switch_view_mode(*mode);
                return Vec::new();
            }
        }
        // Status bar mouse/theme chips.
        if ui
            .status_mouse_chip
            .is_some_and(|r| rect_contains(r, col, row))
        {
            return self.toggle_mouse_capture();
        }
        if ui
            .status_theme_chip
            .is_some_and(|r| rect_contains(r, col, row))
        {
            self.cycle_theme();
            return Vec::new();
        }
        // Left rail rows.
        if let Some(rail_area) = ui.rail_area
            && rect_contains(rail_area, col, row)
        {
            let inner = pane_inner_rect(rail_area, ui.bordered);
            if rect_contains(inner, col, row) {
                let idx = (row - inner.y) as usize;
                let rows = self.build_rail_rows();
                if idx < rows.len() {
                    self.focus = FocusPane::Rail;
                    if !matches!(rows[idx], RailRow::Spacer | RailRow::SectionHeader(_)) {
                        self.rail_cursor = idx;
                        self.activate_rail_row();
                    }
                }
            } else {
                self.focus = FocusPane::Rail;
            }
            return Vec::new();
        }
        match self.active_mode {
            ViewMode::Board => {
                for (rect, role) in &ui.board_seat_rows {
                    if rect_contains(*rect, col, row) {
                        let role = role.clone();
                        self.enter_live_mode_for_role(&role);
                        return Vec::new();
                    }
                }
                for (rect, doc_idx) in &ui.doc_tabs {
                    if rect_contains(*rect, col, row) {
                        if let Some((_, doc)) = self.selected_task_docs().get(*doc_idx).cloned() {
                            self.select_board_doc(doc);
                            self.focus = FocusPane::Main;
                        }
                        return Vec::new();
                    }
                }
                for (rect, chip) in &ui.strip_chips {
                    if rect_contains(*rect, col, row) {
                        return self.activate_strip_chip(*chip);
                    }
                }
                if rect_contains(ui.board_body, col, row) {
                    self.focus = FocusPane::Main;
                    return Vec::new();
                }
            }
            ViewMode::Files => {
                if let Some(tree_area) = ui.files_tree_area
                    && rect_contains(tree_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.files.focus_code = false;
                    let inner = pane_inner_rect(tree_area, ui.bordered);
                    if rect_contains(inner, col, row) {
                        let inner_h = inner.height as usize;
                        let start = self.files.effective_tree_scroll(inner_h);
                        let idx = start + (row - inner.y) as usize;
                        if let Some(selected) = self.files.select_tree_row(idx) {
                            if selected.is_dir {
                                self.files.toggle_selected_dir();
                            } else {
                                self.files.open_file(&selected.path, 0);
                                self.files.focus_code = false;
                            }
                        }
                    }
                    return Vec::new();
                }
                if let Some(code_area) = ui.files_code_area
                    && rect_contains(code_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.files.focus_code = true;
                    let inner = pane_inner_rect(code_area, ui.bordered);
                    if rect_contains(inner, col, row) {
                        let total = self.files.open_content.lines().count();
                        if total > 0 {
                            let line = self.files.code_scroll + (row - inner.y) as usize;
                            self.files.code_cursor = line.min(total - 1);
                        }
                    }
                    return Vec::new();
                }
            }
            ViewMode::Diff => {
                for (rect, scope) in &ui.diff_scope_tabs {
                    if rect_contains(*rect, col, row) {
                        self.diff.scope = *scope;
                        self.diff.selected_file = None;
                        if *scope == DiffScope::History {
                            self.diff.selected_commit = None;
                        }
                        self.reload_diff();
                        self.focus = FocusPane::Main;
                        self.set_toast(ToastLevel::Info, format!("Diff scope: {}", scope.label()));
                        return Vec::new();
                    }
                }
                if let Some(panel_area) = ui.diff_files_area
                    && rect_contains(panel_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.diff.focus_sidebar = true;
                    let inner = pane_inner_rect(panel_area, ui.bordered);
                    if rect_contains(inner, col, row) {
                        let inner_h = inner.height as usize;
                        let start = self.diff.effective_panel_scroll(inner_h);
                        let idx = start + (row - inner.y) as usize;
                        if idx < self.diff.panel.len() {
                            self.diff.panel_cursor = idx;
                            self.diff.activate_panel_selection();
                        }
                    }
                    return Vec::new();
                }
                if let Some(diff_area) = ui.diff_area
                    && rect_contains(diff_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.diff.focus_sidebar = false;
                    let inner = pane_inner_rect(diff_area, ui.bordered);
                    if rect_contains(inner, col, row) && !self.diff.rows.is_empty() {
                        let idx = self.diff.scroll + (row - inner.y) as usize;
                        self.diff.cursor = idx.min(self.diff.rows.len() - 1);
                    }
                    return Vec::new();
                }
            }
            ViewMode::Live => {
                if let Some(mode_rect) = ui.live_mode_badge
                    && rect_contains(mode_rect, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.live.focus = LiveFocus::Transcript;
                    self.live.toggle_view_mode();
                    self.refresh_live_state();
                    self.sync_live_viewport_scroll();
                    return Vec::new();
                }
                if let Some(new_rect) = ui.live_new_badge
                    && rect_contains(new_rect, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.live.focus = LiveFocus::Transcript;
                    self.sync_live_viewport_scroll();
                    if self.live.follow {
                        self.live.toggle_follow();
                    } else {
                        self.live.jump_to_bottom();
                    }
                    return Vec::new();
                }
                for (idx, (r, target)) in ui.live_nav_rows.iter().enumerate() {
                    if rect_contains(*r, col, row) {
                        self.focus = FocusPane::Main;
                        self.live.focus = LiveFocus::Roles;
                        self.live.nav_cursor = self.live.nav_scroll + idx;
                        let target_cloned = target.clone();
                        self.live.activate_nav_target(&target_cloned);
                        self.refresh_live_state();
                        self.sync_live_viewport_scroll();
                        return Vec::new();
                    }
                }
                if let Some(roles_area) = ui.live_roles_area
                    && rect_contains(roles_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.live.focus = LiveFocus::Roles;
                    return Vec::new();
                }
                if let Some(tr_area) = ui.live_transcript_area
                    && rect_contains(tr_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.live.focus = LiveFocus::Transcript;
                    if let Some(line_idx) = self.live_transcript_line_at_row(ui, row) {
                        self.live.transcript_cursor = line_idx;
                        let content_w = self.live_transcript_content_width(ui);
                        let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
                        let (_, tools) = self.live.build_transcript_lines_with_tools(
                            &self.theme,
                            &sym,
                            self.ascii,
                            content_w,
                            self.live_transcript_query(),
                        );
                        if let Some(Some(key)) = tools.get(line_idx).cloned() {
                            self.toggle_live_tool_key(&key);
                        }
                    }
                    return Vec::new();
                }
            }
        }
        if let Some(logs_area) = ui.logs_area
            && rect_contains(logs_area, col, row)
        {
            self.focus = FocusPane::Logs;
        }
        Vec::new()
    }

    fn handle_left_drag(&mut self, m: MouseEvent, ui: &UiLayout) {
        if self.rail_divider.dragging() {
            let gutter: u16 = if ui.bordered { 0 } else { 1 };
            let (available, default_a, origin) = match self.active_mode {
                ViewMode::Board => (
                    ui.area.width.saturating_sub(gutter),
                    self.rail_width(),
                    ui.area.x,
                ),
                ViewMode::Files => (
                    ui.main_area.width.saturating_sub(gutter),
                    ((ui.main_area.width as usize * 28) / 100).clamp(22, 38) as u16,
                    ui.main_area.x,
                ),
                ViewMode::Diff => (
                    ui.main_area.width.saturating_sub(gutter),
                    crate::layout::diff_sidebar_default_width(ui.main_area.width),
                    ui.main_area.x,
                ),
                ViewMode::Live => (
                    ui.main_area.width.saturating_sub(gutter),
                    ((ui.main_area.width as usize * 25) / 100).clamp(22, 30) as u16,
                    ui.main_area.x,
                ),
            };
            let coord = if ui.bordered {
                m.column.saturating_add(1)
            } else {
                m.column
            };
            self.rail_divider
                .drag_to(coord, origin, available, default_a, RAIL_LIMITS);
            return;
        }
        if self.logs_divider.dragging() {
            let available = ui.right_area.height;
            let default_main_h = (available * 70) / 100;
            self.logs_divider.drag_to(
                m.row,
                ui.right_area.y,
                available,
                default_main_h,
                LOGS_LIMITS,
            );
            return;
        }
        if let Some(pane) = self.dragging_scrollbar {
            self.apply_scrollbar_at(pane, m.row, ui);
        }
    }

    fn switch_view_mode(&mut self, mode: ViewMode) {
        self.clear_search();
        match mode {
            ViewMode::Board => {
                self.active_mode = mode;
                self.focus = FocusPane::Main;
            }
            ViewMode::Files => {
                self.active_mode = mode;
                self.ensure_files_loaded();
                self.focus = FocusPane::Main;
            }
            ViewMode::Diff => {
                self.enter_diff_mode();
            }
            ViewMode::Live => {
                self.enter_live_mode();
            }
        }
    }

    fn activate_strip_chip(&mut self, action: crate::layout::StripChipAction) -> Vec<AppAction> {
        match action {
            crate::layout::StripChipAction::ToggleMode => self.trigger_toggle_mode(),
            crate::layout::StripChipAction::WakeRole => {
                self.open_confirm_wake_modal();
                Vec::new()
            }
            crate::layout::StripChipAction::UnbindSeat => {
                self.open_confirm_unbind_modal();
                Vec::new()
            }
            crate::layout::StripChipAction::AnswerCard => {
                self.open_answer_card_modal();
                Vec::new()
            }
        }
    }

    fn toggle_mouse_capture(&mut self) -> Vec<AppAction> {
        self.mouse_capture = !self.mouse_capture;
        let lbl = if self.mouse_capture {
            "Mouse capture ON (press m to release for terminal copy)"
        } else {
            "Mouse capture OFF — native terminal selection active (press m to re-enable)"
        };
        self.set_toast(ToastLevel::Info, lbl);
        vec![AppAction::SetMouseCapture(self.mouse_capture)]
    }

    fn cycle_theme(&mut self) {
        let next = self.theme.kind.next();
        self.set_theme_kind(next);
        self.set_toast(ToastLevel::Info, format!("Theme: {}", next.as_str()));
    }

    pub fn board_total_lines(&self, width: u16) -> usize {
        self.render_document(Self::board_content_width(width))
            .lines
            .len()
    }

    fn scrollbar_pane_at(&self, ui: &UiLayout, col: u16, row: u16) -> Option<ScrollbarPane> {
        if self.active_mode == ViewMode::Board
            && let Some(hit) = ui.board_scrollbar
            && hit.contains(col, row)
            && self.board_total_lines(ui.board_body.width) > self.board_viewport_height(ui)
        {
            return Some(ScrollbarPane::Board);
        }
        if self.active_mode == ViewMode::Files {
            if let Some(hit) = ui.files_tree_scrollbar
                && hit.contains(col, row)
                && self.files.tree_rows.len() > hit.track.height as usize
            {
                return Some(ScrollbarPane::FilesTree);
            }
            if let Some(hit) = ui.files_code_scrollbar
                && let Some(code_area) = ui.files_code_area
                && hit.contains(col, row)
            {
                let (total, vp) =
                    crate::views::files::code_viewer_total_lines(self, code_area, ui.bordered);
                if total > vp {
                    return Some(ScrollbarPane::FilesCode);
                }
            }
        }
        if self.active_mode == ViewMode::Diff {
            if let Some(hit) = ui.diff_files_scrollbar
                && hit.contains(col, row)
                && self.diff.panel.len() > hit.track.height as usize
            {
                return Some(ScrollbarPane::DiffFiles);
            }
            if let Some(hit) = ui.diff_scrollbar
                && hit.contains(col, row)
                && self.diff.rows.len() > hit.track.height as usize
            {
                return Some(ScrollbarPane::Diff);
            }
        }
        if self.active_mode == ViewMode::Live
            && let Some(hit) = ui.live_transcript_scrollbar
            && hit.contains(col, row)
        {
            let (total, vp) = self.live_transcript_metrics(ui);
            if total > vp {
                return Some(ScrollbarPane::LiveTranscript);
            }
        }
        if let Some(hit) = ui.logs_scrollbar
            && hit.contains(col, row)
            && self.logs.lines.len() > hit.track.height as usize
        {
            return Some(ScrollbarPane::Logs);
        }
        None
    }

    fn apply_scrollbar_at(&mut self, pane: ScrollbarPane, row: u16, ui: &UiLayout) {
        match pane {
            ScrollbarPane::Board => {
                if let Some(hit) = ui.board_scrollbar {
                    let total = self.board_total_lines(ui.board_body.width);
                    let viewport = self.board_viewport_height(ui);
                    let track = Rect::new(
                        hit.track.x,
                        hit.track.y,
                        hit.track.width,
                        (viewport as u16).min(hit.track.height).max(1),
                    );
                    let offset = scrollbar_click_to_offset(row, track, total, viewport);
                    self.main_scroll = offset.min(u16::MAX as usize) as u16;
                }
            }
            ScrollbarPane::FilesTree => {
                if let Some(hit) = ui.files_tree_scrollbar {
                    let total = self.files.tree_rows.len();
                    let viewport = hit.track.height as usize;
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.files.tree_scroll = offset;
                    if total > 0 {
                        let idx = offset.min(total - 1);
                        self.files.select_tree_row(idx);
                    }
                }
            }
            ScrollbarPane::FilesCode => {
                if let Some(hit) = ui.files_code_scrollbar
                    && let Some(code_area) = ui.files_code_area
                {
                    let (total, viewport) =
                        crate::views::files::code_viewer_total_lines(self, code_area, ui.bordered);
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.files.code_scroll = offset;
                    let logical = self.files.open_content.lines().count();
                    if logical > 0 {
                        self.files.code_cursor = offset.min(logical - 1);
                    }
                }
            }
            ScrollbarPane::DiffFiles => {
                if let Some(hit) = ui.diff_files_scrollbar {
                    let total = self.diff.panel.len();
                    let viewport = hit.track.height as usize;
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.diff.panel_scroll = offset;
                    if total > 0 {
                        self.diff.panel_cursor = offset.min(total - 1);
                    }
                }
            }
            ScrollbarPane::Diff => {
                if let Some(hit) = ui.diff_scrollbar {
                    let total = self.diff.rows.len();
                    let viewport = hit.track.height as usize;
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.diff.scroll = offset;
                    if total > 0
                        && (self.diff.cursor < offset
                            || self.diff.cursor >= offset.saturating_add(viewport))
                    {
                        self.diff.cursor = offset.min(total - 1);
                    }
                }
            }
            ScrollbarPane::LiveTranscript => {
                if let Some(hit) = ui.live_transcript_scrollbar {
                    let (total, vp) = self.live_transcript_metrics(ui);
                    if total <= vp {
                        self.live.scroll = 0;
                        self.live.follow = true;
                        self.live.new_while_paused = 0;
                    } else {
                        let offset = scrollbar_click_to_offset(row, hit.track, total, vp);
                        self.live.scroll = offset;
                        self.live.follow = offset >= total.saturating_sub(vp);
                        if self.live.follow {
                            self.live.new_while_paused = 0;
                        }
                    }
                }
            }
            ScrollbarPane::Logs => {
                if let Some(hit) = ui.logs_scrollbar {
                    let total = self.logs.lines.len();
                    let viewport = hit.track.height as usize;
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.logs.scroll = offset;
                    self.logs.follow = offset >= total.saturating_sub(viewport);
                }
            }
            ScrollbarPane::Rail => {}
        }
    }

    fn scroll_modal_by(&mut self, delta: isize) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        let modal = match modal {
            ModalState::Help { scroll } => {
                let next = if delta >= 0 {
                    scroll.saturating_add(delta as u16)
                } else {
                    scroll.saturating_sub((-delta) as u16)
                };
                ModalState::Help {
                    scroll: next.min(64),
                }
            }
            ModalState::CommandPalette { query, selected } => {
                let count = self.palette_items(&query).len();
                ModalState::CommandPalette {
                    query,
                    selected: stepped_index(selected, delta, count),
                }
            }
            ModalState::FuzzyFiles { query, selected } => {
                let count = fuzzy_filter_files(&self.files.entries, &query).len();
                ModalState::FuzzyFiles {
                    query,
                    selected: stepped_index(selected, delta, count),
                }
            }
            ModalState::LiveGrep {
                query,
                hits,
                selected,
                executed,
            } => {
                let count = if executed { hits.len() } else { 0 };
                ModalState::LiveGrep {
                    query,
                    hits,
                    selected: stepped_index(selected, delta, count),
                    executed,
                }
            }
            ModalState::AnswerCard(mut cm) => {
                if let DecisionCardKind::Select { options, .. } = &cm.card.kind {
                    cm.selected_idx = stepped_index(cm.selected_idx, delta, options.len());
                }
                ModalState::AnswerCard(cm)
            }
            ModalState::ConfirmWake {
                task_id,
                roles,
                selected_idx,
                summary,
            } => ModalState::ConfirmWake {
                task_id,
                roles: roles.clone(),
                selected_idx: stepped_index(selected_idx, delta, roles.len()),
                summary,
            },
            ModalState::ConfirmUnbind {
                task_id,
                seats,
                selected_idx,
            } => ModalState::ConfirmUnbind {
                task_id,
                seats: seats.clone(),
                selected_idx: stepped_index(selected_idx, delta, seats.len()),
            },
            other => other,
        };
        self.modal = Some(modal);
    }

    fn handle_modal_click(&mut self, col: u16, row: u16, popup: Rect) -> Vec<AppAction> {
        let list_area = modal_list_area(popup);
        let Some(modal) = self.modal.take() else {
            return Vec::new();
        };
        match modal {
            ModalState::CommandPalette { query, selected } => {
                if rect_contains(list_area, col, row) {
                    let idx = (row - list_area.y) as usize;
                    let items = self.palette_items(&query);
                    if let Some(item) = items.get(idx).cloned() {
                        return self.execute_palette_item(&item.id);
                    }
                }
                self.modal = Some(ModalState::CommandPalette { query, selected });
                Vec::new()
            }
            ModalState::FuzzyFiles { query, selected } => {
                if rect_contains(list_area, col, row) {
                    let idx = (row - list_area.y) as usize;
                    let matches = fuzzy_filter_files(&self.files.entries, &query);
                    if let Some(rel) = matches.get(idx).cloned() {
                        self.active_mode = ViewMode::Files;
                        self.focus = FocusPane::Main;
                        self.files.open_file(&rel, 0);
                        self.files.focus_code = true;
                        return Vec::new();
                    }
                }
                self.modal = Some(ModalState::FuzzyFiles { query, selected });
                Vec::new()
            }
            ModalState::LiveGrep {
                query,
                hits,
                mut selected,
                executed,
            } => {
                if rect_contains(list_area, col, row) {
                    let idx = (row - list_area.y) as usize;
                    if executed {
                        if let Some(hit) = hits.get(idx).cloned() {
                            self.active_mode = ViewMode::Files;
                            self.focus = FocusPane::Main;
                            self.files
                                .open_file(&hit.rel_path, hit.line_num.saturating_sub(1));
                            self.files.focus_code = true;
                            return Vec::new();
                        }
                    } else if idx < list_area.height as usize {
                        selected = idx;
                    }
                }
                self.modal = Some(ModalState::LiveGrep {
                    query,
                    hits,
                    selected,
                    executed,
                });
                Vec::new()
            }
            ModalState::AnswerCard(mut cm) => {
                match &cm.card.kind {
                    DecisionCardKind::Select { options, .. } => {
                        let inner = inner_rect(popup);
                        let chunks = Layout::default()
                            .direction(Direction::Vertical)
                            .constraints([
                                Constraint::Length(3),
                                Constraint::Min(5),
                                Constraint::Length(2),
                            ])
                            .split(inner);
                        let opt_inner = inner_rect(chunks[1]);
                        if rect_contains(opt_inner, col, row) {
                            let idx = (row - opt_inner.y) as usize;
                            if idx < options.len() {
                                cm.selected_idx = idx;
                            }
                        }
                    }
                    DecisionCardKind::Confirm {
                        confirm_label,
                        cancel_label,
                        ..
                    } => {
                        let yes_txt = confirm_label.as_deref().unwrap_or("Yes");
                        let no_txt = cancel_label.as_deref().unwrap_or("No");
                        let inner = inner_rect(popup);
                        let chunks = Layout::default()
                            .direction(Direction::Vertical)
                            .constraints([
                                Constraint::Length(3),
                                Constraint::Min(5),
                                Constraint::Length(2),
                            ])
                            .split(inner);
                        let ci = inner_rect(chunks[1]);
                        let btn_y = ci.y.saturating_add(1);
                        let yes_x = ci.x.saturating_add(2);
                        let yes_w =
                            UnicodeWidthStr::width(format!(" [ {yes_txt} ] ").as_str()) as u16;
                        let no_x = yes_x.saturating_add(yes_w).saturating_add(4);
                        let no_w =
                            UnicodeWidthStr::width(format!(" [ {no_txt} ] ").as_str()) as u16;
                        let clicked =
                            if row == btn_y && col >= yes_x && col < yes_x.saturating_add(yes_w) {
                                Some(true)
                            } else if row == btn_y && col >= no_x && col < no_x.saturating_add(no_w)
                            {
                                Some(false)
                            } else {
                                None
                            };
                        if let Some(value) = clicked {
                            cm.confirm_value = value;
                            let action = CardAnswerAction {
                                task_id: cm.task_id.clone(),
                                card_id: cm.card.id.clone(),
                                actor: "solo/orbit-tui".to_string(),
                                status: CardStatus::Answered,
                                value: Value::Bool(value),
                                note: None,
                            };
                            self.modal = Some(ModalState::AnswerCard(cm));
                            return vec![AppAction::RunAnswerCard(action)];
                        }
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::AnswerCard(cm));
                Vec::new()
            }
            ModalState::ConfirmWake {
                task_id,
                roles,
                mut selected_idx,
                summary,
            } => {
                let inner = inner_rect(popup);
                let start_y = inner.y.saturating_add(2);
                if row >= start_y {
                    let idx = (row - start_y) as usize;
                    if idx < roles.len() {
                        selected_idx = idx;
                    }
                }
                self.modal = Some(ModalState::ConfirmWake {
                    task_id,
                    roles,
                    selected_idx,
                    summary,
                });
                Vec::new()
            }
            ModalState::ConfirmUnbind {
                task_id,
                seats,
                mut selected_idx,
            } => {
                let inner = inner_rect(popup);
                let start_y = inner.y.saturating_add(2);
                if row >= start_y {
                    let idx = (row - start_y) as usize;
                    if idx < seats.len() {
                        selected_idx = idx;
                    }
                }
                self.modal = Some(ModalState::ConfirmUnbind {
                    task_id,
                    seats,
                    selected_idx,
                });
                Vec::new()
            }
            other => {
                self.modal = Some(other);
                Vec::new()
            }
        }
    }

    fn reduce_normal_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        // Consume the trailing `c` of vim-style `]c` / `[c` chords (`]`/`[` already jumped one hunk)
        // so `]c` never double-jumps or accidentally toggles CLOSED.
        if let Some(_bracket) = self.pending_bracket.take()
            && self.active_mode == ViewMode::Diff
            && key.code == KeyCode::Char('c')
        {
            return Vec::new();
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('p') => {
                    self.modal = Some(ModalState::CommandPalette {
                        query: String::new(),
                        selected: 0,
                    });
                    return Vec::new();
                }
                KeyCode::Char('d') => {
                    self.scroll_focused(10);
                    return Vec::new();
                }
                KeyCode::Char('u') => {
                    self.scroll_focused(-10);
                    return Vec::new();
                }
                _ => {}
            }
        }

        if self.search.open {
            if !self.search.confirmed {
                match key.code {
                    KeyCode::Esc => {
                        self.clear_search();
                    }
                    KeyCode::Enter => {
                        self.confirm_search();
                    }
                    KeyCode::Backspace => {
                        self.search.query.pop();
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.search.query.push(c);
                    }
                    _ => {}
                }
                return Vec::new();
            } else {
                match key.code {
                    KeyCode::Esc => {
                        self.clear_search();
                        return Vec::new();
                    }
                    KeyCode::Char('n') => {
                        self.step_search(1);
                        return Vec::new();
                    }
                    KeyCode::Char('N') => {
                        self.step_search(-1);
                        return Vec::new();
                    }
                    KeyCode::Char('/') => {
                        self.search.confirmed = false;
                        self.search.query.clear();
                        self.search.matches.clear();
                        self.search.match_idx = 0;
                        return Vec::new();
                    }
                    _ => {}
                }
            }
        }

        match key.code {
            KeyCode::Char('Q') | KeyCode::Char('q') => {
                self.should_quit = true;
                vec![AppAction::Quit]
            }
            KeyCode::Esc => {
                if self.active_mode == ViewMode::Files && self.files.visual_anchor.is_some() {
                    self.files.visual_anchor = None;
                } else if self.active_mode == ViewMode::Diff && self.diff.visual_anchor.is_some() {
                    self.diff.visual_anchor = None;
                } else if self.active_mode == ViewMode::Files
                    && self.focus == FocusPane::Main
                    && self.files.focus_code
                {
                    self.files.focus_code = false;
                } else {
                    self.focus = FocusPane::Rail;
                }
                Vec::new()
            }
            KeyCode::Char('1') => {
                self.clear_search();
                self.active_mode = ViewMode::Board;
                if let Some(tid) = self.selected_task.clone() {
                    let fresh_v5 = load_v5_task_detail(&self.root, &tid);
                    let fresh_sessions = load_task_sessions(&self.root, &tid);
                    let fresh_rt = load_live_runtime(
                        &self.root,
                        Some(&tid),
                        fresh_v5.as_ref().or(self.selected_v5_task.as_ref()),
                        &fresh_sessions,
                    );
                    if let Some(ref v5) = fresh_v5
                        && let Some(summary) = self.status.tasks.iter_mut().find(|t| t.task == tid)
                    {
                        summary.state = v5.state.as_str().to_string();
                        summary.stage = v5.stage.clone();
                        summary.next = v5.next.clone();
                        summary.board_revision = v5.board_revision.clone();
                    }
                    if let Some(ref v5) = fresh_v5 {
                        self.v5_tasks.insert(tid.clone(), v5.clone());
                    }
                    self.selected_v5_task = fresh_v5;
                    self.selected_task_sessions = fresh_sessions;
                    self.live_runtime = fresh_rt;
                    if matches!(self.active_doc, BoardDocKind::State) {
                        let path = self.root.join(format!(".orbit/tasks/{tid}/state.md"));
                        self.doc_content = read_doc_content_safe(&path);
                    }
                }
                self.clamp_board_scroll();
                Vec::new()
            }
            KeyCode::Char('2') => {
                self.enter_live_mode();
                Vec::new()
            }
            KeyCode::Char('3') => {
                self.switch_view_mode(ViewMode::Files);
                Vec::new()
            }
            KeyCode::Char('4') => {
                self.enter_diff_mode();
                Vec::new()
            }
            KeyCode::Tab => {
                if self.active_mode == ViewMode::Files && self.focus == FocusPane::Main {
                    self.files.focus_code = !self.files.focus_code;
                    return Vec::new();
                }
                if self.active_mode == ViewMode::Diff && self.diff.sidebar_visible {
                    self.diff.focus_sidebar = !self.diff.focus_sidebar;
                    return Vec::new();
                }
                if self.active_mode == ViewMode::Live && self.live.sidebar_visible {
                    self.live.focus = match self.live.focus {
                        LiveFocus::Roles => LiveFocus::Transcript,
                        LiveFocus::Transcript => LiveFocus::Roles,
                    };
                    return Vec::new();
                }
                let has_board_rail = self.active_mode == ViewMode::Board && self.rail_visible;
                self.focus = match self.focus {
                    FocusPane::Rail => FocusPane::Main,
                    FocusPane::Main => {
                        if self.logs.visible {
                            FocusPane::Logs
                        } else if has_board_rail {
                            FocusPane::Rail
                        } else {
                            FocusPane::Main
                        }
                    }
                    FocusPane::Logs => {
                        if has_board_rail {
                            FocusPane::Rail
                        } else {
                            FocusPane::Main
                        }
                    }
                };
                Vec::new()
            }
            KeyCode::BackTab => {
                if self.open_tabs.len() > 1 {
                    let cur = self
                        .selected_task
                        .as_deref()
                        .and_then(|id| self.open_tabs.iter().position(|t| t == id))
                        .unwrap_or(0);
                    let next_id = self.open_tabs[(cur + 1) % self.open_tabs.len()].clone();
                    self.select_task(next_id);
                }
                Vec::new()
            }
            KeyCode::Char('b') => {
                if self.active_mode == ViewMode::Diff {
                    self.diff.sidebar_visible = !self.diff.sidebar_visible;
                    if !self.diff.sidebar_visible {
                        self.diff.focus_sidebar = false;
                    }
                    self.set_toast(
                        ToastLevel::Info,
                        if self.diff.sidebar_visible {
                            "Diff panel: shown"
                        } else {
                            "Diff panel: hidden"
                        },
                    );
                } else if self.active_mode == ViewMode::Live {
                    self.live.sidebar_visible = !self.live.sidebar_visible;
                    if !self.live.sidebar_visible {
                        self.live.focus = LiveFocus::Transcript;
                    }
                    self.set_toast(
                        ToastLevel::Info,
                        if self.live.sidebar_visible {
                            "Live roles: shown"
                        } else {
                            "Live roles: hidden"
                        },
                    );
                } else {
                    self.rail_visible = !self.rail_visible;
                    self.rail_user_override = Some(self.rail_visible);
                    if !self.rail_visible && self.focus == FocusPane::Rail {
                        self.focus = FocusPane::Main;
                    }
                }
                Vec::new()
            }
            KeyCode::Char('B') => {
                let next = self.border_mode.next();
                self.set_border_mode(next);
                self.set_toast(ToastLevel::Info, format!("Borders: {}", next.as_str()));
                Vec::new()
            }
            KeyCode::Char('z') if self.active_mode == ViewMode::Diff => {
                self.diff.full_context = !self.diff.full_context;
                self.reload_diff();
                self.set_toast(
                    ToastLevel::Info,
                    if self.diff.full_context {
                        "Diff context: full file"
                    } else {
                        "Diff context: 3 lines"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('z') if self.active_mode == ViewMode::Board => {
                self.show_all_slices = !self.show_all_slices;
                self.set_toast(
                    ToastLevel::Info,
                    if self.show_all_slices {
                        "Slices: showing all"
                    } else {
                        "Slices: active only"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('c') => {
                if self.active_mode == ViewMode::Live {
                    self.live.clear_view();
                    self.set_toast(
                        ToastLevel::Info,
                        "Cleared Live view (file intact; press r to reload)",
                    );
                } else {
                    self.show_closed = !self.show_closed;
                }
                Vec::new()
            }
            KeyCode::Char('E')
                if self.active_mode == ViewMode::Files
                    && self.focus == FocusPane::Main
                    && !self.files.focus_code =>
            {
                self.files.expand_all_dirs();
                self.set_toast(ToastLevel::Info, "Files: expanded all folders");
                Vec::new()
            }
            KeyCode::Char('C')
                if self.active_mode == ViewMode::Files
                    && self.focus == FocusPane::Main
                    && !self.files.focus_code =>
            {
                self.files.collapse_all_dirs();
                self.set_toast(ToastLevel::Info, "Files: collapsed all folders");
                Vec::new()
            }
            KeyCode::Char('C') => {
                self.show_claims = !self.show_claims;
                Vec::new()
            }
            KeyCode::Char('s') => {
                self.cycle_board_doc();
                Vec::new()
            }
            KeyCode::Char('w') => {
                if self.active_mode == ViewMode::Diff {
                    self.diff.wrap_lines = !self.diff.wrap_lines;
                    self.set_toast(
                        ToastLevel::Info,
                        if self.diff.wrap_lines {
                            "Diff wrap: on"
                        } else {
                            "Diff wrap: off"
                        },
                    );
                } else {
                    self.wrap_lines = !self.wrap_lines;
                    if self.wrap_lines {
                        self.main_h_scroll = 0;
                    }
                    self.set_toast(
                        ToastLevel::Info,
                        if self.wrap_lines {
                            "[WRAP ON]"
                        } else {
                            "[WRAP OFF]"
                        },
                    );
                }
                Vec::new()
            }
            KeyCode::Char('l') => {
                self.logs.visible = !self.logs.visible;
                if self.logs.visible {
                    self.refresh_log_target();
                } else if self.focus == FocusPane::Logs {
                    self.focus = FocusPane::Main;
                }
                Vec::new()
            }
            KeyCode::Char('r') if self.active_mode == ViewMode::Files => {
                self.files.raw_markdown = !self.files.raw_markdown;
                self.files.code_scroll = 0;
                self.files.visual_anchor = None;
                self.set_toast(
                    ToastLevel::Info,
                    if self.files.raw_markdown {
                        "Markdown: raw · r render"
                    } else {
                        "Markdown: rendered · r raw"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('r') if self.active_mode == ViewMode::Live => {
                self.live.cleared_count = 0;
                self.live.loaded_path = None;
                self.live.loaded_offset = 0;
                self.live.merged_cleared_count = 0;
                self.live.merged_task_id = None;
                self.live.merged_offsets.clear();
                self.live.merged_events.clear();
                self.live.merged_blocks.clear();
                self.live.new_while_paused = 0;
                self.refresh_live_state();
                self.sync_live_viewport_scroll();
                self.set_toast(ToastLevel::Info, "Refreshed Live ACP stream");
                Vec::new()
            }
            KeyCode::Char('f') if self.active_mode == ViewMode::Live => {
                self.sync_live_viewport_scroll();
                self.live.toggle_follow();
                self.set_toast(
                    ToastLevel::Info,
                    if self.live.follow {
                        "Live auto-scroll: ON"
                    } else {
                        "Live auto-scroll: PAUSED"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('r') => {
                self.set_toast(ToastLevel::Info, "Refreshing board…");
                vec![AppAction::FetchStatus]
            }
            KeyCode::Char('t') if self.active_mode == ViewMode::Live => {
                self.live.collapse_tool_details = !self.live.collapse_tool_details;
                // Clear per-tool and per-tool-group overrides so `t` cleanly expands or collapses
                // ALL tools together (preserving `block_*` long-prose expansion toggles).
                self.live
                    .collapsed_tools
                    .retain(|k| k.starts_with("block_"));
                self.sync_live_viewport_scroll();
                self.set_toast(
                    ToastLevel::Info,
                    if self.live.collapse_tool_details {
                        "Live tool details: collapsed"
                    } else {
                        "Live tool details: expanded"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('T') => {
                let next = self.theme.kind.next();
                self.set_theme_kind(next);
                self.set_toast(ToastLevel::Info, format!("Theme: {}", next.as_str()));
                Vec::new()
            }
            KeyCode::Char('m') if self.active_mode == ViewMode::Live => {
                self.live.toggle_view_mode();
                self.refresh_live_state();
                self.sync_live_viewport_scroll();
                self.set_toast(
                    ToastLevel::Info,
                    format!("Live view: {}", self.live.view_mode.label()),
                );
                Vec::new()
            }
            KeyCode::Char('v') if self.active_mode == ViewMode::Live => {
                self.live.toggle_thoughts();
                self.sync_live_viewport_scroll();
                self.set_toast(
                    ToastLevel::Info,
                    if self.live.show_thoughts {
                        "Live [THOUGHT]: shown"
                    } else {
                        "Live [THOUGHT]: hidden"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('R')
                if self.active_mode == ViewMode::Live
                    && self.live.view_mode == LiveViewMode::Merged =>
            {
                self.live.cycle_merged_role_filter();
                self.sync_live_viewport_scroll();
                let lbl = self
                    .live
                    .merged_role_filter
                    .as_deref()
                    .unwrap_or("all roles");
                self.set_toast(ToastLevel::Info, format!("Live Merged filter: {lbl}"));
                Vec::new()
            }
            KeyCode::Char('m') => {
                self.mouse_capture = !self.mouse_capture;
                let lbl = if self.mouse_capture {
                    "Mouse capture ON (press m to release for terminal copy)"
                } else {
                    "Mouse capture OFF — native terminal selection active (press m to re-enable)"
                };
                self.set_toast(ToastLevel::Info, lbl);
                vec![AppAction::SetMouseCapture(self.mouse_capture)]
            }
            KeyCode::Char('/') => {
                self.open_search_for_context();
                Vec::new()
            }
            KeyCode::Char('?') => {
                self.modal = Some(ModalState::Help { scroll: 0 });
                Vec::new()
            }
            KeyCode::Char('p') => self.trigger_copy_pickup(),
            KeyCode::Char('f') => {
                self.ensure_files_loaded();
                self.modal = Some(ModalState::FuzzyFiles {
                    query: String::new(),
                    selected: 0,
                });
                Vec::new()
            }
            KeyCode::Char('F') => {
                self.ensure_files_loaded();
                self.modal = Some(ModalState::LiveGrep {
                    query: String::new(),
                    hits: Vec::new(),
                    selected: 0,
                    executed: false,
                });
                Vec::new()
            }
            KeyCode::Char('v') if self.active_mode == ViewMode::Diff => {
                self.diff.side_by_side = !self.diff.side_by_side;
                self.diff.side_by_side_auto = false;
                self.set_toast(
                    ToastLevel::Info,
                    if self.diff.side_by_side {
                        "Diff: Side-by-Side"
                    } else {
                        "Diff: Unified"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('H') if self.active_mode == ViewMode::Diff => {
                self.diff.scope = DiffScope::History;
                self.diff.selected_file = None;
                self.diff.selected_commit = None;
                self.reload_diff();
                self.set_toast(ToastLevel::Info, "Diff scope: History");
                Vec::new()
            }
            KeyCode::Char('o') if self.active_mode == ViewMode::Diff => {
                self.open_diff_current_in_files();
                Vec::new()
            }
            KeyCode::Char(']') if self.focus == FocusPane::Logs => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let available = ui.right_area.height;
                let default_main_h = (available * 70) / 100;
                self.logs_divider
                    .move_by(2, available, default_main_h, LOGS_LIMITS);
                Vec::new()
            }
            KeyCode::Char('[') if self.focus == FocusPane::Logs => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let available = ui.right_area.height;
                let default_main_h = (available * 70) / 100;
                self.logs_divider
                    .move_by(-2, available, default_main_h, LOGS_LIMITS);
                Vec::new()
            }
            KeyCode::Char(']') if self.active_mode == ViewMode::Diff => {
                self.diff.jump_next_hunk();
                self.pending_bracket = Some(']');
                Vec::new()
            }
            KeyCode::Char('[') if self.active_mode == ViewMode::Diff => {
                self.diff.jump_prev_hunk();
                self.pending_bracket = Some('[');
                Vec::new()
            }
            KeyCode::Char(']') if self.active_mode == ViewMode::Live => {
                self.live.step_run(1);
                self.sync_live_viewport_scroll();
                Vec::new()
            }
            KeyCode::Char('[') if self.active_mode == ViewMode::Live => {
                self.live.step_run(-1);
                self.sync_live_viewport_scroll();
                Vec::new()
            }
            KeyCode::Char('V') if self.active_mode == ViewMode::Files => {
                self.files.focus_code = true;
                self.files.visual_anchor = if self.files.visual_anchor.is_some() {
                    None
                } else {
                    Some(self.files.code_cursor)
                };
                Vec::new()
            }
            KeyCode::Char('V') if self.active_mode == ViewMode::Diff => {
                self.diff.visual_anchor = if self.diff.visual_anchor.is_some() {
                    None
                } else {
                    Some(self.diff.cursor)
                };
                Vec::new()
            }
            KeyCode::Char('h') => {
                let prefill = match self.active_mode {
                    ViewMode::Files if self.files.visual_anchor.is_some() => {
                        let p = self.files.quote_prefix();
                        self.files.visual_anchor = None;
                        p
                    }
                    ViewMode::Diff if self.diff.visual_anchor.is_some() => {
                        let p = self.diff.quote_prefix();
                        self.diff.visual_anchor = None;
                        p
                    }
                    _ => None,
                };
                self.open_handoff_modal_with_prefill(prefill.as_deref().unwrap_or(""));
                Vec::new()
            }
            KeyCode::Char('D') => {
                self.open_decide_modal();
                Vec::new()
            }
            KeyCode::Char('S') => {
                self.open_set_state_modal();
                Vec::new()
            }
            KeyCode::Char('a') => {
                if self.active_mode == ViewMode::Live
                    && let Some(card) = self.live_pending_perm_card()
                {
                    self.open_answer_card_modal_for(Some(&card.id));
                    return Vec::new();
                }
                self.open_answer_card_modal();
                Vec::new()
            }
            KeyCode::Char('y')
                if self.active_mode == ViewMode::Live
                    && self.live.pending_perm_card_id().is_some() =>
            {
                self.submit_live_perm_decision(true)
            }
            KeyCode::Char('n')
                if self.active_mode == ViewMode::Live
                    && self.live.pending_perm_card_id().is_some() =>
            {
                self.submit_live_perm_decision(false)
            }
            KeyCode::Char('M') => self.trigger_toggle_mode(),
            KeyCode::Char('W') => {
                self.open_confirm_wake_modal();
                Vec::new()
            }
            KeyCode::Char('U') => {
                self.open_confirm_unbind_modal();
                Vec::new()
            }
            KeyCode::Char('x') => {
                self.open_release_modal();
                Vec::new()
            }
            KeyCode::Char('e') => self.trigger_open_editor(),
            KeyCode::Char('j') | KeyCode::Down => {
                if self.active_mode == ViewMode::Diff && self.diff.focus_sidebar {
                    self.diff.move_panel_cursor(1);
                } else {
                    self.scroll_focused(1);
                }
                Vec::new()
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if self.active_mode == ViewMode::Diff && self.diff.focus_sidebar {
                    self.diff.move_panel_cursor(-1);
                } else {
                    self.scroll_focused(-1);
                }
                Vec::new()
            }
            KeyCode::PageDown => {
                self.scroll_focused(15);
                Vec::new()
            }
            KeyCode::PageUp => {
                self.scroll_focused(-15);
                Vec::new()
            }
            KeyCode::Char('g') => {
                if self.active_mode == ViewMode::Diff {
                    self.diff.scope = self.diff.scope.next();
                    self.diff.selected_file = None;
                    if self.diff.scope == DiffScope::History {
                        self.diff.selected_commit = None;
                    }
                    self.reload_diff();
                    self.set_toast(
                        ToastLevel::Info,
                        format!("Diff scope: {}", self.diff.scope.label()),
                    );
                } else {
                    match self.focus {
                        FocusPane::Main => {
                            if self.active_mode == ViewMode::Files {
                                if self.files.focus_code {
                                    self.files.code_cursor = 0;
                                    self.files.code_scroll = 0;
                                } else {
                                    self.files.tree_cursor = 0;
                                }
                            } else if self.active_mode == ViewMode::Live {
                                if self.live.focus == LiveFocus::Roles {
                                    self.live.nav_cursor = 0;
                                    self.live.nav_scroll = 0;
                                } else {
                                    self.live.follow = false;
                                    self.live.scroll = 0;
                                }
                            } else {
                                self.main_scroll = 0;
                            }
                        }
                        FocusPane::Logs => {
                            self.logs.follow = false;
                            self.logs.scroll = 0;
                        }
                        FocusPane::Rail => self.rail_cursor = 0,
                    }
                }
                Vec::new()
            }
            KeyCode::Home
                if self.active_mode == ViewMode::Board && self.focus == FocusPane::Main =>
            {
                self.main_scroll = 0;
                Vec::new()
            }
            KeyCode::End
                if self.active_mode == ViewMode::Board && self.focus == FocusPane::Main =>
            {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                self.main_scroll = self.board_max_scroll(&ui);
                Vec::new()
            }
            KeyCode::End if self.active_mode == ViewMode::Live && self.focus == FocusPane::Main => {
                self.sync_live_viewport_scroll();
                self.live.jump_to_bottom();
                Vec::new()
            }
            KeyCode::Char('G') => {
                match self.focus {
                    FocusPane::Main => {
                        if self.active_mode == ViewMode::Live {
                            if self.live.focus == LiveFocus::Roles {
                                let len = self.live.build_nav_rows().len();
                                self.live.nav_cursor = len.saturating_sub(1);
                            } else {
                                self.sync_live_viewport_scroll();
                                self.live.jump_to_bottom();
                            }
                        } else {
                            self.main_scroll =
                                self.doc_content.lines().count().min(u16::MAX as usize) as u16;
                        }
                    }
                    FocusPane::Logs => {
                        self.logs.follow = true;
                        self.logs.scroll = self.logs.lines.len().saturating_sub(1);
                    }
                    FocusPane::Rail => {
                        let len = self.build_rail_rows().len();
                        self.rail_cursor = len.saturating_sub(1);
                    }
                }
                Vec::new()
            }
            KeyCode::Enter
                if self.active_mode == ViewMode::Live
                    && self.focus == FocusPane::Main
                    && self.live.focus == LiveFocus::Roles =>
            {
                let rows = self.live.build_nav_rows();
                if let Some(row) = rows.get(self.live.nav_cursor) {
                    let target = row.target.clone();
                    if let crate::views::live::LiveNavTarget::Task { ref task_id } = target {
                        self.live.collapsed_tasks.remove(task_id);
                    }
                    self.live.activate_nav_target(&target);
                    self.refresh_live_state();
                    self.sync_live_viewport_scroll();
                }
                Vec::new()
            }
            KeyCode::Char(' ')
                if self.active_mode == ViewMode::Live
                    && self.focus == FocusPane::Main
                    && self.live.focus == LiveFocus::Roles =>
            {
                let rows = self.live.build_nav_rows();
                if let Some(row) = rows.get(self.live.nav_cursor) {
                    match &row.target {
                        crate::views::live::LiveNavTarget::Task { task_id } => {
                            let tid = task_id.clone();
                            self.live.toggle_task_fold(&tid);
                        }
                        other => {
                            let cloned = other.clone();
                            self.live.activate_nav_target(&cloned);
                            self.refresh_live_state();
                        }
                    }
                    self.sync_live_viewport_scroll();
                }
                Vec::new()
            }
            KeyCode::Enter | KeyCode::Char(' ')
                if self.active_mode == ViewMode::Live
                    && self.focus == FocusPane::Main
                    && self.live.focus == LiveFocus::Transcript =>
            {
                self.toggle_live_tool_at_cursor();
                Vec::new()
            }
            KeyCode::Enter | KeyCode::Char(' ') if self.focus == FocusPane::Rail => {
                self.activate_rail_row()
            }
            KeyCode::Enter
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Diff
                    && self.diff.focus_sidebar =>
            {
                self.diff.activate_panel_selection();
                Vec::new()
            }
            KeyCode::Enter
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Files =>
            {
                if !self.files.focus_code {
                    if self.files.tree_selected_dir.is_some() {
                        self.files.toggle_selected_dir();
                    } else if let Some(rel) =
                        self.files.entries.get(self.files.tree_cursor).cloned()
                    {
                        self.files.open_file(&rel, 0);
                        self.files.focus_code = true;
                    }
                }
                Vec::new()
            }
            KeyCode::Left
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Live
                    && self.live.sidebar_visible =>
            {
                self.live.focus = LiveFocus::Roles;
                Vec::new()
            }
            KeyCode::Right
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Live
                    && self.live.sidebar_visible =>
            {
                self.live.focus = LiveFocus::Transcript;
                Vec::new()
            }
            KeyCode::Left
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Diff
                    && self.diff.sidebar_visible =>
            {
                self.diff.focus_sidebar = true;
                Vec::new()
            }
            KeyCode::Right
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Diff
                    && self.diff.focus_sidebar =>
            {
                self.diff.focus_sidebar = false;
                Vec::new()
            }
            KeyCode::Left
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Board =>
            {
                self.scroll_board_horizontal(-4);
                Vec::new()
            }
            KeyCode::Right
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Board =>
            {
                self.scroll_board_horizontal(4);
                Vec::new()
            }
            KeyCode::Char('H')
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Board =>
            {
                self.scroll_board_horizontal(-8);
                Vec::new()
            }
            KeyCode::Char('L')
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Board =>
            {
                self.scroll_board_horizontal(8);
                Vec::new()
            }
            KeyCode::Left
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Files
                    && self.files.focus_code =>
            {
                self.files.focus_code = false;
                Vec::new()
            }
            KeyCode::Right
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Files
                    && !self.files.focus_code =>
            {
                if let Some(rel) = self.files.entries.get(self.files.tree_cursor).cloned() {
                    if self.files.open_rel_path.as_deref() != Some(rel.as_str()) {
                        self.files.open_file(&rel, 0);
                    }
                    self.files.focus_code = true;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn activate_rail_row(&mut self) -> Vec<AppAction> {
        let rows = self.build_rail_rows();
        let Some(row) = rows.get(self.rail_cursor).cloned() else {
            return Vec::new();
        };
        match row {
            RailRow::SearchBar => {
                self.modal = Some(ModalState::CommandPalette {
                    query: String::new(),
                    selected: 0,
                });
            }
            RailRow::ClosedToggle => self.show_closed = !self.show_closed,
            RailRow::ClaimsToggle => self.show_claims = !self.show_claims,
            RailRow::Task { task_id, .. } => {
                if self.selected_task.as_deref() == Some(task_id.as_str()) {
                    if self.expanded_tasks.contains(&task_id) {
                        self.expanded_tasks.remove(&task_id);
                    } else {
                        self.expanded_tasks.insert(task_id);
                    }
                } else {
                    self.select_task(task_id);
                }
            }
            RailRow::TaskDoc { task_id, doc, .. } => {
                self.selected_task = Some(task_id.clone());
                self.ensure_tab(&task_id);
                self.active_mode = ViewMode::Board;
                self.active_doc = doc;
                self.main_scroll = 0;
                self.main_h_scroll = 0;
                self.reload_active_doc();
                self.focus = FocusPane::Main;
            }
            RailRow::StagesToggle { task_id, .. } => {
                if self.expanded_stages.contains(&task_id) {
                    self.expanded_stages.remove(&task_id);
                } else {
                    self.expanded_stages.insert(task_id);
                }
            }
            RailRow::TaskDirToggle { dir_key, .. } => {
                if self.expanded_task_dirs.contains(&dir_key) {
                    self.expanded_task_dirs.remove(&dir_key);
                } else {
                    self.expanded_task_dirs.insert(dir_key);
                }
            }
            RailRow::TaskSubFile {
                task_id,
                path,
                is_active_stage,
                ..
            } => {
                self.selected_task = Some(task_id.clone());
                self.ensure_tab(&task_id);
                self.active_mode = ViewMode::Board;
                self.active_doc = if is_active_stage
                    || path
                        .parent()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        == Some("stages")
                {
                    BoardDocKind::Stage(path)
                } else {
                    BoardDocKind::File(path)
                };
                self.main_scroll = 0;
                self.main_h_scroll = 0;
                self.reload_active_doc();
                self.focus = FocusPane::Main;
            }
            RailRow::ClaimRow(idx) => {
                if let Some(claim) = self.status.claims.get(idx).cloned() {
                    if self.readonly {
                        self.set_toast(
                            ToastLevel::Warn,
                            "orbit: --readonly mode blocks claim release",
                        );
                    } else {
                        self.modal = Some(ModalState::ConfirmRelease { claim });
                    }
                }
            }
            RailRow::SectionHeader(_) | RailRow::Spacer => {}
        }
        Vec::new()
    }

    fn trigger_copy_pickup(&mut self) -> Vec<AppAction> {
        let Some(t) = self.selected_task_summary() else {
            self.set_toast(ToastLevel::Warn, "No task selected");
            return Vec::new();
        };
        let prompt = build_pickup_prompt(t, &self.root);
        self.set_toast(
            ToastLevel::Info,
            format!("Copied pickup prompt for {} (OSC 52)", t.task),
        );
        vec![AppAction::CopyOsc52(prompt)]
    }

    fn trigger_open_editor(&mut self) -> Vec<AppAction> {
        if self.readonly {
            self.set_toast(ToastLevel::Warn, "orbit: --readonly mode blocks editing");
            return Vec::new();
        }
        let target = match self.active_mode {
            ViewMode::Board => self.doc_path.clone(),
            ViewMode::Files => self.files.open_abs_path(),
            ViewMode::Diff => self.diff.current_abs_file(),
            ViewMode::Live => self.live.loaded_path.clone(),
        };
        let Some(path) = target else {
            self.set_toast(ToastLevel::Warn, "No document open");
            return Vec::new();
        };
        if is_protected_path(&self.root, &path) {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: protected file — use h/D/S to update via CAS",
            );
            return Vec::new();
        }
        vec![AppAction::OpenExternalEditor(path)]
    }

    fn open_handoff_modal(&mut self) {
        self.open_handoff_modal_with_prefill("");
    }

    fn open_handoff_modal_with_prefill(&mut self, prefill: &str) {
        if self.readonly {
            self.set_toast(ToastLevel::Warn, "orbit: --readonly mode blocks mutations");
            return;
        }
        let Some(t) = self.selected_task_summary().cloned() else {
            self.set_toast(ToastLevel::Warn, "Select a task first");
            return;
        };
        self.modal = Some(ModalState::Handoff {
            task: t.task,
            expected_rev: t.board_revision,
            state_idx: 0,
            next_input: t.next,
            msg: TextComposer::new(prefill),
            active_field: ComposerField::Message,
            error: None,
        });
    }

    fn open_decide_modal(&mut self) {
        if self.readonly {
            self.set_toast(ToastLevel::Warn, "orbit: --readonly mode blocks mutations");
            return;
        }
        let Some(t) = self.selected_task_summary().cloned() else {
            self.set_toast(ToastLevel::Warn, "Select a task first");
            return;
        };
        self.modal = Some(ModalState::Decide {
            task: t.task,
            expected_rev: t.board_revision,
            kind_idx: 0,
            msg: TextComposer::new(""),
            active_field: ComposerField::Message,
            error: None,
        });
    }

    fn open_set_state_modal(&mut self) {
        if self.readonly {
            self.set_toast(ToastLevel::Warn, "orbit: --readonly mode blocks mutations");
            return;
        }
        let Some(t) = self.selected_task_summary().cloned() else {
            self.set_toast(ToastLevel::Warn, "Select a task first");
            return;
        };
        let state_idx = SET_STATES
            .iter()
            .position(|s| s.eq_ignore_ascii_case(t.state.trim()))
            .unwrap_or(0);
        self.modal = Some(ModalState::SetState {
            task: t.task,
            expected_rev: t.board_revision,
            state_idx,
            next_input: t.next,
            msg: TextComposer::new(""),
            active_field: ComposerField::StateOrKind,
            error: None,
        });
    }

    fn open_release_modal(&mut self) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks claim release",
            );
            return;
        }
        let rows = self.build_rail_rows();
        if let Some(RailRow::ClaimRow(idx)) = rows.get(self.rail_cursor)
            && let Some(claim) = self.status.claims.get(*idx).cloned()
        {
            self.modal = Some(ModalState::ConfirmRelease { claim });
            return;
        }
        if let Some(tid) = self.selected_task.as_deref()
            && let Some(claim) = self.status.claims.iter().find(|c| c.task == tid).cloned()
        {
            self.modal = Some(ModalState::ConfirmRelease { claim });
            return;
        }
        self.set_toast(
            ToastLevel::Info,
            "No active claim selected (press C to expand claims)",
        );
    }

    pub fn open_answer_card_modal(&mut self) {
        self.open_answer_card_modal_for(None);
    }

    pub fn open_answer_card_modal_for(&mut self, card_id: Option<&str>) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks answering decision cards",
            );
            return;
        }
        let Some(v5) = self.selected_v5_task.as_ref() else {
            self.set_toast(
                ToastLevel::Info,
                "No pending decision cards (v5 task required)",
            );
            return;
        };
        let card = match card_id {
            Some(cid) => v5
                .cards
                .iter()
                .find(|c| c.id == cid && c.status == CardStatus::Pending)
                .cloned(),
            None => v5
                .cards
                .iter()
                .find(|c| c.status == CardStatus::Pending)
                .cloned(),
        };
        let Some(card) = card else {
            self.set_toast(ToastLevel::Info, "No pending decision cards on this task");
            return;
        };
        let mut selected_idx = 0usize;
        let mut confirm_value = true;
        let mut input_text = String::new();
        let mut editor = TextComposer::new("");

        match &card.kind {
            DecisionCardKind::Select {
                options,
                recommended,
                ..
            } => {
                if let Some(rec) = recommended
                    && let Some(pos) = options.iter().position(|o| &o.id == rec)
                {
                    selected_idx = pos;
                }
            }
            DecisionCardKind::Confirm { default, .. } => {
                confirm_value = default.unwrap_or(true);
            }
            DecisionCardKind::Input { default, .. } => {
                input_text = default.clone().unwrap_or_default();
            }
            DecisionCardKind::Editor { initial_text, .. } => {
                editor = TextComposer::new(initial_text);
            }
        }

        self.modal = Some(ModalState::AnswerCard(Box::new(AnswerCardModal {
            task_id: v5.task_id.clone(),
            card,
            selected_idx,
            multi_selected: Vec::new(),
            confirm_value,
            input_text,
            editor,
            error: None,
        })));
    }

    fn reduce_modal_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        let Some(modal) = self.modal.take() else {
            return Vec::new();
        };
        match modal {
            ModalState::Help { mut scroll } => {
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => {}
                    KeyCode::Char('j') | KeyCode::Down => {
                        scroll = scroll.saturating_add(1);
                        self.modal = Some(ModalState::Help { scroll });
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        scroll = scroll.saturating_sub(1);
                        self.modal = Some(ModalState::Help { scroll });
                    }
                    _ => self.modal = Some(ModalState::Help { scroll }),
                }
                Vec::new()
            }
            ModalState::ConfirmRelease { claim } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => Vec::new(),
                KeyCode::Char('y') | KeyCode::Enter => {
                    vec![AppAction::RunRelease(ReleaseRequest {
                        task: claim.task,
                        session: claim.session,
                        claim: claim.claim,
                    })]
                }
                _ => {
                    self.modal = Some(ModalState::ConfirmRelease { claim });
                    Vec::new()
                }
            },
            ModalState::CommandPalette {
                mut query,
                mut selected,
            } => match key.code {
                KeyCode::Esc => Vec::new(),
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
                KeyCode::Down => {
                    let count = self.palette_items(&query).len();
                    if count > 0 {
                        selected = (selected + 1).min(count - 1);
                    }
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
                KeyCode::Backspace => {
                    query.pop();
                    selected = 0;
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    selected = 0;
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
                KeyCode::Enter => {
                    let items = self.palette_items(&query);
                    let chosen = items.get(selected).cloned();
                    if let Some(item) = chosen {
                        return self.execute_palette_item(&item.id);
                    }
                    Vec::new()
                }
                _ => {
                    self.modal = Some(ModalState::CommandPalette { query, selected });
                    Vec::new()
                }
            },
            ModalState::FuzzyFiles {
                mut query,
                mut selected,
            } => match key.code {
                KeyCode::Esc => Vec::new(),
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
                KeyCode::Down => {
                    let count = fuzzy_filter_files(&self.files.entries, &query).len();
                    if count > 0 {
                        selected = (selected + 1).min(count - 1);
                    }
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
                KeyCode::Backspace => {
                    query.pop();
                    selected = 0;
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    selected = 0;
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
                KeyCode::Enter => {
                    let matches = fuzzy_filter_files(&self.files.entries, &query);
                    if let Some(rel) = matches.get(selected).cloned() {
                        self.active_mode = ViewMode::Files;
                        self.focus = FocusPane::Main;
                        self.files.open_file(&rel, 0);
                        self.files.focus_code = true;
                    }
                    Vec::new()
                }
                _ => {
                    self.modal = Some(ModalState::FuzzyFiles { query, selected });
                    Vec::new()
                }
            },
            ModalState::LiveGrep {
                mut query,
                mut hits,
                mut selected,
                mut executed,
            } => match key.code {
                KeyCode::Esc => Vec::new(),
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
                KeyCode::Down => {
                    if !hits.is_empty() {
                        selected = (selected + 1).min(hits.len() - 1);
                    }
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
                KeyCode::Backspace => {
                    query.pop();
                    executed = false;
                    hits.clear();
                    selected = 0;
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    executed = false;
                    hits.clear();
                    selected = 0;
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
                KeyCode::Enter => {
                    if !executed {
                        let ws = self.active_workspace_dir();
                        hits = grep_workspace(&ws, &query);
                        executed = true;
                        selected = 0;
                        self.modal = Some(ModalState::LiveGrep {
                            query,
                            hits,
                            selected,
                            executed,
                        });
                    } else if let Some(hit) = hits.get(selected).cloned() {
                        self.active_mode = ViewMode::Files;
                        self.focus = FocusPane::Main;
                        self.files
                            .open_file(&hit.rel_path, hit.line_num.saturating_sub(1));
                        self.files.focus_code = true;
                    }
                    Vec::new()
                }
                _ => {
                    self.modal = Some(ModalState::LiveGrep {
                        query,
                        hits,
                        selected,
                        executed,
                    });
                    Vec::new()
                }
            },
            ModalState::Handoff {
                task,
                expected_rev,
                mut state_idx,
                mut next_input,
                mut msg,
                mut active_field,
                mut error,
            } => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    match msg.normalized_single_line() {
                        Ok(text) => {
                            let state = if state_idx == 0 {
                                None
                            } else {
                                Some(HANDOFF_STATES[state_idx].to_string())
                            };
                            let next = if next_input.trim().is_empty() {
                                None
                            } else {
                                Some(next_input.trim().to_string())
                            };
                            let req = HandoffRequest {
                                task: task.clone(),
                                by: "user/orbit-tui".to_string(),
                                msg: text,
                                state,
                                stage: None,
                                next,
                                blocker: None,
                                expected: (!expected_rev.is_empty())
                                    .then_some(expected_rev.clone()),
                                op_id: None,
                                decisions: Vec::new(),
                                print_prompt: false,
                            };
                            self.modal = Some(ModalState::Handoff {
                                task,
                                expected_rev,
                                state_idx,
                                next_input,
                                msg,
                                active_field,
                                error: None,
                            });
                            return vec![AppAction::RunHandoff(req)];
                        }
                        Err(e) => error = Some(e),
                    }
                } else if key.code == KeyCode::Tab {
                    active_field = match active_field {
                        ComposerField::StateOrKind => ComposerField::Next,
                        ComposerField::Next => ComposerField::Message,
                        ComposerField::Message => ComposerField::StateOrKind,
                    };
                } else {
                    error = None;
                    match active_field {
                        ComposerField::StateOrKind => match key.code {
                            KeyCode::Left => {
                                state_idx =
                                    (state_idx + HANDOFF_STATES.len() - 1) % HANDOFF_STATES.len();
                            }
                            KeyCode::Right | KeyCode::Char(' ') => {
                                state_idx = (state_idx + 1) % HANDOFF_STATES.len();
                            }
                            _ => {}
                        },
                        ComposerField::Next => match key.code {
                            KeyCode::Backspace => {
                                next_input.pop();
                            }
                            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                                next_input.push(c);
                            }
                            _ => {}
                        },
                        ComposerField::Message => msg.handle_key(key),
                    }
                }
                self.modal = Some(ModalState::Handoff {
                    task,
                    expected_rev,
                    state_idx,
                    next_input,
                    msg,
                    active_field,
                    error,
                });
                Vec::new()
            }
            ModalState::Decide {
                task,
                expected_rev,
                mut kind_idx,
                mut msg,
                mut active_field,
                mut error,
            } => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    match msg.normalized_single_line() {
                        Ok(text) => {
                            let req = DecideRequest {
                                task: task.clone(),
                                by: "user/orbit-tui".to_string(),
                                msg: text,
                                kind: Some(DECIDE_KINDS[kind_idx].to_string()),
                                expected: (!expected_rev.is_empty())
                                    .then_some(expected_rev.clone()),
                                op_id: None,
                            };
                            self.modal = Some(ModalState::Decide {
                                task,
                                expected_rev,
                                kind_idx,
                                msg,
                                active_field,
                                error: None,
                            });
                            return vec![AppAction::RunDecide(req)];
                        }
                        Err(e) => error = Some(e),
                    }
                } else if key.code == KeyCode::Tab {
                    active_field = match active_field {
                        ComposerField::StateOrKind => ComposerField::Message,
                        _ => ComposerField::StateOrKind,
                    };
                } else {
                    error = None;
                    match active_field {
                        ComposerField::StateOrKind => {
                            if matches!(
                                key.code,
                                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
                            ) {
                                kind_idx = (kind_idx + 1) % DECIDE_KINDS.len();
                            }
                        }
                        _ => msg.handle_key(key),
                    }
                }
                self.modal = Some(ModalState::Decide {
                    task,
                    expected_rev,
                    kind_idx,
                    msg,
                    active_field,
                    error,
                });
                Vec::new()
            }
            ModalState::SetState {
                task,
                expected_rev,
                mut state_idx,
                mut next_input,
                mut msg,
                mut active_field,
                mut error,
            } => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
                    let chosen_state = SET_STATES[state_idx].to_string();
                    let note = match msg.normalized_single_line() {
                        Ok(t) => t,
                        Err(_) => format!("set state to {chosen_state} via orbit-tui"),
                    };
                    let next = if next_input.trim().is_empty() {
                        None
                    } else {
                        Some(next_input.trim().to_string())
                    };
                    let req = HandoffRequest {
                        task: task.clone(),
                        by: "user/orbit-tui".to_string(),
                        msg: note,
                        state: Some(chosen_state),
                        stage: None,
                        next,
                        blocker: None,
                        expected: (!expected_rev.is_empty()).then_some(expected_rev.clone()),
                        op_id: None,
                        decisions: Vec::new(),
                        print_prompt: false,
                    };
                    self.modal = Some(ModalState::SetState {
                        task,
                        expected_rev,
                        state_idx,
                        next_input,
                        msg,
                        active_field,
                        error: None,
                    });
                    return vec![AppAction::RunHandoff(req)];
                } else if key.code == KeyCode::Tab {
                    active_field = match active_field {
                        ComposerField::StateOrKind => ComposerField::Next,
                        ComposerField::Next => ComposerField::Message,
                        ComposerField::Message => ComposerField::StateOrKind,
                    };
                } else {
                    error = None;
                    match active_field {
                        ComposerField::StateOrKind => match key.code {
                            KeyCode::Left => {
                                state_idx = (state_idx + SET_STATES.len() - 1) % SET_STATES.len();
                            }
                            KeyCode::Right | KeyCode::Char(' ') => {
                                state_idx = (state_idx + 1) % SET_STATES.len();
                            }
                            _ => {}
                        },
                        ComposerField::Next => match key.code {
                            KeyCode::Backspace => {
                                next_input.pop();
                            }
                            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                                next_input.push(c);
                            }
                            _ => {}
                        },
                        ComposerField::Message => msg.handle_key(key),
                    }
                }
                self.modal = Some(ModalState::SetState {
                    task,
                    expected_rev,
                    state_idx,
                    next_input,
                    msg,
                    active_field,
                    error,
                });
                Vec::new()
            }
            ModalState::AnswerCard(mut cm) => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('d') {
                    let action = CardAnswerAction {
                        task_id: cm.task_id.clone(),
                        card_id: cm.card.id.clone(),
                        actor: "solo/orbit-tui".to_string(),
                        status: CardStatus::Dismissed,
                        value: Value::Null,
                        note: Some("dismissed via orbit-tui".to_string()),
                    };
                    self.modal = Some(ModalState::AnswerCard(cm));
                    return vec![AppAction::RunAnswerCard(action)];
                }

                let ctrl_s =
                    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s');

                match &cm.card.kind {
                    DecisionCardKind::Select { options, multi, .. } => {
                        let opt_len = options.len();
                        let is_multi = *multi;
                        if ctrl_s || key.code == KeyCode::Enter {
                            if is_multi {
                                if cm.multi_selected.is_empty() {
                                    if let Some(opt) = options.get(cm.selected_idx) {
                                        cm.multi_selected.push(opt.id.clone());
                                    } else {
                                        cm.error = Some("select at least one option".to_string());
                                        self.modal = Some(ModalState::AnswerCard(cm));
                                        return Vec::new();
                                    }
                                }
                                let val = Value::Array(
                                    cm.multi_selected
                                        .iter()
                                        .cloned()
                                        .map(Value::String)
                                        .collect(),
                                );
                                let action = CardAnswerAction {
                                    task_id: cm.task_id.clone(),
                                    card_id: cm.card.id.clone(),
                                    actor: "solo/orbit-tui".to_string(),
                                    status: CardStatus::Answered,
                                    value: val,
                                    note: None,
                                };
                                self.modal = Some(ModalState::AnswerCard(cm));
                                return vec![AppAction::RunAnswerCard(action)];
                            } else if let Some(opt) = options.get(cm.selected_idx) {
                                let action = CardAnswerAction {
                                    task_id: cm.task_id.clone(),
                                    card_id: cm.card.id.clone(),
                                    actor: "solo/orbit-tui".to_string(),
                                    status: CardStatus::Answered,
                                    value: Value::String(opt.id.clone()),
                                    note: None,
                                };
                                self.modal = Some(ModalState::AnswerCard(cm));
                                return vec![AppAction::RunAnswerCard(action)];
                            }
                        } else {
                            cm.error = None;
                            match key.code {
                                KeyCode::Char('j') | KeyCode::Down if opt_len > 0 => {
                                    cm.selected_idx = (cm.selected_idx + 1).min(opt_len - 1);
                                }
                                KeyCode::Char('k') | KeyCode::Up => {
                                    cm.selected_idx = cm.selected_idx.saturating_sub(1);
                                }
                                KeyCode::Char(' ') if is_multi => {
                                    if let Some(opt) = options.get(cm.selected_idx) {
                                        if let Some(pos) =
                                            cm.multi_selected.iter().position(|id| id == &opt.id)
                                        {
                                            cm.multi_selected.remove(pos);
                                        } else {
                                            cm.multi_selected.push(opt.id.clone());
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    DecisionCardKind::Confirm { .. } => {
                        if ctrl_s || key.code == KeyCode::Enter {
                            let action = CardAnswerAction {
                                task_id: cm.task_id.clone(),
                                card_id: cm.card.id.clone(),
                                actor: "solo/orbit-tui".to_string(),
                                status: CardStatus::Answered,
                                value: Value::Bool(cm.confirm_value),
                                note: None,
                            };
                            self.modal = Some(ModalState::AnswerCard(cm));
                            return vec![AppAction::RunAnswerCard(action)];
                        }
                        cm.error = None;
                        match key.code {
                            KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char(' ') => {
                                cm.confirm_value = !cm.confirm_value;
                            }
                            KeyCode::Char('y') | KeyCode::Char('Y') => cm.confirm_value = true,
                            KeyCode::Char('n') | KeyCode::Char('N') => cm.confirm_value = false,
                            _ => {}
                        }
                    }
                    DecisionCardKind::Input { max_len, .. } => {
                        let limit = *max_len;
                        if ctrl_s || key.code == KeyCode::Enter {
                            let len = cm.input_text.chars().count();
                            if let Some(max) = limit
                                && len > max
                            {
                                cm.error =
                                    Some(format!("input exceeds max_len {max} ({len}/{max})"));
                            } else {
                                let action = CardAnswerAction {
                                    task_id: cm.task_id.clone(),
                                    card_id: cm.card.id.clone(),
                                    actor: "solo/orbit-tui".to_string(),
                                    status: CardStatus::Answered,
                                    value: Value::String(cm.input_text.clone()),
                                    note: None,
                                };
                                self.modal = Some(ModalState::AnswerCard(cm));
                                return vec![AppAction::RunAnswerCard(action)];
                            }
                        } else {
                            cm.error = None;
                            match key.code {
                                KeyCode::Backspace => {
                                    cm.input_text.pop();
                                }
                                KeyCode::Char(c)
                                    if !key.modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    cm.input_text.push(c);
                                }
                                _ => {}
                            }
                        }
                    }
                    DecisionCardKind::Editor { .. } => {
                        if ctrl_s {
                            let action = CardAnswerAction {
                                task_id: cm.task_id.clone(),
                                card_id: cm.card.id.clone(),
                                actor: "solo/orbit-tui".to_string(),
                                status: CardStatus::Answered,
                                value: Value::String(cm.editor.lines.join("\n")),
                                note: None,
                            };
                            self.modal = Some(ModalState::AnswerCard(cm));
                            return vec![AppAction::RunAnswerCard(action)];
                        }
                        cm.error = None;
                        cm.editor.handle_key(key);
                    }
                }
                self.modal = Some(ModalState::AnswerCard(cm));
                Vec::new()
            }
            ModalState::ConfirmWake {
                task_id,
                roles,
                mut selected_idx,
                mut summary,
            } => {
                if key.code == KeyCode::Esc {
                    return Vec::new();
                }
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        selected_idx = selected_idx.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                        if !roles.is_empty() {
                            selected_idx = (selected_idx + 1) % roles.len();
                        }
                    }
                    KeyCode::Backspace => {
                        summary.pop();
                    }
                    KeyCode::Enter => {
                        let role = roles
                            .get(selected_idx)
                            .cloned()
                            .unwrap_or_else(|| "executor".to_string());
                        let msg = if summary.trim().is_empty() {
                            format!("wake {role} from orbit-tui")
                        } else {
                            summary.trim().to_string()
                        };
                        return vec![AppAction::RunWakeRole(WakeRoleAction {
                            task_id,
                            role,
                            summary: msg,
                        })];
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        summary.push(c);
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::ConfirmWake {
                    task_id,
                    roles,
                    selected_idx,
                    summary,
                });
                Vec::new()
            }
            ModalState::ConfirmUnbind {
                task_id,
                seats,
                mut selected_idx,
            } => {
                if key.code == KeyCode::Esc || key.code == KeyCode::Char('n') {
                    return Vec::new();
                }
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        selected_idx = selected_idx.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                        if !seats.is_empty() {
                            selected_idx = (selected_idx + 1) % seats.len();
                        }
                    }
                    KeyCode::Enter | KeyCode::Char('y') => {
                        if let Some(seat) = seats.get(selected_idx) {
                            return vec![AppAction::RunUnbindSeat(UnbindSeatAction {
                                task_id,
                                role: seat.role.clone(),
                                session_id: seat.session_id.clone(),
                            })];
                        }
                        return Vec::new();
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::ConfirmUnbind {
                    task_id,
                    seats,
                    selected_idx,
                });
                Vec::new()
            }
        }
    }

    pub fn trigger_toggle_mode(&mut self) -> Vec<AppAction> {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks toggling execution mode",
            );
            return Vec::new();
        }
        let Some(v5) = self.selected_v5_task.as_ref() else {
            self.set_toast(ToastLevel::Info, "Execution mode toggle requires a v5 task");
            return Vec::new();
        };
        let target_mode = match v5.execution_mode {
            ExecutionMode::Manual => ExecutionMode::AlwaysOn,
            ExecutionMode::AlwaysOn => ExecutionMode::Manual,
        };
        vec![AppAction::RunToggleMode(ToggleModeAction {
            task_id: v5.task_id.clone(),
            target_mode,
        })]
    }

    pub fn open_confirm_wake_modal(&mut self) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks waking role seats",
            );
            return;
        }
        let Some(v5) = self.selected_v5_task.as_ref() else {
            self.set_toast(ToastLevel::Info, "Confirm & Wake requires a v5 task");
            return;
        };
        let roles = vec![
            "executor".to_string(),
            "planner".to_string(),
            "reviewer".to_string(),
            "solo".to_string(),
        ];
        let inferred = v5
            .next
            .split_whitespace()
            .next()
            .and_then(|tok| tok.split('/').next())
            .map(str::to_ascii_lowercase);
        let selected_idx = inferred
            .as_deref()
            .and_then(|r| roles.iter().position(|x| x == r))
            .or_else(|| {
                self.selected_task_sessions
                    .first()
                    .and_then(|s| roles.iter().position(|x| x == &s.role))
            })
            .unwrap_or(0);
        self.modal = Some(ModalState::ConfirmWake {
            task_id: v5.task_id.clone(),
            roles,
            selected_idx,
            summary: format!("wake from orbit-tui on {}", v5.task_id),
        });
    }

    pub fn open_confirm_unbind_modal(&mut self) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks unbinding role seats",
            );
            return;
        }
        let Some(v5) = self.selected_v5_task.as_ref() else {
            self.set_toast(ToastLevel::Info, "Unbind seat requires a v5 task");
            return;
        };
        if self.selected_task_sessions.is_empty() {
            self.set_toast(ToastLevel::Info, "No bound role seats on this task");
            return;
        }
        self.modal = Some(ModalState::ConfirmUnbind {
            task_id: v5.task_id.clone(),
            seats: self.selected_task_sessions.clone(),
            selected_idx: 0,
        });
    }

    fn execute_palette_item(&mut self, id: &str) -> Vec<AppAction> {
        if let Some(tid) = id.strip_prefix("task:") {
            self.select_task(tid.to_string());
            return Vec::new();
        }
        match id {
            "act:handoff" => {
                self.open_handoff_modal();
                Vec::new()
            }
            "act:decide" => {
                self.open_decide_modal();
                Vec::new()
            }
            "act:state" => {
                self.open_set_state_modal();
                Vec::new()
            }
            "act:answer_card" => {
                self.open_answer_card_modal();
                Vec::new()
            }
            "act:copy" => self.trigger_copy_pickup(),
            "act:logs" => {
                self.logs.visible = !self.logs.visible;
                if self.logs.visible {
                    self.refresh_log_target();
                }
                Vec::new()
            }
            "act:editor" => self.trigger_open_editor(),
            "act:refresh" => vec![AppAction::FetchStatus],
            "act:help" => {
                self.modal = Some(ModalState::Help { scroll: 0 });
                Vec::new()
            }
            "act:quit" => {
                self.should_quit = true;
                vec![AppAction::Quit]
            }
            _ => Vec::new(),
        }
    }
}

fn modal_list_area(popup: Rect) -> Rect {
    let inner = inner_rect(popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(1)])
        .split(inner);
    chunks[1]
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

fn find_newest_log_file(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if matches!(ext, "log" | "txt" | "out" | "jsonl") {
                    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    if best.as_ref().is_none_or(|(b, _)| mtime > *b) {
                        best = Some((mtime, path));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

fn list_task_stage_files(task_dir: &Path) -> Vec<PathBuf> {
    let stages_dir = task_dir.join("stages");
    let Ok(entries) = fs::read_dir(&stages_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && !name.starts_with('.')
            && name.ends_with(".md")
            && path.is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn list_extra_task_md_files(task_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(task_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && !name.starts_with('.')
            && name.ends_with(".md")
            && !matches!(name, "state.md" | "records.md" | "README.md" | "history.md")
            && path.is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn list_task_custom_dirs(task_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(task_dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && !name.starts_with('.')
            && !matches!(name, "stages" | "runs" | "__pycache__")
            && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
        {
            dirs.push(name.to_string());
        }
    }
    dirs.sort_by(|a, b| match (a.as_str(), b.as_str()) {
        ("assets", x) if x != "assets" => std::cmp::Ordering::Less,
        (x, "assets") if x != "assets" => std::cmp::Ordering::Greater,
        _ => a.cmp(b),
    });
    dirs
}

fn list_task_subdir_entries(abs_dir: &Path) -> (Vec<String>, Vec<String>) {
    let Ok(entries) = fs::read_dir(abs_dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        if dirs.len() + files.len() >= 80 {
            break;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name == "__pycache__" {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            dirs.push(name.to_string());
        } else if meta.is_file() {
            files.push(name.to_string());
        }
    }
    dirs.sort();
    files.sort();
    (dirs, files)
}

fn read_doc_content_safe(path: &Path) -> String {
    const MAX_DOC_BYTES: u64 = 2 * 1024 * 1024;
    let Ok(meta) = fs::metadata(path) else {
        return format!(
            "# Missing file\n\n`{}` does not exist yet.\n",
            path.display()
        );
    };
    if meta.len() > MAX_DOC_BYTES {
        return format!(
            "# Large file\n\n`{}` ({:.1} MB) exceeds the 2 MB inline preview limit.\nPress `e` to open externally.\n",
            path.display(),
            meta.len() as f64 / (1024.0 * 1024.0)
        );
    }
    let Ok(bytes) = fs::read(path) else {
        return format!("# Unreadable file\n\nCannot read `{}`.\n", path.display());
    };
    let sample_len = bytes.len().min(4096);
    if bytes[..sample_len].contains(&0) {
        return format!(
            "# Binary asset\n\n`{}` ({} bytes) is a binary file.\n",
            path.display(),
            bytes.len()
        );
    }
    String::from_utf8(bytes).unwrap_or_else(|_| {
        format!(
            "# Non-UTF8 asset\n\n`{}` is not valid UTF-8.\n",
            path.display()
        )
    })
}

/// Deduplicate v5 Board `state.md` for unified overview display:
/// - Strips `## Active slices` and `## Pending decisions` (rendered natively above).
/// - Displays `## Handoffs` newest-first in the TUI overview so latest activity is immediately visible.
fn dedupe_v5_board_markdown(raw: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut section: Option<String> = None;
    let mut handoff_lines: Vec<String> = Vec::new();

    let flush_handoffs = |out: &mut Vec<String>, handoff_lines: &mut Vec<String>| {
        if !handoff_lines.is_empty() {
            for line in handoff_lines.iter().rev() {
                out.push(line.clone());
            }
            handoff_lines.clear();
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(h) = trimmed.strip_prefix("## ") {
            if section.as_deref() == Some("handoffs") {
                flush_handoffs(&mut out, &mut handoff_lines);
            }
            let key = h.trim().to_ascii_lowercase();
            if key == "active slices" || key == "pending decisions" {
                section = Some("skip".to_string());
                continue;
            }
            section = Some(key);
            out.push(line.to_string());
            continue;
        }
        match section.as_deref() {
            Some("skip") => continue,
            Some("handoffs") => {
                if trimmed.starts_with("- ") {
                    handoff_lines.push(line.to_string());
                } else if !trimmed.is_empty() {
                    out.push(line.to_string());
                }
            }
            _ => out.push(line.to_string()),
        }
    }
    if section.as_deref() == Some("handoffs") {
        flush_handoffs(&mut out, &mut handoff_lines);
    }
    out.join("\n")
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
