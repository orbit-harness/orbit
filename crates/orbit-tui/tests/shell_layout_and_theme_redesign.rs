use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind, bind_role};
use orbit_protocol::{
    SessionFacts, SizeControlAction, SizeControlPayload, TermLiveness, WireTermModes,
};
use orbit_tui::app::{AppAction, AppEvent, AppState, ModalState};
use orbit_tui::i18n::UiLang;
use orbit_tui::input_router::TerminalInputMode;
use orbit_tui::layout::compute_layout;
use orbit_tui::termd_client::TermdClientEvent;
use orbit_tui::theme::{OrbitTheme, Theme, ThemeKind, resolve_theme_kind};
use orbit_tui::v5_adapter::load_status_auto;
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempRepo {
    path: PathBuf,
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "orbit-shell-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(path.join(".orbit/tasks")).expect("mkdir");
        fs::write(
            path.join(".orbit/settings.json"),
            "{\"schema_version\":5,\"storage\":{\"backend\":\"jsonl_dir\"}}\n",
        )
        .expect("settings");
        let path = fs::canonicalize(&path).expect("canonicalize");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ctrl_key(ch: char) -> AppEvent {
    AppEvent::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
}

fn render_buf(state: &AppState, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).expect("backend");
    term.draw(|f| views::render(state, f)).expect("draw");
    term.backend().buffer().clone()
}

fn buf_text(buf: &ratatui::buffer::Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn create_v5_task(root: &Path, id: &str, stage: &str) {
    let mut db = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open db");
    let mut req = CreateTaskRequest::simple(id, format!("Goal for {id}"), "planner");
    req.stage = stage.to_string();
    req.workspace = root.to_string_lossy().to_string();
    db.create_task(req).expect("create task");
}

#[test]
fn shell_layout_zero_jump_alignment_across_all_four_tabs() {
    let repo = TempRepo::new("zero-jump");
    create_v5_task(repo.path(), "shell_task", "05_shell");
    fs::write(repo.path().join("demo.rs"), "fn main() {}\n").unwrap();

    let status = load_status_auto(repo.path()).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status,
        Some("shell_task".to_string()),
        false,
        false,
        (120, 32),
    );
    let area = Rect::new(0, 0, 120, 32);

    let ui_board = compute_layout(&app, area);
    app.reduce(key(KeyCode::Char('2')));
    let ui_agents = compute_layout(&app, area);
    app.reduce(key(KeyCode::Char('3')));
    let ui_files = compute_layout(&app, area);
    app.reduce(key(KeyCode::Char('4')));
    let ui_diff = compute_layout(&app, area);

    // Identical ShellLayout across all 4 tabs: top bar, sidebar width (26-28 cols),
    // 1-cell outer margin & column gutter, main pane rect, and bottom bar.
    assert_eq!(ui_board.shell, ui_agents.shell);
    assert_eq!(ui_board.shell, ui_files.shell);
    assert_eq!(ui_board.shell, ui_diff.shell);

    let sidebar = ui_board.shell.sidebar.expect("sidebar");
    assert_eq!(sidebar.x, 1, "1-cell outer left margin");
    assert!(
        (26..=28).contains(&sidebar.width),
        "sidebar width must be in 26..=28, got {}",
        sidebar.width
    );
    assert_eq!(
        ui_board.shell.main.x,
        sidebar.right() + 1,
        "1-cell column gutter between sidebar and main"
    );
    assert_eq!(ui_board.top_bar.height, 1);
    assert_eq!(ui_board.status_bar.height, 1);
    assert_eq!(ui_board.rail_area, ui_agents.live_roles_area);
    assert_eq!(ui_board.rail_area, ui_files.files_tree_area);
    assert_eq!(ui_board.rail_area, ui_diff.diff_files_area);
    assert_eq!(ui_board.main_area, ui_agents.live_transcript_area.unwrap());
    assert_eq!(ui_board.main_area, ui_files.files_code_area.unwrap());
    assert_eq!(ui_board.main_area, ui_diff.diff_area.unwrap());

    // Verify `[` collapses/expands sidebar in Navigation mode on Board and Files.
    app.reduce(key(KeyCode::Char('1')));
    assert!(app.rail_visible);
    app.reduce(key(KeyCode::Char('[')));
    assert!(!app.rail_visible);
    app.reduce(key(KeyCode::Char('[')));
    assert!(app.rail_visible);
}

