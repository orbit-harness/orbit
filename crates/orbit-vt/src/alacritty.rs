//! `alacritty_terminal 0.26` backend implementing [`VtEngine`].

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell as AlacCell, Flags};
use alacritty_terminal::term::{Config, MIN_COLUMNS, MIN_SCREEN_LINES, Term, TermDamage, TermMode};
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Processor, Rgb, Timeout};

use crate::{
    Cell, CellAttrs, Color, HistoryPage, HistoryRow, ScreenSnapshot, TermModes, VtEngine,
    cells_to_spans, write_mode_sequences, write_sgr_reset_and_style,
};

/// Default number of scrollback history lines retained by `AlacrittyVtEngine`.
pub const DEFAULT_SCROLLBACK_LIMIT: usize = 10_000;

/// Minimum internal `alacritty_terminal` scrollback limit when non-zero history is enabled,
/// ensuring safe `display_offset` delta measurement without saturation.
const MIN_INTERNAL_SCROLLBACK: usize = 4;

/// DEC 2026 begin/end synchronized update escape sequences and safety limits (matching `vte`).
const BSU_CSI: &[u8] = b"\x1b[?2026h";
const ESU_CSI: &[u8] = b"\x1b[?2026l";
const SYNC_UPDATE_TIMEOUT: Duration = Duration::from_millis(150);
const SYNC_BUFFER_SIZE: usize = 0x20_0000;

/// Disables `vte`'s internal opaque sync buffer so `AlacrittyVtEngine` can flush DEC 2026
/// bursts through the same chunked scrollback-accounting path as normal output.
#[derive(Default)]
struct NoopSyncTimeout;

impl Timeout for NoopSyncTimeout {
    fn set_timeout(&mut self, _duration: Duration) {}

    fn clear_timeout(&mut self) {}

    fn pending_timeout(&self) -> bool {
        false
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn trailing_prefix_len(buf: &[u8], needle: &[u8]) -> usize {
    let max_k = buf.len().min(needle.len().saturating_sub(1));
    for k in (1..=max_k).rev() {
        if buf.ends_with(&needle[..k]) {
            return k;
        }
    }
    0
}

#[derive(Debug, Clone, Copy)]
struct TermSize {
    cols: usize,
    rows: usize,
}

impl TermSize {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols: usize::from(cols).max(MIN_COLUMNS),
            rows: usize::from(rows).max(MIN_SCREEN_LINES),
        }
    }
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Clone)]
struct SharedEventSink {
    responses: Arc<Mutex<Vec<u8>>>,
    /// Packed `(cols << 16) | rows` for headless `TextAreaSizeRequest` replies.
    packed_size: Arc<AtomicU32>,
}

impl SharedEventSink {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            responses: Arc::new(Mutex::new(Vec::new())),
            packed_size: Arc::new(AtomicU32::new(pack_size(cols, rows))),
        }
    }

    fn set_size(&self, cols: u16, rows: u16) {
        self.packed_size
            .store(pack_size(cols, rows), Ordering::Relaxed);
    }

    fn take_responses(&self) -> Vec<u8> {
        let mut guard = self
            .responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *guard)
    }

    fn clear_responses(&self) {
        let mut guard = self
            .responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clear();
    }
}

fn pack_size(cols: u16, rows: u16) -> u32 {
    (u32::from(cols) << 16) | u32::from(rows)
}

fn unpack_size(packed: u32) -> (u16, u16) {
    ((packed >> 16) as u16, (packed & 0xFFFF) as u16)
}

fn default_rgb_for_color_index(index: usize) -> Rgb {
    match index {
        256 | 258 => Rgb {
            r: 0xe6,
            g: 0xed,
            b: 0xf3,
        }, // Foreground / Cursor
        257 => Rgb {
            r: 0x0d,
            g: 0x11,
            b: 0x17,
        }, // Background (dark)
        0 => Rgb {
            r: 0x0d,
            g: 0x11,
            b: 0x17,
        },
        1 => Rgb {
            r: 0xff,
            g: 0x7b,
            b: 0x72,
        },
        2 => Rgb {
            r: 0x3f,
            g: 0xb9,
            b: 0x50,
        },
        3 => Rgb {
            r: 0xd2,
            g: 0x99,
            b: 0x22,
        },
        4 => Rgb {
            r: 0x58,
            g: 0xa6,
            b: 0xff,
        },
        5 => Rgb {
            r: 0xbc,
            g: 0x8c,
            b: 0xff,
        },
        6 => Rgb {
            r: 0x39,
            g: 0xc5,
            b: 0xcf,
        },
        7 => Rgb {
            r: 0xb1,
            g: 0xba,
            b: 0xc4,
        },
        8 => Rgb {
            r: 0x6e,
            g: 0x76,
            b: 0x81,
        },
        9 => Rgb {
            r: 0xff,
            g: 0xa1,
            b: 0x98,
        },
        10 => Rgb {
            r: 0x56,
            g: 0xd3,
            b: 0x64,
        },
        11 => Rgb {
            r: 0xe3,
            g: 0xb3,
            b: 0x41,
        },
        12 => Rgb {
            r: 0x79,
            g: 0xc0,
            b: 0xff,
        },
        13 => Rgb {
            r: 0xd2,
            g: 0xa8,
            b: 0xff,
        },
        14 => Rgb {
            r: 0x56,
            g: 0xd4,
            b: 0xdd,
        },
        15 => Rgb {
            r: 0xf0,
            g: 0xf6,
            b: 0xfc,
        },
        _ => Rgb {
            r: 0xe6,
            g: 0xed,
            b: 0xf3,
        },
    }
}

