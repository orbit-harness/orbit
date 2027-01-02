//! Stage 04 `orbit-tui` Agents tab, embedded terminal mirror, input router, and
//! architecture guards test suite.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v4::read_global_status;
use orbit_core::v5::acp_catalog::interactive_harness_ids;
use orbit_core::v5::schema::TaskMode;
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind, bind_role_with_generation};
use orbit_protocol::{
    ResyncPayload, SessionFacts, SessionReadScreenResult, SizeControlAction, SizeControlPayload,
    WireColor, WireHistoryRow, WireStyledSpan, WireTermModes,
};
use orbit_tui::app::{AppAction, AppEvent, AppState, ModalState, ToastLevel, ViewMode};
use orbit_tui::i18n::UiLang;
use orbit_tui::input_router::{
    CopyScrollAction, InputRouter, KeyRouteDecision, PrefixKey, TerminalInputMode, encode_key,
    encode_paste,
};
use orbit_tui::layout::{compute_layout, pane_inner_rect};
use orbit_tui::termd_client::TermdClientEvent;
use orbit_tui::terminal_view::TerminalMirror;
use orbit_tui::theme::Theme;
use orbit_tui::views;
use orbit_tui::views::live::split_transcript_inner;
use orbit_vt::{TermModes, VtEngine};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::style::Color;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempRepo {
    dir: PathBuf,
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "orbit-p11c-tui-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ORBIT.md"), "# ORBIT\n\n## Active task index\n").unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn create_task(root: &Path, task_id: &str) {
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple(task_id, "Agents tab test task", "planner/p1");
    req.mode = TaskMode::Cowork;
    req.workspace = root.display().to_string();
    req.next = "planner — start".to_string();
    storage.create_task(req).unwrap();
}

fn bind_native_seat(root: &Path, task_id: &str, term_id: &str) {
    bind_role_with_generation(
        root,
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: "executor".to_string(),
            session_id: "executor/term-demo".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some(format!("termd://{term_id}")),
            acp_session_id: None,
            cwd: Some(root.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        Some(1),
        5.0,
    )
    .expect("bind native_termd seat");
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> AppEvent {
    AppEvent::Key(KeyEvent {
        code,
        modifiers,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    })
}

fn press(app: &mut AppState, code: KeyCode) -> Vec<AppAction> {
    app.reduce(key(code, KeyModifiers::NONE))
}

fn render_buffer(state: &AppState, w: u16, h: u16) -> Buffer {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| views::render(state, f)).unwrap();
    term.backend().buffer().clone()
}

fn render_text(state: &AppState, w: u16, h: u16) -> String {
    let buf = render_buffer(state, w, h);
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" "));
        }
        out.push('\n');
    }
    out
}

fn render_text_compact(state: &AppState, w: u16, h: u16) -> String {
    let buf = render_buffer(state, w, h);
    let mut out = String::new();
    for y in 0..h {
        let mut x = 0u16;
        while x < w {
            let symbol = buf
                .cell((x, y))
                .map(|c| c.symbol().to_string())
                .unwrap_or_default();
            let width = unicode_width::UnicodeWidthStr::width(symbol.as_str()).max(1) as u16;
            out.push_str(&symbol);
            x = x.saturating_add(width);
        }
        out.push('\n');
    }
    out
}

fn app_state(
    root: &Path,
    task_id: &str,
    readonly: bool,
    inline: bool,
    size: (u16, u16),
) -> AppState {
    let status = read_global_status(root, true, false).unwrap();
    let mut app = AppState::new(
        root.to_path_buf(),
        status,
        Some(task_id.to_string()),
        readonly,
        false,
        size,
    );
    app.inline = inline;
    app
}

fn native_attached_event(term_id: &str, cols: u16, rows: u16) -> TermdClientEvent {
    TermdClientEvent::Attached {
        term_id: term_id.to_string(),
        channel_id: 1,
        generation: 1,
        history_end_line: 0,
        modes: WireTermModes::default(),
        facts: SessionFacts {
            term_id: term_id.to_string(),
            ..SessionFacts::default()
        },
        size_control: SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("orbit-tui".to_string()),
            cols,
            rows,
        },
    }
}

fn fixture_with_native_seat(tag: &str, readonly: bool, inline: bool) -> (TempRepo, AppState) {
    let repo = TempRepo::new(tag);
    create_task(repo.path(), "agents_demo");
    bind_native_seat(repo.path(), "agents_demo", "term_demo");
    let app = app_state(repo.path(), "agents_demo", readonly, inline, (120, 36));
    (repo, app)
}

fn select_native_agents(app: &mut AppState) -> Vec<AppAction> {
    app.reduce(key(KeyCode::Char('2'), KeyModifiers::NONE))
}

fn body_rect(app: &AppState) -> Rect {
    let ui = compute_layout(
        app,
        Rect::new(0, 0, app.terminal_size.0, app.terminal_size.1),
    );
    let tr_area = ui.live_transcript_area.unwrap_or(ui.main_area);
    let inner = pane_inner_rect(tr_area, ui.bordered);
    split_transcript_inner(inner, false).body
}

fn mouse_click(col: u16, row: u16) -> AppEvent {
    AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn mouse_wheel_up(col: u16, row: u16) -> AppEvent {
    AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

// ---------------------------------------------------------------------------
// 1. Input router: prefix modes, Ctrl+C, key/paste encoding, inline/readonly
// ---------------------------------------------------------------------------

#[test]
fn input_router_prefix_modes_ctrl_c_and_key_encoding() {
    // Prefix parsing (default ctrl+], custom ctrl+b, fallback on unknown).
    let default_prefix = PrefixKey::default();
    assert_eq!(default_prefix.label, "ctrl+]");
    assert_eq!(default_prefix.code, KeyCode::Char(']'));
    assert_eq!(default_prefix.modifiers, KeyModifiers::CONTROL);
    assert_eq!(default_prefix.literal_byte, 0x1d);
    let custom = PrefixKey::parse("ctrl+b");
    assert_eq!(custom.label, "ctrl+b");
    assert_eq!(custom.code, KeyCode::Char('b'));
    assert_eq!(custom.literal_byte, 0x02);
    let fallback = PrefixKey::parse("not-a-prefix");
    assert_eq!(fallback, PrefixKey::default());

    let modes = TermModes::default();
    let prefix_key = KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL);
    let custom_key = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);

    // Double-prefix sends literal prefix byte.
    for (spec, pkey, expected_byte) in [
        ("ctrl+]", prefix_key, 0x1du8),
        ("ctrl+b", custom_key, 0x02u8),
    ] {
        let mut router = InputRouter::new(spec);
        assert_eq!(
            router.route_key(pkey, modes, false, false),
            KeyRouteDecision::ModeChanged(TerminalInputMode::Passthrough)
        );
        assert_eq!(router.mode, TerminalInputMode::Passthrough);
        assert_eq!(
            router.route_key(pkey, modes, false, false),
            KeyRouteDecision::PrefixArmed
        );
        assert_eq!(
            router.route_key(pkey, modes, false, false),
            KeyRouteDecision::SendToPty(vec![expected_byte])
        );
        assert_eq!(router.mode, TerminalInputMode::Passthrough);
    }

    // prefix + Esc exits Passthrough -> Navigation.
    let mut router = InputRouter::new("ctrl+]");
    router.route_key(prefix_key, modes, false, false);
    assert_eq!(
        router.route_key(prefix_key, modes, false, false),
        KeyRouteDecision::PrefixArmed
    );
    assert_eq!(
        router.route_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            modes,
            false,
            false
        ),
        KeyRouteDecision::ModeChanged(TerminalInputMode::Navigation)
    );
    assert_eq!(router.mode, TerminalInputMode::Navigation);

    // prefix + [ enters CopyScrollback.
    router.route_key(prefix_key, modes, false, false);
    router.route_key(prefix_key, modes, false, false);
    assert_eq!(
        router.route_key(
            KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE),
            modes,
            false,
            false
        ),
        KeyRouteDecision::ModeChanged(TerminalInputMode::CopyScrollback)
    );
    assert_eq!(router.mode, TerminalInputMode::CopyScrollback);
    // Copy mode scroll actions.
    assert_eq!(
        router.route_key(
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE),
            modes,
            false,
            false
        ),
        KeyRouteDecision::CopyScroll(CopyScrollAction::Up(1))
    );
    assert_eq!(
        router.route_key(
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            modes,
            false,
            false
        ),
        KeyRouteDecision::CopyScroll(CopyScrollAction::BottomAndExit)
    );
    assert_eq!(router.mode, TerminalInputMode::Navigation);

    // prefix + 1 exits passthrough and passes key to chrome tab switch.
    router.route_key(prefix_key, modes, false, false);
    router.route_key(prefix_key, modes, false, false);
    let one = KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE);
    match router.route_key(one, modes, false, false) {
        KeyRouteDecision::ExitAndPassToChrome(returned) => {
            assert_eq!(returned.code, KeyCode::Char('1'))
        }
        other => panic!("expected ExitAndPassToChrome, got {other:?}"),
    }
    assert_eq!(router.mode, TerminalInputMode::Navigation);

    // Inline/readonly block enter_passthrough with BlockedNotice.
    let mut router = InputRouter::default();
    match router.enter_passthrough(true, false) {
        KeyRouteDecision::BlockedNotice(msg) => assert!(msg.contains("--inline"), "{msg}"),
        other => panic!("expected inline BlockedNotice, got {other:?}"),
    }
    assert_eq!(router.mode, TerminalInputMode::Navigation);
    match router.enter_passthrough(false, true) {
        KeyRouteDecision::BlockedNotice(msg) => assert!(msg.contains("--readonly"), "{msg}"),
        other => panic!("expected readonly BlockedNotice, got {other:?}"),
    }
    assert_eq!(router.mode, TerminalInputMode::Navigation);
    assert_eq!(
        router.enter_passthrough(false, false),
        KeyRouteDecision::ModeChanged(TerminalInputMode::Passthrough)
    );

    // Kitty vs legacy Shift/Ctrl+Enter and application-cursor arrows.
    let kitty = TermModes {
        kitty_keyboard_flags: 1,
        ..TermModes::default()
    };
    let shift_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT);
    let ctrl_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL);
    assert_eq!(encode_key(shift_enter, kitty), b"\x1b[13;2u");
    assert_eq!(encode_key(ctrl_enter, kitty), b"\x1b[13;5u");
    assert_eq!(encode_key(shift_enter, modes), b"\x1b\r");
    assert_eq!(
        encode_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), modes),
        b"\r"
    );
    assert_eq!(encode_key(ctrl_enter, modes), b"\x1b[13;5u");
    assert_eq!(
        encode_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), kitty),
        b"\r"
    );

    let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(
        encode_key(
            up,
            TermModes {
                application_cursor: true,
                ..TermModes::default()
            }
        ),
        b"\x1bOA"
    );
    assert_eq!(encode_key(up, modes), b"\x1b[A");

    // Paste encoding: bracketed wrapper + breakout sanitization, and raw UTF-8 fallback.
    let bracketed = TermModes {
        bracketed_paste: true,
        ..TermModes::default()
    };
    let pasted = encode_paste("hello\x1b[201~world", bracketed);
    assert_eq!(pasted, b"\x1b[200~helloworld\x1b[201~");
    let plain_paste = encode_paste("a\nb\r\nc", modes);
    assert_eq!(plain_paste, b"a\rb\rc");
    assert_eq!(encode_paste("中文🚀", modes), "中文🚀".as_bytes());

    // AppState::reduce in Passthrough: Ctrl+C emits TermdDataIn 0x03 and never quits.
    let (_repo, mut app) = fixture_with_native_seat("input-ctrl-c", false, false);
    let actions = select_native_agents(&mut app);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdAttach { .. }))
    );
    app.reduce(AppEvent::Termd(native_attached_event("term_demo", 80, 24)));
    app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: b"\x1b[2J\x1b[Hprompt> ".to_vec(),
    }));
    app.reduce(key(KeyCode::Char(']'), KeyModifiers::CONTROL));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    let actions = app.reduce(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(
        actions,
        vec![AppAction::TermdDataIn {
            term_id: "term_demo".to_string(),
            bytes: vec![0x03],
        }]
    );
    assert!(
        !app.should_quit,
        "Ctrl+C in passthrough must not quit orbit-tui"
    );

    // AppState prefix + 1 exits passthrough and switches tab to Board.
    app.reduce(key(KeyCode::Char(']'), KeyModifiers::CONTROL));
    app.reduce(key(KeyCode::Char('1'), KeyModifiers::NONE));
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);
    assert_eq!(app.active_mode, ViewMode::Board);
}

// ---------------------------------------------------------------------------
// 2. TerminalMirror: CJK/emoji/colors/clipping, resync, scrollback, exited
// ---------------------------------------------------------------------------

fn cell_text(buf: &Buffer, x: u16, y: u16) -> String {
    buf.cell((x, y))
        .map(|c| c.symbol().to_string())
        .unwrap_or_default()
}

fn is_continuation_or_blank(s: &str) -> bool {
    s.is_empty() || s == " "
}

