//! P1.0 `orbit-vt` invariant suite covering terminal query replies, grapheme
//! cells + resize reflow, high-throughput scrollback accounting, DEC/Kitty
//! modes + ANSI snapshot round-trip, DEC 2026 synchronized output, and damage
//! tracking.

use std::fmt::Write as _;

use orbit_vt::{AlacrittyVtEngine, Color, TermModes, VtEngine};

fn feed(vt: &mut AlacrittyVtEngine, text: &str) {
    vt.feed_bytes(text.as_bytes());
}

fn response_string(vt: &mut AlacrittyVtEngine) -> String {
    let bytes = vt.take_responses();
    assert!(
        !bytes.is_empty(),
        "expected terminal query response bytes, got none"
    );
    String::from_utf8(bytes).expect("query responses must be valid UTF-8")
}

fn non_spacer_graphemes(vt: &AlacrittyVtEngine) -> String {
    let snap = vt.snapshot_cells(0);
    let mut out = String::new();
    for row in snap.cells {
        for cell in row {
            cell.push_grapheme(&mut out);
        }
    }
    out
}

/// Concatenate retained scrollback history plus the visible viewport so reflow
/// that pushes/pulls lines across the viewport boundary is still lossless.
fn full_retained_text(vt: &AlacrittyVtEngine) -> String {
    let mut out = String::new();
    let page = vt.read_history_spans(0, u16::MAX);
    for row in page.rows {
        for span in row.spans {
            out.push_str(&span.text);
        }
    }
    for line in vt.plain_text_viewport() {
        out.push_str(&line);
    }
    out
}

fn assert_wide_spacer_invariants(vt: &AlacrittyVtEngine, context: &str) {
    let snap = vt.snapshot_cells(0);
    for (row_idx, row) in snap.cells.iter().enumerate() {
        for (col_idx, cell) in row.iter().enumerate() {
            assert!(
                cell.width <= 2,
                "{context}: invalid cell width {} at row {row_idx} col {col_idx}",
                cell.width
            );
            if cell.width == 2 {
                let next = row.get(col_idx + 1).unwrap_or_else(|| {
                    panic!("{context}: wide cell at row {row_idx} col {col_idx} has no spacer")
                });
                assert_eq!(
                    next.width, 0,
                    "{context}: width==2 cell at row {row_idx} col {col_idx} must be followed by width==0 spacer"
                );
            }
        }
    }
}

#[test]
fn terminal_queries_dsr_da1_da2_csi14_18t_osc10_11() {
    let mut vt = AlacrittyVtEngine::new(80, 24);

    // DSR (CSI 6n) reports 1-based cursor position.
    feed(&mut vt, "\x1b[6;10H\x1b[6n");
    let dsr = response_string(&mut vt);
    assert!(dsr.contains("\x1b[6;10R"), "unexpected DSR reply: {dsr:?}");
    assert!(vt.take_responses().is_empty(), "responses must drain");

    // DA1 (CSI c).
    feed(&mut vt, "\x1b[c");
    let da1 = response_string(&mut vt);
    assert!(da1.contains("\x1b[?6c"), "unexpected DA1 reply: {da1:?}");

    // DA2 (CSI > c).
    feed(&mut vt, "\x1b[>c");
    let da2 = response_string(&mut vt);
    assert!(
        da2.starts_with("\x1b[>0;") && da2.ends_with('c'),
        "unexpected DA2 reply: {da2:?}"
    );

    // CSI 18t (text area size in characters).
    feed(&mut vt, "\x1b[18t");
    let size_chars = response_string(&mut vt);
    assert_eq!(size_chars, "\x1b[8;24;80t");

    // CSI 14t (text area size in pixels; cell 8x16 in our headless sink).
    feed(&mut vt, "\x1b[14t");
    let size_pixels = response_string(&mut vt);
    assert_eq!(size_pixels, "\x1b[4;384;640t");

    // OSC 10 (foreground) / OSC 11 (background) color queries.
    feed(&mut vt, "\x1b]10;?\x07\x1b]11;?\x07");
    let colors = response_string(&mut vt);
    assert!(
        colors.contains("]10;rgb:"),
        "missing OSC 10 foreground reply: {colors:?}"
    );
    assert!(
        colors.contains("]11;rgb:"),
        "missing OSC 11 background reply: {colors:?}"
    );
    assert!(vt.take_responses().is_empty(), "responses must drain");

    // Responses remain empty when no queries were sent.
    feed(&mut vt, "plain output\r\n");
    assert!(vt.take_responses().is_empty());
}

