//! Pure layout geometry, draggable split dividers, and scrollbar hit-testing.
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
    pub seats_strip: Option<Rect>,
    pub board_seat_rows: Vec<(Rect, String)>,
    pub cards_strip: Option<Rect>,
    pub slices_strip: Option<Rect>,
    pub strip_chips: Vec<(Rect, StripChipAction)>,
    pub board_body: Rect,
    pub board_scrollbar: Option<ScrollbarHit>,
    pub files_tree_area: Option<Rect>,
    pub files_code_area: Option<Rect>,
    pub files_tree_scrollbar: Option<ScrollbarHit>,
    pub files_code_scrollbar: Option<ScrollbarHit>,
    pub diff_scope_bar: Option<Rect>,
    pub diff_scope_tabs: Vec<(Rect, DiffScope)>,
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

    let sym = SymbolSet::for_ascii(state.ascii);
    let top_h: u16 = if area.height >= 16 { 2 } else { 1 };
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(top_h),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(area);

    ui.top_bar = vertical[0];
    ui.status_bar = vertical[2];

    // Reserve top-bar view mode tabs on the right FIRST (`Board   Live   Files   Diff`)
    // so they never clip or collide with the focused task chip on the left.
    let live_base = state.lang.tab_live();
    let live_label = if state.live.has_running_role() {
        format!("{live_base} {}", sym.dot_on)
    } else {
        live_base.to_string()
    };
    let modes: [(ViewMode, &str); 4] = [
        (ViewMode::Board, state.lang.tab_board()),
        (ViewMode::Live, live_label.as_str()),
        (ViewMode::Files, state.lang.tab_files()),
        (ViewMode::Diff, state.lang.tab_diff()),
    ];
    let gap: u16 = if ui.top_bar.width < 88 {
        1
    } else if ui.top_bar.width < 105 {
        2
    } else {
        3
    };
    ui.top_bar_mode_gap = gap;
    let total_modes_w: u16 = modes
        .iter()
        .map(|(_, l)| UnicodeWidthStr::width(*l) as u16)
        .sum::<u16>()
        .saturating_add(gap * (modes.len() as u16 - 1))
        .saturating_add(1);
    let right_w = total_modes_w.min(ui.top_bar.width);
    let right_x = ui.top_bar.right().saturating_sub(right_w);
    ui.top_bar_right = Rect::new(right_x, ui.top_bar.y, right_w, top_h);

    let mut px = right_x;
    for (mode, label) in modes {
        let w = UnicodeWidthStr::width(label) as u16;
        if px < ui.top_bar.right() {
            ui.mode_pills.push((
                Rect::new(px, ui.top_bar.y, w.min(ui.top_bar.right() - px), top_h),
                mode,
            ));
        }
        px = px.saturating_add(w).saturating_add(gap);
    }

    // Disjoint left zone strictly ends at least 2 columns left of `top_bar_right`,
    // displaying ONLY the currently focused task pill (zero overlap at any width).
    let left_w = right_x
        .saturating_sub(ui.top_bar.x)
        .saturating_sub(if right_w > 0 { 2 } else { 0 });
    ui.top_bar_left = Rect::new(ui.top_bar.x, ui.top_bar.y, left_w, top_h);

    let focused_tid = state
        .selected_task
        .as_deref()
        .or_else(|| state.open_tabs.first().map(String::as_str));
    if let Some(tid) = focused_tid
        && left_w >= 4
    {
        let start_x = ui.top_bar_left.x.saturating_add(1);
        let avail_w = ui.top_bar_left.right().saturating_sub(start_x);
        // Clickable target spans the focused task chip (pill + optional state/counter),
        // strictly bounded inside `top_bar_left`.
        let pill_w = (UnicodeWidthStr::width(tid) as u16)
            .saturating_add(4)
            .min(avail_w);
        if pill_w > 0 {
            ui.task_tabs.push((
                Rect::new(
                    start_x,
                    ui.top_bar.y,
                    avail_w.min(pill_w.saturating_add(18)),
                    top_h,
                ),
                tid.to_string(),
            ));
        }
    }

    // Single-sidebar architecture: Orbit Tasks Rail is shown ONLY in Board mode.
    // Files and Diff modes own their own full-width single-sidebar + viewer layout.
    let body = vertical[1];
    let default_rail = if state.active_mode == ViewMode::Board {
        state.rail_width()
    } else {
        0
    };
    let gutter: u16 = if bordered { 0 } else { 1 };
    let rail_w = if default_rail == 0 || body.width < RAIL_LIMITS.min_a + RAIL_LIMITS.min_b + gutter
    {
        0
    } else {
        state
            .rail_divider
            .effective(body.width.saturating_sub(gutter), default_rail, RAIL_LIMITS)
    };

    if rail_w > 0 {
        if gutter > 0 {
            let horiz = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(rail_w),
                    Constraint::Length(gutter),
                    Constraint::Min(10),
                ])
                .split(body);
            ui.rail_area = Some(horiz[0]);
            ui.rail_inner = Some(pane_inner_rect(horiz[0], bordered));
            ui.rail_divider_x = Some(horiz[1].x);
            ui.rail_scrollbar = ui.rail_inner.and_then(ScrollbarHit::from_inner);
            ui.right_area = horiz[2];
        } else {
            let horiz = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(rail_w), Constraint::Min(10)])
                .split(body);
            ui.rail_area = Some(horiz[0]);
            ui.rail_inner = Some(pane_inner_rect(horiz[0], bordered));
            ui.rail_divider_x = Some(horiz[0].right().saturating_sub(1));
            ui.rail_scrollbar = ui.rail_inner.and_then(ScrollbarHit::from_inner);
            ui.right_area = horiz[1];
        }
    } else {
        ui.right_area = body;
    }

    // Right area vertical split: main view + optional bottom logs pane
    let v_gutter: u16 = if bordered { 0 } else { 1 };
    if state.logs.visible
        && ui.right_area.height >= LOGS_LIMITS.min_a + LOGS_LIMITS.min_b + v_gutter
    {
        let avail_h = ui.right_area.height.saturating_sub(v_gutter);
        let default_main_h = (avail_h * 70) / 100;
        let main_h = state
            .logs_divider
            .effective(avail_h, default_main_h, LOGS_LIMITS);
        if v_gutter > 0 {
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
            let split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(main_h), Constraint::Min(1)])
                .split(ui.right_area);
            ui.main_area = split[0];
            ui.logs_area = Some(split[1]);
            ui.logs_divider_y = Some(split[1].y);
            ui.logs_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[1], bordered));
        }
    } else {
        ui.main_area = ui.right_area;
    }

    ui.main_inner = pane_inner_rect(ui.main_area, bordered);

    match state.active_mode {
        ViewMode::Board => compute_board_sublayout(state, &mut ui),
        ViewMode::Files => compute_files_sublayout(state, &mut ui),
        ViewMode::Diff => compute_diff_sublayout(state, &mut ui),
        ViewMode::Live => compute_live_sublayout(state, &mut ui),
    }

    // Populate clickable status bar chips (`m mouse` & `T theme`) on right side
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
/// Used by both [`compute_status_bar_chips`] and `views::render_status_bar` so click hit-testing
/// and rendered glyphs stay byte-for-byte aligned.
pub fn daemon_status_chip_label(state: &AppState) -> String {
    let sym = SymbolSet::for_ascii(state.ascii);
    if state.live_runtime.daemon_running {
        format!("{} orbitd", sym.running)
    } else if state.live_runtime.daemon_pid.is_some() {
        format!("{} orbitd stale", sym.blocked)
    } else {
        format!("{} orbitd off", sym.blocked)
    }
}