#[test]
fn terminal_view_cjk_emoji_colors_clipping_resync_scrollback_and_exited_banner() {
    let theme = Theme::default();

    // Wide CJK + emoji + truecolor/indexed/default colors into TestBackend.
    let mut mirror = TerminalMirror::new("term_cjk", 40, 6);
    mirror.apply_attached(
        1,
        1,
        0,
        WireTermModes::default(),
        SessionFacts::default(),
        SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("tui".to_string()),
            cols: 40,
            rows: 6,
        },
    );
    mirror.apply_data_out(
        b"\x1b[2J\x1b[H\x1b[38;2;10;20;30mRGB\x1b[0m \x1b[48;5;200mIDX\x1b[0m DEF\r\n\xe4\xb8\xad\xe6\x96\x87\xe6\xb5\x8b\xe8\xaf\x95 \xf0\x9f\x9a\x80",
    );
    let backend = TestBackend::new(40, 6);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| {
        let _ = mirror.render_into_frame(f, f.area(), TerminalInputMode::Navigation, &theme, false);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let rgb_cell = buf.cell((0, 0)).unwrap();
    assert_eq!(rgb_cell.symbol(), "R");
    assert_eq!(rgb_cell.fg, Color::Rgb(10, 20, 30));
    let idx_cell = buf.cell((4, 0)).unwrap();
    assert_eq!(idx_cell.symbol(), "I");
    assert_eq!(idx_cell.bg, Color::Indexed(200));
    let def_cell = buf.cell((8, 0)).unwrap();
    assert_eq!(def_cell.symbol(), "D");
    assert_eq!(
        def_cell.fg, theme.fg,
        "Color::Default fg must resolve to active theme.fg to avoid black-on-black text on mismatched host terminals"
    );
    assert_eq!(def_cell.bg, theme.surface_0);
    // Light theme resolves default fg/bg to high-contrast light palette; Terminal theme keeps Color::Reset.
    let light_theme = Theme::light();
    let light_backend = TestBackend::new(20, 4);
    let mut light_term = Terminal::new(light_backend).unwrap();
    light_term
        .draw(|f| {
            let _ = mirror.render_into_frame(
                f,
                f.area(),
                TerminalInputMode::Navigation,
                &light_theme,
                false,
            );
        })
        .unwrap();
    let light_def = light_term.backend().buffer().cell((8, 0)).unwrap();
    assert_eq!(light_def.fg, light_theme.fg);
    assert_eq!(light_def.bg, light_theme.surface_0);

    let transparent_theme = Theme::terminal();
    let transparent_backend = TestBackend::new(20, 4);
    let mut transparent_term = Terminal::new(transparent_backend).unwrap();
    transparent_term
        .draw(|f| {
            let _ = mirror.render_into_frame(
                f,
                f.area(),
                TerminalInputMode::Navigation,
                &transparent_theme,
                false,
            );
        })
        .unwrap();
    let transparent_def = transparent_term.backend().buffer().cell((8, 0)).unwrap();
    assert_eq!(transparent_def.fg, Color::Reset);
    assert_eq!(transparent_def.bg, Color::Reset);

    // Pure buffer API preserves Color::Reset defaults and clears stale modifiers via cell.reset().
    let mut term_buf = Buffer::empty(Rect::new(0, 0, 20, 4));
    term_buf[(8, 0)]
        .modifier
        .insert(ratatui::style::Modifier::DIM | ratatui::style::Modifier::REVERSED);
    mirror.render_cells_to_buffer(
        &mut term_buf,
        Rect::new(0, 0, 20, 4),
        TerminalInputMode::Navigation,
    );
    assert_eq!(term_buf[(8, 0)].fg, Color::Reset);
    assert_eq!(term_buf[(8, 0)].bg, Color::Reset);
    assert!(
        term_buf[(8, 0)].modifier.is_empty(),
        "stale buffer modifiers must be reset before painting VT cells"
    );

    // Wide CJK glyphs + zero-width continuation cells (never corrupted trailing cells).
    assert_eq!(cell_text(buf, 0, 1), "中");
    assert!(is_continuation_or_blank(&cell_text(buf, 1, 1)));
    assert_eq!(cell_text(buf, 2, 1), "文");
    assert!(is_continuation_or_blank(&cell_text(buf, 3, 1)));
    assert_eq!(cell_text(buf, 4, 1), "测");
    assert!(is_continuation_or_blank(&cell_text(buf, 5, 1)));
    assert_eq!(cell_text(buf, 6, 1), "试");
    assert!(is_continuation_or_blank(&cell_text(buf, 7, 1)));
    assert_eq!(cell_text(buf, 8, 1), " ");
    assert_eq!(cell_text(buf, 9, 1), "🚀");
    assert!(is_continuation_or_blank(&cell_text(buf, 10, 1)));
    assert_eq!(
        cell_text(buf, 11, 1),
        " ",
        "cells after wide emoji stay blank"
    );

    // Top-left clipping when pane is smaller than logical PTY size: no panic, clean cutoff.
    let small_backend = TestBackend::new(10, 3);
    let mut small_term = Terminal::new(small_backend).unwrap();
    small_term
        .draw(|f| {
            let _ =
                mirror.render_into_frame(f, f.area(), TerminalInputMode::Navigation, &theme, false);
        })
        .unwrap();
    let small_buf = small_term.backend().buffer();
    assert_eq!(cell_text(small_buf, 0, 0), "R");
    assert_eq!(cell_text(small_buf, 0, 1), "中");
    assert_eq!(
        cell_text(small_buf, 9, 1),
        " ",
        "straddling wide emoji must be clipped cleanly"
    );

    // Resync resets VT, restores WireTermModes, and clears fetched_history on generation change.
    let mut mirror = TerminalMirror::new("term_resync", 20, 4);
    mirror.apply_attached(
        1,
        1,
        0,
        WireTermModes::default(),
        SessionFacts::default(),
        SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("tui".to_string()),
            cols: 20,
            rows: 4,
        },
    );
    mirror.apply_history_page(SessionReadScreenResult {
        term_id: "term_resync".to_string(),
        rows: vec![WireHistoryRow {
            abs_line: 0,
            spans: vec![WireStyledSpan {
                text: "OLD-HISTORY".to_string(),
                fg: WireColor::Default,
                bg: WireColor::Default,
                attrs: 0,
            }],
        }],
        earliest_available_line: 0,
        history_end_line: 10,
        truncated: false,
    });
    assert!(!mirror.fetched_history.is_empty());
    mirror.apply_data_out(b"STALE-SCREEN");
    let resync = ResyncPayload {
        history_end_line: 42,
        cols: 20,
        rows: 4,
        modes: WireTermModes {
            bracketed_paste: true,
            kitty_keyboard_flags: 3,
            ..WireTermModes::default()
        },
        generation: 2,
        snapshot_bytes: 128,
    };
    mirror.apply_resync(&resync);
    assert_eq!(mirror.generation, 2);
    assert_eq!(mirror.base_abs_line, 42);
    assert!(
        mirror.fetched_history.is_empty(),
        "generation change clears stale history"
    );
    assert!(mirror.modes.bracketed_paste);
    assert_eq!(mirror.modes.kitty_keyboard_flags, 3);
    assert!(!mirror.visible_plain_text().contains("STALE-SCREEN"));

    // Scrollback anchoring while scrolled up + on-demand remote history stitching.
    let mut mirror = TerminalMirror::new("term_scroll", 20, 4);
    mirror.apply_resync(&ResyncPayload {
        history_end_line: 10,
        cols: 20,
        rows: 4,
        modes: WireTermModes::default(),
        generation: 1,
        snapshot_bytes: 0,
    });
    let mut burst = String::new();
    for i in 0..10 {
        burst.push_str(&format!("line-{i:02}\r\n"));
    }
    mirror.apply_data_out(burst.as_bytes());
    assert!(
        mirror.scroll_up(3).is_none(),
        "local scrollback satisfies 3 lines"
    );
    assert_eq!(mirror.scroll_offset, 3);
    assert_eq!(mirror.new_lines_while_scrolled, 0);
    let prior_offset = mirror.scroll_offset;
    mirror.apply_data_out(b"line-10\r\nline-11\r\n");
    assert_eq!(
        mirror.scroll_offset,
        prior_offset + 2,
        "new output must anchor the scrolled viewport"
    );
    assert_eq!(mirror.new_lines_while_scrolled, 2);

    let local_len = mirror.vt.scrollback_len();
    assert!(local_len > 0);
    let request = mirror.scroll_up(local_len + 10);
    let (start_abs_line, rows) =
        request.expect("scrolling above local scrollback requests read_screen");
    assert_eq!(start_abs_line, 0);
    assert!(rows > 0);
    mirror.apply_history_page(SessionReadScreenResult {
        term_id: "term_scroll".to_string(),
        rows: vec![
            WireHistoryRow {
                abs_line: 0,
                spans: vec![WireStyledSpan {
                    text: "REMOTE-0".to_string(),
                    fg: WireColor::Indexed(3),
                    bg: WireColor::Default,
                    attrs: 1,
                }],
            },
            WireHistoryRow {
                abs_line: 1,
                spans: vec![WireStyledSpan {
                    text: "REMOTE-1".to_string(),
                    fg: WireColor::Default,
                    bg: WireColor::Default,
                    attrs: 0,
                }],
            },
        ],
        earliest_available_line: 0,
        history_end_line: 10,
        truncated: false,
    });
    // Scroll to the very top so fetched remote row 0 is painted at row 0.
    let max_off = mirror.max_scroll_offset();
    mirror.scroll_up(max_off);
    let mut buf = Buffer::empty(Rect::new(0, 0, 20, 4));
    let _ = mirror.render_cells_to_buffer(
        &mut buf,
        Rect::new(0, 0, 20, 4),
        TerminalInputMode::CopyScrollback,
    );
    let top_row: String = (0..20).map(|x| cell_text(&buf, x, 0)).collect();
    assert!(
        top_row.starts_with("REMOTE-0"),
        "expected stitched remote history row, got {top_row:?}"
    );
    assert_eq!(buf.cell((0, 0)).unwrap().fg, Color::Indexed(3));
    let copied_remote = mirror.visible_plain_text();
    assert!(
        copied_remote.starts_with("REMOTE-0\nREMOTE-1"),
        "visible_plain_text must include stitched remote history rows, got {copied_remote:?}"
    );

    // Remote scrollback rows rendered via render_into_frame inherit theme default_fg/default_bg
    // for WireColor::Default (preventing host-terminal black stripes during scrollback).
    let scroll_backend = TestBackend::new(20, 4);
    let mut scroll_term = Terminal::new(scroll_backend).unwrap();
    scroll_term
        .draw(|f| {
            let _ = mirror.render_into_frame(
                f,
                f.area(),
                TerminalInputMode::CopyScrollback,
                &theme,
                false,
            );
        })
        .unwrap();
    let sbuf = scroll_term.backend().buffer();
    assert_eq!(sbuf.cell((0, 0)).unwrap().fg, Color::Indexed(3));
    assert_eq!(sbuf.cell((0, 0)).unwrap().bg, theme.surface_0);
    assert_eq!(sbuf.cell((0, 1)).unwrap().fg, theme.fg);
    assert_eq!(sbuf.cell((0, 1)).unwrap().bg, theme.surface_0);

    // Exited seat recovery banner preserves final screen contents.
    let mut exited = TerminalMirror::new("term_exit", 70, 5);
    exited.apply_attached(
        1,
        1,
        0,
        WireTermModes::default(),
        SessionFacts::default(),
        SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("tui".to_string()),
            cols: 70,
            rows: 5,
        },
    );
    exited.apply_data_out(b"\x1b[2J\x1b[HFINAL-SCREEN\r\nsecond-line");
    exited.apply_exited(Some(137), None);
    let backend = TestBackend::new(70, 5);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| {
        let _ = exited.render_into_frame(f, f.area(), TerminalInputMode::Navigation, &theme, false);
    })
    .unwrap();
    let screen = {
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..5 {
            for x in 0..70 {
                out.push_str(&cell_text(buf, x, y));
            }
            out.push('\n');
        }
        out
    };
    assert!(
        screen.contains("exited (code 137) — [r] Restart · [u] Unbind"),
        "missing exited banner: {screen}"
    );
    assert!(
        screen.contains("FINAL-SCREEN"),
        "final screen lost: {screen}"
    );
    assert!(
        screen.contains("second-line"),
        "final screen lost: {screen}"
    );
}

// ---------------------------------------------------------------------------
// 3. Agents tab, spawn modal, mouse matrix, exited/unbind, inline guards
// ---------------------------------------------------------------------------