impl EventListener for SharedEventSink {
    fn send_event(&self, event: Event) {
        let reply = match event {
            Event::PtyWrite(text) => Some(text),
            Event::ColorRequest(index, formatter) => {
                Some(formatter(default_rgb_for_color_index(index)))
            }
            Event::TextAreaSizeRequest(formatter) => {
                let (cols, rows) = unpack_size(self.packed_size.load(Ordering::Relaxed));
                Some(formatter(WindowSize {
                    num_lines: rows,
                    num_cols: cols,
                    cell_width: 8,
                    cell_height: 16,
                }))
            }
            _ => None,
        };
        if let Some(bytes) = reply {
            let mut guard = self
                .responses
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.extend_from_slice(bytes.as_bytes());
        }
    }
}

/// Pure-Rust `VtEngine` implementation powered by `alacritty_terminal 0.26`.
pub struct AlacrittyVtEngine {
    term: Term<SharedEventSink>,
    processor: Processor<NoopSyncTimeout>,
    sink: SharedEventSink,
    cols: u16,
    rows: u16,
    scrollback_limit: usize,
    internal_scrollback_limit: usize,
    history_end_line: u64,
    sync_deadline: Option<Instant>,
    sync_buf: Vec<u8>,
    bsu_pending: Vec<u8>,
    in_csi_seq: bool,
    pending_bare_esc: bool,
}

