use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::v4::read_global_status;
use orbit_tui::app::{AppEvent, AppState, FocusPane, ViewMode};
use orbit_tui::layout::{ScrollbarHit, compute_layout, pane_inner_rect};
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
            "orbit-slice3a4b-{tag}-{}-{seq}-{nanos}",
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

fn write_file(base: &Path, rel: &str, content: &str) {
    let path = base.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, content).expect("write fixture file");
}

fn git_ok(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "user.name=Slice3A4B Fixture",
            "-c",
            "user.email=slice3a4b@example.invalid",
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
}

fn init_git_repo(path: &Path) {
    fs::create_dir_all(path).expect("create repo");
    git_ok(path, &["init", "-q", "--template="]);
    git_ok(path, &["config", "user.email", "slice3a4b@example.invalid"]);
    git_ok(path, &["config", "user.name", "Slice3A4B"]);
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
fn files_small_window_wrap_non_overlap_scrollbar_margin_and_resize_clamp() {
    let fx = Fixture::new("files_wrap");
    fx.init_workspace();
    let ws = fx.root().join("ws");
    let mut content = String::new();
    for i in 0..40 {
        content.push_str(&format!(
            "LINE_{i:02}_START this is a deliberately long code line with tokens alpha beta gamma delta epsilon zeta LINE_{i:02}_END\n"
        ));
    }
    write_file(&ws, "src/long.rs", &content);
    fx.add_task("files_task", ws.to_string_lossy().as_ref(), "ready");

    let mut state = fx.app("files_task", 46, 13);
    assert!(state.reduce(key(KeyCode::Char('3'))).is_empty());
    state.files.open_file("src/long.rs", 0);
    state.files.focus_code = true;
    state.wrap_lines = true;

    let ui = ui_for(&state);
    let code_area = ui.files_code_area.expect("code area");
    let inner = pane_inner_rect(code_area, ui.bordered);
    let buf = render_buf(&state, 46, 13);
    let text = buf_text(&buf);
    // Wrapped code stays inside the code pane; the status bar remains intact.
    assert!(text.contains("LINE_00_START"), "{text}");
    assert!(text.contains("Files"), "{text}");
    assert!(text.lines().last().unwrap().contains("? help"), "{text}");
    assert!(!text.lines().last().unwrap().contains("LINE_"), "{text}");

    // Reserve the rightmost column for the vertical scrollbar when content overflows.
    let hit = ScrollbarHit::from_inner(inner).expect("scrollbar hit");
    for y in inner.y..inner.bottom() {
        let sym = buf[(hit.track.x, y)].symbol();
        assert!(
            matches!(sym, "█" | "│" | "#" | "|" | " "),
            "scrollbar column {y} was overwritten by code text: {sym:?}\n{text}"
        );
    }

    // Scroll far down, resize smaller -> scroll is clamped and rendering stays bounded.
    state.files.code_scroll = 39;
    state.files.code_cursor = 39;
    state.reduce(AppEvent::Resize(46, 8));
    assert!(state.files.code_scroll < 39);
    assert!(state.files.code_scroll <= state.files.open_content.lines().count().saturating_sub(1));
    let ui_small = ui_for(&state);
    let small_inner = pane_inner_rect(
        ui_small.files_code_area.expect("small code area"),
        ui_small.bordered,
    );
    let small_buf = render_buf(&state, 46, 8);
    let small_text = buf_text(&small_buf);
    let small_status = small_text
        .lines()
        .nth(ui_small.status_bar.y as usize)
        .unwrap();
    assert!(
        small_status.contains("orbitd") && small_status.contains("? help"),
        "small-window status bar must keep daemon chip and help hint visible: {small_status:?}"
    );
    for y in small_inner.y..small_inner.bottom() {
        let row: String = (small_inner.x..small_inner.right())
            .map(|x| small_buf[(x, y)].symbol())
            .collect();
        assert!(
            !row.contains("LINE_") || row.contains('│') || row.contains('|'),
            "code row outside gutter: {row:?}"
        );
    }
}

#[test]
fn default_folded_tree_auto_expands_ancestors_and_expand_collapse_all_keys() {
    let fx = Fixture::new("tree_fold");
    fx.init_workspace();
    let ws = fx.root().join("ws");
    write_file(&ws, "alpha/beta/deep.rs", "fn deep() {}\n");
    write_file(&ws, "zeta/file.md", "# Zeta\n");
    write_file(&ws, "root.txt", "root level file\n");
    fx.add_task("tree_task", ws.to_string_lossy().as_ref(), "ready");

    let mut state = fx.app("tree_task", 120, 34);
    assert!(state.reduce(key(KeyCode::Char('3'))).is_empty());
    assert_eq!(state.active_mode, ViewMode::Files);
    assert!(state.files.collapsed_dirs.contains("alpha"));
    assert!(state.files.collapsed_dirs.contains("alpha/beta"));
    assert!(state.files.collapsed_dirs.contains("zeta"));
    assert!(
        state
            .files
            .tree_rows
            .iter()
            .any(|r| r.is_dir && r.path == "alpha")
    );
    assert!(
        !state
            .files
            .tree_rows
            .iter()
            .any(|r| r.path == "alpha/beta/deep.rs")
    );

    // Opening a nested file auto-expands all its ancestor directories and selects it.
    state.files.open_file("alpha/beta/deep.rs", 0);
    assert!(!state.files.collapsed_dirs.contains("alpha"));
    assert!(!state.files.collapsed_dirs.contains("alpha/beta"));
    assert!(state.files.collapsed_dirs.contains("zeta"));
    assert!(
        state
            .files
            .tree_rows
            .iter()
            .any(|r| r.path == "alpha/beta/deep.rs")
    );
    let selected_row = &state.files.tree_rows[state.files.tree_row_cursor];
    assert_eq!(selected_row.path, "alpha/beta/deep.rs");

    // C collapses all folders, E expands all folders (when Files tree focused).
    state.focus = FocusPane::Main;
    state.files.focus_code = false;
    assert!(state.reduce(key(KeyCode::Char('C'))).is_empty());
    assert!(state.files.collapsed_dirs.contains("alpha"));
    assert!(state.files.collapsed_dirs.contains("alpha/beta"));
    assert!(state.files.collapsed_dirs.contains("zeta"));
    assert!(
        !state
            .files
            .tree_rows
            .iter()
            .any(|r| r.path == "alpha/beta/deep.rs")
    );
    assert!(state.reduce(key(KeyCode::Char('E'))).is_empty());
    assert!(state.files.collapsed_dirs.is_empty());
    assert!(
        state
            .files
            .tree_rows
            .iter()
            .any(|r| r.path == "alpha/beta/deep.rs")
    );

    // Keyboard-open a collapsed nested file after C still expands ancestors.
    assert!(state.reduce(key(KeyCode::Char('C'))).is_empty());
    assert!(state.files.collapsed_dirs.contains("alpha/beta"));
    state.files.open_file("alpha/beta/deep.rs", 0);
    assert!(!state.files.collapsed_dirs.contains("alpha"));
    assert!(!state.files.collapsed_dirs.contains("alpha/beta"));
}

#[test]
fn files_markdown_renders_table_and_r_toggles_raw() {
    let fx = Fixture::new("md_render");
    fx.init_workspace();
    let ws = fx.root().join("ws");
    write_file(
        &ws,
        "README.md",
        "# Rendered Title\n\n| Role | State |\n|---|---|\n| Planner | running |\n\n```rust\nfn main() {}\n```\n",
    );
    fx.add_task("md_task", ws.to_string_lossy().as_ref(), "ready");

    let mut state = fx.app("md_task", 120, 34);
    assert!(state.reduce(key(KeyCode::Char('3'))).is_empty());
    state.files.open_file("README.md", 0);
    assert!(!state.files.raw_markdown);
    assert!(state.files.is_rendered_markdown());
    let rendered = render_screen(&state, 120, 34);
    assert!(rendered.contains("md:rendered"), "{rendered}");
    assert!(rendered.contains("[d] Diff"), "{rendered}");
    assert!(rendered.contains("Rendered Title"), "{rendered}");
    assert!(
        rendered.contains("Role") && rendered.contains("Planner"),
        "{rendered}"
    );
    assert!(
        rendered.contains('┌') || rendered.contains('+'),
        "{rendered}"
    );
    assert!(
        rendered.contains("── rust ──") || rendered.contains("-- rust --"),
        "{rendered}"
    );

    // `/` search highlights matches inside rendered Markdown too.
    state.focus = FocusPane::Main;
    assert!(state.reduce(key(KeyCode::Char('/'))).is_empty());
    type_text(&mut state, "Planner");
    assert!(state.reduce(key(KeyCode::Enter)).is_empty());
    let search_buf = render_buf(&state, 120, 34);
    let has_visual = (0..34).any(|y| {
        (0..120).any(|x| {
            let cell = &search_buf[(x, y)];
            cell.bg == state.theme.visual_bg && cell.fg == state.theme.visual_fg
        })
    });
    assert!(
        has_visual,
        "rendered Markdown search match should be highlighted"
    );
    assert!(state.reduce(key(KeyCode::Esc)).is_empty());

    // r switches rendered -> raw with line numbers, then back to rendered.
    assert!(state.reduce(key(KeyCode::Char('r'))).is_empty());
    assert!(state.files.raw_markdown);
    let raw = render_screen(&state, 120, 34);
    assert!(raw.contains("md:raw"), "{raw}");
    assert!(raw.contains("| Role | State |"), "{raw}");
    assert!(raw.contains("   1 │ # Rendered Title"), "{raw}");
    assert!(!state.files.is_rendered_markdown());

    assert!(state.reduce(key(KeyCode::Char('r'))).is_empty());
    assert!(!state.files.raw_markdown);
    let rendered_again = render_screen(&state, 120, 34);
    assert!(rendered_again.contains("md:rendered"), "{rendered_again}");
    assert!(
        rendered_again.contains("Rendered Title"),
        "{rendered_again}"
    );
}

#[test]
fn diff_clickable_multi_layer_bar_switches_all_six_scopes() {
    let fx = Fixture::new("diff_layers");
    fx.init_workspace();
    let repo = fx.root().join("repo");
    init_git_repo(&repo);
    write_file(&repo, "src/app.rs", "fn app() {}\n");
    commit_all(&repo, "baseline");
    write_file(&repo, "src/staged.rs", "fn staged() {}\n");
    git_ok(&repo, &["add", "src/staged.rs"]);
    write_file(&repo, "src/app.rs", "fn app() { let changed = 1; }\n");
    fx.add_task("layers_task", "repo", "running");

    let mut state = fx.app("layers_task", 140, 36);
    assert!(state.reduce(key(KeyCode::Char('4'))).is_empty());
    let ui = ui_for(&state);
    // Unified ShellLayout keeps all 6 clickable diff condition pills right inside Diff's
    // single-line main header so Diff aligns identically with Board/Agents/Files while
    // exposing every diff scope (`Unstaged`, `Staged`, `HEAD`, `Unpushed`, `Branch`, `History`).
    assert!(ui.diff_scope_bar.is_none());
    assert_eq!(ui.diff_scope_tabs.len(), 6);
    let screen = render_screen(&state, 140, 36);
    let header = screen
        .lines()
        .find(|line| line.contains("Unstaged") && line.contains("History"))
        .expect("diff single-line header with all 6 scopes");
    assert!(!header.contains("v layout"), "{header}");
    assert!(!header.contains("g scope"), "{header}");

    // Clicking each of the 6 header pills switches directly to that exact diff scope.
    for expected_scope in [
        DiffScope::Staged,
        DiffScope::Head,
        DiffScope::Unpushed,
        DiffScope::Branch,
        DiffScope::History,
        DiffScope::Unstaged,
    ] {
        let ui_now = ui_for(&state);
        let (rect, _) = ui_now
            .diff_scope_tabs
            .iter()
            .find(|(_, s)| *s == expected_scope)
            .copied()
            .expect("scope pill rect");
        assert!(
            state
                .reduce(click(rect.x + rect.width / 2, rect.y))
                .is_empty()
        );
        assert_eq!(state.diff.scope, expected_scope);
    }

    // Pressing `m` still quick-toggles Working Tree <-> Branch, and `g` cycles all 6 scopes.
    assert!(state.reduce(key(KeyCode::Char('m'))).is_empty());
    assert_eq!(state.diff.scope, DiffScope::Branch);
    let base = state
        .diff
        .branch_base
        .clone()
        .expect("resolved base branch");
    assert!(base == "main" || base == "master", "unexpected base {base}");
    assert_eq!(state.diff.branch_head.as_deref(), Some(base.as_str()));
    assert_eq!(
        state.diff.branch_range_label().as_deref(),
        Some(format!("{base}...{base}").as_str())
    );
    let branch_screen = render_screen(&state, 140, 36);
    assert!(
        branch_screen.contains(&format!("[{base}...{base}]")),
        "Branch diff header must display <base>...<head>: {branch_screen}"
    );
    assert!(state.reduce(key(KeyCode::Char('m'))).is_empty());
    assert_eq!(state.diff.scope, DiffScope::Unstaged);
    assert!(state.diff.branch_range_label().is_none());
    for expected_scope in [
        DiffScope::Staged,
        DiffScope::Head,
        DiffScope::Unpushed,
        DiffScope::Branch,
        DiffScope::History,
    ] {
        assert!(state.reduce(key(KeyCode::Char('g'))).is_empty());
        assert_eq!(state.diff.scope, expected_scope);
    }
    assert_eq!(state.diff.scope, DiffScope::History);

    // Feature branch displays `<base>...feat/branch-badge` in Diff header; detached HEAD falls back to short SHA.
    git_ok(&repo, &["checkout", "-b", "feat/branch-badge"]);
    write_file(&repo, "src/feat.rs", "pub fn feat() -> u32 { 42 }\n");
    commit_all(&repo, "add feat");
    state.diff.scope = DiffScope::Branch;
    state.reload_diff();
    assert_eq!(
        state.diff.branch_range_label().as_deref(),
        Some(format!("{base}...feat/branch-badge").as_str())
    );
    let feat_screen = render_screen(&state, 140, 36);
    assert!(
        feat_screen.contains(&format!("[{base}...feat/branch-badge]")),
        "Feature branch diff header must show [{base}...feat/branch-badge]: {feat_screen}"
    );
    git_ok(&repo, &["checkout", "--detach", "HEAD"]);
    state.reload_diff();
    let detached_head = state
        .diff
        .branch_head
        .clone()
        .expect("detached head short sha");
    assert_ne!(detached_head, "feat/branch-badge");
    assert!(
        detached_head.len() >= 7 && detached_head.chars().all(|c| c.is_ascii_hexdigit()),
        "detached HEAD should resolve to short SHA, got {detached_head}"
    );
    let detached_screen = render_screen(&state, 140, 36);
    assert!(
        detached_screen.contains(&format!("[{base}...{detached_head}]")),
        "Detached HEAD diff header must show [{base}...<sha>]: {detached_screen}"
    );

    // Narrow headers (50-col compact 6-pill header & 24-col single-pill header) keep branch range visible & clickable.
    git_ok(
        &repo,
        &[
            "checkout",
            "-b",
            "feat/very-long-branch-name-for-narrow-header-budget-check",
        ],
    );
    state.diff.scope = DiffScope::Branch;
    state.diff.sidebar_visible = false;
    state.reload_diff();

    // 50-col inner header (54 cols total with 1-col margins + 1-col borders): branch range reserved before path.
    state.terminal_size = (54, 24);
    let ui_50 = ui_for(&state);
    assert_eq!(ui_50.diff_scope_tabs.len(), 6);
    let screen_50 = render_screen(&state, 54, 24);
    assert!(
        screen_50.contains(&format!("[{base}...")) && screen_50.contains("Br"),
        "50-col Diff header must keep branch range visible alongside compact pills: {screen_50}"
    );

    // 24-col inner header (28 cols total): single collapsed badge fits inside header with valid click rect.
    state.terminal_size = (28, 24);
    let ui_24 = ui_for(&state);
    assert_eq!(
        ui_24.diff_scope_tabs.len(),
        1,
        "24-col Diff header must still expose clickable scope pill"
    );
    let (pill_rect, _) = ui_24.diff_scope_tabs[0];
    assert!(
        pill_rect.right() <= ui_24.main_area.right(),
        "pill rect {pill_rect:?} must stay within main_area {:?}",
        ui_24.main_area
    );
    let screen_24 = render_screen(&state, 28, 24);
    assert!(
        screen_24.contains("[m]"),
        "24-col Diff header must render clipped [m] branch badge instead of dropping it: {screen_24}"
    );
}