#[test]
fn agents_tab_mouse_matrix_spawn_modal_and_inline_readonly_guards() {
    // Tab 2 EN/ZH label + empty state `[n] Spawn & Bind Agent`.
    let repo = TempRepo::new("agents-empty");
    let status = read_global_status(repo.path(), true, false).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status,
        None,
        false,
        false,
        (100, 30),
    );
    press(&mut app, KeyCode::Char('2'));
    app.lang = UiLang::En;
    let en_screen = render_text(&app, 100, 30);
    assert!(
        en_screen.contains("Agents"),
        "missing EN Agents tab: {en_screen}"
    );
    assert!(
        en_screen.contains("[n] Spawn & Bind Agent"),
        "missing empty state spawn hint: {en_screen}"
    );
    app.lang = UiLang::Zh;
    let zh_screen = render_text_compact(&app, 100, 30);
    assert!(
        zh_screen.contains("智能体"),
        "missing ZH Agents tab: {zh_screen}"
    );

    // `[n]` opens SpawnAgent modal with tasks, roles, harnesses; cycling + Enter action.
    let repo = TempRepo::new("agents-spawn");
    create_task(repo.path(), "task_a");
    create_task(repo.path(), "task_b");
    let mut app = app_state(repo.path(), "task_a", false, false, (120, 36));
    press(&mut app, KeyCode::Char('2'));
    press(&mut app, KeyCode::Char('n'));
    let expected_harnesses = interactive_harness_ids();
    {
        let Some(ModalState::SpawnAgent {
            tasks,
            roles,
            harnesses,
            active_field,
            replace,
            ..
        }) = app.modal.as_ref()
        else {
            panic!("expected SpawnAgent modal, got {:?}", app.modal);
        };
        assert!(tasks.contains(&"task_a".to_string()), "{tasks:?}");
        assert!(tasks.contains(&"task_b".to_string()), "{tasks:?}");
        assert!(roles.contains(&"planner".to_string()), "{roles:?}");
        assert!(roles.contains(&"executor".to_string()), "{roles:?}");
        assert_eq!(harnesses, &expected_harnesses);
        assert_eq!(*active_field, 0);
        assert!(!replace);
    }
    // Cycle task -> role -> slot (skip) -> harness -> replace, then Enter emits SpawnNativeAgent.
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Tab); // Slot field (2)
    press(&mut app, KeyCode::Tab); // Harness field (3)
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Tab); // Replace field (4)
    press(&mut app, KeyCode::Right);
    let expected = match app.modal.as_ref().unwrap() {
        ModalState::SpawnAgent {
            tasks,
            task_idx,
            roles,
            role_idx,
            harnesses,
            harness_idx,
            replace,
            active_field,
            ..
        } => {
            assert_eq!(*active_field, 4);
            assert!(*replace, "replace toggle should flip on Right");
            (
                tasks[*task_idx].clone(),
                roles[*role_idx].clone(),
                harnesses[*harness_idx].clone(),
                *replace,
            )
        }
        other => panic!("expected SpawnAgent modal, got {other:?}"),
    };
    let actions = press(&mut app, KeyCode::Enter);
    assert_eq!(actions.len(), 1, "expected one spawn action: {actions:?}");
    match &actions[0] {
        AppAction::SpawnNativeAgent(act) => {
            assert_eq!(act.task_id, expected.0);
            assert_eq!(act.role, expected.1);
            assert_eq!(act.harness, expected.2);
            assert_eq!(act.replace, expected.3);
            assert!(act.replace);
        }
        other => panic!("expected SpawnNativeAgent, got {other:?}"),
    }

    // `--readonly` blocks `[n]` with a warning toast.
    let repo = TempRepo::new("agents-readonly");
    create_task(repo.path(), "ro_task");
    let mut ro_app = app_state(repo.path(), "ro_task", true, false, (100, 30));
    press(&mut ro_app, KeyCode::Char('2'));
    press(&mut ro_app, KeyCode::Char('n'));
    assert!(
        ro_app.modal.is_none(),
        "readonly must not open SpawnAgent modal"
    );
    let toast = ro_app.toast.as_ref().expect("readonly toast");
    assert_eq!(toast.level, ToastLevel::Warn);
    assert!(
        toast.text.contains("--readonly"),
        "unexpected readonly toast: {}",
        toast.text
    );

    // Bind NativeTermd seat: switching to Agents emits TermdAttach (deferring TermdResize
    // until Attach ACK arrives so Resize is never dropped before channel_id exists).
    let (_repo, mut app) = fixture_with_native_seat("agents-native", false, false);
    let actions = select_native_agents(&mut app);
    let expected_dims = app.native_terminal_viewport_dims().expect("viewport dims");
    assert!(
        actions.iter().any(|a| matches!(
            a,
            AppAction::TermdAttach { term_id, size_leader_eligible }
                if term_id == "term_demo" && *size_leader_eligible
        )),
        "missing TermdAttach in {actions:?}"
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdResize { .. })),
        "must not emit TermdResize before Attach ACK: {actions:?}"
    );
    let attach_actions = app.reduce(AppEvent::Termd(native_attached_event(
        "term_demo",
        expected_dims.0.saturating_sub(10).max(40),
        expected_dims.1.saturating_sub(4).max(12),
    )));
    assert!(
        attach_actions.iter().any(|a| matches!(
            a,
            AppAction::TermdResize { term_id, cols, rows }
                if term_id == "term_demo" && (*cols, *rows) == expected_dims
        )),
        "Attach ACK with differing server dims must emit TermdResize with latest viewport dims: {attach_actions:?}"
    );
    assert!(
        app.term_mirrors
            .get("term_demo")
            .is_some_and(|m| m.awaiting_initial_snapshot),
        "mirror must await initial snapshot until DataOut arrives"
    );
    let data_actions = app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: b"\x1b[2J\x1b[HHELLO_AGENTS_TERMINAL\r\nlive prompt> ".to_vec(),
    }));
    assert!(
        app.term_mirrors
            .get("term_demo")
            .is_some_and(|m| !m.awaiting_initial_snapshot),
        "initial DataOut must clear awaiting_initial_snapshot"
    );
    assert!(
        data_actions.iter().any(|a| matches!(
            a,
            AppAction::TermdAckBytes { term_id, bytes }
                if term_id == "term_demo" && *bytes > 0
        )),
        "DataOut consumption must emit TermdAckBytes: {data_actions:?}"
    );
    let screen = render_text(&app, 120, 36);
    assert!(
        screen.contains("[executor]")
            && screen.contains("executor/term-demo")
            && screen.contains("NAV"),
        "missing compressed 1-line terminal header: {screen}"
    );
    // Low-level `termd://...`, dims, and generation live inside the `[i]` Seat Details modal.
    press(&mut app, KeyCode::Char('i'));
    let detail_screen = render_text(&app, 120, 36);
    assert!(
        detail_screen.contains("termd://term_demo"),
        "missing termd handle in [i] Seat Details modal: {detail_screen}"
    );
    press(&mut app, KeyCode::Esc);
    assert!(
        screen.contains("HELLO_AGENTS_TERMINAL"),
        "missing live terminal screen: {screen}"
    );

    // Mouse routing matrix.
    let body = body_rect(&app);
    let click_col = body.x + 1;
    let click_row = body.y + 1;

    // Click inside terminal body enters Passthrough.
    let actions = app.reduce(mouse_click(click_col, click_row));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            AppAction::TermdFocus { term_id, focused: true } if term_id == "term_demo"
        )),
        "expected TermdFocus on click: {actions:?}"
    );

    // With mouse tracking + Passthrough + scroll_offset 0, wheel forwards SGR mouse bytes.
    app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: b"\x1b[?1000h\x1b[?1006h".to_vec(),
    }));
    assert!(app.term_mirrors["term_demo"].modes.mouse_tracking());
    let actions = app.reduce(mouse_wheel_up(click_col, click_row));
    match actions.as_slice() {
        [AppAction::TermdDataIn { term_id, bytes }] => {
            assert_eq!(term_id, "term_demo");
            assert!(
                bytes.starts_with(b"\x1b[<64;"),
                "expected SGR wheel-up mouse report, got {:?}",
                String::from_utf8_lossy(bytes)
            );
        }
        other => panic!("expected forwarded TermdDataIn, got {other:?}"),
    }
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    assert_eq!(app.term_mirrors["term_demo"].scroll_offset, 0);

    // Without mouse tracking, wheel enters CopyScrollback and scrolls locally.
    app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: b"\x1b[?1000l\x1b[?1006l".to_vec(),
    }));
    let mut lines = Vec::new();
    for i in 0..80 {
        lines.extend_from_slice(format!("scroll-line-{i:02}\r\n").as_bytes());
    }
    app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: lines,
    }));
    let actions = app.reduce(mouse_wheel_up(click_col, click_row));
    assert_eq!(app.term_input.mode, TerminalInputMode::CopyScrollback);
    assert!(
        app.term_mirrors["term_demo"].scroll_offset > 0,
        "wheel must scroll locally in copy mode"
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdDataIn { .. })),
        "wheel without mouse tracking must not forward PTY bytes: {actions:?}"
    );

    // Click on top bar exits Passthrough to Navigation.
    app.term_input.exit_to_navigation();
    app.reduce(mouse_click(click_col, click_row));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    let ui = compute_layout(
        &app,
        Rect::new(0, 0, app.terminal_size.0, app.terminal_size.1),
    );
    let tab_rect = ui.task_tabs.first().expect("top bar task tab").0;
    app.reduce(mouse_click(tab_rect.x + tab_rect.width / 2, tab_rect.y));
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);

    // Click on left Tasks tree exits Passthrough to Navigation.
    app.reduce(mouse_click(click_col, click_row));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    let ui = compute_layout(
        &app,
        Rect::new(0, 0, app.terminal_size.0, app.terminal_size.1),
    );
    let roles_area = ui.live_roles_area.expect("left Tasks tree area");
    // Click a blank row at the bottom of the Tasks tree so selection stays on the
    // native seat while the click still exits Passthrough -> Navigation.
    let blank_row = roles_area.bottom().saturating_sub(2);
    assert!(
        !ui.live_nav_rows.iter().any(|(r, _)| r.y == blank_row),
        "expected blank row below nav rows"
    );
    app.reduce(mouse_click(roles_area.x + 1, blank_row));
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);

    // Paste in Passthrough emits TermdDataIn (bracketed paste sanitized).
    app.term_input.exit_to_navigation();
    app.reduce(mouse_click(click_col, click_row));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: b"\x1b[?2004h".to_vec(),
    }));
    let actions = app.reduce(AppEvent::Paste("pasted\ntext".to_string()));
    match actions.as_slice() {
        [AppAction::TermdDataIn { term_id, bytes }] => {
            assert_eq!(term_id, "term_demo");
            assert_eq!(bytes, b"\x1b[200~pasted\ntext\x1b[201~");
        }
        other => panic!("expected paste TermdDataIn, got {other:?}"),
    }

    // Exited seat recovery: `r` emits SpawnNativeAgent replace; `u` opens ConfirmUnbind.
    app.reduce(AppEvent::Termd(TermdClientEvent::SessionExited {
        term_id: "term_demo".to_string(),
        exit_code: Some(137),
        signal: None,
    }));
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);
    let actions = press(&mut app, KeyCode::Char('r'));
    match actions.as_slice() {
        [AppAction::SpawnNativeAgent(act)] => {
            assert_eq!(act.task_id, "agents_demo");
            assert_eq!(act.role, "executor");
            assert_eq!(act.harness, "pi");
            assert!(act.replace, "restart must replace the exited seat");
        }
        other => panic!("expected SpawnNativeAgent replace, got {other:?}"),
    }
    press(&mut app, KeyCode::Char('u'));
    match app.modal.as_ref() {
        Some(ModalState::ConfirmUnbind { task_id, seats, .. }) => {
            assert_eq!(task_id, "agents_demo");
            assert!(!seats.is_empty());
        }
        other => panic!("expected ConfirmUnbind modal, got {other:?}"),
    }

    // `--inline` renders the passthrough-disabled banner and blocks Enter/click passthrough.
    let (_repo, mut inline_app) = fixture_with_native_seat("agents-inline", false, true);
    let actions = select_native_agents(&mut inline_app);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            AppAction::TermdAttach { term_id, size_leader_eligible: false } if term_id == "term_demo"
        )),
        "inline must attach non-leader: {actions:?}"
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdResize { .. })),
        "inline must not send resize: {actions:?}"
    );
    let dims = inline_app.native_terminal_viewport_dims().unwrap();
    inline_app.reduce(AppEvent::Termd(native_attached_event(
        "term_demo",
        dims.0,
        dims.1,
    )));
    inline_app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: b"\x1b[2J\x1b[HINLINE_SCREEN".to_vec(),
    }));
    let inline_screen = render_text(&inline_app, 120, 36);
    assert!(
        inline_screen.contains("--inline mode: interactive terminal passthrough disabled"),
        "missing inline notice banner: {inline_screen}"
    );
    let actions = press(&mut inline_app, KeyCode::Enter);
    assert!(
        actions.is_empty(),
        "inline Enter must not emit actions: {actions:?}"
    );
    assert_eq!(inline_app.term_input.mode, TerminalInputMode::Navigation);
    assert!(
        inline_app
            .toast
            .as_ref()
            .is_some_and(|t| t.level == ToastLevel::Warn && t.text.contains("--inline"))
    );
    inline_app.toast = None;
    let body = body_rect(&inline_app);
    let actions = inline_app.reduce(mouse_click(body.x + 1, body.y + 1));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdFocus { focused: true, .. })),
        "inline click must not focus terminal: {actions:?}"
    );
    assert_eq!(inline_app.term_input.mode, TerminalInputMode::Navigation);
    assert!(
        inline_app
            .toast
            .as_ref()
            .is_some_and(|t| t.level == ToastLevel::Warn && t.text.contains("--inline"))
    );
}

// ---------------------------------------------------------------------------
// 4. Architecture guard: UI-agnostic termd_client + zero orbitd dependency
// ---------------------------------------------------------------------------