impl AlacrittyVtEngine {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self::with_scrollback(cols, rows, DEFAULT_SCROLLBACK_LIMIT)
    }

    pub fn with_scrollback(cols: u16, rows: u16, scrollback_limit: usize) -> Self {
        let size = TermSize::new(cols, rows);
        let eff_cols = size.cols as u16;
        let eff_rows = size.rows as u16;
        let internal_scrollback_limit = if scrollback_limit == 0 {
            0
        } else {
            // Keep internal scrollback larger than viewport height + 2 so even a full-screen
            // `ESC[2J` (`clear_viewport`) never saturates the `display_offset` scroll probe.
            scrollback_limit
                .max(size.rows.saturating_add(4))
                .max(MIN_INTERNAL_SCROLLBACK)
        };
        let sink = SharedEventSink::new(eff_cols, eff_rows);
        let config = Config {
            scrolling_history: internal_scrollback_limit,
            kitty_keyboard: true,
            ..Config::default()
        };
        let term = Term::new(config, &size, sink.clone());
        Self {
            term,
            processor: Processor::new(),
            sink,
            cols: eff_cols,
            rows: eff_rows,
            scrollback_limit,
            internal_scrollback_limit,
            history_end_line: 0,
            sync_deadline: None,
            sync_buf: Vec::new(),
            bsu_pending: Vec::new(),
            in_csi_seq: false,
            pending_bare_esc: false,
        }
    }

    /// Expose the active DEC 2026 synchronized update deadline, if one is pending.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.sync_deadline
    }

    /// Feed non-synchronized bytes while isolating alt-screen / viewport-clear / scroll-up
    /// escape sequences (`CSI ... h|l|J|S`, `ESC c`) and chunking newline bursts smaller than
    /// half the internal scrollback window so `history_end_line` is chunk-boundary independent.
    fn feed_unsynced_chunked(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let max_newlines_per_chunk = if self.internal_scrollback_limit >= 4 {
            (self.internal_scrollback_limit / 2).max(1)
        } else {
            usize::MAX
        };

        let mut idx = 0usize;

        if self.pending_bare_esc {
            self.pending_bare_esc = false;
            match bytes[0] {
                b'[' => {
                    self.advance_slice_and_account(&bytes[..1]);
                    self.in_csi_seq = true;
                    idx = 1;
                }
                b'c' => {
                    self.advance_slice_and_account(&bytes[..1]);
                    idx = 1;
                }
                _ => {}
            }
        }

        if self.in_csi_seq && idx < bytes.len() {
            if let Some(rel_fin) = bytes[idx..]
                .iter()
                .position(|&b| (0x40..=0x7e).contains(&b) || b == 0x1b)
            {
                let fin = idx + rel_fin;
                if bytes[fin] == 0x1b {
                    self.advance_slice_and_account(&bytes[idx..fin]);
                    self.in_csi_seq = false;
                    idx = fin;
                } else {
                    self.advance_slice_and_account(&bytes[idx..=fin]);
                    self.in_csi_seq = false;
                    idx = fin + 1;
                }
            } else {
                self.advance_slice_and_account(&bytes[idx..]);
                return;
            }
        }

        let mut start = idx;
        let mut newlines = 0usize;
        while idx < bytes.len() {
            let b = bytes[idx];
            if b == b'\n' {
                newlines += 1;
                if newlines >= max_newlines_per_chunk {
                    self.advance_slice_and_account(&bytes[start..=idx]);
                    start = idx + 1;
                    newlines = 0;
                }
                idx += 1;
                continue;
            }
            if b == 0x1b {
                if idx + 1 >= bytes.len() {
                    self.advance_slice_and_account(&bytes[start..idx]);
                    self.advance_slice_and_account(&bytes[idx..]);
                    self.pending_bare_esc = true;
                    return;
                }
                match bytes[idx + 1] {
                    b'[' => {
                        let scan_start = idx + 2;
                        let mut fin_opt = None;
                        for (off, &cb) in bytes[scan_start..].iter().enumerate() {
                            if (0x40..=0x7e).contains(&cb) || cb == 0x1b {
                                fin_opt = Some((scan_start + off, cb));
                                break;
                            }
                        }
                        match fin_opt {
                            None => {
                                // Incomplete CSI at chunk boundary: isolate prefix before ESC and
                                // track completion on the next chunk so alt-screen transitions
                                // cannot straddle primary lines.
                                self.advance_slice_and_account(&bytes[start..idx]);
                                self.advance_slice_and_account(&bytes[idx..]);
                                self.in_csi_seq = true;
                                return;
                            }
                            Some((fin, 0x1b)) => {
                                // Aborted CSI followed by another ESC.
                                idx = fin;
                                continue;
                            }
                            Some((fin, final_b)) => {
                                if matches!(final_b, b'h' | b'l' | b'J' | b'S') {
                                    self.advance_slice_and_account(&bytes[start..idx]);
                                    self.advance_slice_and_account(&bytes[idx..=fin]);
                                    start = fin + 1;
                                    newlines = 0;
                                }
                                idx = fin + 1;
                                continue;
                            }
                        }
                    }
                    b'c' => {
                        self.advance_slice_and_account(&bytes[start..idx]);
                        self.advance_slice_and_account(&bytes[idx..=idx + 1]);
                        start = idx + 2;
                        newlines = 0;
                        idx += 2;
                        continue;
                    }
                    _ => {
                        idx += 2;
                        continue;
                    }
                }
            }
            idx += 1;
        }
        if start < bytes.len() {
            self.advance_slice_and_account(&bytes[start..]);
        }
    }

    /// Advance one bounded slice while accurately accounting for lines scrolled into history,
    /// including after `history_size()` saturates at `internal_scrollback_limit`.
    fn advance_slice_and_account(&mut self, slice: &[u8]) {
        if slice.is_empty() {
            return;
        }
        let in_alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        if !in_alt && self.term.grid().display_offset() != 0 {
            self.term.scroll_display(Scroll::Bottom);
        }
        let before_hist = self.term.grid().history_size();
        // Mode toggles (`CSI ... h|l`) never scroll history; skipping the `display_offset`
        // probe prevents leaving `display_offset == 1` parked on the inactive primary grid
        // when `ESC[?1049h` swaps into the alternate screen.
        let is_mode_toggle =
            slice.starts_with(b"\x1b[") && matches!(slice.last(), Some(b'h' | b'l'));
        let probe_offset =
            !in_alt && !is_mode_toggle && self.internal_scrollback_limit >= 4 && before_hist > 0;
        let base_offset = if probe_offset {
            self.term.scroll_display(Scroll::Delta(1));
            self.term.grid().display_offset()
        } else {
            0
        };

        self.processor.advance(&mut self.term, slice);

        let after_alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let after_hist = self.term.grid().history_size();
        if probe_offset {
            let after_offset = self.term.grid().display_offset();
            if !after_alt {
                self.term.scroll_display(Scroll::Bottom);
            }
            if !after_alt && after_hist >= before_hist {
                let scrolled =
                    if after_hist > before_hist && after_hist < self.internal_scrollback_limit {
                        after_hist - before_hist
                    } else {
                        after_offset.saturating_sub(base_offset)
                    };
                self.history_end_line = self.history_end_line.saturating_add(scrolled as u64);
            }
        } else if !in_alt && !after_alt && after_hist > before_hist {
            self.history_end_line = self
                .history_end_line
                .saturating_add((after_hist - before_hist) as u64);
        }
    }

    fn read_row_cells(&self, line: Line) -> Vec<Cell> {
        let grid = self.term.grid();
        let cols = usize::from(self.cols);
        let row = &grid[line];
        let mut out = Vec::with_capacity(cols);
        for col in 0..cols {
            out.push(convert_cell(&row[Column(col)]));
        }
        out
    }

    fn retained_scrollback_len(&self) -> usize {
        self.term.grid().history_size().min(self.scrollback_limit)
    }
}

