//! Pure layout geometry (`ShellLayout` + `UiLayout`), draggable split dividers,
//! and scrollbar hit-testing.
//!
//! Computes every pane, tab, chip, divider, and scrollbar [`Rect`] purely from
//! `(&AppState, Rect)` so rendering (`views::render`) and mouse dispatch
//! (`AppState::reduce(AppEvent::Mouse)`) share a single source of truth without
//! mutating state during render.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, BoardDocKind, ModalState, ViewMode};
use crate::symbols::SymbolSet;
use crate::views::diff::DiffScope;

/// Minimum sizes for a two-pane draggable split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitLimits {
    pub min_a: u16,
    pub min_b: u16,
}

/// Shared outer shell skeleton computed identically across all 4 tabs (`Board` / `Agents` /
/// `Files` / `Diff`) so switching tabs never shifts borders, sidebar width, header, or bars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShellLayout {
    pub top_bar: Rect,
    pub workspace: Rect,
    pub sidebar: Option<Rect>,
    pub gutter_x: Option<u16>,
    pub main: Rect,
    pub status_bar: Rect,
}

/// Default fixed sidebar width (`26–28` cols on standard terminals) shared by all 4 views.
pub fn shell_sidebar_default_width(workspace_w: u16) -> u16 {
    if workspace_w >= 86 {
        27
    } else if workspace_w >= 70 {
        26
    } else {
        20
    }
}

/// Compute the shared outer shell skeleton for any tab.
pub fn compute_shell_layout(area: Rect, show_sidebar: bool, divider: &Divider) -> ShellLayout {
    if area.width == 0 || area.height < 4 {
        return ShellLayout::default();
    }
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(2),
            Constraint::Length(1),
        ])
        .split(area);

    let top_bar = vertical[0];
    let raw_ws = vertical[1];
    let status_bar = vertical[2];

    // 1-cell horizontal outer margin around the workspace on standard widths.
    let workspace = if raw_ws.width >= 60 {
        Rect::new(
            raw_ws.x.saturating_add(1),
            raw_ws.y,
            raw_ws.width.saturating_sub(2),
            raw_ws.height,
        )
    } else {
        raw_ws
    };

    let gutter: u16 = 1;
    let can_split =
        show_sidebar && workspace.width >= RAIL_LIMITS.min_a + RAIL_LIMITS.min_b + gutter;
    let (sidebar, gutter_x, main) = if can_split {
        let default_w = shell_sidebar_default_width(workspace.width);
        let sidebar_w = divider.effective(
            workspace.width.saturating_sub(gutter),
            default_w,
            RAIL_LIMITS,
        );
        let horiz = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(sidebar_w),
                Constraint::Length(gutter),
                Constraint::Min(10),
            ])
            .split(workspace);
        (Some(horiz[0]), Some(horiz[1].x), horiz[2])
    } else {
        (None, None, workspace)
    };

    ShellLayout {
        top_bar,
        workspace,
        sidebar,
        gutter_x,
        main,
        status_bar,
    }
}

/// Pure draggable split divider storing the user's unclamped target size (`chosen`)
/// so shrinking and re-growing the terminal restores the user's chosen split.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Divider {
    chosen: Option<u16>,
    dragging: bool,
}

impl Divider {
    pub fn chosen(&self) -> Option<u16> {
        self.chosen
    }

    pub fn dragging(&self) -> bool {
        self.dragging
    }

    pub fn cancel_drag(&mut self) {
        self.dragging = false;
    }

    pub fn effective(&self, available: u16, default_a: u16, limits: SplitLimits) -> u16 {
        let req = self.chosen.unwrap_or(default_a);
        clamp_split_a(available, req, limits)
    }

    pub fn start_drag(&mut self, coord: u16, divider_coord: u16) -> bool {
        self.dragging = coord == divider_coord;
        self.dragging
    }

    pub fn drag_to(
        &mut self,
        coord: u16,
        origin: u16,
        available: u16,
        default_a: u16,
        limits: SplitLimits,
    ) -> bool {
        if !self.dragging {
            return false;
        }
        let req = coord.saturating_sub(origin);
        self.pin(req, available, default_a, limits)
    }

    pub fn end_drag(&mut self) {
        self.dragging = false;
    }

    pub fn move_by(
        &mut self,
        delta: i16,
        available: u16,
        default_a: u16,
        limits: SplitLimits,
    ) -> bool {
        let cur = self.effective(available, default_a, limits) as i32;
        let req = (cur + i32::from(delta)).clamp(0, i32::from(u16::MAX)) as u16;
        self.pin(req, available, default_a, limits)
    }

    fn pin(&mut self, requested: u16, available: u16, default_a: u16, limits: SplitLimits) -> bool {
        let prev = self.effective(available, default_a, limits);
        let next = clamp_split_a(available, requested, limits);
        self.chosen = Some(next);
        next != prev
    }
}