#[test]
fn architecture_ui_agnostic_termd_client_and_zero_orbitd_dependency() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let client_src = fs::read_to_string(root.join("src/termd_client.rs")).unwrap();
    for forbidden in ["ratatui", "crossterm", "AppState"] {
        assert!(
            !client_src.contains(forbidden),
            "termd_client.rs must stay strictly UI-agnostic (found {forbidden:?})"
        );
    }
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    for forbidden in ["orbitd", "orbit-termd", "orbit_termd"] {
        assert!(
            !cargo_toml.contains(forbidden),
            "orbit-tui Cargo.toml must not depend on {forbidden:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 5. Hardening regression tests (delayed ACK resize, attach_epoch, backpressure, sync/queries)
// ---------------------------------------------------------------------------

#[test]
fn delayed_attach_ack_host_resize_passthrough_gate_and_size_control_vt_resize() {
    let (_repo, mut app) = fixture_with_native_seat("agents-delayed-ack", false, false);
    let attach_req = select_native_agents(&mut app);
    assert!(
        attach_req
            .iter()
            .any(|a| matches!(a, AppAction::TermdAttach { term_id, .. } if term_id == "term_demo"))
    );
    assert!(
        !attach_req
            .iter()
            .any(|a| matches!(a, AppAction::TermdResize { .. })),
        "no Resize before Attach ACK"
    );

    // Passthrough via Enter, click, or prefix MUST be blocked while attach ACK is still pending.
    let enter_before = press(&mut app, KeyCode::Enter);
    assert!(enter_before.is_empty());
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.level == ToastLevel::Warn && t.text.contains("attach")),
        "expected waiting-for-attach toast, got {:?}",
        app.toast
    );
    app.toast = None;
    let body = body_rect(&app);
    let click_before = app.reduce(mouse_click(body.x + 1, body.y + 1));
    assert!(click_before.is_empty());
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);
    let prefix_before = app.reduce(AppEvent::Key(KeyEvent::new(
        KeyCode::Char(']'),
        KeyModifiers::CONTROL,
    )));
    assert!(prefix_before.is_empty());
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);

    // Host resizes while Attach is still in flight -> no dropped Resize yet.
    let pre_resize = app.reduce(AppEvent::Resize(140, 44));
    assert!(
        !pre_resize
            .iter()
            .any(|a| matches!(a, AppAction::TermdResize { .. })),
        "pre-ACK Resize must wait for Attached: {pre_resize:?}"
    );
    let latest_dims = app.native_terminal_viewport_dims().expect("latest dims");

    // Delayed Attach ACK arrives with older initial server dims (80x24) -> immediately emits
    // TermdResize with the latest host viewport dims!
    let ack_actions = app.reduce(AppEvent::Termd(native_attached_event("term_demo", 80, 24)));
    assert!(
        ack_actions.iter().any(|a| matches!(
            a,
            AppAction::TermdResize { term_id, cols, rows }
                if term_id == "term_demo" && (*cols, *rows) == latest_dims
        )),
        "Attach ACK must send latest viewport dims {latest_dims:?}, got {ack_actions:?}"
    );

    // Confirmed SizeControl from server must actually resize the local VT mirror!
    app.reduce(AppEvent::Termd(TermdClientEvent::SizeControl {
        term_id: "term_demo".to_string(),
        payload: SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("orbit-tui".to_string()),
            cols: 110,
            rows: 32,
        },
    }));
    assert_eq!(
        app.term_mirrors.get("term_demo").unwrap().vt.size(),
        (110, 32),
        "SizeControl must resize the local VT mirror"
    );

    // Enter Passthrough now succeeds; Disconnected exits Passthrough and clears channel_id,
    // and reconnect Attach ACK resends latest viewport dims cleanly.
    let focus_actions = press(&mut app, KeyCode::Enter);
    assert!(focus_actions.iter().any(|a| matches!(
        a,
        AppAction::TermdFocus { term_id, focused: true } if term_id == "term_demo"
    )));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);

    app.reduce(AppEvent::Termd(TermdClientEvent::Disconnected {
        reason: "restarting".to_string(),
    }));
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);
    assert!(!app.is_native_term_ready("term_demo"));

    let reattach_actions = app.reduce(AppEvent::Termd(native_attached_event("term_demo", 80, 24)));
    assert!(
        reattach_actions.iter().any(|a| matches!(
            a,
            AppAction::TermdResize { term_id, cols, rows }
                if term_id == "term_demo" && (*cols, *rows) == latest_dims
        )),
        "reconnect Attach ACK must resend latest viewport dims: {reattach_actions:?}"
    );
}

#[tokio::test]
async fn termd_client_attach_epoch_detaches_obsolete_delayed_ack_and_surfaces_rpc_error() {
    use orbit_protocol::{
        ClientRole, Frame, FrameDecoder, FrameKind, HelloResult, METHOD_SESSION_ATTACH,
        METHOD_SESSION_DETACH, ProtocolCapabilities, RpcRequest, RpcResponse, SessionAttachResult,
        TERMD_PROTOCOL_VERSION, encode_ndjson_line,
    };
    use orbit_tui::termd_client::TermdClientHandle;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::time::Duration;

    let (client_stream, server_stream) = tokio::io::duplex(65_536);
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = TermdClientHandle::spawn_on_stream(client_stream, ClientRole::Interactive, ev_tx);

    // Server task: complete Phase 1 hello, capture attach requests, inject delayed obsolete ACK
    // and RPC error, and assert immediate detach for the stale channel!
    let server = tokio::spawn(async move {
        let mut reader = BufReader::new(server_stream);
        let mut hello_line = String::new();
        reader.read_line(&mut hello_line).await.unwrap();
        let hello_req: RpcRequest = serde_json::from_str(&hello_line).unwrap();
        let hello_res = HelloResult {
            accepted: true,
            server_name: "fake-termd".to_string(),
            server_instance_id: "srv-test".to_string(),
            negotiated_version: TERMD_PROTOCOL_VERSION,
            framed: true,
            capabilities: ProtocolCapabilities::default(),
            rejection_reason: None,
        };
        let hello_resp = RpcResponse::ok(hello_req.id, serde_json::to_value(hello_res).unwrap());
        let wire = encode_ndjson_line(&hello_resp).unwrap();
        let mut stream = reader.into_inner();
        stream.write_all(&wire).await.unwrap();
        stream.flush().await.unwrap();

        let mut decoder = FrameDecoder::new();
        let mut buf = [0u8; 4096];
        let mut next_frame =
            async |s: &mut tokio::io::DuplexStream, d: &mut FrameDecoder| -> Frame {
                loop {
                    if let Some(f) = d.next_frame().unwrap() {
                        return f;
                    }
                    let n = s.read(&mut buf).await.unwrap();
                    assert!(n > 0, "unexpected EOF on server stream");
                    d.try_push(&buf[..n]).unwrap();
                }
            };

        // Read first attach (`term_a`) and second attach (`term_b`) BEFORE replying to `term_a`!
        let f1 = next_frame(&mut stream, &mut decoder).await;
        let r1: RpcRequest = f1.decode_json().unwrap();
        assert_eq!(r1.method, METHOD_SESSION_ATTACH);
        assert_eq!(r1.params.as_ref().unwrap()["term_id"], "term_a");

        let f2 = next_frame(&mut stream, &mut decoder).await;
        let r2: RpcRequest = f2.decode_json().unwrap();
        assert_eq!(r2.method, METHOD_SESSION_ATTACH);
        assert_eq!(r2.params.as_ref().unwrap()["term_id"], "term_b");

        // Now send the DELAYED ACK for obsolete `term_a` (channel 11).
        let stale_ack = SessionAttachResult {
            term_id: "term_a".to_string(),
            channel_id: 11,
            generation: 1,
            history_end_line: 0,
            modes: WireTermModes::default(),
            facts: SessionFacts::default(),
            size_control: SizeControlPayload {
                action: SizeControlAction::Grant,
                leader_client_id: Some("tui".to_string()),
                cols: 80,
                rows: 24,
            },
            required_credit_bytes: None,
        };
        let resp1 = RpcResponse::ok(r1.id, serde_json::to_value(stale_ack).unwrap());
        stream
            .write_all(&Frame::control_json(&resp1).unwrap().encode().unwrap())
            .await
            .unwrap();
        stream.flush().await.unwrap();

        // Client MUST immediately send `session.detach { channel_id: 11 }`!
        let detach_f = tokio::time::timeout(
            Duration::from_secs(2),
            next_frame(&mut stream, &mut decoder),
        )
        .await
        .expect("expected immediate detach for obsolete delayed attach ACK");
        assert_eq!(detach_f.kind, FrameKind::ControlJson);
        let detach_req: RpcRequest = detach_f.decode_json().unwrap();
        assert_eq!(detach_req.method, METHOD_SESSION_DETACH);
        assert_eq!(detach_req.params.as_ref().unwrap()["channel_id"], 11);

        // Now fail `term_b` attach with an RPC error -> client must surface ChannelClosed!
        let err_resp = RpcResponse::err(r2.id, -32004, "session term_b not found", None);
        stream
            .write_all(&Frame::control_json(&err_resp).unwrap().encode().unwrap())
            .await
            .unwrap();
        stream.flush().await.unwrap();
    });

    // Wait for Connected, then issue rapid A -> B switch before server responds.
    let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev, TermdClientEvent::Connected { .. }));

    handle.attach("term_a".to_string(), true);
    handle.attach("term_b".to_string(), true);

    // Must NEVER receive Attached for stale `term_a`; next event must be ChannelClosed for `term_b`!
    let next_ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    match next_ev {
        TermdClientEvent::ChannelClosed { term_id, reason } => {
            assert_eq!(term_id, "term_b");
            assert!(reason.contains("session term_b not found"), "{reason}");
        }
        other => panic!("expected ChannelClosed for term_b error, got {other:?}"),
    }

    server.await.unwrap();
    handle.shutdown();
}

#[tokio::test]
async fn termd_client_credit_backpressure_waits_for_consumer_ack_bytes() {
    use orbit_protocol::{
        ClientRole, Frame, FrameDecoder, FrameKind, HelloResult, METHOD_SESSION_ATTACH,
        ProtocolCapabilities, RpcRequest, RpcResponse, SessionAttachResult, TERMD_PROTOCOL_VERSION,
        encode_ndjson_line,
    };
    use orbit_tui::termd_client::TermdClientHandle;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::time::Duration;

    let (client_stream, server_stream) = tokio::io::duplex(262_144);
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = TermdClientHandle::spawn_on_stream(client_stream, ClientRole::Interactive, ev_tx);

    let (stall_checked_tx, stall_checked_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let mut reader = BufReader::new(server_stream);
        let mut hello_line = String::new();
        reader.read_line(&mut hello_line).await.unwrap();
        let hello_req: RpcRequest = serde_json::from_str(&hello_line).unwrap();
        let hello_res = HelloResult {
            accepted: true,
            server_name: "fake-termd".to_string(),
            server_instance_id: "srv-bp".to_string(),
            negotiated_version: TERMD_PROTOCOL_VERSION,
            framed: true,
            capabilities: ProtocolCapabilities::default(),
            rejection_reason: None,
        };
        let wire = encode_ndjson_line(&RpcResponse::ok(
            hello_req.id,
            serde_json::to_value(hello_res).unwrap(),
        ))
        .unwrap();
        let mut stream = reader.into_inner();
        stream.write_all(&wire).await.unwrap();
        stream.flush().await.unwrap();

        let mut decoder = FrameDecoder::new();
        let mut buf = [0u8; 4096];
        let mut read_frame =
            async |s: &mut tokio::io::DuplexStream, d: &mut FrameDecoder| -> Frame {
                loop {
                    if let Some(f) = d.next_frame().unwrap() {
                        return f;
                    }
                    let n = s.read(&mut buf).await.unwrap();
                    assert!(n > 0);
                    d.try_push(&buf[..n]).unwrap();
                }
            };

        let attach_f = read_frame(&mut stream, &mut decoder).await;
        let attach_req: RpcRequest = attach_f.decode_json().unwrap();
        assert_eq!(attach_req.method, METHOD_SESSION_ATTACH);
        let ack = SessionAttachResult {
            term_id: "term_bp".to_string(),
            channel_id: 3,
            generation: 1,
            history_end_line: 0,
            modes: WireTermModes::default(),
            facts: SessionFacts::default(),
            size_control: SizeControlPayload {
                action: SizeControlAction::Grant,
                leader_client_id: Some("tui".to_string()),
                cols: 80,
                rows: 24,
            },
            required_credit_bytes: None,
        };
        stream
            .write_all(
                &Frame::control_json(&RpcResponse::ok(
                    attach_req.id,
                    serde_json::to_value(ack).unwrap(),
                ))
                .unwrap()
                .encode()
                .unwrap(),
            )
            .await
            .unwrap();

        // Stream 80 KiB (5 × 16 KiB) > 64 KiB replenish threshold while UI is stalled!
        for _ in 0..5 {
            let chunk = Frame::data_out(3, vec![b'X'; 16_384]).unwrap();
            stream.write_all(&chunk.encode().unwrap()).await.unwrap();
        }
        stream.flush().await.unwrap();

        // While UI has NOT called `ack_bytes`, ZERO Credit frames may arrive!
        let mut probe = [0u8; 64];
        let premature =
            tokio::time::timeout(Duration::from_millis(120), stream.read(&mut probe)).await;
        assert!(
            premature.is_err(),
            "stalled UI must NOT replenish CREDIT before consumer ack_bytes"
        );
        let _ = stall_checked_tx.send(());

        // After consumer calls `ack_bytes`, Credit frame MUST arrive promptly.
        let credit_f = tokio::time::timeout(
            Duration::from_secs(2),
            read_frame(&mut stream, &mut decoder),
        )
        .await
        .expect("expected Credit frame after consumer ack_bytes");
        assert_eq!(credit_f.kind, FrameKind::Credit);
        assert_eq!(credit_f.channel_id, 3);
        // After the 4th 16 KiB chunk reaches the 64 KiB replenish threshold, Credit(65536) fires.
        let delta = u32::from_be_bytes(credit_f.payload[..4].try_into().unwrap());
        assert_eq!(delta, 65_536);
    });

    let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev, TermdClientEvent::Connected { .. }));
    handle.attach("term_bp".to_string(), true);

    let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(ev, TermdClientEvent::Attached { term_id, .. } if term_id == "term_bp"));

    // Wait until server verifies ZERO premature CREDIT was sent while UI stayed stalled.
    stall_checked_rx.await.unwrap();

    // Now drain the 5 DataOut events and ack consumed bytes just like AppState does.
    let mut total_bytes = 0u32;
    for _ in 0..5 {
        let ev = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
            .await
            .unwrap()
            .unwrap();
        match ev {
            TermdClientEvent::DataOut { term_id, bytes } => {
                assert_eq!(term_id, "term_bp");
                total_bytes += bytes.len() as u32;
                handle.ack_bytes(term_id, bytes.len() as u32);
            }
            other => panic!("expected DataOut, got {other:?}"),
        }
    }
    assert_eq!(total_bytes, 81_920);

    server.await.unwrap();
    handle.shutdown();
}