#[test]
fn agents_height_gain_focus_dimming_prefix_b_resize_and_seat_details_modal() {
    let repo = TempRepo::new("agents-polish");
    create_v5_task(repo.path(), "active_task", "05_shell");
    create_v5_task(repo.path(), "other_task", "01_init");

    bind_role(
        repo.path(),
        BindRoleRequest {
            task_id: "active_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/termd-1".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_0001_polish".to_string()),
            acp_session_id: None,
            cwd: Some(repo.path().to_string_lossy().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: false,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();
    bind_role(
        repo.path(),
        BindRoleRequest {
            task_id: "active_task".to_string(),
            role: "planner".to_string(),
            session_id: "planner/rex-1".to_string(),
            harness: Some("claude".to_string()),
            transport: TransportKind::RexBlock,
            handle: Some("rex-block-42".to_string()),
            acp_session_id: None,
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: false,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();
    bind_role(
        repo.path(),
        BindRoleRequest {
            task_id: "other_task".to_string(),
            role: "reviewer".to_string(),
            session_id: "reviewer/other-1".to_string(),
            harness: Some("codex".to_string()),
            transport: TransportKind::RexBlock,
            handle: Some("rex-other".to_string()),
            acp_session_id: None,
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: false,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();

    let status = load_status_auto(repo.path()).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status,
        Some("active_task".to_string()),
        false,
        false,
        (120, 32),
    );
    app.reduce(key(KeyCode::Char('2')));

    // Left task tree defaults to expanding ONLY `active_task`; `other_task` is collapsed to 1 line.
    assert!(!app.live.collapsed_tasks.contains("active_task"));
    assert!(app.live.collapsed_tasks.contains("other_task"));

    // Select external `rex` seat first -> renders External Seat Summary Card + `[n]` CTA (EN & ZH).
    app.live
        .select_seat("active_task", "planner", "planner/rex-1");
    let ext_en = buf_text(&render_buf(&app, 120, 32));
    assert!(ext_en.contains("External Seat · rex"), "{ext_en}");
    assert!(ext_en.contains("Spawn native termd seat"), "{ext_en}");
    assert!(!ext_en.contains("×1"), "no noisy ×1 badges: {ext_en}");
    assert!(!ext_en.contains("acp: 0 connected"), "{ext_en}");

    app.lang = UiLang::Zh;
    let ext_zh = buf_text(&render_buf(&app, 120, 32));
    assert!(
        ext_zh.replace(' ', "").contains("[n]在此任务新建termd席位"),
        "{ext_zh}"
    );
    app.lang = UiLang::En;

    // Select native `termd` seat and attach.
    app.live
        .select_seat("active_task", "executor", "executor/termd-1");
    let attach_actions = app.sync_native_term_attachment();
    assert!(
        attach_actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdAttach { .. }))
    );

    // Effective PTY height at height=32 must be >= 27 (at least +2 rows over old 25 borderless / 24 bordered).
    let (cols_before, rows_before) = app
        .native_terminal_viewport_dims()
        .expect("native viewport dims");
    assert!(
        rows_before >= 27,
        "expected >= 27 PTY rows at height=32 (+2 rows gain), got {rows_before}"
    );

    // Acknowledge attach so passthrough is ready.
    let _ = app.reduce(AppEvent::Termd(TermdClientEvent::Attached {
        term_id: "term_0001_polish".to_string(),
        channel_id: 7,
        generation: 3,
        history_end_line: 0,
        modes: WireTermModes::default(),
        facts: SessionFacts {
            term_id: "term_0001_polish".to_string(),
            liveness: TermLiveness::Live,
            cwd: Some("/tmp/demo".to_string()),
            ..SessionFacts::default()
        },
        size_control: SizeControlPayload {
            action: SizeControlAction::Grant,
            cols: cols_before,
            rows: rows_before,
            leader_client_id: Some("tui-1".to_string()),
        },
    }));

    // Entering TERMINAL mode via Enter MUST NOT emit TermdResize, and MUST dim left sidebar + focus terminal frame.
    app.live.focus = orbit_tui::views::live::LiveFocus::Transcript;
    let enter_actions = app.reduce(key(KeyCode::Enter));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    assert!(
        !enter_actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdResize { .. })),
        "entering TERMINAL passthrough must NOT trigger PTY resize: {enter_actions:?}"
    );

    let pass_buf = render_buf(&app, 120, 32);
    let pass_ui = compute_layout(&app, Rect::new(0, 0, 120, 32));
    let sidebar = pass_ui.live_roles_area.expect("sidebar");
    let main = pass_ui.live_transcript_area.expect("main");
    assert!(
        pass_buf[(sidebar.x + 2, sidebar.y + 1)]
            .modifier
            .contains(Modifier::DIM),
        "left sidebar must be dimmed in TERMINAL mode"
    );
    assert_eq!(
        pass_buf[(main.x, main.y)].fg,
        Theme::obsidian().border_focus,
        "terminal frame must illuminate border_focus in TERMINAL mode"
    );
    let pass_text = buf_text(&pass_buf);
    assert!(pass_text.contains("TERMINAL · ctrl+] Esc"), "{pass_text}");
    assert!(
        !pass_text.contains("termd://term_0001_polish"),
        "low-level termd URI must be moved out of the 1-line header into [i] modal"
    );

    // Pressing `ctrl+] b` in TERMINAL mode collapses sidebar WITHOUT leaving Passthrough and emits TermdResize!
    assert!(app.reduce(ctrl_key(']')).is_empty());
    let toggle_actions = app.reduce(key(KeyCode::Char('b')));
    assert!(!app.live.sidebar_visible);
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
    let (cols_after, _) = app.native_terminal_viewport_dims().unwrap();
    assert!(cols_after > cols_before);
    assert!(
        toggle_actions.contains(&AppAction::TermdResize {
            term_id: "term_0001_polish".to_string(),
            cols: cols_after,
            rows: rows_before,
        }),
        "collapsing sidebar via ctrl+] b must emit TermdResize: {toggle_actions:?}"
    );

    // Exit to NAV (`ctrl+] Esc`) and open `[i]` Seat Details modal.
    assert!(app.reduce(ctrl_key(']')).is_empty());
    let _ = app.reduce(key(KeyCode::Esc));
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);
    app.reduce(key(KeyCode::Char('i')));
    assert!(matches!(app.modal, Some(ModalState::SeatDetail { .. })));
    let detail_text = buf_text(&render_buf(&app, 120, 32));
    assert!(
        detail_text.contains("termd://term_0001_polish"),
        "{detail_text}"
    );
    assert!(detail_text.contains("gen 3"), "{detail_text}");
    assert!(detail_text.contains("/tmp/demo"), "{detail_text}");
    assert!(detail_text.contains("tui-1"), "{detail_text}");
    app.reduce(key(KeyCode::Esc));
    assert!(app.modal.is_none());
}

#[test]
fn orbit_theme_presets_and_config_resolution() {
    let obs: OrbitTheme = Theme::obsidian();
    assert_eq!(obs.surface_0, Color::Rgb(11, 15, 14));
    assert_eq!(obs.surface_1, Color::Rgb(17, 23, 22));
    assert_eq!(obs.surface_2, Color::Rgb(26, 36, 33));
    assert_eq!(obs.surface_bar, Color::Rgb(14, 19, 18));
    assert_eq!(obs.border_subtle, Color::Rgb(34, 46, 42));
    assert_eq!(obs.border_focus, Color::Rgb(62, 207, 142));
    assert_eq!(obs.diff_add_line_bg, Color::Rgb(19, 41, 30));
    assert_eq!(obs.diff_add_fg, Color::Rgb(124, 232, 180));
    assert_eq!(obs.diff_del_line_bg, Color::Rgb(45, 22, 25));
    assert_eq!(obs.diff_del_fg, Color::Rgb(242, 139, 148));

    let repo = TempRepo::new("theme-cfg");
    assert_eq!(
        resolve_theme_kind(Some("obsidian"), repo.path()),
        ThemeKind::Obsidian
    );
    assert_eq!(
        resolve_theme_kind(Some("slate"), repo.path()),
        ThemeKind::Slate
    );
    assert_eq!(
        resolve_theme_kind(Some("light"), repo.path()),
        ThemeKind::Light
    );
    assert_eq!(
        resolve_theme_kind(Some("terminal"), repo.path()),
        ThemeKind::Terminal
    );
    assert_eq!(
        resolve_theme_kind(Some("dark"), repo.path()),
        ThemeKind::Slate
    );
}

#[test]
fn agents_sidebar_fold_unfold_and_board_card_spacing_regressions() {
    use orbit_tui::views::live::{LiveFocus, LiveNavTarget, LiveViewMode};
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let click = |col: u16, row: u16| {
        AppEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        })
    };
    let wheel_down = |col: u16, row: u16| {
        AppEvent::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        })
    };

    let repo = TempRepo::new("fold-and-spacing");
    create_v5_task(repo.path(), "alpha_task", "05_shell");
    create_v5_task(repo.path(), "beta_task", "02_impl");

    for (tid, role, sid) in [
        ("alpha_task", "planner", "planner/a1"),
        ("alpha_task", "executor", "executor/a2"),
        ("beta_task", "reviewer", "reviewer/b1"),
    ] {
        bind_role(
            repo.path(),
            BindRoleRequest {
                task_id: tid.to_string(),
                role: role.to_string(),
                session_id: sid.to_string(),
                harness: Some("pi".to_string()),
                transport: TransportKind::NativeTermd,
                handle: Some(format!("termd://term_{tid}_{role}")),
                acp_session_id: None,
                cwd: Some(repo.path().to_string_lossy().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: false,
                liveness_override: None,
            },
            2.0,
        )
        .unwrap();
    }

    let status = load_status_auto(repo.path()).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status,
        Some("alpha_task".to_string()),
        false,
        false,
        (120, 34),
    );

    // 1. Board mode: no redundant Goal card when there are no pending approvals;
    //    vertical 1-row gap between Team Seats & Recent Coordination + 1-col horizontal inset.
    let board_ui = compute_layout(&app, Rect::new(0, 0, 120, 34));
    assert!(
        board_ui.board_goal_card.is_none(),
        "Board must omit redundant Goal card when there are no pending approvals"
    );
    let seats_card = board_ui.seats_strip.expect("seats card");
    let body_card = board_ui.board_body_card.expect("body card");
    assert_eq!(
        body_card.y,
        seats_card.bottom() + 1,
        "Team Seats and Recent Coordination cards must have 1-row vertical spacing"
    );
    assert_eq!(
        board_ui.board_body.x,
        body_card.x + 2,
        "Board body must have 1-col inner horizontal padding inside card border"
    );

    // 2. Agents mode: default expands ONLY alpha_task; beta_task is collapsed,
    //    with a visual Spacer row between tasks (matching Board left rail rhythm).
    app.reduce(key(KeyCode::Char('2')));
    assert!(!app.live.collapsed_tasks.contains("alpha_task"));
    assert!(app.live.collapsed_tasks.contains("beta_task"));
    assert!(
        app.live
            .build_nav_rows()
            .iter()
            .any(|r| matches!(r.target, LiveNavTarget::Spacer)),
        "Agents left-bar must include Spacer rows between tasks like Board mode"
    );
    assert_eq!(app.live.view_mode, LiveViewMode::Single);
    let initial_seat = app.live.selected_seat_key.clone();

    // Clicking beta_task expands it WITHOUT collapsing alpha_task or forcing Merged mode!
    let ui1 = compute_layout(&app, Rect::new(0, 0, 120, 34));
    let beta_rect = ui1
        .live_nav_rows
        .iter()
        .find_map(|(r, t)| {
            matches!(t, LiveNavTarget::Task { task_id } if task_id == "beta_task").then_some(*r)
        })
        .expect("beta_task row");
    app.reduce(click(beta_rect.x + 2, beta_rect.y));
    assert!(!app.live.collapsed_tasks.contains("beta_task"));
    assert!(
        !app.live.collapsed_tasks.contains("alpha_task"),
        "expanding beta_task must NOT auto-collapse alpha_task"
    );
    assert_eq!(
        app.live.view_mode,
        LiveViewMode::Single,
        "clicking a Task row must toggle fold instead of forcing Merged mode"
    );
    assert_eq!(app.live.selected_seat_key, initial_seat);

    // Clicking beta_task again collapses it cleanly!
    let ui2 = compute_layout(&app, Rect::new(0, 0, 120, 34));
    let beta_rect2 = ui2
        .live_nav_rows
        .iter()
        .find_map(|(r, t)| {
            matches!(t, LiveNavTarget::Task { task_id } if task_id == "beta_task").then_some(*r)
        })
        .expect("beta_task row expanded");
    app.reduce(click(beta_rect2.x + 2, beta_rect2.y));
    assert!(app.live.collapsed_tasks.contains("beta_task"));

    // Clicking a Role row toggles that Role fold WITHOUT changing selected seat/task.
    let ui3 = compute_layout(&app, Rect::new(0, 0, 120, 34));
    let exec_role_rect = ui3
        .live_nav_rows
        .iter()
        .find_map(|(r, t)| {
            matches!(t, LiveNavTarget::Role { task_id, role } if task_id == "alpha_task" && role == "executor")
                .then_some(*r)
        })
        .expect("executor role row");
    app.reduce(click(exec_role_rect.x + 2, exec_role_rect.y));
    assert!(
        app.live
            .collapsed_roles
            .contains(&("alpha_task".to_string(), "executor".to_string()))
    );
    assert_eq!(app.live.selected_seat_key, initial_seat);

    // Keyboard Right expands the collapsed Role; Left collapses it again.
    app.live.focus = LiveFocus::Roles;
    app.reduce(key(KeyCode::Right));
    assert!(
        !app.live
            .collapsed_roles
            .contains(&("alpha_task".to_string(), "executor".to_string()))
    );
    app.reduce(key(KeyCode::Left));
    assert!(
        app.live
            .collapsed_roles
            .contains(&("alpha_task".to_string(), "executor".to_string()))
    );

    // Mouse wheel over the Agents left sidebar moves nav_cursor cleanly!
    let roles_area = ui3.live_roles_area.expect("agents sidebar");
    let before_cursor = app.live.nav_cursor;
    app.live.nav_cursor = 0;
    app.reduce(wheel_down(roles_area.x + 3, roles_area.y + 2));
    assert!(
        app.live.nav_cursor > 0 || before_cursor == 0,
        "wheel down on Agents sidebar must move nav_cursor"
    );
    assert_eq!(app.live.nav_cursor, 1);

    // 3. Agents `N` opens New Task directly, `n` -> `Ctrl-N` switches from SpawnAgent to New Task,
    //    and `?` Help popup is cleanly sorted into numbered sections.
    app.reduce(key(KeyCode::Char('N')));
    assert!(matches!(app.modal, Some(ModalState::CreateTask { .. })));
    app.reduce(key(KeyCode::Esc));

    app.reduce(key(KeyCode::Char('n')));
    assert!(matches!(app.modal, Some(ModalState::SpawnAgent { .. })));
    let spawn_text = buf_text(&render_buf(&app, 120, 34));
    assert!(spawn_text.contains("Ctrl-N new task"), "{spawn_text}");
    app.reduce(ctrl_key('n'));
    assert!(matches!(app.modal, Some(ModalState::CreateTask { .. })));
    app.reduce(key(KeyCode::Esc));

    app.reduce(key(KeyCode::Char('?')));
    let help_text = buf_text(&render_buf(&app, 120, 34));
    let s1 = help_text.find("1. Navigation & Shell").expect("sec 1");
    let s2 = help_text.find("2. Board & Task").expect("sec 2");
    let s3 = help_text.find("3. Agents").expect("sec 3");
    let s4 = help_text.find("4. Files & Diff").expect("sec 4");
    assert!(s1 < s2 && s2 < s3 && s3 < s4, "{help_text}");
    app.reduce(key(KeyCode::Esc));
}

