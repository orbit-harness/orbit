#![cfg(unix)]

//! CLI E2E coverage for tmux seat auto-detection (`orbit bind`) and typed watch
//! resolution (`orbit watch`):
//! 1. `orbit bind --transport tmux_pane` without `--handle/--pid/--cwd` fills the pane
//!    handle from `$TMUX_PANE` and auto-detects pane pid + cwd via `tmux display-message`.
//! 2. `orbit watch` resolves typed `WatchTarget`s: tmux attach outside tmux, tmux
//!    switch-client inside tmux, and a clear fail-closed Headless ACP rejection for both
//!    `--format json` and `--exec`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn orbit_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_orbit"))
}

struct TempArea {
    base: PathBuf,
    root: PathBuf,
    cache: PathBuf,
    trust_file: PathBuf,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-tmux-cli-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&base).expect("create temp area");
        let base = fs::canonicalize(&base).expect("canonical temp area");
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create temp root");
        let root = fs::canonicalize(&root).expect("canonical temp root");
        let cache = base.join("cache");
        let trust_file = base.join("trust.json");
        Self {
            base,
            root,
            cache,
            trust_file,
        }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.base.join(name);
        fs::write(&path, body).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
        let mut perms = fs::metadata(&path).expect("script metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod script");
        path
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

/// Run `orbit --root <temp root> ...` with isolated config/cache dirs, plus extra env
/// overrides (`envs`) and removals (`removed`). Env is passed per-command so tests stay
/// parallel-safe.
fn orbit_root_env(
    area: &TempArea,
    args: &[&str],
    envs: &[(&str, &str)],
    removed: &[&str],
) -> Output {
    let mut cmd = Command::new(orbit_bin());
    cmd.arg("--root").arg(area.root()).args(args);
    cmd.env("ORBIT_TRUST_FILE", &area.trust_file);
    cmd.env("ORBIT_CACHE_DIR", &area.cache);
    cmd.env("ORBIT_COORD_SCRIPT", area.base.join("missing-coord.py"));
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    cmd.env_remove("ORBIT_TARGET_ROOT");
    cmd.env_remove("ORBIT_REPO_DIR");
    cmd.env_remove("ORBIT_TMUX_BIN");
    for key in removed {
        cmd.env_remove(key);
    }
    for (key, val) in envs {
        cmd.env(key, val);
    }
    cmd.output().expect("run orbit CLI")
}

fn orbit_root(area: &TempArea, args: &[&str]) -> Output {
    orbit_root_env(area, args, &[], &[])
}

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "expected exit {expected}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn stderr_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn success_json(output: &Output) -> Value {
    assert_exit(output, 0);
    stdout_json(output)
}