impl VtEngine for AlacrittyVtEngine {
    fn feed_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }

        let mut owned: Vec<u8>;
        let mut remaining: &[u8] = if self.sync_deadline.is_none() && !self.bsu_pending.is_empty() {
            owned = std::mem::take(&mut self.bsu_pending);
            owned.extend_from_slice(bytes);
            &owned
        } else {
            bytes
        };

        // Keep an owned buffer alive whenever an ESU flush splits remaining trailing bytes.
        let mut trailing_owned: Vec<u8>;

        loop {
            if remaining.is_empty() {
                break;
            }
            if self.sync_deadline.is_none() {
                if let Some(pos) = find_subslice(remaining, BSU_CSI) {
                    self.feed_unsynced_chunked(&remaining[..pos]);
                    self.sync_deadline = Some(Instant::now() + SYNC_UPDATE_TIMEOUT);
                    remaining = &remaining[pos + BSU_CSI.len()..];
                    continue;
                }
                let prefix_len = trailing_prefix_len(remaining, BSU_CSI);
                let split = remaining.len() - prefix_len;
                self.feed_unsynced_chunked(&remaining[..split]);
                if prefix_len > 0 {
                    self.bsu_pending.extend_from_slice(&remaining[split..]);
                }
                break;
            } else {
                if self.sync_buf.len().saturating_add(remaining.len()) >= SYNC_BUFFER_SIZE {
                    self.stop_sync();
                    continue;
                }
                let prev_len = self.sync_buf.len();
                self.sync_buf.extend_from_slice(remaining);
                let scan_from = prev_len.saturating_sub(BSU_CSI.len().saturating_sub(1));
                let window = &self.sync_buf[scan_from..];
                if let Some(rel_esu) = find_subslice(window, ESU_CSI) {
                    let esu_pos = scan_from + rel_esu;
                    let buf = std::mem::take(&mut self.sync_buf);
                    self.sync_deadline = None;
                    self.feed_unsynced_chunked(&buf[..esu_pos]);
                    trailing_owned = buf[esu_pos + ESU_CSI.len()..].to_vec();
                    remaining = &trailing_owned;
                    continue;
                }
                if find_subslice(window, BSU_CSI).is_some() {
                    self.sync_deadline = Some(Instant::now() + SYNC_UPDATE_TIMEOUT);
                }
                break;
            }
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let size = TermSize::new(cols, rows);
        let eff_cols = size.cols as u16;
        let eff_rows = size.rows as u16;
        let before_hist = self.term.grid().history_size();
        let in_alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        self.term.resize(size);
        self.cols = eff_cols;
        self.rows = eff_rows;
        self.sink.set_size(eff_cols, eff_rows);
        let after_hist = self.term.grid().history_size();
        if !in_alt && after_hist > before_hist {
            self.history_end_line = self
                .history_end_line
                .saturating_add((after_hist - before_hist) as u64);
        }
    }

    fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    fn reset(&mut self) {
        let size = TermSize::new(self.cols, self.rows);
        let config = Config {
            scrolling_history: self.internal_scrollback_limit,
            kitty_keyboard: true,
            ..Config::default()
        };
        self.sink.clear_responses();
        self.term = Term::new(config, &size, self.sink.clone());
        self.processor = Processor::new();
        self.history_end_line = 0;
        self.sync_deadline = None;
        self.sync_buf.clear();
        self.bsu_pending.clear();
        self.in_csi_seq = false;
        self.pending_bare_esc = false;
    }

    fn snapshot_cells(&self, scroll_offset: usize) -> ScreenSnapshot {
        let max_offset = self.retained_scrollback_len();
        let clamped_offset = scroll_offset.min(max_offset);
        let rows_usize = usize::from(self.rows);
        let mut cells = Vec::with_capacity(rows_usize);
        for row_idx in 0..rows_usize {
            let line = Line(row_idx as i32 - clamped_offset as i32);
            cells.push(self.read_row_cells(line));
        }
        let (cursor_col, cursor_row, cursor_visible) = self.cursor_pos();
        ScreenSnapshot {
            cols: self.cols,
            rows: self.rows,
            scroll_offset: clamped_offset,
            history_end_line: self.history_end_line,
            cursor_col,
            cursor_row,
            cursor_visible: cursor_visible && clamped_offset == 0,
            modes: self.modes(),
            cells,
        }
    }

    fn read_history_spans(&self, start_abs_line: u64, rows: u16) -> HistoryPage {
        let retained = self.retained_scrollback_len() as u64;
        let end = self.history_end_line;
        let earliest = end.saturating_sub(retained);
        let truncated = start_abs_line < earliest;
        let effective_start = start_abs_line.max(earliest);
        let count = u64::from(rows);
        let effective_end = effective_start.saturating_add(count).min(end);

        let mut out_rows = Vec::new();
        for abs_line in effective_start..effective_end {
            // abs_line == end - 1 maps to Line(-1); abs_line == earliest maps to Line(-(retained as i32)).
            let back = end - abs_line;
            let grid_line = Line(-(back as i32));
            let cells = self.read_row_cells(grid_line);
            out_rows.push(HistoryRow {
                abs_line,
                spans: cells_to_spans(&cells),
            });
        }

        HistoryPage {
            rows: out_rows,
            earliest_available_line: earliest,
            history_end_line: end,
            truncated,
        }
    }

    fn ansi_tail_for_guard(&self, bottom_rows: u16) -> String {
        let rows_usize = usize::from(self.rows);
        let take = usize::from(bottom_rows).min(rows_usize);
        let start_row = rows_usize.saturating_sub(take);
        let mut out = String::new();
        for (idx, row_idx) in (start_row..rows_usize).enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            let cells = self.read_row_cells(Line(row_idx as i32));
            let spans = cells_to_spans(&cells);
            let mut active_style = (Color::Default, Color::Default, CellAttrs::NONE);
            for span in spans {
                let next_style = (span.fg, span.bg, span.attrs);
                if next_style != active_style {
                    if next_style == (Color::Default, Color::Default, CellAttrs::NONE) {
                        out.push_str("\x1b[0m");
                    } else {
                        write_sgr_reset_and_style(&mut out, span.fg, span.bg, span.attrs);
                    }
                    active_style = next_style;
                }
                out.push_str(&span.text);
            }
            if active_style != (Color::Default, Color::Default, CellAttrs::NONE) {
                out.push_str("\x1b[0m");
            }
        }
        out
    }

    fn plain_text_viewport(&self) -> Vec<String> {
        let rows_usize = usize::from(self.rows);
        let mut lines = Vec::with_capacity(rows_usize);
        for row_idx in 0..rows_usize {
            let cells = self.read_row_cells(Line(row_idx as i32));
            let mut line = String::with_capacity(usize::from(self.cols));
            for cell in &cells {
                cell.push_grapheme(&mut line);
            }
            let trimmed_len = line.trim_end_matches(' ').len();
            line.truncate(trimmed_len);
            lines.push(line);
        }
        lines
    }

    fn scrollback_len(&self) -> usize {
        self.retained_scrollback_len()
    }

    fn history_end_line(&self) -> u64 {
        self.history_end_line
    }

    fn cursor_pos(&self) -> (u16, u16, bool) {
        let point = self.term.grid().cursor.point;
        let col = (point.column.0 as u16).min(self.cols.saturating_sub(1));
        let row = (point.line.0.max(0) as u16).min(self.rows.saturating_sub(1));
        let visible = self.term.mode().contains(TermMode::SHOW_CURSOR);
        (col, row, visible)
    }

    fn dirty_rows(&mut self) -> Vec<u16> {
        let rows_limit = self.rows;
        let dirty = match self.term.damage() {
            TermDamage::Full => (0..rows_limit).collect(),
            TermDamage::Partial(iter) => iter
                .filter_map(|bounds| {
                    let row = u16::try_from(bounds.line).ok()?;
                    (row < rows_limit).then_some(row)
                })
                .collect(),
        };
        self.term.reset_damage();
        dirty
    }

    fn modes(&self) -> TermModes {
        let m = *self.term.mode();
        let mut kitty_flags: u8 = 0;
        if m.contains(TermMode::DISAMBIGUATE_ESC_CODES) {
            kitty_flags |= 1 << 0;
        }
        if m.contains(TermMode::REPORT_EVENT_TYPES) {
            kitty_flags |= 1 << 1;
        }
        if m.contains(TermMode::REPORT_ALTERNATE_KEYS) {
            kitty_flags |= 1 << 2;
        }
        if m.contains(TermMode::REPORT_ALL_KEYS_AS_ESC) {
            kitty_flags |= 1 << 3;
        }
        if m.contains(TermMode::REPORT_ASSOCIATED_TEXT) {
            kitty_flags |= 1 << 4;
        }
        TermModes {
            alt_screen: m.contains(TermMode::ALT_SCREEN),
            application_cursor: m.contains(TermMode::APP_CURSOR),
            application_keypad: m.contains(TermMode::APP_KEYPAD),
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            focus_events: m.contains(TermMode::FOCUS_IN_OUT),
            mouse_report_click: m.contains(TermMode::MOUSE_REPORT_CLICK),
            mouse_drag: m.contains(TermMode::MOUSE_DRAG),
            mouse_motion: m.contains(TermMode::MOUSE_MOTION),
            sgr_mouse: m.contains(TermMode::SGR_MOUSE),
            kitty_keyboard_flags: kitty_flags,
            synchronized_output: self.sync_deadline.is_some(),
            show_cursor: m.contains(TermMode::SHOW_CURSOR),
        }
    }

    fn sync_modes(&mut self, modes: TermModes) {
        let mut seq = String::new();
        // Reset known DEC/Kitty modes first so toggled-off modes clear cleanly.
        seq.push_str("\x1b[?1l\x1b>\x1b[?2004l\x1b[?1004l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[=0u");
        if !modes.alt_screen && self.term.mode().contains(TermMode::ALT_SCREEN) {
            seq.push_str("\x1b[?1049l");
        }
        write_mode_sequences(&mut seq, modes);
        self.processor.advance(&mut self.term, seq.as_bytes());
    }

    fn render_ansi_snapshot(&self) -> Vec<u8> {
        let modes = self.modes();
        let (cursor_col, cursor_row, _) = self.cursor_pos();
        let mut out = String::with_capacity(usize::from(self.cols) * usize::from(self.rows) + 256);

        if modes.alt_screen {
            out.push_str("\x1b[?1049h");
        }
        out.push_str("\x1b[0m\x1b[2J\x1b[H");

        for row_idx in 0..usize::from(self.rows) {
            let cells = self.read_row_cells(Line(row_idx as i32));
            let spans = cells_to_spans(&cells);
            if !spans.is_empty() {
                let _ = write!(out, "\x1b[{};1H", row_idx + 1);
                let mut active_style = (Color::Default, Color::Default, CellAttrs::NONE);
                for span in spans {
                    let next_style = (span.fg, span.bg, span.attrs);
                    if next_style != active_style {
                        if next_style == (Color::Default, Color::Default, CellAttrs::NONE) {
                            out.push_str("\x1b[0m");
                        } else {
                            write_sgr_reset_and_style(&mut out, span.fg, span.bg, span.attrs);
                        }
                        active_style = next_style;
                    }
                    out.push_str(&span.text);
                }
                if active_style != (Color::Default, Color::Default, CellAttrs::NONE) {
                    out.push_str("\x1b[0m");
                }
            }
        }

        // Re-emit active DEC/Kitty modes (alt_screen already emitted above so it doesn't clear cells).
        let mut post_modes = modes;
        post_modes.alt_screen = false;
        write_mode_sequences(&mut out, post_modes);
        let _ = write!(out, "\x1b[{};{}H", cursor_row + 1, cursor_col + 1);
        out.into_bytes()
    }

    fn take_responses(&mut self) -> Vec<u8> {
        self.sink.take_responses()
    }

    fn stop_sync(&mut self) {
        if self.sync_deadline.is_none() && self.sync_buf.is_empty() {
            return;
        }
        self.sync_deadline = None;
        let buf = std::mem::take(&mut self.sync_buf);
        self.feed_unsynced_chunked(&buf);
    }
}