#[test]
fn grapheme_cells_wide_cjk_zwj_variation_selectors_combining_and_reflow() {
    // Wide CJK: each glyph produces a width==2 cell followed by a width==0 spacer.
    let mut cjk = AlacrittyVtEngine::new(20, 6);
    feed(&mut cjk, "中文测试");
    assert_wide_spacer_invariants(&cjk, "cjk initial");
    {
        let snap = cjk.snapshot_cells(0);
        let row = &snap.cells[0];
        for (idx, cell) in row.iter().enumerate().take(8) {
            if idx % 2 == 0 {
                assert_eq!(cell.width, 2, "wide cell at col {idx}");
                assert!(!cell.is_wide_spacer());
            } else {
                assert_eq!(cell.width, 0, "spacer cell at col {idx}");
                assert!(cell.is_wide_spacer());
                assert_eq!(cell.grapheme_string(), "");
            }
        }
        assert_eq!(row[0].grapheme_string(), "中");
        assert_eq!(row[2].grapheme_string(), "文");
        assert_eq!(row[4].grapheme_string(), "测");
        assert_eq!(row[6].grapheme_string(), "试");
    }

    // ZWJ emoji family sequence preserves every scalar + zero-width joiner.
    let mut zwj = AlacrittyVtEngine::new(20, 6);
    feed(&mut zwj, "👨‍👩‍👧‍👦");
    assert_wide_spacer_invariants(&zwj, "zwj");
    assert_eq!(non_spacer_graphemes(&zwj).trim_end(), "👨‍👩‍👧‍👦");
    {
        let snap = zwj.snapshot_cells(0);
        let row = &snap.cells[0];
        assert_eq!(row[0].width, 2, "ZWJ family starts with wide cell");
        assert_eq!(
            row[1].width, 0,
            "ZWJ family leading cell followed by spacer"
        );
        let first = row[0].grapheme_string();
        assert!(
            first.contains('\u{200d}'),
            "ZWJ scalar must be preserved in zerowidth: {first:?}"
        );
    }

    // Variation selectors and combining marks attach to their base cell.
    let mut marks = AlacrittyVtEngine::new(30, 6);
    feed(&mut marks, "⚠️⚡ e\u{0301}");
    let snap = marks.snapshot_cells(0);
    let row = &snap.cells[0];
    let rendered: String = row.iter().map(|c| c.grapheme_string()).collect();
    assert!(
        rendered.starts_with("⚠️⚡ e\u{0301}"),
        "variation selectors / combining marks lost: {rendered:?}"
    );
    let base_e = row
        .iter()
        .find(|cell| cell.ch == 'e')
        .expect("base 'e' cell");
    assert_eq!(base_e.zerowidth.as_deref(), Some("\u{0301}"));
    assert_eq!(base_e.width, 1);
    assert_eq!(base_e.grapheme_string(), "e\u{0301}");
    let warn = row
        .iter()
        .find(|cell| cell.ch == '⚠')
        .expect("warning glyph cell");
    assert!(
        warn.zerowidth
            .as_deref()
            .is_some_and(|zw| zw.contains('\u{fe0f}')),
        "VS16 must be preserved as zerowidth: {warn:?}"
    );

    // Resize reflow: wide -> narrow -> wide preserves text and width/spacer invariants.
    let mut reflow = AlacrittyVtEngine::new(20, 4);
    let original = "中文测试中文测试中文测试";
    feed(&mut reflow, original);
    assert_wide_spacer_invariants(&reflow, "reflow wide initial");
    assert_eq!(non_spacer_graphemes(&reflow).trim_end(), original);
    let initial_end = reflow.history_end_line();

    reflow.resize(10, 4);
    assert_wide_spacer_invariants(&reflow, "reflow narrowed to 10x4");
    let narrow_snap = reflow.snapshot_cells(0);
    assert_eq!(narrow_snap.cols, 10);
    assert_eq!(narrow_snap.rows, 4);
    // Alacritty reflow may push a line across the viewport/history boundary while
    // preserving every glyph; the combined retained text must be lossless.
    assert_eq!(full_retained_text(&reflow).trim_end(), original);
    assert!(reflow.history_end_line() >= initial_end);
    for row in &narrow_snap.cells {
        for (col_idx, cell) in row.iter().enumerate() {
            if cell.width == 2 {
                assert_eq!(row[col_idx + 1].width, 0);
            }
        }
    }
    assert_eq!(narrow_snap.cells[0][0].width, 2);
    assert_eq!(narrow_snap.cells[0][1].width, 0);

    reflow.resize(20, 4);
    assert_wide_spacer_invariants(&reflow, "reflow re-widened");
    assert_eq!(full_retained_text(&reflow).trim_end(), original);
    assert!(reflow.history_end_line() >= initial_end);
    let wide_again = reflow.snapshot_cells(0);
    assert_eq!(wide_again.cols, 20);
    // Re-widening pulls the wrapped line back into the viewport: 10 glyphs on
    // row 0 (exactly 20 columns), 2 glyphs on row 1, and column 4+ is blank.
    assert_eq!(wide_again.cells[0][18].width, 2);
    assert_eq!(wide_again.cells[0][19].width, 0);
    assert_eq!(wide_again.cells[1][0].width, 2);
    assert_eq!(wide_again.cells[1][1].width, 0);
    assert_eq!(
        wide_again.cells[1][4].width, 1,
        "row 1 after 2 glyphs is blank"
    );
    assert_eq!(wide_again.cells[1][0].width, 2);
    assert_eq!(wide_again.cells[1][1].width, 0);
    assert_eq!(
        wide_again.cells[1][4].width, 1,
        "row 1 after 2 glyphs is blank"
    );
}

