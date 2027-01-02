use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenCardRequest, OpenMode, Storage};
use orbit_core::v4::read_global_status;
use orbit_core::v5::acp_events::{
    AcpLiveEvent, AcpLiveEventKind, append_acp_live_event, now_epoch_ms,
};
use orbit_core::v5::schema::{CardOption, CardStatus, DecisionCardKind};
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind, bind_role};
use orbit_tui::app::{AppAction, AppEvent, AppState, ModalState, ViewMode};
use orbit_tui::layout::compute_layout;
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;
use serde_json::json;

mod common;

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

fn render_buf(state: &AppState, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| views::render(state, f)).unwrap();
    term.backend().buffer().clone()
}

fn render_text(state: &AppState, w: u16, h: u16) -> String {
    let buf = render_buf(state, w, h);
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
    let _env = common::read_env();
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

    // On Board, active role lights up `Agents ●` without auto-jumping away from Board!
    assert_eq!(app.active_mode, ViewMode::Board);
    let board_screen = render_text(&app, 120, 34);
    assert!(board_screen.contains("Agents ●"), "{board_screen}");
    assert!(
        board_screen.contains("acp · cc979d80 (gemini-4-neon)"),
        "{board_screen}"
    );

    // Press `2` -> switches to Live tab (2nd tab: Board / Live / Files / Diff), hides Task Rail, auto-selects running `planner`.
    app.reduce(key(KeyCode::Char('2')));
    assert_eq!(app.active_mode, ViewMode::Live);
    assert_eq!(app.live.selected_role.as_deref(), Some("planner"));

    let live_screen = render_text(&app, 120, 34);
    assert!(
        live_screen.contains("Board   Agents ●   Files   Diff"),
        "{live_screen}"
    );
    assert!(live_screen.contains("Agents"), "{live_screen}");
    assert!(
        live_screen.contains("[planner]") && live_screen.contains("agy-acp"),
        "{live_screen}"
    );
    assert!(live_screen.contains("[Single]"), "{live_screen}");
    assert!(
        live_screen.contains("── planner/antigravity-acp · 14:32:00"),
        "{live_screen}"
    );
    assert!(
        live_screen.contains("│ analyzing current stage..."),
        "{live_screen}"
    );
    assert!(
        !live_screen.contains("[THOUGHT]") && !live_screen.contains("[AGENT]"),
        "bracketless prose-first grammar should omit noisy [THOUGHT]/[AGENT] tags: {live_screen}"
    );
    assert!(
        live_screen.contains("✓ Read live_demo/state.md"),
        "{live_screen}"
    );
    assert!(
        !live_screen.contains("2.1KB"),
        "tools start collapsed by default: {live_screen}"
    );
    app.reduce(key(KeyCode::Char('t')));
    let expanded_live = render_text(&app, 120, 34);
    assert!(expanded_live.contains("2.1KB"), "{expanded_live}");
    app.reduce(key(KeyCode::Char('t')));
    assert!(
        live_screen.contains("Phase B looks complete. Preparing handoff..."),
        "{live_screen}"
    );
    assert!(live_screen.contains("acp: 2"), "{live_screen}");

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
    assert!(exec_screen.contains("✓ Turn complete"), "{exec_screen}");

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
    assert!(cleared_screen.contains("View cleared"), "{cleared_screen}");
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
    let _env = common::read_env();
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
    app.reduce(key(KeyCode::Char('2')));
    let screen = render_text(&app, 100, 30);
    assert!(screen.contains("No agent seats"), "{screen}");
    assert!(
        screen.contains("native_termd --new-session"),
        "empty Agents guide should reference native_termd: {screen}"
    );
    // Stage 05: hide `acp: 0 connected` when ACP connection count is 0.
    assert!(!screen.contains("acp: 0 connected"), "{screen}");

    // Static audit: zero hardcoded `Color::` in live.rs!
    let live_src = include_str!("../src/views/live.rs");
    assert!(
        !live_src.contains("Color::"),
        "views/live.rs must use Theme tokens only (zero hardcoded Color::)"
    );
}

#[test]
fn live_tool_details_fold_toggle_enter_space_and_header_click() {
    let _env = common::read_env();
    let repo = TempRepo::new("tool_fold");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("fold_demo", "Tool fold Live test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);
    let now = now_epoch_ms();
    let mut start = mk_ev(
        "planner",
        "antigravity",
        "wk_fold",
        "14:32:00",
        now.saturating_sub(5000),
        AcpLiveEventKind::Start,
    );
    start.text = Some("spawning agy acp --stdio".into());
    append_acp_live_event(&repo.dir, "fold_demo", &start);

    let mut t1 = mk_ev(
        "planner",
        "antigravity",
        "wk_fold",
        "14:32:01",
        now.saturating_sub(4000),
        AcpLiveEventKind::Tool,
    );
    t1.tool_id = Some("tc_read".into());
    t1.tool_name = Some("read_file".into());
    t1.status = Some("completed".into());
    t1.args = Some("path: .orbit/tasks/fold_demo/state.md".into());
    t1.result = Some("2.1KB".into());
    append_acp_live_event(&repo.dir, "fold_demo", &t1);

    let mut t2 = mk_ev(
        "planner",
        "antigravity",
        "wk_fold",
        "14:32:02",
        now.saturating_sub(3000),
        AcpLiveEventKind::Tool,
    );
    t2.tool_id = Some("tc_shell".into());
    t2.tool_name = Some("run_cmd".into());
    t2.status = Some("running".into());
    t2.args = Some("cmd: cargo test --offline".into());
    append_acp_live_event(&repo.dir, "fold_demo", &t2);

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("fold_demo".into()),
        false,
        false,
        (120, 36),
    );
    app.reduce(key(KeyCode::Char('2')));
    // Tools start collapsed by default (clean verb-peeled 1-line rows).
    assert!(app.live.collapse_tool_details);
    let screen = render_text(&app, 120, 36);
    assert!(screen.contains("✓ Read fold_demo/state.md"), "{screen}");
    assert!(
        !screen.contains("path: .orbit/tasks/fold_demo/state.md"),
        "tools should be collapsed by default: {screen}"
    );
    assert!(screen.contains("● $ cargo test --offline"), "{screen}");
    assert!(!screen.contains("cmd: cargo test --offline"), "{screen}");

    // `t` expands all tool arguments/results, and pressing `t` again re-collapses them.
    app.reduce(key(KeyCode::Char('t')));
    assert!(!app.live.collapse_tool_details);
    let expanded = render_text(&app, 120, 36);
    assert!(
        expanded.contains("path: .orbit/tasks/fold_demo/state.md"),
        "{expanded}"
    );
    assert!(expanded.contains("2.1KB"), "{expanded}");
    assert!(expanded.contains("cmd: cargo test --offline"), "{expanded}");
    app.reduce(key(KeyCode::Char('t')));
    assert!(app.live.collapse_tool_details);
    let refolded = render_text(&app, 120, 36);
    assert!(
        !refolded.contains("path: .orbit/tasks/fold_demo/state.md"),
        "{refolded}"
    );

    // Enter/Space toggles the nearest individual tool block at the transcript cursor (expanding it).
    app.reduce(key(KeyCode::Enter));
    assert!(
        app.live.collapsed_tools.contains("tc_read"),
        "{:?}",
        app.live.collapsed_tools
    );
    let only_read_expanded = render_text(&app, 120, 36);
    assert!(
        only_read_expanded.contains("path: .orbit/tasks/fold_demo/state.md"),
        "{only_read_expanded}"
    );
    assert!(
        !only_read_expanded.contains("cmd: cargo test --offline"),
        "{only_read_expanded}"
    );
    app.reduce(key(KeyCode::Char(' ')));
    assert!(!app.live.collapsed_tools.contains("tc_read"));
    assert!(!render_text(&app, 120, 36).contains("path: .orbit/tasks/fold_demo/state.md"));

    // Clicking a tool header line toggles that exact tool block (expanding then re-collapsing).
    let before = render_text(&app, 120, 36);
    let row = before
        .lines()
        .position(|line| line.contains("$ cargo test --offline"))
        .expect("run_cmd header row") as u16;
    let ui = compute_layout(&app, Rect::new(0, 0, 120, 36));
    let tr_area = ui.live_transcript_area.expect("transcript area");
    app.reduce(click(tr_area.x + 5, row));
    assert!(app.live.collapsed_tools.contains("tc_shell"));
    let shell_expanded = render_text(&app, 120, 36);
    assert!(
        shell_expanded.contains("cmd: cargo test --offline"),
        "{shell_expanded}"
    );
    assert!(
        !shell_expanded.contains("path: .orbit/tasks/fold_demo/state.md"),
        "{shell_expanded}"
    );
    let ui = compute_layout(&app, Rect::new(0, 0, 120, 36));
    let tr_area = ui.live_transcript_area.expect("transcript area");
    let row = render_text(&app, 120, 36)
        .lines()
        .position(|line| line.contains("▾ ● $ cargo test --offline"))
        .expect("run_cmd header row after expand") as u16;
    app.reduce(click(tr_area.x + 5, row));
    assert!(!app.live.collapsed_tools.contains("tc_shell"));
    assert!(!render_text(&app, 120, 36).contains("cmd: cargo test --offline"));
}