#[test]
fn agents_sidebar_divider_drag_emits_deduped_termd_resize_and_respects_readonly() {
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let mouse = |kind: MouseEventKind, col: u16, row: u16| {
        AppEvent::Mouse(MouseEvent {
            kind,
            column: col,
            row,
            modifiers: KeyModifiers::NONE,
        })
    };

    let repo = TempRepo::new("divider-resize");
    create_v5_task(repo.path(), "drag_task", "05_shell");
    bind_role(
        repo.path(),
        BindRoleRequest {
            task_id: "drag_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/drag-1".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_drag_1".to_string()),
            acp_session_id: None,
            cwd: Some(repo.path().to_string_lossy().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: false,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();

    let status = load_status_auto(repo.path()).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status.clone(),
        Some("drag_task".to_string()),
        false,
        false,
        (120, 32),
    );
    app.reduce(key(KeyCode::Char('2')));
    let (cols0, rows0) = app.native_terminal_viewport_dims().expect("dims");
    let _ = app.reduce(AppEvent::Termd(TermdClientEvent::Attached {
        term_id: "term_drag_1".to_string(),
        channel_id: 1,
        generation: 1,
        history_end_line: 0,
        modes: WireTermModes::default(),
        facts: SessionFacts {
            term_id: "term_drag_1".to_string(),
            liveness: TermLiveness::Live,
            ..SessionFacts::default()
        },
        size_control: SizeControlPayload {
            action: SizeControlAction::Grant,
            cols: cols0,
            rows: rows0,
            leader_client_id: Some("tui-1".to_string()),
        },
    }));

    // 1. Real drag emits exactly one TermdResize on MouseUp (and none during Drag).
    let ui = compute_layout(&app, Rect::new(0, 0, 120, 32));
    let div_x = ui.rail_divider_x.expect("divider x");
    assert!(
        app.reduce(mouse(MouseEventKind::Down(MouseButton::Left), div_x, 5))
            .is_empty()
    );
    assert!(app.rail_divider.dragging());
    assert!(
        app.reduce(mouse(MouseEventKind::Drag(MouseButton::Left), div_x + 8, 5))
            .is_empty()
    );
    let up_actions = app.reduce(mouse(MouseEventKind::Up(MouseButton::Left), div_x + 8, 5));
    let (cols1, rows1) = app
        .native_terminal_viewport_dims()
        .expect("dims after drag");
    assert!(cols1 < cols0);
    assert_eq!(
        up_actions,
        vec![AppAction::TermdResize {
            term_id: "term_drag_1".to_string(),
            cols: cols1,
            rows: rows1,
        }]
    );

    // 2. No-op click+release on divider emits NO resize (deduped).
    let ui2 = compute_layout(&app, Rect::new(0, 0, 120, 32));
    let div_x2 = ui2.rail_divider_x.expect("divider x2");
    assert!(
        app.reduce(mouse(MouseEventKind::Down(MouseButton::Left), div_x2, 5))
            .is_empty()
    );
    let noop_actions = app.reduce(mouse(MouseEventKind::Up(MouseButton::Left), div_x2, 5));
    assert!(
        noop_actions.is_empty(),
        "no-op drag must emit no TermdResize: {noop_actions:?}"
    );

    // 3. Readonly mode never emits TermdResize on divider drag release.
    let mut ro = AppState::new(
        repo.path().to_path_buf(),
        status,
        Some("drag_task".to_string()),
        true,
        false,
        (120, 32),
    );
    ro.reduce(key(KeyCode::Char('2')));
    let _ = ro.reduce(AppEvent::Termd(TermdClientEvent::Attached {
        term_id: "term_drag_1".to_string(),
        channel_id: 2,
        generation: 1,
        history_end_line: 0,
        modes: WireTermModes::default(),
        facts: SessionFacts {
            term_id: "term_drag_1".to_string(),
            liveness: TermLiveness::Live,
            ..SessionFacts::default()
        },
        size_control: SizeControlPayload {
            action: SizeControlAction::Grant,
            cols: cols0,
            rows: rows0,
            leader_client_id: Some("tui-ro".to_string()),
        },
    }));
    let ro_ui = compute_layout(&ro, Rect::new(0, 0, 120, 32));
    let ro_div_x = ro_ui.rail_divider_x.expect("ro divider x");
    ro.reduce(mouse(MouseEventKind::Down(MouseButton::Left), ro_div_x, 5));
    ro.reduce(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        ro_div_x + 6,
        5,
    ));
    let ro_up = ro.reduce(mouse(
        MouseEventKind::Up(MouseButton::Left),
        ro_div_x + 6,
        5,
    ));
    assert!(
        ro_up.is_empty(),
        "readonly divider drag must never emit TermdResize: {ro_up:?}"
    );
}

#[test]
fn files_d_jump_searches_mixed_diff_scopes_and_reports_clean_file() {
    use orbit_tui::views::diff::DiffScope;
    use std::process::Command;

    let git = |dir: &Path, args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    let repo = TempRepo::new("mixed-diff-jump");
    git(repo.path(), &["init", "-q", "-b", "main"]);
    git(repo.path(), &["config", "user.name", "youhengfei"]);
    git(repo.path(), &["config", "user.email", "test@example.com"]);
    fs::write(repo.path().join("a.rs"), "fn a() {}\n").unwrap();
    fs::write(repo.path().join("b.rs"), "fn b() {}\n").unwrap();
    fs::write(repo.path().join("c.rs"), "fn c() {}\n").unwrap();
    git(repo.path(), &["add", "a.rs", "b.rs", "c.rs"]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);

    // Mixed scopes: a.rs is unstaged, b.rs is staged-only, c.rs is completely clean.
    fs::write(repo.path().join("a.rs"), "fn a() { let x = 1; }\n").unwrap();
    fs::write(repo.path().join("b.rs"), "fn b() { let y = 2; }\n").unwrap();
    git(repo.path(), &["add", "b.rs"]);

    create_v5_task(repo.path(), "mixed_task", "05_shell");
    let status = load_status_auto(repo.path()).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status,
        Some("mixed_task".to_string()),
        false,
        false,
        (140, 36),
    );

    // Opening staged-only b.rs in Files and pressing `d` must land on DiffScope::Staged filtered to b.rs!
    app.reduce(key(KeyCode::Char('3')));
    app.files.open_file("b.rs", 0);
    app.reduce(key(KeyCode::Char('d')));
    assert_eq!(app.diff.scope, DiffScope::Staged);
    assert_eq!(app.diff.selected_file.as_deref(), Some("b.rs"));

    // Opening clean c.rs in Files and pressing `d` must report "No diff changes for c.rs"!
    app.reduce(key(KeyCode::Char('3')));
    app.files.open_file("c.rs", 0);
    app.reduce(key(KeyCode::Char('d')));
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.text.contains("No diff changes for c.rs")),
        "expected no-diff toast for clean file, got {:?}",
        app.toast
    );
}

