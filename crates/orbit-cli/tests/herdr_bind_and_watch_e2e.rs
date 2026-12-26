#![cfg(unix)]

//! CLI E2E coverage for Herdr seat auto-detection (`orbit bind --transport herdr_pane`)
//! and typed watch resolution (`orbit watch`):
//! 1. `HERDR_PANE_ID` + `HERDR_SESSION` + `pane get` / `pane process-info` auto-fill
//!    handle, pid, and cwd, placing `--session <name>` before every subcommand.
//! 2. `orbit watch` resolves `tab focus <tab_id>` inside the matching Herdr session,
//!    and falls back to `session attach <name>` (named) or bare `herdr` (default)
//!    outside Herdr.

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
            "orbit-herdr-cli-{tag}-{}-{seq}-{nanos}",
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
    cmd.env_remove("ORBIT_HERDR_BIN");
    cmd.env_remove("HERDR_PANE_ID");
    cmd.env_remove("HERDR_SESSION");
    cmd.env_remove("HERDR_ENV");
    for key in removed {
        cmd.env_remove(key);
    }
    for (key, val) in envs {
        cmd.env(key, val);
    }
    cmd.output().expect("run orbit CLI")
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

fn success_json(output: &Output) -> Value {
    assert_exit(output, 0);
    stdout_json(output)
}

fn create_task(area: &TempArea, task_id: &str, goal: &str) {
    success_json(&orbit_root_env(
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
        &[],
        &[],
    ));
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(
        &fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn herdr_calls(log: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            line.strip_prefix("CALL|")
                .map(|rest| rest.split('|').map(str::to_string).collect())
        })
        .collect()
}

fn write_herdr_cli_mock(
    area: &TempArea,
    name: &str,
    state_dir: &Path,
    log: &Path,
    pid: u32,
    repo: &str,
) -> PathBuf {
    let template = r#"#!/bin/sh
STATE_DIR='__STATE_DIR__'
LOG='__LOG__'
PID='__PID__'
REPO='__REPO__'
line="CALL"
for a in "$@"; do
  line="$line|$a"
done
printf '%s\n' "$line" >> "$LOG"
if [ "$1" = "--session" ]; then
  shift 2
fi
cmd="$1"
shift
case "$cmd" in
  pane)
    sub="$1"
    shift
    case "$sub" in
      get)
        pane="$1"
        if [ -f "$STATE_DIR/get_$pane" ]; then cat "$STATE_DIR/get_$pane"; else printf '{"id":"cli:pane:get","result":{"pane":{"pane_id":"%s","workspace_id":"w1","tab_id":"w1:t1","cwd":"%s","foreground_cwd":"%s","agent_status":"idle","scroll":{"offset_from_bottom":0,"max_offset_from_bottom":0,"viewport_rows":24}},"type":"pane_info"}}\n' "$pane" "$REPO" "$REPO"; fi
        ;;
      process-info)
        pane=""
        while [ $# -gt 0 ]; do
          case "$1" in
            --pane) pane="$2"; shift 2 ;;
            *) shift ;;
          esac
        done
        printf '{"id":"cli:pane:process_info","result":{"process_info":{"pane_id":"%s","shell_pid":%s,"foreground_processes":[{"pid":%s,"name":"node","cwd":"%s"}]},"type":"pane_process_info"}}\n' "$pane" "$PID" "$PID" "$REPO"
        ;;
    esac
    ;;
esac
exit 0
"#;
    let body = template
        .replace("__STATE_DIR__", &state_dir.display().to_string())
        .replace("__LOG__", &log.display().to_string())
        .replace("__PID__", &pid.to_string())
        .replace("__REPO__", repo);
    area.write_script(name, &body)
}