#[test]
fn terminal_mirror_discards_query_responses_and_flushes_expired_dec_2026_sync() {
    use std::time::{Duration, Instant};

    let mut mirror = TerminalMirror::new("term_sync", 80, 12);

    // 1. Burst of 200 terminal queries (DSR, DA1, OSC 10) must never accumulate in mirror VT.
    let mut burst = Vec::new();
    for _ in 0..200 {
        burst.extend_from_slice(b"\x1b[6n\x1b[c\x1b]10;?\x07");
    }
    mirror.apply_data_out(&burst);
    assert!(
        mirror.vt.take_responses().is_empty(),
        "mirror must discard local VT query responses after apply_data_out"
    );

    // 2. Unmatched DEC 2026 BSU + text without ESU buffers until sync_deadline, then flushes
    //    cleanly on poll_sync_timeout without writing to PTY!
    mirror.apply_data_out(b"\x1b[2J\x1b[H\x1b[?2026hSYNC_BUFFERED_TEXT");
    let deadline = mirror
        .sync_deadline()
        .expect("unmatched DEC 2026 BSU must arm sync_deadline");
    assert!(
        !mirror.visible_plain_text().contains("SYNC_BUFFERED_TEXT"),
        "BSU should buffer output until ESU or timeout"
    );
    assert!(
        !mirror.poll_sync_timeout(Instant::now()),
        "poll before deadline should not prematurely flush"
    );
    assert!(
        mirror.poll_sync_timeout(deadline + Duration::from_millis(1)),
        "poll at/after deadline must flush expired DEC 2026 sync"
    );
    assert!(mirror.sync_deadline().is_none());
    assert!(
        mirror.visible_plain_text().contains("SYNC_BUFFERED_TEXT"),
        "expired DEC 2026 buffer must be visible after timeout flush: {:?}",
        mirror.visible_plain_text()
    );
    assert!(mirror.vt.take_responses().is_empty());
}

#[test]
fn contextual_termd_status_chip_visibility_click_and_palette_actions() {
    let repo = TempRepo::new("termd-status-chip");
    create_task(repo.path(), "chip_task");
    let mut app = app_state(repo.path(), "chip_task", false, false, (120, 34));

    // Constant bottom-left cluster (`● orbitd · ○ termd · auto-wake`) stays aligned across all tabs.
    assert_eq!(app.active_mode, ViewMode::Board);
    assert!(app.should_show_termd_chip());
    let board_ui = compute_layout(&app, Rect::new(0, 0, 120, 34));
    assert!(board_ui.status_termd_chip.is_some());
    let board_screen = render_text(&app, 120, 34);
    assert!(board_screen.contains("○ termd"), "{board_screen}");

    // Switching to Agents (`2`) keeps the clickable `○ termd` chip aligned in the status bar.
    press(&mut app, KeyCode::Char('2'));
    assert!(app.should_show_termd_chip());
    let agents_ui = compute_layout(&app, Rect::new(0, 0, 120, 34));
    let chip = agents_ui
        .status_termd_chip
        .expect("termd chip must appear on Agents tab");
    let agents_screen = render_text(&app, 120, 34);
    assert!(agents_screen.contains("○ termd"), "{agents_screen}");

    // Clicking `○ termd off` emits AppAction::StartTermd.
    let click_actions = app.reduce(mouse_click(chip.x, chip.y));
    assert!(
        click_actions.contains(&AppAction::StartTermd),
        "clicking stopped termd chip must emit StartTermd: {click_actions:?}"
    );

    // Once connected, chip displays `● termd` across tabs and clicking shows safe info toast (no stop).
    app.reduce(AppEvent::Termd(TermdClientEvent::Connected {
        server_instance_id: "srv-1".to_string(),
    }));
    press(&mut app, KeyCode::Char('1'));
    assert!(app.should_show_termd_chip());
    let connected_ui = compute_layout(&app, Rect::new(0, 0, 120, 34));
    let chip_on = connected_ui
        .status_termd_chip
        .expect("termd chip visible while connected");
    let connected_screen = render_text(&app, 120, 34);
    assert!(connected_screen.contains("● termd"), "{connected_screen}");
    let safe_click = app.reduce(mouse_click(chip_on.x, chip_on.y));
    assert!(
        !safe_click.contains(&AppAction::StopTermd),
        "clicking running termd chip must not kill live agents: {safe_click:?}"
    );
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.text.contains("orbit-termd running")),
        "expected safe running toast: {:?}",
        app.toast
    );

    // Command Palette exposes Stop orbit-termd while connected and Start while disconnected.
    let items_on = app.palette_items("termd");
    assert!(items_on.iter().any(|i| i.id == "act:termd_stop"));
    app.reduce(AppEvent::Termd(TermdClientEvent::Disconnected {
        reason: "stopped".to_string(),
    }));
    let items_off = app.palette_items("termd");
    assert!(items_off.iter().any(|i| i.id == "act:termd_start"));
}

