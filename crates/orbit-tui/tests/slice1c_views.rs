use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::model::GlobalStatus;
use orbit_core::v4::read_global_status;
use orbit_tui::app::{AppAction, AppEvent, AppState, FocusPane, ModalState, ViewMode};
use orbit_tui::highlight;
use orbit_tui::views;
use orbit_tui::views::diff::DiffScope;
use orbit_tui::views::files::{fuzzy_filter_files, grep_workspace};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn shared_board() -> &'static str {
    "# Shared coordination\n\n\
     <!-- orbit:claims:start -->\n\
     | Claim | Task | Session | Resources | Since | Job |\n\
     |---|---|---|---|---|---|\n\
     <!-- orbit:claims:end -->\n"
}

fn simple_board(task: &str, workspace: &str, state: &str) -> String {
    format!(
        "# Task: {task}\n\n\
         ## Current state\n\n\
         - Goal: {task} goal\n\
         - Mode: cowork\n\
         - State: {state}\n\
         - Stage: single_stage\n\
         - Planner: planner/a\n\
         - Executors: executor/b\n\
         - Reviewer: (optional)\n\
         - Next: executor/b — work on {task}\n\
         - Workspace: {workspace}\n\
         - Blocked by / Unblock:\n\n\
         ## Handoffs\n\
         - 2026-12-24 10:00 planner/a — created {task}\n\n\
         ## Decisions\n"
    )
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
            "user.name=Slice1C Fixture",
            "-c",
            "user.email=slice1c@example.invalid",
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
    fs::create_dir_all(path).expect("create git repo dir");
    git_ok(path, &["init", "-q", "--template="]);
}

