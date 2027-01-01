use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, UnbindRoleRequest, bind_role, unbind_role,
};
use orbit_tui::app::{AppAction, AppEvent, AppState, FocusPane};
use orbit_tui::graphics::{GraphicsConfig, GraphicsProtocol, detect_protocol_from_env};
use orbit_tui::symbols::should_use_ascii;
use orbit_tui::theme::{Theme, ThemeKind};
use orbit_tui::v5_adapter::load_status_auto;
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "orbit-stage03a-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp root");
        let path = fs::canonicalize(&path).expect("canonical temp root");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn render_buffer(state: &AppState, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test backend");
    terminal
        .draw(|frame| views::render(state, frame))
        .expect("draw");
    terminal.backend().buffer().clone()
}

fn buffer_to_text(buf: &ratatui::buffer::Buffer) -> String {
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

fn sample_v5_state(root: &Path, ascii: bool) -> AppState {
    fs::create_dir_all(root.join(".orbit/tasks")).unwrap();
    fs::write(
        root.join(".orbit/settings.json"),
        "{\"schema_version\":5,\"storage\":{\"backend\":\"jsonl_dir\"}}\n",
    )
    .unwrap();
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("demo_task", "Polish TUI", "planner");
    req.stage = "03_tui".to_string();
    req.workspace = root.to_string_lossy().to_string();
    storage.create_task(req).unwrap();
    let status = load_status_auto(root).unwrap();
    AppState::new(
        root.to_path_buf(),
        status,
        Some("demo_task".to_string()),
        false,
        ascii,
        (120, 32),
    )
}

#[test]
fn static_audit_no_hardcoded_colors_in_views_or_markdown() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let views_dir = manifest_dir.join("src/views");
    let mut files = Vec::new();
    for entry in fs::read_dir(&views_dir).expect("read src/views") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    let md_rs = manifest_dir.join("src/markdown.rs");
    if md_rs.is_file() {
        files.push(md_rs);
    }
    assert!(!files.is_empty());

    for path in files {
        let src = fs::read_to_string(&path).expect("read view source");
        for (idx, line) in src.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            assert!(
                !trimmed.contains("Color::"),
                "hardcoded Color:: found in {}:{} -> {trimmed}",
                path.display(),
                idx + 1
            );
        }
    }
}

#[test]
fn theme_dark_light_terminal_cycle_and_focus_colors() {
    let tmp = TempRoot::new("theme");
    let mut state = sample_v5_state(tmp.path(), false);
    state.focus = FocusPane::Main;

    // Default theme is Obsidian (曜石青绿) with 3-tier surfaces & rounded border_focus on focused pane.
    assert_eq!(state.theme.kind, ThemeKind::Obsidian);
    let obs_buf = render_buffer(&state, 120, 32);
    let ui = orbit_tui::layout::compute_layout(&state, ratatui::layout::Rect::new(0, 0, 120, 32));
    assert_eq!(obs_buf[(60, 0)].bg, Theme::obsidian().surface_bar);
    assert_eq!(obs_buf[(60, 31)].bg, Theme::obsidian().surface_bar);
    assert_eq!(obs_buf[(ui.main_area.x, ui.main_area.y)].symbol(), "╭");
    assert_eq!(
        obs_buf[(ui.main_area.x, ui.main_area.y)].fg,
        Theme::obsidian().border_focus
    );
    let rail = ui.rail_area.expect("rail");
    assert_eq!(
        obs_buf[(rail.x, rail.y)].fg,
        Theme::obsidian().border_subtle
    );

    // Press T -> Slate theme (深蓝灰, 3-step elevation)
    state.reduce(key(KeyCode::Char('T')));
    assert_eq!(state.theme.kind, ThemeKind::Slate);
    let slate_buf = render_buffer(&state, 120, 32);
    assert_eq!(slate_buf[(60, 0)].bg, Theme::slate().surface_bar);
    assert_eq!(
        slate_buf[(ui.main_area.x, ui.main_area.y)].fg,
        Theme::slate().border_focus
    );
    assert_ne!(slate_buf[(60, 0)].bg, obs_buf[(60, 0)].bg);

    // Press T -> Light theme (浅色)
    state.reduce(key(KeyCode::Char('T')));
    assert_eq!(state.theme.kind, ThemeKind::Light);
    let light_buf = render_buffer(&state, 120, 32);
    assert_eq!(light_buf[(60, 0)].bg, Theme::light().surface_bar);
    assert_eq!(light_buf[(60, 31)].bg, Theme::light().surface_bar);
    assert_eq!(
        light_buf[(ui.main_area.x, ui.main_area.y)].fg,
        Theme::light().border_focus
    );
    assert_ne!(light_buf[(60, 0)].bg, slate_buf[(60, 0)].bg);

    // Press T -> Terminal transparent theme
    state.reduce(key(KeyCode::Char('T')));
    assert_eq!(state.theme.kind, ThemeKind::Terminal);
    let term_buf = render_buffer(&state, 120, 32);
    assert_eq!(term_buf[(60, 0)].bg, Theme::terminal().surface_bar);
    assert_eq!(
        term_buf[(ui.main_area.x, ui.main_area.y)].fg,
        Theme::terminal().border_focus
    );

    // Press T -> back to Obsidian default
    state.reduce(key(KeyCode::Char('T')));
    assert_eq!(state.theme.kind, ThemeKind::Obsidian);
}