pub fn clamp_split_a(available: u16, requested: u16, limits: SplitLimits) -> u16 {
    let ceiling = available.saturating_sub(limits.min_b);
    requested.min(ceiling).max(limits.min_a).min(available)
}

/// Scrollbar track rect plus 1-column left grab slop so edge clicks never miss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollbarHit {
    pub track: Rect,
    pub grab_zone: Rect,
}

impl ScrollbarHit {
    pub fn from_inner(inner: Rect) -> Option<Self> {
        if inner.width < 2 || inner.height == 0 {
            return None;
        }
        let track = Rect::new(inner.right().saturating_sub(1), inner.y, 1, inner.height);
        let grab_x = track.x.saturating_sub(1);
        let grab_zone = Rect::new(grab_x, track.y, (track.x - grab_x) + 1, track.height);
        Some(Self { track, grab_zone })
    }

    pub fn contains(&self, col: u16, row: u16) -> bool {
        rect_contains(self.grab_zone, col, row)
    }
}

/// Map a vertical click coordinate on `track` back to a 0-based scroll offset.
pub fn scrollbar_click_to_offset(
    row: u16,
    track: Rect,
    total_lines: usize,
    viewport_lines: usize,
) -> usize {
    if track.height == 0 || total_lines <= viewport_lines {
        return 0;
    }
    let max_offset = total_lines.saturating_sub(viewport_lines);
    let rel = row.saturating_sub(track.y);
    if rel == 0 {
        return 0;
    }
    let denom = track.height.saturating_sub(1) as usize;
    if denom == 0 || rel >= track.height.saturating_sub(1) {
        return max_offset;
    }
    (rel as usize * max_offset) / denom
}

pub fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x && col < r.right() && row >= r.y && row < r.bottom()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripChipAction {
    ToggleMode,
    WakeRole,
    UnbindSeat,
    AnswerCard,
}

#[derive(Debug, Clone, Default)]
pub struct UiLayout {
    pub area: Rect,
    pub bordered: bool,
    pub shell: ShellLayout,
    pub top_bar: Rect,
    pub top_bar_left: Rect,
    pub top_bar_right: Rect,
    pub top_bar_mode_gap: u16,
    pub task_tabs: Vec<(Rect, String)>,
    pub mode_pills: Vec<(Rect, ViewMode)>,
    pub rail_area: Option<Rect>,
    pub rail_inner: Option<Rect>,
    pub rail_divider_x: Option<u16>,
    pub rail_scrollbar: Option<ScrollbarHit>,
    pub right_area: Rect,
    pub main_area: Rect,
    pub main_inner: Rect,
    pub doc_tab_bar: Option<Rect>,
    pub doc_tabs: Vec<(Rect, usize)>,
    pub board_goal_card: Option<Rect>,
    pub seats_strip: Option<Rect>,
    pub board_seat_rows: Vec<(Rect, String)>,
    pub cards_strip: Option<Rect>,
    pub slices_strip: Option<Rect>,
    pub strip_chips: Vec<(Rect, StripChipAction)>,
    pub board_body: Rect,
    pub board_body_card: Option<Rect>,
    pub board_scrollbar: Option<ScrollbarHit>,
    pub files_tree_area: Option<Rect>,
    pub files_code_area: Option<Rect>,
    pub files_tree_scrollbar: Option<ScrollbarHit>,
    pub files_code_scrollbar: Option<ScrollbarHit>,
    pub diff_scope_bar: Option<Rect>,
    pub diff_scope_tabs: Vec<(Rect, DiffScope)>,
    pub diff_mode_badge: Option<Rect>,
    pub diff_files_area: Option<Rect>,
    pub diff_files_scrollbar: Option<ScrollbarHit>,
    pub diff_area: Option<Rect>,
    pub diff_scrollbar: Option<ScrollbarHit>,
    pub live_roles_area: Option<Rect>,
    pub live_roles_rows: Vec<(Rect, String)>,
    pub live_nav_rows: Vec<(Rect, crate::views::live::LiveNavTarget)>,
    pub live_transcript_area: Option<Rect>,
    pub live_transcript_scrollbar: Option<ScrollbarHit>,
    pub live_mode_badge: Option<Rect>,
    pub live_new_badge: Option<Rect>,
    pub logs_area: Option<Rect>,
    pub logs_divider_y: Option<u16>,
    pub logs_scrollbar: Option<ScrollbarHit>,
    pub status_bar: Rect,
    pub status_daemon_chip: Option<Rect>,
    pub status_termd_chip: Option<Rect>,
    pub status_mode_chip: Option<Rect>,
    pub status_mouse_chip: Option<Rect>,
    pub status_theme_chip: Option<Rect>,
    pub modal_popup: Option<Rect>,
    pub modal_close: Option<Rect>,
}

