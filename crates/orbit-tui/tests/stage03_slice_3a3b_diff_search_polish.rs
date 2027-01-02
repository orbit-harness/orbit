use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::v4::read_global_status;
use orbit_tui::app::{AppEvent, AppState, FocusPane, SearchPane, ViewMode};
use orbit_tui::layout::compute_layout;
use orbit_tui::views;
use orbit_tui::views::diff::DiffScope;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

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
            "orbit-slice3a3b-{tag}-{}-{seq}-{nanos}",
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
        write_file(&self.root, rel, content);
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

fn write_file(base: &Path, relative: &str, content: &str) {
    let path = base.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, content).expect("write fixture file");
}

fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "user.name=Slice3A3B Fixture",
            "-c",
            "user.email=slice3a3b@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init_git_repo(path: &Path) {
    fs::create_dir_all(path).expect("create git repo");
    git_ok(path, &["init", "-q", "--template="]);
    git_ok(path, &["config", "user.email", "slice3a3b@example.invalid"]);
    git_ok(path, &["config", "user.name", "Slice3A3B"]);
    git_ok(path, &["config", "commit.gpgsign", "false"]);
}

fn commit_all(repo: &Path, msg: &str) {
    git_ok(repo, &["add", "-A"]);
    git_ok(repo, &["commit", "-qm", msg]);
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

fn drag(column: u16, row: u16) -> AppEvent {
    AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn release(column: u16, row: u16) -> AppEvent {
    AppEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn type_text(state: &mut AppState, text: &str) {
    for ch in text.chars() {
        assert!(state.reduce(key(KeyCode::Char(ch))).is_empty());
    }
}

fn ui_for(state: &AppState) -> orbit_tui::layout::UiLayout {
    compute_layout(
        state,
        Rect::new(0, 0, state.terminal_size.0, state.terminal_size.1),
    )
}

fn render_buf(state: &AppState, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).expect("test backend");
    term.draw(|f| views::render(state, f)).expect("draw");
    term.backend().buffer().clone()
}

fn buf_text(buf: &ratatui::buffer::Buffer) -> String {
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

fn render_screen(state: &AppState, w: u16, h: u16) -> String {
    buf_text(&render_buf(state, w, h))
}

#[test]
fn diff_panel_side_by_side_filler_controls_and_scope_keys() {
    let fx = Fixture::new("diff_panel");
    fx.init_workspace();
    let repo = fx.root().join("repo");
    init_git_repo(&repo);
    let calc_lines: Vec<String> = (1..=14)
        .map(|i| format!("let value_{i:02} = {i};"))
        .collect();
    write_file(
        &repo,
        "src/calc.rs",
        &format!("{}\n", calc_lines.join("\n")),
    );
    write_file(&repo, "src/gone.rs", "deleted old line\nsecond old line\n");
    commit_all(&repo, "baseline commit");
    // Second commit for History scope.
    write_file(&repo, "src/committed.rs", "pub fn committed() {}\n");
    commit_all(&repo, "second history commit");

    let mut changed = calc_lines.clone();
    changed[1] = "let value_02 = 200;".to_string();
    write_file(&repo, "src/calc.rs", &format!("{}\n", changed.join("\n")));
    fs::remove_file(repo.join("src/gone.rs")).unwrap();
    write_file(&repo, "src/fresh.rs", "fn fresh() {\n    let x = 1;\n}\n");
    fx.add_task("diff_task", "repo", "running");

    let mut state = fx.app("diff_task", 140, 36);
    state.set_theme_kind(orbit_tui::theme::ThemeKind::Slate);
    assert!(state.reduce(key(KeyCode::Char('4'))).is_empty());
    assert_eq!(state.active_mode, ViewMode::Diff);
    assert_eq!(state.diff.scope, DiffScope::Unstaged);
    assert!(
        state.diff.side_by_side,
        "wide terminal defaults side-by-side"
    );
    assert!(state.diff.panel.len() >= 4);
    let stats = &state.diff.changed_files;
    assert!(
        stats
            .iter()
            .any(|s| s.path == "src/calc.rs" && s.status == 'M' && s.deleted >= 1)
    );
    assert!(
        stats
            .iter()
            .any(|s| s.path == "src/gone.rs" && s.status == 'D')
    );
    assert!(
        stats
            .iter()
            .any(|s| s.path == "src/fresh.rs" && s.status == '?')
    );

    let screen = render_screen(&state, 140, 36);
    assert!(screen.contains("Changes ("), "{screen}");
    assert!(screen.contains("All files"), "{screen}");
    assert!(screen.contains("src/calc.rs"), "{screen}");
    assert!(screen.contains("src/gone.rs"), "{screen}");
    assert!(screen.contains("src/fresh.rs"), "{screen}");
    assert!(screen.contains("Old") && screen.contains("New"), "{screen}");
    assert!(
        screen.contains("Unstaged")
            && screen.contains("Staged")
            && screen.contains("HEAD")
            && screen.contains("Unpushed")
            && screen.contains("Branch")
            && screen.contains("History")
            && screen.contains("3 hunks"),
        "{screen}"
    );
    assert!(
        screen.contains('╱'),
        "empty opposing side needs diagonal filler: {screen}"
    );

    // `b` toggles the Changed-Files panel.
    assert!(state.reduce(key(KeyCode::Char('b'))).is_empty());
    assert!(!state.diff.sidebar_visible);
    assert!(ui_for(&state).diff_files_area.is_none());
    assert!(
        compute_layout(&state, Rect::new(0, 0, 140, 36))
            .diff_files_area
            .is_none()
    );
    assert!(state.reduce(key(KeyCode::Char('b'))).is_empty());
    assert!(state.diff.sidebar_visible);
    assert!(ui_for(&state).diff_files_area.is_some());

    // Panel resize via divider drag.
    let ui = ui_for(&state);
    let divider_x = ui.rail_divider_x.expect("diff divider x");
    let old_w = ui.diff_files_area.expect("diff panel").width;
    assert!(
        state
            .reduce(click(divider_x, ui.main_area.y + 4))
            .is_empty()
    );
    assert!(state.rail_divider.dragging());
    assert!(
        state
            .reduce(drag(divider_x + 6, ui.main_area.y + 4))
            .is_empty()
    );
    let new_w = ui_for(&state)
        .diff_files_area
        .expect("diff panel resized")
        .width;
    assert!(new_w > old_w, "{new_w} vs {old_w}");
    assert!(
        state
            .reduce(release(divider_x + 6, ui.main_area.y + 4))
            .is_empty()
    );

    // Panel keyboard Tab + arrows + Enter filters to a file, click All files resets.
    assert!(state.reduce(key(KeyCode::Tab)).is_empty());
    assert!(state.diff.focus_sidebar);
    let calc_idx = state
        .diff
        .panel
        .iter()
        .position(|e| e.file_path.as_deref() == Some("src/calc.rs"))
        .expect("calc panel entry");
    state.diff.panel_cursor = calc_idx;
    assert!(state.reduce(key(KeyCode::Enter)).is_empty());
    assert_eq!(state.diff.selected_file.as_deref(), Some("src/calc.rs"));
    assert!(state.diff.rows.iter().all(|r| r.file_path == "src/calc.rs"));
    let ui = ui_for(&state);
    let panel_inner =
        orbit_tui::layout::sidebar_body_rect(ui.diff_files_area.expect("panel"), ui.bordered);
    let all_start = state
        .diff
        .effective_panel_scroll(panel_inner.height as usize);
    let all_y = panel_inner.y + (0usize.saturating_sub(all_start) as u16);
    assert!(state.reduce(click(panel_inner.x + 2, all_y)).is_empty());
    assert_eq!(state.diff.selected_file, None);
    assert!(state.diff.rows.len() > 1);

    // `o` opens current diff file/line in Files.
    let target_cursor = state
        .diff
        .rows
        .iter()
        .position(|r| r.file_path == "src/calc.rs" && r.new_line.is_some())
        .expect("calc diff row");
    state.diff.cursor = target_cursor;
    let expected_line = state.diff.rows[target_cursor]
        .new_line
        .or(state.diff.rows[target_cursor].old_line)
        .unwrap()
        - 1;
    assert!(state.reduce(key(KeyCode::Char('o'))).is_empty());
    assert_eq!(state.active_mode, ViewMode::Files);
    assert_eq!(state.files.open_rel_path.as_deref(), Some("src/calc.rs"));
    assert_eq!(state.files.code_cursor, expected_line);
    assert!(state.files.focus_code);

    // Back to Diff -> v Unified; z full context; w wrap toggle.
    assert!(state.reduce(key(KeyCode::Char('4'))).is_empty());
    let base_rows = state.diff.rows.len();
    assert!(state.reduce(key(KeyCode::Char('v'))).is_empty());
    assert!(!state.diff.side_by_side);
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|t| t.text.contains("Unified"))
    );
    assert!(state.reduce(key(KeyCode::Char('z'))).is_empty());
    assert!(state.diff.full_context);
    assert!(state.diff.rows.len() >= base_rows);
    let before_wrap = state.diff.wrap_lines;
    assert!(state.reduce(key(KeyCode::Char('w'))).is_empty());
    assert_ne!(state.diff.wrap_lines, before_wrap);
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|t| t.text.contains("Diff wrap: off"))
    );

    // g cycles extended scopes; H jumps straight to History with commits panel.
    assert!(state.reduce(key(KeyCode::Char('g'))).is_empty());
    assert_eq!(state.diff.scope, DiffScope::Staged);
    assert!(state.reduce(key(KeyCode::Char('H'))).is_empty());
    assert_eq!(state.diff.scope, DiffScope::History);
    assert!(!state.diff.commits.is_empty());
    assert!(state.diff.selected_commit.is_some());
    let history_screen = render_screen(&state, 140, 36);
    assert!(
        history_screen.contains("History") && history_screen.contains("Commits ("),
        "{history_screen}"
    );
    assert!(
        history_screen.contains("secondary") || history_screen.contains("second"),
        "{history_screen}"
    );
    let first_sha = state.diff.selected_commit.clone().unwrap();
    let second_commit = state
        .diff
        .panel
        .iter()
        .position(|e| e.commit.as_deref().is_some_and(|sha| sha != first_sha))
        .expect("second history commit");
    state.diff.panel_cursor = second_commit;
    assert!(state.reduce(key(KeyCode::Enter)).is_empty());
    assert_ne!(
        state.diff.selected_commit.as_deref(),
        Some(first_sha.as_str())
    );

    // Narrow terminal auto-selects Unified on entering Diff.
    let mut narrow = fx.app("diff_task", 70, 32);
    assert!(narrow.reduce(key(KeyCode::Char('4'))).is_empty());
    assert!(!narrow.diff.side_by_side);
    assert_eq!(narrow.diff.scope, DiffScope::Unstaged);
}

