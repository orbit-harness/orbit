use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{
    CreateTaskRequest, HandoffV5Request, JsonlDirStorage, OpenMode, Storage, UpsertSliceRequest,
};
use orbit_core::v5::policy::trust_root;
use orbit_core::v5::schema::{ExecutionMode, InboxMessage, SliceOutcome, WorkState};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, bind_role, set_task_execution_policy,
};
use orbit_tui::app::{AppAction, AppEvent, AppState, BoardDocKind, FocusPane, RailRow, ViewMode};
use orbit_tui::layout::compute_layout;
use orbit_tui::theme::{BorderMode, Theme, ThemeKind};
use orbit_tui::v5_adapter::{RoleActivity, load_live_runtime, load_status_auto};
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::style::Modifier;

struct TempRoot {
    dir: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "orbit_tui_3a3a_{tag}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(dir.join(".orbit/tasks")).unwrap();
        let dir = fs::canonicalize(&dir).unwrap();
        fs::write(
            dir.join(".orbit/settings.json"),
            "{\"schema_version\":5,\"storage\":{\"backend\":\"jsonl_dir\"}}\n",
        )
        .unwrap();
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn click(column: u16, row: u16) -> AppEvent {
    AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn render_buf(state: &AppState, w: u16, h: u16) -> Buffer {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| views::render(state, f)).unwrap();
    term.backend().buffer().clone()
}

fn buf_text(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn seed_v5_task(root: &Path, task_id: &str) {
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple(task_id, "Unified Board & Modern Chrome", "planner");
    req.stage = "02_impl".to_string();
    req.workspace = root.to_string_lossy().to_string();
    storage.create_task(req).unwrap();

    // Register 1 done slice + 1 active slice + 2 handoffs (older then newer)
    storage
        .upsert_slice(UpsertSliceRequest {
            task_id: task_id.to_string(),
            slice_id: "slice_done_1".to_string(),
            title: Some("Completed Slice".to_string()),
            actor: "executor/pi-1".to_string(),
            expected_attempt_id: None,
            assign_owner: Some(Some("executor".to_string())),
            bump_attempt: false,
            state: Some(WorkState::Done),
            outcome: Some(Some(SliceOutcome::Succeeded)),
            depends_on: None,
            claim_refs: None,
            msg: None,
            op_id: None,
        })
        .unwrap();
    storage
        .upsert_slice(UpsertSliceRequest {
            task_id: task_id.to_string(),
            slice_id: "slice_active_2".to_string(),
            title: Some("Active Slice".to_string()),
            actor: "planner/agy-1".to_string(),
            expected_attempt_id: None,
            assign_owner: Some(Some("planner".to_string())),
            bump_attempt: false,
            state: Some(WorkState::Running),
            outcome: None,
            depends_on: None,
            claim_refs: None,
            msg: None,
            op_id: None,
        })
        .unwrap();
    storage
        .apply_handoff(HandoffV5Request {
            task_id: task_id.to_string(),
            actor: "planner/agy-1".to_string(),
            msg: "OLDER_HANDOFF_ENTRY".to_string(),
            expected_revision: None,
            state: Some(WorkState::Running),
            stage: None,
            next: None,
            blocked_by: None,
            evidence: Vec::new(),
            op_id: None,
            inbox_target_role: None,
        })
        .unwrap();
    storage
        .apply_handoff(HandoffV5Request {
            task_id: task_id.to_string(),
            actor: "executor/pi-1".to_string(),
            msg: "NEWEST_HANDOFF_ENTRY".to_string(),
            expected_revision: None,
            state: None,
            stage: None,
            next: None,
            blocked_by: None,
            evidence: Vec::new(),
            op_id: None,
            inbox_target_role: None,
        })
        .unwrap();

    let task_dir = root.join(".orbit/tasks").join(task_id);
    fs::create_dir_all(task_dir.join("stages")).unwrap();
    fs::create_dir_all(task_dir.join("assets")).unwrap();
    fs::create_dir_all(task_dir.join("notes")).unwrap();
    fs::write(
        task_dir.join("stages/01_plan.md"),
        "# Stage 01 Plan\n\nInitial plan notes.\n",
    )
    .unwrap();
    fs::write(
        task_dir.join("stages/02_impl.md"),
        "# Stage 02 Impl\n\nActive stage details.\n",
    )
    .unwrap();
    fs::write(
        task_dir.join("assets/demo.rs"),
        "fn main() {\n    println!(\"hello orbit\");\n}\n",
    )
    .unwrap();
    fs::write(task_dir.join("notes/extra.txt"), "extra note text\n").unwrap();

    bind_role(
        root,
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: "planner".to_string(),
            session_id: "planner/agy-1".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::TmuxPane,
            pid: Some(std::process::id()),
            handle: Some("%11".to_string()),
            acp_session_id: None,
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .unwrap();
}

fn new_state(root: &Path, task_id: &str, ascii: bool, w: u16, h: u16) -> AppState {
    let status = load_status_auto(root).unwrap();
    AppState::new(
        root.to_path_buf(),
        status,
        Some(task_id.to_string()),
        false,
        ascii,
        (w, h),
    )
}

#[test]
fn top_bar_adaptive_two_row_underline_and_border_mode_auto() {
    let tmp = TempRoot::new("topbar_border");
    seed_v5_task(tmp.path(), "modern_task");
    let mut state = new_state(tmp.path(), "modern_task", false, 120, 30);
    state.focus = FocusPane::Main;

    // Normal height (>= 16): 2-row top bar with accent `━` underline on row 1, bracketless tabs.
    let ui = compute_layout(&state, Rect::new(0, 0, 120, 30));
    assert_eq!(ui.top_bar.height, 2);
    let buf = render_buf(&state, 120, 30);
    let text = buf_text(&buf);
    let row0 = text.lines().next().unwrap();
    let row1 = text.lines().nth(1).unwrap();
    assert!(row0.contains("Board"));
    assert!(row0.contains("Files"));
    assert!(row0.contains("Diff"));
    assert!(!row0.contains("[1 Board]"));
    assert!(row1.contains('━'));

    // BorderMode::Auto defaults to borderless Terminal theme with 1-col `│` hairline + `▎` accent stripe.
    assert_eq!(state.theme.kind, ThemeKind::Terminal);
    assert_eq!(state.border_mode, BorderMode::Auto);
    assert_eq!(buf[(34, 2)].symbol(), "│");
    assert_eq!(buf[(35, 2)].symbol(), "▎");
    assert_eq!(buf[(35, 2)].fg, Theme::terminal().accent);

    // Switching to Dark uses surface-elevated `bg` gutter + `panel_bg` pane body.
    state.set_theme_kind(ThemeKind::Dark);
    let dark_buf = render_buf(&state, 120, 30);
    assert_eq!(dark_buf[(34, 2)].bg, Theme::dark().bg);
    assert_eq!(dark_buf[(35, 2)].symbol(), "▎");
    assert_eq!(dark_buf[(35, 2)].fg, Theme::dark().accent);
    state.set_theme_kind(ThemeKind::Terminal);

    // Live `B` toggle switches Auto -> Box -> None -> Auto.
    state.reduce(key(KeyCode::Char('B')));
    assert_eq!(state.border_mode, BorderMode::Box);
    let box_buf = render_buf(&state, 120, 30);
    assert_eq!(box_buf[(34, 2)].symbol(), "┌");

    state.reduce(key(KeyCode::Char('B')));
    assert_eq!(state.border_mode, BorderMode::None);
    state.reduce(key(KeyCode::Char('B')));
    assert_eq!(state.border_mode, BorderMode::Auto);

    // Cramped height (< 16): adaptive 1-row top bar with UNDERLINED modifier instead of 2nd row.
    let small_ui = compute_layout(&state, Rect::new(0, 0, 120, 14));
    assert_eq!(small_ui.top_bar.height, 1);
    let small_buf = render_buf(&state, 120, 14);
    let mode_rect = small_ui.mode_pills[0].0;
    assert!(
        small_buf[(mode_rect.x, mode_rect.y)]
            .modifier
            .contains(Modifier::UNDERLINED)
    );
}

#[test]
fn rail_explores_stages_and_assets_and_single_sidebar_hides_rail_in_files_and_diff() {
    let tmp = TempRoot::new("rail_single_sidebar");
    seed_v5_task(tmp.path(), "explore_task");
    fs::write(tmp.path().join("lib.rs"), "pub fn hi() {}\n").unwrap();

    let mut state = new_state(tmp.path(), "explore_task", false, 140, 36);
    let board_screen = buf_text(&render_buf(&state, 140, 36));
    assert!(board_screen.contains("stages/"));
    assert!(board_screen.contains("01_plan.md"));
    assert!(board_screen.contains("02_impl.md"));
    assert!(board_screen.contains("assets/"));
    assert!(board_screen.contains("notes/"));
    // `assets/` sorted before custom subdir `notes/`
    assert!(board_screen.find("assets/").unwrap() < board_screen.find("notes/").unwrap());

    // Expand `assets/` and open `assets/demo.rs` -> hides Roster/Slices strips & shows code!
    let assets_idx = state
        .build_rail_rows()
        .iter()
        .position(|r| matches!(r, RailRow::TaskDirToggle { label, .. } if label == "assets/"))
        .expect("assets/ toggle row");
    state.focus = FocusPane::Rail;
    state.rail_cursor = assets_idx;
    state.reduce(key(KeyCode::Enter));
    assert!(state.expanded_task_dirs.contains("explore_task/assets"));

    let demo_idx = state
        .build_rail_rows()
        .iter()
        .position(|r| matches!(r, RailRow::TaskSubFile { label, .. } if label == "demo.rs"))
        .expect("assets/demo.rs row");
    state.rail_cursor = demo_idx;
    state.reduce(key(KeyCode::Enter));
    assert!(matches!(state.active_doc, BoardDocKind::File(ref p) if p.ends_with("assets/demo.rs")));
    let asset_ui = compute_layout(&state, Rect::new(0, 0, 140, 36));
    assert!(asset_ui.seats_strip.is_none());
    assert!(asset_ui.slices_strip.is_none());
    let asset_screen = buf_text(&render_buf(&state, 140, 36));
    assert!(asset_screen.contains("demo.rs"));
    assert!(asset_screen.contains("hello orbit"));
    assert!(!asset_screen.contains("Role Seat Roster"));

    // Single-sidebar mode: `3 Files` hides Board rail and starts Files Tree at x = 0.
    state.reduce(key(KeyCode::Char('3')));
    assert_eq!(state.active_mode, ViewMode::Files);
    let files_ui = compute_layout(&state, Rect::new(0, 0, 140, 36));
    assert!(files_ui.rail_area.is_none());
    assert_eq!(files_ui.files_tree_area.expect("files tree").x, 0);
    // `Tab` switches focus cleanly between Tree and Code inside Files mode.
    assert!(!state.files.focus_code);
    state.reduce(key(KeyCode::Tab));
    assert!(state.files.focus_code);
    state.reduce(key(KeyCode::Tab));
    assert!(!state.files.focus_code);

    // `4 Diff` also hides Board rail for full width.
    state.reduce(key(KeyCode::Char('4')));
    assert_eq!(state.active_mode, ViewMode::Diff);
    let diff_ui = compute_layout(&state, Rect::new(0, 0, 140, 36));
    assert!(diff_ui.rail_area.is_none());
    assert_eq!(diff_ui.main_area.x, 0);

    // `1 Board` restores Board rail.
    state.reduce(key(KeyCode::Char('1')));
    assert_eq!(state.active_mode, ViewMode::Board);
    assert!(
        compute_layout(&state, Rect::new(0, 0, 140, 36))
            .rail_area
            .is_some()
    );
}

#[test]
fn unified_board_dedupes_state_md_reverses_handoffs_and_toggles_done_slices() {
    let tmp = TempRoot::new("dedupe");
    seed_v5_task(tmp.path(), "dedupe_task");

    let mut state = new_state(tmp.path(), "dedupe_task", false, 160, 48);
    // `state.md` overview: duplicate `## Active slices` stripped from markdown body,
    // newest handoff appears BEFORE older handoff, done slice hidden until `z`.
    let screen = buf_text(&render_buf(&state, 160, 48));
    assert!(screen.contains("Role Seat Roster"));
    assert!(screen.contains("Active Slices (2)"));
    assert!(screen.contains("slice_active_2"));
    assert!(!screen.contains("slice_done_1"));
    assert!(!screen.contains("## Active slices"));
    let newest_pos = screen
        .find("NEWEST_HANDOFF_ENTRY")
        .expect("newest handoff visible");
    let older_pos = screen
        .find("OLDER_HANDOFF_ENTRY")
        .expect("older handoff visible");
    assert!(
        newest_pos < older_pos,
        "handoffs should display newest-first"
    );

    // Press `z` -> reveals completed slice in Active Slices strip.
    state.reduce(key(KeyCode::Char('z')));
    assert!(state.show_all_slices);
    let all_screen = buf_text(&render_buf(&state, 160, 48));
    assert!(all_screen.contains("slice_done_1"));
}

#[test]
fn live_runtime_sync_tracks_orbitd_working_queued_idle_and_exited() {
    let tmp = TempRoot::new("live_runtime");
    let root = tmp.path();
    // Create a clean `ready` task (no running slices) so effects/inbox/PID drive activity cleanly.
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("live_task", "Live runtime sync", "planner");
    req.stage = "02_impl".to_string();
    req.workspace = root.to_string_lossy().to_string();
    storage.create_task(req).unwrap();

    // Bind planner (live pid, in_flight effect -> working), executor (live pid, pending inbox -> queued),
    // and reviewer (dead pid -> exited).
    let dead_pid = {
        let mut c = std::process::Command::new("sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .unwrap();
        let pid = c.id();
        let _ = c.wait();
        pid
    };
    bind_role(
        root,
        BindRoleRequest {
            task_id: "live_task".to_string(),
            role: "planner".to_string(),
            session_id: "planner/agy-1".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::TmuxPane,
            pid: Some(std::process::id()),
            handle: Some("%11".to_string()),
            acp_session_id: None,
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .unwrap();
    bind_role(
        root,
        BindRoleRequest {
            task_id: "live_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-1".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::TmuxPane,
            pid: Some(std::process::id()),
            handle: Some("%3".to_string()),
            acp_session_id: None,
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .unwrap();
    bind_role(
        root,
        BindRoleRequest {
            task_id: "live_task".to_string(),
            role: "reviewer".to_string(),
            session_id: "reviewer/r1".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::TmuxPane,
            pid: Some(dead_pid),
            handle: Some("%9".to_string()),
            acp_session_id: None,
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .unwrap();

    // Enable always_on so orbitd status renders in Doc Tab Bar
    let trust_file = root.join("trust.json");
    trust_root(root, Some("test".to_string()), Some(&trust_file)).unwrap();
    set_task_execution_policy(
        root,
        "live_task",
        "planner/agy-1",
        ExecutionMode::AlwaysOn,
        Some(6),
        Some(2),
        Some(false),
        true,
        Some(&trust_file),
        5.0,
    )
    .unwrap();

    // 1. Daemon pid.json with our live PID + in_flight effect for planner + queued inbox for executor
    fs::create_dir_all(root.join(".orbit/daemon")).unwrap();
    fs::create_dir_all(root.join(".orbit/inbox")).unwrap();
    fs::write(
        root.join(".orbit/daemon/pid.json"),
        format!("{{\"pid\":{}}}\n", std::process::id()),
    )
    .unwrap();
    fs::write(
        root.join(".orbit/daemon/effects.jsonl"),
        "{\"ticket_id\":\"t1\",\"task_id\":\"live_task\",\"target_role\":\"planner\",\"status\":\"in_flight\"}\n",
    )
    .unwrap();
    let wake_msg = InboxMessage {
        id: "msg_exec_1".to_string(),
        ts: "2026-12-25 12:00".to_string(),
        task_id: "live_task".to_string(),
        slice_id: None,
        from_actor: "planner/agy-1".to_string(),
        target_role: "executor".to_string(),
        kind: "wake".to_string(),
        summary: "run slice".to_string(),
        board_revision: "rev1".to_string(),
        op_id: None,
    };
    fs::write(
        root.join(".orbit/inbox/executor.jsonl"),
        format!("{}\n", serde_json::to_string(&wake_msg).unwrap()),
    )
    .unwrap();

    let mut state = new_state(root, "live_task", false, 180, 44);
    assert!(state.live_runtime.daemon_running);
    assert_eq!(
        state.live_runtime.role_activity.get("planner"),
        Some(&RoleActivity::Working)
    );
    assert_eq!(
        state.live_runtime.role_activity.get("executor"),
        Some(&RoleActivity::Queued)
    );
    assert_eq!(
        state.live_runtime.role_activity.get("reviewer"),
        Some(&RoleActivity::Exited)
    );
    let screen = buf_text(&render_buf(&state, 180, 44));
    assert!(screen.contains("● orbitd"));
    assert!(screen.contains("working"));
    assert!(screen.contains("queued"));
    assert!(screen.contains("exited"));

    // 2. Daemon stops & effect completes -> TickWatch picks up change immediately
    fs::write(
        root.join(".orbit/daemon/pid.json"),
        format!("{{\"pid\":{dead_pid}}}\n"),
    )
    .unwrap();
    fs::write(
        root.join(".orbit/daemon/effects.jsonl"),
        "{\"ticket_id\":\"t1\",\"task_id\":\"live_task\",\"target_role\":\"planner\",\"status\":\"completed\"}\n",
    )
    .unwrap();
    let rt = load_live_runtime(
        root,
        Some("live_task"),
        state.selected_v5_task.as_ref(),
        &state.selected_task_sessions,
    );
    assert!(!rt.daemon_running);
    assert_eq!(rt.role_activity.get("planner"), Some(&RoleActivity::Idle));

    let _ = state.reduce(AppEvent::TickWatch);
    assert!(!state.live_runtime.daemon_running);
    assert_eq!(
        state.live_runtime.role_activity.get("planner"),
        Some(&RoleActivity::Idle)
    );
    let after_screen = buf_text(&render_buf(&state, 180, 44));
    assert!(after_screen.contains("orbitd stopped"));
}

#[test]
fn board_scroll_clamps_to_max_and_status_bar_chips_are_clickable() {
    let tmp = TempRoot::new("scroll_chips");
    seed_v5_task(tmp.path(), "scroll_task");
    // Write a long stage file so scrolling has a clear Top -> % -> Bot range.
    let mut long_md = String::from("# Long Stage Doc\n\n");
    for i in 1..=80 {
        long_md.push_str(&format!("- Line item {i}\n"));
    }
    fs::write(
        tmp.path()
            .join(".orbit/tasks/scroll_task/stages/02_impl.md"),
        long_md,
    )
    .unwrap();

    let mut state = new_state(tmp.path(), "scroll_task", false, 140, 30);
    // Switch to `02_impl.md` stage doc via `s`
    state.reduce(key(KeyCode::Char('s')));
    assert!(matches!(state.active_doc, BoardDocKind::Stage(_)));
    state.focus = FocusPane::Main;

    let top_screen = buf_text(&render_buf(&state, 140, 30));
    assert!(top_screen.contains("· Top ·"));

    // Scroll way past the end -> must clamp to max_scroll (no blank screen!) and show `Bot`.
    for _ in 0..30 {
        state.reduce(key(KeyCode::PageDown));
    }
    let ui = compute_layout(&state, Rect::new(0, 0, 140, 30));
    let total = state.board_total_lines(ui.board_body.width);
    let expected_max = total.saturating_sub(ui.board_body.height as usize);
    assert_eq!(state.main_scroll as usize, expected_max);
    let bot_screen = buf_text(&render_buf(&state, 140, 30));
    assert!(bot_screen.contains("· Bot ·"));
    assert!(bot_screen.contains("Line item 80"));

    // Clickable status bar chips: mouse capture & theme toggle!
    state.toast = None;
    let ui = compute_layout(&state, Rect::new(0, 0, 140, 30));
    let mouse_chip = ui.status_mouse_chip.expect("mouse chip rect");
    let theme_chip = ui.status_theme_chip.expect("theme chip rect");

    let actions = state.reduce(click(mouse_chip.x + 1, mouse_chip.y));
    assert_eq!(actions, vec![AppAction::SetMouseCapture(false)]);
    assert!(!state.mouse_capture);

    state.toast = None;
    let ui2 = compute_layout(&state, Rect::new(0, 0, 140, 30));
    let theme_chip2 = ui2.status_theme_chip.unwrap_or(theme_chip);
    state.reduce(click(theme_chip2.x + 1, theme_chip2.y));
    assert_eq!(state.theme.kind, ThemeKind::Gray);
}

#[test]
fn board_current_state_semantic_highlights_line_spacing_and_no_doc_tab_bar() {
    let tmp = TempRoot::new("state_highlights");
    seed_v5_task(tmp.path(), "color_task");

    let mut state = new_state(tmp.path(), "color_task", false, 140, 40);
    state.set_theme_kind(ThemeKind::Gray);
    let ui = compute_layout(&state, Rect::new(0, 0, 140, 40));
    // Redundant doc-tab bar is removed.
    assert!(ui.doc_tab_bar.is_none());

    let buf = render_buf(&state, 140, 40);
    let screen = buf_text(&buf);
    let theme = state.theme;

    // Distinct semantic Theme colors for Next (warning), Stage (info), Mode (badge_protected)
    for (needle, expected_fg) in [
        ("cowork", theme.badge_protected),
        ("02_impl", theme.info),
        ("define plan", theme.warning),
    ] {
        let y = screen
            .lines()
            .position(|l| l.contains(needle) && l.contains("•"))
            .unwrap_or_else(|| {
                panic!("missing Current state field containing {needle}:\n{screen}")
            });
        let line = screen.lines().nth(y).unwrap();
        let byte_idx = line.find(needle).unwrap();
        let x = line[..byte_idx].chars().count();
        assert_eq!(
            buf[(x as u16, y as u16)].fg,
            expected_fg,
            "unexpected color for {needle} at ({x},{y}) in line: {line:?}"
        );
    }

    // Comfortable breathing space after headings (`## Current state` followed by blank row)
    // and between handoff entries (`NEWEST_HANDOFF_ENTRY` separated from `OLDER_HANDOFF_ENTRY`).
    let heading_y = screen
        .lines()
        .position(|l| l.contains("## Current state"))
        .expect("heading line");
    let after_heading = screen.lines().nth(heading_y + 1).unwrap();
    let board_x0 = ui.board_body.x as usize;
    assert!(
        after_heading
            .chars()
            .skip(board_x0)
            .all(|c| c.is_whitespace()),
        "expected blank breathing row after heading, got: {after_heading:?}"
    );
    let newest_y = screen
        .lines()
        .position(|l| l.contains("NEWEST_HANDOFF_ENTRY"))
        .expect("newest handoff");
    let older_y = screen
        .lines()
        .position(|l| l.contains("OLDER_HANDOFF_ENTRY"))
        .expect("older handoff");
    assert!(
        older_y >= newest_y + 2,
        "expected breathing space between handoffs: newest={newest_y}, older={older_y}"
    );
}

#[test]
fn board_rail_fold_icon_updates_live_and_spacing_skips_spacers() {
    let tmp = TempRoot::new("rail_fold");
    seed_v5_task(tmp.path(), "fold_task");

    let mut state = new_state(tmp.path(), "fold_task", false, 140, 36);
    state.focus = FocusPane::Rail;
    let rows = state.build_rail_rows();
    // Breathing spacer rows exist between Palette/sections/Closed/Claims.
    assert!(
        rows.iter().any(|r| matches!(r, RailRow::Spacer)),
        "Board rail should include spacer rows for readable vertical spacing"
    );

    // Focus the expanded task row and verify its left fold chevron is `▾` (NOT stuck at `▸`).
    let task_idx = rows
        .iter()
        .position(|r| matches!(r, RailRow::Task { task_id, .. } if task_id == "fold_task"))
        .expect("fold_task row");
    state.rail_cursor = task_idx;
    assert!(state.expanded_tasks.contains("fold_task"));
    let expanded_screen = buf_text(&render_buf(&state, 140, 36));
    let task_line_open = expanded_screen
        .lines()
        .skip(3)
        .find(|l| l.contains("fold_task"))
        .expect("fold_task rendered rail line");
    assert!(
        task_line_open.contains("▾"),
        "focused expanded task must show open chevron ▾, got: {task_line_open:?}"
    );

    // Toggle fold with Enter -> chevron must immediately flip to `▸`.
    state.reduce(key(KeyCode::Enter));
    assert!(!state.expanded_tasks.contains("fold_task"));
    let collapsed_screen = buf_text(&render_buf(&state, 140, 36));
    let task_line_closed = collapsed_screen
        .lines()
        .skip(3)
        .find(|l| l.contains("fold_task"))
        .expect("fold_task collapsed rail line");
    assert!(
        task_line_closed.contains("▸"),
        "focused collapsed task must show closed chevron ▸, got: {task_line_closed:?}"
    );
    assert!(
        !task_line_closed.contains("▾"),
        "collapsed task must not keep open chevron ▾, got: {task_line_closed:?}"
    );

    // Collapsible sections (CLOSED) flip cleanly between ▸ and ▾ without losing chevron.
    let closed_line_before = collapsed_screen
        .lines()
        .find(|l| l.contains("CLOSED"))
        .expect("CLOSED header");
    assert!(
        closed_line_before.contains("▸ CLOSED"),
        "collapsed CLOSED section should show ▸, got: {closed_line_before:?}"
    );
    let closed_idx = state
        .build_rail_rows()
        .iter()
        .position(|r| matches!(r, RailRow::ClosedToggle))
        .expect("closed toggle");
    state.rail_cursor = closed_idx;
    state.reduce(key(KeyCode::Enter));
    assert!(state.show_closed);
    let closed_open_screen = buf_text(&render_buf(&state, 140, 36));
    let closed_line_after = closed_open_screen
        .lines()
        .find(|l| l.contains("CLOSED"))
        .expect("CLOSED header expanded");
    assert!(
        closed_line_after.contains("▾ CLOSED"),
        "expanded CLOSED section should show ▾, got: {closed_line_after:?}"
    );

    // Keyboard Up/Down skips RailRow::Spacer and RailRow::SectionHeader cleanly.
    state.rail_cursor = 0; // SearchBar
    state.reduce(key(KeyCode::Down));
    let landed = state.build_rail_rows()[state.rail_cursor].clone();
    assert!(
        !matches!(landed, RailRow::Spacer | RailRow::SectionHeader(_)),
        "Down from SearchBar must skip Spacer and SectionHeader, landed on: {landed:?}"
    );
}

#[test]
fn multi_task_rail_keeps_stage_badges_header_ratios_and_assets_count() {
    let tmp = TempRoot::new("multi_task_rail");
    let root = tmp.path();
    seed_v5_task(root, "task_a");
    // Add a stage with header-only Progress 3/5 (no v5 slices for stage 04) and a completed stage 05.
    let task_a_stages = root.join(".orbit/tasks/task_a/stages");
    fs::write(
        task_a_stages.join("04_in_progress.md"),
        "# Stage 04\n\n- **Status:** running\n- **Progress:** 3/5 slices\n",
    )
    .unwrap();
    fs::write(
        task_a_stages.join("05_finished.md"),
        "# Stage 05\n\n- **Status:** completed\n- **Progress:** 4/4 slices\n",
    )
    .unwrap();
    // Create a second task `task_b` and select `task_b` while keeping `task_a` + `task_a/stages/` expanded.
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("task_b", "Second task", "planner");
    req.stage = "01_boot".to_string();
    req.workspace = root.to_string_lossy().to_string();
    storage.create_task(req).unwrap();
    let task_b_stages = root.join(".orbit/tasks/task_b/stages");
    fs::create_dir_all(&task_b_stages).unwrap();
    fs::write(task_b_stages.join("01_boot.md"), "# Stage 01\n").unwrap();

    let mut state = new_state(root, "task_b", false, 140, 42);
    state.expanded_tasks.insert("task_a".to_string());
    state.expanded_stages.insert("task_a".to_string());
    state.expanded_tasks.insert("task_b".to_string());
    state.expanded_stages.insert("task_b".to_string());

    let screen = buf_text(&render_buf(&state, 140, 42));
    // Unselected `task_a` STILL renders right-aligned `done` & `3/5` badges and `assets/ (1)` count!
    let s01_line = screen
        .lines()
        .find(|l| l.contains("01_plan"))
        .expect("task_a stage 01");
    assert!(
        s01_line.contains("done"),
        "unselected task_a earlier stage should show done, got: {s01_line:?}"
    );
    let s04_line = screen
        .lines()
        .find(|l| l.contains("04_in_prog"))
        .expect("task_a stage 04");
    assert!(
        s04_line.contains("3/5"),
        "stage header Progress 3/5 should render 3/5, got: {s04_line:?}"
    );
    let s05_line = screen
        .lines()
        .find(|l| l.contains("05_finishe"))
        .expect("task_a stage 05");
    assert!(
        s05_line.contains("done"),
        "stage header Status: completed should render done, got: {s05_line:?}"
    );
    assert!(
        screen.contains("assets/ (1)"),
        "assets/ dir should display item count (1)"
    );
    // Selected `task_b` active stage shows `ready`.
    let b01_line = screen
        .lines()
        .find(|l| l.contains("01_boot.md"))
        .expect("task_b stage 01");
    assert!(
        b01_line.contains("ready"),
        "active stage without slices should show task state ready, got: {b01_line:?}"
    );
}
