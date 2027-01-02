use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenCardRequest, OpenMode, Storage};
use orbit_core::v4::read_global_status;
use orbit_core::v5::schema::DecisionCardKind;
use orbit_tui::app::{AppAction, AppEvent, AppState, FocusPane, ModalState, ViewMode};
use orbit_tui::layout::{compute_layout, inner_rect, scrollbar_click_to_offset};
use orbit_tui::v5_adapter::load_status_auto;
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use serde_json::json;
use unicode_width::UnicodeWidthStr;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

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
            "orbit-slice3a2-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create fixture root");
        let root = fs::canonicalize(&root).expect("canonical fixture root");
        Self { root }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.root.join(rel);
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
        self.write(
            ".orbit/shared/README.md",
            "# Shared coordination\n\n<!-- orbit:claims:start -->\n| Claim | Task | Session | Resources | Since | Job |\n|---|---|---|---|---|---|\n<!-- orbit:claims:end -->\n",
        );
        self.write(".orbit/tasks/README.md", "# Task workspaces\n");
    }

    fn add_task(&self, task: &str, workspace: &str, state: &str) {
        let board = format!(
            "# Task: {task}\n\n## Current state\n\n\
             - Goal: {task} goal\n\
             - Mode: cowork\n\
             - State: {state}\n\
             - Stage: single_stage\n\
             - Planner: planner/a\n\
             - Executors: executor/b\n\
             - Reviewer: (optional)\n\
             - Next: executor/b — work on {task}\n\
             - Workspace: {workspace}\n\n\
             ## Handoffs\n\
             - 2026-12-24 10:00 planner/a — created {task}\n\n\
             ## Decisions\n"
        );
        self.write(&format!(".orbit/tasks/{task}/state.md"), &board);
    }

    fn app(&self, task: &str, width: u16, height: u16) -> AppState {
        let status = read_global_status(&self.root, true, false).expect("read status");
        AppState::new(
            self.root.clone(),
            status,
            Some(task.to_string()),
            false,
            false,
            (width, height),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> AppEvent {
    AppEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn mouse_shift(kind: MouseEventKind, column: u16, row: u16) -> AppEvent {
    AppEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::SHIFT,
    })
}

fn click(state: &mut AppState, column: u16, row: u16) -> Vec<AppAction> {
    state.reduce(mouse(MouseEventKind::Down(MouseButton::Left), column, row))
}

fn drag(state: &mut AppState, column: u16, row: u16) -> Vec<AppAction> {
    state.reduce(mouse(MouseEventKind::Drag(MouseButton::Left), column, row))
}

fn release(state: &mut AppState, column: u16, row: u16) -> Vec<AppAction> {
    state.reduce(mouse(MouseEventKind::Up(MouseButton::Left), column, row))
}

fn ui_for(state: &AppState) -> orbit_tui::layout::UiLayout {
    compute_layout(
        state,
        Rect::new(0, 0, state.terminal_size.0, state.terminal_size.1),
    )
}

fn render_screen(state: &AppState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test backend");
    terminal
        .draw(|frame| views::render(state, frame))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..height {
        for x in 0..width {
            screen.push_str(buffer[(x, y)].symbol());
        }
        screen.push('\n');
    }
    screen
}

#[test]
fn top_bar_task_and_mode_clicks_plus_rail_and_doc_tab_clicks() {
    let fx = Fixture::new("topbar");
    fx.init_workspace();
    fx.add_task("alpha_task", "(current workspace)", "ready");
    fx.add_task("beta_task", "(current workspace)", "blocked");
    fx.write(
        ".orbit/tasks/alpha_task/README.md",
        "# Alpha\n\nREADME_ALPHA_MARKER\n",
    );
    fx.write(
        ".orbit/tasks/alpha_task/stages/01_plan.md",
        "# Plan\n\nPLAN_ALPHA_MARKER\n",
    );
    fx.write(
        ".orbit/tasks/alpha_task/state.md",
        "# Task: alpha_task\n\n## Current state\n\n- State: ready\n- Stage: 01_plan\n- Workspace: (current workspace)\n\n## Handoffs\n- 2026-12-24 10:00 planner/a — created\n\n## Decisions\n",
    );

    let mut state = fx.app("alpha_task", 140, 40);
    let ui = ui_for(&state);
    assert_eq!(
        ui.task_tabs.len(),
        1,
        "top bar displays only the focused task chip: {:?}",
        ui.task_tabs
    );
    let focused_chip = &ui.task_tabs[0];
    assert_eq!(focused_chip.1, "alpha_task");
    assert!(
        focused_chip.0.right() <= ui.top_bar_left.right()
            && ui.top_bar_left.right() + 2 <= ui.top_bar_right.x,
        "focused task chip must stay strictly disjoint from mode pills"
    );
    // Clicking the focused task chip cycles to the next open task (`beta_task`).
    assert!(click(&mut state, focused_chip.0.x + 1, focused_chip.0.y).is_empty());
    assert_eq!(state.selected_task.as_deref(), Some("beta_task"));

    // Mode pills switch views and focus Main.
    let board_pill = ui
        .mode_pills
        .iter()
        .find(|(_, mode)| *mode == ViewMode::Board)
        .expect("board pill");
    let files_pill = ui
        .mode_pills
        .iter()
        .find(|(_, mode)| *mode == ViewMode::Files)
        .expect("files pill");
    assert!(click(&mut state, files_pill.0.x + 1, files_pill.0.y).is_empty());
    assert_eq!(state.active_mode, ViewMode::Files);
    assert_eq!(state.focus, FocusPane::Main);
    assert!(click(&mut state, board_pill.0.x + 1, board_pill.0.y).is_empty());
    assert_eq!(state.active_mode, ViewMode::Board);

    // Clicking rail task row selects task and focuses Rail.
    let ui = ui_for(&state);
    let rail_inner =
        orbit_tui::layout::sidebar_body_rect(ui.rail_area.expect("rail area"), ui.bordered);
    let rows = state.build_rail_rows();
    let alpha_row = rows
        .iter()
        .position(|r| matches!(r, orbit_tui::app::RailRow::Task { task_id, .. } if task_id == "alpha_task"))
        .expect("alpha rail row");
    assert!(
        click(
            &mut state,
            rail_inner.x + 2,
            rail_inner.y + alpha_row as u16
        )
        .is_empty()
    );
    assert_eq!(state.selected_task.as_deref(), Some("alpha_task"));
    assert_eq!(state.focus, FocusPane::Rail);

    // Rail toggles click cleanly (and Palette row is no longer cluttering the top of the Rail;
    // Ctrl-P remains available as a keyboard power-user shortcut).
    let rows = state.build_rail_rows();
    let closed_row = rows
        .iter()
        .position(|r| matches!(r, orbit_tui::app::RailRow::ClosedToggle))
        .expect("closed toggle");
    let claims_row = rows
        .iter()
        .position(|r| matches!(r, orbit_tui::app::RailRow::ClaimsToggle))
        .expect("claims toggle");
    click(
        &mut state,
        rail_inner.x + 1,
        rail_inner.y + closed_row as u16,
    );
    assert!(state.show_closed);
    click(
        &mut state,
        rail_inner.x + 1,
        rail_inner.y + claims_row as u16,
    );
    assert!(state.show_claims);
    state.reduce(AppEvent::Key(KeyEvent::new(
        KeyCode::Char('p'),
        KeyModifiers::CONTROL,
    )));
    assert!(matches!(
        state.modal,
        Some(ModalState::CommandPalette { .. })
    ));
    state.modal = None;

    // Redundant horizontal doc-tab bar is removed; clicking docs in the Rail switches active doc.
    let ui = ui_for(&state);
    assert!(ui.doc_tab_bar.is_none());
    let rail_inner = ui.rail_inner.expect("rail inner");
    let rows = state.build_rail_rows();
    let readme_row = rows
        .iter()
        .position(|r| {
            matches!(
                r,
                orbit_tui::app::RailRow::TaskDoc {
                    task_id,
                    doc: orbit_tui::app::BoardDocKind::Readme,
                    ..
                } if task_id == "alpha_task"
            )
        })
        .expect("readme rail row");
    click(
        &mut state,
        rail_inner.x + 1,
        rail_inner.y + readme_row as u16,
    );
    assert_eq!(state.active_doc, orbit_tui::app::BoardDocKind::Readme);
    assert!(state.doc_content.contains("README_ALPHA_MARKER"));
    let stage_row = rows
        .iter()
        .position(|r| {
            matches!(
                r,
                orbit_tui::app::RailRow::TaskSubFile {
                    task_id,
                    label,
                    ..
                } if task_id == "alpha_task" && label == "01_plan.md"
            )
        })
        .expect("stage rail row");
    click(
        &mut state,
        rail_inner.x + 1,
        rail_inner.y + stage_row as u16,
    );
    assert!(matches!(
        state.active_doc,
        orbit_tui::app::BoardDocKind::Stage(_)
    ));
    assert!(state.doc_content.contains("PLAN_ALPHA_MARKER"));
}

#[test]
fn hover_wheel_scrolls_unfocused_pane_without_stealing_focus_and_supports_horizontal() {
    let fx = Fixture::new("wheel");
    fx.init_workspace();
    let board: String = {
        let mut s = String::from("# Task: wheel_task\n\n## Current state\n\n");
        for i in 0..80 {
            s.push_str(&format!("- line {i:02} marker text for scrolling\n"));
        }
        s.push_str("\n## Handoffs\n- 2026-12-24 10:00 planner/a — created\n\n## Decisions\n");
        s
    };
    fx.write(".orbit/tasks/wheel_task/state.md", &board);
    fx.add_task("other_task", "(current workspace)", "ready");
    let log: String = (0..80).map(|i| format!("log line {i}\n")).collect();
    fx.write(".orbit/tasks/wheel_task/runs/r1/test.log", &log);

    let mut state = fx.app("wheel_task", 120, 30);
    let ui = ui_for(&state);
    let main = ui.main_area;
    // Hover over Board while focus is Rail -> Board scrolls, focus unchanged.
    assert!(
        state
            .reduce(mouse(
                MouseEventKind::ScrollDown,
                main.x + main.width / 2,
                main.y + main.height / 2,
            ))
            .is_empty()
    );
    assert!(state.main_scroll > 0);
    assert_eq!(state.focus, FocusPane::Rail);

    // Hover over Rail while focus is Main -> rail cursor moves, focus unchanged.
    state.focus = FocusPane::Main;
    let rail_inner = inner_rect(ui.rail_area.expect("rail"));
    let before_rail = state.rail_cursor;
    state.reduce(mouse(
        MouseEventKind::ScrollDown,
        rail_inner.x + 1,
        rail_inner.y + 1,
    ));
    assert_ne!(state.rail_cursor, before_rail);
    assert_eq!(state.focus, FocusPane::Main);

    // Hover over Logs -> log scroll changes, focus unchanged.
    state.focus = FocusPane::Rail;
    assert!(state.reduce(key(KeyCode::Char('l'))).is_empty());
    assert!(state.logs.visible);
    assert!(state.logs.lines.len() > 50);
    let ui = ui_for(&state);
    let logs_area = ui.logs_area.expect("logs area");
    let before_logs = state.logs.scroll;
    state.reduce(mouse(
        MouseEventKind::ScrollUp,
        logs_area.x + 3,
        logs_area.y + 2,
    ));
    assert!(!state.logs.follow || state.logs.scroll != before_logs);
    assert_eq!(state.focus, FocusPane::Rail);

    // Horizontal wheel on Board requires wrap OFF.
    state.wrap_lines = true;
    state.main_h_scroll = 0;
    let ui = ui_for(&state);
    let main = ui.main_area;
    state.reduce(mouse(
        MouseEventKind::ScrollRight,
        main.x + main.width / 2,
        main.y + 2,
    ));
    assert_eq!(state.main_h_scroll, 0);
    state.wrap_lines = false;
    state.reduce(mouse(
        MouseEventKind::ScrollRight,
        main.x + main.width / 2,
        main.y + 2,
    ));
    assert_eq!(state.main_h_scroll, 4);
    state.reduce(mouse_shift(
        MouseEventKind::ScrollDown,
        main.x + main.width / 2,
        main.y + 2,
    ));
    assert_eq!(state.main_h_scroll, 8);
}

#[test]
fn rail_and_logs_dividers_drag_resize_restore_and_keyboard_mirror() {
    let fx = Fixture::new("dividers");
    fx.init_workspace();
    fx.add_task("div_task", "(current workspace)", "ready");
    let mut state = fx.app("div_task", 120, 36);
    let ui = ui_for(&state);
    let rail_x = ui.rail_divider_x.expect("rail divider x");
    let body_y = ui.main_area.y + 4;
    let old_rail_w = ui.rail_area.expect("rail").width;
    assert!(click(&mut state, rail_x, body_y).is_empty());
    assert!(state.rail_divider.dragging());
    assert!(drag(&mut state, rail_x + 8, body_y).is_empty());
    let ui_after = ui_for(&state);
    let dragged_w = ui_after.rail_area.expect("rail after drag").width;
    assert!(dragged_w > old_rail_w, "{dragged_w} vs {old_rail_w}");
    assert!(release(&mut state, rail_x + 8, body_y).is_empty());
    assert!(!state.rail_divider.dragging());

    // Resize shrink clamps then regrow restores the chosen split.
    state.rail_user_override = Some(true);
    state.reduce(AppEvent::Resize(60, 36));
    let ui_small = ui_for(&state);
    let small_w = ui_small.rail_area.expect("small rail").width;
    assert!(small_w < dragged_w);
    state.reduce(AppEvent::Resize(120, 36));
    let ui_restored = ui_for(&state);
    assert_eq!(
        ui_restored.rail_area.expect("restored rail").width,
        dragged_w
    );

    // Logs divider drag.
    assert!(state.reduce(key(KeyCode::Char('l'))).is_empty());
    assert!(state.logs.visible);
    let ui = ui_for(&state);
    let logs_y = ui.logs_divider_y.expect("logs divider y");
    let col = ui.right_area.x + 5;
    let old_main_h = ui.main_area.height;
    assert!(click(&mut state, col, logs_y).is_empty());
    assert!(state.logs_divider.dragging());
    assert!(drag(&mut state, col, logs_y + 3).is_empty());
    let ui_after = ui_for(&state);
    assert!(ui_after.main_area.height > old_main_h);
    assert!(release(&mut state, col, logs_y + 3).is_empty());
    assert!(!state.logs_divider.dragging());

    // `]` / `[` mirror logs divider resize when Logs focused.
    state.focus = FocusPane::Logs;
    let before = state.logs_divider.chosen();
    assert!(state.reduce(key(KeyCode::Char(']'))).is_empty());
    let after = state.logs_divider.chosen();
    assert_ne!(before, after);
    assert!(state.reduce(key(KeyCode::Char('['))).is_empty());
}

#[test]
fn scrollbar_click_and_drag_map_to_scroll_offsets() {
    let fx = Fixture::new("scrollbar");
    fx.init_workspace();
    let mut board = String::from("# Task: scroll_task\n\n## Current state\n\n");
    for i in 0..90 {
        board.push_str(&format!("- entry {i:02} long board line\n"));
    }
    board.push_str("\n## Handoffs\n- 2026-12-24 10:00 planner/a — created\n\n## Decisions\n");
    fx.write(".orbit/tasks/scroll_task/state.md", &board);

    let mut state = fx.app("scroll_task", 110, 26);
    let ui = ui_for(&state);
    let hit = ui.board_scrollbar.expect("board scrollbar hit");
    let total = state.render_document(ui.board_body.width).lines.len();
    let viewport = hit.track.height as usize;
    assert!(total > viewport, "expected board overflow");
    let row = hit.track.y + hit.track.height - 1;
    let expected = scrollbar_click_to_offset(row, hit.track, total, viewport);
    assert!(click(&mut state, hit.grab_zone.x, row).is_empty());
    assert_eq!(state.main_scroll as usize, expected);
    assert!(state.main_scroll > 0);
    assert_eq!(
        state.dragging_scrollbar,
        Some(orbit_tui::app::ScrollbarPane::Board)
    );

    let mid_row = hit.track.y + hit.track.height / 2;
    let expected_mid = scrollbar_click_to_offset(mid_row, hit.track, total, viewport);
    assert!(drag(&mut state, hit.grab_zone.x, mid_row).is_empty());
    assert_eq!(state.main_scroll as usize, expected_mid);
    assert!(release(&mut state, hit.grab_zone.x, mid_row).is_empty());
    assert!(state.dragging_scrollbar.is_none());

    let screen = render_screen(&state, 110, 26);
    assert!(screen.contains('█') || screen.contains('│'), "{screen}");
}

#[test]
fn modal_close_click_outside_and_confirm_button_clicks() {
    let fx = Fixture::new("modals-mouse");
    fx.init_workspace();
    fx.add_task("mouse_task", "(current workspace)", "ready");
    let mut state = fx.app("mouse_task", 120, 36);

    // [×] closes Help.
    assert!(state.reduce(key(KeyCode::Char('?'))).is_empty());
    let ui = ui_for(&state);
    let close = ui.modal_close.expect("modal close rect");
    assert!(click(&mut state, close.x + 1, close.y).is_empty());
    assert!(state.modal.is_none());

    // Clicking outside modal popup closes it.
    assert!(state.reduce(key(KeyCode::Char('?'))).is_empty());
    let ui = ui_for(&state);
    let popup = ui.modal_popup.expect("modal popup");
    assert!(click(&mut state, popup.x.saturating_sub(1), popup.y).is_empty());
    assert!(state.modal.is_none());

    // Clicking a palette list row executes it (opens Handoff modal).
    state.reduce(AppEvent::Key(KeyEvent::new(
        KeyCode::Char('p'),
        KeyModifiers::CONTROL,
    )));
    let handoff_idx = state
        .palette_items("")
        .iter()
        .position(|i| i.id == "act:handoff")
        .expect("handoff palette item") as u16;
    let ui = ui_for(&state);
    let popup = ui.modal_popup.expect("palette popup");
    let list = modal_list_area(popup);
    assert!(click(&mut state, list.x + 2, list.y + handoff_idx).is_empty());
    assert!(matches!(state.modal, Some(ModalState::Handoff { .. })));
    state.modal = None;

    // v5 Confirm card buttons submit true/false.
    let fx5 = Fixture::new("modal-confirm-v5");
    fs::create_dir_all(fx5.root().join(".orbit/tasks")).unwrap();
    fx5.write(
        ".orbit/settings.json",
        "{\"schema_version\":5,\"storage\":{\"backend\":\"jsonl_dir\"}}\n",
    );
    let mut store = JsonlDirStorage::open(fx5.root(), OpenMode::ReadWrite).unwrap();
    store
        .create_task(CreateTaskRequest::simple(
            "confirm_task",
            "Confirm button clicks",
            "planner/p1",
        ))
        .unwrap();
    store
        .open_card(OpenCardRequest {
            task_id: "confirm_task".to_string(),
            actor: "planner/p1".to_string(),
            slice_id: None,
            title: "Confirm?".to_string(),
            prompt: "Proceed with click?".to_string(),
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
    let status = load_status_auto(fx5.root()).unwrap();
    let mut state5 = AppState::new(
        fx5.root().to_path_buf(),
        status,
        Some("confirm_task".to_string()),
        false,
        false,
        (120, 36),
    );
    assert!(state5.reduce(key(KeyCode::Char('a'))).is_empty());
    assert!(matches!(state5.modal, Some(ModalState::AnswerCard(_))));
    let screen = render_screen(&state5, 120, 36);
    assert!(screen.contains("[ Yes ]"));
    assert!(screen.contains("[ No ]"));
    let ui5 = ui_for(&state5);
    let popup = ui5.modal_popup.expect("confirm popup");
    let inner = inner_rect(popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(2),
        ])
        .split(inner);
    let ci = inner_rect(chunks[1]);
    let btn_y = ci.y + 1;
    let yes_x = ci.x + 2;
    let yes_w = UnicodeWidthStr::width(" [ Yes ] ") as u16;
    let no_x = yes_x + yes_w + 4;
    let actions = click(&mut state5, yes_x + 1, btn_y);
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        AppAction::RunAnswerCard(a) => assert_eq!(a.value, json!(true)),
        other => panic!("expected RunAnswerCard, got {other:?}"),
    }
    let actions = click(&mut state5, no_x + 1, btn_y);
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        AppAction::RunAnswerCard(a) => assert_eq!(a.value, json!(false)),
        other => panic!("expected RunAnswerCard, got {other:?}"),
    }
}

