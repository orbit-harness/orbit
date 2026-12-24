#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{Local, Timelike};
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_BYTES: usize = 2 * 1024 * 1024;
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn repo_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root is two levels above crate manifest")
            .to_path_buf()
    })
    .as_path()
}

fn coord_script() -> PathBuf {
    repo_root().join("orbit/tools/coord.py")
}

fn cargo_executable() -> PathBuf {
    if let Some(cargo) = std::env::var_os("CARGO") {
        let path = PathBuf::from(cargo);
        if path.is_file() {
            return path;
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidate = Path::new(&home).join(".cargo/bin/cargo");
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("cargo")
}

fn cargo_target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                path
            } else {
                repo_root().join(path)
            }
        }
        None => repo_root().join("target"),
    }
}

fn orbit_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let target_dir = cargo_target_dir();
        let release = !cfg!(debug_assertions);
        let profile = if release { "release" } else { "debug" };
        let candidate = target_dir
            .join(profile)
            .join(format!("orbit{}", std::env::consts::EXE_SUFFIX));
        if candidate.is_file() {
            return candidate;
        }
        let mut build = Command::new(cargo_executable());
        build
            .arg("build")
            .arg("--manifest-path")
            .arg(repo_root().join("Cargo.toml"))
            .arg("-p")
            .arg("orbit-cli")
            .arg("--bin")
            .arg("orbit")
            .env("CARGO_TARGET_DIR", &target_dir);
        if release {
            build.arg("--release");
        }
        let status = build.status().expect("invoke cargo build for orbit binary");
        assert!(
            status.success(),
            "cargo build -p orbit-cli --bin orbit failed"
        );
        assert!(
            candidate.is_file(),
            "orbit binary missing after build at {}",
            candidate.display()
        );
        candidate
    })
    .as_path()
}

fn write_file(base: &Path, relative: &str, content: &str) {
    let path = base.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent directory");
    }
    fs::write(path, content).expect("write fixture file");
}

fn write_bytes(base: &Path, relative: &str, content: &[u8]) {
    let path = base.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent directory");
    }
    fs::write(path, content).expect("write fixture bytes");
}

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

fn basic_board(task: &str) -> String {
    format!(
        "# Task: {task}\n\n\
         ## Current state\n\n\
         - Goal: {task} goal\n\
         - Mode: cowork\n\
         - State: ready\n\
         - Stage: single_stage\n\
         - Planner: planner/a\n\
         - Executors: executor/b\n\
         - Reviewer: (optional)\n\
         - Next: executor/b — implement {task}\n\
         - Workspace: (current workspace)\n\
         - Blocked by / Unblock:\n\n\
         ## Handoffs\n\
         - 2026-12-24 10:00 planner/a — created {task}\n\n\
         ## Decisions\n\
         - 2026-12-24 10:01 planner/a — initial decision\n"
    )
}

fn board_with_stage(task: &str, stage: &str) -> String {
    format!(
        "# Task: {task}\n\n\
         ## Current state\n\n\
         - Goal: {task} goal\n\
         - Mode: cowork\n\
         - State: ready\n\
         - Stage: {stage}\n\
         - Planner: planner/a\n\
         - Executors: executor/b\n\
         - Reviewer: (optional)\n\
         - Next: executor/b — implement {task}\n\
         - Workspace: (current workspace)\n\
         - Blocked by / Unblock:\n\n\
         ## Handoffs\n\
         - 2026-12-24 10:00 planner/a — created {task}\n\n\
         ## Decisions\n"
    )
}

fn install_standard_workspace(base: &Path) {
    write_file(
        base,
        "ORBIT.md",
        "# ORBIT\n\n## Active task index\n\n| Added | Task ID | Purpose | State board |\n|---|---|---|---|\n",
    );
    write_file(base, ".orbit/shared/README.md", &shared_board(&[]));
    write_file(base, ".orbit/tasks/README.md", "# Task workspaces\n");
}

