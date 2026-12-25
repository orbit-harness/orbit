use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v4::read_global_status;
use orbit_core::v5::acp_events::{
    AcpLiveEvent, AcpLiveEventKind, append_acp_live_event, now_epoch_ms,
};
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind, bind_role};
use orbit_tui::app::{AppEvent, AppState, ViewMode};
use orbit_tui::layout::compute_layout;
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;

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
            "orbit-stage05-live-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dir = fs::canonicalize(&dir).unwrap();
        Self { dir }
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Key(KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    })
}

fn click(col: u16, row: u16) -> AppEvent {
    AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn render_text(state: &AppState, w: u16, h: u16) -> String {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| views::render(state, f)).unwrap();
    let buf = term.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn mk_ev(
    role: &str,
    harness: &str,
    ticket: &str,
    ts: &str,
    epoch_ms: u64,
    kind: AcpLiveEventKind,
) -> AcpLiveEvent {
    AcpLiveEvent {
        ts: ts.to_string(),
        epoch_ms,
        role: role.to_string(),
        harness: Some(harness.to_string()),
        ticket_id: ticket.to_string(),
        session_id: Some(format!("{role}/{harness}-acp")),
        acp_session_id: Some(format!("sess_{role}")),
        kind,
        text: None,
        tool_id: None,
        tool_name: None,
        status: None,
        args: None,
        result: None,
        card_id: None,
    }
}

#[test]
fn live_tab_top_bar_indicator_roles_sidebar_and_coalesced_transcript() {
    let repo = TempRepo::new("core");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("live_demo", "Test Live ACP tab", "planner/agy-acp");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);

    // Bind planner + executor via ACP (PID-less live seats).
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "live_demo".into(),
            role: "planner".into(),
            session_id: "planner/agy-acp".into(),
            harness: Some("antigravity".into()),
            transport: TransportKind::Acp,
            handle: None,
            acp_session_id: Some("cc979d80-1111".into()),
            cwd: Some(repo.dir.display().to_string()),
            model: Some("gemini-4-neon".into()),
            thinking: Some("high".into()),
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .unwrap();
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "live_demo".into(),
            role: "executor".into(),
            session_id: "executor/pi-acp".into(),
            harness: Some("pi".into()),
            transport: TransportKind::Acp,
            handle: None,
            acp_session_id: Some("01a2a906-2222".into()),
            cwd: Some(repo.dir.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .unwrap();

    let now = now_epoch_ms();
    // Planner has an active streaming run (Start + 2 Thought chunks + Tool running->completed + 2 Agent chunks + Plan).
    let mut p_start = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:32:00",
        now.saturating_sub(12_000),
        AcpLiveEventKind::Start,
    );
    p_start.text = Some("spawning agy acp --stdio".into());
    append_acp_live_event(&repo.dir, "live_demo", &p_start);

    let mut th1 = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:32:01",
        now.saturating_sub(11_000),
        AcpLiveEventKind::Thought,
    );
    th1.text = Some("analyzing ".into());
    append_acp_live_event(&repo.dir, "live_demo", &th1);

    let mut th2 = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:32:01",
        now.saturating_sub(10_500),
        AcpLiveEventKind::Thought,
    );
    th2.text = Some("current stage...".into());
    append_acp_live_event(&repo.dir, "live_demo", &th2);

    let mut tc1 = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:32:03",
        now.saturating_sub(9_000),
        AcpLiveEventKind::Tool,
    );
    tc1.tool_id = Some("tc_42".into());
    tc1.tool_name = Some("read_file".into());
    tc1.status = Some("running".into());
    tc1.args = Some("path: .orbit/tasks/live_demo/state.md".into());
    append_acp_live_event(&repo.dir, "live_demo", &tc1);

    let mut tc2 = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:32:04",
        now.saturating_sub(8_000),
        AcpLiveEventKind::Tool,
    );
    tc2.tool_id = Some("tc_42".into());
    tc2.tool_name = Some("tc_42".into());
    tc2.status = Some("completed".into());
    tc2.result = Some("2.1KB".into());
    append_acp_live_event(&repo.dir, "live_demo", &tc2);

    let mut ag1 = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:32:05",
        now.saturating_sub(7_000),
        AcpLiveEventKind::Agent,
    );
    ag1.text = Some("Phase B looks complete. ".into());
    append_acp_live_event(&repo.dir, "live_demo", &ag1);

    let mut ag2 = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:32:05",
        now.saturating_sub(6_500),
        AcpLiveEventKind::Agent,
    );
    ag2.text = Some("Preparing handoff...".into());
    append_acp_live_event(&repo.dir, "live_demo", &ag2);

    // Executor has 2 completed runs (tests `[` / `]` run switching!).
    for (idx, (tid, msg)) in [
        ("wk_e1", "First executor run output"),
        ("wk_e2", "Second executor run output"),
    ]
    .into_iter()
    .enumerate()
    {
        let base_ms = now.saturating_sub(60_000 - (idx as u64 * 20_000));
        let mut s = mk_ev(
            "executor",
            "pi",
            tid,
            "14:30:00",
            base_ms,
            AcpLiveEventKind::Start,
        );
        s.text = Some("spawning npx -y pi-acp".into());
        append_acp_live_event(&repo.dir, "live_demo", &s);
        let mut a = mk_ev(
            "executor",
            "pi",
            tid,
            "14:30:05",
            base_ms + 1000,
            AcpLiveEventKind::Agent,
        );
        a.text = Some(msg.into());
        append_acp_live_event(&repo.dir, "live_demo", &a);
        let mut e = mk_ev(
            "executor",
            "pi",
            tid,
            "14:30:10",
            base_ms + 2000,
            AcpLiveEventKind::End,
        );
        e.text = Some("stopReason=end_turn".into());
        append_acp_live_event(&repo.dir, "live_demo", &e);
    }

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("live_demo".into()),
        false,
        false,
        (120, 34),
    );

    // On Board, active role lights up `Live ●` without auto-jumping away from Board!
    assert_eq!(app.active_mode, ViewMode::Board);
    let board_screen = render_text(&app, 120, 34);
    assert!(board_screen.contains("Live ●"), "{board_screen}");
    assert!(
        board_screen.contains("acp · cc979d80 (gemini-4-neon)"),
        "{board_screen}"
    );

    // Press `4` -> switches to Live tab, hides Task Rail, auto-selects running `planner`.
    app.reduce(key(KeyCode::Char('4')));
    assert_eq!(app.active_mode, ViewMode::Live);
    assert_eq!(app.live.selected_role.as_deref(), Some("planner"));

    let live_screen = render_text(&app, 120, 34);
    assert!(live_screen.contains("Roles"), "{live_screen}");
    assert!(
        live_screen.contains("Transcript · planner (antigravity)"),
        "{live_screen}"
    );
    assert!(live_screen.contains("[THOUGHT]"), "{live_screen}");
    assert!(
        live_screen.contains("analyzing current stage..."),
        "{live_screen}"
    );
    assert!(live_screen.contains("[TOOL] read_file"), "{live_screen}");
    assert!(live_screen.contains("completed"), "{live_screen}");
    assert!(live_screen.contains("2.1KB"), "{live_screen}");
    assert!(live_screen.contains("[AGENT]"), "{live_screen}");
    assert!(
        live_screen.contains("Phase B looks complete. Preparing handoff..."),
        "{live_screen}"
    );
    assert!(live_screen.contains("acp: 2 connected"), "{live_screen}");

    // Mouse-click `executor` in Roles sidebar -> switches Transcript to executor's Run 2/2.
    let ui = compute_layout(&app, Rect::new(0, 0, 120, 34));
    assert!(
        ui.rail_area.is_none(),
        "Task Rail must stay hidden in Live mode"
    );
    let exec_row = ui
        .live_roles_rows
        .iter()
        .find(|(_, r)| r == "executor")
        .map(|(rect, _)| *rect)
        .expect("executor row rect");
    app.reduce(click(exec_row.x + 1, exec_row.y));
    assert_eq!(app.live.selected_role.as_deref(), Some("executor"));
    let exec_screen = render_text(&app, 120, 34);
    assert!(exec_screen.contains("Run 2/2"), "{exec_screen}");
    assert!(
        exec_screen.contains("Second executor run output"),
        "{exec_screen}"
    );
    assert!(exec_screen.contains("[END]"), "{exec_screen}");

    // Press `[` -> steps back to Run 1/2!
    app.reduce(key(KeyCode::Char('[')));
    let prev_screen = render_text(&app, 120, 34);
    assert!(prev_screen.contains("Run 1/2"), "{prev_screen}");
    assert!(
        prev_screen.contains("First executor run output"),
        "{prev_screen}"
    );

    // Press `c` -> clears view non-destructively; `r` reloads it!
    app.reduce(key(KeyCode::Char('c')));
    let cleared_screen = render_text(&app, 120, 34);
    assert!(cleared_screen.contains("view cleared"), "{cleared_screen}");
    app.reduce(key(KeyCode::Char('r')));
    let reloaded_screen = render_text(&app, 120, 34);
    assert!(
        reloaded_screen.contains("First executor run output"),
        "{reloaded_screen}"
    );

    // Press `b` -> collapses Roles sidebar.
    app.reduce(key(KeyCode::Char('b')));
    assert!(!app.live.sidebar_visible);
    let ui_collapsed = compute_layout(&app, Rect::new(0, 0, 120, 34));
    assert!(ui_collapsed.live_roles_area.is_none());
}

#[test]
fn live_tab_empty_non_acp_and_ascii_fallback_and_zero_hardcoded_colors() {
    let repo = TempRepo::new("empty");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("empty_live", "Empty Live test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("empty_live".into()),
        false,
        true, // --ascii mode
        (100, 30),
    );
    app.reduce(key(KeyCode::Char('4')));
    let screen = render_text(&app, 100, 30);
    assert!(screen.contains("No active ACP sessions"), "{screen}");
    assert!(screen.contains("acp: 0 connected"), "{screen}");

    // Static audit: zero hardcoded `Color::` in live.rs!
    let live_src = include_str!("../src/views/live.rs");
    assert!(
        !live_src.contains("Color::"),
        "views/live.rs must use Theme tokens only (zero hardcoded Color::)"
    );
}