#[test]
fn new_task_in_agents_waits_for_fresh_snapshot_and_clears_on_tab_leave() {
    use orbit_tui::app::MutationOutcome;

    let repo = TempRepo::new("create-spawn-race");
    create_v5_task(repo.path(), "task_a", "01_init");

    let status_a = load_status_auto(repo.path()).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status_a.clone(),
        Some("task_a".to_string()),
        false,
        false,
        (120, 34),
    );
    app.reduce(key(KeyCode::Char('2')));
    assert_eq!(app.active_mode, orbit_tui::app::ViewMode::Live);

    // 1. MutationDone reports creation of task_b on disk.
    create_v5_task(repo.path(), "task_b", "01_init");
    let status_ab = load_status_auto(repo.path()).unwrap();
    let mut_actions = app.reduce(AppEvent::MutationDone(MutationOutcome {
        ok: true,
        exit_code: 0,
        label: "create_task:task_b".to_string(),
        message: "Created task task_b".to_string(),
    }));
    assert!(mut_actions.contains(&AppAction::FetchStatus));
    assert_eq!(
        app.pending_spawn_after_create
            .as_ref()
            .map(|(t, _)| t.as_str()),
        Some("task_b")
    );

    // 2. Stale RefreshDone([task_a]) predates task_b: MUST NOT open SpawnAgent for task_a,
    //    must keep pending_spawn_after_create armed, and must bound immediate FetchStatus retries!
    let stale_1 = app.reduce(AppEvent::RefreshDone(Ok(status_a.clone())));
    assert!(
        app.modal.is_none(),
        "stale snapshot must not open SpawnAgent for unrelated task_a: {:?}",
        app.modal
    );
    assert!(stale_1.contains(&AppAction::FetchStatus));
    let stale_2 = app.reduce(AppEvent::RefreshDone(Ok(status_a.clone())));
    assert!(stale_2.contains(&AppAction::FetchStatus));
    // 3rd consecutive stale snapshot hits the retry bound -> stops immediate FetchStatus loop!
    let stale_3 = app.reduce(AppEvent::RefreshDone(Ok(status_a.clone())));
    assert!(
        !stale_3.contains(&AppAction::FetchStatus),
        "immediate refetch loop must be bounded for persistently absent task: {stale_3:?}"
    );

    // 3. Fresh RefreshDone([task_a, task_b]) opens SpawnAgent targeting ONLY task_b!
    let _ = app.reduce(AppEvent::RefreshDone(Ok(status_ab.clone())));
    assert!(app.pending_spawn_after_create.is_none());
    match app.modal.as_ref() {
        Some(ModalState::SpawnAgent {
            tasks, task_idx, ..
        }) => {
            assert_eq!(
                tasks.get(*task_idx).map(String::as_str),
                Some("task_b"),
                "SpawnAgent must target newly created task_b, got {tasks:?}[{task_idx}]"
            );
        }
        other => panic!("expected SpawnAgent modal for task_b, got {other:?}"),
    }
    app.reduce(key(KeyCode::Esc));

    // 4. Confirmed ineligible (archived/done) task clears immediately with ZERO FetchStatus!
    app.pending_spawn_after_create = Some(("task_b".to_string(), 2));
    let mut archived_ab = status_ab.clone();
    if let Some(tb) = archived_ab.tasks.iter_mut().find(|t| t.task == "task_b") {
        tb.archived_only = Some(true);
    }
    let done_actions = app.reduce(AppEvent::RefreshDone(Ok(archived_ab)));
    assert!(app.pending_spawn_after_create.is_none());
    assert!(app.modal.is_none());
    assert!(!done_actions.contains(&AppAction::FetchStatus));

    // 5. Leaving Agents clears pending_spawn_after_create so later refreshes never pop SpawnAgent.
    app.pending_spawn_after_create = Some(("task_b".to_string(), 2));
    app.reduce(key(KeyCode::Char('1')));
    assert!(app.pending_spawn_after_create.is_none());
    let _ = app.reduce(AppEvent::RefreshDone(Ok(status_ab)));
    assert!(app.modal.is_none());
}

