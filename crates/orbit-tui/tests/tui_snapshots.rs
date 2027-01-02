use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::model::GlobalStatus;
use orbit_core::v4::{build_pickup_prompt, compute_signature, read_global_status};
use orbit_tui::app::{
    AppAction, AppEvent, AppState, BoardDocKind, CasBadge, FocusPane, MAX_MSG_CHARS, ModalState,
    MutationOutcome, RailRow,
};
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn shared_board(rows: &[&str]) -> String {
    let mut out = String::from(
        "# Shared coordination\n\n\
         <!-- orbit:claims:start -->\n\
         | Claim | Task | Session | Resources | Since | Job |\n\
         |---|---|---|---|---|---|\n",
    );
    for row in rows {
        out.push_str(row);
        out.push('\n');
    }
    out.push_str("<!-- orbit:claims:end -->\n");
    out
}

fn simple_board(task: &str, state: &str, planner: &str, stage: &str) -> String {
    format!(
        "# Task: {task}\n\n\
         ## Current state\n\n\
         - Goal: {task} goal\n\
         - Mode: cowork\n\
         - State: {state}\n\
         - Stage: {stage}\n\
         - Planner: {planner}\n\
         - Executors: executor/b\n\
         - Reviewer: (optional)\n\
         - Next: executor/b — work on {task}\n\
         - Workspace: (current workspace)\n\
         - Blocked by / Unblock:\n\n\
         ## Handoffs\n\
         - 2026-12-24 10:00 planner/a — created {task}\n\n\
         ## Decisions\n"
    )
}

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "orbit-tui-snap-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create temp fixture");
        let root = fs::canonicalize(&root).expect("canonical temp fixture");
        Self { root }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent");
        }
        fs::write(path, content).expect("write fixture file");
    }

    fn init_workspace(&self) {
        self.write(
            "ORBIT.md",
            "# ORBIT\n\n## Active task index\n\n| Added | Task ID | Purpose | State board |\n|---|---|---|---|\n",
        );
        self.write(".orbit/shared/README.md", &shared_board(&[]));
        self.write(".orbit/tasks/README.md", "# Task workspaces\n");
    }

    fn set_claims(&self, rows: &[&str]) {
        self.write(".orbit/shared/README.md", &shared_board(rows));
    }

    fn add_task(&self, task: &str, board: &str) {
        self.write(&format!(".orbit/tasks/{task}/state.md"), board);
    }

    fn add_basic_task(&self, task: &str, state: &str, planner: &str, stage: &str) {
        self.add_task(task, &simple_board(task, state, planner, stage));
    }

    fn status(&self) -> GlobalStatus {
        read_global_status(&self.root, true, false).expect("read fixture status")
    }

    fn app(
        &self,
        initial_task: Option<&str>,
        readonly: bool,
        ascii: bool,
        width: u16,
        height: u16,
    ) -> AppState {
        AppState::new(
            self.root.clone(),
            self.status(),
            initial_task.map(str::to_string),
            readonly,
            ascii,
            (width, height),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn render_screen(state: &AppState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("create TestBackend terminal");
    terminal
        .draw(|frame| views::render(state, frame))
        .expect("draw TUI frame");
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..height {
        for x in 0..width {
            let symbol = buffer.cell((x, y)).map(|cell| cell.symbol()).unwrap_or(" ");
            screen.push_str(symbol);
        }
        screen.push('\n');
    }
    screen
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn press(state: &mut AppState, code: KeyCode) -> Vec<AppAction> {
    state.reduce(AppEvent::Key(key(code)))
}

fn press_ctrl(state: &mut AppState, c: char) -> Vec<AppAction> {
    state.reduce(AppEvent::Key(KeyEvent::new(
        KeyCode::Char(c),
        KeyModifiers::CONTROL,
    )))
}

fn type_text(state: &mut AppState, text: &str) {
    for ch in text.chars() {
        let actions = press(state, KeyCode::Char(ch));
        assert!(actions.is_empty(), "typing {ch:?} must not emit actions");
    }
}

fn rail_task_row(state: &AppState, task_id: &str) -> usize {
    state
        .build_rail_rows()
        .iter()
        .position(|row| matches!(row, RailRow::Task { task_id: id, .. } if id == task_id))
        .unwrap_or_else(|| panic!("task row {task_id} not found"))
}

fn has_task_doc(state: &AppState, task_id: &str, doc: &BoardDocKind) -> bool {
    state.build_rail_rows().iter().any(|row| match (row, doc) {
        (
            RailRow::TaskDoc {
                task_id: id,
                doc: d,
                ..
            },
            _,
        ) => id == task_id && d == doc,
        (
            RailRow::TaskSubFile {
                task_id: id, path, ..
            },
            BoardDocKind::Stage(p) | BoardDocKind::File(p),
        ) => id == task_id && path == p,
        _ => false,
    })
}

fn assert_has_run_handoff(actions: &[AppAction]) -> &orbit_core::v4::HandoffRequest {
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    match &actions[0] {
        AppAction::RunHandoff(req) => req,
        other => panic!("expected RunHandoff, got {other:?}"),
    }
}

fn assert_has_run_decide(actions: &[AppAction]) -> &orbit_core::v4::DecideRequest {
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    match &actions[0] {
        AppAction::RunDecide(req) => req,
        other => panic!("expected RunDecide, got {other:?}"),
    }
}

fn assert_has_run_release(actions: &[AppAction]) -> &orbit_core::v4::ReleaseRequest {
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    match &actions[0] {
        AppAction::RunRelease(req) => req,
        other => panic!("expected RunRelease, got {other:?}"),
    }
}

#[test]
fn scenario_01_responsive_breakpoints_and_ascii_fallback() {
    let fx = Fixture::new("breakpoints");
    fx.init_workspace();
    fx.add_basic_task("needs_ok", "blocked", "planner/a", "single_stage");
    fx.add_basic_task(
        "long_task_name_that_truncates_inside_rail",
        "ready",
        "planner/a",
        "single_stage",
    );

    for (width, height, expected_rail) in [(140, 40, 27), (100, 30, 27), (90, 24, 27)] {
        let state = fx.app(Some("needs_ok"), false, false, width, height);
        assert_eq!(state.rail_width(), expected_rail);
        let ui = orbit_tui::layout::compute_layout(
            &state,
            ratatui::layout::Rect::new(0, 0, width, height),
        );
        assert_eq!(
            ui.rail_area.expect("rail visible").width,
            expected_rail,
            "rail area width should match breakpoint for {width}x{height}"
        );
        let screen = render_screen(&state, width, height);
        assert!(screen.contains("NEEDS YOU"), "missing attention rail group");
        assert!(screen.contains("ACTIVE"), "missing active rail group");
    }

    // Below the default 90-col auto-collapse threshold, sidebar auto-hides across all tabs.
    let narrow_80 = fx.app(Some("needs_ok"), false, false, 80, 24);
    assert!(!narrow_80.rail_visible);
    assert!(!narrow_80.live.sidebar_visible);
    assert!(!narrow_80.diff.sidebar_visible);

    let mut narrow = fx.app(Some("needs_ok"), false, false, 60, 20);
    assert!(!narrow.rail_visible);
    assert_eq!(narrow.rail_width(), 0);
    let hidden = render_screen(&narrow, 60, 20);
    assert!(!hidden.contains("CLOSED"));
    assert!(!hidden.contains("NEEDS YOU"));

    let _ = press(&mut narrow, KeyCode::Char('b'));
    assert!(narrow.rail_visible);
    assert_eq!(narrow.rail_width(), 20);
    let shown = render_screen(&narrow, 60, 20);
    assert!(shown.contains("NEEDS YOU"));
    assert_eq!(
        orbit_tui::layout::compute_layout(&narrow, ratatui::layout::Rect::new(0, 0, 60, 20))
            .rail_area
            .expect("rail toggled open")
            .width,
        20
    );

    let non_ascii = fx.app(Some("needs_ok"), false, false, 100, 30);
    let non_ascii_screen = render_screen(&non_ascii, 100, 30);
    for glyph in ['▸', '▾', '●', '╭', '▎'] {
        assert!(
            non_ascii_screen.contains(glyph),
            "non-ASCII snapshot should contain {glyph}"
        );
    }
    let banned = ['▸', '▾', '●', '○', '…', '━'];
    let ascii = fx.app(Some("needs_ok"), false, true, 100, 30);
    let ascii_screen = render_screen(&ascii, 100, 30);
    for glyph in banned {
        assert!(
            !ascii_screen.contains(glyph),
            "ASCII snapshot leaked {glyph}"
        );
    }
    assert!(
        ascii_screen.contains("..."),
        "ASCII truncation should use ..."
    );
}

#[test]
fn scenario_02_rail_grouping_collapse_toggles_and_stale_badges() {
    let fx = Fixture::new("rail");
    fx.init_workspace();
    fx.set_claims(&[
        "| 0123456789abcdef0123456789abcdef | stale_task | executor/pi-1 | host/worker_a/device/0 | 2020-01-01 00:00 | ttl=1m; old job |",
        "| 11111111111111111111111111111111 | active_task | executor/pi-2 | host/worker_a/device/1 | 2026-12-24 12:00 | active job |",
    ]);
    fx.add_basic_task("blocked_task", "blocked", "planner/a", "single_stage");
    fx.add_basic_task("review_task", "review", "planner/a", "single_stage");
    fx.add_basic_task("unassigned_task", "ready", "(unassigned)", "single_stage");
    fx.add_basic_task("stale_task", "ready", "planner/a", "single_stage");
    fx.add_basic_task("active_task", "running", "planner/a", "stage_2");
    fx.add_basic_task("closed_task", "done", "planner/a", "single_stage");
    fx.write(
        ".orbit/tasks/active_task/stages/02_alpha.md",
        "# Stage 02 alpha\n",
    );
    fx.write(
        ".orbit/tasks/active_task/README.md",
        "# Active task readme\n",
    );
    fx.write(".orbit/tasks/active_task/history.md", "# Active history\n");

    let mut state = fx.app(Some("active_task"), false, false, 140, 40);
    let screen = render_screen(&state, 140, 40);
    for marker in [
        "NEEDS YOU",
        "ACTIVE",
        "CLOSED",
        "CLAIMS",
        "state.md",
        "stages/",
        "02_alpha.md",
        "README.md",
        "history.md",
    ] {
        assert!(
            screen.contains(marker),
            "missing rail snapshot marker {marker}"
        );
    }
    let attention_pos = screen.find("NEEDS YOU").expect("attention header");
    let active_pos = screen.find("ACTIVE").expect("active header");
    let closed_pos = screen.find("CLOSED").expect("closed header");
    let claims_pos = screen.find("CLAIMS").expect("claims header");
    assert!(attention_pos < active_pos);
    assert!(active_pos < closed_pos);
    assert!(closed_pos < claims_pos);

    assert!(has_task_doc(&state, "active_task", &BoardDocKind::State));
    assert!(has_task_doc(
        &state,
        "active_task",
        &BoardDocKind::Stage(
            fx.root()
                .join(".orbit/tasks/active_task/stages/02_alpha.md")
        )
    ));
    assert!(has_task_doc(&state, "active_task", &BoardDocKind::Readme));
    assert!(has_task_doc(&state, "active_task", &BoardDocKind::History));

    state.rail_cursor = rail_task_row(&state, "active_task");
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(!state.expanded_tasks.contains("active_task"));
    assert!(!has_task_doc(&state, "active_task", &BoardDocKind::History));
    let collapsed = render_screen(&state, 140, 40);
    let collapsed_rail: String = collapsed
        .lines()
        .map(|l| l.chars().take(34).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!collapsed_rail.contains("02_alpha.md"));
    assert!(!collapsed_rail.contains("README.md"));
    assert!(!collapsed_rail.contains("history.md"));

    state.rail_cursor = rail_task_row(&state, "active_task");
    assert!(press(&mut state, KeyCode::Char(' ')).is_empty());
    assert!(state.expanded_tasks.contains("active_task"));
    assert!(has_task_doc(&state, "active_task", &BoardDocKind::History));
    let expanded = render_screen(&state, 140, 40);
    let expanded_rail: String = expanded
        .lines()
        .map(|l| l.chars().take(34).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(expanded_rail.contains("02_alpha.md"));
    assert!(expanded_rail.contains("README.md"));
    assert!(expanded_rail.contains("history.md"));

    assert!(!state.show_closed);
    assert!(!screen.contains("closed_task"));
    assert!(press(&mut state, KeyCode::Char('c')).is_empty());
    assert!(state.show_closed);
    let with_closed = render_screen(&state, 140, 40);
    assert!(with_closed.contains("closed_task"));
    assert!(press(&mut state, KeyCode::Char('c')).is_empty());
    assert!(!state.show_closed);
    assert!(!render_screen(&state, 140, 40).contains("closed_task"));

    assert!(!state.show_claims);
    assert!(!render_screen(&state, 140, 40).contains("stale stale_task"));
    assert!(press(&mut state, KeyCode::Char('C')).is_empty());
    assert!(state.show_claims);
    let with_claims = render_screen(&state, 140, 40);
    assert!(with_claims.contains("stale stale_task"));
    assert!(with_claims.contains("ACTIVE"));
    assert!(press(&mut state, KeyCode::Char('C')).is_empty());
    assert!(!state.show_claims);
    assert!(!render_screen(&state, 140, 40).contains("stale stale_task"));
}

#[test]
fn scenario_03_board_markdown_doc_cycling_and_wrap_toggle() {
    let fx = Fixture::new("markdown");
    fx.init_workspace();
    fx.add_task(
        "doc_task",
        "# Task: doc_task\n\n\
         ## Current state\n\n\
         - Goal: **bold** and `inline_code` demo\n\
         - Mode: cowork\n\
         - State: ready\n\
         - Stage: stage_2\n\
         - Planner: planner/a\n\
         - Executors: executor/b\n\
         - Next: executor/b — inspect\n\
         - Workspace: (current workspace)\n\n\
         ## Checklist\n\n\
         - [x] done item\n\
         - [ ] todo item\n\n\
         | Column | Value |\n\
         |---|---|\n\
         | Alpha | 42 |\n\n\
         ```rust\n\
         let answer = 42;\n\
         ```\n",
    );
    fx.write(
        ".orbit/tasks/doc_task/stages/02_plan.md",
        "# Stage 02 Plan\n\nMarker: STAGE_UNIQUE_MARKER\n",
    );
    fx.write(
        ".orbit/tasks/doc_task/README.md",
        "# README\n\nMarker: README_UNIQUE_MARKER\n",
    );
    fx.write(
        ".orbit/tasks/doc_task/history.md",
        "# History\n\nMarker: HISTORY_UNIQUE_MARKER\n",
    );

    let mut state = fx.app(Some("doc_task"), false, false, 140, 45);
    let screen = render_screen(&state, 140, 45);
    for marker in [
        "# Task: doc_task",
        "## Current state",
        "Goal: bold and `inline_code` demo",
        "┌",
        "│ Column",
        "│ Value",
        "├",
        "┼",
        "┤",
        "│ Alpha",
        "│ 42",
        "└",
        "[x] done item",
        "[ ] todo item",
        "── rust ──",
        "let answer = 42;",
    ] {
        assert!(
            screen.contains(marker),
            "missing rendered markdown marker {marker}"
        );
    }

    assert_eq!(state.active_doc, BoardDocKind::State);
    assert!(press(&mut state, KeyCode::Char('s')).is_empty());
    assert!(matches!(state.active_doc, BoardDocKind::Stage(_)));
    assert!(render_screen(&state, 140, 45).contains("STAGE_UNIQUE_MARKER"));

    assert!(press(&mut state, KeyCode::Char('s')).is_empty());
    assert_eq!(state.active_doc, BoardDocKind::Readme);
    assert!(render_screen(&state, 140, 45).contains("README_UNIQUE_MARKER"));

    assert!(press(&mut state, KeyCode::Char('s')).is_empty());
    assert_eq!(state.active_doc, BoardDocKind::History);
    assert!(render_screen(&state, 140, 45).contains("HISTORY_UNIQUE_MARKER"));

    assert!(press(&mut state, KeyCode::Char('s')).is_empty());
    assert_eq!(state.active_doc, BoardDocKind::State);
    assert!(render_screen(&state, 140, 45).contains("# Task: doc_task"));

    assert!(state.wrap_lines);
    assert!(press(&mut state, KeyCode::Char('w')).is_empty());
    assert!(!state.wrap_lines);
    assert!(render_screen(&state, 140, 45).contains("[WRAP OFF]"));
    assert!(press(&mut state, KeyCode::Char('w')).is_empty());
    assert!(state.wrap_lines);
    assert!(render_screen(&state, 140, 45).contains("[WRAP ON]"));
}

#[test]
fn scenario_04_live_log_incremental_tailer_follow_and_pause() {
    let fx = Fixture::new("logs");
    fx.init_workspace();
    fx.add_basic_task("log_task", "ready", "planner/a", "single_stage");
    let log_path = fx.root().join(".orbit/tasks/log_task/runs/r1/test.log");
    fx.write(
        ".orbit/tasks/log_task/runs/r1/test.log",
        "line one\nline two\n",
    );

    let mut state = fx.app(Some("log_task"), false, false, 100, 30);
    assert!(press(&mut state, KeyCode::Char('l')).is_empty());
    assert!(state.logs.visible);
    assert_eq!(state.logs.path.as_deref(), Some(log_path.as_path()));
    assert_eq!(state.logs.lines, vec!["line one", "line two"]);
    assert!(state.logs.follow);
    let initial_screen = render_screen(&state, 100, 30);
    assert!(initial_screen.contains("test.log"));
    assert!(initial_screen.contains("· follow"));
    assert!(initial_screen.contains("line one"));
    assert!(initial_screen.contains("line two"));

    {
        let mut file = OpenOptions::new()
            .append(true)
            .open(&log_path)
            .expect("open log for append");
        writeln!(file, "line three").expect("append line three");
        writeln!(file, "line four").expect("append line four");
    }
    assert!(state.reduce(AppEvent::TickLog).is_empty());
    assert_eq!(
        state.logs.lines,
        vec!["line one", "line two", "line three", "line four"]
    );
    assert_eq!(
        state.logs.offset,
        fs::metadata(&log_path).expect("log metadata").len()
    );
    let appended_screen = render_screen(&state, 100, 30);
    assert!(appended_screen.contains("line four"));
    assert!(appended_screen.contains("· follow"));

    assert!(press(&mut state, KeyCode::Tab).is_empty());
    assert!(press(&mut state, KeyCode::Tab).is_empty());
    assert_eq!(state.focus, FocusPane::Logs);
    assert!(press(&mut state, KeyCode::Char('k')).is_empty());
    assert!(!state.logs.follow);
    let paused_screen = render_screen(&state, 100, 30);
    assert!(paused_screen.contains("· paused"));
    assert!(!paused_screen.contains("· follow"));

    assert!(press(&mut state, KeyCode::Char('G')).is_empty());
    assert!(state.logs.follow);
    let resumed_screen = render_screen(&state, 100, 30);
    assert!(resumed_screen.contains("· follow"));
    assert!(!resumed_screen.contains("· paused"));
}

#[test]
fn scenario_05_modal_lifecycle_palette_and_release_confirmation() {
    let fx = Fixture::new("modals");
    fx.init_workspace();
    fx.set_claims(&[
        "| abcdef0123456789abcdef0123456789 | modal_task | executor/pi-2 | host/worker_a/device/0, host/worker_a/device/1 | 2026-12-24 12:00 | train run v1 |",
    ]);
    fx.add_basic_task("modal_task", "ready", "planner/a", "single_stage");
    fx.add_basic_task("other_task", "ready", "planner/a", "single_stage");

    let make = || fx.app(Some("modal_task"), false, false, 120, 36);

    let mut state = make();
    let expected_rev = state
        .selected_task_summary()
        .expect("selected task")
        .board_revision
        .clone();
    assert!(press(&mut state, KeyCode::Char('h')).is_empty());
    assert!(matches!(state.modal, Some(ModalState::Handoff { .. })));
    let handoff_screen = render_screen(&state, 120, 36);
    assert!(handoff_screen.contains("Handoff: modal_task"));
    assert!(handoff_screen.contains("(0/1024)"));
    type_text(&mut state, "first line");
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    type_text(&mut state, "second line");
    assert!(
        render_screen(&state, 120, 36).contains("(22/1024)"),
        "multiline normalized counter should be visible"
    );
    let actions = press_ctrl(&mut state, 's');
    let req = assert_has_run_handoff(&actions);
    assert_eq!(req.task, "modal_task");
    assert_eq!(req.msg, "first line second line");
    assert_eq!(req.expected.as_deref(), Some(expected_rev.as_str()));
    assert!(
        state.modal.is_some(),
        "modal stays open awaiting MutationDone"
    );

    let mut state = make();
    assert!(press(&mut state, KeyCode::Char('h')).is_empty());
    for _ in 0..=MAX_MSG_CHARS {
        assert!(press(&mut state, KeyCode::Char('a')).is_empty());
    }
    let over_screen = render_screen(&state, 120, 36);
    assert!(over_screen.contains("(1025/1024)"));
    let actions = press_ctrl(&mut state, 's');
    assert!(
        actions.is_empty(),
        "over-limit draft must not emit RunHandoff"
    );
    match &state.modal {
        Some(ModalState::Handoff {
            error: Some(error), ..
        }) => assert!(error.contains("exceeds 1024")),
        other => panic!("expected inline handoff error, got {other:?}"),
    }
    assert!(render_screen(&state, 120, 36).contains("exceeds 1024"));

    let mut state = make();
    let expected_rev = state
        .selected_task_summary()
        .expect("selected task")
        .board_revision
        .clone();
    assert!(press(&mut state, KeyCode::Char('D')).is_empty());
    let decide_screen = render_screen(&state, 120, 36);
    assert!(decide_screen.contains("Decide: modal_task"));
    assert!(decide_screen.contains("[decision]"));
    assert!(press(&mut state, KeyCode::Tab).is_empty());
    assert!(press(&mut state, KeyCode::Right).is_empty());
    assert!(render_screen(&state, 120, 36).contains("[correction]"));
    assert!(press(&mut state, KeyCode::Right).is_empty());
    assert!(render_screen(&state, 120, 36).contains("[decision]"));
    assert!(press(&mut state, KeyCode::Right).is_empty());
    assert!(press(&mut state, KeyCode::Tab).is_empty());
    type_text(&mut state, "adopt correction");
    let actions = press_ctrl(&mut state, 's');
    let req = assert_has_run_decide(&actions);
    assert_eq!(req.task, "modal_task");
    assert_eq!(req.msg, "adopt correction");
    assert_eq!(req.kind.as_deref(), Some("correction"));
    assert_eq!(req.expected.as_deref(), Some(expected_rev.as_str()));

    let mut state = make();
    let expected_rev = state
        .selected_task_summary()
        .expect("selected task")
        .board_revision
        .clone();
    assert!(press(&mut state, KeyCode::Char('S')).is_empty());
    let set_state_screen = render_screen(&state, 120, 36);
    assert!(set_state_screen.contains("Set State: modal_task"));
    assert!(set_state_screen.contains("[ready]"));
    assert!(press(&mut state, KeyCode::Right).is_empty());
    assert!(render_screen(&state, 120, 36).contains("[running]"));
    assert!(press(&mut state, KeyCode::Tab).is_empty());
    assert!(press(&mut state, KeyCode::Tab).is_empty());
    type_text(&mut state, "advance state");
    let actions = press_ctrl(&mut state, 's');
    let req = assert_has_run_handoff(&actions);
    assert_eq!(req.task, "modal_task");
    assert_eq!(req.msg, "advance state");
    assert_eq!(req.state.as_deref(), Some("running"));
    assert_eq!(req.expected.as_deref(), Some(expected_rev.as_str()));

    let mut state = make();
    let claim_id = state.status.claims[0].claim.clone();
    assert!(press(&mut state, KeyCode::Char('x')).is_empty());
    let release_screen = render_screen(&state, 120, 36);
    for marker in [
        "Confirm Claim Release",
        "modal_task",
        "executor/pi-2",
        "host/worker_a/device/0",
        "host/worker_a/device/1",
        "train run v1",
    ] {
        assert!(
            release_screen.contains(marker),
            "missing release marker {marker}"
        );
    }
    assert!(press(&mut state, KeyCode::Char('n')).is_empty());
    assert!(state.modal.is_none());

    assert!(press(&mut state, KeyCode::Char('x')).is_empty());
    assert!(press(&mut state, KeyCode::Esc).is_empty());
    assert!(state.modal.is_none());

    assert!(press(&mut state, KeyCode::Char('x')).is_empty());
    let actions = press(&mut state, KeyCode::Char('y'));
    let req = assert_has_run_release(&actions);
    assert_eq!(req.task, "modal_task");
    assert_eq!(req.session, "executor/pi-2");
    assert_eq!(req.claim, claim_id);
    assert!(state.modal.is_none());

    assert!(press(&mut state, KeyCode::Char('x')).is_empty());
    let actions = press(&mut state, KeyCode::Enter);
    let req = assert_has_run_release(&actions);
    assert_eq!(req.task, "modal_task");
    assert_eq!(req.session, "executor/pi-2");
    assert_eq!(req.claim, claim_id);

    let mut state = make();
    assert!(press_ctrl(&mut state, 'p').is_empty());
    assert!(matches!(
        state.modal,
        Some(ModalState::CommandPalette { .. })
    ));
    assert!(render_screen(&state, 120, 36).contains("Command Palette"));
    type_text(&mut state, "handoff");
    assert_eq!(state.palette_items("handoff").len(), 1);
    assert!(render_screen(&state, 120, 36).contains("Handoff selected task"));
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(matches!(state.modal, Some(ModalState::Handoff { .. })));

    let mut state = make();
    assert!(press_ctrl(&mut state, 'p').is_empty());
    type_text(&mut state, "other_task");
    assert!(render_screen(&state, 120, 36).contains("Switch task: other_task"));
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(state.modal.is_none());
    assert_eq!(state.selected_task.as_deref(), Some("other_task"));

    let mut state = make();
    assert!(press(&mut state, KeyCode::Char('?')).is_empty());
    assert!(matches!(state.modal, Some(ModalState::Help { scroll: 0 })));
    let help_screen = render_screen(&state, 120, 36);
    assert!(help_screen.contains("Help (? / Esc / q to close)"));
    assert!(help_screen.contains("Keymap Reference"));
    assert!(press(&mut state, KeyCode::Char('j')).is_empty());
    assert!(matches!(state.modal, Some(ModalState::Help { scroll: 1 })));
    assert!(press(&mut state, KeyCode::Esc).is_empty());
    assert!(state.modal.is_none());
}

#[test]
fn scenario_06_cas_exit_3_stale_recovery_and_exit_4_busy_lock() {
    let fx = Fixture::new("cas");
    fx.init_workspace();
    fx.add_basic_task("modal_task", "ready", "planner/a", "single_stage");

    let mut state = fx.app(Some("modal_task"), false, false, 120, 36);
    assert!(press(&mut state, KeyCode::Char('h')).is_empty());
    let actions = state.reduce(AppEvent::MutationDone(MutationOutcome {
        ok: false,
        exit_code: 3,
        label: "handoff".into(),
        message: "stale board revision".into(),
    }));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, AppAction::FetchStatus))
    );
    assert_eq!(state.cas_badge, CasBadge::Stale);
    match &state.modal {
        Some(ModalState::Handoff {
            error: Some(error), ..
        }) => assert!(error.contains("Stale revision/conflict")),
        other => panic!("expected stale handoff banner, got {other:?}"),
    }
    let stale_screen = render_screen(&state, 120, 36);
    assert!(stale_screen.contains("CAS STALE"));
    assert!(stale_screen.contains("Stale revision/conflict"));

    let mut fresh = state.status.clone();
    let fresh_rev = "f".repeat(64);
    for task in &mut fresh.tasks {
        if task.task == "modal_task" {
            task.board_revision = fresh_rev.clone();
        }
    }
    let actions = state.reduce(AppEvent::RefreshDone(Ok(fresh)));
    assert!(actions.is_empty());
    match &state.modal {
        Some(ModalState::Handoff { expected_rev, .. }) => {
            assert_eq!(expected_rev, &fresh_rev);
        }
        other => panic!("handoff modal should stay open after refresh, got {other:?}"),
    }

    let mut state = fx.app(Some("modal_task"), false, false, 120, 36);
    assert!(press(&mut state, KeyCode::Char('h')).is_empty());
    let actions = state.reduce(AppEvent::MutationDone(MutationOutcome {
        ok: false,
        exit_code: 4,
        label: "handoff".into(),
        message: "coordination lock busy".into(),
    }));
    assert!(actions.is_empty());
    assert_eq!(state.cas_badge, CasBadge::Busy);
    match &state.modal {
        Some(ModalState::Handoff {
            error: Some(error), ..
        }) => assert!(error.contains("Coordination lock busy")),
        other => panic!("expected busy lock banner, got {other:?}"),
    }
    let busy_screen = render_screen(&state, 120, 36);
    assert!(busy_screen.contains("CAS BUSY"));
    assert!(busy_screen.contains("Coordination lock busy"));
}

#[test]
fn scenario_07_readonly_and_protected_editor_guards() {
    let fx = Fixture::new("guards");
    fx.init_workspace();
    fx.set_claims(&[
        "| abcdef0123456789abcdef0123456789 | modal_task | executor/pi-2 | host/worker_a/device/0 | 2026-12-24 12:00 | active job |",
    ]);
    fx.add_basic_task("modal_task", "ready", "planner/a", "single_stage");
    let stage_path = fx.root().join(".orbit/tasks/modal_task/stages/01_plan.md");
    fx.write(
        ".orbit/tasks/modal_task/stages/01_plan.md",
        "# Stage 01 Plan\n",
    );

    let mut readonly = fx.app(Some("modal_task"), true, false, 120, 36);
    assert_eq!(readonly.cas_badge, CasBadge::ReadOnly);
    for ch in ['h', 'D', 'S', 'x', 'e'] {
        let actions = press(&mut readonly, KeyCode::Char(ch));
        assert!(actions.is_empty(), "readonly key {ch} emitted {actions:?}");
        assert!(readonly.modal.is_none(), "readonly key {ch} opened a modal");
        let toast = readonly
            .toast
            .as_ref()
            .unwrap_or_else(|| panic!("readonly key {ch} should show toast"));
        assert!(toast.text.to_lowercase().contains("readonly"));
    }
    let readonly_screen = render_screen(&readonly, 120, 36);
    assert!(readonly_screen.contains("READONLY"));
    assert!(readonly_screen.to_lowercase().contains("readonly"));

    let mut protected = fx.app(Some("modal_task"), false, false, 120, 36);
    assert_eq!(
        protected.doc_path.as_deref(),
        Some(fx.root().join(".orbit/tasks/modal_task/state.md").as_path())
    );
    let actions = press(&mut protected, KeyCode::Char('e'));
    assert!(
        actions.is_empty(),
        "protected state.md must not open editor"
    );
    let toast = protected.toast.as_ref().expect("protected file toast");
    assert!(toast.text.contains("protected file"));
    assert!(toast.text.contains("use h/D/S"));
    assert!(protected.modal.is_none());
    assert!(render_screen(&protected, 120, 36).contains("protected file"));

    let mut editable = fx.app(Some("modal_task"), false, false, 120, 36);
    editable.active_doc = BoardDocKind::Stage(stage_path.clone());
    editable.reload_active_doc();
    let actions = press(&mut editable, KeyCode::Char('e'));
    assert_eq!(actions.len(), 1, "stage editor action expected");
    match &actions[0] {
        AppAction::OpenExternalEditor(path) => assert_eq!(path, &stage_path),
        other => panic!("expected OpenExternalEditor, got {other:?}"),
    }
}

#[test]
fn scenario_08_gpfs_watcher_focus_events_and_osc52_pickup() {
    let fx = Fixture::new("watch");
    fx.init_workspace();
    fx.add_basic_task("modal_task", "ready", "planner/a", "single_stage");
    let board_path = fx.root().join(".orbit/tasks/modal_task/state.md");

    let mut state = fx.app(Some("modal_task"), false, false, 120, 36);
    state.last_watch_sig = compute_signature(fx.root());

    let mut board = fs::read_to_string(&board_path).expect("read state board");
    board.push_str("\n- Note: changed while focused\n");
    fs::write(&board_path, &board).expect("write focused change");
    let actions = state.reduce(AppEvent::TickWatch);
    assert_eq!(actions.len(), 1);
    assert!(matches!(actions[0], AppAction::FetchStatus));
    let sig_after_focus = state.last_watch_sig.clone();
    assert_eq!(sig_after_focus, compute_signature(fx.root()));

    assert!(state.reduce(AppEvent::FocusLost).is_empty());
    assert!(!state.focused);
    board.push_str("- Note: changed while unfocused\n");
    fs::write(&board_path, &board).expect("write unfocused change");
    let actions = state.reduce(AppEvent::TickWatch);
    assert_eq!(
        actions.len(),
        1,
        "TickWatch must keep syncing changes while unfocused in side panes (Rex/tmux)"
    );
    assert!(matches!(actions[0], AppAction::FetchStatus));
    assert_ne!(state.last_watch_sig, sig_after_focus);

    let actions = state.reduce(AppEvent::FocusGained);
    assert_eq!(actions.len(), 1);
    assert!(matches!(actions[0], AppAction::FetchStatus));
    assert!(state.focused);

    let expected_prompt = build_pickup_prompt(
        state.selected_task_summary().expect("selected task"),
        fx.root(),
    );
    let actions = press(&mut state, KeyCode::Char('p'));
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        AppAction::CopyOsc52(text) => {
            assert_eq!(text, &expected_prompt);
            assert!(text.starts_with(
                "Work on task modal_task: read ORBIT.md and .orbit/tasks/modal_task/state.md"
            ));
            assert!(text.contains("(rev="));
        }
        other => panic!("expected CopyOsc52, got {other:?}"),
    }
}