fn add_task_at(base: &Path, task: &str, board: &str) {
    write_file(base, &format!(".orbit/tasks/{task}/state.md"), board);
}

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "orbit-v4-parity-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create temp workspace");
        let root = fs::canonicalize(&root).expect("canonical temp workspace");
        Self { root }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn write(&self, relative: &str, content: &str) {
        write_file(&self.root, relative, content);
    }

    fn write_bytes(&self, relative: &str, content: &[u8]) {
        write_bytes(&self.root, relative, content);
    }

    fn add_task(&self, task: &str, board: &str) {
        add_task_at(&self.root, task, board);
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn configure_environment(cmd: &mut Command) {
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    cmd.env("ORBIT_COORD_SCRIPT", coord_script());
    cmd.env_remove("ORBIT_TARGET_ROOT");
    cmd.env_remove("ORBIT_REPO_DIR");
}

fn run_coord(root: Option<&Path>, cwd: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = Command::new("python3");
    cmd.arg(coord_script());
    if let Some(root) = root {
        cmd.arg("--root").arg(root);
    }
    cmd.args(args);
    configure_environment(&mut cmd);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.output().expect("run coord.py")
}

fn run_orbit(root: Option<&Path>, cwd: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = Command::new(orbit_bin());
    if let Some(root) = root {
        cmd.arg("--root").arg(root);
    }
    cmd.args(args);
    configure_environment(&mut cmd);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.output().expect("run orbit")
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn assert_same_stdout(py: &Output, rs: &Output, json: bool, context: &str) {
    assert_eq!(
        py.status.code(),
        Some(0),
        "{context}: coord.py failed: {}",
        stderr_text(py)
    );
    assert_eq!(
        rs.status.code(),
        Some(0),
        "{context}: orbit failed: {}",
        stderr_text(rs)
    );
    if json {
        let py_json: Value = serde_json::from_slice(&py.stdout).unwrap_or_else(|err| {
            panic!(
                "{context}: invalid coord.py JSON ({err}): {}",
                stdout_text(py)
            )
        });
        let rs_json: Value = serde_json::from_slice(&rs.stdout).unwrap_or_else(|err| {
            panic!("{context}: invalid orbit JSON ({err}): {}", stdout_text(rs))
        });
        assert_eq!(rs_json, py_json, "{context}: JSON mismatch");
    } else {
        assert_eq!(stdout_text(rs), stdout_text(py), "{context}: text mismatch");
    }
}

fn assert_status_parity(root: Option<&Path>, cwd: Option<&Path>, args: &[&str], json: bool) {
    let py = run_coord(root, cwd, args);
    let rs = run_orbit(root, cwd, args);
    let context = format!("args={args:?} root={root:?} cwd={cwd:?}");
    assert_same_stdout(&py, &rs, json, &context);
}

fn parse_error_json(output: &Output, label: &str) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "{label}: invalid error JSON ({err}): {}",
            stderr_text(output)
        )
    })
}

fn assert_error_parity(root: &Path, args: &[&str], expected_code: i32) -> Value {
    let py = run_coord(Some(root), None, args);
    let rs = run_orbit(Some(root), None, args);
    let context = format!("args={args:?}");
    assert_eq!(
        py.status.code(),
        Some(expected_code),
        "{context}: coord.py expected exit {expected_code}: {}",
        stderr_text(&py)
    );
    assert_eq!(
        rs.status.code(),
        Some(expected_code),
        "{context}: orbit expected exit {expected_code}: {}",
        stderr_text(&rs)
    );
    let py_error = parse_error_json(&py, "coord.py");
    let rs_error = parse_error_json(&rs, "orbit");
    assert_eq!(rs_error, py_error, "{context}: error payload mismatch");
    py_error
}

fn git_ok(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "user.name=Parity Fixture",
            "-c",
            "user.email=parity@example.invalid",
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
        "git {:?} failed\nstdout: {}\nstderr: {}",
        args,
        stdout_text(&output),
        stderr_text(&output)
    );
}