fn bind_native_termd_seat(root: &Path, task_id: &str, role: &str, handle: &str, harness: &str) {
    bind_role(
        root,
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: role.to_string(),
            session_id: format!("{role}/seat1"),
            harness: Some(harness.to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some(handle.to_string()),
            acp_session_id: None,
            cwd: Some(root.to_string_lossy().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind native_termd seat");
}

#[test]
fn shared_sidebar_visibility_and_narrow_auto_collapse_across_all_four_tabs() {
    let repo = TempRepo::new("shared-sidebar");
    create_v5_task(repo.path(), "task_side", "01_init");
    bind_native_termd_seat(
        repo.path(),
        "task_side",
        "planner",
        "termd://term_side",
        "agy",
    );

    let status = load_status_auto(repo.path()).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status,
        Some("task_side".to_string()),
        false,
        false,
        (120, 34),
    );
    assert!(app.rail_visible && app.live.sidebar_visible && app.diff.sidebar_visible);

    // Attach native termd in Agents mode.
    let _ = app.reduce(key(KeyCode::Char('2')));
    let (cols_wide, rows_wide) = app.native_terminal_viewport_dims().expect("wide dims");
    let _ = app.reduce(AppEvent::Termd(TermdClientEvent::Attached {
        term_id: "term_side".to_string(),
        channel_id: 1,
        generation: 1,
        history_end_line: 0,
        modes: WireTermModes::default(),
        facts: SessionFacts::default(),
        size_control: SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("tui".to_string()),
            cols: cols_wide,
            rows: rows_wide,
        },
    }));

    // 1. Narrow terminal resize (< 90 default) auto-collapses across ALL 4 tabs and emits TermdResize.
    let narrow_actions = app.reduce(AppEvent::Resize(84, 34));
    assert!(!app.rail_visible);
    assert!(!app.live.sidebar_visible);
    assert!(!app.diff.sidebar_visible);
    let (cols_narrow, rows_narrow) = app.native_terminal_viewport_dims().expect("narrow dims");
    assert_ne!(cols_narrow, cols_wide);
    assert!(
        narrow_actions.contains(&AppAction::TermdResize {
            term_id: "term_side".to_string(),
            cols: cols_narrow,
            rows: rows_narrow,
        }),
        "auto-collapse resize in Agents must propagate TermdResize: {narrow_actions:?}"
    );

    // Resizing back above 90 re-expands across all 4 tabs and emits TermdResize.
    let wide_actions = app.reduce(AppEvent::Resize(120, 34));
    assert!(app.rail_visible && app.live.sidebar_visible && app.diff.sidebar_visible);
    assert!(wide_actions.contains(&AppAction::TermdResize {
        term_id: "term_side".to_string(),
        cols: cols_wide,
        rows: rows_wide,
    }));

    // 2. Manual toggle (`b`) in Agents hides sidebar across Board, Files, and Diff too!
    let hide_actions = app.reduce(key(KeyCode::Char('b')));
    assert!(!app.rail_visible && !app.live.sidebar_visible && !app.diff.sidebar_visible);
    assert!(
        hide_actions
            .iter()
            .any(|a| matches!(a, AppAction::TermdResize { term_id, .. } if term_id == "term_side"))
    );
    for tab in ['1', '3', '4', '2'] {
        let _ = app.reduce(key(KeyCode::Char(tab)));
        let ui = compute_layout(&app, Rect::new(0, 0, 110, 34));
        assert!(
            ui.shell.sidebar.is_none(),
            "sidebar must stay hidden after switching to tab '{tab}'"
        );
    }

    // Re-opening sidebar in Diff (`b`) keeps it open in Agents/Board/Files.
    let _ = app.reduce(key(KeyCode::Char('4')));
    let _ = app.reduce(key(KeyCode::Char('b')));
    assert!(app.rail_visible && app.live.sidebar_visible && app.diff.sidebar_visible);
    for tab in ['1', '2', '3', '4'] {
        let _ = app.reduce(key(KeyCode::Char(tab)));
        let ui = compute_layout(&app, Rect::new(0, 0, 110, 34));
        assert!(
            ui.shell.sidebar.is_some(),
            "sidebar must stay visible after re-opening on tab '{tab}'"
        );
    }
}

#[test]
fn custom_keybindings_jsonc_floating_toast_and_board_click_enters_terminal() {
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    let repo = TempRepo::new("jsonc-keymap");
    create_v5_task(repo.path(), "task_kb", "01_init");
    bind_native_termd_seat(repo.path(), "task_kb", "planner", "termd://term_kb", "agy");

    // JSONC repo settings with comments, trailing commas, custom keybindings, 1 invalid override,
    // custom narrow_auto_collapse_cols, and board_click_enters_terminal=true.
    fs::write(
        repo.path().join(".orbit/settings.json"),
        r#"{
          // Repo JSONC settings for TUI keymap test
          "schema_version": 1,
          "tui": {
            "theme": "slate",
            "narrow_auto_collapse_cols": 100,
            "board_click_enters_terminal": true,
            "keybindings": {
              "terminal_prefix": "ctrl+g",
              "toggle_sidebar": "g",
              "open_help": "F1",
              "cycle_theme": "K",
              "focus_terminal": "F3",
              "exit_terminal": "q",
              "open_diff": "bogus+invalid",
            },
          },
        }"#,
    )
    .unwrap();

    let status = load_status_auto(repo.path()).unwrap();
    // 95 cols < configured 100 -> sidebar starts collapsed across all tabs.
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status,
        Some("task_kb".to_string()),
        false,
        false,
        (95, 30),
    );
    assert_eq!(app.narrow_auto_collapse_cols, 100);
    assert!(app.board_click_enters_terminal);
    assert!(!app.rail_visible && !app.live.sidebar_visible && !app.diff.sidebar_visible);
    assert!(
        app.toast
            .as_ref()
            .is_some_and(|t| t.text.contains("open_diff")),
        "invalid keybinding must surface startup warning toast: {:?}",
        app.toast
    );

    // Floating bottom-right toast renders on row `status_bar.y - 1` (row 28 of 30) while keeping
    // the status bar hints (`F1 help`) visible on row 29.
    let screen = buf_text(&render_buf(&app, 95, 30));
    let lines: Vec<&str> = screen.lines().collect();
    assert!(
        lines[28].contains("Keybindings:"),
        "expected floating toast pill above status bar, got row 28={:?}",
        lines[28]
    );
    assert!(
        lines[29].contains("F1 help"),
        "status bar must render custom open_help keybinding dynamically, got row 29={:?}",
        lines[29]
    );

    // Custom `g` toggles sidebar; custom `K` cycles theme; custom `F1` opens dynamic Help modal.
    let _ = app.reduce(key(KeyCode::Char('g')));
    assert!(app.rail_visible && app.live.sidebar_visible && app.diff.sidebar_visible);
    let before_theme = app.theme.kind;
    let _ = app.reduce(key(KeyCode::Char('K')));
    assert_eq!(app.theme.kind, before_theme.next());
    let _ = app.reduce(key(KeyCode::F(1)));
    assert!(matches!(app.modal, Some(ModalState::Help { .. })));
    let help_screen = buf_text(&render_buf(&app, 95, 30));
    assert!(
        help_screen.contains("ctrl+g q"),
        "Help must show custom exit chord: {help_screen}"
    );
    assert!(
        help_screen.contains("F1"),
        "Help must show custom open_help key: {help_screen}"
    );
    let _ = app.reduce(key(KeyCode::Esc));

    // Clicking the native_termd seat row in Board enters Agents, emits TermdAttach, and arms
    // auto-passthrough because `board_click_enters_terminal = true`.
    let ui = compute_layout(&app, Rect::new(0, 0, 95, 30));
    let (seat_rect, _) = ui
        .board_seat_rows
        .first()
        .expect("Board role seat row hit rect")
        .clone();
    let click_actions = app.reduce(AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: seat_rect.x + 1,
        row: seat_rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.active_mode, orbit_tui::app::ViewMode::Live);
    assert!(click_actions.iter().any(|a| matches!(
        a,
        AppAction::TermdAttach { term_id, .. } if term_id == "term_kb"
    )));
    assert_eq!(app.pending_auto_passthrough.as_deref(), Some("term_kb"));

    // Once Attached arrives, TUI enters TERMINAL passthrough automatically; `ctrl+g` then `q` exits!
    let _ = app.reduce(AppEvent::Termd(TermdClientEvent::Attached {
        term_id: "term_kb".to_string(),
        channel_id: 1,
        generation: 1,
        history_end_line: 0,
        modes: WireTermModes::default(),
        facts: SessionFacts::default(),
        size_control: SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("tui".to_string()),
            cols: 68,
            rows: 24,
        },
    }));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);

    // Custom prefix `ctrl+g` then custom exit `q` exits back to NAV.
    let _ = app.reduce(AppEvent::Key(KeyEvent::new(
        KeyCode::Char('g'),
        KeyModifiers::CONTROL,
    )));
    let _ = app.reduce(key(KeyCode::Char('q')));
    assert_eq!(app.term_input.mode, TerminalInputMode::Navigation);

    // Custom focus_terminal `F3` re-enters TERMINAL passthrough.
    let _ = app.reduce(key(KeyCode::F(3)));
    assert_eq!(app.term_input.mode, TerminalInputMode::Passthrough);
}