/// Shared label for the contextual `termd` runtime chip in the bottom status bar.
/// Shown in the `Agents` tab, while `termd` is connected, or whenever a task has a bound
/// `native_termd` seat. Uses a calm muted indicator when stopped since `termd` starts on demand.
pub fn termd_status_chip_label(state: &AppState) -> Option<String> {
    if !state.should_show_termd_chip() {
        return None;
    }
    let sym = SymbolSet::for_ascii(state.ascii);
    if state.termd_connected {
        Some(format!("{} termd", sym.running))
    } else {
        Some(format!("{} termd off", sym.dot_off))
    }
}

/// Shared label for the focused task's execution mode chip (`auto-wake X/Y` or `manual`)
/// rendered right next to `orbitd` in the bottom status bar.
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
    if ui.status_bar.width < 48 {
        return;
    }
    let mouse_chip = if state.mouse_capture {
        "m mouse:on"
    } else {
        "m mouse:off"
    };
    let theme_chip = format!("T {}", state.theme.kind.as_str());
    let tail = format!("{sep}Ctrl-P{sep}? help ");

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
    let inner = ui.main_inner;
    if inner.width == 0 || inner.height == 0 {
        ui.board_body = inner;
        return;
    }

    let viewing_state = matches!(state.active_doc, BoardDocKind::State);
    let pending_cards_count = state
        .selected_v5_task
        .as_ref()
        .map(|v5| crate::v5_adapter::board_pending_cards(v5).len())
        .unwrap_or(0);
    let has_roster = viewing_state
        && state.selected_v5_task.as_ref().is_some_and(|v5| {
            !v5.seats.is_empty()
                || !state.selected_task_sessions.is_empty()
                || v5.execution_mode == orbit_core::v5::schema::ExecutionMode::AlwaysOn
        });
    let visible_slices = if viewing_state {
        state.visible_board_slices_count()
    } else {
        0
    };
    let has_slices = viewing_state
        && state
            .selected_v5_task
            .as_ref()
            .is_some_and(|v5| !v5.slices.is_empty());

    let mut constraints = Vec::new();
    // 1-row top breathing margin between Board pane title and Tier-2 strip / document body
    let has_top_pad = inner.height >= 6;
    if has_top_pad {
        constraints.push(Constraint::Length(1));
    }
    // Pending Decision Cards stay visible above ANY doc if awaiting human decision
    if pending_cards_count > 0 {
        constraints.push(Constraint::Length(1 + pending_cards_count.min(4) as u16));
    }
    if has_roster {
        let roster_rows = state.displayed_roster_roles().len().clamp(1, 8) as u16;
        // 1 header line + role rows + 1 clean breathing row
        constraints.push(Constraint::Length(1 + roster_rows + 1));
    }
    if has_slices {
        // 1 header line + visible slice rows (up to 4) + 1 breathing row
        let rows = visible_slices.min(4) as u16;
        constraints.push(Constraint::Length(1 + rows + 1));
    }
    constraints.push(Constraint::Min(3));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    let mut idx = if has_top_pad { 1 } else { 0 };
    ui.doc_tab_bar = None;
    ui.doc_tabs.clear();

    if pending_cards_count > 0 {
        let r = chunks[idx];
        ui.cards_strip = Some(r);
        let btn_w = 18u16.min(r.width);
        ui.strip_chips.push((
            Rect::new(r.right().saturating_sub(btn_w), r.y, btn_w, 1),
            StripChipAction::AnswerCard,
        ));
        idx += 1;
    }
    if has_roster {
        let roster_area = chunks[idx];
        ui.seats_strip = Some(roster_area);
        let roles = state.displayed_roster_roles();
        for (i, role) in roles.iter().enumerate() {
            let y = roster_area.y.saturating_add(1).saturating_add(i as u16);
            if y < roster_area.bottom() {
                ui.board_seat_rows.push((
                    Rect::new(roster_area.x, y, roster_area.width, 1),
                    role.to_string(),
                ));
            }
        }
        idx += 1;
    }
    if has_slices {
        ui.slices_strip = Some(chunks[idx]);
        idx += 1;
    }

    ui.board_body = chunks[idx];
    ui.board_scrollbar = ScrollbarHit::from_inner(ui.board_body);
}