fn reaped_pid() -> u32 {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg("exit 0")
        .spawn()
        .expect("spawn short-lived child");
    let pid = child.id();
    let status = child.wait().expect("reap short-lived child");
    assert!(status.success());
    pid
}

fn normalize_unreadable_errors(mut value: Value) -> Value {
    if let Some(entries) = value
        .get_mut("unreadable_tasks")
        .and_then(Value::as_array_mut)
    {
        for entry in entries {
            if let Some(object) = entry.as_object_mut() {
                object.insert("error".to_string(), Value::String("<error>".to_string()));
            }
        }
    }
    value
}

fn unreadable_errors(value: &Value) -> BTreeMap<String, String> {
    value
        .get("unreadable_tasks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let task = entry.get("task")?.as_str()?.to_string();
            let error = entry.get("error")?.as_str()?.to_string();
            Some((task, error))
        })
        .collect()
}

#[test]
fn empty_repo_status_parity() {
    let ws = TempWorkspace::new("empty");
    assert_status_parity(
        Some(ws.root()),
        None,
        &["status", "--all", "--format", "json"],
        true,
    );
    assert_status_parity(
        Some(ws.root()),
        None,
        &["status", "--all", "--format", "text"],
        false,
    );
    assert_status_parity(
        Some(ws.root()),
        None,
        &["status", "--attention", "--format", "json"],
        true,
    );
}

#[test]
fn bold_backtick_alias_fields_and_attention_parity() {
    let ws = TempWorkspace::new("fields");
    install_standard_workspace(ws.root());
    ws.write(".orbit/tasks/alpha_bold/stages/02_alpha.md", "# Stage 02\n");
    ws.add_task(
        "alpha_bold",
        "# Task: alpha_bold\n\n\
         ## Current state\n\n\
         - **Goal:** Bold goal\n\
         - **Mode:** `cowork`\n\
         - **State:** `running`\n\
         - **Stage:** `stage_2`\n\
         - **Planner:** planner/a\n\
         - **Executors:** executor/b, executor/c\n\
         - **Reviewer:** reviewer/r\n\
         - **Next:** planner/a — review evidence\n\
         - **Workspace:** (current workspace)\n\
         - **Blocked by / Unblock:**\n\n\
         ## Handoffs\n\
         - 2026-12-24 10:00 planner/a — initial handoff\n\
         - 2026-12-24 10:05 executor/b — evidence attached\n\n\
         ## Decisions\n\
         - 2026-12-24 10:01 planner/a — decision one\n",
    );
    ws.add_task(
        "beta_alias",
        "# Task: beta_alias\n\n\
         ## Current state\n\n\
         - **Purpose:** Alias goal\n\
         - Mode: `solo`\n\
         - **Status**: `review`\n\
         - Stage: `stage_3_missing`\n\
         - Owner: solo/owner1\n\
         - Next: solo/owner1 — verify\n\
         - Blocked by / Unblock:\n\n\
         ## Handoffs\n\n\
         ## Decisions\n",
    );
    ws.add_task(
        "gamma_closed",
        "# Task: gamma_closed\n\n\
         ## Current state\n\n\
         - Goal: Closed done task\n\
         - Mode: cowork\n\
         - State: `done`\n\
         - Stage: single_stage\n\
         - Planner: planner/a\n\
         - Executors: executor/b\n\
         - Reviewer: (optional)\n\
         - Next: closed\n\
         - Workspace: (current workspace)\n\
         - Blocked by / Unblock:\n\n\
         ## Handoffs\n\
         - 2026-12-24 10:00 planner/a — closed\n\n\
         ## Decisions\n",
    );
    ws.add_task(
        "delta_blocked",
        "# Task: delta_blocked\n\n\
         ## Current state\n\n\
         - Goal: Blocked task\n\
         - Mode: cowork\n\
         - State: blocked\n\
         - Stage: single_stage\n\
         - Planner: (unassigned)\n\
         - Executors: (unassigned)\n\
         - Reviewer: (optional)\n\
         - Next: user — decide scope\n\
         - Workspace: (current workspace)\n\
         - Blocked by / Unblock: waiting on human approval\n\n\
         ## Handoffs\n\
         - 2026-12-24 10:00 planner/a — blocked\n\n\
         ## Decisions\n",
    );

    let cases: &[(&[&str], bool)] = &[
        (&["status", "--format", "json"], true),
        (&["status", "--format", "text"], false),
        (&["status", "--all", "--format", "json"], true),
        (&["status", "--all", "--format", "text"], false),
        (
            &["status", "--all", "--attention", "--format", "json"],
            true,
        ),
        (
            &["status", "--all", "--attention", "--format", "text"],
            false,
        ),
        (
            &["status", "--task", "alpha_bold", "--format", "json"],
            true,
        ),
        (
            &["status", "--task", "alpha_bold", "--format", "text"],
            false,
        ),
        (
            &[
                "status",
                "--task",
                "alpha_bold",
                "--role",
                "executor",
                "--format",
                "json",
            ],
            true,
        ),
        (
            &[
                "status",
                "--task",
                "alpha_bold",
                "--role",
                "planner",
                "--format",
                "text",
            ],
            false,
        ),
        (
            &["status", "--task", "beta_alias", "--format", "json"],
            true,
        ),
        (
            &["status", "--task", "beta_alias", "--format", "text"],
            false,
        ),
        (
            &[
                "status",
                "--task",
                "beta_alias",
                "--role",
                "solo",
                "--format",
                "json",
            ],
            true,
        ),
        (
            &[
                "status",
                "--task",
                "beta_alias",
                "--role",
                "planner",
                "--format",
                "text",
            ],
            false,
        ),
        (
            &[
                "status",
                "--task",
                "delta_blocked",
                "--role",
                "executor",
                "--format",
                "json",
            ],
            true,
        ),
        (
            &[
                "status",
                "--task",
                "delta_blocked",
                "--role",
                "executor",
                "--format",
                "text",
            ],
            false,
        ),
    ];
    for (args, json) in cases {
        assert_status_parity(Some(ws.root()), None, args, *json);
    }
}