fn seed_permission_live(
    repo: &TempRepo,
    task: &str,
    ticket: &str,
    tool_title: &str,
) -> (String, String) {
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple(task, "Permission Live test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    // Unrelated pending card first: pressing `a` must open the exact ACP perm card_id.
    let (_, other_card) = rw
        .open_card(OpenCardRequest {
            task_id: task.to_string(),
            actor: "planner/p1".to_string(),
            slice_id: None,
            title: "Unrelated first card".to_string(),
            prompt: "Should not be selected by Live [PERM] a".to_string(),
            context_refs: Vec::new(),
            kind: DecisionCardKind::Confirm {
                default: Some(true),
                confirm_label: Some("Yes".to_string()),
                cancel_label: Some("No".to_string()),
            },
            timeout_at: None,
            op_id: None,
        })
        .unwrap();
    let (_, perm_card) = rw
        .open_card(OpenCardRequest {
            task_id: task.to_string(),
            actor: "orbitd".to_string(),
            slice_id: None,
            title: format!("ACP permission (planner): {tool_title}"),
            prompt: "Approve tool call?".to_string(),
            context_refs: vec![format!("acp_permission:{ticket}")],
            kind: DecisionCardKind::Select {
                options: vec![
                    CardOption {
                        id: "allow_once".to_string(),
                        label: "Allow once (allow_once)".to_string(),
                        description: None,
                    },
                    CardOption {
                        id: "reject_once".to_string(),
                        label: "Reject (reject_once)".to_string(),
                        description: None,
                    },
                    CardOption {
                        id: "cancel".to_string(),
                        label: "Cancel permission request".to_string(),
                        description: None,
                    },
                ],
                recommended: Some("allow_once".to_string()),
                multi: false,
            },
            timeout_at: None,
            op_id: None,
        })
        .unwrap();
    drop(rw);
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: task.into(),
            role: "planner".into(),
            session_id: "planner/agy-acp".into(),
            harness: Some("antigravity".into()),
            transport: TransportKind::Acp,
            handle: None,
            acp_session_id: Some("sess_perm_live".into()),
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
    let mut start = mk_ev(
        "planner",
        "antigravity",
        ticket,
        "14:35:00",
        now.saturating_sub(5000),
        AcpLiveEventKind::Start,
    );
    start.text = Some("spawning agy acp --stdio".into());
    append_acp_live_event(&repo.dir, task, &start);
    let mut perm = mk_ev(
        "planner",
        "antigravity",
        ticket,
        "14:35:02",
        now.saturating_sub(3000),
        AcpLiveEventKind::Perm,
    );
    perm.text = Some(tool_title.to_string());
    perm.tool_name = Some(tool_title.to_string());
    perm.status = Some("pending".into());
    perm.card_id = Some(perm_card.id.clone());
    append_acp_live_event(&repo.dir, task, &perm);
    (perm_card.id, other_card.id)
}

#[test]
fn live_inline_perm_quick_actions_a_y_and_n_use_exact_card_id() {
    let _env = common::read_env();
    let repo = TempRepo::new("perm_y");
    let (perm_card_id, _) = seed_permission_live(&repo, "perm_task", "wk_perm", "edit src/lib.rs");
    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("perm_task".into()),
        false,
        false,
        (120, 36),
    );
    app.reduce(key(KeyCode::Char('2')));
    let screen = render_text(&app, 120, 36);
    assert!(
        screen.contains("⚠ Permission required: edit src/lib.rs"),
        "{screen}"
    );
    assert!(
        screen.contains("a choose · y allow once · n cancel"),
        "missing inline PERM quick-action hint: {screen}"
    );

    // `a` opens the AnswerCard modal for the exact pending acp_permission card.
    app.reduce(key(KeyCode::Char('a')));
    match &app.modal {
        Some(ModalState::AnswerCard(cm)) => assert_eq!(cm.card.id, perm_card_id),
        other => panic!("expected AnswerCard modal, got {other:?}"),
    }
    app.reduce(key(KeyCode::Esc));
    assert!(app.modal.is_none());

    // `y` submits the first allow_once option through existing CardAnswerAction flow.
    let actions = app.reduce(key(KeyCode::Char('y')));
    assert_eq!(actions.len(), 1, "{actions:?}");
    let action = match &actions[0] {
        AppAction::RunAnswerCard(a) => a.clone(),
        other => panic!("expected RunAnswerCard, got {other:?}"),
    };
    assert_eq!(action.card_id, perm_card_id);
    assert_eq!(action.status, CardStatus::Answered);
    assert_eq!(action.value, json!("allow_once"));
    let outcome = orbit_tui::v5_adapter::execute_answer_card(&repo.dir, &action);
    assert!(outcome.ok, "{outcome:?}");
    let ro = JsonlDirStorage::open(&repo.dir, OpenMode::ReadOnly).unwrap();
    let stored = ro.get_task("perm_task").unwrap();
    let stored_card = stored.cards.iter().find(|c| c.id == perm_card_id).unwrap();
    assert_eq!(stored_card.status, CardStatus::Answered);
    assert_eq!(
        stored_card.response.as_ref().unwrap().value,
        json!("allow_once")
    );

    // `n` submits cancel via a separate pending permission card.
    let repo2 = TempRepo::new("perm_n");
    let (perm_card_id2, _) =
        seed_permission_live(&repo2, "perm_cancel", "wk_perm2", "run cargo test");
    let status2 = read_global_status(&repo2.dir, true, false).unwrap();
    let mut app2 = AppState::new(
        repo2.dir.clone(),
        status2,
        Some("perm_cancel".into()),
        false,
        false,
        (120, 36),
    );
    app2.reduce(key(KeyCode::Char('2')));
    let actions = app2.reduce(key(KeyCode::Char('n')));
    assert_eq!(actions.len(), 1, "{actions:?}");
    let action2 = match &actions[0] {
        AppAction::RunAnswerCard(a) => a.clone(),
        other => panic!("expected RunAnswerCard, got {other:?}"),
    };
    assert_eq!(action2.card_id, perm_card_id2);
    assert_eq!(action2.value, json!("cancel"));
    let outcome2 = orbit_tui::v5_adapter::execute_answer_card(&repo2.dir, &action2);
    assert!(outcome2.ok);
    let ro2 = JsonlDirStorage::open(&repo2.dir, OpenMode::ReadOnly).unwrap();
    let stored2 = ro2.get_task("perm_cancel").unwrap();
    let card2 = stored2
        .cards
        .iter()
        .find(|c| c.id == perm_card_id2)
        .unwrap();
    assert_eq!(card2.status, CardStatus::Answered);
    assert_eq!(card2.response.as_ref().unwrap().value, json!("cancel"));
}