#[test]
fn high_throughput_burst_scrollback_eviction_and_history_spans() {
    let cols = 40u16;
    let rows = 5u16;
    let limit = 100usize;
    let total_lines = 5_200u64;

    let mut vt = AlacrittyVtEngine::with_scrollback(cols, rows, limit);
    let mut burst = String::new();
    for i in 0..total_lines {
        let _ = write!(burst, "line-{i:05}\r\n");
    }

    let mut prev_end = vt.history_end_line();
    for chunk in burst.as_bytes().chunks(4096) {
        vt.feed_bytes(chunk);
        let end = vt.history_end_line();
        assert!(
            end >= prev_end,
            "history_end_line must be monotonic: {prev_end} -> {end}"
        );
        prev_end = end;
    }

    // N newlines on an R-row viewport scroll off N - (R - 1) lines into history.
    let expected_end = total_lines - u64::from(rows - 1);
    assert_eq!(vt.history_end_line(), expected_end);
    assert_eq!(vt.scrollback_len(), limit);
    let expected_earliest = expected_end - limit as u64;

    // Truncated boundary page: request from 0 clamps to earliest retained line.
    let page = vt.read_history_spans(0, 5);
    assert!(page.truncated);
    assert_eq!(page.earliest_available_line, expected_earliest);
    assert_eq!(page.history_end_line, expected_end);
    assert_eq!(page.rows.len(), 5);
    for (offset, row) in page.rows.iter().enumerate() {
        let abs = expected_earliest + offset as u64;
        assert_eq!(row.abs_line, abs);
        assert_eq!(row.spans.len(), 1);
        assert_eq!(row.spans[0].text, format!("line-{abs:05}"));
        assert_eq!(row.spans[0].fg, Color::Default);
    }

    // Mid-history page is not truncated.
    let mid = vt.read_history_spans(5100, 5);
    assert!(!mid.truncated);
    assert_eq!(mid.rows.len(), 5);
    assert_eq!(mid.rows[0].abs_line, 5100);
    assert_eq!(mid.rows[0].spans[0].text, "line-05100");
    assert_eq!(mid.rows[4].abs_line, 5104);
    assert_eq!(mid.rows[4].spans[0].text, "line-05104");

    // Request past the last retained line clamps to history_end_line.
    let clamped = vt.read_history_spans(5190, 100);
    assert!(!clamped.truncated);
    assert_eq!(clamped.rows.len(), 6);
    assert_eq!(clamped.rows[5].abs_line, 5195);
    assert_eq!(clamped.rows[5].spans[0].text, "line-05195");

    // Empty page at the live edge.
    let empty = vt.read_history_spans(expected_end, 5);
    assert!(!empty.truncated);
    assert!(empty.rows.is_empty());
    assert_eq!(empty.earliest_available_line, expected_earliest);
    assert_eq!(empty.history_end_line, expected_end);

    // Span compression: identical adjacent styles collapse into one span; mixed styles split.
    let mut styled = AlacrittyVtEngine::with_scrollback(30, 3, 50);
    let mut s = String::new();
    s.push_str("\x1b[31mAAAAAAAAAAAAAAAAAAAA\x1b[0m\r\n");
    s.push_str("PLAIN\r\n");
    s.push_str("\x1b[31mRRR\x1b[32mGGG\x1b[0m\r\n");
    s.push_str("fourth\r\n");
    s.push_str("fifth\r\n");
    feed(&mut styled, &s);
    assert_eq!(styled.history_end_line(), 3);
    let span_page = styled.read_history_spans(0, 3);
    assert!(!span_page.truncated);
    assert_eq!(span_page.rows.len(), 3);
    let red_line = &span_page.rows[0].spans;
    assert_eq!(red_line.len(), 1, "uniform red run compresses to one span");
    assert_eq!(red_line[0].text, "AAAAAAAAAAAAAAAAAAAA");
    assert_eq!(red_line[0].fg, Color::Indexed(1));
    let plain_line = &span_page.rows[1].spans;
    assert_eq!(plain_line.len(), 1);
    assert_eq!(plain_line[0].text, "PLAIN");
    assert_eq!(plain_line[0].fg, Color::Default);
    let mixed_line = &span_page.rows[2].spans;
    assert_eq!(mixed_line.len(), 2, "style change splits spans");
    assert_eq!(mixed_line[0].text, "RRR");
    assert_eq!(mixed_line[0].fg, Color::Indexed(1));
    assert_eq!(mixed_line[1].text, "GGG");
    assert_eq!(mixed_line[1].fg, Color::Indexed(2));

    // Trailing blank cells are trimmed from history spans.
    let mut trailing = AlacrittyVtEngine::with_scrollback(30, 2, 10);
    feed(&mut trailing, "TRAIL   \r\nsecond\r\nthird\r\n");
    let trailing_page = trailing.read_history_spans(0, 1);
    assert_eq!(trailing_page.rows[0].spans.len(), 1);
    assert_eq!(trailing_page.rows[0].spans[0].text, "TRAIL");
}