pub const RAIL_LIMITS: SplitLimits = SplitLimits {
    min_a: 18,
    min_b: 28,
};

pub const LOGS_LIMITS: SplitLimits = SplitLimits { min_a: 8, min_b: 5 };

/// Compute the complete layout geometry for `state` inside `area`.
pub fn compute_layout(state: &AppState, area: Rect) -> UiLayout {
    let bordered = state.use_borders();
    let mut ui = UiLayout {
        area,
        bordered,
        ..UiLayout::default()
    };
    if area.width == 0 || area.height < 4 {
        return ui;
    }

    let show_sidebar = match state.active_mode {
        ViewMode::Board => state.rail_visible,
        ViewMode::Live => state.live.sidebar_visible,
        ViewMode::Files => state.rail_visible,
        ViewMode::Diff => state.diff.sidebar_visible,
    };
    let shell = compute_shell_layout(area, show_sidebar, &state.rail_divider);
    ui.shell = shell;
    ui.top_bar = shell.top_bar;
    ui.status_bar = shell.status_bar;
    ui.rail_divider_x = shell.gutter_x;
    ui.right_area = shell.main;

    let sym = SymbolSet::for_ascii(state.ascii);

    // Reserve top-bar capsule tabs on the right FIRST (` Board  Agents  Files  Diff `)
    // so they never clip or collide with the left breadcrumb (`◈ orbit / [● task] stage`).
    let live_base = state.lang.tab_live();
    let live_label = if state.live.has_running_role() {
        format!("{live_base} {}", sym.dot_on)
    } else {
        live_base.to_string()
    };
    let modes: [(ViewMode, String); 4] = [
        (ViewMode::Board, format!(" {} ", state.lang.tab_board())),
        (ViewMode::Live, format!(" {live_label} ")),
        (ViewMode::Files, format!(" {} ", state.lang.tab_files())),
        (ViewMode::Diff, format!(" {} ", state.lang.tab_diff())),
    ];
    let gap: u16 = 1;
    ui.top_bar_mode_gap = gap;
    let total_modes_w: u16 = modes
        .iter()
        .map(|(_, l)| UnicodeWidthStr::width(l.as_str()) as u16)
        .sum::<u16>()
        .saturating_add(gap * (modes.len() as u16 - 1))
        .saturating_add(1);
    let right_w = total_modes_w.min(ui.top_bar.width);
    let right_x = ui.top_bar.right().saturating_sub(right_w);
    ui.top_bar_right = Rect::new(right_x, ui.top_bar.y, right_w, 1);

    let mut px = right_x;
    for (mode, label) in &modes {
        let w = UnicodeWidthStr::width(label.as_str()) as u16;
        if px < ui.top_bar.right() {
            ui.mode_pills.push((
                Rect::new(px, ui.top_bar.y, w.min(ui.top_bar.right() - px), 1),
                *mode,
            ));
        }
        px = px.saturating_add(w).saturating_add(gap);
    }

    // Disjoint left zone strictly ends at least 2 columns left of `top_bar_right`,
    // displaying `◈ orbit / [● <current_task_id>] <stage>`.
    let left_w = right_x
        .saturating_sub(ui.top_bar.x)
        .saturating_sub(if right_w > 0 { 2 } else { 0 });
    ui.top_bar_left = Rect::new(ui.top_bar.x, ui.top_bar.y, left_w, 1);

    let focused_tid = state
        .selected_task
        .as_deref()
        .or_else(|| state.open_tabs.first().map(String::as_str));
    if let Some(tid) = focused_tid
        && left_w >= 6
    {
        // Brand prefix: " ◈ orbit / " = 11 cols (or " * orbit / " = 11 cols)
        let prefix_w = UnicodeWidthStr::width(sym.brand) as u16 + 10;
        let start_x = ui.top_bar_left.x.saturating_add(prefix_w.min(left_w));
        let avail_w = ui.top_bar_left.right().saturating_sub(start_x);
        let pill_w = (UnicodeWidthStr::width(tid) as u16)
            .saturating_add(6)
            .min(avail_w);
        if pill_w > 0 {
            ui.task_tabs
                .push((Rect::new(start_x, ui.top_bar.y, pill_w, 1), tid.to_string()));
        }
    }

    // Right area vertical split: main view + optional bottom logs pane
    let v_gutter: u16 = 1;
    if state.logs.visible
        && ui.right_area.height >= LOGS_LIMITS.min_a + LOGS_LIMITS.min_b + v_gutter
    {
        let avail_h = ui.right_area.height.saturating_sub(v_gutter);
        let default_main_h = (avail_h * 70) / 100;
        let main_h = state
            .logs_divider
            .effective(avail_h, default_main_h, LOGS_LIMITS);
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(main_h),
                Constraint::Length(v_gutter),
                Constraint::Min(1),
            ])
            .split(ui.right_area);
        ui.main_area = split[0];
        ui.logs_divider_y = Some(split[1].y);
        ui.logs_area = Some(split[2]);
        ui.logs_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[2], bordered));
    } else {
        ui.main_area = ui.right_area;
    }

    ui.main_inner = pane_inner_rect(ui.main_area, bordered);

    match state.active_mode {
        ViewMode::Board => {
            ui.rail_area = shell.sidebar;
            ui.rail_inner = shell.sidebar.map(|r| sidebar_body_rect(r, bordered));
            ui.rail_scrollbar = ui.rail_inner.and_then(ScrollbarHit::from_inner);
            compute_board_sublayout(state, &mut ui);
        }
        ViewMode::Files => compute_files_sublayout(state, &mut ui),
        ViewMode::Diff => compute_diff_sublayout(state, &mut ui),
        ViewMode::Live => compute_live_sublayout(state, &mut ui),
    }

    // Populate clickable status bar chips (left: orbitd · termd · auto-wake; right: mouse · theme)
    compute_status_bar_chips(state, &mut ui);

    // Modal popup chrome rect (if active)
    if let Some(ref modal) = state.modal {
        let (mw, mh) = modal_preferred_dims(modal);
        let popup = centered_rect(mw, mh, area);
        ui.modal_popup = Some(popup);
        if popup.width >= 5 && popup.height >= 2 {
            ui.modal_close = Some(Rect::new(popup.right().saturating_sub(4), popup.y, 3, 1));
        }
    }

    ui
}