#[test]
fn ascii_mode_uses_ascii_borders_and_disables_graphics() {
    let tmp = TempRoot::new("ascii");
    let state = sample_v5_state(tmp.path(), true);
    let text = buffer_to_text(&render_buffer(&state, 120, 32));
    assert!(text.contains("+--"));
    assert!(!text.contains('╭'));
    assert!(!text.contains('╰'));
    assert!(!text.contains('│'));
    assert!(!text.contains('●'));

    // Non-UTF-8 detection + graphics hard-off in ASCII
    assert!(should_use_ascii(false, None, None, Some("C"), None, None));
    assert_eq!(
        detect_protocol_from_env(
            GraphicsConfig { enabled: true },
            true,
            Some("1"),
            None,
            Some("xterm-kitty"),
            None,
            false
        ),
        GraphicsProtocol::None
    );
}

#[test]
fn split_status_bar_and_mouse_capture_toggle() {
    let tmp = TempRoot::new("status");
    let mut state = sample_v5_state(tmp.path(), false);
    state.focus = FocusPane::Main;

    let before = buffer_to_text(&render_buffer(&state, 130, 30));
    let last_line = before.lines().last().unwrap();
    // Bottom bar keeps daemon/mode controls + shortcuts cleanly without redundant `Board` / `CAS OK`.
    assert!(last_line.contains("orbitd"));
    assert!(!last_line.contains("Board"));
    assert!(!last_line.contains("CAS OK"));
    assert!(last_line.contains("q quit"));
    assert!(last_line.contains("m mouse:on"));
    assert!(last_line.contains("? help"));

    // Non-OK CAS badges (e.g. READONLY) still surface clearly in the bottom bar.
    state.cas_badge = orbit_tui::app::CasBadge::ReadOnly;
    let ro_screen = buffer_to_text(&render_buffer(&state, 130, 30));
    assert!(ro_screen.lines().last().unwrap().contains("READONLY"));
    state.cas_badge = orbit_tui::app::CasBadge::Ok;

    let actions = state.reduce(key(KeyCode::Char('m')));
    assert_eq!(actions, vec![AppAction::SetMouseCapture(false)]);
    assert!(!state.mouse_capture);
    // Clear toast so full right-side hints display
    state.toast = None;
    let after = buffer_to_text(&render_buffer(&state, 130, 30));
    let after_last = after.lines().last().unwrap();
    assert!(after_last.contains("m mouse:off"));
}

#[test]
fn v5_bind_and_unbind_executor_syncs_state_md_executors_field() {
    let tmp = TempRoot::new("exec_sync");
    let root = tmp.path();
    fs::create_dir_all(root.join(".orbit/tasks")).unwrap();
    fs::write(
        root.join(".orbit/settings.json"),
        "{\"schema_version\":5,\"storage\":{\"backend\":\"jsonl_dir\"}}\n",
    )
    .unwrap();

    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req =
        CreateTaskRequest::simple("exec_sync_task", "Verify executor projection", "planner");
    req.stage = "01_init".to_string();
    req.workspace = root.to_string_lossy().to_string();
    storage.create_task(req).unwrap();

    bind_role(
        root,
        BindRoleRequest {
            task_id: "exec_sync_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-1".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::TmuxPane,
            handle: Some("%3".to_string()),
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

    let state_md = fs::read_to_string(root.join(".orbit/tasks/exec_sync_task/state.md")).unwrap();
    assert!(
        state_md.contains("- Executors: executor/pi-1"),
        "expected bound executor in state.md, got:\n{state_md}"
    );

    unbind_role(
        root,
        UnbindRoleRequest {
            task_id: "exec_sync_task".to_string(),
            role: "executor".to_string(),
            session_id: Some("executor/pi-1".to_string()),
            force: true,
        },
        2.0,
    )
    .unwrap();

    let state_md_after =
        fs::read_to_string(root.join(".orbit/tasks/exec_sync_task/state.md")).unwrap();
    assert!(
        state_md_after.contains("- Executors: (unassigned)"),
        "expected unbound executor to revert to (unassigned), got:\n{state_md_after}"
    );
}