#[test]
fn spawn_second_executor_auto_suggests_slot_and_selects_new_termd_seat() {
    let repo = TempRepo::new("spawn-second-executor");
    create_task(repo.path(), "task_multi");

    // Existing default `executor` is already bound via rex_block.
    bind_role_with_generation(
        repo.path(),
        BindRoleRequest {
            task_id: "task_multi".to_string(),
            role: "executor".to_string(),
            session_id: "executor/rex1".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::RexBlock,
            handle: Some("rex://block:existing".to_string()),
            acp_session_id: None,
            cwd: Some(repo.path().display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        None,
        5.0,
    )
    .unwrap();

    let mut app = app_state(repo.path(), "task_multi", false, false, (120, 36));
    press(&mut app, KeyCode::Char('2'));
    press(&mut app, KeyCode::Char('n'));

    // Cycle Role until `executor` is selected -> occupied default seat auto-suggests Slot "2"!
    press(&mut app, KeyCode::Tab); // focus Role (field 1)
    for _ in 0..8 {
        if let Some(ModalState::SpawnAgent {
            roles, role_idx, ..
        }) = app.modal.as_ref()
            && roles.get(*role_idx).map(String::as_str) == Some("executor")
        {
            break;
        }
        press(&mut app, KeyCode::Right);
    }
    match app.modal.as_ref().unwrap() {
        ModalState::SpawnAgent {
            roles,
            role_idx,
            slot,
            role_occupied,
            replace,
            ..
        } => {
            assert_eq!(roles[*role_idx], "executor");
            assert!(*role_occupied);
            assert!(!*replace);
            assert_eq!(slot, "2", "occupied executor must auto-suggest free slot 2");
        }
        other => panic!("expected SpawnAgent modal, got {other:?}"),
    }

    // Enter emits SpawnNativeAgent for `executor:2` and keeps modal open until MutationDone settles.
    let actions = press(&mut app, KeyCode::Enter);
    assert!(matches!(
        actions.as_slice(),
        [AppAction::SpawnNativeAgent(act)]
            if act.task_id == "task_multi" && act.role == "executor:2" && !act.replace
    ));
    assert!(
        matches!(app.modal, Some(ModalState::SpawnAgent { .. })),
        "modal stays open so bind/spawn errors surface inline"
    );

    // Simulate successful bind of `executor:2` on `termd://term_exec2` and MutationDone + RefreshDone.
    bind_role_with_generation(
        repo.path(),
        BindRoleRequest {
            task_id: "task_multi".to_string(),
            role: "executor:2".to_string(),
            session_id: "executor:2/abc123".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_exec2".to_string()),
            acp_session_id: None,
            cwd: Some(repo.path().display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: false,
            liveness_override: None,
        },
        Some(1),
        5.0,
    )
    .unwrap();

    let mut_actions = app.reduce(AppEvent::MutationDone(orbit_tui::app::MutationOutcome {
        ok: true,
        exit_code: 0,
        label: "spawn_agent|task_multi|executor:2|term_exec2".to_string(),
        message: "Spawned executor:2 (pi) on termd://term_exec2".to_string(),
    }));
    assert!(app.modal.is_none());
    assert!(mut_actions.contains(&AppAction::FetchStatus));

    let fresh = read_global_status(repo.path(), true, false).unwrap();
    let ref_actions = app.reduce(AppEvent::RefreshDone(Ok(fresh)));
    // Must select the NEW `termd://term_exec2` seat (NOT the existing rex_block `executor/rex1`!).
    assert_eq!(
        app.selected_native_term_id().as_deref(),
        Some("term_exec2"),
        "must focus newly spawned executor:2 native seat rather than existing rex executor"
    );
    assert!(ref_actions.iter().any(|a| matches!(
        a,
        AppAction::TermdAttach { term_id, .. } if term_id == "term_exec2"
    )));
}

#[test]
fn logs_split_toggle_and_resize_in_agents_emits_termd_resize_and_shows_hide_hint() {
    let (_repo, mut app) = fixture_with_native_seat("logs-resize", false, false);
    app.terminal_size = (120, 40);
    let _ = select_native_agents(&mut app);
    assert_eq!(app.active_mode, ViewMode::Live);
    let (cols_full, rows_full) = app.native_terminal_viewport_dims().expect("full dims");
    let _ = app.reduce(AppEvent::Termd(native_attached_event(
        "term_demo",
        cols_full,
        rows_full,
    )));

    // Opening logs pane (`l`) shrinks viewport height, emits TermdResize, and renders `l hide`.
    let open_actions = press(&mut app, KeyCode::Char('l'));
    assert!(app.logs.visible);
    let (cols_split, rows_split) = app.native_terminal_viewport_dims().expect("split dims");
    assert!(
        rows_split < rows_full,
        "opening logs pane must shrink Agents viewport height ({rows_split} < {rows_full})"
    );
    assert_eq!(
        open_actions,
        vec![AppAction::TermdResize {
            term_id: "term_demo".to_string(),
            cols: cols_split,
            rows: rows_split,
        }]
    );

    let backend = TestBackend::new(120, 40);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| orbit_tui::views::render(&app, f)).unwrap();
    let screen: String = (0..40)
        .map(|y| {
            (0..120)
                .map(|x| cell_text(term.backend().buffer(), x, y))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        screen.contains("l hide"),
        "logs split header must advertise `l hide` dismissal hint"
    );

    // Resizing logs divider via keyboard `[` while focused on Logs emits TermdResize.
    app.focus = orbit_tui::app::FocusPane::Logs;
    let shrink_actions = press(&mut app, KeyCode::Char('['));
    let (cols_resized, rows_resized) = app.native_terminal_viewport_dims().expect("resized dims");
    assert_ne!(rows_resized, rows_split);
    assert_eq!(
        shrink_actions,
        vec![AppAction::TermdResize {
            term_id: "term_demo".to_string(),
            cols: cols_resized,
            rows: rows_resized,
        }]
    );

    // Hiding logs pane (`l`) restores full height, moves focus back to Main, and emits TermdResize.
    let close_actions = press(&mut app, KeyCode::Char('l'));
    assert!(!app.logs.visible);
    assert_eq!(app.focus, orbit_tui::app::FocusPane::Main);
    assert_eq!(
        close_actions,
        vec![AppAction::TermdResize {
            term_id: "term_demo".to_string(),
            cols: cols_full,
            rows: rows_full,
        }]
    );

    // Readonly mode toggling logs pane must never emit TermdResize.
    app.readonly = true;
    let ro_actions = press(&mut app, KeyCode::Char('l'));
    assert!(app.logs.visible);
    assert!(
        ro_actions.is_empty(),
        "readonly mode must not emit TermdResize on logs toggle: {ro_actions:?}"
    );
}

#[test]
fn live_u_retires_selected_native_or_external_seat_and_clean_exit_renders_exited() {
    let (repo, mut app) = fixture_with_native_seat("live-u-retire", false, false);
    let root = repo.path();

    // Add a second slotted native seat (`executor:2`) and a separate task with an external seat
    // whose status is `session_end` (clean exit) to verify both clean-exit rendering and `u`.
    orbit_core::v5::sessions::bind_role_with_generation(
        root,
        BindRoleRequest {
            task_id: "agents_demo".to_string(),
            role: "executor:2".to_string(),
            session_id: "executor:2/slot2".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_slot2".to_string()),
            acp_session_id: None,
            cwd: Some(root.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        Some(1),
        2.0,
    )
    .expect("bind slotted native seat");

    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut ext_task = CreateTaskRequest::simple("ext_task", "External seat task", "planner/p1");
    ext_task.next = "executor — pending work".to_string();
    rw.create_task(ext_task).unwrap();
    drop(rw);

    let ext_seat = orbit_core::v5::sessions::bind_role(
        root,
        BindRoleRequest {
            task_id: "ext_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/ext1".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::TmuxPane,
            handle: Some("%99".to_string()),
            acp_session_id: None,
            cwd: Some(root.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .expect("bind external seat");

    // Clean `session_end` seat-status must render as `exited` (NOT `crashed` or `idle`).
    let mut clean_end = orbit_core::v5::seat_status::SeatRuntimeStatus::new(
        &ext_seat,
        orbit_core::v5::seat_status::SeatRuntimeState::Idle,
        orbit_core::v5::seat_status::SeatStatusSource::Termd,
        orbit_core::v5::acp_events::now_epoch_ms(),
    );
    clean_end.last_event = "session_end".to_string();
    clean_end.detail = "native_termd session exited cleanly (code 0)".to_string();
    orbit_core::v5::seat_status::upsert_seat_status(root, clean_end).unwrap();

    let fresh = orbit_tui::v5_adapter::load_status_auto(root).unwrap();
    app.reduce(AppEvent::RefreshDone(Ok(fresh)));
    app.enter_live_mode();
    app.live.collapsed_tasks.clear();
    app.live.collapsed_roles.clear();
    app.live.focus = orbit_tui::views::live::LiveFocus::Roles;

    // Verify clean `session_end` maps to RoleActivity::Exited in task_live runtime.
    let ext_snap = app.task_live.get("ext_task").expect("ext_task snapshot");
    assert_eq!(
        ext_snap.runtime.role_activity.get("executor").copied(),
        Some(orbit_tui::v5_adapter::RoleActivity::Exited)
    );

    // 1. Live `u` works on a LIVE (non-exited) slotted native seat (`executor:2`), pre-selecting it
    //    and emitting `RunUnbindSeat` with `role == "executor:2"`.
    let nav_rows = app.live.build_nav_rows();
    let slot2_idx = nav_rows
        .iter()
        .position(|r| {
            matches!(
                &r.target,
                orbit_tui::views::live::LiveNavTarget::Seat {
                    task_id,
                    seat_key,
                    ..
                } if task_id == "agents_demo" && seat_key == "executor:2/slot2"
            )
        })
        .expect("slot2 row in nav tree");
    app.live.nav_cursor = slot2_idx;
    let _ = press(&mut app, KeyCode::Enter);
    let _ = press(&mut app, KeyCode::Char('u'));
    match app.modal.as_ref() {
        Some(ModalState::ConfirmUnbind {
            task_id,
            seats,
            selected_idx,
        }) => {
            assert_eq!(task_id, "agents_demo");
            assert_eq!(seats[*selected_idx].seat_key(), "executor:2");
            assert_eq!(seats[*selected_idx].session_id, "executor:2/slot2");
        }
        other => panic!("expected ConfirmUnbind pre-selecting executor:2, got {other:?}"),
    }
    // W3 regression: native termd confirmation modal must disclose process termination.
    let backend = TestBackend::new(120, 40);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| orbit_tui::views::render(&app, f)).unwrap();
    let modal_screen: String = (0..40)
        .map(|y| {
            (0..120)
                .map(|x| cell_text(term.backend().buffer(), x, y))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        modal_screen.contains("Stops native termd process"),
        "native termd retire modal must disclose process termination:\n{modal_screen}"
    );
    let actions = press(&mut app, KeyCode::Char('y'));
    assert!(
        actions.iter().any(|a| matches!(
            a,
            AppAction::TermdDetach { term_id } if term_id == "term_slot2"
        )),
        "retiring attached native seat must emit TermdDetach: {actions:?}"
    );
    let unbind_slot2 = actions
        .iter()
        .find_map(|a| match a {
            AppAction::RunUnbindSeat(req) => Some(req.clone()),
            _ => None,
        })
        .expect("RunUnbindSeat action for executor:2");
    assert_eq!(unbind_slot2.task_id, "agents_demo");
    assert_eq!(unbind_slot2.role, "executor:2");
    let (out, removed_term_id) =
        orbit_tui::v5_adapter::execute_unbind_seat_with_removed(root, &unbind_slot2);
    assert!(out.ok, "slot2 retire failed: {out:?}");
    assert_eq!(removed_term_id.as_deref(), Some("term_slot2"));
    let remaining = orbit_tui::v5_adapter::load_task_sessions(root, "agents_demo");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].seat_key(), "executor");

    // B1 regression: (a) different-session rebind AND (b) same-session_id `--replace` onto a
    // new native termd handle must both fail closed, keep active claims intact, and return `None`
    // for `native_term_id` so the replacement PTY is never terminated.
    let stale_exec_action = orbit_tui::v5_adapter::UnbindSeatAction {
        task_id: "agents_demo".to_string(),
        role: "executor".to_string(),
        session_id: "executor/stale_old".to_string(),
        expected_binding: None,
    };
    let (stale_out, stale_term_id) =
        orbit_tui::v5_adapter::execute_unbind_seat_with_removed(root, &stale_exec_action);
    assert!(
        !stale_out.ok,
        "stale session_id must not retire rebound seat"
    );
    assert!(
        stale_term_id.is_none(),
        "rejected stale retirement must never return a term_id to terminate"
    );
    let current_exec = orbit_tui::v5_adapter::load_task_sessions(root, "agents_demo")
        .into_iter()
        .find(|s| s.seat_key() == "executor")
        .expect("current executor seat");
    let captured_old_binding = orbit_actions::SeatBindingExpectation::from_record(&current_exec);
    orbit_core::v5::sessions::bind_role_with_generation(
        root,
        BindRoleRequest {
            task_id: "agents_demo".to_string(),
            role: "executor".to_string(),
            session_id: current_exec.session_id.clone(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_replacement".to_string()),
            acp_session_id: None,
            cwd: Some(root.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        Some(9),
        2.0,
    )
    .expect("same-session_id replace onto term_replacement");
    let mut rw_claim = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let replacement_claim = rw_claim
        .acquire_claim(orbit_core::storage::AcquireClaimRequest {
            task_id: "agents_demo".to_string(),
            slice_id: None,
            session: current_exec.session_id.clone(),
            resources: vec!["shared/replacement".to_string()],
            job: "held by replacement".to_string(),
            pid: Some(std::process::id()),
            host: None,
            ttl_seconds: Some(300),
        })
        .unwrap();
    drop(rw_claim);
    let same_id_stale_action = orbit_tui::v5_adapter::UnbindSeatAction {
        task_id: "agents_demo".to_string(),
        role: "executor".to_string(),
        session_id: current_exec.session_id.clone(),
        expected_binding: Some(captured_old_binding),
    };
    let (swap_out, swap_term_id) =
        orbit_tui::v5_adapter::execute_unbind_seat_with_removed(root, &same_id_stale_action);
    assert!(
        !swap_out.ok,
        "same-session_id handle swap must reject stale binding retirement"
    );
    assert!(
        swap_term_id.is_none(),
        "rejected same-session_id swap must not return replacement term_id"
    );
    let after_swap_seats = orbit_tui::v5_adapter::load_task_sessions(root, "agents_demo");
    assert_eq!(after_swap_seats.len(), 1);
    assert_eq!(
        after_swap_seats[0].handle.as_deref(),
        Some("termd://term_replacement")
    );
    let ro_claim = JsonlDirStorage::open(root, OpenMode::ReadOnly).unwrap();
    assert!(
        ro_claim
            .list_claims()
            .unwrap()
            .iter()
            .any(|c| c.claim_id == replacement_claim.claim_id),
        "claim held by same-session_id replacement must remain intact"
    );

    // Moved-slot regression: if bare `executor` is unbound and the exact same session/handle/gen
    // is rebound onto `executor:2` as the sole executor, confirming the stale bare `executor`
    // binding must fail closed, keep `executor:2` + its claim, and return `native_term_id == None`.
    let live_exec = after_swap_seats[0].clone();
    let expected_bare_exec = orbit_actions::SeatBindingExpectation::from_record(&live_exec);
    orbit_actions::unbind_seat(
        root,
        orbit_core::v5::sessions::UnbindRoleRequest {
            task_id: "agents_demo".to_string(),
            role: "executor".to_string(),
            session_id: Some(live_exec.session_id.clone()),
            force: true,
        },
        2.0,
    )
    .expect("unbind bare executor");
    orbit_core::v5::sessions::bind_role_with_generation(
        root,
        BindRoleRequest {
            task_id: "agents_demo".to_string(),
            role: "executor:2".to_string(),
            session_id: live_exec.session_id.clone(),
            harness: live_exec.harness.clone(),
            transport: live_exec.transport,
            handle: live_exec.handle.clone(),
            acp_session_id: None,
            cwd: live_exec.cwd.clone(),
            model: None,
            thinking: None,
            host: None,
            pid: live_exec.pid,
            replace: true,
            liveness_override: None,
        },
        live_exec.termd_generation,
        2.0,
    )
    .expect("bind moved session onto executor:2");
    let moved_stale_action = orbit_tui::v5_adapter::UnbindSeatAction {
        task_id: "agents_demo".to_string(),
        role: "executor".to_string(),
        session_id: live_exec.session_id.clone(),
        expected_binding: Some(expected_bare_exec),
    };
    let (moved_out, moved_term_id) =
        orbit_tui::v5_adapter::execute_unbind_seat_with_removed(root, &moved_stale_action);
    assert!(
        !moved_out.ok,
        "stale bare executor action must not retire moved executor:2 seat"
    );
    assert!(
        moved_term_id.is_none(),
        "rejected moved-slot retirement must not return a term_id to terminate"
    );
    let after_move_seats = orbit_tui::v5_adapter::load_task_sessions(root, "agents_demo");
    assert_eq!(after_move_seats.len(), 1);
    assert_eq!(after_move_seats[0].seat_key(), "executor:2");
    let ro_after_move = JsonlDirStorage::open(root, OpenMode::ReadOnly).unwrap();
    assert!(
        ro_after_move
            .list_claims()
            .unwrap()
            .iter()
            .any(|c| c.claim_id == replacement_claim.claim_id),
        "claim held by moved executor:2 seat must remain intact"
    );

    // W3 regression: with 18 seats, ConfirmUnbind must scroll the list while keeping the
    // selected seat, native termd process termination warning, and confirm footer visible.
    let many_seats: Vec<orbit_core::v5::sessions::SessionRecord> = (1..=18)
        .map(|i| {
            let mut rec = after_swap_seats[0].clone();
            rec.slot = Some(i.to_string());
            rec.session_id = format!("executor:{i}/s{i:02}");
            rec.handle = Some(format!("termd://term_{i:02}"));
            rec
        })
        .collect();
    app.modal = Some(ModalState::ConfirmUnbind {
        task_id: "agents_demo".to_string(),
        seats: many_seats,
        selected_idx: 16,
    });
    let backend_many = TestBackend::new(120, 40);
    let mut term_many = Terminal::new(backend_many).unwrap();
    term_many
        .draw(|f| orbit_tui::views::render(&app, f))
        .unwrap();
    let many_screen: String = (0..40)
        .map(|y| {
            (0..120)
                .map(|x| cell_text(term_many.backend().buffer(), x, y))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        many_screen.contains("executor:17/s17"),
        "selected seat 17 must be scrolled into view:\n{many_screen}"
    );
    assert!(
        many_screen.contains("Stops native termd process"),
        "native termd termination warning must remain pinned and unclipped for 18 seats:\n{many_screen}"
    );
    assert!(
        many_screen.contains("confirm unbind/retire"),
        "confirm footer must remain pinned and unclipped for 18 seats:\n{many_screen}"
    );
    assert!(
        many_screen.contains("(17/18)"),
        "scrolled ConfirmUnbind title must show position (17/18):\n{many_screen}"
    );
    app.modal = None;

    // 2. Live `u` works on an EXTERNAL seat (`ext_task` / `executor`) even when Board selected_task
    //    is still `agents_demo`, and confirming safely retires it (resetting stale Next -> human).
    let fresh2 = orbit_tui::v5_adapter::load_status_auto(root).unwrap();
    app.reduce(AppEvent::RefreshDone(Ok(fresh2)));
    app.live.focus = orbit_tui::views::live::LiveFocus::Roles;
    let nav_rows2 = app.live.build_nav_rows();
    let ext_idx = nav_rows2
        .iter()
        .position(|r| {
            matches!(
                &r.target,
                orbit_tui::views::live::LiveNavTarget::Seat {
                    task_id,
                    seat_key,
                    ..
                } if task_id == "ext_task" && seat_key == "executor/ext1"
            )
        })
        .expect("ext_task seat row in nav tree");
    app.live.nav_cursor = ext_idx;
    let _ = press(&mut app, KeyCode::Char('u'));
    match app.modal.as_ref() {
        Some(ModalState::ConfirmUnbind {
            task_id,
            seats,
            selected_idx,
        }) => {
            assert_eq!(task_id, "ext_task");
            assert_eq!(seats[*selected_idx].session_id, "executor/ext1");
        }
        other => panic!("expected ConfirmUnbind for ext_task, got {other:?}"),
    }
    let ext_actions = press(&mut app, KeyCode::Enter);
    let unbind_ext = ext_actions
        .iter()
        .find_map(|a| match a {
            AppAction::RunUnbindSeat(req) => Some(req.clone()),
            _ => None,
        })
        .expect("RunUnbindSeat action for ext_task");
    let ext_out = orbit_tui::v5_adapter::execute_unbind_seat(root, &unbind_ext);
    assert!(ext_out.ok, "ext_task retire failed: {ext_out:?}");
    assert!(ext_out.message.contains("reset Next to human"));
    assert!(orbit_tui::v5_adapter::load_task_sessions(root, "ext_task").is_empty());
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).unwrap();
    let ext_state = ro.get_task("ext_task").unwrap();
    assert!(
        ext_state.next.starts_with("human"),
        "retiring seat owning Next must reset Next to human, got: {}",
        ext_state.next
    );
}

// ---------------------------------------------------------------------------
// 11. Multi-client viewport bottom-anchoring + Size Leader handoff on TERMINAL
// ---------------------------------------------------------------------------

#[test]
fn shorter_non_leader_viewport_anchors_to_bottom_and_scrolls_up_seamlessly() {
    use orbit_tui::terminal_view::TerminalMirror;

    let mut mirror = TerminalMirror::new("term_tall", 80, 24);
    // Emit 34 lines (10 lines into scrollback + 24 live rows: L00..L33).
    let mut payload = String::new();
    for i in 0..34 {
        if i > 0 {
            payload.push_str("\r\n");
        }
        payload.push_str(&format!("LINE_{i:02}"));
    }
    mirror.apply_data_out(payload.as_bytes());
    assert_eq!(mirror.vt.scrollback_len(), 10);

    // Render 24-row PTY into a shorter 10-row local viewport at live bottom (`scroll_offset = 0`).
    let area = Rect::new(0, 0, 80, 10);
    let mut buf = Buffer::empty(area);
    let cursor = mirror.render_cells_to_buffer(&mut buf, area, TerminalInputMode::Passthrough);
    let rendered: Vec<String> = (0..10)
        .map(|y| {
            (0..80)
                .map(|x| cell_text(&buf, x, y))
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect();
    assert_eq!(
        rendered[0], "LINE_24",
        "top visible row should be live row 14 (LINE_24)"
    );
    assert_eq!(
        rendered[9], "LINE_33",
        "bottom input row (LINE_33) must stay visible"
    );
    assert_eq!(
        cursor.map(|(_, y)| y),
        Some(9),
        "cursor on PTY row 23 must remap to viewport row 9"
    );
    assert!(
        mirror.visible_plain_text().contains("LINE_33")
            && !mirror.visible_plain_text().contains("LINE_10"),
        "visible_plain_text must reflect anchored viewport slice"
    );

    // Growing viewport 10 -> 11 rows after scrolling up 2 (`LINE_22` at row 0) must keep
    // `LINE_22` pinned at row 0 instead of jumping to `LINE_21`, and subsequent scroll steps
    // must rebase cleanly.
    mirror.scroll_up(2);
    let mut buf_s2 = Buffer::empty(area);
    mirror.render_cells_to_buffer(&mut buf_s2, area, TerminalInputMode::CopyScrollback);
    let top_before_grow: String = (0..80).map(|x| cell_text(&buf_s2, x, 0)).collect();
    assert_eq!(top_before_grow.trim_end(), "LINE_22");

    let area_11 = Rect::new(0, 0, 80, 11);
    let mut buf_grow = Buffer::empty(area_11);
    mirror.render_cells_to_buffer(&mut buf_grow, area_11, TerminalInputMode::CopyScrollback);
    let top_after_grow: String = (0..80).map(|x| cell_text(&buf_grow, x, 0)).collect();
    assert_eq!(
        top_after_grow.trim_end(),
        "LINE_22",
        "growing pane from 10 to 11 rows must preserve absolute top row LINE_22"
    );
    // One more scroll_up steps cleanly from LINE_22 -> LINE_21; scrolling down 2 reaches bottom.
    mirror.scroll_up(1);
    let mut buf_up1 = Buffer::empty(area_11);
    mirror.render_cells_to_buffer(&mut buf_up1, area_11, TerminalInputMode::CopyScrollback);
    let top_up1: String = (0..80).map(|x| cell_text(&buf_up1, x, 0)).collect();
    assert_eq!(top_up1.trim_end(), "LINE_21");
    mirror.scroll_down(2);
    assert_eq!(mirror.scroll_offset, 0);
    // Restore 10-row viewport for the remaining continuity assertions.
    let mut buf_10_again = Buffer::empty(area);
    mirror.render_cells_to_buffer(&mut buf_10_again, area, TerminalInputMode::Passthrough);

    // Scrolling up 14 lines reaches top of live screen (LINE_10), then 1 more enters scrollback (LINE_09).
    mirror.scroll_up(14);
    let mut buf_top = Buffer::empty(area);
    mirror.render_cells_to_buffer(&mut buf_top, area, TerminalInputMode::CopyScrollback);
    let row0_live: String = (0..80).map(|x| cell_text(&buf_top, x, 0)).collect();
    assert!(
        row0_live.trim_end() == "LINE_10",
        "expected LINE_10, got {row0_live:?}"
    );

    mirror.scroll_up(1);
    let mut buf_hist = Buffer::empty(area);
    mirror.render_cells_to_buffer(&mut buf_hist, area, TerminalInputMode::CopyScrollback);
    let row0_hist: String = (0..80).map(|x| cell_text(&buf_hist, x, 0)).collect();
    assert!(
        row0_hist.trim_end() == "LINE_09",
        "scrolling past top of live screen must seamlessly enter scrollback: got {row0_hist:?}"
    );

    // Hidden hardware cursor at (0,0) must NOT drag bottom-anchored content back to row 0.
    mirror.jump_to_bottom();
    mirror.apply_data_out(b"\x1b[?25l\x1b[1;1H");
    let mut buf_hidden = Buffer::empty(area);
    let hidden_cursor =
        mirror.render_cells_to_buffer(&mut buf_hidden, area, TerminalInputMode::Passthrough);
    assert!(hidden_cursor.is_none());
    let bottom_row: String = (0..80).map(|x| cell_text(&buf_hidden, x, 9)).collect();
    assert_eq!(
        bottom_row.trim_end(),
        "LINE_33",
        "hidden cursor at (0,0) must keep bottom input box visible"
    );

    // Sparse/fresh screen (only 3 lines written in 24-row PTY) stays anchored at row 0 (not blank).
    let mut sparse = TerminalMirror::new("term_sparse", 80, 24);
    sparse.apply_data_out(b"FRESH_TOP\r\nPROMPT_ROW_1");
    let mut buf_sparse = Buffer::empty(area);
    let sparse_cursor =
        sparse.render_cells_to_buffer(&mut buf_sparse, area, TerminalInputMode::Passthrough);
    let sparse_r0: String = (0..80).map(|x| cell_text(&buf_sparse, x, 0)).collect();
    assert_eq!(sparse_r0.trim_end(), "FRESH_TOP");
    assert_eq!(sparse_cursor.map(|(_, y)| y), Some(1));

    // PTY resize (SizeControl 80x24 -> 80x25 -> 80x23) pulls/pushes VT history; scrolled-up
    // viewport MUST keep the exact absolute top line (`LINE_22`) pinned across both resizes.
    use orbit_protocol::{SizeControlAction, SizeControlPayload};
    let mut pty_resize = TerminalMirror::new("term_pty_resize", 80, 24);
    pty_resize.apply_data_out(payload.as_bytes());
    pty_resize.sync_viewport_rows(10);
    pty_resize.scroll_up(2);
    let read_top = |m: &TerminalMirror| -> String {
        let mut b = Buffer::empty(area);
        m.render_cells_to_buffer(&mut b, area, TerminalInputMode::CopyScrollback);
        (0..80)
            .map(|x| cell_text(&b, x, 0))
            .collect::<String>()
            .trim_end()
            .to_string()
    };
    assert_eq!(read_top(&pty_resize), "LINE_22");

    pty_resize.apply_size_control(SizeControlPayload {
        action: SizeControlAction::Status,
        leader_client_id: Some("orbit-tui#1".to_string()),
        cols: 80,
        rows: 25,
    });
    assert_eq!(
        read_top(&pty_resize),
        "LINE_22",
        "PTY grow 80x24 -> 80x25 pulling a scrollback row must keep LINE_22 pinned at row 0"
    );

    pty_resize.apply_size_control(SizeControlPayload {
        action: SizeControlAction::Status,
        leader_client_id: Some("orbit-tui#1".to_string()),
        cols: 80,
        rows: 23,
    });
    assert_eq!(
        read_top(&pty_resize),
        "LINE_22",
        "PTY shrink 80x25 -> 80x23 pushing a row into scrollback must keep LINE_22 pinned at row 0"
    );

    // Split chunks moving cursor to (0,0) (`ESC[H`) then writing `X` while scrolled up must
    // NOT recompute the live anchor from transient cursor position or clear `scroll_offset`.
    let mut split_chunks = TerminalMirror::new("term_split_chunks", 80, 24);
    split_chunks.apply_data_out(payload.as_bytes());
    split_chunks.sync_viewport_rows(10);
    split_chunks.scroll_up(2);
    assert_eq!(read_top(&split_chunks), "LINE_22");
    assert_eq!(split_chunks.scroll_offset, 2);

    split_chunks.apply_data_out(b"\x1b[H");
    split_chunks.apply_data_out(b"X");
    assert_eq!(
        split_chunks.scroll_offset, 2,
        "split ESC[H] + X chunks must not clear scroll_offset"
    );
    assert_eq!(
        read_top(&split_chunks),
        "LINE_22",
        "split ESC[H] + X chunks must keep scrolled top pinned at LINE_22"
    );

    // Sparse screen (12 lines LINE_00..11 in 80x24 PTY) must preserve sparse bottom boundary
    // across unchanged SizeControl Status and host viewport growth (no blank-bottom offset inflation).
    let mut sparse_payload = String::new();
    for i in 0..12 {
        if i > 0 {
            sparse_payload.push_str("\r\n");
        }
        sparse_payload.push_str(&format!("LINE_{i:02}"));
    }
    let mut sparse_scroll = TerminalMirror::new("term_sparse_scroll", 80, 24);
    sparse_scroll.apply_data_out(sparse_payload.as_bytes());
    sparse_scroll.sync_viewport_rows(10);
    sparse_scroll.scroll_up(2);
    assert_eq!(sparse_scroll.scroll_offset, 2);
    assert_eq!(read_top(&sparse_scroll), "LINE_00");

    // Unchanged same-size SizeControl Status must NOT inflate scroll_offset from 2 -> 14.
    sparse_scroll.apply_size_control(SizeControlPayload {
        action: SizeControlAction::Status,
        leader_client_id: Some("orbit-tui#1".to_string()),
        cols: 80,
        rows: 24,
    });
    assert_eq!(
        sparse_scroll.scroll_offset, 2,
        "unchanged SizeControl Status must not inflate sparse scroll_offset"
    );
    sparse_scroll.scroll_down(3);
    assert_eq!(sparse_scroll.scroll_offset, 0);
    assert_eq!(
        read_top(&sparse_scroll),
        "LINE_02",
        "scroll_down(3) from top of sparse 12-line screen must land on live LINE_02"
    );

    // Growing sparse viewport 10 -> 11 while scrolled up 2 rebases offset 2 -> 1 so scroll_down(1) reaches 0.
    sparse_scroll.scroll_up(2);
    assert_eq!(sparse_scroll.scroll_offset, 2);
    sparse_scroll.sync_viewport_rows(11);
    assert_eq!(sparse_scroll.scroll_offset, 1);
    sparse_scroll.scroll_down(1);
    assert_eq!(
        sparse_scroll.scroll_offset, 0,
        "growing sparse viewport 10 -> 11 then scroll_down(1) must return to live bottom (0)"
    );

    // Trailing CRLF sparse screen (LINE_00..11 each ending with CRLF, leaving visible cursor on
    // empty row 12): growing viewport 10 -> 11 while scrolled up 2 must keep LINE_01 pinned with
    // offset 1 (not clear offset to 0 / jump to LINE_02).
    let mut crlf_payload = String::new();
    for i in 0..12 {
        crlf_payload.push_str(&format!("LINE_{i:02}\r\n"));
    }
    let mut crlf_mirror = TerminalMirror::new("term_sparse_crlf", 80, 24);
    crlf_mirror.apply_data_out(crlf_payload.as_bytes());
    crlf_mirror.sync_viewport_rows(10);
    assert_eq!(read_top(&crlf_mirror), "LINE_03");
    crlf_mirror.scroll_up(2);
    assert_eq!(crlf_mirror.scroll_offset, 2);
    assert_eq!(read_top(&crlf_mirror), "LINE_01");

    crlf_mirror.sync_viewport_rows(11);
    assert_eq!(
        crlf_mirror.scroll_offset, 1,
        "growing CRLF sparse viewport 10 -> 11 must preserve trailing blank cursor row (offset 2 -> 1)"
    );
    let mut buf_crlf_11 = Buffer::empty(area_11);
    crlf_mirror.render_cells_to_buffer(
        &mut buf_crlf_11,
        area_11,
        TerminalInputMode::CopyScrollback,
    );
    let crlf_top_11: String = (0..80).map(|x| cell_text(&buf_crlf_11, x, 0)).collect();
    assert_eq!(
        crlf_top_11.trim_end(),
        "LINE_01",
        "growing CRLF sparse viewport 10 -> 11 must keep LINE_01 pinned at row 0"
    );
}

#[test]
fn non_leader_entering_passthrough_claims_size_leader_and_shows_pty_size_pill() {
    use orbit_protocol::{SizeControlAction, SizeControlPayload};

    let (_repo, mut app) = fixture_with_native_seat("non-leader-claim", false, false);
    app.terminal_size = (100, 24);
    select_native_agents(&mut app);

    // Attach as a NON-leader viewer to a taller/wider 160x48 PTY owned by another terminal.
    let mut attached = native_attached_event("term_demo", 160, 48);
    if let TermdClientEvent::Attached {
        ref mut size_control,
        ..
    } = attached
    {
        size_control.action = SizeControlAction::Status;
        size_control.leader_client_id = Some("orbit-tui#1".to_string());
    }
    app.reduce(AppEvent::Termd(attached));

    // Fill the 48-row PTY so row 47 holds the bottom input prompt.
    let mut out = String::new();
    for i in 0..48 {
        if i > 0 {
            out.push_str("\r\n");
        }
        out.push_str(&format!("ROW_{i:02}"));
    }
    app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: out.into_bytes(),
    }));

    // In NAV mode, header displays mismatched `PTY 160×48` pill AND bottom ROW_47 is visible.
    let nav_screen = render_text(&app, 100, 24);
    assert!(
        nav_screen.contains("PTY 160×48"),
        "mismatched non-leader PTY size pill missing:\n{nav_screen}"
    );
    assert!(
        nav_screen.contains("ROW_47"),
        "bottom input row ROW_47 must be visible in shorter viewer:\n{nav_screen}"
    );

    // Pressing Enter to enter TERMINAL mode emits TermdFocus + TermdClaimSizeLeader.
    let expected_dims = app.native_terminal_viewport_dims().expect("viewport dims");
    let enter_actions = press(&mut app, KeyCode::Enter);
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    assert!(
        enter_actions.contains(&AppAction::TermdFocus {
            term_id: "term_demo".to_string(),
            focused: true,
        }),
        "missing TermdFocus: {enter_actions:?}"
    );
    assert!(
        enter_actions.contains(&AppAction::TermdClaimSizeLeader {
            term_id: "term_demo".to_string(),
            cols: expected_dims.0,
            rows: expected_dims.1,
        }),
        "non-leader entering TERMINAL must claim size leader: {enter_actions:?}"
    );

    // Server confirms claim + resized PTY matching our local viewport.
    app.reduce(AppEvent::Termd(TermdClientEvent::SizeLeaderClaimed {
        term_id: "term_demo".to_string(),
        payload: SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("orbit-tui#2".to_string()),
            cols: expected_dims.0,
            rows: expected_dims.1,
        },
    }));
    let fitted_screen = render_text(&app, 100, 24);
    assert!(
        !fitted_screen.contains("PTY 160×48"),
        "mismatched PTY pill should disappear once fitted:\n{fitted_screen}"
    );

    // Exiting and re-entering TERMINAL while STILL confirmed leader at exact dims emits NO claim.
    app.term_input.exit_to_navigation();
    let reenter_actions = press(&mut app, KeyCode::Enter);
    assert_eq!(
        reenter_actions,
        vec![AppAction::TermdFocus {
            term_id: "term_demo".to_string(),
            focused: true,
        }],
        "already-leader at matching size should not re-claim: {reenter_actions:?}"
    );

    // If another client steals leadership, our mirror clears is_self_size_leader so entering
    // TERMINAL via `Ctrl+]` in NAV mode also reclaims size leader AND jumps scroll to bottom.
    app.reduce(AppEvent::Termd(TermdClientEvent::SizeControl {
        term_id: "term_demo".to_string(),
        payload: SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("orbit-tui#3".to_string()),
            cols: 160,
            rows: 48,
        },
    }));
    app.term_input.exit_to_navigation();
    if let Some(m) = app.term_mirrors.get_mut("term_demo") {
        m.scroll_up(5);
        assert!(m.scroll_offset > 0);
    }
    let ctrl_bracket = KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL);
    let reclaim_actions = app.reduce(AppEvent::Key(ctrl_bracket));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    assert_eq!(
        app.term_mirrors.get("term_demo").unwrap().scroll_offset,
        0,
        "NAV Ctrl+] entering Passthrough must snap scrollback to live bottom"
    );
    assert!(
        reclaim_actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdClaimSizeLeader { .. })),
        "NAV Ctrl+] entering TERMINAL after losing leadership must reclaim: {reclaim_actions:?}"
    );
}

#[tokio::test]
async fn termd_client_claim_size_leader_rpc_sends_resize_only_when_dimensions_differ() {
    use orbit_protocol::{
        ClientRole, Frame, FrameDecoder, FrameKind, HelloResult, METHOD_SESSION_CLAIM_SIZE_LEADER,
        ProtocolCapabilities, RpcRequest, RpcResponse, SessionAttachResult, SizeControlAction,
        SizeControlPayload, TERMD_PROTOCOL_VERSION, encode_ndjson_line,
    };
    use orbit_tui::termd_client::{TermdClientEvent, TermdClientHandle};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let client = TermdClientHandle::spawn_on_stream(client_io, ClientRole::Interactive, ev_tx);

    let server_task = tokio::spawn(async move {
        let mut reader = BufReader::new(server_io);
        let mut hello_line = String::new();
        reader.read_line(&mut hello_line).await.unwrap();
        let hello_req: RpcRequest = serde_json::from_str(&hello_line).unwrap();
        let hello_res = HelloResult {
            accepted: true,
            server_name: "fake-termd".to_string(),
            server_instance_id: "srv-claim-test".to_string(),
            negotiated_version: TERMD_PROTOCOL_VERSION,
            framed: true,
            capabilities: ProtocolCapabilities::default(),
            rejection_reason: None,
        };
        let hello_resp = RpcResponse::ok(hello_req.id, serde_json::to_value(hello_res).unwrap());
        let wire = encode_ndjson_line(&hello_resp).unwrap();
        let mut server_io = reader.into_inner();
        server_io.write_all(&wire).await.unwrap();
        server_io.flush().await.unwrap();

        let mut decoder = FrameDecoder::new();
        let mut buf = [0u8; 4096];
        let mut next_frame =
            async |s: &mut tokio::io::DuplexStream, d: &mut FrameDecoder| -> Frame {
                loop {
                    if let Some(f) = d.next_frame().unwrap() {
                        return f;
                    }
                    let n = s.read(&mut buf).await.unwrap();
                    assert!(n > 0, "unexpected EOF on server stream");
                    d.try_push(&buf[..n]).unwrap();
                }
            };

        // 1. Handle Attach RPC (return non-leader Status with 160x48).
        let attach_frame = next_frame(&mut server_io, &mut decoder).await;
        let attach_req: RpcRequest = attach_frame.decode_json().unwrap();
        let attach_res = SessionAttachResult {
            term_id: "term_claim".to_string(),
            channel_id: 7,
            generation: 1,
            history_end_line: 0,
            modes: WireTermModes::default(),
            facts: SessionFacts::default(),
            size_control: SizeControlPayload {
                action: SizeControlAction::Status,
                leader_client_id: Some("orbit-tui#1".to_string()),
                cols: 160,
                rows: 48,
            },
            required_credit_bytes: None,
        };
        let resp = RpcResponse::ok(attach_req.id, serde_json::to_value(attach_res).unwrap());
        server_io
            .write_all(&Frame::control_json(&resp).unwrap().encode().unwrap())
            .await
            .unwrap();

        // 2. Expect first ClaimSizeLeader RPC (originally 100x24, superseded by Resize 110x30
        //    before Grant arrives) -> reply Grant (still 160x48) -> expect ONLY Resize(110x30).
        let claim1 = next_frame(&mut server_io, &mut decoder).await;
        let claim1_req: RpcRequest = claim1.decode_json().unwrap();
        assert_eq!(claim1_req.method, METHOD_SESSION_CLAIM_SIZE_LEADER);
        assert_eq!(claim1_req.params.unwrap()["channel_id"], 7);
        // Pause briefly so the client's queued `resize(110, 30)` supersedes the pending claim
        // BEFORE we send the Grant response.
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        let ctrl1 = SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("orbit-tui#2".to_string()),
            cols: 160,
            rows: 48,
        };
        let resp1 = RpcResponse::ok(claim1_req.id, serde_json::to_value(ctrl1).unwrap());
        server_io
            .write_all(&Frame::control_json(&resp1).unwrap().encode().unwrap())
            .await
            .unwrap();

        let resize_frame = next_frame(&mut server_io, &mut decoder).await;
        assert_eq!(resize_frame.kind, FrameKind::Resize);
        assert_eq!(resize_frame.channel_id, 7);
        let rpayload = resize_frame.decode_resize().unwrap();
        assert_eq!(
            (rpayload.cols, rpayload.rows),
            (110, 30),
            "superseded pending claim must send latest 110x30 resize, never stale 100x24"
        );

        // 3. Second ClaimSizeLeader RPC when server is ALREADY 110x30 -> must NOT emit Resize.
        let claim2 = next_frame(&mut server_io, &mut decoder).await;
        let claim2_req: RpcRequest = claim2.decode_json().unwrap();
        assert_eq!(claim2_req.method, METHOD_SESSION_CLAIM_SIZE_LEADER);
        let ctrl2 = SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("orbit-tui#2".to_string()),
            cols: 110,
            rows: 30,
        };
        let resp2 = RpcResponse::ok(claim2_req.id, serde_json::to_value(ctrl2).unwrap());
        server_io
            .write_all(&Frame::control_json(&resp2).unwrap().encode().unwrap())
            .await
            .unwrap();

        let unexpected = tokio::time::timeout(
            std::time::Duration::from_millis(80),
            server_io.read(&mut buf),
        )
        .await;
        assert!(
            unexpected.is_err(),
            "client must not send redundant Resize when PTY already matches target size"
        );
    });

    client.attach("term_claim".to_string(), true);
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(2), ev_rx.recv())
            .await
            .expect("attach event timeout")
            .expect("event channel open")
        {
            TermdClientEvent::Attached { term_id, .. } if term_id == "term_claim" => break,
            _ => continue,
        }
    }

    // Send claim(100, 24) immediately followed by resize(110, 30) before Grant arrives.
    client.claim_size_leader("term_claim".to_string(), 100, 24);
    client.resize("term_claim".to_string(), 110, 30);
    match tokio::time::timeout(std::time::Duration::from_secs(2), ev_rx.recv())
        .await
        .expect("claim1 event timeout")
        .expect("event channel open")
    {
        TermdClientEvent::SizeLeaderClaimed { term_id, payload } => {
            assert_eq!(term_id, "term_claim");
            assert_eq!(payload.leader_client_id.as_deref(), Some("orbit-tui#2"));
        }
        other => panic!("expected SizeLeaderClaimed, got {other:?}"),
    }

    client.claim_size_leader("term_claim".to_string(), 110, 30);
    match tokio::time::timeout(std::time::Duration::from_secs(2), ev_rx.recv())
        .await
        .expect("claim2 event timeout")
        .expect("event channel open")
    {
        TermdClientEvent::SizeLeaderClaimed { term_id, payload } => {
            assert_eq!(term_id, "term_claim");
            assert_eq!((payload.cols, payload.rows), (110, 30));
        }
        other => panic!("expected SizeLeaderClaimed #2, got {other:?}"),
    }

    server_task.await.unwrap();
    client.shutdown();
}