fn convert_color(c: AnsiColor) -> (Color, bool) {
    match c {
        AnsiColor::Spec(rgb) => (Color::Rgb(rgb.r, rgb.g, rgb.b), false),
        AnsiColor::Indexed(idx) => (Color::Indexed(idx), false),
        AnsiColor::Named(named) => match named {
            NamedColor::Black => (Color::Indexed(0), false),
            NamedColor::Red => (Color::Indexed(1), false),
            NamedColor::Green => (Color::Indexed(2), false),
            NamedColor::Yellow => (Color::Indexed(3), false),
            NamedColor::Blue => (Color::Indexed(4), false),
            NamedColor::Magenta => (Color::Indexed(5), false),
            NamedColor::Cyan => (Color::Indexed(6), false),
            NamedColor::White => (Color::Indexed(7), false),
            NamedColor::BrightBlack => (Color::Indexed(8), false),
            NamedColor::BrightRed => (Color::Indexed(9), false),
            NamedColor::BrightGreen => (Color::Indexed(10), false),
            NamedColor::BrightYellow => (Color::Indexed(11), false),
            NamedColor::BrightBlue => (Color::Indexed(12), false),
            NamedColor::BrightMagenta => (Color::Indexed(13), false),
            NamedColor::BrightCyan => (Color::Indexed(14), false),
            NamedColor::BrightWhite => (Color::Indexed(15), false),
            NamedColor::DimBlack => (Color::Indexed(0), true),
            NamedColor::DimRed => (Color::Indexed(1), true),
            NamedColor::DimGreen => (Color::Indexed(2), true),
            NamedColor::DimYellow => (Color::Indexed(3), true),
            NamedColor::DimBlue => (Color::Indexed(4), true),
            NamedColor::DimMagenta => (Color::Indexed(5), true),
            NamedColor::DimCyan => (Color::Indexed(6), true),
            NamedColor::DimWhite => (Color::Indexed(7), true),
            NamedColor::DimForeground => (Color::Default, true),
            NamedColor::Foreground
            | NamedColor::Background
            | NamedColor::Cursor
            | NamedColor::BrightForeground => (Color::Default, false),
        },
    }
}

