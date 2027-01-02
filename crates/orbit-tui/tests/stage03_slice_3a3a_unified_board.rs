use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{
    CreateTaskRequest, DecisionV5Request, HandoffV5Request, JsonlDirStorage, OpenMode, Storage,
    UpsertSliceRequest,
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

mod common;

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
            write_scope: None,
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
            write_scope: None,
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
        .apply_decision(DecisionV5Request {
            task_id: task_id.to_string(),
            actor: "planner/agy-1".to_string(),
            msg: "OLDER_DECISION_ENTRY".to_string(),
            expected_revision: None,
            kind: None,
            evidence: Vec::new(),
            op_id: None,
        })
        .unwrap();
    storage
        .apply_decision(DecisionV5Request {
            task_id: task_id.to_string(),
            actor: "planner/agy-1".to_string(),
            msg: "NEWEST_DECISION_ENTRY".to_string(),
            expected_revision: None,
            kind: None,
            evidence: Vec::new(),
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
            acp_session_id: Some("test-isolated-planner-sid".to_string()),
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
    let _env = common::read_env();
    let tmp = TempRoot::new("topbar_border");
    seed_v5_task(tmp.path(), "modern_task");
    let mut state = new_state(tmp.path(), "modern_task", false, 120, 30);
    state.focus = FocusPane::Main;

    // Unified 1-row top bar with breadcrumb on left and capsule tabs on right.
    let ui = compute_layout(&state, Rect::new(0, 0, 120, 30));
    assert_eq!(ui.top_bar.height, 1);
    let buf = render_buf(&state, 120, 30);
    let text = buf_text(&buf);
    let row0 = text.lines().next().unwrap();
    assert!(row0.contains("orbit"));
    assert!(row0.contains("modern_task"));
    assert!(row0.contains("Board"));
    assert!(row0.contains("Files"));
    assert!(row0.contains("Diff"));
    assert!(!row0.contains("[1 Board]"));

    // Active tab capsule uses `surface_2` bg + `border_focus` fg.
    let mode_rect = ui.mode_pills[0].0;
    assert_eq!(
        buf[(mode_rect.x + 1, mode_rect.y)].bg,
        Theme::obsidian().surface_2
    );
    assert_eq!(
        buf[(mode_rect.x + 1, mode_rect.y)].fg,
        Theme::obsidian().border_focus
    );

    // Default theme is Obsidian with BorderMode::Auto rendering rounded frames.
    assert_eq!(state.theme.kind, ThemeKind::Obsidian);
    assert_eq!(state.border_mode, BorderMode::Auto);
    assert_eq!(buf[(ui.main_area.x, ui.main_area.y)].symbol(), "╭");
    assert_eq!(
        buf[(ui.main_area.x, ui.main_area.y)].fg,
        Theme::obsidian().border_focus
    );

    // Switching to Slate updates surface & focus palette cleanly.
    state.set_theme_kind(ThemeKind::Slate);
    let slate_buf = render_buf(&state, 120, 30);
    assert_eq!(
        slate_buf[(ui.main_area.x, ui.main_area.y)].fg,
        Theme::slate().border_focus
    );
    state.set_theme_kind(ThemeKind::Obsidian);

    // Live `B` toggle switches Auto -> None -> Box -> Auto.
    state.reduce(key(KeyCode::Char('B')));
    assert_eq!(state.border_mode, BorderMode::None);
    let borderless_buf = render_buf(&state, 120, 30);
    assert_eq!(
        borderless_buf[(ui.main_area.x, ui.main_area.y)].symbol(),
        "▎"
    );

    state.reduce(key(KeyCode::Char('B')));
    assert_eq!(state.border_mode, BorderMode::Box);
    state.reduce(key(KeyCode::Char('B')));
    assert_eq!(state.border_mode, BorderMode::Auto);

    // Compact height keeps 1-row top bar cleanly aligned.
    let small_ui = compute_layout(&state, Rect::new(0, 0, 120, 14));
    assert_eq!(small_ui.top_bar.height, 1);
}

#[test]
fn rail_explores_stages_and_assets_and_single_sidebar_hides_rail_in_files_and_diff() {
    let _env = common::read_env();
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
    // Unified ShellLayout keeps 1-cell outer margin (`x == 1`) aligned across Board/Agents/Files/Diff.
    assert_eq!(files_ui.files_tree_area.expect("files tree").x, 1);
    // `Tab` switches focus cleanly between Tree and Code inside Files mode.
    assert!(!state.files.focus_code);
    state.reduce(key(KeyCode::Tab));
    assert!(state.files.focus_code);
    state.reduce(key(KeyCode::Tab));
    assert!(!state.files.focus_code);

    // `4 Diff` hides Board rail and aligns its Changes sidebar + Diff viewer identically to Board/Files.
    state.reduce(key(KeyCode::Char('4')));
    assert_eq!(state.active_mode, ViewMode::Diff);
    let diff_ui = compute_layout(&state, Rect::new(0, 0, 140, 36));
    assert!(diff_ui.rail_area.is_none());
    assert_eq!(
        diff_ui.diff_files_area.expect("diff sidebar").x,
        files_ui.files_tree_area.expect("files tree").x
    );
    assert_eq!(diff_ui.main_area, files_ui.main_area);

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
    let _env = common::read_env();
    let tmp = TempRoot::new("dedupe");
    seed_v5_task(tmp.path(), "dedupe_task");

    let mut state = new_state(tmp.path(), "dedupe_task", false, 160, 48);
    // `state.md` overview: duplicate `## Active slices` stripped from markdown body,
    // both `## Decisions` and `## Handoffs` display newest-first, done slice hidden until `z`,
    // and Board header stays clean (no `protected`, `Top`, or `[main]` clutter).
    let screen = buf_text(&render_buf(&state, 160, 48));
    assert!(screen.contains("Role Seat Roster"));
    assert!(screen.contains("Active Slices (1)"));
    assert!(screen.contains("slice_active_2"));
    assert!(!screen.contains("slice_done_1"));
    assert!(!screen.contains("## Active slices"));
    assert!(!screen.contains("protected"));
    let newest_dec = screen
        .find("NEWEST_DECISION_ENTRY")
        .expect("newest decision visible");
    let older_dec = screen
        .find("OLDER_DECISION_ENTRY")
        .expect("older decision visible");
    assert!(
        newest_dec < older_dec,
        "decisions should display newest-first in TUI Board overview"
    );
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
    let _env = common::read_env();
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
            acp_session_id: Some("test-isolated-planner-sid".to_string()),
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
            acp_session_id: Some("test-isolated-exec-sid".to_string()),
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
        "{\"effect_id\":\"eff_t1\",\"ticket_id\":\"t1\",\"task_id\":\"live_task\",\"target_role\":\"planner\",\"transport\":\"handoff_guard\",\"status\":\"in_flight\",\"attempt\":0,\"detail\":\"test\",\"ts\":\"2026-12-25 12:00\"}\n",
    )
    .unwrap();
    let wake_msg = InboxMessage {
        id: "msg_exec_1".to_string(),
        ts: "2026-12-25 12:00".to_string(),
        task_id: "live_task".to_string(),
        slice_id: None,
        from_actor: "planner/agy-1".to_string(),
        target_role: "executor".to_string(),
        target_seat: None,
        kind: "wake".to_string(),
        summary: "run slice".to_string(),
        board_revision: "rev1".to_string(),
        origin_event_id: None,
        op_id: None,
        force: false,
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
    let last_line = screen.lines().last().unwrap_or("");
    assert!(
        last_line.contains("● orbitd"),
        "expected permanent `● orbitd` in bottom status bar, got: {last_line}"
    );
    assert!(
        last_line.contains("auto-wake 0/6"),
        "expected `auto-wake 0/6` chip next to orbitd in bottom status bar, got: {last_line}"
    );
    assert!(screen.contains("working"));
    assert!(screen.contains("queued"));
    assert!(screen.contains("exited"));

    // Clicking the bottom-bar `auto-wake` chip toggles task execution mode (`M`).
    let ui_running = compute_layout(&state, Rect::new(0, 0, 180, 44));
    let mode_chip = ui_running.status_mode_chip.expect("mode chip rect");
    let toggle_actions = state.reduce(click(mode_chip.x + 1, mode_chip.y));
    assert_eq!(toggle_actions.len(), 1);
    assert!(matches!(toggle_actions[0], AppAction::RunToggleMode(_)));

    // Clicking `● orbitd` while running shows PID toast without stopping the daemon.
    let daemon_chip = ui_running.status_daemon_chip.expect("daemon chip rect");
    let run_actions = state.reduce(click(daemon_chip.x + 1, daemon_chip.y));
    assert!(run_actions.is_empty());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|t| t.text.contains("orbitd running"))
    );

    // 1b. A pending ACP permission card for planner flips planner from Working -> Review
    // even while `effects.jsonl` still marks the ACP wake ticket `in_flight`.
    let perm_card_id = {
        use orbit_core::storage::{OpenCardRequest, Storage};
        use orbit_core::v5::schema::{CardOption, DecisionCardKind};
        let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
        storage
            .open_card(OpenCardRequest {
                task_id: "live_task".to_string(),
                actor: "orbitd".to_string(),
                title: "ACP permission (planner): chained shell command".to_string(),
                prompt:
                    "ACP agent 'planner/agy-1' (role 'planner', session 's1') requests permission"
                        .to_string(),
                kind: DecisionCardKind::Select {
                    options: vec![CardOption {
                        id: "allow".to_string(),
                        label: "Allow once".to_string(),
                        description: None,
                    }],
                    multi: false,
                    recommended: Some("allow".to_string()),
                },
                slice_id: None,
                context_refs: Vec::new(),
                timeout_at: None,
                op_id: None,
            })
            .unwrap()
            .1
            .id
    };
    let _ = state.reduce(AppEvent::TickWatch);
    assert_eq!(
        state.live_runtime.role_activity.get("planner"),
        Some(&RoleActivity::Review),
        "pending ACP permission card must flip in_flight planner from Working to Review"
    );
    assert!(
        !state
            .live_runtime
            .in_flight_roles
            .contains(&"planner".to_string())
    );
    assert!(
        state
            .live_runtime
            .waiting_user_roles
            .contains(&"planner".to_string())
    );
    // ACP permission cards stay in Tab 2 (Live) and do NOT render the Board Pending Decision Cards strip,
    // while Role Seat Roster surfaces a compact `[PERM · 2 Live]` hint on the paused role.
    let perm_board = buf_text(&render_buf(&state, 180, 44));
    assert!(
        !perm_board.contains("Pending Decision Cards"),
        "ACP permission cards should stay in Live, not clutter Board:\n{perm_board}"
    );
    assert!(
        perm_board.contains("[PERM · 2 Agents]"),
        "expected compact `[PERM · 2 Agents]` badge on planner row:\n{perm_board}"
    );
    // Dismissing the pending ACP permission card restores normal activity tracking for step 2.
    {
        use orbit_core::storage::{AnswerCardRequest, Storage};
        use orbit_core::v5::schema::CardStatus;
        let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
        storage
            .answer_card(AnswerCardRequest {
                task_id: "live_task".to_string(),
                card_id: perm_card_id,
                actor: "human".to_string(),
                status: CardStatus::Dismissed,
                value: serde_json::Value::Null,
                note: None,
                op_id: None,
            })
            .unwrap();
    }
    let _ = state.reduce(AppEvent::TickWatch);

    // 2. Daemon stops & effect completes -> TickWatch picks up change immediately
    fs::write(
        root.join(".orbit/daemon/pid.json"),
        format!("{{\"pid\":{dead_pid}}}\n"),
    )
    .unwrap();
    fs::write(
        root.join(".orbit/daemon/effects.jsonl"),
        "{\"effect_id\":\"eff_t1_done\",\"ticket_id\":\"t1\",\"task_id\":\"live_task\",\"target_role\":\"planner\",\"transport\":\"handoff_guard\",\"status\":\"delivered\",\"attempt\":1,\"detail\":\"test\",\"ts\":\"2026-12-25 12:01\"}\n",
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
    let after_last = after_screen.lines().last().unwrap_or("");
    assert!(
        after_last.contains("⚠ orbitd stale"),
        "expected permanent `⚠ orbitd stale` for dead PID in bottom status bar, got: {after_last}"
    );

    // Removing stale pid.json switches the permanent indicator to `⚠ orbitd off`.
    fs::remove_file(root.join(".orbit/daemon/pid.json")).unwrap();
    let _ = state.reduce(AppEvent::TickWatch);
    let off_screen = buf_text(&render_buf(&state, 180, 44));
    let off_last = off_screen.lines().last().unwrap_or("");
    assert!(
        off_last.contains("orbitd off"),
        "expected permanent `orbitd off` when pid.json removed, got: {off_last}"
    );

    // Permanent `orbitd` indicator remains visible across Live, Files, and Diff tabs too.
    for (tab_key, mode) in [
        ('2', ViewMode::Live),
        ('3', ViewMode::Files),
        ('4', ViewMode::Diff),
    ] {
        state.reduce(key(KeyCode::Char(tab_key)));
        assert_eq!(state.active_mode, mode);
        let tab_screen = buf_text(&render_buf(&state, 180, 44));
        let tab_last = tab_screen.lines().last().unwrap_or("");
        assert!(
            tab_last.contains("orbitd off"),
            "expected permanent `orbitd off` in {mode:?} status bar, got: {tab_last}"
        );
    }

    // Clicking `⚠ orbitd off` dispatches AppAction::StartDaemon.
    state.reduce(key(KeyCode::Char('1')));
    assert_eq!(state.active_mode, ViewMode::Board);
    let ui_stopped = compute_layout(&state, Rect::new(0, 0, 180, 44));
    let off_chip = ui_stopped.status_daemon_chip.expect("daemon off chip rect");
    let start_actions = state.reduce(click(off_chip.x + 1, off_chip.y));
    assert_eq!(start_actions, vec![AppAction::StartDaemon]);
}

#[test]
fn startup_daemon_health_check_modal_handles_healthy_stopped_stale_readonly_and_manual() {
    let tmp = TempRoot::new("daemon_health_modal");
    let root = tmp.path();
    let cfg_dir = root.join(".test_global_cfg");
    fs::create_dir_all(&cfg_dir).unwrap();
    // Isolate global settings so test never reads/writes the developer's ~/.config/orbit.
    let _cfg_env = common::EnvGuard::set("ORBIT_CONFIG_DIR", &cfg_dir);

    // 0. Brand-new `orbit init` workspace with 0 tasks -> `v5_active` is false before first task,
    //    yet default wake mode is `auto-wake`, so startup check MUST prompt (never auto-start).
    fs::write(root.join("ORBIT.md"), "# ORBIT — project entry point\n").unwrap();
    fs::create_dir_all(root.join(".orbit/shared")).unwrap();
    fs::create_dir_all(root.join(".orbit/tasks")).unwrap();
    fs::write(
        root.join(".orbit/shared/README.md"),
        orbit_core::bundle::SHARED_TEMPLATE_MD,
    )
    .unwrap();
    fs::write(
        root.join(".orbit/tasks/README.md"),
        orbit_core::bundle::TASKS_INDEX_TEMPLATE_MD,
    )
    .unwrap();
    fs::write(
        root.join(".orbit/WORKFLOW.md"),
        orbit_core::bundle::WORKFLOW_MD,
    )
    .unwrap();
    let empty_status = load_status_auto(root).unwrap();
    let mut empty_state = AppState::new(
        root.to_path_buf(),
        empty_status,
        None,
        false,
        false,
        (140, 34),
    );
    let empty_actions = empty_state.check_startup_daemon_health();
    assert!(
        empty_actions.is_empty(),
        "must never auto-start without prior consent"
    );
    assert!(
        empty_state.modal.is_some(),
        "brand-new 0-task workspace with auto-wake default must open Health Check modal"
    );

    seed_v5_task(root, "ao_task");

    // 1. Stopped daemon + stopped termd with active `auto-wake` task -> opens 4-option Health Check modal.
    let mut state = new_state(root, "ao_task", false, 140, 34);
    assert!(state.check_startup_daemon_health().is_empty());
    assert!(state.modal.is_some());
    let modal_buf = render_buf(&state, 140, 34);
    let modal_screen = buf_text(&modal_buf);
    assert!(
        modal_screen.contains("orbitd & termd Health Check"),
        "{modal_screen}"
    );
    assert!(
        modal_screen.contains("Auto-wake tasks: 1"),
        "{modal_screen}"
    );
    assert!(
        modal_screen.contains("[1] Start orbitd + termd (background)"),
        "{modal_screen}"
    );
    assert!(
        modal_screen.contains("[2] Start orbitd only (background)"),
        "{modal_screen}"
    );
    assert!(
        modal_screen.contains("[3] Always start automatically"),
        "{modal_screen}"
    );
    assert!(
        modal_screen.contains("[4] Don't ask again for this project"),
        "{modal_screen}"
    );
    // Backdrop outside popup must be dimmed for clear foreground/background separation.
    assert!(
        modal_buf[(2, 2)]
            .modifier
            .contains(ratatui::style::Modifier::DIM),
        "expected dimmed modal backdrop outside popup"
    );
    // Rounded border frames modal cleanly over dimmed backdrop.
    assert!(modal_screen.contains('╭'), "{modal_screen}");
    // Pressing Enter on option 1 starts both orbitd + termd and closes the modal.
    let actions = state.reduce(key(KeyCode::Enter));
    assert_eq!(actions, vec![AppAction::StartDaemon, AppAction::StartTermd]);
    assert!(state.modal.is_none());

    // Choosing option [2] starts orbitd only without termd.
    assert!(state.check_startup_daemon_health().is_empty());
    assert!(state.modal.is_some());
    let orbitd_only_actions = state.reduce(key(KeyCode::Char('2')));
    assert_eq!(orbitd_only_actions, vec![AppAction::StartDaemon]);
    assert!(state.modal.is_none());

    // When termd is already running, falls back to clean 3-option orbitd Health Check.
    assert!(
        state
            .check_startup_daemon_health_with_termd(true)
            .is_empty()
    );
    assert!(state.modal.is_some());
    let termd_up_screen = buf_text(&render_buf(&state, 140, 34));
    assert!(
        termd_up_screen.contains("orbitd Health Check"),
        "{termd_up_screen}"
    );
    assert!(
        termd_up_screen.contains("[1] Start orbitd (background)"),
        "{termd_up_screen}"
    );
    let termd_up_actions = state.reduce(key(KeyCode::Enter));
    assert_eq!(termd_up_actions, vec![AppAction::StartDaemon]);
    assert!(state.modal.is_none());

    // Pressing Esc dismisses cleanly without starting or persisting preference.
    assert!(state.check_startup_daemon_health().is_empty());
    assert!(state.modal.is_some());
    let esc_actions = state.reduce(key(KeyCode::Esc));
    assert!(esc_actions.is_empty());
    assert!(state.modal.is_none());

    // 2. `--readonly` mode -> never nags on startup.
    let mut ro_state = new_state(root, "ao_task", false, 140, 34);
    ro_state.readonly = true;
    assert!(ro_state.check_startup_daemon_health().is_empty());
    assert!(ro_state.modal.is_none());

    // 3. Running daemon (without bound native_termd seats) -> healthy, never opens modal even if termd is off.
    fs::create_dir_all(root.join(".orbit/daemon")).unwrap();
    fs::write(
        root.join(".orbit/daemon/pid.json"),
        format!("{{\"pid\":{}}}\n", std::process::id()),
    )
    .unwrap();
    let mut healthy = new_state(root, "ao_task", false, 140, 34);
    assert!(healthy.check_startup_daemon_health().is_empty());
    assert!(healthy.modal.is_none());

    // 3b. Running daemon WITH a bound native_termd seat and stopped termd -> offers 3-option Start orbit-termd modal.
    orbit_core::v5::sessions::bind_role(
        root,
        orbit_core::v5::sessions::BindRoleRequest {
            task_id: "ao_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/termd-1".to_string(),
            transport: orbit_core::v5::sessions::TransportKind::NativeTermd,
            harness: Some("pi".to_string()),
            pid: Some(std::process::id()),
            cwd: Some(root.display().to_string()),
            handle: Some("termd://term_test_1".to_string()),
            host: None,
            acp_session_id: None,
            model: None,
            thinking: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .unwrap();
    let mut termd_needed = new_state(root, "ao_task", false, 140, 34);
    assert!(
        termd_needed
            .check_startup_daemon_health_with_termd(false)
            .is_empty()
    );
    assert!(termd_needed.modal.is_some());
    let termd_only_screen = buf_text(&render_buf(&termd_needed, 140, 34));
    assert!(
        termd_only_screen.contains("[1] Start orbit-termd (background)"),
        "{termd_only_screen}"
    );
    let termd_start_actions = termd_needed.reduce(key(KeyCode::Enter));
    assert_eq!(termd_start_actions, vec![AppAction::StartTermd]);
    assert!(termd_needed.modal.is_none());
    // When termd IS running, no modal opens.
    assert!(
        termd_needed
            .check_startup_daemon_health_with_termd(true)
            .is_empty()
    );
    assert!(termd_needed.modal.is_none());

    // 3c. Running daemon WITH a bound native_termd seat on a `manual`-only task -> MUST NOT prompt or auto-start termd.
    set_task_execution_policy(
        root,
        "ao_task",
        "planner/p1",
        ExecutionMode::Manual,
        None,
        None,
        None,
        false,
        None,
        5.0,
    )
    .unwrap();
    let mut manual_with_native_seat = new_state(root, "ao_task", false, 140, 34);
    assert!(
        manual_with_native_seat
            .check_startup_daemon_health_with_termd(false)
            .is_empty()
    );
    assert!(
        manual_with_native_seat.modal.is_none(),
        "manual-only task with native_termd seat must not prompt for termd when orbitd is running"
    );

    // 3d. Explicit `backends.native_termd.enabled = false` under `transport.default = "auto"` ->
    //     never offers or starts termd (falls back to 3-option orbitd-only modal).
    set_task_execution_policy(
        root,
        "ao_task",
        "planner/p1",
        ExecutionMode::AlwaysOn,
        None,
        None,
        None,
        false,
        None,
        5.0,
    )
    .unwrap();
    let repo_settings_path = root.join(".orbit/settings.json");
    fs::write(
        &repo_settings_path,
        r#"{"schema_version":1,"transport":{"default":"auto","backends":{"native_termd":{"enabled":false}}}}"#,
    )
    .unwrap();
    let mut disabled_termd_up_orbitd = new_state(root, "ao_task", false, 140, 34);
    assert!(
        disabled_termd_up_orbitd
            .check_startup_daemon_health_with_termd(false)
            .is_empty()
    );
    assert!(
        disabled_termd_up_orbitd.modal.is_none(),
        "disabled native_termd must not prompt for termd when orbitd is running"
    );
    fs::remove_file(root.join(".orbit/daemon/pid.json")).unwrap();
    let mut disabled_termd_down_orbitd = new_state(root, "ao_task", false, 140, 34);
    assert!(
        disabled_termd_down_orbitd
            .check_startup_daemon_health_with_termd(false)
            .is_empty()
    );
    assert!(disabled_termd_down_orbitd.modal.is_some());
    let disabled_screen = buf_text(&render_buf(&disabled_termd_down_orbitd, 140, 34));
    assert!(
        disabled_screen.contains("[1] Start orbitd (background)")
            && !disabled_screen.contains("Start orbitd + termd"),
        "disabled native_termd must show 3-option orbitd-only modal: {disabled_screen}"
    );
    assert_eq!(
        disabled_termd_down_orbitd.reduce(key(KeyCode::Enter)),
        vec![AppAction::StartDaemon]
    );
    let _ = fs::remove_file(&repo_settings_path);

    orbit_core::v5::sessions::unbind_role(
        root,
        orbit_core::v5::sessions::UnbindRoleRequest {
            task_id: "ao_task".to_string(),
            role: "executor".to_string(),
            session_id: Some("executor/termd-1".to_string()),
            force: true,
        },
        5.0,
    )
    .unwrap();

    // 4. Pure `manual` repo with cleanly stopped daemon -> never nags.
    set_task_execution_policy(
        root,
        "ao_task",
        "planner/p1",
        ExecutionMode::Manual,
        None,
        None,
        None,
        false,
        None,
        5.0,
    )
    .unwrap();
    let mut manual_clean = new_state(root, "ao_task", false, 140, 34);
    assert!(manual_clean.check_startup_daemon_health().is_empty());
    assert!(manual_clean.modal.is_none());

    // 5. Even on a `manual` repo, a stale dead PID file triggers the Health Check modal.
    let dead_pid = {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let _ = child.wait();
        pid
    };
    fs::write(
        root.join(".orbit/daemon/pid.json"),
        format!("{{\"pid\":{dead_pid}}}\n"),
    )
    .unwrap();
    let mut stale_state = new_state(root, "ao_task", false, 140, 34);
    assert!(stale_state.check_startup_daemon_health().is_empty());
    assert!(stale_state.modal.is_some());
    let stale_screen = buf_text(&render_buf(&stale_state, 140, 34));
    assert!(
        stale_screen.contains(&format!("dead PID {dead_pid}")),
        "{stale_screen}"
    );
    assert!(
        stale_screen
            .lines()
            .last()
            .unwrap_or("")
            .contains("⚠ orbitd stale"),
        "{stale_screen}"
    );

    // 6. Choosing option [3] ("Always start automatically") saves global consent and auto-starts on next launch.
    let auto_actions = stale_state.reduce(key(KeyCode::Char('3')));
    assert_eq!(
        auto_actions,
        vec![AppAction::StartDaemon, AppAction::StartTermd]
    );
    assert!(stale_state.modal.is_none());
    let mut auto_next = new_state(root, "ao_task", false, 140, 34);
    assert_eq!(
        auto_next.check_startup_daemon_health(),
        vec![AppAction::StartDaemon, AppAction::StartTermd]
    );
    assert!(auto_next.modal.is_none());

    // 7. Resetting global auto-start and choosing option [4] ("Don't ask again for this project")
    //    writes per-repo `daemon_prompt: "never"` so future launches stay quiet.
    orbit_core::install::save_global_daemon_auto_start(false).unwrap();
    let mut never_state = new_state(root, "ao_task", false, 140, 34);
    assert!(never_state.check_startup_daemon_health().is_empty());
    assert!(never_state.modal.is_some());
    let opt4_actions = never_state.reduce(key(KeyCode::Char('4')));
    assert!(opt4_actions.is_empty());
    let mut after_never = new_state(root, "ao_task", false, 140, 34);
    assert!(after_never.check_startup_daemon_health().is_empty());
    assert!(after_never.modal.is_none());
}

#[test]
fn board_scroll_clamps_to_max_and_status_bar_chips_are_clickable() {
    let _env = common::read_env();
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
    assert!(top_screen.contains("02_impl.md") && top_screen.contains("e: edit"));
    assert!(!top_screen.contains("· Top ·"));
    assert!(top_screen.contains("Line item 1"));

    // Scroll way past the end -> must clamp to max_scroll (no blank screen!).
    for _ in 0..30 {
        state.reduce(key(KeyCode::PageDown));
    }
    let ui = compute_layout(&state, Rect::new(0, 0, 140, 30));
    let total = state.board_total_lines(ui.board_body.width);
    let expected_max = total.saturating_sub(ui.board_body.height as usize);
    assert_eq!(state.main_scroll as usize, expected_max);
    let bot_screen = buf_text(&render_buf(&state, 140, 30));
    assert!(!bot_screen.contains("· Bot ·"));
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
    assert_eq!(state.theme.kind, ThemeKind::Slate);
}

#[test]
fn board_current_state_semantic_highlights_line_spacing_and_no_doc_tab_bar() {
    let _env = common::read_env();
    let tmp = TempRoot::new("state_highlights");
    seed_v5_task(tmp.path(), "color_task");

    let mut state = new_state(tmp.path(), "color_task", false, 140, 52);
    state.set_theme_kind(ThemeKind::Slate);
    let ui = compute_layout(&state, Rect::new(0, 0, 140, 52));
    // Redundant doc-tab bar is removed.
    assert!(ui.doc_tab_bar.is_none());

    let buf = render_buf(&state, 140, 52);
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
    let board_content_w = ui.board_body.width.saturating_sub(1) as usize;
    assert!(
        after_heading
            .chars()
            .skip(board_x0)
            .take(board_content_w)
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
    let _env = common::read_env();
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
    let _env = common::read_env();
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

#[test]
fn worktree_visibility_in_top_bar_board_header_and_readonly_rail_section() {
    let _env = common::read_env();
    use std::process::Command;

    let tmp = TempRoot::new("tui_worktree_vis");
    let root = tmp.path();

    // Initialize a real Git repo with one linked worktree (`wt_isolated` on `fix/isolated`).
    let run_git = |dir: &Path, args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(root, &["init", "-b", "main"]);
    run_git(root, &["config", "user.email", "test@orbit.local"]);
    run_git(root, &["config", "user.name", "Orbit Test"]);
    fs::write(root.join(".gitignore"), "/.orbit/\n/ORBIT.md\n").unwrap();
    fs::write(root.join("README.md"), "wt tui test\n").unwrap();
    run_git(root, &["add", "."]);
    run_git(root, &["commit", "-m", "baseline"]);

    let wt_dir = root.parent().unwrap().join(format!(
        "{}-wt-iso",
        root.file_name().unwrap().to_string_lossy()
    ));
    run_git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "fix/isolated",
            wt_dir.to_str().unwrap(),
        ],
    );
    let wt_canon = fs::canonicalize(&wt_dir).unwrap();

    // Seed 3 active tasks:
    // - `task_wt` isolated in `wt_isolated` with `write_scope`
    // - `task_m1` and `task_m2` sharing `main` checkout
    // - `task_missing` pointing to a nonexistent explicit workspace
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut r_wt = CreateTaskRequest::simple("task_wt", "Isolated worktree task", "planner");
    r_wt.workspace = wt_canon.to_string_lossy().to_string();
    r_wt.write_scope = "crates/orbit-tui/**".to_string();
    storage.create_task(r_wt).unwrap();

    let mut r_m1 = CreateTaskRequest::simple("task_m1", "Shared main 1", "planner");
    r_m1.workspace = "(current workspace)".to_string();
    storage.create_task(r_m1).unwrap();

    let mut r_m2 = CreateTaskRequest::simple("task_m2", "Shared main 2", "planner");
    r_m2.workspace = "(current workspace)".to_string();
    storage.create_task(r_m2).unwrap();

    let missing_path = root.parent().unwrap().join("does-not-exist-tui-wt");
    let mut r_miss = CreateTaskRequest::simple("task_missing", "Missing ws", "planner");
    r_miss.workspace = missing_path.to_string_lossy().to_string();
    storage.create_task(r_miss).unwrap();

    // 1. Focused on `task_wt` (isolated linked worktree):
    //    - Top Bar stays clean (`task_wt` pill + intact mode tabs; no branch/shared/state/counter clutter)
    //    - Board header shows `fix/isolated` and `scope: crates/orbit-tui/**`
    //    - Left Rail shows `WORKTREES` (2) while `CLAIMS` stays (0) — zero fake claims!
    let mut state = new_state(root, "task_wt", false, 160, 44);
    assert_eq!(
        state.status.claims.len(),
        0,
        "worktrees must NEVER be mirrored into claims"
    );
    let screen_wt = buf_text(&render_buf(&state, 160, 44));
    let top_row_wt = screen_wt.lines().next().unwrap_or("");
    assert!(
        top_row_wt.contains("task_wt"),
        "top bar must show focused task pill: {top_row_wt:?}"
    );
    assert!(
        !top_row_wt.contains("fix/isolated")
            && !top_row_wt.contains("shared")
            && !top_row_wt.contains("ready")
            && !top_row_wt.contains("1/"),
        "top bar must omit redundant branch/shared/state/counter chrome: {top_row_wt:?}"
    );
    assert!(
        top_row_wt.contains("Board") && top_row_wt.contains("Diff"),
        "top bar mode tabs must remain intact and non-overlapping: {top_row_wt:?}"
    );
    assert!(
        screen_wt.contains("fix/isolated") && screen_wt.contains("scope: crates/orbit-tui/**"),
        "board header must surface worktree branch and write_scope: {screen_wt}"
    );
    assert!(
        screen_wt.contains("WORKTREES"),
        "rail must display read-only collapsible WORKTREES section: {screen_wt}"
    );

    // Expanding WORKTREES in Rail renders a 2-level tree:
    //   Level 1: branch row + count (`⚠ main ... 2`, `⎇ fix/isolated ... 1`)
    //   Level 2: indented child rows (`    task_m1`, `    task_m2`, `    task_wt`)
    state.show_worktrees = true;
    let screen_expanded = buf_text(&render_buf(&state, 160, 44));
    assert!(
        screen_expanded.contains("fix/isolated")
            && (screen_expanded.contains("   task_wt"))
            && (screen_expanded.contains("   task_m1"))
            && screen_expanded.contains("    task_m2"),
        "expanded WORKTREES rail must render 2-level indented branch -> task rows: {screen_expanded}"
    );
    // Activating a 2nd-level worktree child task row jumps straight to that task.
    let wt_task_idx = state
        .build_rail_rows()
        .iter()
        .position(|r| matches!(r, orbit_tui::app::RailRow::WorktreeTaskRow { task_id, .. } if task_id == "task_m2"))
        .expect("task_m2 child row under WORKTREES");
    state.focus = FocusPane::Rail;
    state.rail_cursor = wt_task_idx;
    state.reduce(key(KeyCode::Enter));
    assert_eq!(state.selected_task.as_deref(), Some("task_m2"));

    // 2. Focused on `task_m1` (shared `main` checkout with `task_m2`):
    //    - Top Bar and Board header both stay clean (no `shared`, `[main]`, `protected`, or path clutter);
    //      shared ownership lives cleanly in the 2-level WORKTREES rail (`⚠ main` -> `task_m1`, `task_m2`).
    state.select_task("task_m1".to_string());
    let screen_shared = buf_text(&render_buf(&state, 160, 44));
    let top_row_shared = screen_shared.lines().next().unwrap_or("");
    assert!(
        top_row_shared.contains("task_m1")
            && !top_row_shared.contains("shared")
            && top_row_shared.contains("Board"),
        "shared checkout task must keep top bar clean alongside intact mode tabs: {top_row_shared:?}"
    );
    assert!(
        !screen_shared.contains("protected") && !screen_shared.contains("shared (2)"),
        "main-checkout board header must omit protected/[main]/shared clutter: {screen_shared}"
    );

    // 3. Focused on `task_missing` (explicit missing workspace):
    //    - Top Bar still shows red `missing ws` critical alert
    state.select_task("task_missing".to_string());
    let screen_missing = buf_text(&render_buf(&state, 160, 44));
    let top_row_missing = screen_missing.lines().next().unwrap_or("");
    assert!(
        top_row_missing.contains("missing ws"),
        "missing workspace task must show missing ws warning in top bar: {top_row_missing:?}"
    );

    // 4. ASCII mode & narrow 80-col terminal stay strictly ASCII and non-overlapping
    let state_ascii = new_state(root, "task_m1", true, 80, 32);
    let screen_ascii = buf_text(&render_buf(&state_ascii, 80, 32));
    let top_row_ascii = screen_ascii.lines().next().unwrap_or("");
    assert!(
        top_row_ascii.is_ascii(),
        "ASCII mode top bar must contain only ASCII characters: {top_row_ascii:?}"
    );
    assert!(
        top_row_ascii.contains("Board") && top_row_ascii.contains("Diff"),
        "80-col narrow top bar must keep mode tabs intact: {top_row_ascii:?}"
    );

    // Clean up external linked worktree directory
    let _ = fs::remove_dir_all(&wt_dir);
}

#[test]
fn startup_workspace_init_modal_only_opens_for_uninitialized_directories() {
    let tmp = TempRoot::new("workspace_init_modal");
    let cfg_dir = tmp.path().join(".test_global_cfg");
    fs::create_dir_all(&cfg_dir).unwrap();
    // Create a genuinely uninitialized subdirectory (TempRoot::new pre-creates `.orbit/`).
    let uninit = tmp.path().join("fresh_project");
    fs::create_dir_all(&uninit).unwrap();
    let root = uninit.as_path();
    let _cfg_env = common::EnvGuard::set("ORBIT_CONFIG_DIR", &cfg_dir);

    // 1. Uninitialized plain directory -> WorkspaceInit popup opens on interactive !readonly startup.
    let status = load_status_auto(root).unwrap();
    let mut state = AppState::new(
        root.to_path_buf(),
        status.clone(),
        None,
        false,
        false,
        (140, 34),
    );
    assert!(
        state.check_startup_workspace_init(),
        "uninitialized workspace must open WorkspaceInit modal"
    );
    assert!(matches!(
        state.modal,
        Some(orbit_tui::app::ModalState::WorkspaceInit { .. })
    ));
    let screen = buf_text(&render_buf(&state, 140, 34));
    assert!(
        screen.contains("Initialize Orbit Workspace")
            && screen.contains("[1] Initialize Orbit here")
            && screen.contains("[2] Quit without initializing"),
        "WorkspaceInit modal must render both options cleanly: {screen}"
    );

    // Pressing Esc quits cleanly without writing ORBIT.md or .orbit/.
    let esc_actions = state.reduce(key(KeyCode::Esc));
    assert_eq!(esc_actions, vec![AppAction::Quit]);
    assert!(state.should_quit);
    assert!(!root.join("ORBIT.md").exists() && !root.join(".orbit").exists());

    // Clicking outside the WorkspaceInit modal also quits cleanly (never drops into uninitialized board).
    let mut state_outside = AppState::new(
        root.to_path_buf(),
        status.clone(),
        None,
        false,
        false,
        (140, 34),
    );
    assert!(state_outside.check_startup_workspace_init());
    let outside_actions = state_outside.reduce(click(0, 0));
    assert_eq!(outside_actions, vec![AppAction::Quit]);
    assert!(state_outside.should_quit);

    // 2. Pressing Enter dispatches AppAction::InitWorkspace.
    let mut state_confirm = AppState::new(
        root.to_path_buf(),
        status.clone(),
        None,
        false,
        false,
        (140, 34),
    );
    assert!(state_confirm.check_startup_workspace_init());
    let init_actions = state_confirm.reduce(key(KeyCode::Enter));
    assert_eq!(init_actions, vec![AppAction::InitWorkspace]);

    // 3. --readonly never opens WorkspaceInit.
    let mut state_ro = AppState::new(root.to_path_buf(), status, None, true, false, (140, 34));
    assert!(
        !state_ro.check_startup_workspace_init(),
        "--readonly must never open WorkspaceInit modal"
    );
    assert!(state_ro.modal.is_none());

    // 4. After initialization (ORBIT.md / .orbit/ exists): WorkspaceInit MUST NOT pop up,
    //    and MutationDone(init ok) chains into DaemonHealthCheck when orbitd is stopped.
    fs::write(root.join("ORBIT.md"), "# ORBIT — project entry point\n").unwrap();
    fs::create_dir_all(root.join(".orbit/tasks")).unwrap();
    let post_init_actions =
        state_confirm.reduce(AppEvent::MutationDone(orbit_tui::app::MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "init".to_string(),
            message: "Initialized Orbit workspace".to_string(),
        }));
    assert!(post_init_actions.contains(&AppAction::FetchStatus));
    assert!(
        matches!(
            state_confirm.modal,
            Some(orbit_tui::app::ModalState::DaemonHealthCheck { .. })
        ),
        "successful init must chain cleanly into DaemonHealthCheck when orbitd is stopped"
    );

    // Re-opening TUI on the now-initialized workspace must NOT show WorkspaceInit!
    let status_inited = load_status_auto(root).unwrap();
    let mut state_inited = AppState::new(
        root.to_path_buf(),
        status_inited,
        None,
        false,
        false,
        (140, 34),
    );
    assert!(
        !state_inited.check_startup_workspace_init(),
        "already-initialized workspace must NEVER open WorkspaceInit modal"
    );
    assert!(state_inited.modal.is_none());
}

#[test]
fn empty_board_single_key_create_task_modal_slugs_and_dispatches_action() {
    let _env = common::read_env();
    let tmp = TempRoot::new("empty_board_create_task");
    let root = tmp.path();
    fs::write(root.join("ORBIT.md"), "# ORBIT — project entry point\n").unwrap();

    let status = load_status_auto(root).unwrap();
    let mut state = AppState::new(
        root.to_path_buf(),
        status.clone(),
        None,
        false,
        false,
        (140, 34),
    );
    let empty_screen = buf_text(&render_buf(&state, 140, 34));
    assert!(
        empty_screen.contains("No tasks in this workspace yet.")
            && empty_screen.contains("create your first task"),
        "empty board must show 1-key create hint: {empty_screen}"
    );

    // Press `n` -> opens CreateTask modal.
    state.reduce(key(KeyCode::Char('n')));
    assert!(matches!(
        state.modal,
        Some(orbit_tui::app::ModalState::CreateTask { .. })
    ));

    // Type a goal -> auto-slugs task_id.
    for ch in "Fix Login Flow".chars() {
        state.reduce(key(KeyCode::Char(ch)));
    }
    let modal_screen = buf_text(&render_buf(&state, 140, 34));
    assert!(
        modal_screen.contains("New Task") && modal_screen.contains("fix_login_flow"),
        "CreateTask modal must render auto-slugged task ID: {modal_screen}"
    );

    // Tab -> Task ID, Tab -> Mode (toggle to solo), Tab -> Wake (toggle to manual), Enter -> dispatches CreateTask.
    state.reduce(key(KeyCode::Tab));
    state.reduce(key(KeyCode::Tab));
    state.reduce(key(KeyCode::Right)); // solo
    state.reduce(key(KeyCode::Tab));
    state.reduce(key(KeyCode::Right)); // toggle wake
    let actions = state.reduce(key(KeyCode::Enter));
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        AppAction::CreateTask(req) => {
            assert_eq!(req.task_id, "fix_login_flow");
            assert_eq!(req.goal, "Fix Login Flow");
            assert_eq!(req.mode, "solo");
        }
        other => panic!("expected AppAction::CreateTask, got {other:?}"),
    }

    // MutationDone selects the newly created task and triggers FetchStatus.
    let done_actions = state.reduce(AppEvent::MutationDone(orbit_tui::app::MutationOutcome {
        ok: true,
        exit_code: 0,
        label: "create_task:fix_login_flow".to_string(),
        message: "Created task 'fix_login_flow'".to_string(),
    }));
    assert_eq!(done_actions, vec![AppAction::FetchStatus]);
    assert_eq!(state.selected_task.as_deref(), Some("fix_login_flow"));

    // --readonly blocks opening CreateTask modal.
    let mut state_ro = AppState::new(root.to_path_buf(), status, None, true, false, (140, 34));
    state_ro.reduce(key(KeyCode::Char('n')));
    assert!(state_ro.modal.is_none());
}