#[test]
fn alt_screen_dec_kitty_modes_snapshot_roundtrip_and_sync_modes_clearing() {
    let mut src = AlacrittyVtEngine::new(60, 12);
    feed(&mut src, "PRIMARY-BEFORE-ALT\r\n");

    // DEC/Kitty modes: ?1049h then ?1h, ?2004h, ?1004h, ?1000h, ?1006h, >1u..>31u, ?25l.
    // Enter alt screen before pushing the Kitty keyboard stack (alt-screen swap swaps stacks).
    feed(
        &mut src,
        "\x1b[?1049h\x1b[?1h\x1b[?2004h\x1b[?1004h\x1b[?1000h\x1b[?1006h\x1b[>31u\x1b[?25l",
    );
    feed(
        &mut src,
        "\x1b[3;5H\x1b[1;38;2;10;200;50mOK\x1b[0m 中文 \x1b[2mDIM\x1b[0m",
    );
    {
        let modes = src.modes();
        assert!(modes.alt_screen);
        assert!(modes.application_cursor);
        assert!(modes.bracketed_paste);
        assert!(modes.focus_events);
        assert!(modes.mouse_report_click);
        assert!(modes.sgr_mouse);
        assert_eq!(modes.kitty_keyboard_flags, 31);
        assert!(!modes.show_cursor);
        assert!(!modes.synchronized_output);
        let (_, _, visible) = src.cursor_pos();
        assert!(!visible, "cursor hidden via ?25l");
    }

    // Snapshot round-trip into a fresh mirror engine.
    let snap_bytes = src.render_ansi_snapshot();
    let mut dst = AlacrittyVtEngine::new(60, 12);
    dst.feed_bytes(&snap_bytes);
    assert_eq!(dst.plain_text_viewport(), src.plain_text_viewport());
    assert_eq!(dst.cursor_pos(), src.cursor_pos());
    assert_eq!(dst.modes(), src.modes());
    assert_eq!(
        dst.snapshot_cells(0).cells,
        src.snapshot_cells(0).cells,
        "ANSI snapshot must round-trip styled cells"
    );
    assert!(
        dst.plain_text_viewport()
            .iter()
            .any(|l| l.contains("OK 中文 DIM"))
    );

    // Leave alt screen: primary content returns, alt flag clears, round-trip still matches.
    feed(&mut src, "\x1b[?1049l");
    assert!(!src.modes().alt_screen);
    assert!(
        src.plain_text_viewport()[0].starts_with("PRIMARY-BEFORE-ALT"),
        "primary screen must be restored: {:?}",
        src.plain_text_viewport()[0]
    );
    let primary_snap = src.render_ansi_snapshot();
    let mut primary_dst = AlacrittyVtEngine::new(60, 12);
    primary_dst.feed_bytes(&primary_snap);
    assert_eq!(primary_dst.plain_text_viewport(), src.plain_text_viewport());
    assert_eq!(primary_dst.modes(), src.modes());
    assert_eq!(primary_dst.cursor_pos(), src.cursor_pos());

    // sync_modes() clears previously enabled modes back to the target post-reset state.
    let mut sync_vt = AlacrittyVtEngine::new(60, 12);
    feed(
        &mut sync_vt,
        "\x1b[?1049h\x1b[?1h\x1b[?2004h\x1b[?1004h\x1b[?1000h\x1b[?1006h\x1b[>31u\x1b[?25l",
    );
    assert_eq!(sync_vt.modes().kitty_keyboard_flags, 31);
    let cleared = TermModes::default();
    sync_vt.sync_modes(cleared);
    assert_eq!(
        sync_vt.modes(),
        cleared,
        "sync_modes(default) must clear all toggled DEC/Kitty modes"
    );

    // sync_modes() can selectively reconstruct alt screen, paste, sgr mouse, kitty flags, cursor.
    let target = TermModes {
        alt_screen: true,
        application_cursor: false,
        application_keypad: false,
        bracketed_paste: true,
        focus_events: false,
        mouse_report_click: false,
        mouse_drag: false,
        mouse_motion: false,
        sgr_mouse: true,
        kitty_keyboard_flags: 21,
        synchronized_output: false,
        show_cursor: false,
    };
    sync_vt.sync_modes(target);
    assert_eq!(sync_vt.modes(), target);

    // Toggling alt_screen back off leaves alt screen cleanly.
    let mut off = target;
    off.alt_screen = false;
    off.show_cursor = true;
    sync_vt.sync_modes(off);
    assert_eq!(sync_vt.modes(), off);
}