#[test]
fn board_seat_click_two_tasks_matches_exact_task_and_clears_missing_seat() {
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let repo = TempRepo::new("board-click-two-tasks");
    create_v5_task(repo.path(), "task_a", "01_a");
    create_v5_task(repo.path(), "task_b", "01_b");
    bind_native_termd_seat(repo.path(), "task_a", "planner", "termd://term_a", "agy");
    bind_native_termd_seat(repo.path(), "task_b", "planner", "termd://term_b", "codex");

    let status = load_status_auto(repo.path()).unwrap();
    let mut app = AppState::new(
        repo.path().to_path_buf(),
        status,
        Some("task_a".to_string()),
        false,
        false,
        (110, 34),
    );
    app.board_click_enters_terminal = true;

    // 1. Open Agents on task_a so `live.selected_task_id` retains `task_a` + `planner`.
    let _ = app.reduce(key(KeyCode::Char('2')));
    assert_eq!(app.live.selected_task_id.as_deref(), Some("task_a"));
    assert_eq!(app.selected_native_term_id().as_deref(), Some("term_a"));

    // 2. Return to Board and switch selected task to `task_b`.
    let _ = app.reduce(key(KeyCode::Char('1')));
    app.select_task("task_b".to_string());
    assert_eq!(app.selected_task.as_deref(), Some("task_b"));
    // Even if `live.selected_task_id` still pointed at `task_a`, clicking `task_b`'s `planner`
    // seat on Board MUST select `task_b` and attach/arm passthrough strictly for `term_b`.
    app.live.selected_task_id = Some("task_a".to_string());
    let ui = compute_layout(&app, Rect::new(0, 0, 110, 34));
    let (seat_rect, role_clicked) = ui
        .board_seat_rows
        .iter()
        .find(|(_, r)| r == "planner")
        .expect("task_b planner seat row on Board")
        .clone();
    assert_eq!(role_clicked, "planner");
    let actions = app.reduce(AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: seat_rect.x + 1,
        row: seat_rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.active_mode, orbit_tui::app::ViewMode::Live);
    assert_eq!(app.live.selected_task_id.as_deref(), Some("task_b"));
    assert_eq!(app.selected_native_term_id().as_deref(), Some("term_b"));
    assert!(actions.iter().any(|a| matches!(
        a,
        AppAction::TermdAttach { term_id, .. } if term_id == "term_b"
    )));
    assert!(
        !actions.iter().any(|a| matches!(
            a,
            AppAction::TermdAttach { term_id, .. } if term_id == "term_a"
        )),
        "must never attach to task_a's term_id when clicking task_b's seat"
    );
    assert_eq!(app.pending_auto_passthrough.as_deref(), Some("term_b"));

    // 3. Clicking/entering a missing/unbound role on `task_b` must clear `selected_seat_key`
    // and NEVER retain the previous seat or arm passthrough.
    let _ = app.reduce(key(KeyCode::Char('1')));
    let miss_actions = app.enter_live_mode_for_role("reviewer");
    assert_eq!(app.live.selected_task_id.as_deref(), Some("task_b"));
    assert_eq!(app.live.selected_seat_key, None);
    assert_eq!(app.selected_native_term_id(), None);
    assert_eq!(app.pending_auto_passthrough, None);
    assert!(!miss_actions.iter().any(|a| matches!(
        a,
        AppAction::TermdAttach { .. } | AppAction::TermdFocus { .. }
    )));

    // 4. Multi-slot same-role routing: `executor` (`executor/zzz`, term_exec1) vs
    // `executor:2` (`executor/aaa`, term_exec2). Even though `executor/aaa` sorts alphabetically
    // before `executor/zzz`, clicking slot 1 (`executor`) on Board MUST attach/arm `term_exec1`
    // and clicking slot 2 (`executor:2`) MUST attach/arm `term_exec2`.
    bind_role(
        repo.path(),
        BindRoleRequest {
            task_id: "task_b".to_string(),
            role: "executor".to_string(),
            session_id: "executor/zzz".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_exec1".to_string()),
            acp_session_id: None,
            cwd: Some(repo.path().to_string_lossy().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind executor slot 1");
    bind_role(
        repo.path(),
        BindRoleRequest {
            task_id: "task_b".to_string(),
            role: "executor:2".to_string(),
            session_id: "executor/aaa".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_exec2".to_string()),
            acp_session_id: None,
            cwd: Some(repo.path().to_string_lossy().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind executor slot 2");

    let refreshed = load_status_auto(repo.path()).unwrap();
    let _ = app.reduce(AppEvent::RefreshDone(Ok(refreshed)));
    let _ = app.reduce(key(KeyCode::Char('1')));
    app.select_task("task_b".to_string());

    let ui_slots = compute_layout(&app, Rect::new(0, 0, 110, 34));
    let (exec1_rect, _) = ui_slots
        .board_seat_rows
        .iter()
        .find(|(_, r)| r == "executor")
        .expect("executor slot 1 row on Board")
        .clone();
    let (exec2_rect, _) = ui_slots
        .board_seat_rows
        .iter()
        .find(|(_, r)| r == "executor:2")
        .expect("executor:2 slot 2 row on Board")
        .clone();

    let slot1_actions = app.reduce(AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: exec1_rect.x + 1,
        row: exec1_rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.selected_native_term_id().as_deref(), Some("term_exec1"));
    assert!(slot1_actions.iter().any(|a| matches!(
        a,
        AppAction::TermdAttach { term_id, .. } if term_id == "term_exec1"
    )));
    assert_eq!(app.pending_auto_passthrough.as_deref(), Some("term_exec1"));

    let _ = app.reduce(key(KeyCode::Char('1')));
    let slot2_actions = app.reduce(AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: exec2_rect.x + 1,
        row: exec2_rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.selected_native_term_id().as_deref(), Some("term_exec2"));
    assert!(slot2_actions.iter().any(|a| matches!(
        a,
        AppAction::TermdAttach { term_id, .. } if term_id == "term_exec2"
    )));
    assert_eq!(app.pending_auto_passthrough.as_deref(), Some("term_exec2"));

    // 5. Seat-key collision guard: if slot 1 (`seat_key == "executor"`) has `session_id == "executor:2"`,
    // clicking slot 2 (`seat_key == "executor:2"`) on Board MUST still attach/arm slot 2 (`term_exec2`),
    // never slot 1 (`term_exec1_colliding`).
    bind_role(
        repo.path(),
        BindRoleRequest {
            task_id: "task_b".to_string(),
            role: "executor".to_string(),
            session_id: "executor:2".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_exec1_colliding".to_string()),
            acp_session_id: None,
            cwd: Some(repo.path().to_string_lossy().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind colliding executor slot 1");
    let refreshed2 = load_status_auto(repo.path()).unwrap();
    let _ = app.reduce(AppEvent::RefreshDone(Ok(refreshed2)));
    let _ = app.reduce(key(KeyCode::Char('1')));
    app.select_task("task_b".to_string());
    let ui_collide = compute_layout(&app, Rect::new(0, 0, 110, 34));
    let (exec2_collide_rect, _) = ui_collide
        .board_seat_rows
        .iter()
        .find(|(_, r)| r == "executor:2")
        .expect("executor:2 row on Board")
        .clone();
    let collide_actions = app.reduce(AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: exec2_collide_rect.x + 1,
        row: exec2_collide_rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.selected_native_term_id().as_deref(), Some("term_exec2"));
    assert!(collide_actions.iter().any(|a| matches!(
        a,
        AppAction::TermdAttach { term_id, .. } if term_id == "term_exec2"
    )));
    assert_eq!(app.pending_auto_passthrough.as_deref(), Some("term_exec2"));
}