/// Shared label for the permanent project-level `orbitd` chip in the bottom status bar.
pub fn daemon_status_chip_label(state: &AppState) -> String {
    let sym = SymbolSet::for_ascii(state.ascii);
    if state.live_runtime.daemon_running {
        format!("{} orbitd", sym.running)
    } else if state.live_runtime.daemon_pid.is_some() {
        format!("{} orbitd stale", sym.blocked)
    } else {
        format!("{} orbitd off", sym.dot_off)
    }
}

/// Shared label for the constant `termd` chip in the bottom status bar (`● termd` / `○ termd`).
pub fn termd_status_chip_label(state: &AppState) -> Option<String> {
    if !state.should_show_termd_chip() {
        return None;
    }
    let sym = SymbolSet::for_ascii(state.ascii);
    if state.termd_connected {
        Some(format!("{} termd", sym.running))
    } else {
        Some(format!("{} termd", sym.dot_off))
    }
}

/// Shared label for the focused task's execution mode chip (`auto-wake X/Y` or `manual`)
/// rendered right next to `termd` in the bottom status bar.
pub fn mode_status_chip_label(state: &AppState, compact: bool) -> Option<String> {
    let v5 = state.selected_v5_task.as_ref()?;
    let sym = SymbolSet::for_ascii(state.ascii);
    match v5.execution_mode {
        orbit_core::v5::schema::ExecutionMode::Manual => Some("manual".to_string()),
        orbit_core::v5::schema::ExecutionMode::AlwaysOn => {
            let at_limit = v5.hop_count >= v5.max_hops;
            if compact {
                if at_limit {
                    Some(format!("{} auto-wake", sym.blocked))
                } else {
                    Some("auto-wake".to_string())
                }
            } else if at_limit {
                Some(format!(
                    "{} auto-wake {}/{} (limit)",
                    sym.blocked, v5.hop_count, v5.max_hops
                ))
            } else {
                Some(format!("auto-wake {}/{}", v5.hop_count, v5.max_hops))
            }
        }
    }
}