#[test]
fn dec_2026_sync_burst_scrollback_accounting_stop_sync_and_reset() {
    // Synchronized output burst flushed via stop_sync() must account scrollback exactly.
    let mut vt = AlacrittyVtEngine::with_scrollback(40, 4, 10);
    feed(&mut vt, "\x1b[?2026h");
    assert!(
        vt.modes().synchronized_output,
        "DEC 2026 sync mode must be tracked"
    );
    let mut burst = String::new();
    for i in 0..40 {
        let _ = write!(burst, "sync-{i:02}\r\n");
    }
    feed(&mut vt, &burst);
    vt.stop_sync();
    assert!(
        !vt.modes().synchronized_output,
        "stop_sync must end synchronized output"
    );
    assert_eq!(vt.history_end_line(), 40 - 4 + 1);
    assert_eq!(vt.scrollback_len(), 10);
    let page = vt.read_history_spans(0, 3);
    assert!(page.truncated);
    assert_eq!(page.earliest_available_line, 37 - 10);
    assert_eq!(page.rows.len(), 3);
    assert_eq!(page.rows[0].abs_line, 27);
    assert_eq!(page.rows[0].spans[0].text, "sync-27");
    assert_eq!(page.rows[2].abs_line, 29);
    assert_eq!(page.rows[2].spans[0].text, "sync-29");

    // Natural terminator ESC[?2026l flushes and accounts scrollback as well.
    let mut natural = AlacrittyVtEngine::with_scrollback(40, 4, 50);
    let mut frame = String::from("\x1b[?2026h");
    for i in 0..10 {
        let _ = write!(frame, "nat-{i:02}\r\n");
    }
    frame.push_str("\x1b[?2026l");
    feed(&mut natural, &frame);
    assert!(!natural.modes().synchronized_output);
    assert_eq!(natural.history_end_line(), 10 - 4 + 1);
    let viewport = natural.plain_text_viewport();
    assert_eq!(viewport[0], "nat-07");
    assert_eq!(viewport[1], "nat-08");
    assert_eq!(viewport[2], "nat-09");
    assert_eq!(viewport[3], "");

    // reset() clears synchronized state, modes, responses, scrollback, and screen content.
    let mut dirty = AlacrittyVtEngine::with_scrollback(40, 4, 20);
    // Query replies are generated before entering synchronized output so they stay
    // queued (unread) in the sink until reset() discards them.
    feed(
        &mut dirty,
        "\x1b[?1049h\x1b[?2004h\x1b[>5u\x1b[?25l\x1b[6n\x1b[c",
    );
    feed(&mut dirty, "\x1b[?2026hbuffered content\r\nmore\r\n");
    dirty.reset();
    assert_eq!(dirty.modes(), TermModes::default());
    assert_eq!(dirty.history_end_line(), 0);
    assert_eq!(dirty.scrollback_len(), 0);
    assert_eq!(dirty.cursor_pos(), (0, 0, true));
    assert!(dirty.take_responses().is_empty());
    let viewport = dirty.plain_text_viewport();
    assert!(viewport.iter().all(|line| line.is_empty()), "{viewport:?}");
    assert!(
        dirty.snapshot_cells(0).cells.iter().all(|row| row
            .iter()
            .all(|cell| cell.ch == ' ' && cell.width == 1 && cell.attrs.is_empty())),
        "reset must clear visible cells"
    );

    // Engine remains usable after reset.
    feed(&mut dirty, "fresh-after-reset\r\n");
    assert_eq!(dirty.plain_text_viewport()[0], "fresh-after-reset");
}

