//! Standalone zero-Orbit-dependency terminal emulator abstraction (`VtEngine`).
//!
//! Exposes Orbit's owned terminal cell, span, scrollback, and mode types so `orbit-termd`,
//! `orbit-tui`, and future Desktop/Mobile clients never couple to a concrete VT engine crate.

pub mod alacritty;

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

pub use alacritty::{AlacrittyVtEngine, DEFAULT_SCROLLBACK_LIMIT};

/// Default headless PTY dimensions when no Size Leader client has resized the session.
pub const DEFAULT_VT_COLS: u16 = 160;
pub const DEFAULT_VT_ROWS: u16 = 48;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl Color {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }
}

/// Compact cell SGR attribute bitmask.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CellAttrs(pub u16);

impl CellAttrs {
    pub const NONE: Self = Self(0);
    pub const BOLD: u16 = 1 << 0;
    pub const DIM: u16 = 1 << 1;
    pub const ITALIC: u16 = 1 << 2;
    pub const UNDERLINE: u16 = 1 << 3;
    pub const DOUBLE_UNDERLINE: u16 = 1 << 4;
    pub const UNDERCURL: u16 = 1 << 5;
    pub const BLINK: u16 = 1 << 6;
    pub const INVERSE: u16 = 1 << 7;
    pub const HIDDEN: u16 = 1 << 8;
    pub const STRIKETHROUGH: u16 = 1 << 9;

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, flag: u16) -> bool {
        (self.0 & flag) == flag
    }

    pub fn insert(&mut self, flag: u16) {
        self.0 |= flag;
    }

    pub const fn is_bold(self) -> bool {
        self.contains(Self::BOLD)
    }

    pub const fn is_dim(self) -> bool {
        self.contains(Self::DIM)
    }

    pub const fn is_italic(self) -> bool {
        self.contains(Self::ITALIC)
    }

    pub const fn is_underline(self) -> bool {
        self.contains(Self::UNDERLINE)
            || self.contains(Self::DOUBLE_UNDERLINE)
            || self.contains(Self::UNDERCURL)
    }

    pub const fn is_blink(self) -> bool {
        self.contains(Self::BLINK)
    }

    pub const fn is_inverse(self) -> bool {
        self.contains(Self::INVERSE)
    }

    pub const fn is_hidden(self) -> bool {
        self.contains(Self::HIDDEN)
    }

    pub const fn is_strikethrough(self) -> bool {
        self.contains(Self::STRIKETHROUGH)
    }
}

/// Grapheme-safe terminal cell owned by `orbit-vt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    /// Primary Unicode scalar value (`' '` for blank cells).
    pub ch: char,
    /// Optional zero-width combining marks, variation selectors (`⚠️`), or ZWJ sequences.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zerowidth: Option<String>,
    #[serde(default, skip_serializing_if = "Color::is_default")]
    pub fg: Color,
    #[serde(default, skip_serializing_if = "Color::is_default")]
    pub bg: Color,
    #[serde(default, skip_serializing_if = "CellAttrs::is_empty")]
    pub attrs: CellAttrs,
    /// Display width: `1` normal, `2` leading wide CJK/emoji cell, `0` trailing wide spacer.
    pub width: u8,
}

impl Default for Cell {
    fn default() -> Self {
        Self::blank()
    }
}

impl Cell {
    pub const fn blank() -> Self {
        Self {
            ch: ' ',
            zerowidth: None,
            fg: Color::Default,
            bg: Color::Default,
            attrs: CellAttrs::NONE,
            width: 1,
        }
    }

    pub const fn is_wide_spacer(&self) -> bool {
        self.width == 0
    }

    pub fn push_grapheme(&self, out: &mut String) {
        if self.is_wide_spacer() {
            return;
        }
        out.push(self.ch);
        if let Some(extra) = self.zerowidth.as_deref() {
            out.push_str(extra);
        }
    }

    pub fn grapheme_string(&self) -> String {
        if self.is_wide_spacer() {
            return String::new();
        }
        let mut s = String::with_capacity(
            self.ch.len_utf8() + self.zerowidth.as_ref().map_or(0, String::len),
        );
        self.push_grapheme(&mut s);
        s
    }
}