fn compute_status_bar_chips(state: &AppState, ui: &mut UiLayout) {
    let sep = if state.ascii { " | " } else { " · " };
    let sep_w = UnicodeWidthStr::width(sep) as u16;
    let compact_bar = ui.status_bar.width < 64;
    if ui.status_bar.width >= 20 {
        let daemon_lbl = daemon_status_chip_label(state);
        let daemon_w = UnicodeWidthStr::width(daemon_lbl.as_str()) as u16;
        let daemon_x = ui.status_bar.x.saturating_add(1);
        if daemon_x.saturating_add(daemon_w) <= ui.status_bar.right() {
            let daemon_rect = Rect::new(daemon_x, ui.status_bar.y, daemon_w, 1);
            ui.status_daemon_chip = Some(daemon_rect);
            let mut prev_right = daemon_rect.right();
            if let Some(termd_lbl) = termd_status_chip_label(state) {
                let termd_w = UnicodeWidthStr::width(termd_lbl.as_str()) as u16;
                let termd_x = prev_right.saturating_add(sep_w);
                if termd_x.saturating_add(termd_w) <= ui.status_bar.right() {
                    let termd_rect = Rect::new(termd_x, ui.status_bar.y, termd_w, 1);
                    ui.status_termd_chip = Some(termd_rect);
                    prev_right = termd_rect.right();
                }
            }
            if let Some(mode_lbl) = mode_status_chip_label(state, compact_bar) {
                let mode_w = UnicodeWidthStr::width(mode_lbl.as_str()) as u16;
                let mode_x = prev_right.saturating_add(sep_w);
                if mode_x.saturating_add(mode_w) <= ui.status_bar.right() {
                    ui.status_mode_chip = Some(Rect::new(mode_x, ui.status_bar.y, mode_w, 1));
                }
            }
        }
    }
    if state.active_mode != ViewMode::Board || ui.status_bar.width < 52 {
        return;
    }
    let mouse_chip = if state.mouse_capture {
        "m mouse:on"
    } else {
        "m mouse:off"
    };
    let theme_chip = format!("T {}", state.theme.kind.as_str());
    let tail = format!("{sep}? help ");

    let tail_w = UnicodeWidthStr::width(tail.as_str()) as u16;
    let theme_w = UnicodeWidthStr::width(theme_chip.as_str()) as u16;
    let mouse_w = UnicodeWidthStr::width(mouse_chip) as u16;

    let total_needed = mouse_w + sep_w + theme_w + tail_w;
    if total_needed + 20 > ui.status_bar.width {
        return;
    }
    let theme_x = ui.status_bar.right().saturating_sub(tail_w + theme_w);
    let mouse_x = theme_x.saturating_sub(sep_w + mouse_w);
    let left_edge = ui
        .status_mode_chip
        .or(ui.status_termd_chip)
        .or(ui.status_daemon_chip)
        .map(|r| r.right())
        .unwrap_or(ui.status_bar.x);
    if mouse_x <= left_edge.saturating_add(4) {
        return;
    }
    ui.status_mouse_chip = Some(Rect::new(mouse_x, ui.status_bar.y, mouse_w, 1));
    ui.status_theme_chip = Some(Rect::new(theme_x, ui.status_bar.y, theme_w, 1));
}

