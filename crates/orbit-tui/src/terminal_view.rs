//! Local `AlacrittyVtEngine` mirror and direct `ratatui::Buffer` renderer for embedded
//! `native_termd` agent terminals inside `orbit-tui`'s `Agents` tab.

use std::cell::Cell;
use std::collections::BTreeMap;

use orbit_protocol::{
    ResyncPayload, SessionFacts, SessionReadScreenResult, SizeControlAction, SizeControlPayload,
    TermLiveness, WireColor, WireHistoryRow, WireTermModes,
};
use orbit_vt::{
    AlacrittyVtEngine, Cell as VtCell, CellAttrs, Color as VtColor, DEFAULT_SCROLLBACK_LIMIT,
    DEFAULT_VT_COLS, DEFAULT_VT_ROWS, ScreenSnapshot, TermModes, VtEngine,
};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::input_router::TerminalInputMode;
use crate::theme::Theme;

pub fn wire_modes_to_vt(m: WireTermModes) -> TermModes {
    TermModes {
        alt_screen: m.alt_screen,
        application_cursor: m.application_cursor,
        application_keypad: m.application_keypad,
        bracketed_paste: m.bracketed_paste,
        focus_events: m.focus_events,
        mouse_report_click: m.mouse_report_click,
        mouse_drag: m.mouse_drag,
        mouse_motion: m.mouse_motion,
        sgr_mouse: m.sgr_mouse,
        kitty_keyboard_flags: m.kitty_keyboard_flags,
        synchronized_output: m.synchronized_output,
        show_cursor: m.show_cursor,
    }
}