#[test]
fn alt_screen_chunk_boundary_scrollback_accounting() {
    // Same byte stream must produce identical scrollback accounting regardless of
    // where `feed_bytes` chunk boundaries fall across alt-screen transitions.
    let mut chunked = AlacrittyVtEngine::with_scrollback(40, 4, 100);
    let mut primary = String::new();
    for i in 0..10 {
        let _ = write!(primary, "p{i:02}\r\n");
    }
    feed(&mut chunked, &primary);
    assert_eq!(chunked.history_end_line(), 7);

    // A chunk crossing primary -> alt screen must still account primary scrolls.
    feed(&mut chunked, "x1\r\nx2\r\nx3\r\nx4\r\n\x1b[?1049h");
    assert_eq!(
        chunked.history_end_line(),
        11,
        "scrolls before alt-screen enter must be accounted"
    );

    // Alt-screen drawing and leaving must not disturb primary history accounting.
    feed(&mut chunked, "\x1b[2J\x1b[HALT\r\n\x1b[?1049l");
    assert_eq!(chunked.history_end_line(), 11);

    // Primary ED2 (`\x1b[2J`) clear_viewport pushes non-empty viewport lines (x2,x3,x4)
    // into scrollback; a chunk starting in alt and ending in primary must count them.
    feed(&mut chunked, "\x1b[2J\x1b[Hfinal\r\n");
    assert_eq!(
        chunked.history_end_line(),
        14,
        "ED2 clear_viewport scrolls after alt-screen exit must be accounted"
    );
    let page = chunked.read_history_spans(0, 20);
    let texts: Vec<String> = page
        .rows
        .iter()
        .map(|row| row.spans.iter().map(|s| s.text.as_str()).collect())
        .collect();
    assert_eq!(
        texts,
        vec![
            "p00", "p01", "p02", "p03", "p04", "p05", "p06", "p07", "p08", "p09", "x1", "x2", "x3",
            "x4"
        ]
    );
    assert_eq!(chunked.plain_text_viewport()[0], "final");

    // Whole-stream single feed must produce the same accounting (chunk independence).
    let mut whole = AlacrittyVtEngine::with_scrollback(40, 4, 100);
    let mut stream = primary;
    stream.push_str("x1\r\nx2\r\nx3\r\nx4\r\n\x1b[?1049h");
    stream.push_str("\x1b[2J\x1b[HALT\r\n\x1b[?1049l");
    stream.push_str("\x1b[2J\x1b[Hfinal\r\n");
    feed(&mut whole, &stream);
    assert_eq!(
        whole.history_end_line(),
        chunked.history_end_line(),
        "history_end_line must be independent of feed_bytes chunk boundaries"
    );
    assert_eq!(whole.plain_text_viewport(), chunked.plain_text_viewport());
}