fn compute_board_sublayout(state: &AppState, ui: &mut UiLayout) {
    let body = main_body_rect(ui.main_area, ui.bordered);
    if body.width == 0 || body.height == 0 {
        ui.board_body = body;
        return;
    }

    let viewing_state = matches!(state.active_doc, BoardDocKind::State);
    let pending_cards_count = state
        .selected_v5_task
        .as_ref()
        .map(|v5| crate::v5_adapter::board_pending_cards(v5).len())
        .unwrap_or(0);
    let use_cards = viewing_state && state.selected_v5_task.is_some() && body.height >= 12;

    if !use_cards {
        // Non-state docs (`stages/*.md`, `README.md`, `history.md`) or compact height.
        if pending_cards_count > 0 && body.height >= 6 {
            let card_h = (2 + pending_cards_count.min(3) as u16).min(body.height.saturating_sub(3));
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(card_h), Constraint::Min(3)])
                .split(body);
            let r = chunks[0];
            ui.cards_strip = Some(r);
            let btn_w = 14u16.min(r.width);
            ui.strip_chips.push((
                Rect::new(r.right().saturating_sub(btn_w), r.y, btn_w, 1),
                StripChipAction::AnswerCard,
            ));
            ui.board_body = chunks[1];
        } else {
            ui.board_body = body;
        }
        ui.board_scrollbar = ScrollbarHit::from_inner(ui.board_body);
        return;
    }

    // Card-based Board dashboard (vertical `surface_1` rounded cards on `surface_0` canvas
    // separated by clean 1-row gaps so borders never collide):
    // 1. Optional Pending Approvals card (ONLY shown when pending decision cards exist;
    //    `Goal`, `Stage`, and `Next` already live in `state.md` below so no redundant Goal card)
    // 2. Team Seats (clickable to jump straight into Agents terminal)
    // 3. Optional compact Active Slices strip + Recent Coordination & State body
    let padded = if body.width >= 20 {
        Rect::new(
            body.x.saturating_add(1),
            body.y,
            body.width.saturating_sub(2),
            body.height,
        )
    } else {
        body
    };

    let has_pending = pending_cards_count > 0;
    let pending_h: u16 = if has_pending {
        (2 + pending_cards_count.min(4) as u16).min(7)
    } else {
        0
    };
    let has_roster = state.selected_v5_task.as_ref().is_some_and(|v5| {
        !v5.seats.is_empty()
            || !state.selected_task_sessions.is_empty()
            || v5.execution_mode == orbit_core::v5::schema::ExecutionMode::AlwaysOn
    });
    let roles = state.displayed_roster_roles();
    let max_seats = if padded.height >= 24 { 8 } else { 5 };
    let seats_rows = roles.len().clamp(1, max_seats) as u16;
    let deferred_extra = u16::from(!state.live_runtime.deferred_wakes.is_empty());
    let seats_h: u16 = if has_roster {
        2 + seats_rows + deferred_extra
    } else {
        0
    };

    let visible_slices = state.visible_board_slices_count();
    let card_gap: u16 = u16::from(padded.height >= 18);
    let fixed_gaps = card_gap * (u16::from(has_pending) + u16::from(has_roster));
    let has_slices = state
        .selected_v5_task
        .as_ref()
        .is_some_and(|v5| !v5.slices.is_empty())
        && padded.height >= pending_h + seats_h + fixed_gaps + 8;
    let slices_h: u16 = if has_slices {
        2 + visible_slices.clamp(1, 3) as u16
    } else {
        0
    };

    let mut constraints: Vec<Constraint> = Vec::new();
    let mut pending_slot = None;
    let mut seats_slot = None;
    let mut slices_slot = None;

    if has_pending {
        pending_slot = Some(constraints.len());
        constraints.push(Constraint::Length(pending_h));
    }
    if has_roster {
        if !constraints.is_empty() && card_gap > 0 {
            constraints.push(Constraint::Length(card_gap));
        }
        seats_slot = Some(constraints.len());
        constraints.push(Constraint::Length(seats_h));
    }
    if has_slices {
        if !constraints.is_empty() && card_gap > 0 {
            constraints.push(Constraint::Length(card_gap));
        }
        slices_slot = Some(constraints.len());
        constraints.push(Constraint::Length(slices_h));
    }
    if !constraints.is_empty() && card_gap > 0 {
        constraints.push(Constraint::Length(card_gap));
    }
    let coord_slot = constraints.len();
    constraints.push(Constraint::Min(4));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(padded);

    if let Some(p_idx) = pending_slot {
        let pending_rect = chunks[p_idx];
        ui.board_goal_card = Some(pending_rect);
        ui.cards_strip = Some(pending_rect);
        let btn_w = 14u16.min(pending_rect.width);
        ui.strip_chips.push((
            Rect::new(
                pending_rect.right().saturating_sub(btn_w),
                pending_rect.y,
                btn_w,
                1,
            ),
            StripChipAction::AnswerCard,
        ));
    }

    if let Some(s_idx) = seats_slot {
        let seats_rect = chunks[s_idx];
        ui.seats_strip = Some(seats_rect);
        let seats_inner = inner_rect(seats_rect);
        for (i, role) in roles.iter().enumerate() {
            let y = seats_inner.y.saturating_add(i as u16);
            if y < seats_inner.bottom() {
                ui.board_seat_rows.push((
                    Rect::new(seats_inner.x, y, seats_inner.width, 1),
                    role.to_string(),
                ));
            }
        }
    }

    if let Some(sl_idx) = slices_slot {
        ui.slices_strip = Some(chunks[sl_idx]);
    }

    let coord_card = chunks[coord_slot];
    ui.board_body_card = Some(coord_card);
    let coord_inner = inner_rect(coord_card);
    ui.board_body = if coord_inner.width >= 20 {
        Rect::new(
            coord_inner.x.saturating_add(1),
            coord_inner.y,
            coord_inner.width.saturating_sub(2),
            coord_inner.height,
        )
    } else {
        coord_inner
    };
    ui.board_scrollbar = ScrollbarHit::from_inner(ui.board_body);
}

pub fn diff_sidebar_default_width(area_width: u16) -> u16 {
    shell_sidebar_default_width(area_width)
}

fn compute_diff_sublayout(state: &AppState, ui: &mut UiLayout) {
    let bordered = ui.bordered;
    ui.diff_scope_bar = None;
    ui.diff_files_area = ui.shell.sidebar;
    ui.diff_area = Some(ui.main_area);
    ui.diff_files_scrollbar = ui
        .diff_files_area
        .and_then(|r| ScrollbarHit::from_inner(sidebar_body_rect(r, bordered)));
    ui.diff_scrollbar = ScrollbarHit::from_inner(main_body_rect(ui.main_area, bordered));

    // Clickable diff condition pills on the right of Diff's unified 1-line main header:
    // shows all 6 scopes (`Unstaged`, `Staged`, `HEAD`, `Unpushed`, `Branch`, `History`)
    // whenever horizontal budget allows, falling back to compact 6-pill labels or a single
    // cycling badge on narrow panes — keeping zero vertical jump across all 4 tabs.
    let main_inner = pane_inner_rect(ui.main_area, bordered);
    if main_inner.height > 0 && main_inner.width >= 16 {
        let branch_range = state.diff.branch_range_label();
        let pills = diff_header_scope_pills(
            main_inner.width,
            state.diff.scope,
            branch_range.as_deref(),
            state.ascii,
        );
        let total_w: u16 = pills
            .iter()
            .map(|(_, lbl)| UnicodeWidthStr::width(lbl.as_str()) as u16 + 2)
            .sum::<u16>()
            .saturating_add(1);
        if total_w <= main_inner.width {
            let mut x = main_inner.right().saturating_sub(total_w);
            ui.diff_mode_badge = Some(Rect::new(x, main_inner.y, total_w.saturating_sub(1), 1));
            for (scope, lbl) in pills {
                let w = UnicodeWidthStr::width(lbl.as_str()) as u16 + 2;
                let rect = Rect::new(x, main_inner.y, w, 1);
                ui.diff_scope_tabs.push((rect, scope));
                x = x.saturating_add(w);
            }
        }
    }
}