#[test]
fn linked_worktree_status_parity() {
    let ws = TempWorkspace::new("worktree");
    let main = ws.root().join("main_repo");
    fs::create_dir_all(&main).expect("create main repo");
    let main = fs::canonicalize(main).expect("canonical main repo");
    git_ok(&main, &["init", "-q", "--template="]);
    write_file(&main, ".gitignore", "/.orbit/\n/ORBIT.md\n");
    write_file(&main, "tracked.txt", "fixture\n");
    git_ok(&main, &["add", ".gitignore", "tracked.txt"]);
    git_ok(&main, &["commit", "-qm", "fixture baseline"]);
    install_standard_workspace(&main);
    add_task_at(&main, "worktree_task", &basic_board("worktree_task"));

    let linked = ws.root().join("linked_worktree");
    git_ok(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "parity-linked",
            linked.to_str().expect("utf-8 linked path"),
        ],
    );
    let nested = linked.join("src").join("nested");
    fs::create_dir_all(&nested).expect("create nested linked directory");

    assert_status_parity(
        None,
        Some(&nested),
        &["status", "--all", "--format", "json"],
        true,
    );
    assert_status_parity(
        None,
        Some(&nested),
        &["status", "--all", "--format", "text"],
        false,
    );
    assert_status_parity(
        None,
        Some(&nested),
        &["status", "--task", "worktree_task", "--format", "json"],
        true,
    );
    assert_status_parity(
        None,
        Some(&nested),
        &["status", "--task", "worktree_task", "--format", "text"],
        false,
    );

    let rs = run_orbit(
        None,
        Some(&nested),
        &["status", "--all", "--format", "json"],
    );
    assert_eq!(rs.status.code(), Some(0), "{}", stderr_text(&rs));
    let data: Value = serde_json::from_slice(&rs.stdout).expect("valid orbit JSON");
    let expected_root = main.to_string_lossy().into_owned();
    assert_eq!(data["root"].as_str(), Some(expected_root.as_str()));
}