/// Run-length encoded styled text span for compact scrollback IPC (`session.read_screen`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyledSpan {
    pub text: String,
    #[serde(default, skip_serializing_if = "Color::is_default")]
    pub fg: Color,
    #[serde(default, skip_serializing_if = "Color::is_default")]
    pub bg: Color,
    #[serde(default, skip_serializing_if = "CellAttrs::is_empty")]
    pub attrs: CellAttrs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRow {
    pub abs_line: u64,
    pub spans: Vec<StyledSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPage {
    pub rows: Vec<HistoryRow>,
    pub earliest_available_line: u64,
    pub history_end_line: u64,
    pub truncated: bool,
}

/// Active terminal input/output modes tracked by `VtEngine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermModes {
    #[serde(default)]
    pub alt_screen: bool,
    #[serde(default)]
    pub application_cursor: bool,
    #[serde(default)]
    pub application_keypad: bool,
    #[serde(default)]
    pub bracketed_paste: bool,
    #[serde(default)]
    pub focus_events: bool,
    #[serde(default)]
    pub mouse_report_click: bool,
    #[serde(default)]
    pub mouse_drag: bool,
    #[serde(default)]
    pub mouse_motion: bool,
    #[serde(default)]
    pub sgr_mouse: bool,
    #[serde(default)]
    pub kitty_keyboard_flags: u8,
    #[serde(default)]
    pub synchronized_output: bool,
    #[serde(default = "default_true")]
    pub show_cursor: bool,
}

fn default_true() -> bool {
    true
}

impl Default for TermModes {
    fn default() -> Self {
        Self {
            alt_screen: false,
            application_cursor: false,
            application_keypad: false,
            bracketed_paste: false,
            focus_events: false,
            mouse_report_click: false,
            mouse_drag: false,
            mouse_motion: false,
            sgr_mouse: false,
            kitty_keyboard_flags: 0,
            synchronized_output: false,
            show_cursor: true,
        }
    }
}