/// Ordered clickable diff condition pills rendered right-aligned inside Diff's 1-line header.
/// Returns `(target_scope_on_click, label)` pairs shared identically between `layout.rs` and `views/diff.rs`.
pub fn diff_header_scope_pills(
    header_w: u16,
    active: DiffScope,
    branch_range: Option<&str>,
    ascii: bool,
) -> Vec<(DiffScope, String)> {
    if header_w >= 76 {
        vec![
            (DiffScope::Unstaged, "Unstaged".to_string()),
            (DiffScope::Staged, "Staged".to_string()),
            (DiffScope::Head, "HEAD".to_string()),
            (DiffScope::Unpushed, "Unpushed".to_string()),
            (DiffScope::Branch, "Branch".to_string()),
            (DiffScope::History, "History".to_string()),
        ]
    } else if header_w >= 50 {
        vec![
            (DiffScope::Unstaged, "Work".to_string()),
            (DiffScope::Staged, "Stg".to_string()),
            (DiffScope::Head, "HEAD".to_string()),
            (DiffScope::Unpushed, "Unp".to_string()),
            (DiffScope::Branch, "Br".to_string()),
            (DiffScope::History, "Hist".to_string()),
        ]
    } else {
        // Reserve 2 padding spaces around the pill + 1 trailing space so `total_w <= header_w` always holds.
        let max_lbl_w = (header_w as usize).saturating_sub(3).max(1);
        let raw_lbl = if active == DiffScope::Branch
            && let Some(range) = branch_range
        {
            if max_lbl_w >= 8 {
                let range_budget = max_lbl_w.saturating_sub(4).min(24);
                format!(
                    "[m] {}",
                    crate::views::truncate_display(range, range_budget, ascii)
                )
            } else {
                "[m] Br".to_string()
            }
        } else {
            diff_header_scope_badge(active).to_string()
        };
        let lbl = crate::views::truncate_display(&raw_lbl, max_lbl_w, ascii);
        vec![(active.next(), lbl)]
    }
}

pub fn diff_header_scope_badge(scope: DiffScope) -> &'static str {
    match scope {
        DiffScope::Unstaged => "[m] WORKING TREE",
        DiffScope::Staged => "[m] STAGED",
        DiffScope::Head => "[m] LOCAL HEAD",
        DiffScope::Unpushed => "[m] UNPUSHED",
        DiffScope::Branch => "[m] main...HEAD",
        DiffScope::History => "[m] HISTORY",
    }
}

fn compute_files_sublayout(_state: &AppState, ui: &mut UiLayout) {
    let bordered = ui.bordered;
    ui.files_tree_area = ui.shell.sidebar;
    ui.files_code_area = Some(ui.main_area);
    ui.files_tree_scrollbar = ui
        .files_tree_area
        .and_then(|r| ScrollbarHit::from_inner(sidebar_body_rect(r, bordered)));
    ui.files_code_scrollbar = ScrollbarHit::from_inner(main_body_rect(ui.main_area, bordered));
}

fn compute_live_sublayout(state: &AppState, ui: &mut UiLayout) {
    let bordered = ui.bordered;
    ui.live_roles_area = ui.shell.sidebar;
    ui.live_transcript_area = Some(ui.main_area);

    if let Some(roles_area) = ui.live_roles_area {
        let inner = sidebar_body_rect(roles_area, bordered);
        let nav_rows = state.live.build_nav_rows();
        let vp = inner.height as usize;
        let start = state.live.effective_nav_scroll(nav_rows.len(), vp);
        for (i, nav) in nav_rows.iter().skip(start).take(vp).enumerate() {
            let ry = inner.y.saturating_add(i as u16);
            if ry >= inner.bottom() {
                break;
            }
            let rect = Rect::new(inner.x, ry, inner.width, 1);
            if matches!(nav.target, crate::views::live::LiveNavTarget::Spacer) {
                continue;
            }
            if let crate::views::live::LiveNavTarget::Seat { role, .. } = &nav.target {
                ui.live_roles_rows.push((rect, role.clone()));
            }
            ui.live_nav_rows.push((rect, nav.target.clone()));
        }
    }

    if let Some(tr_area) = ui.live_transcript_area {
        let inner = pane_inner_rect(tr_area, bordered);
        let search_open =
            state.search.open && state.search.pane == Some(crate::app::SearchPane::Live);
        let areas = crate::views::live::split_transcript_inner(inner, search_open);
        ui.live_transcript_scrollbar = ScrollbarHit::from_inner(areas.body);
        if areas.header_line1.height > 0 && areas.header_line1.width >= 10 {
            let pill_w = 18u16.min(areas.header_line1.width);
            ui.live_mode_badge = Some(Rect::new(
                areas.header_line1.right().saturating_sub(pill_w),
                areas.header_line1.y,
                pill_w,
                1,
            ));
            if state.live.new_while_paused > 0 && areas.header_line1.width >= 30 {
                let new_w = 10u16;
                ui.live_new_badge = Some(Rect::new(
                    areas
                        .header_line1
                        .right()
                        .saturating_sub(pill_w + new_w + 1),
                    areas.header_line1.y,
                    new_w,
                    1,
                ));
            }
        }
    }
}