#[test]
fn non_git_root_and_ancestor_fallback_parity() {
    let ws = TempWorkspace::new("nongit");
    install_standard_workspace(ws.root());
    ws.add_task("local_task", &basic_board("local_task"));
    let nested = ws.root().join("docs").join("deep");
    fs::create_dir_all(&nested).expect("create nested non-Git directory");

    for (args, json) in [
        (&["status", "--all", "--format", "json"][..], true),
        (&["status", "--all", "--format", "text"][..], false),
        (
            &["status", "--task", "local_task", "--format", "json"][..],
            true,
        ),
        (
            &["status", "--task", "local_task", "--format", "text"][..],
            false,
        ),
    ] {
        assert_status_parity(Some(ws.root()), None, args, json);
        let py = run_coord(Some(ws.root()), None, args);
        let rs_auto = run_orbit(None, Some(&nested), args);
        assert_same_stdout(
            &py,
            &rs_auto,
            json,
            &format!("non-Git ancestor args={args:?}"),
        );
    }
}

#[test]
fn stale_pid_and_ttl_claims_parity() {
    if Local::now().second() >= 58 {
        std::thread::sleep(Duration::from_secs(2));
    }
    let ws = TempWorkspace::new("claims");
    install_standard_workspace(ws.root());
    let dead_pid = reaped_pid();
    let live_pid = std::process::id();
    let fresh = Local::now().format("%Y-%m-%d %H:%M").to_string();
    let claims = [
        format!(
            "| 0123456789abcdef0123456789abcdef | stale_task | executor/pi-1 | host/worker_a/device/0 | 2020-01-01 00:00 | pid={dead_pid}; ttl=1m; old |"
        ),
        "| 11111111111111111111111111111111 | ttl_task | executor/pi-2 | host/worker_b/device/1 | 2020-01-01 00:00 | ttl=5m; old ttl |".to_string(),
        format!(
            "| 22222222222222222222222222222222 | live_task | executor/pi-3 | host/worker_c/device/2 | {fresh} | pid={live_pid}; ttl=43200m; active |"
        ),
    ];
    let rows: Vec<&str> = claims.iter().map(String::as_str).collect();
    ws.write(".orbit/shared/README.md", &shared_board(&rows));
    for task in ["stale_task", "ttl_task", "live_task"] {
        ws.add_task(task, &basic_board(task));
    }

    for (args, json) in [
        (&["status", "--all", "--format", "json"][..], true),
        (&["status", "--all", "--format", "text"][..], false),
        (
            &["status", "--all", "--attention", "--format", "json"][..],
            true,
        ),
        (
            &["status", "--all", "--attention", "--format", "text"][..],
            false,
        ),
        (
            &["status", "--task", "stale_task", "--format", "json"][..],
            true,
        ),
        (
            &["status", "--task", "ttl_task", "--format", "text"][..],
            false,
        ),
        (
            &["status", "--task", "live_task", "--format", "json"][..],
            true,
        ),
    ] {
        assert_status_parity(Some(ws.root()), None, args, json);
    }

    let rs = run_orbit(
        Some(ws.root()),
        None,
        &["status", "--all", "--format", "json"],
    );
    let data: Value = serde_json::from_slice(&rs.stdout).expect("valid orbit JSON");
    let claims = data["claims"].as_array().expect("claims array");
    let stale = claims
        .iter()
        .find(|claim| claim["task"] == "stale_task")
        .expect("stale claim present");
    let hints: Vec<&str> = stale["stale_hints"]
        .as_array()
        .expect("stale hints")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(hints[0].contains(&format!("pid {dead_pid} not running")));
    assert!(hints[1].starts_with("age ") && hints[1].ends_with("m > ttl 1m"));
    let live = claims
        .iter()
        .find(|claim| claim["task"] == "live_task")
        .expect("live claim present");
    assert!(live.get("stale_hints").is_none());
}