pub fn diff_sidebar_default_width(area_width: u16) -> u16 {
    ((area_width as usize * 24) / 100).clamp(20, 32) as u16
}

fn compute_diff_sublayout(state: &AppState, ui: &mut UiLayout) {
    let full = ui.main_area;
    let (area, bar) = if full.height >= 2 {
        let bar = Rect::new(full.x, full.y, full.width, 1);
        let content = Rect::new(
            full.x,
            full.y.saturating_add(1),
            full.width,
            full.height - 1,
        );
        ui.diff_scope_bar = Some(bar);
        (content, Some(bar))
    } else {
        ui.diff_scope_bar = None;
        (full, None)
    };
    if let Some(bar) = bar {
        let scopes = [
            ("Unstaged", DiffScope::Unstaged),
            ("Staged", DiffScope::Staged),
            ("Local", DiffScope::Head),
            ("Unpushed", DiffScope::Unpushed),
            ("Branch", DiffScope::Branch),
            ("History", DiffScope::History),
        ];
        let mut x = bar.x;
        for (label, scope) in scopes {
            if x >= bar.right() {
                break;
            }
            let w = (UnicodeWidthStr::width(label) as u16 + 2).min(bar.right() - x);
            ui.diff_scope_tabs.push((Rect::new(x, bar.y, w, 1), scope));
            x = x.saturating_add(w);
        }
    }
    let bordered = ui.bordered;
    let gutter: u16 = if bordered { 0 } else { 1 };
    let show_sidebar = state.diff.sidebar_visible && area.width >= 56;
    if show_sidebar {
        let default_w = diff_sidebar_default_width(area.width);
        let sidebar_w =
            state
                .rail_divider
                .effective(area.width.saturating_sub(gutter), default_w, RAIL_LIMITS);
        if gutter > 0 {
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(sidebar_w),
                    Constraint::Length(gutter),
                    Constraint::Min(28),
                ])
                .split(area);
            ui.diff_files_area = Some(split[0]);
            ui.rail_divider_x = Some(split[1].x);
            ui.diff_area = Some(split[2]);
            ui.diff_files_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[0], bordered));
            ui.diff_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[2], bordered));
        } else {
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(sidebar_w), Constraint::Min(28)])
                .split(area);
            ui.diff_files_area = Some(split[0]);
            ui.rail_divider_x = Some(split[0].right().saturating_sub(1));
            ui.diff_area = Some(split[1]);
            ui.diff_files_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[0], bordered));
            ui.diff_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[1], bordered));
        }
    } else {
        ui.diff_files_area = None;
        ui.diff_area = Some(area);
        ui.diff_files_scrollbar = None;
        ui.diff_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(area, bordered));
    }
}