/// Content area inside a pane (border inset when bordered; 1-col left stripe inset when borderless).
pub fn pane_inner_rect(r: Rect, bordered: bool) -> Rect {
    if bordered {
        inner_rect(r)
    } else {
        Rect::new(
            r.x.saturating_add(1),
            r.y,
            r.width.saturating_sub(1),
            r.height,
        )
    }
}

/// Content area inside a sidebar pane below its unified 1-line header bar.
pub fn sidebar_body_rect(area: Rect, bordered: bool) -> Rect {
    let inner = pane_inner_rect(area, bordered);
    if inner.height <= 1 {
        return inner;
    }
    Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height - 1,
    )
}

/// Content area inside a right main pane below its unified 1-line header bar.
pub fn main_body_rect(area: Rect, bordered: bool) -> Rect {
    let inner = pane_inner_rect(area, bordered);
    if inner.height <= 1 {
        return inner;
    }
    Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height - 1,
    )
}

pub fn inner_rect(r: Rect) -> Rect {
    Rect::new(
        r.x.saturating_add(1),
        r.y.saturating_add(1),
        r.width.saturating_sub(2),
        r.height.saturating_sub(2),
    )
}

pub fn centered_rect(max_w: u16, max_h: u16, area: Rect) -> Rect {
    let w = max_w
        .min(area.width.saturating_sub(2))
        .max(20.min(area.width));
    let h = max_h
        .min(area.height.saturating_sub(2))
        .max(6.min(area.height));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

pub fn modal_preferred_dims(modal: &ModalState) -> (u16, u16) {
    match modal {
        ModalState::Handoff { .. } | ModalState::SetState { .. } => (74, 15),
        ModalState::Decide { .. } => (74, 14),
        ModalState::ConfirmRelease { .. } => (64, 11),
        ModalState::CommandPalette { .. } => (64, 16),
        ModalState::FuzzyFiles { .. } => (72, 18),
        ModalState::LiveGrep { .. } => (80, 20),
        ModalState::Help { .. } => (76, 30),
        ModalState::AnswerCard(_) => (76, 18),
        ModalState::ConfirmWake { roles, .. } => (68, (roles.len() as u16 + 8).clamp(11, 22)),
        ModalState::ConfirmUnbind { seats, .. } => (78, (seats.len() as u16 + 8).clamp(12, 20)),
        ModalState::WorkspaceInit { .. } => (68, 13),
        ModalState::CreateTask { .. } => (74, 15),
        ModalState::DaemonHealthCheck {
            orbitd_running,
            termd_running,
            offer_termd,
            ..
        } => {
            if !*orbitd_running && *offer_termd && !*termd_running {
                (68, 14)
            } else {
                (68, 13)
            }
        }
        ModalState::SpawnAgent { .. } => (76, 19),
        ModalState::SeatDetail { .. } => (72, 20),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divider_remembers_chosen_size_across_shrink_and_regrow() {
        let mut div = Divider::default();
        let limits = SplitLimits {
            min_a: 18,
            min_b: 28,
        };
        assert!(div.start_drag(26, 26));
        assert!(div.drag_to(34, 0, 100, 26, limits));
        assert_eq!(div.chosen(), Some(34));
        assert_eq!(div.effective(50, 26, limits), 22);
        assert_eq!(div.effective(100, 26, limits), 34);
        div.end_drag();
        assert!(!div.dragging());
    }

    #[test]
    fn scrollbar_click_maps_top_middle_and_bottom() {
        let track = Rect::new(79, 5, 1, 11);
        assert_eq!(scrollbar_click_to_offset(5, track, 110, 10), 0);
        assert_eq!(scrollbar_click_to_offset(10, track, 110, 10), 50);
        assert_eq!(scrollbar_click_to_offset(15, track, 110, 10), 100);
    }
}