#[test]
fn files_git_badges_and_binary_large_file_guard() {
    let fx = Fixture::new("files_guard");
    fx.init_workspace();
    let repo = fx.root().join("repo");
    init_git_repo(&repo);
    write_file(&repo, "src/modified.rs", "fn a() {}\n");
    write_file(&repo, "src/removed.rs", "fn gone() {}\n");
    commit_all(&repo, "baseline");
    write_file(&repo, "src/modified.rs", "fn a() { let b = 1; }\n");
    fs::remove_file(repo.join("src/removed.rs")).unwrap();
    write_file(&repo, "src/added.rs", "fn added() {}\n");
    git_ok(&repo, &["add", "src/added.rs"]);
    write_file(&repo, "src/untracked.rs", "fn untracked() {}\n");

    // Binary + large guard files.
    fs::create_dir_all(repo.join("assets")).unwrap();
    fs::write(repo.join("assets/blob.bin"), [0u8, 1, 2, 3, 4, 0, 5]).unwrap();
    fs::write(
        repo.join("assets/huge.txt"),
        "x".repeat(2 * 1024 * 1024 + 10),
    )
    .unwrap();
    fx.add_task("files_task", "repo", "ready");

    let mut state = fx.app("files_task", 130, 34);
    assert!(state.reduce(key(KeyCode::Char('3'))).is_empty());
    assert_eq!(state.files.git_status.get("src/modified.rs"), Some(&'M'));
    assert_eq!(state.files.git_status.get("src/added.rs"), Some(&'A'));
    assert_eq!(state.files.git_status.get("src/removed.rs"), Some(&'D'));
    assert_eq!(state.files.git_status.get("src/untracked.rs"), Some(&'?'));
    assert!(state.reduce(key(KeyCode::Char('E'))).is_empty());
    let screen = render_screen(&state, 130, 34);
    assert!(screen.contains("modified.rs"), "{screen}");
    assert!(
        screen.contains(" M"),
        "expected M badge in files tree: {screen}"
    );
    assert!(
        screen.contains(" ?"),
        "expected ? badge in files tree: {screen}"
    );

    state.files.open_file("assets/blob.bin", 0);
    assert!(state.files.open_content.contains("Binary file ("));
    assert!(
        state
            .files
            .open_content
            .contains("press e to open externally")
    );
    let binary_screen = render_screen(&state, 130, 34);
    assert!(binary_screen.contains("Binary file ("), "{binary_screen}");
    assert!(
        binary_screen.contains("press e to open externally"),
        "{binary_screen}"
    );

    state.files.open_file("assets/huge.txt", 0);
    assert!(state.files.open_content.contains("Large file ("));
    assert!(
        state
            .files
            .open_content
            .contains("press e to open externally")
    );
    let huge_screen = render_screen(&state, 130, 34);
    assert!(huge_screen.contains("Large file ("), "{huge_screen}");
}