fn create_task(area: &TempArea, task_id: &str, goal: &str) {
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            task_id,
            "--goal",
            goal,
            "--by",
            "planner/p1",
        ],
    ));
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(
        &fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

#[test]
fn orbit_bind_tmux_pane_auto_fills_handle_pid_and_cwd() {
    let area = TempArea::new("bind");
    let root = area.root();
    create_task(&area, "tmux_bind_task", "tmux bind auto-detect E2E");

    let live_pid = std::process::id();
    let root_str = root.to_string_lossy().to_string();
    let mock_log = area.base.join("mock_tmux_bind_calls.log");
    let mock = area.write_script(
        "mock_tmux_bind.sh",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
if [ "$1" = "display-message" ]; then
  printf '0|0|node|{pid}|{root}|work_sess|2\n'
fi
exit 0
"#,
            log = mock_log.display(),
            pid = live_pid,
            root = root_str,
        ),
    );
    let mock_str = mock.to_string_lossy().to_string();

    // No --handle, --pid, or --cwd: $TMUX_PANE supplies the handle and the mock tmux
    // display-message response supplies pane pid + current path.
    let bound = success_json(&orbit_root_env(
        &area,
        &[
            "bind",
            "--task",
            "tmux_bind_task",
            "--role",
            "executor",
            "--session",
            "executor/pi-tmux",
            "--harness",
            "pi",
            "--transport",
            "tmux_pane",
        ],
        &[("TMUX_PANE", "%77"), ("ORBIT_TMUX_BIN", &mock_str)],
        &[],
    ));

    assert_eq!(bound["task_id"], "tmux_bind_task");
    assert_eq!(bound["role"], "executor");
    assert_eq!(bound["session_id"], "executor/pi-tmux");
    assert_eq!(bound["harness"], "pi");
    assert_eq!(bound["transport"], "tmux_pane");
    assert_eq!(bound["handle"], "%77", "handle must come from $TMUX_PANE");
    assert_eq!(
        bound["pid"], live_pid,
        "pid must come from tmux display-message"
    );
    assert_eq!(
        bound["cwd"], root_str,
        "cwd must come from tmux display-message"
    );
    assert_eq!(bound["liveness"], "live");

    let calls = fs::read_to_string(&mock_log).expect("mock tmux invocation log");
    assert!(
        calls
            .lines()
            .any(|line| line.starts_with("display-message -p -t %77 ")),
        "bind must query metadata for the auto-detected pane %77; calls:\n{calls}"
    );

    // Persisted seat record reflects the same auto-filled fields.
    let sessions = read_json(&root.join(".orbit/sessions.json"));
    let rows = sessions["sessions"].as_array().expect("sessions rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["handle"], "%77");
    assert_eq!(rows[0]["pid"], live_pid);
    assert_eq!(rows[0]["cwd"], root_str);
    assert_eq!(rows[0]["transport"], "tmux_pane");
}

#[test]
fn orbit_watch_resolves_typed_tmux_command_and_rejects_headless_acp() {
    let area = TempArea::new("watch");
    create_task(&area, "tmux_watch_task", "orbit watch typed targets E2E");
    let live_pid = std::process::id();

    let watch_log = area.base.join("mock_tmux_watch_calls.log");
    let mock = area.write_script(
        "mock_tmux_watch.sh",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
if [ "$1" = "display-message" ]; then
  printf '0|0|node|{pid}|/tmp/orbit-fixture|work_sess|2\n'
fi
exit 0
"#,
            log = watch_log.display(),
            pid = live_pid,
        ),
    );
    let mock_str = mock.to_string_lossy().to_string();
    let live_pid_str = live_pid.to_string();

    success_json(&orbit_root_env(
        &area,
        &[
            "bind",
            "--task",
            "tmux_watch_task",
            "--role",
            "executor",
            "--session",
            "executor/pi-tmux",
            "--harness",
            "pi",
            "--transport",
            "tmux_pane",
            "--handle",
            "%77",
            "--pid",
            &live_pid_str,
        ],
        &[],
        &[],
    ));
    success_json(&orbit_root_env(
        &area,
        &[
            "bind",
            "--task",
            "tmux_watch_task",
            "--role",
            "planner",
            "--session",
            "planner/agy",
            "--harness",
            "pi",
            "--transport",
            "acp",
            "--acp-session",
            "conv-999",
        ],
        &[],
        &[],
    ));

    // 1. tmux_pane seat outside tmux -> attach-session external command.
    let outside = success_json(&orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "tmux_watch_task",
            "--role",
            "executor",
            "--format",
            "json",
        ],
        &[("ORBIT_TMUX_BIN", &mock_str)],
        &["TMUX"],
    ));
    assert_eq!(outside["task_id"], "tmux_watch_task");
    assert_eq!(outside["role"], "executor");
    assert_eq!(outside["transport"], "tmux_pane");
    assert_eq!(outside["seat_model"], "interactive_terminal");
    assert_eq!(outside["handle"], "%77");
    assert_eq!(outside["watch_target"]["kind"], "external_command");
    assert_eq!(
        outside["watch_target"]["args"],
        json!(["attach-session", "-t", "work_sess"]),
        "outside tmux the watch target must attach the pane's session"
    );

    // 2. tmux_pane seat inside tmux ($TMUX set) -> switch-client to the pane.
    let inside = success_json(&orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "tmux_watch_task",
            "--role",
            "executor",
            "--format",
            "json",
        ],
        &[
            ("ORBIT_TMUX_BIN", &mock_str),
            ("TMUX", "/tmp/tmux-1000/default,1,0"),
        ],
        &[],
    ));
    assert_eq!(inside["seat_model"], "interactive_terminal");
    assert_eq!(inside["watch_target"]["kind"], "external_command");
    assert_eq!(
        inside["watch_target"]["args"],
        json!(["switch-client", "-t", "%77"]),
        "inside tmux the watch target must switch-client directly to the pane"
    );

    // 3. Headless ACP seat -> typed not_supported target with resume hint.
    let planner = success_json(&orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "tmux_watch_task",
            "--role",
            "planner",
            "--format",
            "json",
        ],
        &[("ORBIT_TMUX_BIN", &mock_str)],
        &["TMUX"],
    ));
    assert_eq!(planner["role"], "planner");
    assert_eq!(planner["transport"], "acp");
    assert_eq!(planner["seat_model"], "headless_acp");
    assert_eq!(planner["session_id"], "planner/agy");
    assert_eq!(planner["watch_target"]["kind"], "not_supported");
    let reason = planner["watch_target"]["reason"]
        .as_str()
        .expect("not_supported reason string");
    assert!(
        reason.contains("Headless ACP seat"),
        "reason must explain the Headless ACP seat model: {reason:?}"
    );
    assert!(
        reason.contains("conv-999"),
        "reason must include the ACP session resume hint: {reason:?}"
    );

    // 4. `orbit watch --exec` on a Headless ACP seat fails closed with exit 2.
    let exec_out = orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "tmux_watch_task",
            "--role",
            "planner",
            "--exec",
        ],
        &[("ORBIT_TMUX_BIN", &mock_str)],
        &["TMUX"],
    );
    assert_exit(&exec_out, 2);
    let err = stderr_json(&exec_out);
    assert_eq!(err["exit_code"], 2);
    let err_msg = err["error"].as_str().expect("error message string");
    assert!(
        err_msg.contains("Headless ACP seat"),
        "error must mention the Headless ACP seat: {err_msg:?}"
    );
    assert!(
        err_msg.contains("conv-999"),
        "error must mention the ACP session id: {err_msg:?}"
    );
}