#[test]
fn board_role_roster_row_click_jumps_to_live_with_selected_role() {
    let _env = common::read_env();
    let repo = TempRepo::new("roster_jump");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("jump_task", "Roster jump to Live", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);
    for (role, session, harness, sid) in [
        ("planner", "planner/agy-acp", "antigravity", "sess_p"),
        ("executor", "executor/pi-acp", "pi", "sess_e"),
    ] {
        bind_role(
            &repo.dir,
            BindRoleRequest {
                task_id: "jump_task".into(),
                role: role.into(),
                session_id: session.into(),
                harness: Some(harness.into()),
                transport: TransportKind::Acp,
                handle: None,
                acp_session_id: Some(sid.into()),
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
    }
    let now = now_epoch_ms();
    let mut ev = mk_ev(
        "executor",
        "pi",
        "wk_exec",
        "14:40:00",
        now.saturating_sub(2000),
        AcpLiveEventKind::Agent,
    );
    ev.text = Some("executor live transcript marker".into());
    append_acp_live_event(&repo.dir, "jump_task", &ev);

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("jump_task".into()),
        false,
        false,
        (130, 40),
    );
    assert_eq!(app.active_mode, ViewMode::Board);
    let ui = compute_layout(&app, Rect::new(0, 0, 130, 40));
    assert!(
        !ui.board_seat_rows.is_empty(),
        "roster rows must be registered in UiLayout"
    );
    let (row_rect, role) = ui
        .board_seat_rows
        .iter()
        .find(|(_, r)| r == "executor")
        .cloned()
        .expect("executor roster row rect");
    assert_eq!(role, "executor");
    app.reduce(click(row_rect.x + 4, row_rect.y));
    assert_eq!(app.active_mode, ViewMode::Live);
    assert_eq!(app.live.selected_role.as_deref(), Some("executor"));
    let live_screen = render_text(&app, 130, 40);
    assert!(
        live_screen.contains("[executor]") && live_screen.contains("pi-acp"),
        "{live_screen}"
    );
    assert!(
        live_screen.contains("executor live transcript marker"),
        "{live_screen}"
    );
}

#[test]
fn live_v2_multi_task_tree_merged_timeline_and_role_filter() {
    let _env = common::read_env();
    let repo = TempRepo::new("multi_merged");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut r1 = CreateTaskRequest::simple("orbit_opt", "Active task", "planner/agy-acp");
    r1.workspace = repo.dir.display().to_string();
    rw.create_task(r1).unwrap();
    let mut r2 = CreateTaskRequest::simple("orbit_dev", "Idle task", "planner/p2");
    r2.workspace = repo.dir.display().to_string();
    rw.create_task(r2).unwrap();
    drop(rw);

    for (task, role, session, harness, sid) in [
        (
            "orbit_opt",
            "planner",
            "planner/agy-acp",
            "antigravity",
            "sess_opt_p",
        ),
        ("orbit_opt", "executor", "executor/pi-1", "pi", "sess_opt_e"),
        (
            "orbit_dev",
            "planner",
            "planner/agy-dev",
            "antigravity",
            "sess_dev_p",
        ),
    ] {
        bind_role(
            &repo.dir,
            BindRoleRequest {
                task_id: task.into(),
                role: role.into(),
                session_id: session.into(),
                harness: Some(harness.into()),
                transport: TransportKind::Acp,
                handle: None,
                acp_session_id: Some(sid.into()),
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
    }

    let now = now_epoch_ms();
    // Planner running event at t-4s, Executor running event at t-2s, Planner reply at t-1s.
    let mut p_ev1 = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:30:01",
        now.saturating_sub(4000),
        AcpLiveEventKind::Agent,
    );
    p_ev1.session_id = Some("planner/agy-acp".into());
    p_ev1.text = Some("Phase B plan ready.".into());
    append_acp_live_event(&repo.dir, "orbit_opt", &p_ev1);

    let mut e_ev1 = mk_ev(
        "executor",
        "pi",
        "wk_e1",
        "14:32:05",
        now.saturating_sub(2000),
        AcpLiveEventKind::Tool,
    );
    e_ev1.session_id = Some("executor/pi-1".into());
    e_ev1.tool_id = Some("tc_w".into());
    e_ev1.tool_name = Some("write_file".into());
    e_ev1.status = Some("completed".into());
    e_ev1.args = Some("src/main.rs".into());
    append_acp_live_event(&repo.dir, "orbit_opt", &e_ev1);

    let mut p_ev2 = mk_ev(
        "planner",
        "antigravity",
        "wk_p1",
        "14:35:12",
        now.saturating_sub(1000),
        AcpLiveEventKind::Agent,
    );
    p_ev2.session_id = Some("planner/agy-acp".into());
    p_ev2.text = Some("Reviewing executor output...".into());
    append_acp_live_event(&repo.dir, "orbit_opt", &p_ev2);

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("orbit_opt".into()),
        false,
        false,
        (130, 38),
    );
    app.reduce(key(KeyCode::Char('2')));
    let single_screen = render_text(&app, 130, 38);
    // Multi-task Task -> Role -> Seat tree: selected task expanded without noisy `×1`,
    // non-selected task collapsed to 1 row showing seat count, footer omits idle task list.
    assert!(single_screen.contains("orbit_opt"), "{single_screen}");
    assert!(single_screen.contains("orbit_dev"), "{single_screen}");
    assert!(!single_screen.contains("planner ×1"), "{single_screen}");
    assert!(single_screen.contains("agy-acp"), "{single_screen}");
    assert!(single_screen.contains("pi-1"), "{single_screen}");
    assert!(
        !single_screen.contains("orbit_dev: idle"),
        "{single_screen}"
    );
    assert!(single_screen.contains("acp: 3"), "{single_screen}");

    // Press `m` -> switches to Merged chronological timeline showing both roles in order!
    app.reduce(key(KeyCode::Char('m')));
    let merged_screen = render_text(&app, 130, 38);
    assert!(merged_screen.contains("[Merged]"), "{merged_screen}");
    assert!(merged_screen.contains("planner/agy-acp"), "{merged_screen}");
    assert!(merged_screen.contains("executor/pi-1"), "{merged_screen}");
    let p1_pos = merged_screen.find("Phase B plan ready.").expect("p1");
    let e1_pos = merged_screen.find("Write src/main.rs").expect("e1");
    let p2_pos = merged_screen
        .find("Reviewing executor output...")
        .expect("p2");
    assert!(p1_pos < e1_pos && e1_pos < p2_pos, "{merged_screen}");

    // Press `R` -> filters Merged timeline to `planner` only, hiding `executor/pi-1`.
    app.reduce(key(KeyCode::Char('R')));
    let filtered = render_text(&app, 130, 38);
    assert!(filtered.contains("role:planner"), "{filtered}");
    assert!(filtered.contains("Phase B plan ready."), "{filtered}");
    assert!(!filtered.contains("Write src/main.rs"), "{filtered}");
}

#[test]
fn live_v2_thought_visibility_shortcut_and_repo_settings() {
    let _env = common::read_env();
    let repo = TempRepo::new("thoughts_cfg");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("th_task", "Thoughts config test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);

    // Repo-local settings.json disables `[THOUGHT]` by default!
    fs::write(
        repo.dir.join(".orbit").join("settings.json"),
        r#"{"schema_version":1,"live_show_thoughts":false}"#,
    )
    .unwrap();

    let now = now_epoch_ms();
    let mut th = mk_ev(
        "planner",
        "antigravity",
        "wk_th",
        "14:32:01",
        now.saturating_sub(3000),
        AcpLiveEventKind::Thought,
    );
    th.text = Some("SECRET_THOUGHT_CHAIN".into());
    append_acp_live_event(&repo.dir, "th_task", &th);

    let mut ag = mk_ev(
        "planner",
        "antigravity",
        "wk_th",
        "14:32:02",
        now.saturating_sub(2000),
        AcpLiveEventKind::Agent,
    );
    ag.text = Some("VISIBLE_AGENT_REPLY".into());
    append_acp_live_event(&repo.dir, "th_task", &ag);

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("th_task".into()),
        false,
        false,
        (120, 34),
    );
    app.reduce(key(KeyCode::Char('2')));
    assert!(!app.live.show_thoughts);
    let hidden_screen = render_text(&app, 120, 34);
    assert!(hidden_screen.contains("[thoughts:off]"), "{hidden_screen}");
    assert!(
        !hidden_screen.contains("SECRET_THOUGHT_CHAIN"),
        "{hidden_screen}"
    );
    assert!(
        hidden_screen.contains("VISIBLE_AGENT_REPLY"),
        "{hidden_screen}"
    );

    // Press `v` -> toggles `[THOUGHT]` ON immediately!
    app.reduce(key(KeyCode::Char('v')));
    assert!(app.live.show_thoughts);
    let shown_screen = render_text(&app, 120, 34);
    assert!(
        shown_screen.contains("SECRET_THOUGHT_CHAIN"),
        "{shown_screen}"
    );
    assert!(!shown_screen.contains("[thoughts:off]"), "{shown_screen}");
}

#[test]
fn live_v2_unseen_badge_end_resume_and_history_cap_truncation() {
    let _env = common::read_env();
    let repo = TempRepo::new("cap_and_new");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("cap_task", "Cap & unseen test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "cap_task".into(),
            role: "planner".into(),
            session_id: "planner/agy-acp".into(),
            harness: Some("antigravity".into()),
            transport: TransportKind::Acp,
            handle: None,
            acp_session_id: Some("sess_cap_99".into()),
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
    fs::write(
        repo.dir.join(".orbit").join("settings.json"),
        r#"{"schema_version":1,"live_history_lines":50}"#,
    )
    .unwrap();

    let now = now_epoch_ms();
    // Write 65 running tools (> 50-line cap; running tools stay individually visible!).
    for i in 0..65u64 {
        let mut t = mk_ev(
            "planner",
            "antigravity",
            "wk_cap",
            &format!("14:32:{:02}", i % 60),
            now.saturating_sub((70 - i) * 1000),
            AcpLiveEventKind::Tool,
        );
        t.session_id = Some("planner/agy-acp".into());
        t.tool_id = Some(format!("tc_{i}"));
        t.tool_name = Some(format!("step_{i}"));
        t.status = Some("running".into());
        t.args = Some(format!("arg_line_{i}"));
        append_acp_live_event(&repo.dir, "cap_task", &t);
    }

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("cap_task".into()),
        false,
        false,
        (120, 26),
    );
    app.reduce(key(KeyCode::Char('2')));
    assert_eq!(app.live.history_lines, 50);

    // Scroll up -> pauses auto-scroll; top of buffer shows truncation banner + `agy --resume sess_cap_99`!
    app.reduce(key(KeyCode::PageUp));
    app.reduce(key(KeyCode::PageUp));
    app.reduce(key(KeyCode::PageUp));
    assert!(!app.live.follow);
    let top_screen = render_text(&app, 120, 26);
    assert!(top_screen.contains("truncated"), "{top_screen}");
    assert!(
        top_screen.contains("agy --resume sess_cap_99"),
        "{top_screen}"
    );

    // Append 2 new events while paused -> TickLog shows `↓ N new` badge!
    let mut fresh1 = mk_ev(
        "planner",
        "antigravity",
        "wk_cap",
        "14:33:01",
        now.saturating_sub(500),
        AcpLiveEventKind::Agent,
    );
    fresh1.session_id = Some("planner/agy-acp".into());
    fresh1.text = Some("NEW_EVENT_WHILE_PAUSED".into());
    append_acp_live_event(&repo.dir, "cap_task", &fresh1);
    app.reduce(orbit_tui::app::AppEvent::TickLog);
    assert!(app.live.new_while_paused >= 1);
    let paused_new = render_text(&app, 120, 26);
    assert!(paused_new.contains("↓ "), "{paused_new}");
    assert!(paused_new.contains(" new"), "{paused_new}");

    // Press `End` -> snaps to bottom, resumes auto-scroll, clears `↓ N new`!
    app.reduce(key(KeyCode::End));
    assert!(app.live.follow);
    assert_eq!(app.live.new_while_paused, 0);
    let bottom_screen = render_text(&app, 120, 26);
    assert!(!bottom_screen.contains("↓ 1 new"), "{bottom_screen}");
    assert!(
        bottom_screen.contains("NEW_EVENT_WHILE_PAUSED"),
        "{bottom_screen}"
    );
}

#[test]
fn scrollbar_thumb_reaches_bottom_disabled_when_short_and_recalculates_on_expand() {
    let _env = common::read_env();
    let repo = TempRepo::new("sb_bounds");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("sb_task", "Scrollbar bounds test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);
    let now = now_epoch_ms();
    let mut short_ev = mk_ev(
        "planner",
        "antigravity",
        "wk_sb",
        "14:30:00",
        now.saturating_sub(30_000),
        AcpLiveEventKind::Agent,
    );
    short_ev.text = Some("SHORT_ONE_LINE".into());
    append_acp_live_event(&repo.dir, "sb_task", &short_ev);

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("sb_task".into()),
        false,
        false,
        (110, 24),
    );
    app.reduce(key(KeyCode::Char('2')));
    assert_eq!(app.live.max_scroll, 0);
    let ui_short = compute_layout(&app, Rect::new(0, 0, 110, 24));
    let sb = ui_short.live_transcript_scrollbar.expect("sb hit");
    // Short content: no scrollbar thumb drawn, scrolling stays disabled at 0.
    let short_buf = render_buf(&app, 110, 24);
    for y in sb.track.y..sb.track.bottom() {
        assert_ne!(short_buf[(sb.track.x, y)].symbol(), "█");
    }
    app.reduce(click(sb.track.x, sb.track.bottom() - 1));
    assert_eq!(app.live.scroll, 0);

    // Append 35 running tool events so content clearly exceeds viewport (15 rows).
    for i in 0..35u64 {
        let mut t = mk_ev(
            "planner",
            "antigravity",
            "wk_sb",
            &format!("14:31:{:02}", i % 60),
            now.saturating_sub((28 - i.min(27)) * 1000),
            AcpLiveEventKind::Tool,
        );
        t.tool_id = Some(format!("sb_tc_{i}"));
        t.tool_name = Some(format!("tool_item_{i:02}"));
        t.status = Some("running".into());
        t.args = Some(format!("arg_detail_{i:02}"));
        append_acp_live_event(&repo.dir, "sb_task", &t);
    }
    let mut end = mk_ev(
        "planner",
        "antigravity",
        "wk_sb",
        "14:32:00",
        now,
        AcpLiveEventKind::End,
    );
    end.text = Some("FINAL_LAST_LINE_MARKER".into());
    append_acp_live_event(&repo.dir, "sb_task", &end);
    app.reduce(orbit_tui::app::AppEvent::TickLog);

    assert!(app.live.max_scroll > 0);
    // At bottom (`follow == true`), the LAST content line is visible AND scrollbar thumb reaches the bottom cell!
    let bot_buf = render_buf(&app, 110, 24);
    let bot_txt = render_text(&app, 110, 24);
    assert!(bot_txt.contains("FINAL_LAST_LINE_MARKER"), "{bot_txt}");
    assert_eq!(
        bot_buf[(sb.track.x, sb.track.bottom() - 1)].symbol(),
        "█",
        "scrollbar thumb must reach the bottom row when scrolled to max_scroll:\n{bot_txt}"
    );

    // Click top of scrollbar -> offset 0 and thumb reaches top cell!
    app.reduce(click(sb.track.x, sb.track.y));
    assert_eq!(app.live.scroll, 0);
    let top_buf = render_buf(&app, 110, 24);
    assert_eq!(
        top_buf[(sb.track.x, sb.track.y)].symbol(),
        "█",
        "scrollbar thumb must reach top row at offset 0"
    );

    // Click bottom of scrollbar -> jumps straight to max_scroll and shows final line!
    app.reduce(click(sb.track.x, sb.track.bottom() - 1));
    assert_eq!(app.live.scroll, app.live.max_scroll);
    assert!(render_text(&app, 110, 24).contains("FINAL_LAST_LINE_MARKER"));

    // Expanding all tools via `t` immediately recalculates a larger max_scroll!
    let prev_max = app.live.max_scroll;
    app.reduce(key(KeyCode::Char('t')));
    assert!(
        app.live.max_scroll > prev_max,
        "expanding tools must increase max_scroll ({} vs {prev_max})",
        app.live.max_scroll
    );
}

#[test]
fn live_merged_visual_hierarchy_long_output_truncation_and_pretty_json_tools() {
    let _env = common::read_env();
    let repo = TempRepo::new("hierarchy");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("hier_task", "Hierarchy polish test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);
    let now = now_epoch_ms();

    let mut th = mk_ev(
        "planner",
        "antigravity",
        "wk_h",
        "14:30:01",
        now.saturating_sub(5000),
        AcpLiveEventKind::Thought,
    );
    th.text = Some("Thought line 1\nThought line 2\n\n".into());
    append_acp_live_event(&repo.dir, "hier_task", &th);

    let mut auto_perm = mk_ev(
        "planner",
        "antigravity",
        "wk_h",
        "14:30:02",
        now.saturating_sub(4000),
        AcpLiveEventKind::Perm,
    );
    auto_perm.text = Some("File README.md".into());
    auto_perm.status = Some("approved".into());
    auto_perm.result = Some("workspace_auto -> allow".into());
    append_acp_live_event(&repo.dir, "hier_task", &auto_perm);

    let mut long_tool = mk_ev(
        "planner",
        "antigravity",
        "wk_h",
        "14:30:03",
        now.saturating_sub(3000),
        AcpLiveEventKind::Tool,
    );
    long_tool.tool_id = Some("tc_json".into());
    long_tool.tool_name = Some("git status && echo VERY_LONG_COMMAND_TAIL_XYZ".into());
    long_tool.status = Some("completed".into());
    long_tool.args =
        Some(r#"{"CommandLine":"git status --short","WaitMsBeforeAsync":5000}"#.into());
    long_tool.result = Some(
        r#"{"exit_code":0,"output":"Command exited with code 0.\n\nCommand output:\nM src/lib.rs\n"}"#
            .into(),
    );
    append_acp_live_event(&repo.dir, "hier_task", &long_tool);

    let mut long_agent = mk_ev(
        "executor",
        "pi",
        "wk_h2",
        "14:30:04",
        now.saturating_sub(2000),
        AcpLiveEventKind::Agent,
    );
    long_agent.text = Some(
        "**Bold summary** with `code` and [README](file:///tmp/README.md) and <file:///tmp/live.rs>\n\n- Line 2 item\n- Line 3 item\n- Line 4 visible\n- Line 5 visible\n- Line 6 hidden\n- Line 7 hidden\n\n"
            .into(),
    );
    append_acp_live_event(&repo.dir, "hier_task", &long_agent);

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("hier_task".into()),
        false,
        false,
        (120, 36),
    );
    app.reduce(key(KeyCode::Char('2')));
    app.reduce(key(KeyCode::Char('m')));
    let merged = render_text(&app, 120, 36);
    // Colored role left bar `▎`, quiet workspace_auto perm, dimmed `│` thought rail without
    // per-block fold arrows (controlled solely by `v`), and prose-first Markdown (no raw `**` or
    // `file://` clutter) truncated after 6 lines with expandable prompt!
    assert!(merged.contains(" ▎ "), "{merged}");
    assert!(merged.contains("auto-approved File README.md"), "{merged}");
    assert!(merged.contains("│ Thought line 1"), "{merged}");
    assert!(merged.contains("│ Thought line 2"), "{merged}");
    assert!(!merged.contains("[THOUGHT]"), "{merged}");
    assert!(merged.contains("Bold summary"), "{merged}");
    assert!(
        !merged.contains("**Bold summary**"),
        "raw markdown stars should be rendered: {merged}"
    );
    assert!(
        merged.contains("README") && merged.contains("live.rs") && !merged.contains("file://"),
        "file:// links should render cleanly without raw file:// prefix: {merged}"
    );
    assert!(merged.contains("Line 5 visible"), "{merged}");
    assert!(!merged.contains("Line 7 hidden"), "{merged}");
    assert!(merged.contains("lines (Enter/click to expand)"), "{merged}");

    // Clicking a thought rail line does NOT fold it; only `v` hides thoughts!
    let th_row = merged
        .lines()
        .position(|l| l.contains("│ Thought line 1"))
        .expect("thought row") as u16;
    let ui = compute_layout(&app, Rect::new(0, 0, 120, 36));
    let tr = ui.live_transcript_area.expect("tr");
    app.reduce(click(tr.x + 6, th_row));
    assert!(render_text(&app, 120, 36).contains("│ Thought line 2"));
    app.reduce(key(KeyCode::Char('v')));
    let hidden_th = render_text(&app, 120, 36);
    assert!(!hidden_th.contains("Thought line 1"), "{hidden_th}");
    assert!(!hidden_th.contains("Thought line 2"), "{hidden_th}");
    assert!(hidden_th.contains("[thoughts:off]"), "{hidden_th}");
    app.reduce(key(KeyCode::Char('v')));

    // Left sidebar ↑/↓ moves cursor only (matching Board Rail), Enter activates selection!
    app.reduce(key(KeyCode::Left));
    assert_eq!(app.live.focus, orbit_tui::views::live::LiveFocus::Roles);
    let mode_before = app.live.view_mode;
    let cur_before = app.live.nav_cursor;
    app.reduce(key(KeyCode::Down));
    assert_eq!(app.live.nav_cursor, cur_before + 1);
    assert_eq!(
        app.live.view_mode, mode_before,
        "up/down in left sidebar must move cursor only like Board Rail"
    );

    // Click the `+N lines` row -> expands full agent output!
    let merged_now = render_text(&app, 120, 36);
    let more_row = merged_now
        .lines()
        .position(|l| l.contains("Enter/click to expand"))
        .expect("expand row") as u16;
    let ui = compute_layout(&app, Rect::new(0, 0, 120, 36));
    let tr = ui.live_transcript_area.expect("tr");
    app.reduce(click(tr.x + 6, more_row));
    let expanded_agent = render_text(&app, 120, 36);
    assert!(expanded_agent.contains("Line 6 hidden"), "{expanded_agent}");
    assert!(expanded_agent.contains("Line 7 hidden"), "{expanded_agent}");

    // Press `t` -> expands tool with pretty-extracted `cmd:` and `exit 0 · M src/lib.rs` (no raw JSON!).
    app.reduce(key(KeyCode::Char('t')));
    let expanded_tool = render_text(&app, 120, 36);
    assert!(
        expanded_tool.contains("cmd: git status --short"),
        "{expanded_tool}"
    );
    assert!(
        expanded_tool.contains("exit 0 · M src/lib.rs"),
        "{expanded_tool}"
    );
    assert!(
        !expanded_tool.contains("WaitMsBeforeAsync"),
        "{expanded_tool}"
    );
}

#[test]
fn live_tool_grouping_and_pi_acp_generic_command_extraction() {
    let _env = common::read_env();
    let repo = TempRepo::new("tool_group");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("grp_task", "Tool grouping test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);
    let now = now_epoch_ms();

    let mut t1 = mk_ev(
        "executor",
        "pi",
        "wk_g",
        "20:01:01",
        now.saturating_sub(6000),
        AcpLiveEventKind::Tool,
    );
    t1.tool_id = Some("call_00_git".into());
    t1.tool_name = Some("bash".into());
    t1.status = Some("completed".into());
    t1.args = Some(r#"{"command":"git rev-parse main"}"#.into());
    append_acp_live_event(&repo.dir, "grp_task", &t1);

    let mut t2 = mk_ev(
        "executor",
        "pi",
        "wk_g",
        "20:01:02",
        now.saturating_sub(5000),
        AcpLiveEventKind::Tool,
    );
    t2.tool_id = Some("call_01_test".into());
    t2.tool_name = Some("call_01_test".into());
    t2.status = Some("completed".into());
    t2.args = Some("cmd: cargo test --offline".into());
    append_acp_live_event(&repo.dir, "grp_task", &t2);

    let mut t3 = mk_ev(
        "executor",
        "pi",
        "wk_g",
        "20:01:03",
        now.saturating_sub(4000),
        AcpLiveEventKind::Tool,
    );
    t3.tool_id = Some("tc_r1".into());
    t3.tool_name = Some("read_file".into());
    t3.status = Some("completed".into());
    t3.args = Some("path: .orbit/tasks/grp_task/state.md".into());
    append_acp_live_event(&repo.dir, "grp_task", &t3);

    let mut t4 = mk_ev(
        "executor",
        "pi",
        "wk_g",
        "20:01:04",
        now.saturating_sub(3000),
        AcpLiveEventKind::Tool,
    );
    t4.tool_id = Some("tc_r2".into());
    t4.tool_name = Some("read_file".into());
    t4.status = Some("completed".into());
    t4.args = Some("path: README.md".into());
    append_acp_live_event(&repo.dir, "grp_task", &t4);

    // A live running tool right after the completed group must stay individually visible!
    let mut t5 = mk_ev(
        "executor",
        "pi",
        "wk_g",
        "20:01:05",
        now.saturating_sub(2000),
        AcpLiveEventKind::Tool,
    );
    t5.tool_id = Some("call_02_clippy".into());
    t5.tool_name = Some("bash".into());
    t5.status = Some("running".into());
    t5.args = Some(r#"{"command":"cargo clippy --offline"}"#.into());
    append_acp_live_event(&repo.dir, "grp_task", &t5);

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("grp_task".into()),
        false,
        false,
        (120, 32),
    );
    app.reduce(key(KeyCode::Char('2')));
    let grouped = render_text(&app, 120, 32);
    assert!(
        grouped.contains("▸ ✓ Ran 2 commands · Read 2 files"),
        "4 consecutive completed tools must roll up into a summary row: {grouped}"
    );
    assert!(
        grouped.contains("● $ cargo clippy --offline"),
        "running tool must stay visible outside completed group: {grouped}"
    );
    assert!(!grouped.contains("$ git rev-parse main"), "{grouped}");

    // Clicking the group summary expands all 4 individual verb-peeled tool rows!
    let grp_row = grouped
        .lines()
        .position(|l| l.contains("Ran 2 commands · Read 2 files"))
        .expect("group row") as u16;
    let ui = compute_layout(&app, Rect::new(0, 0, 120, 32));
    let tr = ui.live_transcript_area.expect("tr");
    app.reduce(click(tr.x + 6, grp_row));
    let expanded = render_text(&app, 120, 32);
    assert!(expanded.contains("$ git rev-parse main"), "{expanded}");
    assert!(expanded.contains("$ cargo test --offline"), "{expanded}");
    assert!(expanded.contains("Read grp_task/state.md"), "{expanded}");
    assert!(expanded.contains("Read README.md"), "{expanded}");

    // Pressing `t` (expand all) after individually opening a group must NOT invert-collapse it!
    app.reduce(key(KeyCode::Char('t')));
    assert!(!app.live.collapse_tool_details);
    let all_expanded = render_text(&app, 120, 32);
    assert!(
        all_expanded.contains("$ git rev-parse main")
            && all_expanded.contains("cmd: cargo test --offline"),
        "pressing `t` to expand all must keep previously opened group expanded:\n{all_expanded}"
    );
    app.reduce(key(KeyCode::Char('t')));
    assert!(app.live.collapse_tool_details);
    let all_collapsed = render_text(&app, 120, 32);
    assert!(
        all_collapsed.contains("▸ ✓ Ran 2 commands · Read 2 files"),
        "pressing `t` again must cleanly re-collapse all groups:\n{all_collapsed}"
    );
}

#[test]
fn board_syncs_on_tick_log_shows_live_running_badge_and_suppresses_sender_double_working() {
    let _env = common::read_env();
    use orbit_core::storage::HandoffV5Request;
    use orbit_core::v5::policy::trust_root;
    use orbit_core::v5::schema::{ExecutionMode, WorkState};
    use orbit_core::v5::sessions::{increment_task_hop_count, set_task_execution_policy};

    let repo = TempRepo::new("board_sync");
    let trust_file = repo.dir.join("trust.json");
    trust_root(&repo.dir, None, Some(&trust_file)).unwrap();
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("sync_task", "Board sync test", "planner/agy-acp");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    rw.apply_handoff(HandoffV5Request {
        task_id: "sync_task".into(),
        actor: "planner/agy-acp".into(),
        msg: "Handed off to executor".into(),
        expected_revision: None,
        state: Some(WorkState::Review),
        stage: Some("05_tui_live_acp_tab".into()),
        next: Some("Executor: run tests".into()),
        blocked_by: None,
        evidence: Vec::new(),
        op_id: None,
        inbox_target_role: None,
    })
    .unwrap();
    drop(rw);
    set_task_execution_policy(
        &repo.dir,
        "sync_task",
        "human",
        ExecutionMode::AlwaysOn,
        Some(10),
        None,
        None,
        false,
        Some(&trust_file),
        5.0,
    )
    .unwrap();

    for (role, session, harness, sid) in [
        ("planner", "planner/agy-acp", "antigravity", "sess_p"),
        ("executor", "executor/pi-acp", "pi", "sess_e"),
    ] {
        bind_role(
            &repo.dir,
            BindRoleRequest {
                task_id: "sync_task".into(),
                role: role.into(),
                session_id: session.into(),
                harness: Some(harness.into()),
                transport: TransportKind::Acp,
                handle: None,
                acp_session_id: Some(sid.into()),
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
    }

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("sync_task".into()),
        false,
        false,
        (120, 36),
    );
    assert_eq!(app.active_mode, ViewMode::Board);

    // Simulate orbitd waking executor while planner's own wake ticket is still in_flight,
    // and incrementing hop_count to 3 out-of-band.
    increment_task_hop_count(&repo.dir, "sync_task", 5.0).unwrap();
    increment_task_hop_count(&repo.dir, "sync_task", 5.0).unwrap();
    increment_task_hop_count(&repo.dir, "sync_task", 5.0).unwrap();
    let daemon_dir = repo.dir.join(".orbit").join("daemon");
    fs::create_dir_all(&daemon_dir).unwrap();
    fs::write(
        daemon_dir.join("pid.json"),
        format!(r#"{{"pid":{},"host":null}}"#, std::process::id()),
    )
    .unwrap();
    fs::write(
        daemon_dir.join("effects.jsonl"),
        concat!(
            r#"{"effect_id":"eff_wk_1","ticket_id":"wk_1","task_id":"sync_task","target_role":"planner","transport":"handoff_guard","status":"in_flight","attempt":0,"detail":"test","ts":"2026-12-25 12:00"}"#,
            "\n",
            r#"{"effect_id":"eff_wk_2","ticket_id":"wk_2","task_id":"sync_task","target_role":"executor","transport":"handoff_guard","status":"in_flight","attempt":0,"detail":"test","ts":"2026-12-25 12:00"}"#,
            "\n"
        ),
    )
    .unwrap();

    // TickLog (200ms cadence) must immediately refresh Board state, wakes 3/10, live badge,
    // and suppress sender double-working!
    app.reduce(AppEvent::TickLog);
    assert_eq!(app.selected_v5_task.as_ref().unwrap().hop_count, 3);
    assert_eq!(
        app.live_runtime.in_flight_roles,
        vec!["executor".to_string()]
    );
    assert_eq!(
        app.live_runtime.role_activity.get("executor").copied(),
        Some(orbit_tui::v5_adapter::RoleActivity::Working)
    );
    assert_eq!(
        app.live_runtime.role_activity.get("planner").copied(),
        Some(orbit_tui::v5_adapter::RoleActivity::Idle)
    );

    let board_screen = render_text(&app, 120, 36);
    assert!(board_screen.contains("auto-wake 3/10"), "{board_screen}");
    let braille = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    assert!(
        braille.iter().any(
            |sp| board_screen.contains(&format!("{sp} running (executor)"))
                || board_screen.contains(&format!("{sp} working"))
        ),
        "Board must display animated Braille running indicator for executor: {board_screen}"
    );

    // If orbitd stops (pid.json removed) while stale `in_flight` rows remain in effects.jsonl,
    // ghost `in_flight_roles` must immediately clear (never stuck showing `working`).
    fs::remove_file(daemon_dir.join("pid.json")).unwrap();
    app.reduce(AppEvent::TickLog);
    assert!(
        app.live_runtime.in_flight_roles.is_empty(),
        "stale in_flight effects must clear when orbitd is not running: {:?}",
        app.live_runtime.in_flight_roles
    );
    assert_eq!(
        app.live_runtime.role_activity.get("executor").copied(),
        Some(orbit_tui::v5_adapter::RoleActivity::Idle)
    );

    // Even when `orbit tui` is UNFOCUSED (e.g., side-by-side pane while Planner starts working),
    // `TickLog` must flip Planner to `working` in Role Seat Roster and update Rail task state!
    app.reduce(AppEvent::FocusLost);
    assert!(!app.focused);
    fs::write(daemon_dir.join("effects.jsonl"), "").unwrap();
    let mut rw2 = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    rw2.apply_handoff(HandoffV5Request {
        task_id: "sync_task".into(),
        actor: "planner/agy-acp".into(),
        msg: "Planner started work".into(),
        expected_revision: None,
        state: Some(WorkState::Running),
        stage: Some("05_tui_live_acp_tab".into()),
        next: Some("Planner: implementing fixes".into()),
        blocked_by: None,
        evidence: Vec::new(),
        op_id: None,
        inbox_target_role: None,
    })
    .unwrap();
    drop(rw2);

    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.live_runtime.role_activity.get("planner").copied(),
        Some(orbit_tui::v5_adapter::RoleActivity::Working),
        "Planner must flip to Working while unfocused when task is Running with Next=Planner"
    );
    let unfocused_screen = render_text(&app, 120, 36);
    let sync_rail_row = unfocused_screen
        .lines()
        .skip(3)
        .find(|l| l.contains("sync_task"))
        .expect("sync_task rail row");
    assert!(
        sync_rail_row.contains(" working│"),
        "Rail must update task state to live right-aligned working while unfocused:\n{unfocused_screen}"
    );
    assert!(
        unfocused_screen.contains("planner") && unfocused_screen.contains("working"),
        "Board Roster must show planner working while unfocused:\n{unfocused_screen}"
    );
}

#[test]
fn board_wrapped_stage_doc_scrolls_to_exact_bottom_and_shows_stage_progress_badges() {
    let _env = common::read_env();
    use orbit_core::storage::UpsertSliceRequest;
    use orbit_core::v5::schema::{SliceOutcome, WorkState};
    use orbit_tui::app::BoardDocKind;

    let repo = TempRepo::new("board_wrap_stage");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("stage_wrap", "Board wrap & progress", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    req.stage = "05_tui_live_acp_tab".into();
    rw.create_task(req).unwrap();
    for (sid, st, outcome) in [
        (
            "slice_3a1_tui",
            WorkState::Done,
            Some(SliceOutcome::Succeeded),
        ),
        (
            "slice_3b1_acp",
            WorkState::Done,
            Some(SliceOutcome::Succeeded),
        ),
        (
            "slice_3b2_workers",
            WorkState::Done,
            Some(SliceOutcome::Succeeded),
        ),
        (
            "slice_5a_core",
            WorkState::Done,
            Some(SliceOutcome::Succeeded),
        ),
        (
            "slice_5b_ui",
            WorkState::Done,
            Some(SliceOutcome::Succeeded),
        ),
        ("slice_5c_polish", WorkState::Running, None),
    ] {
        rw.upsert_slice(UpsertSliceRequest {
            task_id: "stage_wrap".into(),
            slice_id: sid.into(),
            title: Some(sid.into()),
            actor: "planner/p1".into(),
            expected_attempt_id: None,
            assign_owner: Some(Some("planner".into())),
            write_scope: None,
            bump_attempt: false,
            state: Some(st),
            outcome: Some(outcome),
            depends_on: None,
            claim_refs: None,
            msg: None,
            op_id: None,
        })
        .unwrap();
    }
    drop(rw);

    let stages_dir = repo.dir.join(".orbit/tasks/stage_wrap/stages");
    fs::create_dir_all(&stages_dir).unwrap();
    // Stage 01: completed with zero tracked slices -> Rail displays `done`!
    fs::write(
        stages_dir.join("01_dev_env.md"),
        "# Stage 01\n- Status: done\n",
    )
    .unwrap();
    // Stage 03 references `slice_3a1_tui` (1/1), Stage 04 references `slice_3b1_acp` + `slice_3b2_workers` (2/2)!
    fs::write(
        stages_dir.join("03_tui.md"),
        "# Stage 03\n### Slice 3A-1 (`slice_3a1_tui`)\n",
    )
    .unwrap();
    fs::write(
        stages_dir.join("04_acp.md"),
        "# Stage 04\n### Slice 3B-1 (`slice_3b1_acp`)\n### Slice 3B-2 (`slice_3b2_workers`)\n",
    )
    .unwrap();
    let stage_file = stages_dir.join("05_tui_live_acp_tab.md");
    let mut md = String::from("# Stage 05: Wrapped Scroll Test\n\n");
    for i in 1..=22 {
        md.push_str(&format!(
            "- **Bullet {i}:** This is a deliberately very long Markdown paragraph describing detailed architectural invariants and multi-sentence rationale so that it wraps across multiple visual lines inside a narrow Board viewport ({i}).\n"
        ));
    }
    md.push_str("\n### Slice 5E\n- FINAL_SLICE_5E_BOTTOM_MARKER\n");
    fs::write(&stage_file, &md).unwrap();

    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("stage_wrap".into()),
        false,
        false,
        (110, 26),
    );
    // Expand `stages/` in Rail: all finished stages (`01`, `03`, `04`) uniformly show `done`,
    // while in-progress Stage `05` shows `2/3` right-aligned (and non-stage rows stay inline left).
    app.expanded_stages.insert("stage_wrap".into());
    let state_screen = render_text(&app, 110, 26);
    assert!(
        state_screen.contains("Stage 05: 2/3 (running 5C)"),
        "Board header must show live Stage 05 progress: {state_screen}"
    );
    let done_count = state_screen
        .lines()
        .filter(|l| {
            l.contains(" done│")
                && (l.contains("01_dev_env") || l.contains("03_tui") || l.contains("04_acp"))
        })
        .count();
    assert_eq!(
        done_count, 3,
        "all 3 finished stages (01, 03, 04) must uniformly show `done` in Rail:\n{state_screen}"
    );
    assert!(
        state_screen.contains("05_tui_live") && state_screen.contains(" 2/3│"),
        "in-progress Stage 05 must show `2/3` right-aligned flush with divider in Rail:\n{state_screen}"
    );
    // Viewing Stage 04 in Board still attributes `slice_3b1` + `slice_3b2` -> `Stage 04: 2/2 done (3B1–3B2)`.
    app.active_doc = BoardDocKind::Stage(stages_dir.join("04_acp.md"));
    app.reload_active_doc();
    let s4_screen = render_text(&app, 110, 26);
    assert!(
        s4_screen.contains("Stage 04: 2/2 done (3B1–3B2)"),
        "Board header on Stage 04 must show exact 2/2 slice_3b attribution:\n{s4_screen}"
    );

    // Open the long wrapped stage file in Board mode.
    app.active_doc = BoardDocKind::Stage(stage_file.clone());
    app.reload_active_doc();
    let ui = compute_layout(&app, Rect::new(0, 0, 110, 26));
    let total_visual = app.board_total_lines(ui.board_body.width);
    let raw_lines = md.lines().count();
    assert!(
        total_visual > raw_lines + 20,
        "wrapped visual line count ({total_visual}) must exceed raw line count ({raw_lines})"
    );

    // Click the very bottom of the Board scrollbar -> must reach FINAL_SLICE_5E_BOTTOM_MARKER!
    let sb = ui.board_scrollbar.expect("board scrollbar hit");
    app.reduce(click(sb.track.x, sb.track.bottom() - 1));
    let bottom_screen = render_text(&app, 110, 26);
    assert!(
        bottom_screen.contains("FINAL_SLICE_5E_BOTTOM_MARKER"),
        "dragging Board scrollbar to bottom must reveal final wrapped lines:\n{bottom_screen}"
    );
    assert!(
        bottom_screen.contains("Stage 05: 2/3 (running 5C)"),
        "stage doc header must show live Stage 05 progress: {bottom_screen}"
    );

    // Home / End work on Board, including while `/` search bar shrinks viewport by 1 row!
    app.focus = orbit_tui::app::FocusPane::Main;
    app.reduce(key(KeyCode::Home));
    assert_eq!(app.main_scroll, 0);
    app.reduce(key(KeyCode::Char('/')));
    app.reduce(key(KeyCode::Char('5')));
    app.reduce(key(KeyCode::Enter)); // confirms search while keeping Board search bar open
    assert!(app.search.open);
    app.reduce(key(KeyCode::End));
    let end_with_search = render_text(&app, 110, 26);
    assert!(
        end_with_search.contains("FINAL_SLICE_5E_BOTTOM_MARKER"),
        "End key with Board search bar open must still reach final wrapped line:\n{end_with_search}"
    );
}

#[test]
fn live_harness_transcript_probe_detects_interactive_agy_and_pi_working_vs_idle_and_zh_ui() {
    use orbit_core::v5::schema::LivenessState;
    use orbit_core::v5::sessions::SessionRecord;
    use orbit_tui::i18n::UiLang;
    use orbit_tui::v5_adapter::probe_harness_session_working;

    let repo = TempRepo::new("harness_probe");
    let fake_home = repo.dir.join("fake_home");
    let agy_sid = "test-agy-session-probe-1";
    let agy_log = fake_home
        .join(".gemini/antigravity-cli/brain")
        .join(agy_sid)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(agy_log.parent().unwrap()).unwrap();

    let pi_sid = "test-pi-session-probe-1";
    let pi_dir = fake_home.join(".pi/agent/sessions/--tmp-proj--");
    fs::create_dir_all(&pi_dir).unwrap();
    let pi_log = pi_dir.join(format!("2026-12-25T10-00-00-000Z_{pi_sid}.jsonl"));

    let _home_env = common::EnvGuard::set("ORBIT_HOME", &fake_home);

    let agy_seat = SessionRecord {
        task_id: "t1".into(),
        role: "planner".into(),
        slot: None,
        session_id: "planner/agy-acp".into(),
        harness: Some("antigravity".into()),
        transport: TransportKind::Acp,
        handle: None,
        termd_generation: None,
        acp_session_id: Some(agy_sid.into()),
        cwd: Some(repo.dir.display().to_string()),
        model: None,
        thinking: None,
        host: None,
        pid: None,
        liveness: LivenessState::Live,
        bound_at: "2026-12-25 21:00".into(),
        updated_at: "2026-12-25 21:00".into(),
    };
    let pi_seat = SessionRecord {
        task_id: "t1".into(),
        role: "executor".into(),
        slot: None,
        session_id: "executor/pi-acp".into(),
        harness: Some("pi".into()),
        transport: TransportKind::Acp,
        handle: None,
        termd_generation: None,
        acp_session_id: Some(pi_sid.into()),
        cwd: Some("/tmp/proj".into()),
        model: None,
        thinking: None,
        host: None,
        pid: None,
        liveness: LivenessState::Live,
        bound_at: "2026-12-25 21:00".into(),
        updated_at: "2026-12-25 21:00".into(),
    };

    // 1. Antigravity: USER_INPUT or PLANNER_RESPONSE with tool_calls -> working!
    fs::write(&agy_log, "{\"type\":\"USER_INPUT\",\"status\":\"DONE\"}\n").unwrap();
    assert!(probe_harness_session_working(&agy_seat));
    fs::write(
        &agy_log,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"read_file\"}]}\n",
    )
    .unwrap();
    assert!(probe_harness_session_working(&agy_seat));
    // Antigravity: PLANNER_RESPONSE DONE without tool_calls -> idle!
    fs::write(
        &agy_log,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"content\":\"All done.\"}\n",
    )
    .unwrap();
    assert!(!probe_harness_session_working(&agy_seat));

    // 2. Pi: assistant stopReason=toolUse -> working; stopReason=stop -> idle!
    fs::write(
        &pi_log,
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"toolUse\"}}\n",
    )
    .unwrap();
    assert!(probe_harness_session_working(&pi_seat));
    fs::write(
        &pi_log,
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"stop\"}}\n",
    )
    .unwrap();
    assert!(!probe_harness_session_working(&pi_seat));

    // 3. Bilingual Chinese TUI chrome renders cleanly when `lang == UiLang::Zh`.
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("zh_task", "Chinese UI test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);
    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("zh_task".into()),
        false,
        false,
        (120, 32),
    );
    app.lang = UiLang::Zh;
    let zh_screen = render_text(&app, 120, 32);
    // Ratatui TestBackend stores double-width CJK glyphs with a trailing spacer cell, so strip spaces
    // when asserting full Chinese labels.
    let zh_compact: String = zh_screen.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(zh_compact.contains("看板"), "{zh_screen}");
    assert!(zh_compact.contains("智能体"), "{zh_screen}");
    assert!(zh_compact.contains("文件"), "{zh_screen}");
    assert!(zh_compact.contains("差异"), "{zh_screen}");
    assert!(zh_compact.contains("进行中"), "{zh_screen}");
    assert!(zh_compact.contains("已关闭"), "{zh_screen}");
    assert!(zh_compact.contains("资源占用"), "{zh_screen}");
}

#[test]
fn tmux_pane_unclaimed_transcript_probe_and_board_working_spinner_animation() {
    let repo = TempRepo::new("tmux_probe_spinner");
    let fake_home = repo.dir.join("fake_home");
    let cwd_str = repo.dir.to_string_lossy().to_string();
    let slug = format!("--{}--", cwd_str.trim().trim_matches('/').replace('/', "-"));
    let pi_dir = fake_home.join(".pi/agent/sessions").join(&slug);
    fs::create_dir_all(&pi_dir).unwrap();

    // Seed two tasks: `acp_task` claims `sid_claimed`, while `tmux_task` uses `tmux_pane` (no acp_session_id).
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    for tid in ["acp_task", "tmux_task"] {
        let mut req = CreateTaskRequest::simple(tid, "Probe test", "planner/p1");
        req.workspace = cwd_str.clone();
        rw.create_task(req).unwrap();
    }
    drop(rw);

    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "acp_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-acp".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::Acp,
            handle: None,
            acp_session_id: Some("sid_claimed".to_string()),
            cwd: Some(cwd_str.clone()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "tmux_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-tmux".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::TmuxPane,
            handle: Some("%14".to_string()),
            acp_session_id: None,
            cwd: Some(cwd_str.clone()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();

    let _home_env = common::EnvGuard::set("ORBIT_HOME", &fake_home);

    // 1. Only the claimed ACP session is working -> `tmux_task` must NOT false-positive on `sid_claimed`.
    let claimed_file = pi_dir.join("2026-12-26_sid_claimed.jsonl");
    fs::write(
        &claimed_file,
        "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"acp work\"}}\n",
    )
    .unwrap();
    let status = read_global_status(&repo.dir, true, false).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("tmux_task".into()),
        false,
        false,
        (120, 32),
    );
    assert_eq!(
        app.live_runtime.role_activity.get("executor").copied(),
        Some(orbit_tui::v5_adapter::RoleActivity::Idle),
        "tmux_pane seat must ignore transcripts claimed by another seat's acp_session_id"
    );
    assert!(
        app.task_live["acp_task"].is_working(),
        "background acp_task should be detected as working via claimed sid"
    );
    assert!(
        !app.task_live["tmux_task"].is_working(),
        "tmux_task must stay idle while only acp_task's claimed sid is active"
    );
    let prev_frame = app.anim_frame;
    app.reduce(AppEvent::TickLog);
    assert!(
        app.anim_frame > prev_frame,
        "anim_frame must advance while background acp_task is working"
    );

    // 2. An unclaimed local Pi session in the same cwd starts working -> `tmux_task` flips to Working
    // and advances the subtle 4-frame orbital spinner on TickLog (`◐` -> `◓` -> `◑` -> `◒`).
    let tmux_file = pi_dir.join("2026-12-26_sid_tmux_unclaimed.jsonl");
    fs::write(
        &tmux_file,
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"toolUse\"}}\n",
    )
    .unwrap();
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.live_runtime.role_activity.get("executor").copied(),
        Some(orbit_tui::v5_adapter::RoleActivity::Working),
        "tmux_pane seat must detect live working from unclaimed local Pi session"
    );
    let f1 = app.anim_frame;
    let screen1 = render_text(&app, 120, 32);
    assert!(
        screen1.contains(&format!(
            "{} working",
            orbit_tui::symbols::SymbolSet::unicode().working_spinner(f1)
        )),
        "Role Seat Roster should display animated orbital spinner when working: {screen1}"
    );
    app.reduce(AppEvent::TickLog);
    assert_eq!(app.anim_frame, f1 + 1);
    let screen2 = render_text(&app, 120, 32);
    assert!(
        screen2.contains(&format!(
            "{} working",
            orbit_tui::symbols::SymbolSet::unicode().working_spinner(f1 + 1)
        )),
        "spinner frame should advance on TickLog: {screen2}"
    );

    // 3. When the unclaimed Pi session finishes (`stopReason: stop`), seat returns to Idle.
    fs::write(
        &tmux_file,
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"stop\"}}\n",
    )
    .unwrap();
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.live_runtime.role_activity.get("executor").copied(),
        Some(orbit_tui::v5_adapter::RoleActivity::Idle)
    );
}