fn compute_files_sublayout(state: &AppState, ui: &mut UiLayout) {
    let area = ui.main_area;
    let bordered = ui.bordered;
    let gutter: u16 = if bordered { 0 } else { 1 };
    let show_tree = state.rail_visible && area.width >= 56;
    if show_tree {
        let default_tree_w = ((area.width as usize * 28) / 100).clamp(22, 38) as u16;
        let tree_w = state.rail_divider.effective(
            area.width.saturating_sub(gutter),
            default_tree_w,
            RAIL_LIMITS,
        );
        if gutter > 0 {
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(tree_w),
                    Constraint::Length(gutter),
                    Constraint::Min(20),
                ])
                .split(area);
            ui.files_tree_area = Some(split[0]);
            ui.rail_divider_x = Some(split[1].x);
            ui.files_code_area = Some(split[2]);
            ui.files_tree_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[0], bordered));
            ui.files_code_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[2], bordered));
        } else {
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(tree_w), Constraint::Min(20)])
                .split(area);
            ui.files_tree_area = Some(split[0]);
            ui.rail_divider_x = Some(split[0].right().saturating_sub(1));
            ui.files_code_area = Some(split[1]);
            ui.files_tree_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[0], bordered));
            ui.files_code_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(split[1], bordered));
        }
    } else {
        ui.files_tree_area = None;
        ui.files_code_area = Some(area);
        ui.files_code_scrollbar = ScrollbarHit::from_inner(pane_inner_rect(area, bordered));
    }
}