#[test]
fn attach_skips_spurious_same_size_or_non_leader_resize_and_tracks_initial_snapshot_flag() {
    let (_repo, mut app) = fixture_with_native_seat("reopen-no-spurious-resize", false, false);
    let _ = select_native_agents(&mut app);
    let viewport = app.native_terminal_viewport_dims().expect("viewport dims");
    assert!(
        app.term_mirrors
            .get("term_demo")
            .is_some_and(|m| m.awaiting_initial_snapshot),
        "TermdAttach must mark mirror awaiting_initial_snapshot"
    );

    // 1. Reopen as Size Leader with IDENTICAL PTY dimensions -> must NOT emit spurious TermdResize
    //    (which would trigger a redundant SIGWINCH redraw flash in orbit-termd).
    let same_size_actions = app.reduce(AppEvent::Termd(native_attached_event(
        "term_demo",
        viewport.0,
        viewport.1,
    )));
    assert!(
        !same_size_actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdResize { .. })),
        "same-size Grant must not emit spurious TermdResize: {same_size_actions:?}"
    );
    assert_eq!(
        app.term_mirrors.get("term_demo").unwrap().last_sent_resize,
        Some(viewport)
    );
    assert!(
        app.term_mirrors
            .get("term_demo")
            .unwrap()
            .awaiting_initial_snapshot
    );

    // Initial DataOut clears awaiting_initial_snapshot.
    app.reduce(AppEvent::Termd(TermdClientEvent::DataOut {
        term_id: "term_demo".to_string(),
        bytes: b"\x1b[2J\x1b[HREADY".to_vec(),
    }));
    assert!(
        !app.term_mirrors
            .get("term_demo")
            .unwrap()
            .awaiting_initial_snapshot
    );

    // 2. Reopen as NON-LEADER (SizeControlAction::Status) with differing PTY dimensions ->
    //    must NOT emit doomed TermdResize.
    let status_actions = app.reduce(AppEvent::Termd(TermdClientEvent::Attached {
        term_id: "term_demo".to_string(),
        channel_id: 2,
        generation: 1,
        history_end_line: 0,
        modes: orbit_protocol::WireTermModes::default(),
        facts: orbit_protocol::SessionFacts::default(),
        size_control: SizeControlPayload {
            action: SizeControlAction::Status,
            leader_client_id: Some("other-terminal".to_string()),
            cols: viewport.0.saturating_add(20),
            rows: viewport.1.saturating_add(8),
        },
    }));
    assert!(
        !status_actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdResize { .. })),
        "non-leader Status attach must not emit doomed TermdResize: {status_actions:?}"
    );
    assert!(
        app.term_mirrors
            .get("term_demo")
            .unwrap()
            .awaiting_initial_snapshot
    );

    // Disconnected clears awaiting_initial_snapshot cleanly.
    app.reduce(AppEvent::Termd(TermdClientEvent::Disconnected {
        reason: "closed".to_string(),
    }));
    assert!(
        !app.term_mirrors
            .get("term_demo")
            .unwrap()
            .awaiting_initial_snapshot
    );

    // 3. Exited session Attach ACK does not stay stuck awaiting_initial_snapshot.
    app.reduce(AppEvent::Termd(TermdClientEvent::Attached {
        term_id: "term_demo".to_string(),
        channel_id: 3,
        generation: 1,
        history_end_line: 0,
        modes: orbit_protocol::WireTermModes::default(),
        facts: orbit_protocol::SessionFacts {
            liveness: orbit_protocol::TermLiveness::Exited,
            exit_code: Some(0),
            ..Default::default()
        },
        size_control: SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("orbit-tui".to_string()),
            cols: viewport.0,
            rows: viewport.1,
        },
    }));
    assert!(
        !app.term_mirrors
            .get("term_demo")
            .unwrap()
            .awaiting_initial_snapshot,
        "exited session attach must not wait for initial snapshot"
    );
}