fn convert_cell(cell: &AlacCell) -> Cell {
    let (fg, fg_dim) = convert_color(cell.fg);
    let (bg, _) = convert_color(cell.bg);
    let mut attrs = CellAttrs::empty();
    if cell.flags.contains(Flags::BOLD) {
        attrs.insert(CellAttrs::BOLD);
    }
    if cell.flags.contains(Flags::DIM) || fg_dim {
        attrs.insert(CellAttrs::DIM);
    }
    if cell.flags.contains(Flags::ITALIC) {
        attrs.insert(CellAttrs::ITALIC);
    }
    if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
        attrs.insert(CellAttrs::DOUBLE_UNDERLINE);
    } else if cell.flags.contains(Flags::UNDERCURL) {
        attrs.insert(CellAttrs::UNDERCURL);
    } else if cell.flags.intersects(Flags::ALL_UNDERLINES) {
        attrs.insert(CellAttrs::UNDERLINE);
    }
    if cell.flags.contains(Flags::INVERSE) {
        attrs.insert(CellAttrs::INVERSE);
    }
    if cell.flags.contains(Flags::HIDDEN) {
        attrs.insert(CellAttrs::HIDDEN);
    }
    if cell.flags.contains(Flags::STRIKEOUT) {
        attrs.insert(CellAttrs::STRIKETHROUGH);
    }

    let width = if cell
        .flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    {
        0
    } else if cell.flags.contains(Flags::WIDE_CHAR) {
        2
    } else {
        1
    };

    let zerowidth = cell
        .zerowidth()
        .filter(|zw| !zw.is_empty())
        .map(|zw| zw.iter().copied().collect::<String>());

    Cell {
        ch: cell.c,
        zerowidth,
        fg,
        bg,
        attrs,
        width,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_text_cursor_and_dim_guard_tail() {
        let mut vt = AlacrittyVtEngine::new(80, 10);
        vt.feed_bytes(b"hello orbit\r\n\xe2\x80\xba \x1b[2mAsk Codex anything\x1b[0m");
        let lines = vt.plain_text_viewport();
        assert_eq!(lines[0], "hello orbit");
        assert_eq!(lines[1], "› Ask Codex anything");
        let tail = vt.ansi_tail_for_guard(10);
        assert!(tail.contains("\x1b[0;2mAsk Codex anything\x1b[0m"));
    }

    #[test]
    fn dsr_da_and_color_queries_produce_responses() {
        let mut vt = AlacrittyVtEngine::new(80, 24);
        vt.feed_bytes(b"\x1b[6n\x1b[c\x1b]10;?\x07\x1b]11;?\x07");
        let resp = String::from_utf8(vt.take_responses()).unwrap();
        assert!(resp.contains("\x1b[1;1R"), "missing DSR reply: {resp:?}");
        assert!(resp.contains("\x1b[?6"), "missing DA1 reply: {resp:?}");
        assert!(resp.contains("]10;rgb:"), "missing OSC 10 reply: {resp:?}");
        assert!(resp.contains("]11;rgb:"), "missing OSC 11 reply: {resp:?}");
        assert!(vt.take_responses().is_empty());
    }

    #[test]
    fn monotonic_scrollback_eviction_and_span_stitching() {
        let mut vt = AlacrittyVtEngine::with_scrollback(40, 4, 10);
        let mut burst = String::new();
        for i in 0..50 {
            let _ = writeln!(burst, "line-{i:03}");
        }
        vt.feed_bytes(burst.replace('\n', "\r\n").as_bytes());
        assert_eq!(vt.scrollback_len(), 10);
        // 50 newlines in a 4-row viewport scrolls 47 lines off the top (last empty prompt row stays in viewport).
        assert_eq!(vt.history_end_line(), 47);

        let page = vt.read_history_spans(0, 5);
        assert!(page.truncated);
        assert_eq!(page.earliest_available_line, 37);
        assert_eq!(page.history_end_line, 47);
        assert_eq!(page.rows.len(), 5);
        assert_eq!(page.rows[0].abs_line, 37);
        assert_eq!(page.rows[0].spans[0].text, "line-037");
    }

    #[test]
    fn render_ansi_snapshot_roundtrips_screen_cursor_and_modes() {
        let mut src = AlacrittyVtEngine::new(60, 12);
        src.feed_bytes(
            b"\x1b[?1049h\x1b[?2004h\x1b[?1h\x1b[>1u\x1b[?1000h\x1b[?1006h\x1b[3;5H\x1b[1;38;2;10;200;50mOK\x1b[0m \xe4\xb8\xad\xe6\x96\x87",
        );
        let snap = src.render_ansi_snapshot();

        let mut dst = AlacrittyVtEngine::new(60, 12);
        dst.feed_bytes(&snap);
        assert_eq!(dst.plain_text_viewport(), src.plain_text_viewport());
        assert_eq!(dst.cursor_pos(), src.cursor_pos());
        assert_eq!(dst.modes(), src.modes());
        assert!(dst.modes().alt_screen);
        assert!(dst.modes().bracketed_paste);
        assert!(dst.modes().application_cursor);
        assert_eq!(dst.modes().kitty_keyboard_flags, 1);
    }

    #[test]
    fn dec_2026_sync_update_and_stop_sync_flush() {
        let mut vt = AlacrittyVtEngine::new(40, 6);
        vt.feed_bytes(b"\x1b[?2026hbuffered_frame");
        assert!(vt.modes().synchronized_output);
        assert_eq!(vt.plain_text_viewport()[0], "");
        vt.stop_sync();
        assert!(!vt.modes().synchronized_output);
        assert_eq!(vt.plain_text_viewport()[0], "buffered_frame");
    }

    #[test]
    fn dec_2026_sync_burst_scrollback_accounting_with_eviction_and_split_markers() {
        // 40-line sync burst flushed via stop_sync() with scrollback_limit = 10.
        let mut vt = AlacrittyVtEngine::with_scrollback(40, 4, 10);
        vt.feed_bytes(b"\x1b[?20");
        vt.feed_bytes(b"26h");
        assert!(vt.modes().synchronized_output);
        let mut burst = String::new();
        for i in 0..40 {
            let _ = write!(burst, "sync-{i:02}\r\n");
        }
        vt.feed_bytes(burst.as_bytes());
        vt.stop_sync();
        assert!(!vt.modes().synchronized_output);
        assert_eq!(vt.history_end_line(), 37);
        assert_eq!(vt.scrollback_len(), 10);
        let page = vt.read_history_spans(0, 3);
        assert!(page.truncated);
        assert_eq!(page.earliest_available_line, 27);
        assert_eq!(page.rows[0].spans[0].text, "sync-27");

        // Natural ESU split across feed_bytes() boundaries with pre-existing history.
        let mut pre = AlacrittyVtEngine::with_scrollback(40, 4, 10);
        for i in 0..10 {
            pre.feed_bytes(format!("pre-{i:02}\r\n").as_bytes());
        }
        assert_eq!(pre.history_end_line(), 7);
        pre.feed_bytes(b"\x1b[?2026h");
        pre.feed_bytes(burst.as_bytes());
        pre.feed_bytes(b"\x1b[?20");
        pre.feed_bytes(b"26l");
        assert!(!pre.modes().synchronized_output);
        assert_eq!(pre.history_end_line(), 47);
        assert_eq!(pre.scrollback_len(), 10);
        let pre_page = pre.read_history_spans(0, 1);
        assert_eq!(pre_page.earliest_available_line, 37);
        assert_eq!(pre_page.rows[0].spans[0].text, "sync-27");
    }

    #[test]
    fn alt_screen_crossing_and_clear_viewport_are_chunk_boundary_independent() {
        // Repro: primary scroll lines + alt-screen entry in one feed_bytes call.
        let mut vt = AlacrittyVtEngine::with_scrollback(40, 4, 100);
        for i in 0..10 {
            vt.feed_bytes(format!("p-{i:02}\r\n").as_bytes());
        }
        assert_eq!(vt.history_end_line(), 7);
        vt.feed_bytes(b"x1\r\nx2\r\nx3\r\nx4\r\n\x1b[?1049hALT-BODY");
        assert!(vt.modes().alt_screen);
        assert_eq!(vt.history_end_line(), 11);

        // Leaving alt screen + ED2 clear_viewport + trailing lines in one call.
        vt.feed_bytes(b"\x1b[?1049l\x1b[2Jafter1\r\nafter2\r\n");
        assert!(!vt.modes().alt_screen);
        let expected_end = vt.history_end_line();
        assert!(expected_end > 11);

        // Whole-stream vs 1-byte-at-a-time streaming must yield identical history_end_line.
        let mut stream = Vec::new();
        for i in 0..10 {
            stream.extend_from_slice(format!("p-{i:02}\r\n").as_bytes());
        }
        stream.extend_from_slice(
            b"x1\r\nx2\r\nx3\r\nx4\r\n\x1b[?1049hALT-BODY\r\n\x1b[?1049l\x1b[2Jafter1\r\nafter2\r\n",
        );

        let mut single = AlacrittyVtEngine::with_scrollback(40, 4, 10);
        single.feed_bytes(&stream);

        let mut byte_by_byte = AlacrittyVtEngine::with_scrollback(40, 4, 10);
        for &b in &stream {
            byte_by_byte.feed_bytes(&[b]);
        }

        assert_eq!(single.history_end_line(), expected_end);
        assert_eq!(byte_by_byte.history_end_line(), single.history_end_line());
        assert_eq!(
            byte_by_byte.plain_text_viewport(),
            single.plain_text_viewport()
        );
        assert_eq!(
            byte_by_byte.read_history_spans(0, 10),
            single.read_history_spans(0, 10)
        );
    }
}