fn commit_all(repo: &Path, message: &str) {
    git_ok(repo, &["add", "-A"]);
    git_ok(repo, &["commit", "-qm", message]);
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
            "orbit-slice1c-{tag}-{}-{seq}-{nanos}",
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
        write_file(&self.root, relative, content);
    }

    fn init_workspace(&self) {
        self.write(
            "ORBIT.md",
            "# ORBIT\n\n## Active task index\n\n| Added | Task ID | Purpose | State board |\n|---|---|---|---|\n",
        );
        self.write(".orbit/shared/README.md", shared_board());
        self.write(".orbit/tasks/README.md", "# Task workspaces\n");
    }

    fn add_task(&self, task: &str, workspace: &str, state: &str) {
        self.write(
            &format!(".orbit/tasks/{task}/state.md"),
            &simple_board(task, workspace, state),
        );
    }

    fn status(&self) -> GlobalStatus {
        read_global_status(&self.root, true, false).expect("read fixture status")
    }

    fn app(&self, initial_task: &str, readonly: bool, width: u16, height: u16) -> AppState {
        AppState::new(
            self.root.clone(),
            self.status(),
            Some(initial_task.to_string()),
            readonly,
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

fn open_file_via_tree(state: &mut AppState, rel: &str) {
    assert_eq!(state.active_mode, ViewMode::Files);
    assert_eq!(state.focus, FocusPane::Main);
    let idx = state
        .files
        .entries
        .iter()
        .position(|entry| entry == rel)
        .unwrap_or_else(|| {
            panic!(
                "file {rel} not in workspace entries: {:?}",
                state.files.entries
            )
        });
    state.files.tree_cursor = idx;
    assert!(press(state, KeyCode::Enter).is_empty());
    assert_eq!(state.files.open_rel_path.as_deref(), Some(rel));
    assert!(state.files.focus_code);
}

fn assert_has_run_handoff(actions: &[AppAction]) -> &orbit_core::v4::HandoffRequest {
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    match &actions[0] {
        AppAction::RunHandoff(req) => req,
        other => panic!("expected RunHandoff, got {other:?}"),
    }
}

fn handoff_msg_lines(state: &AppState) -> Vec<String> {
    match &state.modal {
        Some(ModalState::Handoff { msg, .. }) => msg.lines.clone(),
        other => panic!("expected Handoff modal, got {other:?}"),
    }
}

fn find_diff_row(state: &AppState, file: &str, line: usize) -> usize {
    state
        .diff
        .rows
        .iter()
        .position(|row| row.file_path == file && row.new_line == Some(line))
        .unwrap_or_else(|| panic!("diff row {file}:{line} not found"))
}

#[test]
fn scenario_01_view2_files_tree_code_viewer_and_editor_guard() {
    let fx = Fixture::new("files");
    fx.init_workspace();
    let code_ws = fx.root().join("code_ws");
    init_git_repo(&code_ws);
    write_file(&code_ws, ".gitignore", "ignored.txt\ntarget/\n");
    write_file(
        &code_ws,
        "src/main.rs",
        "fn main() {\n    let message = \"hello\";\n    println!(\"{message}\");\n}\n",
    );
    write_file(&code_ws, "ignored.txt", "must not be listed\n");
    write_file(&code_ws, "target/hidden.rs", "fn hidden() {}\n");
    fx.add_task("files_task", "code_ws", "ready");

    let mut state = fx.app("files_task", false, 140, 40);
    assert!(press(&mut state, KeyCode::Char('3')).is_empty());
    assert_eq!(state.active_mode, ViewMode::Files);
    assert_eq!(state.focus, FocusPane::Main);
    assert!(state.files.entries.iter().any(|e| e == "src/main.rs"));
    assert!(state.files.entries.iter().any(|e| e == ".gitignore"));
    assert!(!state.files.entries.iter().any(|e| e == "ignored.txt"));
    assert!(!state.files.entries.iter().any(|e| e.starts_with("target/")));
    assert!(
        state.files.collapsed_dirs.contains("src"),
        "directories start folded on initial load"
    );
    assert!(
        !state
            .files
            .tree_rows
            .iter()
            .any(|r| r.path == "src/main.rs"),
        "folded tree hides nested files until expanded"
    );

    open_file_via_tree(&mut state, "src/main.rs");
    assert!(
        !state.files.collapsed_dirs.contains("src"),
        "opening a nested file expands its ancestor folders"
    );
    assert!(
        state
            .files
            .tree_rows
            .iter()
            .any(|r| r.path == "src/main.rs"),
        "opened nested file becomes visible in tree"
    );
    let screen = render_screen(&state, 140, 40);
    assert!(screen.contains("Files ("));
    assert!(screen.contains("src/main.rs"));
    assert!(screen.contains("   1 │ fn main() {"));
    assert!(screen.contains("   2 │     let message = \"hello\";"));

    let expected_path = fs::canonicalize(&code_ws)
        .expect("canonical code workspace")
        .join("src/main.rs");
    let actions = press(&mut state, KeyCode::Char('e'));
    assert_eq!(actions.len(), 1);
    match &actions[0] {
        AppAction::OpenExternalEditor(path) => assert_eq!(path, &expected_path),
        other => panic!("expected OpenExternalEditor, got {other:?}"),
    }

    let mut readonly = fx.app("files_task", true, 140, 40);
    assert!(press(&mut readonly, KeyCode::Char('3')).is_empty());
    open_file_via_tree(&mut readonly, "src/main.rs");
    let actions = press(&mut readonly, KeyCode::Char('e'));
    assert!(actions.is_empty(), "readonly must refuse $EDITOR");
    let toast = readonly.toast.as_ref().expect("readonly toast");
    assert!(toast.text.contains("readonly"));
    assert!(render_screen(&readonly, 140, 40).contains("READONLY"));
}

#[test]
fn scenario_02_fuzzy_file_finder_opens_ranked_match() {
    let fx = Fixture::new("fuzzy");
    fx.init_workspace();
    let code_ws = fx.root().join("code_ws");
    write_file(
        &code_ws,
        "src/main.rs",
        "fn main() {\n    println!(\"fuzzy target\");\n}\n",
    );
    write_file(&code_ws, "src/lib.rs", "pub fn helper() {}\n");
    write_file(&code_ws, "README.md", "# Fixture\n");
    write_file(&code_ws, "docs/guide.md", "# Guide\n");
    fx.add_task("fuzzy_task", "code_ws", "ready");

    let mut state = fx.app("fuzzy_task", false, 140, 40);
    assert!(press(&mut state, KeyCode::Char('f')).is_empty());
    assert!(matches!(state.modal, Some(ModalState::FuzzyFiles { .. })));
    type_text(&mut state, "mnrs");
    let matches = fuzzy_filter_files(&state.files.entries, "mnrs");
    assert_eq!(matches.first().map(String::as_str), Some("src/main.rs"));
    let modal_screen = render_screen(&state, 140, 40);
    assert!(modal_screen.contains("Fuzzy Find Files"));
    assert!(modal_screen.contains("f> mnrs"));
    assert!(modal_screen.contains("src/main.rs"));

    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(state.modal.is_none());
    assert_eq!(state.active_mode, ViewMode::Files);
    assert_eq!(state.files.open_rel_path.as_deref(), Some("src/main.rs"));
    assert!(state.files.focus_code);
    let opened = render_screen(&state, 140, 40);
    assert!(opened.contains("src/main.rs"));
    assert!(opened.contains("fuzzy target"));
}

fn run_live_grep_case(fx: &Fixture, task: &str, expected_file: &str, expected_line: usize) {
    let mut state = fx.app(task, false, 140, 40);
    assert!(press(&mut state, KeyCode::Char('F')).is_empty());
    assert!(matches!(
        state.modal,
        Some(ModalState::LiveGrep {
            executed: false,
            ..
        })
    ));
    type_text(&mut state, "NEEDLE_TOKEN");
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    let modal_screen = render_screen(&state, 140, 40);
    assert!(modal_screen.contains("Live Grep"));
    assert!(modal_screen.contains("grep> NEEDLE_TOKEN"));
    assert!(modal_screen.contains(&format!("{expected_file}:{expected_line}: ")));
    assert!(modal_screen.contains("NEEDLE_TOKEN"));
    match &state.modal {
        Some(ModalState::LiveGrep { hits, executed, .. }) => {
            assert!(*executed);
            assert!(!hits.is_empty());
            assert_eq!(hits[0].rel_path, expected_file);
            assert_eq!(hits[0].line_num, expected_line);
            assert!(hits[0].snippet.contains("NEEDLE_TOKEN"));
        }
        other => panic!("expected executed LiveGrep modal, got {other:?}"),
    }

    assert!(press(&mut state, KeyCode::Enter).is_empty());
    assert!(state.modal.is_none());
    assert_eq!(state.active_mode, ViewMode::Files);
    assert_eq!(state.files.open_rel_path.as_deref(), Some(expected_file));
    assert_eq!(state.files.code_cursor, expected_line - 1);
    assert!(state.files.focus_code);
    let opened = render_screen(&state, 140, 40);
    assert!(opened.contains("NEEDLE_TOKEN"));
    assert!(opened.contains(&format!("{expected_line:>4} │")));
}

#[test]
fn scenario_03_live_grep_git_and_non_git_workspaces() {
    let fx = Fixture::new("grep");
    fx.init_workspace();

    let git_ws = fx.root().join("git_ws");
    init_git_repo(&git_ws);
    write_file(
        &git_ws,
        "src/main.rs",
        "fn main() {\n    let marker = 1;\n    println!(\"NEEDLE_TOKEN\");\n}\n",
    );
    commit_all(&git_ws, "grep fixture");

    let non_git_ws = fx.root().join("non_git_ws");
    write_file(
        &non_git_ws,
        "notes.txt",
        "line one\ncontains NEEDLE_TOKEN here\nline three\n",
    );

    fx.add_task("git_task", "git_ws", "ready");
    fx.add_task("nongit_task", "non_git_ws", "ready");

    let git_hits = grep_workspace(&git_ws, "NEEDLE_TOKEN");
    assert_eq!(git_hits.len(), 1);
    assert_eq!(git_hits[0].rel_path, "src/main.rs");
    assert_eq!(git_hits[0].line_num, 3);
    let non_git_hits = grep_workspace(&non_git_ws, "NEEDLE_TOKEN");
    assert_eq!(non_git_hits.len(), 1);
    assert_eq!(non_git_hits[0].rel_path, "notes.txt");
    assert_eq!(non_git_hits[0].line_num, 2);

    run_live_grep_case(&fx, "git_task", "src/main.rs", 3);
    run_live_grep_case(&fx, "nongit_task", "notes.txt", 2);
}

#[test]
fn scenario_04_git_diff_layout_scopes_and_hunks() {
    let fx = Fixture::new("diff");
    fx.init_workspace();
    let repo = fx.root().join("diff_repo");
    init_git_repo(&repo);
    let initial_calc: Vec<String> = (1..=20)
        .map(|i| format!("let value_{i:02} = {i};"))
        .collect();
    write_file(
        &repo,
        "src/calc.rs",
        &format!("{}\n", initial_calc.join("\n")),
    );
    write_file(&repo, "src/other.rs", "line one\nstaged old\nline three\n");
    commit_all(&repo, "baseline");

    let mut unstaged_calc = initial_calc;
    unstaged_calc[1] = "let value_02 = 200;".to_string();
    unstaged_calc[15] = "let value_16 = 1600;".to_string();
    write_file(
        &repo,
        "src/calc.rs",
        &format!("{}\n", unstaged_calc.join("\n")),
    );
    write_file(&repo, "src/other.rs", "line one\nstaged new\nline three\n");
    git_ok(&repo, &["add", "src/other.rs"]);
    fx.add_task("diff_task", "diff_repo", "running");

    let mut state = fx.app("diff_task", false, 140, 40);
    assert!(press(&mut state, KeyCode::Char('4')).is_empty());
    assert_eq!(state.active_mode, ViewMode::Diff);
    assert_eq!(state.diff.scope, DiffScope::Unstaged);
    assert_eq!(state.diff.hunk_indices.len(), 2);
    assert!(
        state.diff.side_by_side,
        "wide terminals default to Side-by-Side diff"
    );

    let side_by_side = render_screen(&state, 140, 40);
    assert!(
        side_by_side.contains("2 hunks")
            && side_by_side.contains("Unstaged")
            && side_by_side.contains("Branch")
    );
    assert!(side_by_side.contains("Old"));
    assert!(side_by_side.contains("New"));
    assert!(side_by_side.contains("value_02"));
    assert!(side_by_side.contains("value_16"));
    assert!(
        side_by_side
            .lines()
            .any(|line| line.contains("let value_02 = 2;") && line.contains("let value_02 = 200;")),
        "side-by-side should display old and new cells on one row"
    );

    assert!(press(&mut state, KeyCode::Char('v')).is_empty());
    assert!(!state.diff.side_by_side);
    let unified_again = render_screen(&state, 140, 40);
    assert!(
        unified_again.contains("2 hunks")
            && unified_again.contains("Unstaged")
            && unified_again.contains("History")
    );
    assert!(!unified_again.contains("│ Old") && !unified_again.contains("│ New"));
    assert!(unified_again.contains("=== src/calc.rs ==="));
    assert!(unified_again.contains("@@"));
    assert!(unified_again.contains("value_02"));
    assert!(unified_again.contains("value_16"));
    assert!(unified_again.lines().all(|line| {
        !(line.contains("let value_02 = 2;") && line.contains("let value_02 = 200;"))
    }));

    let hunks = state.diff.hunk_indices.clone();
    assert!(hunks.len() >= 2);
    assert!(hunks[1] >= hunks[0] + 3);
    state.diff.cursor = 0;
    state.diff.scroll = 0;
    assert!(press(&mut state, KeyCode::Char(']')).is_empty());
    assert_eq!(state.diff.cursor, hunks[0]);
    assert_eq!(state.diff.scroll, hunks[0].saturating_sub(2));
    assert_eq!(state.pending_bracket, Some(']'));
    assert!(press(&mut state, KeyCode::Char('c')).is_empty());
    assert_eq!(state.diff.cursor, hunks[0], "]c must not double-jump");
    assert!(state.pending_bracket.is_none());
    assert!(!state.show_closed);

    assert!(press(&mut state, KeyCode::Char(']')).is_empty());
    assert_eq!(state.diff.cursor, hunks[1]);
    assert_eq!(state.diff.scroll, hunks[1].saturating_sub(2));
    assert!(
        state.diff.scroll > 0,
        "hunk jump should scroll the viewport"
    );
    assert!(press(&mut state, KeyCode::Char('c')).is_empty());
    assert_eq!(state.diff.cursor, hunks[1]);
    assert!(!state.show_closed);

    assert!(press(&mut state, KeyCode::Char('[')).is_empty());
    assert_eq!(state.diff.cursor, hunks[0]);
    assert_eq!(state.diff.scroll, hunks[0].saturating_sub(2));
    assert_eq!(state.pending_bracket, Some('['));
    assert!(press(&mut state, KeyCode::Char('c')).is_empty());
    assert_eq!(state.diff.cursor, hunks[0]);
    assert!(state.pending_bracket.is_none());
    assert!(!state.show_closed);

    assert_eq!(state.diff.scope, DiffScope::Unstaged);
    assert!(unified_again.contains("=== src/calc.rs ==="));
    assert!(!unified_again.contains("=== src/other.rs ==="));
    assert!(press(&mut state, KeyCode::Char('g')).is_empty());
    assert_eq!(state.diff.scope, DiffScope::Staged);
    let staged = render_screen(&state, 140, 40);
    assert!(staged.contains("1 hunks") && staged.contains("Staged"));
    assert!(staged.contains("=== src/other.rs ==="));
    assert!(!staged.contains("=== src/calc.rs ==="));
    assert!(staged.contains("staged new"));
    assert!(press(&mut state, KeyCode::Char('g')).is_empty());
    assert_eq!(state.diff.scope, DiffScope::Head);
    let head = render_screen(&state, 140, 40);
    assert!(head.contains("3 hunks") && head.contains("HEAD"));
    assert!(head.contains("=== src/calc.rs ==="));
    assert!(head.contains("=== src/other.rs ==="));
    assert!(press(&mut state, KeyCode::Char('g')).is_empty());
    assert_eq!(state.diff.scope, DiffScope::Unpushed);
    let unpushed = render_screen(&state, 140, 40);
    assert!(unpushed.contains("Unpushed"));
    assert!(press(&mut state, KeyCode::Char('g')).is_empty());
    assert_eq!(state.diff.scope, DiffScope::Branch);
    let branch = render_screen(&state, 140, 40);
    assert!(branch.contains("Branch"));
    assert!(press(&mut state, KeyCode::Char('g')).is_empty());
    assert_eq!(state.diff.scope, DiffScope::History);
    let history = render_screen(&state, 140, 40);
    assert!(history.contains("History"));
    assert!(!state.diff.commits.is_empty());
    assert!(state.diff.selected_commit.is_some());
    assert!(press(&mut state, KeyCode::Char('g')).is_empty());
    assert_eq!(state.diff.scope, DiffScope::Unstaged);
    let back_to_unstaged = render_screen(&state, 140, 40);
    assert!(back_to_unstaged.contains("Unstaged"));
    assert!(back_to_unstaged.contains("=== src/calc.rs ==="));
}

#[test]
fn scenario_05_visual_quote_to_handoff_in_files_and_diff() {
    let fx = Fixture::new("quote");
    fx.init_workspace();
    let code_ws = fx.root().join("code_ws");
    write_file(
        &code_ws,
        "src/main.rs",
        "fn main() {\n    let one = 1;\n    let two = 2;\n    let three = 3;\n    println!(\"{}\", one + two + three);\n}\n",
    );
    fx.add_task("quote_task", "code_ws", "ready");

    let mut state = fx.app("quote_task", false, 140, 40);
    let expected_rev = state
        .selected_task_summary()
        .expect("selected task")
        .board_revision
        .clone();
    assert!(press(&mut state, KeyCode::Char('3')).is_empty());
    open_file_via_tree(&mut state, "src/main.rs");
    assert!(press(&mut state, KeyCode::Char('j')).is_empty());
    assert_eq!(state.files.code_cursor, 1);
    assert!(press(&mut state, KeyCode::Char('V')).is_empty());
    assert_eq!(state.files.visual_anchor, Some(1));
    assert!(press(&mut state, KeyCode::Char('j')).is_empty());
    assert!(press(&mut state, KeyCode::Char('j')).is_empty());
    assert_eq!(state.files.code_cursor, 3);
    assert!(press(&mut state, KeyCode::Char('h')).is_empty());
    assert!(state.files.visual_anchor.is_none());
    match &state.modal {
        Some(ModalState::Handoff {
            task,
            expected_rev: rev,
            ..
        }) => {
            assert_eq!(task, "quote_task");
            assert_eq!(rev, &expected_rev);
        }
        other => panic!("expected Handoff modal, got {other:?}"),
    }
    assert_eq!(
        handoff_msg_lines(&state),
        vec!["src/main.rs:L2-L4 — ".to_string()]
    );
    let modal_screen = render_screen(&state, 140, 40);
    assert!(modal_screen.contains("Handoff: quote_task"));
    assert!(modal_screen.contains("src/main.rs:L2-L4 —"));
    type_text(&mut state, "check this");
    let actions = press_ctrl(&mut state, 's');
    let req = assert_has_run_handoff(&actions);
    assert_eq!(req.task, "quote_task");
    assert_eq!(req.msg, "src/main.rs:L2-L4 — check this");
    assert_eq!(req.expected.as_deref(), Some(expected_rev.as_str()));

    let mut single = fx.app("quote_task", false, 140, 40);
    assert!(press(&mut single, KeyCode::Char('3')).is_empty());
    open_file_via_tree(&mut single, "src/main.rs");
    assert!(press(&mut single, KeyCode::Char('j')).is_empty());
    assert!(press(&mut single, KeyCode::Char('V')).is_empty());
    assert!(press(&mut single, KeyCode::Char('h')).is_empty());
    assert_eq!(
        handoff_msg_lines(&single),
        vec!["src/main.rs:L2 — ".to_string()]
    );

    let repo = fx.root().join("quote_repo");
    init_git_repo(&repo);
    write_file(
        &repo,
        "src/lib.rs",
        "pub fn alpha() {}\npub fn beta() {}\npub fn gamma() {}\n",
    );
    commit_all(&repo, "quote diff baseline");
    write_file(
        &repo,
        "src/lib.rs",
        "pub fn alpha() {}\npub fn beta_changed() {}\npub fn gamma() {}\n",
    );
    fx.add_task("diff_quote_task", "quote_repo", "ready");

    let mut diff_state = fx.app("diff_quote_task", false, 140, 40);
    assert!(press(&mut diff_state, KeyCode::Char('4')).is_empty());
    let line2 = find_diff_row(&diff_state, "src/lib.rs", 2);
    diff_state.diff.cursor = line2;
    assert!(press(&mut diff_state, KeyCode::Char('V')).is_empty());
    assert_eq!(diff_state.diff.visual_anchor, Some(line2));
    assert!(press(&mut diff_state, KeyCode::Char('h')).is_empty());
    assert_eq!(
        handoff_msg_lines(&diff_state),
        vec!["src/lib.rs:L2 — ".to_string()]
    );
    assert!(press(&mut diff_state, KeyCode::Esc).is_empty());
    assert!(diff_state.modal.is_none());

    let line1 = find_diff_row(&diff_state, "src/lib.rs", 1);
    diff_state.diff.cursor = line1;
    assert!(press(&mut diff_state, KeyCode::Char('V')).is_empty());
    assert!(press(&mut diff_state, KeyCode::Char('j')).is_empty());
    assert!(press(&mut diff_state, KeyCode::Char('h')).is_empty());
    assert_eq!(
        handoff_msg_lines(&diff_state),
        vec!["src/lib.rs:L1-L2 — ".to_string()]
    );
}

#[test]
fn scenario_06_lazy_syntect_non_blocking_and_sync_highlighting() {
    assert!(
        !highlight::is_ready(),
        "lazy highlight assets must start cold in a fresh test process"
    );
    let fx = Fixture::new("highlight");
    fx.init_workspace();
    fx.add_task("hl_task", "(current workspace)", "ready");
    let state = fx.app("hl_task", false, 140, 40);
    let board_screen = render_screen(&state, 140, 40);
    assert!(board_screen.contains("hl_task"));
    assert!(
        !highlight::is_ready(),
        "AppState::new + first Board frame must not initialize syntect"
    );

    let samples = [
        ("src/main.rs", "fn main() {\n    let answer = 42;\n}\n"),
        (
            "script.py",
            "def greet(name):\n    return f\"hello {name}\"\n",
        ),
        ("README.md", "# Title\n\nSome **bold** and `code`.\n"),
    ];
    for (path_hint, content) in samples {
        let lines = highlight::highlight_lines_sync(path_hint, content);
        assert_eq!(
            lines.len(),
            content.lines().count(),
            "line count mismatch for {path_hint}"
        );
        for (line, expected) in lines.iter().zip(content.lines()) {
            let text: String = line
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            assert_eq!(text, expected, "highlight text mismatch for {path_hint}");
            if !expected.is_empty() {
                assert!(
                    !line.spans.is_empty(),
                    "missing spans for non-empty line in {path_hint}"
                );
            }
        }
        let span_count: usize = lines.iter().map(|line| line.spans.len()).sum();
        assert!(
            span_count > lines.len(),
            "expected syntax tokenization spans for {path_hint}, got {span_count} spans across {} lines",
            lines.len()
        );
        let colored = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.style.fg.is_some())
            .count();
        assert!(
            colored > 0,
            "expected styled foreground spans for {path_hint}"
        );
    }
    assert!(highlight::is_ready());
    let ready_lines = highlight::highlight_lines_if_ready("src/main.rs", "fn main() {}\n");
    assert_eq!(ready_lines.len(), 1);
    let ready_text: String = ready_lines[0]
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    assert_eq!(ready_text, "fn main() {}");
}