fn compute_live_sublayout(state: &AppState, ui: &mut UiLayout) {
    let area = ui.main_area;
    let bordered = ui.bordered;
    let gutter: u16 = if bordered { 0 } else { 1 };
    let show_sidebar = state.live.sidebar_visible && area.width >= 54;
    if show_sidebar {
        let default_w = ((area.width as usize * 25) / 100).clamp(22, 30) as u16;
        let sidebar_w =
            state
                .rail_divider
                .effective(area.width.saturating_sub(gutter), default_w, RAIL_LIMITS);
        if gutter > 0 {
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(sidebar_w),
                    Constraint::Length(gutter),
                    Constraint::Min(24),
                ])
                .split(area);
            ui.live_roles_area = Some(split[0]);
            ui.rail_divider_x = Some(split[1].x);
            ui.live_transcript_area = Some(split[2]);
        } else {
            let split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Length(sidebar_w), Constraint::Min(24)])
                .split(area);
            ui.live_roles_area = Some(split[0]);
            ui.rail_divider_x = Some(split[0].right().saturating_sub(1));
            ui.live_transcript_area = Some(split[1]);
        }
        if let Some(roles_area) = ui.live_roles_area {
            let inner = pane_inner_rect(roles_area, bordered);
            let nav_rows = state.live.build_nav_rows();
            let vp = inner.height as usize;
            let start = state.live.nav_scroll.min(nav_rows.len().saturating_sub(vp));
            for (i, nav) in nav_rows.iter().skip(start).take(vp).enumerate() {
                let ry = inner.y.saturating_add(i as u16);
                if ry >= inner.bottom() {
                    break;
                }
                let rect = Rect::new(inner.x, ry, inner.width, 1);
                if let crate::views::live::LiveNavTarget::Seat { role, .. } = &nav.target {
                    ui.live_roles_rows.push((rect, role.clone()));
                }
                ui.live_nav_rows.push((rect, nav.target.clone()));
            }
        }
    } else {
        ui.live_roles_area = None;
        ui.live_transcript_area = Some(area);
    }
    if let Some(tr_area) = ui.live_transcript_area {
        let inner = pane_inner_rect(tr_area, bordered);
        let search_open =
            state.search.open && state.search.pane == Some(crate::app::SearchPane::Live);
        let areas = crate::views::live::split_transcript_inner(inner, search_open);
        ui.live_transcript_scrollbar = ScrollbarHit::from_inner(areas.body);
        if areas.header_line1.height > 0 && areas.header_line1.width >= 10 {
            let pill_w = 10u16.min(areas.header_line1.width);
            ui.live_mode_badge = Some(Rect::new(
                areas.header_line1.right().saturating_sub(pill_w),
                areas.header_line1.y,
                pill_w,
                1,
            ));
        }
        if areas.header_line2.height > 0 && areas.header_line2.width >= 12 {
            let pill_w = 14u16.min(areas.header_line2.width);
            ui.live_new_badge = Some(Rect::new(
                areas.header_line2.right().saturating_sub(pill_w),
                areas.header_line2.y,
                pill_w,
                1,
            ));
        }
    }
}

/// Content area inside a pane:
/// - `bordered == true`: standard 1-cell border inset on all 4 sides.
/// - `bordered == false`: 1-col left inset (for focus accent stripe `▎` + 1 space = 2 cols? We use
///   1-col left stripe and 1-row top title header so inner content starts at `(x+1, y+1)` with
///   1 col right margin preserved cleanly!).
pub fn pane_inner_rect(r: Rect, bordered: bool) -> Rect {
    if bordered {
        inner_rect(r)
    } else {
        Rect::new(
            r.x.saturating_add(1),
            r.y.saturating_add(1),
            r.width.saturating_sub(1),
            r.height.saturating_sub(1),
        )
    }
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
        ModalState::Help { .. } => (74, 22),
        ModalState::AnswerCard(_) => (76, 18),
        ModalState::ConfirmWake { roles, .. } => (68, (roles.len() as u16 + 8).clamp(11, 22)),
        ModalState::ConfirmUnbind { .. } => (68, 12),
        ModalState::WorkspaceInit { .. } => (68, 13),
        ModalState::CreateTask { .. } => (74, 15),
        ModalState::DaemonHealthCheck { .. } => (68, 13),
        ModalState::SpawnAgent { .. } => (70, 14),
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