#[test]
fn in_pane_search_board_files_diff_logs_and_log_tinting() {
    let fx = Fixture::new("search");
    fx.init_workspace();
    // Board doc with 3 searchable lines spread through a long board.
    let mut board = String::from(
        "# Task: search_task\n\n## Current state\n\n- State: ready\n- Workspace: ws\n\n",
    );
    for i in 0..40 {
        if i == 8 || i == 20 || i == 32 {
            board.push_str(&format!("- line {i:02} NEEDLE_BOARD marker\n"));
        } else {
            board.push_str(&format!("- filler line {i:02}\n"));
        }
    }
    board.push_str("\n## Handoffs\n- 2026-12-24 10:00 planner/a — created\n\n## Decisions\n");
    fx.write(".orbit/tasks/search_task/state.md", &board);

    let ws = fx.root().join("ws");
    init_git_repo(&ws);
    write_file(
        &ws,
        "src/main.rs",
        "fn first() { /* NEEDLE_FILE */ }\nlet plain = 1;\nfn second() { /* NEEDLE_FILE */ }\n",
    );
    commit_all(&ws, "baseline");
    write_file(
        &ws,
        "src/main.rs",
        "fn first() { /* NEEDLE_FILE */ }\nlet plain = 1;\nfn second() { /* NEEDLE_FILE */ }\nfn third() { /* NEEDLE_DIFF */ }\n",
    );
    let log = "INFO start\nERROR boom\nWARN caution\nPASS done\nok ready\nplain NEEDLE_LOG\nanother NEEDLE_LOG\n";
    fx.write(".orbit/tasks/search_task/runs/r1/test.log", log);

    let mut state = fx.app("search_task", 110, 26);
    state.set_theme_kind(orbit_tui::theme::ThemeKind::Slate);
    state.focus = FocusPane::Main;

    // Board `/` search + highlight + n/N wrapping + Esc clear.
    assert!(state.reduce(key(KeyCode::Char('/'))).is_empty());
    assert!(state.search.open);
    assert_eq!(state.search.pane, Some(SearchPane::Board));
    type_text(&mut state, "NEEDLE_BOARD");
    assert!(state.reduce(key(KeyCode::Enter)).is_empty());
    assert!(state.search.confirmed);
    assert_eq!(state.search.matches.len(), 3);
    assert!(state.main_scroll > 0);
    let board_buf = render_buf(&state, 110, 26);
    let board_screen = buf_text(&board_buf);
    assert!(board_screen.contains("/NEEDLE_BOARD"), "{board_screen}");
    assert!(board_screen.contains("1/3"), "{board_screen}");
    let has_highlight = (0..26).any(|y| {
        (0..110).any(|x| {
            let cell = &board_buf[(x, y)];
            cell.symbol() == "N"
                && cell.bg == state.theme.visual_bg
                && cell.fg == state.theme.visual_fg
        })
    });
    assert!(has_highlight, "board search match should be highlighted");
    let first_scroll = state.main_scroll;
    assert!(state.reduce(key(KeyCode::Char('n'))).is_empty());
    assert_eq!(state.search.match_idx, 1);
    assert_ne!(state.main_scroll, first_scroll);
    assert!(state.reduce(key(KeyCode::Char('n'))).is_empty());
    assert_eq!(state.search.match_idx, 2);
    assert!(state.reduce(key(KeyCode::Char('n'))).is_empty());
    assert_eq!(state.search.match_idx, 0);
    assert!(state.reduce(key(KeyCode::Char('N'))).is_empty());
    assert_eq!(state.search.match_idx, 2);
    assert!(state.reduce(key(KeyCode::Esc)).is_empty());
    assert!(!state.search.open);

    // Files code search + n/N.
    assert!(state.reduce(key(KeyCode::Char('3'))).is_empty());
    state.files.open_file("src/main.rs", 0);
    state.files.focus_code = true;
    assert!(state.reduce(key(KeyCode::Char('/'))).is_empty());
    assert_eq!(state.search.pane, Some(SearchPane::Files));
    type_text(&mut state, "NEEDLE_FILE");
    assert!(state.reduce(key(KeyCode::Enter)).is_empty());
    assert_eq!(state.search.matches.len(), 2);
    assert_eq!(state.files.code_cursor, 0);
    assert!(state.reduce(key(KeyCode::Char('n'))).is_empty());
    assert_eq!(state.files.code_cursor, 2);
    assert!(state.reduce(key(KeyCode::Char('N'))).is_empty());
    assert_eq!(state.files.code_cursor, 0);
    assert!(render_screen(&state, 110, 26).contains("/NEEDLE_FILE"));
    assert!(state.reduce(key(KeyCode::Esc)).is_empty());

    // Diff search + n/N.
    assert!(state.reduce(key(KeyCode::Char('4'))).is_empty());
    assert!(state.reduce(key(KeyCode::Char('/'))).is_empty());
    assert_eq!(state.search.pane, Some(SearchPane::Diff));
    type_text(&mut state, "NEEDLE_DIFF");
    assert!(state.reduce(key(KeyCode::Enter)).is_empty());
    assert_eq!(state.search.matches.len(), 1);
    let matched_row = state.search.matches[0];
    assert_eq!(state.diff.cursor, matched_row);
    assert!(render_screen(&state, 110, 26).contains("/NEEDLE_DIFF"));
    assert!(state.reduce(key(KeyCode::Esc)).is_empty());

    // Logs search + log-level tinting.
    state.focus = FocusPane::Main;
    assert!(state.reduce(key(KeyCode::Char('l'))).is_empty());
    assert!(state.logs.visible);
    state.focus = FocusPane::Logs;
    assert!(state.reduce(key(KeyCode::Char('/'))).is_empty());
    assert_eq!(state.search.pane, Some(SearchPane::Logs));
    type_text(&mut state, "NEEDLE_LOG");
    assert!(state.reduce(key(KeyCode::Enter)).is_empty());
    assert_eq!(state.search.matches.len(), 2);
    assert!(!state.logs.follow);
    let log_first = state.logs.scroll;
    assert!(state.reduce(key(KeyCode::Char('n'))).is_empty());
    assert_ne!(state.logs.scroll, log_first);
    assert!(render_screen(&state, 110, 26).contains("/NEEDLE_LOG"));
    assert!(state.reduce(key(KeyCode::Esc)).is_empty());

    // Log tinting colors from Theme (no hardcoded colors).
    state.logs.scroll = 0;
    state.logs.follow = false;
    let log_buf = render_buf(&state, 110, 26);
    let log_text = buf_text(&log_buf);
    for (needle, expected) in [
        ("ERROR boom", state.theme.error),
        ("WARN caution", state.theme.warning),
        ("PASS done", state.theme.success),
    ] {
        let y = log_text
            .lines()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("missing log line {needle}: {log_text}"));
        let x = log_text
            .lines()
            .nth(y)
            .unwrap()
            .find(needle.split_whitespace().next().unwrap())
            .unwrap();
        let cell = &log_buf[(x as u16, y as u16)];
        assert_eq!(
            cell.fg, expected,
            "unexpected tint for {needle} at ({x},{y}): cell={cell:?}"
        );
    }
}