#[test]
fn orbit_bind_herdr_pane_auto_fills_handle_session_pid_and_cwd() {
    let area = TempArea::new("bind");
    let root = area.root();
    create_task(&area, "herdr_bind_task", "herdr bind auto-detect E2E");
    let live_pid = std::process::id();
    let root_str = root.to_string_lossy().to_string();

    let state_dir = area.base.join("herdr_state");
    fs::create_dir_all(&state_dir).expect("create herdr state dir");
    let log = area.base.join("herdr_bind_calls.log");
    let mock = write_herdr_cli_mock(
        &area,
        "mock_herdr_bind.sh",
        &state_dir,
        &log,
        live_pid,
        &root_str,
    );
    let mock_str = mock.to_string_lossy().to_string();

    // No --handle, --pid, or --cwd: $HERDR_PANE_ID + $HERDR_SESSION supply the handle
    // and the mock herdr responses supply the live foreground pid + cwd.
    let bound = success_json(&orbit_root_env(
        &area,
        &[
            "bind",
            "--task",
            "herdr_bind_task",
            "--role",
            "executor",
            "--session",
            "executor/herdr-1",
            "--transport",
            "herdr_pane",
        ],
        &[
            ("HERDR_PANE_ID", "w1:p2"),
            ("HERDR_SESSION", "demo"),
            ("ORBIT_HERDR_BIN", &mock_str),
        ],
        &[],
    ));

    assert_eq!(bound["task_id"], "herdr_bind_task");
    assert_eq!(bound["role"], "executor");
    assert_eq!(bound["session_id"], "executor/herdr-1");
    assert_eq!(bound["transport"], "herdr_pane");
    assert_eq!(
        bound["handle"], "herdr://demo/w1:p2",
        "handle must combine $HERDR_SESSION + $HERDR_PANE_ID"
    );
    assert_eq!(
        bound["pid"], live_pid,
        "pid must come from herdr pane process-info foreground pid"
    );
    assert_eq!(
        bound["cwd"], root_str,
        "cwd must come from herdr pane metadata"
    );
    assert_eq!(bound["liveness"], "live");

    // Persisted seat record reflects the same auto-filled fields.
    let sessions = read_json(&root.join(".orbit/sessions.json"));
    let rows = sessions["sessions"].as_array().expect("sessions rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["transport"], "herdr_pane");
    assert_eq!(rows[0]["handle"], "herdr://demo/w1:p2");
    assert_eq!(rows[0]["pid"], live_pid);
    assert_eq!(rows[0]["cwd"], root_str);
    assert_eq!(rows[0]["liveness"], "live");

    let calls = herdr_calls(&log);
    assert_eq!(
        calls.len(),
        2,
        "bind auto-detect must run pane get + pane process-info: {calls:?}"
    );
    for call in &calls {
        assert_eq!(
            call.first().map(String::as_str),
            Some("--session"),
            "named-session herdr calls must lead with `--session` before the subcommand: {call:?}"
        );
        assert_eq!(
            call.get(1).map(String::as_str),
            Some("demo"),
            "auto-detect must use $HERDR_SESSION as the --session value: {call:?}"
        );
    }
    let tails: Vec<Vec<String>> = calls.iter().map(|c| c[2..].to_vec()).collect();
    assert!(
        tails
            .iter()
            .any(|t| t == &vec!["pane".to_string(), "get".to_string(), "w1:p2".to_string()]),
        "bind must call `--session demo pane get w1:p2`: {calls:?}"
    );
    assert!(
        tails.iter().any(|t| t
            == &vec![
                "pane".to_string(),
                "process-info".to_string(),
                "--pane".to_string(),
                "w1:p2".to_string(),
            ]),
        "bind must call `--session demo pane process-info --pane w1:p2`: {calls:?}"
    );
}

#[test]
fn orbit_watch_resolves_herdr_tab_focus_inside_and_attach_outside() {
    let area = TempArea::new("watch");
    create_task(&area, "herdr_watch_task", "herdr watch typed targets E2E");
    let live_pid = std::process::id();
    let live_pid_str = live_pid.to_string();
    let root_str = area.root().to_string_lossy().to_string();

    let state_dir = area.base.join("herdr_state");
    fs::create_dir_all(&state_dir).expect("create herdr state dir");
    let log = area.base.join("herdr_watch_calls.log");
    let mock = write_herdr_cli_mock(
        &area,
        "mock_herdr_watch.sh",
        &state_dir,
        &log,
        live_pid,
        &root_str,
    );
    let mock_str = mock.to_string_lossy().to_string();

    // Named-session seat (handle from HerdrSessionPrefix) + default-session seat.
    success_json(&orbit_root_env(
        &area,
        &[
            "bind",
            "--task",
            "herdr_watch_task",
            "--role",
            "executor",
            "--session",
            "executor/herdr-1",
            "--harness",
            "pi",
            "--transport",
            "herdr_pane",
            "--handle",
            "herdr://demo/w1:p1",
            "--pid",
            &live_pid_str,
        ],
        &[("ORBIT_HERDR_BIN", &mock_str)],
        &[],
    ));
    success_json(&orbit_root_env(
        &area,
        &[
            "bind",
            "--task",
            "herdr_watch_task",
            "--role",
            "planner",
            "--session",
            "planner/herdr-0",
            "--harness",
            "pi",
            "--transport",
            "herdr_pane",
            "--handle",
            "herdr://w1:p1",
            "--pid",
            &live_pid_str,
        ],
        &[("ORBIT_HERDR_BIN", &mock_str)],
        &[],
    ));

    // 1. Inside the matching Herdr session -> `--session demo tab focus <tab_id>`.
    let inside = success_json(&orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "herdr_watch_task",
            "--role",
            "executor",
            "--format",
            "json",
        ],
        &[
            ("ORBIT_HERDR_BIN", &mock_str),
            ("HERDR_ENV", "1"),
            ("HERDR_SESSION", "demo"),
        ],
        &[],
    ));
    assert_eq!(inside["task_id"], "herdr_watch_task");
    assert_eq!(inside["role"], "executor");
    assert_eq!(inside["transport"], "herdr_pane");
    assert_eq!(inside["seat_model"], "interactive_terminal");
    assert_eq!(
        inside["watch_target"]["kind"], "external_command",
        "watch target must be an external command: {inside}"
    );
    assert_eq!(
        inside["watch_target"]["cmd"], mock_str,
        "watch cmd must be the resolved herdr binary"
    );
    assert_eq!(
        inside["watch_target"]["args"],
        json!(["--session", "demo", "tab", "focus", "w1:t1"]),
        "inside the matching session, watch must focus the pane's tab"
    );

    // 2. Outside Herdr, named session -> `session attach demo`.
    let outside_named = success_json(&orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "herdr_watch_task",
            "--role",
            "executor",
            "--format",
            "json",
        ],
        &[("ORBIT_HERDR_BIN", &mock_str)],
        &[],
    ));
    assert_eq!(outside_named["seat_model"], "interactive_terminal");
    assert_eq!(
        outside_named["watch_target"]["kind"], "external_command",
        "fallback watch target must be an external command: {outside_named}"
    );
    assert_eq!(
        outside_named["watch_target"]["args"],
        json!(["session", "attach", "demo"]),
        "outside Herdr, a named-session seat must attach that session"
    );

    // 3. Outside Herdr, default session -> bare `herdr` (empty args).
    let outside_default = success_json(&orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "herdr_watch_task",
            "--role",
            "planner",
            "--format",
            "json",
        ],
        &[("ORBIT_HERDR_BIN", &mock_str)],
        &[],
    ));
    assert_eq!(outside_default["role"], "planner");
    assert_eq!(outside_default["handle"], "herdr://w1:p1");
    assert_eq!(outside_default["seat_model"], "interactive_terminal");
    assert_eq!(
        outside_default["watch_target"]["kind"], "external_command",
        "default-session fallback must be an external command: {outside_default}"
    );
    assert_eq!(
        outside_default["watch_target"]["cmd"], mock_str,
        "default-session fallback cmd must be the resolved herdr binary"
    );
    assert_eq!(
        outside_default["watch_target"]["args"],
        json!([]),
        "outside Herdr, a default-session seat must attach via bare `herdr` (no args)"
    );

    // The inside-session watch must have resolved tab metadata with `--session demo`.
    let calls = herdr_calls(&log);
    assert!(
        calls.iter().any(|c| c.get(..5)
            == Some(
                &[
                    "--session".to_string(),
                    "demo".to_string(),
                    "pane".to_string(),
                    "get".to_string(),
                    "w1:p1".to_string(),
                ][..]
            )),
        "inside-session watch must query pane get with `--session demo`: {calls:?}"
    );
}