pub fn vt_color_to_ratatui(c: VtColor) -> Color {
    match c {
        VtColor::Default => Color::Reset,
        VtColor::Indexed(i) => Color::Indexed(i),
        VtColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn wire_color_to_ratatui(c: WireColor) -> Color {
    match c {
        WireColor::Default => Color::Reset,
        WireColor::Indexed(i) => Color::Indexed(i),
        WireColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn attrs_to_modifier(attrs: CellAttrs) -> Modifier {
    let mut m = Modifier::empty();
    if attrs.is_bold() {
        m |= Modifier::BOLD;
    }
    if attrs.is_dim() {
        m |= Modifier::DIM;
    }
    if attrs.is_italic() {
        m |= Modifier::ITALIC;
    }
    if attrs.is_underline() {
        m |= Modifier::UNDERLINED;
    }
    if attrs.is_blink() {
        m |= Modifier::SLOW_BLINK;
    }
    if attrs.is_inverse() {
        m |= Modifier::REVERSED;
    }
    if attrs.is_hidden() {
        m |= Modifier::HIDDEN;
    }
    if attrs.is_strikethrough() {
        m |= Modifier::CROSSED_OUT;
    }
    m
}

/// Client-side mirror of one attached `native_termd` session.
pub struct TerminalMirror {
    pub term_id: String,
    pub generation: u64,
    pub channel_id: Option<u32>,
    pub vt: AlacrittyVtEngine,
    pub modes: TermModes,
    pub facts: SessionFacts,
    pub size_control: Option<SizeControlPayload>,
    /// Server-assigned `client_id` for this connection, learned on our first `Grant`.
    pub self_client_id: Option<String>,
    /// Whether this connection is confirmed to be the active Size Leader for this session.
    pub is_self_size_leader: bool,
    /// Server `history_end_line` at the moment our local VT was reset/attached.
    pub base_abs_line: u64,
    /// Earliest server history line known to still exist in `termd`.
    pub earliest_server_line: u64,
    /// On-demand scrollback rows fetched via `session.read_screen` keyed by `abs_line`.
    pub fetched_history: BTreeMap<u64, WireHistoryRow>,
    /// Client-local scrollback offset (`0` = live bottom).
    pub scroll_offset: usize,
    /// New lines scrolled off the top while `scroll_offset > 0` (`↓ N new`).
    pub new_lines_while_scrolled: usize,
    pub exited: Option<(Option<i32>, Option<String>)>,
    pub last_sent_resize: Option<(u16, u16)>,
    /// True after `TermdAttach` / `Attached` until the initial `DataOut` snapshot (or resync /
    /// exit / disconnect) lands so the runtime avoids flashing a blank mirror frame.
    pub awaiting_initial_snapshot: bool,
    /// Last rendered local viewport height in rows (used for scroll clamping & plain-text copy).
    last_viewport_rows: Cell<usize>,
    /// Top row index within the live PTY snapshot (`0..pty_rows`) anchored on the last render
    /// when `pty_rows > view_rows` (e.g. a smaller non-leader viewer attached to a taller PTY).
    last_live_top_row: Cell<usize>,
    /// `(pty_rows, view_rows)` dimensions at which `last_live_top_row` was last anchored, so
    /// rebasing while scrolled up only runs on actual dimension changes (never cursor movement).
    last_anchored_dims: Cell<(usize, usize)>,
}

impl TerminalMirror {
    pub fn new(term_id: impl Into<String>, cols: u16, rows: u16) -> Self {
        let tid = term_id.into();
        let c = cols.max(20);
        let r = rows.max(6);
        Self {
            vt: AlacrittyVtEngine::with_scrollback(c, r, DEFAULT_SCROLLBACK_LIMIT),
            term_id: tid,
            generation: 0,
            channel_id: None,
            modes: TermModes::default(),
            facts: SessionFacts::default(),
            size_control: None,
            self_client_id: None,
            is_self_size_leader: false,
            base_abs_line: 0,
            earliest_server_line: 0,
            fetched_history: BTreeMap::new(),
            scroll_offset: 0,
            new_lines_while_scrolled: 0,
            exited: None,
            last_sent_resize: None,
            awaiting_initial_snapshot: false,
            last_viewport_rows: Cell::new(0),
            last_live_top_row: Cell::new(0),
            last_anchored_dims: Cell::new((0, 0)),
        }
    }

    pub fn new_default(term_id: impl Into<String>) -> Self {
        Self::new(term_id, DEFAULT_VT_COLS, DEFAULT_VT_ROWS)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_attached(
        &mut self,
        channel_id: u32,
        generation: u64,
        history_end_line: u64,
        modes: WireTermModes,
        facts: SessionFacts,
        size_control: SizeControlPayload,
    ) {
        self.channel_id = Some(channel_id);
        self.generation = generation;
        self.vt.reset();
        self.vt
            .resize(size_control.cols.max(20), size_control.rows.max(6));
        let vt_modes = wire_modes_to_vt(modes);
        self.vt.sync_modes(vt_modes);
        let _ = self.vt.take_responses();
        self.modes = vt_modes;
        self.base_abs_line = history_end_line;
        self.facts = facts.clone();
        if facts.liveness == TermLiveness::Exited {
            self.exited = Some((facts.exit_code, facts.signal));
            self.awaiting_initial_snapshot = false;
        } else {
            self.exited = None;
            self.awaiting_initial_snapshot = true;
        }
        if size_control.action == SizeControlAction::Grant
            && size_control.leader_client_id.is_some()
        {
            self.self_client_id = size_control.leader_client_id.clone();
            self.is_self_size_leader = true;
        } else {
            self.self_client_id = None;
            self.is_self_size_leader = false;
        }
        self.size_control = Some(size_control);
        self.last_sent_resize = None;
        self.scroll_offset = 0;
        self.new_lines_while_scrolled = 0;
        self.last_live_top_row.set(0);
        self.last_anchored_dims.set((0, 0));
    }

    pub fn apply_resync(&mut self, payload: &ResyncPayload) {
        if self.generation != payload.generation {
            self.fetched_history.clear();
        }
        self.generation = payload.generation;
        self.vt.reset();
        self.vt.resize(payload.cols.max(20), payload.rows.max(6));
        let vt_modes = wire_modes_to_vt(payload.modes);
        self.vt.sync_modes(vt_modes);
        let _ = self.vt.take_responses();
        self.modes = vt_modes;
        self.base_abs_line = payload.history_end_line;
        self.awaiting_initial_snapshot = false;
    }

    /// Resize the local VT mirror to match confirmed server `SizeControl` dimensions.
    pub fn apply_size_control(&mut self, payload: SizeControlPayload) {
        self.apply_size_control_inner(payload, false);
    }

    /// Apply a `SizeControl` payload returned directly from our own `session.claim_size_leader`
    /// RPC, recording our server-assigned `client_id` and marking us as Size Leader.
    pub fn apply_size_leader_claimed(&mut self, payload: SizeControlPayload) {
        self.apply_size_control_inner(payload, true);
    }

    fn apply_size_control_inner(&mut self, payload: SizeControlPayload, claimed_by_self: bool) {
        let cols = payload.cols.max(20);
        let rows = payload.rows.max(6);
        let (cur_cols, cur_rows) = self.vt.size();
        let prev_local = self.vt.scrollback_len();
        if cur_cols != cols || cur_rows != rows {
            self.vt.resize(cols, rows);
        }
        let next_local = self.vt.scrollback_len();
        if claimed_by_self {
            if payload.leader_client_id.is_some() {
                self.self_client_id = payload.leader_client_id.clone();
            }
            self.is_self_size_leader = true;
        } else if let Some(ref self_id) = self.self_client_id {
            self.is_self_size_leader =
                payload.leader_client_id.as_deref() == Some(self_id.as_str());
        } else {
            self.is_self_size_leader = false;
        }
        self.size_control = Some(payload);
        let view_rows = self.last_viewport_rows.get();
        if view_rows > 0
            && (cur_rows != rows
                || prev_local != next_local
                || self.last_anchored_dims.get() != (rows as usize, view_rows))
        {
            self.rebase_scroll_for_dim_change(prev_local, next_local, rows as usize, view_rows);
        }
    }

    /// Update the known local viewport height and rebase `scroll_offset` so the top visible
    /// line stays pinned across host window grows/shrinks and PTY resizes.
    pub fn sync_viewport_rows(&mut self, view_rows: usize) {
        if view_rows == 0 {
            return;
        }
        self.last_viewport_rows.set(view_rows);
        let pty_rows = self.vt.size().1 as usize;
        if self.scroll_offset > 0 && self.last_anchored_dims.get() == (pty_rows, view_rows) {
            return;
        }
        let local = self.vt.scrollback_len();
        self.rebase_scroll_for_dim_change(local, local, pty_rows, view_rows);
    }

    /// Rebase `scroll_offset` only when `(pty_rows, view_rows)` actually changed since the last
    /// anchor update (never triggered by transient cursor/content updates while scrolled up).
    fn rebase_if_viewport_changed(&mut self) {
        let view_rows = self.last_viewport_rows.get();
        if view_rows == 0 {
            return;
        }
        let pty_rows = self.vt.size().1 as usize;
        if self.last_anchored_dims.get() == (pty_rows, view_rows) {
            return;
        }
        let local = self.vt.scrollback_len();
        self.rebase_scroll_for_dim_change(local, local, pty_rows, view_rows);
    }

    /// Rebase `scroll_offset` across PTY or host viewport dimension changes, accounting for
    /// lines pulled out of or pushed into VT scrollback (`prev_local -> next_local`) while
    /// preserving the sparse content bottom boundary without depending on transient cursor moves.
    fn rebase_scroll_for_dim_change(
        &mut self,
        prev_local: usize,
        next_local: usize,
        next_pty_rows: usize,
        view_rows: usize,
    ) {
        let live_snap = self.vt.snapshot_cells(0);
        if self.scroll_offset == 0 {
            let new_top = compute_live_top_row(&live_snap, view_rows);
            self.last_live_top_row.set(new_top);
            self.last_anchored_dims.set((next_pty_rows, view_rows));
            return;
        }
        let old_anchor = self.last_live_top_row.get();
        let new_anchor = compute_content_bottom_anchor(&live_snap, view_rows);
        let target_abs_top =
            (prev_local as isize) + (old_anchor as isize) - (self.scroll_offset as isize);
        let desired_offset = (next_local as isize) + (new_anchor as isize) - target_abs_top;
        self.last_live_top_row.set(new_anchor);
        self.last_anchored_dims.set((next_pty_rows, view_rows));
        self.scroll_offset = desired_offset.max(0) as usize;
        self.scroll_offset = self.scroll_offset.min(self.max_scroll_offset());
        if self.scroll_offset == 0 {
            self.new_lines_while_scrolled = 0;
        }
    }

    /// Shared 3-band viewport slice resolver (`fetched_history` -> local scrollback -> live PTY)
    /// used by both `render_cells_to_buffer_with_defaults` and `visible_plain_text`.
    fn resolve_viewport_slice(
        &self,
        view_rows: usize,
        record_viewport_rows: bool,
    ) -> (ScreenSnapshot, usize, usize) {
        if record_viewport_rows && view_rows > 0 {
            self.last_viewport_rows.set(view_rows);
        }
        let live_snap = self.vt.snapshot_cells(0);
        let pty_rows = live_snap.cells.len();
        let max_live_top = pty_rows.saturating_sub(view_rows);
        // At live bottom (`scroll_offset == 0`), always anchor to the bottom-most visible
        // content/cursor row. While scrolled up (`scroll_offset > 0`), keep the prior anchor
        // intact so the absolute top row never shifts when the viewport grows (clamping only
        // the resulting top row if the taller viewport reaches the bottom of the PTY).
        let anchor_top = if self.scroll_offset == 0 {
            let computed = compute_live_top_row(&live_snap, view_rows);
            if record_viewport_rows {
                self.last_live_top_row.set(computed);
                self.last_anchored_dims.set((pty_rows, view_rows));
            }
            computed
        } else {
            self.last_live_top_row.get()
        };
        let local_max = self.vt.scrollback_len();
        if self.scroll_offset <= anchor_top {
            let top_row = (anchor_top - self.scroll_offset).min(max_live_top);
            (live_snap, top_row, 0)
        } else {
            let scrollback_off = self.scroll_offset - anchor_top;
            let beyond = scrollback_off.saturating_sub(local_max);
            let local_off = scrollback_off.min(local_max);
            (self.vt.snapshot_cells(local_off), 0, beyond)
        }
    }

    /// Current confirmed PTY dimensions `(cols, rows)` tracked by this mirror.
    pub fn pty_size(&self) -> (u16, u16) {
        self.vt.size()
    }

    /// Top row offset inside the live PTY screen currently anchored in the local viewport
    /// (`0` when the local pane is at least as tall as the PTY or content fits in the top rows).
    pub fn viewport_top_row(&self) -> usize {
        self.last_live_top_row.get()
    }

    pub fn apply_data_out(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.awaiting_initial_snapshot = false;
        }
        if self.scroll_offset > 0 {
            self.rebase_if_viewport_changed();
        }
        let prev_hist = self.vt.history_end_line();
        self.vt.feed_bytes(bytes);
        // The client mirror is strictly a viewer (orbit-termd answers terminal queries
        // server-side); drain and discard local VT responses so query bursts never accumulate.
        let _ = self.vt.take_responses();
        self.modes = self.vt.modes();
        let next_hist = self.vt.history_end_line();
        let delta = next_hist.saturating_sub(prev_hist) as usize;
        if self.scroll_offset > 0 && delta > 0 {
            self.scroll_offset = self
                .scroll_offset
                .saturating_add(delta)
                .min(self.max_scroll_offset());
            self.new_lines_while_scrolled = self.new_lines_while_scrolled.saturating_add(delta);
        }
    }

    pub fn sync_deadline(&self) -> Option<std::time::Instant> {
        self.vt.sync_deadline()
    }

    /// Flush an expired DEC 2026 synchronized-output buffer (`BSU` without matching `ESU`)
    /// so the local mirror never stays frozen when `termd` locally expires sync.
    pub fn poll_sync_timeout(&mut self, now: std::time::Instant) -> bool {
        if self.vt.sync_deadline().is_some_and(|d| now >= d) {
            let prev_hist = self.vt.history_end_line();
            self.vt.stop_sync();
            let _ = self.vt.take_responses();
            self.modes = self.vt.modes();
            let next_hist = self.vt.history_end_line();
            let delta = next_hist.saturating_sub(prev_hist) as usize;
            if self.scroll_offset > 0 && delta > 0 {
                self.scroll_offset = self
                    .scroll_offset
                    .saturating_add(delta)
                    .min(self.max_scroll_offset());
                self.new_lines_while_scrolled = self.new_lines_while_scrolled.saturating_add(delta);
            }
            return true;
        }
        false
    }

    pub fn apply_facts(&mut self, facts: SessionFacts) {
        if facts.liveness == TermLiveness::Exited {
            self.exited = Some((facts.exit_code, facts.signal.clone()));
        }
        self.facts = facts;
    }

    pub fn apply_exited(&mut self, exit_code: Option<i32>, signal: Option<String>) {
        self.exited = Some((exit_code, signal.clone()));
        self.awaiting_initial_snapshot = false;
        self.facts.liveness = TermLiveness::Exited;
        self.facts.exit_code = exit_code;
        self.facts.signal = signal;
    }

    pub fn apply_history_page(&mut self, page: SessionReadScreenResult) {
        self.earliest_server_line = page.earliest_available_line;
        for row in page.rows {
            self.fetched_history.insert(row.abs_line, row);
        }
    }

    pub fn max_scroll_offset(&self) -> usize {
        let live_hidden = self.last_live_top_row.get();
        let local = self.vt.scrollback_len();
        let remote = self.base_abs_line.saturating_sub(self.earliest_server_line) as usize;
        live_hidden.saturating_add(local).saturating_add(remote)
    }

    /// Scroll up by `lines` rows; returns `Some((start_abs_line, rows))` if on-demand server
    /// history needs to be fetched via `session.read_screen` to stitch above local scrollback.
    pub fn scroll_up(&mut self, lines: usize) -> Option<(u64, u16)> {
        if self.scroll_offset == 0 {
            let view_rows = self.last_viewport_rows.get();
            if view_rows > 0 {
                let live_snap = self.vt.snapshot_cells(0);
                let new_top = compute_live_top_row(&live_snap, view_rows);
                self.last_live_top_row.set(new_top);
                self.last_anchored_dims
                    .set((live_snap.cells.len(), view_rows));
            }
        } else {
            self.rebase_if_viewport_changed();
        }
        let max_off = self.max_scroll_offset();
        self.scroll_offset = self.scroll_offset.saturating_add(lines).min(max_off);
        let local_plus_hidden = self
            .last_live_top_row
            .get()
            .saturating_add(self.vt.scrollback_len());
        if self.scroll_offset > local_plus_hidden && self.base_abs_line > self.earliest_server_line
        {
            let need_above_local = (self.scroll_offset - local_plus_hidden) as u64;
            let target_end = self.base_abs_line;
            let target_start = target_end
                .saturating_sub(need_above_local.saturating_add(64))
                .max(self.earliest_server_line);
            if !self.fetched_history.contains_key(&target_start) {
                let count = target_end.saturating_sub(target_start).clamp(1, 200) as u16;
                return Some((target_start, count));
            }
        }
        None
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.rebase_if_viewport_changed();
        self.scroll_offset = self.scroll_offset.saturating_sub(lines);
        if self.scroll_offset == 0 {
            self.new_lines_while_scrolled = 0;
        }
    }

    pub fn jump_to_bottom(&mut self) {
        self.scroll_offset = 0;
        self.new_lines_while_scrolled = 0;
    }

    /// Extract visible plain text (for Copy mode `y` -> OSC 52 clipboard copy), matching the
    /// exact 3-band viewport slice (`fetched_history` + local scrollback + live screen).
    pub fn visible_plain_text(&self) -> String {
        let recorded_rows = self.last_viewport_rows.get();
        let view_rows = if recorded_rows > 0 {
            recorded_rows
        } else {
            self.vt.size().1 as usize
        };
        let (snap, top_row_in_snap, beyond_local) = self.resolve_viewport_slice(view_rows, false);
        let mut lines = Vec::with_capacity(view_rows);
        for row_idx in 0..view_rows {
            if row_idx < beyond_local {
                let abs_line = self
                    .base_abs_line
                    .saturating_sub((beyond_local - row_idx) as u64);
                let text = self
                    .fetched_history
                    .get(&abs_line)
                    .map(|hr| {
                        hr.spans
                            .iter()
                            .map(|sp| sp.text.as_str())
                            .collect::<String>()
                            .trim_end()
                            .to_string()
                    })
                    .unwrap_or_default();
                lines.push(text);
                continue;
            }
            let snap_row_idx = top_row_in_snap + (row_idx - beyond_local);
            let Some(row_cells) = snap.cells.get(snap_row_idx) else {
                continue;
            };
            let mut s = String::new();
            for cell in row_cells {
                cell.push_grapheme(&mut s);
            }
            lines.push(s.trim_end().to_string());
        }
        lines.join("\n")
    }

    /// Render the terminal viewport directly into `frame`'s `Buffer`, returning the screen
    /// cursor position `(x, y)` if the terminal cursor should be shown.
    pub fn render_into_frame(
        &self,
        frame: &mut Frame,
        area: Rect,
        mode: TerminalInputMode,
        theme: &Theme,
        ascii: bool,
    ) -> Option<(u16, u16)> {
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let mut vt_area = area;
        if let Some((exit_code, ref signal)) = self.exited
            && area.height >= 2
        {
            let banner_area = Rect::new(area.x, area.y, area.width, 1);
            vt_area = Rect::new(
                area.x,
                area.y.saturating_add(1),
                area.width,
                area.height - 1,
            );
            let exit_label = match (exit_code, signal.as_deref()) {
                (Some(c), _) => format!("code {c}"),
                (None, Some(sig)) => format!("signal {sig}"),
                (None, None) => "exited".to_string(),
            };
            let sep = if ascii { " | " } else { " · " };
            let banner = format!(" exited ({exit_label}) — [r] Restart{sep}[u] Unbind ");
            frame.render_widget(
                Paragraph::new(Line::from(vec![Span::styled(
                    banner,
                    Style::default()
                        .fg(theme.warning)
                        .bg(theme.subtle_bg)
                        .add_modifier(Modifier::BOLD),
                )]))
                .style(Style::default().bg(theme.subtle_bg)),
                banner_area,
            );
        }

        let buf = frame.buffer_mut();
        let cursor = self.render_cells_to_buffer_with_defaults(
            buf,
            vt_area,
            mode,
            theme.fg,
            theme.surface_0,
        );
        if let Some((cx, cy)) = cursor {
            frame.set_cursor_position((cx, cy));
        }
        cursor
    }

    /// Pure `ratatui::Buffer` cell painter (directly unit-testable with `Buffer::empty`).
    pub fn render_cells_to_buffer(
        &self,
        buf: &mut Buffer,
        area: Rect,
        mode: TerminalInputMode,
    ) -> Option<(u16, u16)> {
        self.render_cells_to_buffer_with_defaults(buf, area, mode, Color::Reset, Color::Reset)
    }

    /// Paint VT cells into `buf`, filling default-background cells with `default_bg`
    /// while preserving `Color::Reset` for default foreground.
    pub fn render_cells_to_buffer_with_bg(
        &self,
        buf: &mut Buffer,
        area: Rect,
        mode: TerminalInputMode,
        default_bg: Color,
    ) -> Option<(u16, u16)> {
        self.render_cells_to_buffer_with_defaults(buf, area, mode, Color::Reset, default_bg)
    }

    /// Paint VT cells into `buf`, filling default-foreground cells with `default_fg` and
    /// default-background cells with `default_bg` (`theme.fg` / `theme.surface_0` in dark/light
    /// presets, `Color::Reset` / `Color::Reset` on `ThemeKind::Terminal`).
    pub fn render_cells_to_buffer_with_defaults(
        &self,
        buf: &mut Buffer,
        area: Rect,
        mode: TerminalInputMode,
        default_fg: Color,
        default_bg: Color,
    ) -> Option<(u16, u16)> {
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let view_rows = area.height as usize;
        let view_cols = area.width as usize;
        let (snap, top_row_in_snap, beyond_local) = self.resolve_viewport_slice(view_rows, true);

        // Reset and clear target area with `(default_fg, default_bg)` so stale modifiers never
        // leak across frames and the PTY integrates seamlessly with the active `OrbitTheme`.
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.reset();
                    cell.set_symbol(" ");
                    cell.set_style(Style::default().fg(default_fg).bg(default_bg));
                }
            }
        }

        for row_idx in 0..view_rows {
            let dst_y = area.y + row_idx as u16;
            if row_idx < beyond_local {
                let abs_line = self
                    .base_abs_line
                    .saturating_sub((beyond_local - row_idx) as u64);
                if let Some(hist_row) = self.fetched_history.get(&abs_line) {
                    paint_wire_history_row(
                        buf, area.x, dst_y, view_cols, hist_row, default_fg, default_bg,
                    );
                }
                continue;
            }
            let snap_row_idx = top_row_in_snap + (row_idx - beyond_local);
            let Some(row_cells) = snap.cells.get(snap_row_idx) else {
                continue;
            };
            let mut col = 0usize;
            while col < row_cells.len() && col < view_cols {
                let cell = &row_cells[col];
                if cell.is_wide_spacer() {
                    col += 1;
                    continue;
                }
                let fg = match vt_color_to_ratatui(cell.fg) {
                    Color::Reset => default_fg,
                    other => other,
                };
                let bg = match vt_color_to_ratatui(cell.bg) {
                    Color::Reset => default_bg,
                    other => other,
                };
                let style = Style::default()
                    .fg(fg)
                    .bg(bg)
                    .add_modifier(attrs_to_modifier(cell.attrs));
                let glyph = cell.grapheme_string();
                let w = usize::from(cell.width).max(1);
                // Clip wide glyph cleanly if it would straddle the right border.
                if col + w > view_cols {
                    break;
                }
                if let Some(dst) = buf.cell_mut((area.x + col as u16, dst_y)) {
                    dst.set_symbol(if glyph.is_empty() { " " } else { &glyph });
                    dst.set_style(style);
                }
                if w == 2
                    && col + 1 < view_cols
                    && let Some(cont) = buf.cell_mut((area.x + (col + 1) as u16, dst_y))
                {
                    // Follow Ratatui's `Buffer::set_stringn` wide-glyph contract: trailing cells
                    // of a width-2 glyph must be reset so `Buffer::diff` never leaves ghost cells.
                    cont.reset();
                }
                col += w;
            }
        }

        if self.scroll_offset == 0
            && self.exited.is_none()
            && snap.cursor_visible
            && mode == TerminalInputMode::Passthrough
            && (snap.cursor_col as usize) < view_cols
            && (snap.cursor_row as usize) >= top_row_in_snap
            && (snap.cursor_row as usize - top_row_in_snap) < view_rows
        {
            Some((
                area.x + snap.cursor_col,
                area.y + (snap.cursor_row as usize - top_row_in_snap) as u16,
            ))
        } else {
            None
        }
    }
}

fn row_has_visible_content(row: &[VtCell]) -> bool {
    row.iter().any(|cell| {
        if cell.is_wide_spacer() {
            return false;
        }
        let g = cell.grapheme_string();
        (!g.is_empty() && g != " ") || cell.bg != VtColor::Default
    })
}

/// Content+bottom-cursor anchor: `(content_bottom + 1).saturating_sub(view_rows)` clamped to
/// `pty_rows - view_rows`, where `content_bottom` includes a visible cursor sitting below the
/// last non-empty row (e.g. a trailing CRLF prompt line) while remaining immune to transient
/// cursor moves *above* content (`ESC[H]`).
fn compute_content_bottom_anchor(snap: &ScreenSnapshot, view_rows: usize) -> usize {
    let pty_rows = snap.cells.len();
    if pty_rows <= view_rows || view_rows == 0 {
        return 0;
    }
    let max_top = pty_rows - view_rows;
    let last_non_empty = snap
        .cells
        .iter()
        .rposition(|row| row_has_visible_content(row))
        .unwrap_or(0);
    let cursor_row = (snap.cursor_row as usize).min(pty_rows.saturating_sub(1));
    let content_bottom = if snap.cursor_visible {
        last_non_empty.max(cursor_row)
    } else {
        last_non_empty
    };
    (content_bottom + 1).saturating_sub(view_rows).min(max_top)
}

/// Compute the top row inside `snap` to anchor in a shorter local viewport (`pty_rows > view_rows`).
/// Anchors to the bottom-most visible content/cursor row so a smaller non-leader viewer always
/// sees the live output & input box instead of clipping them off the bottom, while keeping a
/// sparse/fresh screen anchored at row 0 and keeping an active visible cursor in view.
fn compute_live_top_row(snap: &ScreenSnapshot, view_rows: usize) -> usize {
    let pty_rows = snap.cells.len();
    if pty_rows <= view_rows || view_rows == 0 {
        return 0;
    }
    let mut top = compute_content_bottom_anchor(snap, view_rows);
    let cursor_row = (snap.cursor_row as usize).min(pty_rows.saturating_sub(1));
    if snap.cursor_visible && cursor_row < top {
        top = cursor_row;
    }
    top
}

fn paint_wire_history_row(
    buf: &mut Buffer,
    start_x: u16,
    y: u16,
    max_cols: usize,
    row: &WireHistoryRow,
    default_fg: Color,
    default_bg: Color,
) {
    let mut col = 0usize;
    for span in &row.spans {
        let fg = match wire_color_to_ratatui(span.fg) {
            Color::Reset => default_fg,
            other => other,
        };
        let bg = match wire_color_to_ratatui(span.bg) {
            Color::Reset => default_bg,
            other => other,
        };
        let style = Style::default()
            .fg(fg)
            .bg(bg)
            .add_modifier(attrs_to_modifier(CellAttrs(span.attrs)));
        for ch in span.text.chars() {
            let mut s = [0u8; 4];
            let sym = ch.encode_utf8(&mut s);
            let w = UnicodeWidthStr::width(sym).max(1);
            if col + w > max_cols {
                return;
            }
            if let Some(dst) = buf.cell_mut((start_x + col as u16, y)) {
                dst.set_symbol(sym);
                dst.set_style(style);
            }
            if w == 2
                && col + 1 < max_cols
                && let Some(cont) = buf.cell_mut((start_x + (col + 1) as u16, y))
            {
                cont.reset();
            }
            col += w;
        }
    }
}