#[test]
fn dirty_rows_partial_vs_full_damage_clearing() {
    let mut vt = AlacrittyVtEngine::new(40, 10);
    let initial = vt.dirty_rows();
    assert_eq!(
        initial,
        (0..10).collect::<Vec<u16>>(),
        "fresh engine starts fully damaged"
    );
    // `alacritty_terminal` always re-damages the cursor row on `damage()`, so a
    // second read after clearing reports only the cursor row, never stale rows.
    assert_eq!(
        vt.dirty_rows(),
        vec![0],
        "cleared damage must only re-report the cursor row"
    );

    // Partial damage: writing a small string only dirties its row (row 0).
    feed(&mut vt, "hello");
    let partial = vt.dirty_rows();
    assert!(partial.contains(&0), "row 0 must be dirty: {partial:?}");
    assert!(
        !partial.contains(&9),
        "untouched bottom row must not be dirty: {partial:?}"
    );
    assert!(partial.len() < 10, "damage must stay partial: {partial:?}");
    assert_eq!(vt.dirty_rows(), vec![0], "partial damage clears");

    // Move the cursor to row 4 first, flush damage, then write only on row 4.
    feed(&mut vt, "\x1b[5;1H");
    let _ = vt.dirty_rows();
    feed(&mut vt, "world");
    let partial_row4 = vt.dirty_rows();
    assert!(
        partial_row4.contains(&4),
        "row 4 must be dirty: {partial_row4:?}"
    );
    assert!(
        !partial_row4.contains(&0),
        "previously clean row 0 must stay clean: {partial_row4:?}"
    );
    assert_eq!(
        vt.dirty_rows(),
        vec![4],
        "partial damage clears to cursor row"
    );

    // Resize marks full damage and clears after read.
    vt.resize(20, 5);
    let full_after_resize = vt.dirty_rows();
    assert_eq!(
        full_after_resize,
        (0..5).collect::<Vec<u16>>(),
        "resize must mark the viewport fully damaged"
    );
    let cursor_after_resize = vt.dirty_rows();
    assert_eq!(
        cursor_after_resize.len(),
        1,
        "full damage clears: {cursor_after_resize:?}"
    );
    assert!(cursor_after_resize[0] < 5);

    // Alt-screen swap marks full damage and clears after read.
    feed(&mut vt, "\x1b[?1049h");
    let full_after_alt = vt.dirty_rows();
    assert_eq!(
        full_after_alt,
        (0..5).collect::<Vec<u16>>(),
        "alt-screen swap must mark the viewport fully damaged"
    );
    let cursor_after_alt = vt.dirty_rows();
    assert_eq!(
        cursor_after_alt.len(),
        1,
        "full damage clears: {cursor_after_alt:?}"
    );
    assert!(cursor_after_alt[0] < 5);
}