fn modal_list_area(popup: Rect) -> Rect {
    let inner = inner_rect(popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(1)])
        .split(inner);
    chunks[1]
}

#[test]
fn collapsible_directory_tree_expands_collapses_and_opens_files() {
    let fx = Fixture::new("tree");
    fx.init_workspace();
    let ws = fx.root().join("ws");
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::create_dir_all(ws.join("docs")).unwrap();
    fs::write(
        ws.join("src/main.rs"),
        "fn main() { println!(\"MAIN_UNIQUE\"); }\n",
    )
    .unwrap();
    fs::write(ws.join("src/lib.rs"), "pub fn lib() {}\n").unwrap();
    fs::write(ws.join("docs/guide.md"), "# Guide\nGUIDE_UNIQUE\n").unwrap();
    fs::write(ws.join("README.md"), "# Readme\nREADME_UNIQUE\n").unwrap();
    fx.add_task("tree_task", ws.to_string_lossy().as_ref(), "ready");

    let mut state = fx.app("tree_task", 120, 34);
    assert!(state.reduce(key(KeyCode::Char('3'))).is_empty());
    assert_eq!(state.active_mode, ViewMode::Files);
    let rows = state.files.tree_rows.clone();
    assert!(rows.iter().any(|r| r.is_dir && r.path == "src"));
    assert!(
        !rows.iter().any(|r| !r.is_dir && r.path == "src/main.rs"),
        "directories start folded on initial load"
    );
    assert!(state.files.collapsed_dirs.contains("src"));
    let screen = render_screen(&state, 120, 34);
    assert!(screen.contains("src"), "{screen}");
    assert!(
        !screen.contains("main.rs"),
        "folded tree should hide children: {screen}"
    );

    let ui = ui_for(&state);
    let tree_area = ui.files_tree_area.expect("files tree area");
    let tree_inner = orbit_tui::layout::sidebar_body_rect(tree_area, ui.bordered);
    let row_y = |state: &AppState, target: &str| -> u16 {
        let idx = state
            .files
            .tree_rows
            .iter()
            .position(|r| r.path == target)
            .unwrap_or_else(|| panic!("tree row {target} missing"));
        let start = state
            .files
            .effective_tree_scroll(tree_inner.height as usize);
        tree_inner.y + (idx - start) as u16
    };

    // Click `src` dir -> expands and shows children.
    let src_y = row_y(&state, "src");
    assert!(click(&mut state, tree_inner.x + 2, src_y).is_empty());
    assert!(!state.files.collapsed_dirs.contains("src"));
    assert!(
        state
            .files
            .tree_rows
            .iter()
            .any(|r| r.path == "src/main.rs")
    );
    assert!(render_screen(&state, 120, 34).contains("main.rs"));

    // Click `src` again -> collapses and hides children.
    let src_y = row_y(&state, "src");
    assert!(click(&mut state, tree_inner.x + 2, src_y).is_empty());
    assert!(state.files.collapsed_dirs.contains("src"));
    assert!(
        !state
            .files
            .tree_rows
            .iter()
            .any(|r| r.path == "src/main.rs")
    );
    assert!(!render_screen(&state, 120, 34).contains("main.rs"));

    // Click `src` again -> expands again before opening a file row.
    let src_y = row_y(&state, "src");
    assert!(click(&mut state, tree_inner.x + 2, src_y).is_empty());
    assert!(!state.files.collapsed_dirs.contains("src"));

    // Click file row -> opens file (focus remains tree pane per mouse contract).
    let main_y = row_y(&state, "src/main.rs");
    assert!(click(&mut state, tree_inner.x + 6, main_y).is_empty());
    assert_eq!(state.files.open_rel_path.as_deref(), Some("src/main.rs"));
    assert!(!state.files.focus_code);
    let screen = render_screen(&state, 120, 34);
    assert!(screen.contains("src/main.rs"), "{screen}");
    assert!(screen.contains("MAIN_UNIQUE"), "{screen}");

    // Fuzzy-find click row opens matching file too.
    assert!(state.reduce(key(KeyCode::Char('f'))).is_empty());
    for ch in "guide".chars() {
        assert!(state.reduce(key(KeyCode::Char(ch))).is_empty());
    }
    let ui = ui_for(&state);
    let popup = ui.modal_popup.expect("fuzzy popup");
    let list = modal_list_area(popup);
    let screen = render_screen(&state, 120, 34);
    assert!(screen.contains("docs/guide.md"), "{screen}");
    assert!(click(&mut state, list.x + 2, list.y).is_empty());
    assert!(state.modal.is_none());
    assert_eq!(state.files.open_rel_path.as_deref(), Some("docs/guide.md"));
}