impl TermModes {
    pub const fn mouse_tracking(&self) -> bool {
        self.mouse_report_click || self.mouse_drag || self.mouse_motion
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSnapshot {
    pub cols: u16,
    pub rows: u16,
    pub scroll_offset: usize,
    pub history_end_line: u64,
    pub cursor_col: u16,
    pub cursor_row: u16,
    pub cursor_visible: bool,
    pub modes: TermModes,
    pub cells: Vec<Vec<Cell>>,
}

/// Pluggable terminal emulator contract shared by `orbit-termd` and `orbit-tui`.
pub trait VtEngine: Send {
    fn feed_bytes(&mut self, bytes: &[u8]);
    fn resize(&mut self, cols: u16, rows: u16);
    fn size(&self) -> (u16, u16);
    /// Reset VT state (used on `RESYNC` barrier / reconnect before replaying a snapshot).
    fn reset(&mut self);
    /// Capture visible viewport at `scroll_offset` lines into scrollback (`0` = live bottom).
    fn snapshot_cells(&self, scroll_offset: usize) -> ScreenSnapshot;
    /// Fetch run-length styled rows starting at monotonic absolute history line `start_abs_line`.
    fn read_history_spans(&self, start_abs_line: u64, rows: u16) -> HistoryPage;
    /// Styled ANSI tail (preserving SGR dim/gray attributes) for `screen_guard` prompt heuristics
    /// so Codex/Antigravity dim placeholders are never misclassified as unsent human drafts.
    fn ansi_tail_for_guard(&self, bottom_rows: u16) -> String;
    /// Fast zero-style visible viewport lines (trailing spaces trimmed).
    fn plain_text_viewport(&self) -> Vec<String>;
    /// Current number of lines retained in scrollback history.
    fn scrollback_len(&self) -> usize;
    /// Monotonic count of lines scrolled off the top of the primary viewport.
    fn history_end_line(&self) -> u64;
    /// Cursor `(col, row, visible)` in `0`-indexed viewport coordinates.
    fn cursor_pos(&self) -> (u16, u16, bool);
    /// 0-indexed viewport rows dirtied since the last call, clearing the dirty set.
    fn dirty_rows(&mut self) -> Vec<u16>;
    fn modes(&self) -> TermModes;
    /// Synchronize active DEC/Kitty modes when replaying a snapshot or `RESYNC` barrier.
    fn sync_modes(&mut self, modes: TermModes);
    /// Render the visible viewport + SGR/cursor/alt-screen + active DEC/Kitty modes as ANSI bytes.
    fn render_ansi_snapshot(&self) -> Vec<u8>;
    /// Drain queued terminal query replies (DSR, DA1/DA2, OSC 10/11) to write back to PTY stdin.
    fn take_responses(&mut self) -> Vec<u8>;
    /// Force-flush a stuck DEC 2026 synchronized update (`ESC[?2026h` without matching `l`).
    fn stop_sync(&mut self);
}

/// Run-length encode a row of cells into styled spans, trimming trailing unstyled blank cells.
pub fn cells_to_spans(row: &[Cell]) -> Vec<StyledSpan> {
    let last_non_blank = row
        .iter()
        .rposition(|c| {
            !c.is_wide_spacer()
                && (c.ch != ' '
                    || c.zerowidth.is_some()
                    || !c.fg.is_default()
                    || !c.bg.is_default()
                    || !c.attrs.is_empty())
        })
        .map_or(0, |idx| idx + 1);

    let mut spans: Vec<StyledSpan> = Vec::new();
    for cell in &row[..last_non_blank] {
        if cell.is_wide_spacer() {
            continue;
        }
        if let Some(last) = spans.last_mut()
            && last.fg == cell.fg
            && last.bg == cell.bg
            && last.attrs == cell.attrs
        {
            cell.push_grapheme(&mut last.text);
        } else {
            let mut text = String::new();
            cell.push_grapheme(&mut text);
            spans.push(StyledSpan {
                text,
                fg: cell.fg,
                bg: cell.bg,
                attrs: cell.attrs,
            });
        }
    }
    spans
}

/// Emit minimal ANSI SGR sequence transitioning from default reset state to `(fg, bg, attrs)`.
pub fn write_sgr_reset_and_style(out: &mut String, fg: Color, bg: Color, attrs: CellAttrs) {
    out.push_str("\x1b[0");
    if attrs.is_bold() {
        out.push_str(";1");
    }
    if attrs.is_dim() {
        out.push_str(";2");
    }
    if attrs.is_italic() {
        out.push_str(";3");
    }
    if attrs.contains(CellAttrs::DOUBLE_UNDERLINE) {
        out.push_str(";21");
    } else if attrs.contains(CellAttrs::UNDERCURL) {
        out.push_str(";4:3");
    } else if attrs.contains(CellAttrs::UNDERLINE) {
        out.push_str(";4");
    }
    if attrs.is_blink() {
        out.push_str(";5");
    }
    if attrs.is_inverse() {
        out.push_str(";7");
    }
    if attrs.is_hidden() {
        out.push_str(";8");
    }
    if attrs.is_strikethrough() {
        out.push_str(";9");
    }
    match fg {
        Color::Default => {}
        Color::Indexed(idx) if idx < 8 => {
            let _ = write!(out, ";{}", 30 + idx);
        }
        Color::Indexed(idx) if idx < 16 => {
            let _ = write!(out, ";{}", 90 + (idx - 8));
        }
        Color::Indexed(idx) => {
            let _ = write!(out, ";38;5;{idx}");
        }
        Color::Rgb(r, g, b) => {
            let _ = write!(out, ";38;2;{r};{g};{b}");
        }
    }
    match bg {
        Color::Default => {}
        Color::Indexed(idx) if idx < 8 => {
            let _ = write!(out, ";{}", 40 + idx);
        }
        Color::Indexed(idx) if idx < 16 => {
            let _ = write!(out, ";{}", 100 + (idx - 8));
        }
        Color::Indexed(idx) => {
            let _ = write!(out, ";48;5;{idx}");
        }
        Color::Rgb(r, g, b) => {
            let _ = write!(out, ";48;2;{r};{g};{b}");
        }
    }
    out.push('m');
}

/// Emit ANSI DEC/Kitty mode sequences that reconstruct `modes` on a fresh VT mirror.
pub fn write_mode_sequences(out: &mut String, modes: TermModes) {
    if modes.alt_screen {
        out.push_str("\x1b[?1049h");
    }
    if modes.application_cursor {
        out.push_str("\x1b[?1h");
    }
    if modes.application_keypad {
        out.push_str("\x1b=");
    }
    if modes.bracketed_paste {
        out.push_str("\x1b[?2004h");
    }
    if modes.focus_events {
        out.push_str("\x1b[?1004h");
    }
    if modes.mouse_report_click {
        out.push_str("\x1b[?1000h");
    }
    if modes.mouse_drag {
        out.push_str("\x1b[?1002h");
    }
    if modes.mouse_motion {
        out.push_str("\x1b[?1003h");
    }
    if modes.sgr_mouse {
        out.push_str("\x1b[?1006h");
    }
    if modes.kitty_keyboard_flags != 0 {
        let _ = write!(out, "\x1b[>{}u", modes.kitty_keyboard_flags);
    }
    if modes.show_cursor {
        out.push_str("\x1b[?25h");
    } else {
        out.push_str("\x1b[?25l");
    }
}