#[test]
fn unreadable_board_isolation_parity() {
    let ws = TempWorkspace::new("unreadable");
    install_standard_workspace(ws.root());
    ws.add_task("good_task", &basic_board("good_task"));
    ws.write_bytes(
        ".orbit/tasks/bad_oversize/state.md",
        &vec![b'a'; MAX_BYTES + 1],
    );
    fs::create_dir_all(ws.root().join(".orbit/tasks/bad_symlink"))
        .expect("create symlink task dir");
    std::os::unix::fs::symlink(
        ws.root().join(".orbit/tasks/good_task/state.md"),
        ws.root().join(".orbit/tasks/bad_symlink/state.md"),
    )
    .expect("create symlink board");

    assert_status_parity(
        Some(ws.root()),
        None,
        &["status", "--all", "--format", "json"],
        true,
    );
    assert_status_parity(
        Some(ws.root()),
        None,
        &["status", "--all", "--format", "text"],
        false,
    );
    let err = assert_error_parity(
        ws.root(),
        &["status", "--task", "bad_oversize", "--format", "json"],
        2,
    );
    assert_eq!(err["error"], "board exceeds 2 MiB limit");

    ws.write_bytes(".orbit/tasks/bad_utf8/state.md", &[0xff, 0xfe, 0x80, b'\n']);
    let py = run_coord(
        Some(ws.root()),
        None,
        &["status", "--all", "--format", "json"],
    );
    let rs = run_orbit(
        Some(ws.root()),
        None,
        &["status", "--all", "--format", "json"],
    );
    assert_eq!(py.status.code(), Some(0), "{}", stderr_text(&py));
    assert_eq!(rs.status.code(), Some(0), "{}", stderr_text(&rs));
    let py_json: Value = serde_json::from_slice(&py.stdout).expect("coord.py JSON");
    let rs_json: Value = serde_json::from_slice(&rs.stdout).expect("orbit JSON");
    assert_eq!(
        normalize_unreadable_errors(rs_json.clone()),
        normalize_unreadable_errors(py_json.clone()),
        "unreadable board structure mismatch"
    );
    let py_errors = unreadable_errors(&py_json);
    let rs_errors = unreadable_errors(&rs_json);
    for task in ["bad_oversize", "bad_symlink", "bad_utf8"] {
        assert!(
            py_errors.contains_key(task),
            "missing coord.py unreadable {task}"
        );
        assert!(
            rs_errors.contains_key(task),
            "missing orbit unreadable {task}"
        );
    }
    assert_eq!(rs_errors["bad_oversize"], py_errors["bad_oversize"]);
    assert_eq!(rs_errors["bad_symlink"], py_errors["bad_symlink"]);
    assert!(rs_errors["bad_utf8"].to_lowercase().contains("utf-8"));
    assert!(py_errors["bad_utf8"].to_lowercase().contains("utf-8"));
    let tasks = rs_json["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["task"], "good_task");

    let py_bad = run_coord(
        Some(ws.root()),
        None,
        &["status", "--task", "bad_utf8", "--format", "json"],
    );
    let rs_bad = run_orbit(
        Some(ws.root()),
        None,
        &["status", "--task", "bad_utf8", "--format", "json"],
    );
    assert_eq!(py_bad.status.code(), Some(2));
    assert_eq!(rs_bad.status.code(), Some(2));
    assert!(
        parse_error_json(&py_bad, "coord.py")["error"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
            .contains("utf-8")
    );
    assert!(
        parse_error_json(&rs_bad, "orbit")["error"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
            .contains("utf-8")
    );
}

#[test]
fn stage_prefix_resolution_parity() {
    let ws = TempWorkspace::new("stage");
    install_standard_workspace(ws.root());
    ws.write(".orbit/tasks/stage_bare/stages/02_alpha.md", "# Stage 02\n");
    ws.write(".orbit/tasks/stage_slug/stages/02_alpha.md", "# Stage 02\n");
    ws.write(
        ".orbit/tasks/stage_direct/stages/02_alpha.md",
        "# Stage 02\n",
    );
    ws.write(
        ".orbit/tasks/stage_missing/stages/02_alpha.md",
        "# Stage 02\n",
    );
    ws.write(".orbit/tasks/stage_ambiguous/stages/02_a.md", "# A\n");
    ws.write(".orbit/tasks/stage_ambiguous/stages/02_b.md", "# B\n");
    let cases = [
        (
            "stage_bare",
            "stage_2",
            ".orbit/tasks/stage_bare/stages/02_alpha.md",
            true,
        ),
        (
            "stage_slug",
            "stage_2_alpha",
            ".orbit/tasks/stage_slug/stages/02_alpha.md",
            true,
        ),
        (
            "stage_direct",
            "stages/02_alpha.md",
            ".orbit/tasks/stage_direct/stages/02_alpha.md",
            true,
        ),
        (
            "stage_missing",
            "stage_3",
            ".orbit/tasks/stage_missing/stages/stage_3.md",
            false,
        ),
        (
            "stage_ambiguous",
            "stage_2",
            ".orbit/tasks/stage_ambiguous/stages/stage_2.md",
            false,
        ),
    ];
    for (task, stage, expected_rel, expected_exists) in cases {
        ws.add_task(task, &board_with_stage(task, stage));
        assert_status_parity(
            Some(ws.root()),
            None,
            &["status", "--task", task, "--format", "json"],
            true,
        );
        assert_status_parity(
            Some(ws.root()),
            None,
            &["status", "--task", task, "--format", "text"],
            false,
        );
        let rs = run_orbit(
            Some(ws.root()),
            None,
            &["status", "--task", task, "--format", "json"],
        );
        let data: Value = serde_json::from_slice(&rs.stdout).expect("orbit JSON");
        let expected_path = ws.root().join(expected_rel).to_string_lossy().into_owned();
        assert_eq!(data["stage_path"].as_str(), Some(expected_path.as_str()));
        assert_eq!(data["stage_exists"].as_bool(), Some(expected_exists));
        if !expected_exists {
            let text = run_orbit(
                Some(ws.root()),
                None,
                &["status", "--task", task, "--format", "text"],
            );
            assert!(stdout_text(&text).contains("[MISSING]"));
        }
    }
}

#[test]
fn bridge_cas_stale_revision_exit_3_and_success() {
    let ws = TempWorkspace::new("cas");
    install_standard_workspace(ws.root());
    ws.add_task("bridge_task", &basic_board("bridge_task"));
    let board_path = ws.root().join(".orbit/tasks/bridge_task/state.md");
    let before = fs::read(&board_path).expect("read original board");
    let wrong = "0".repeat(64);
    let err = assert_error_parity(
        ws.root(),
        &[
            "handoff",
            "--task",
            "bridge_task",
            "--by",
            "executor/pi",
            "--expected",
            &wrong,
            "--msg",
            "stale write",
        ],
        3,
    );
    assert_eq!(err["code"], "stale_board_revision");
    assert_eq!(
        fs::read(&board_path).expect("read unchanged board"),
        before,
        "stale revision must not modify the board"
    );

    let revision = format!("{:x}", Sha256::digest(&before));
    let rs = run_orbit(
        Some(ws.root()),
        None,
        &[
            "handoff",
            "--task",
            "bridge_task",
            "--by",
            "executor/pi",
            "--expected",
            &revision,
            "--state",
            "review",
            "--next",
            "planner/a — audit",
            "--msg",
            "ready for audit",
            "--print-prompt",
        ],
    );
    assert_eq!(rs.status.code(), Some(0), "{}", stderr_text(&rs));
    let result: Value = serde_json::from_slice(&rs.stdout).expect("bridge JSON result");
    assert_eq!(result["task"], "bridge_task");
    assert_eq!(result["kind"], "handoff");
    assert_eq!(result["state"], "review");
    assert_eq!(result["next"], "planner/a — audit");
    let updated = fs::read_to_string(&board_path).expect("read updated board");
    assert!(updated.contains("ready for audit"));
    assert!(updated.contains("- Next: planner/a — audit"));
}

#[test]
fn busy_lock_returns_exit_4_parity() {
    let ws = TempWorkspace::new("busy-lock");
    install_standard_workspace(ws.root());
    ws.add_task("lock_task", &basic_board("lock_task"));
    let target_name = ".orbit/tasks/lock_task/state.md";
    let key = format!("{:x}", Sha256::digest(target_name.as_bytes()));
    let lock_path = ws.root().join(format!(".orbit/.locks/{key}.lock"));
    fs::create_dir_all(lock_path.parent().expect("lock parent")).expect("create locks dir");
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .expect("open lock file");
    lock_file.lock().expect("acquire test lock");

    let err = assert_error_parity(
        ws.root(),
        &[
            "--timeout",
            "0.05",
            "handoff",
            "--task",
            "lock_task",
            "--by",
            "executor/pi",
            "--msg",
            "blocked by test lock",
        ],
        4,
    );
    assert_eq!(err["error"], "coordination lock busy; retry later");
    drop(lock_file);
}

#[test]
fn invalid_inputs_and_symlink_targets_rejected_parity() {
    let ws = TempWorkspace::new("invalid");
    install_standard_workspace(ws.root());
    ws.add_task("valid_task", &basic_board("valid_task"));
    fs::create_dir_all(ws.root().join(".orbit/tasks/symlink_task")).expect("create symlink task");
    std::os::unix::fs::symlink(
        Path::new("../valid_task/state.md"),
        ws.root().join(".orbit/tasks/symlink_task/state.md"),
    )
    .expect("create symlink board");

    let invalid = assert_error_parity(
        ws.root(),
        &["status", "--task", "Bad-Task", "--format", "json"],
        2,
    );
    assert_eq!(
        invalid["error"],
        "task must be snake_case, start with a letter, and be <=64 characters"
    );
    let missing = assert_error_parity(
        ws.root(),
        &["status", "--task", "missing_task", "--format", "json"],
        2,
    );
    assert_eq!(missing["error"], "task state board missing: missing_task");
    let symlink_target = assert_error_parity(
        ws.root(),
        &["status", "--task", "symlink_task", "--format", "json"],
        2,
    );
    assert_eq!(
        symlink_target["error"],
        "symlink destinations and parents are not supported"
    );

    let link_root = ws.root().join("root_link");
    std::os::unix::fs::symlink(ws.root(), &link_root).expect("create symlink root");
    let symlink_root = assert_error_parity(&link_root, &["status", "--all", "--format", "json"], 2);
    assert_eq!(
        symlink_root["error"],
        "use the real canonical root, without symlinks or dot segments"
    );
}

#[test]
fn guide_topics_match_embedded_sources() {
    let topics = [
        ("workflow", "orbit/WORKFLOW.md"),
        ("protocol", "orbit/PROTOCOL.md"),
        ("tools", "orbit/tools/README.md"),
        ("router", "orbit/system-prompts/project.md"),
        ("runs", "orbit/templates/runs-policy.md"),
    ];
    for (topic, source) in topics {
        let out = run_orbit(None, None, &["guide", topic]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr_text(&out));
        let expected = fs::read(repo_root().join(source)).expect("read embedded source");
        assert_eq!(
            out.stdout, expected,
            "orbit guide {topic} differs from {source}"
        );
    }
    let list = run_orbit(None, None, &["guide"]);
    assert_eq!(list.status.code(), Some(0), "{}", stderr_text(&list));
    let list_text = stdout_text(&list);
    assert!(list_text.contains("Available Orbit guides:"));
    for (topic, _) in topics {
        assert!(list_text.contains(topic));
    }
    let unknown = run_orbit(None, None, &["guide", "does_not_exist"]);
    assert_eq!(unknown.status.code(), Some(2));
    let err = parse_error_json(&unknown, "orbit");
    assert_eq!(err["exit_code"], 2);
    assert!(
        err["error"]
            .as_str()
            .unwrap_or_default()
            .contains("unknown guide topic 'does_not_exist'")
    );
}
