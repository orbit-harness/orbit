#![cfg(unix)]

//! CLI E2E coverage for Rex seat auto-detection (`orbit bind --transport rex_block`)
//! and typed watch resolution (`orbit watch`):
//! 1. `REX_BLOCK` + `rex block inspect` / `block call process` auto-fill handle, pid,
//!    and cwd, with `--autostart=false` on every Rex invocation.
//! 2. `orbit watch` resolves connected Rex GUI app client selection via the real
//!    `clients[].client_id` schema (`-C <client_id> do session.select ...`) and falls
//!    back to `focus -s <session_id> <block_id>` when no app client is connected.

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
            "orbit-rex-cli-{tag}-{}-{seq}-{nanos}",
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
    cmd.env_remove("ORBIT_REX_BIN");
    cmd.env_remove("REX_BLOCK");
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

fn assert_rex_log_all_autostart(log: &Path) -> Vec<String> {
    let raw = fs::read_to_string(log).unwrap_or_default();
    assert!(
        !raw.contains("MISSING_AUTOSTART_FALSE"),
        "mock observed a rex invocation without --autostart=false:\n{raw}"
    );
    let lines: Vec<String> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    assert!(!lines.is_empty(), "expected mock rex invocations in log");
    for line in &lines {
        assert!(
            line.starts_with("--autostart=false "),
            "every rex invocation must pass --autostart=false: {line}"
        );
    }
    lines
}

fn write_rex_cli_mock(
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
if [ "$1" != "--autostart=false" ]; then
  printf 'MISSING_AUTOSTART_FALSE %s\n' "$*" >> "$LOG"
  echo 'missing --autostart=false' >&2
  exit 3
fi
printf '%s\n' "$*" >> "$LOG"
shift
if [ "$1" = "--timeout" ]; then shift 2; fi
if [ "$1" = "-S" ]; then shift 2; fi
cmd="$1"
shift
case "$cmd" in
  block)
    sub="$1"
    shift
    case "$sub" in
      inspect)
        if [ -f "$STATE_DIR/inspect" ]; then cat "$STATE_DIR/inspect"; else printf '{"id":"block:01deadbeef","session_id":"session:01aa","window_id":"window:01bb","label":"dev"}\n'; fi
        ;;
      call)
        method=""
        while [ $# -gt 0 ]; do
          case "$1" in
            -s) shift 2 ;;
            -b) shift 2 ;;
            *) method="$1"; shift ;;
          esac
        done
        case "$method" in
          process)
            printf '{"last_exit":null,"foreground":{"pid":%s,"name":"node","cwd":"%s"},"child":{"pid":%s,"name":"node"}}\n' "$PID" "$REPO" "$PID"
            ;;
        esac
        ;;
    esac
    ;;
  client)
    if [ -f "$STATE_DIR/clients" ]; then cat "$STATE_DIR/clients"; else printf '{"clients":[]}\n'; fi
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
fn orbit_bind_rex_block_auto_fills_handle_pid_and_cwd() {
    let area = TempArea::new("bind");
    let root = area.root();
    create_task(&area, "rex_bind_task", "rex bind auto-detect E2E");
    let live_pid = std::process::id();
    let root_str = root.to_string_lossy().to_string();

    let state_dir = area.base.join("rex_state");
    fs::create_dir_all(&state_dir).expect("create rex state dir");
    let log = area.base.join("rex_bind_calls.log");
    let mock = write_rex_cli_mock(
        &area,
        "mock_rex_bind.sh",
        &state_dir,
        &log,
        live_pid,
        &root_str,
    );
    let mock_str = mock.to_string_lossy().to_string();

    // No --handle, --pid, or --cwd: $REX_BLOCK supplies the block and the mock rex
    // responses supply the live foreground pid + cwd.
    let bound = success_json(&orbit_root_env(
        &area,
        &[
            "bind",
            "--task",
            "rex_bind_task",
            "--role",
            "executor",
            "--session",
            "executor/rex-1",
            "--transport",
            "rex_block",
        ],
        &[
            ("REX_BLOCK", "block:01deadbeef"),
            ("ORBIT_REX_BIN", &mock_str),
        ],
        &[],
    ));

    assert_eq!(bound["task_id"], "rex_bind_task");
    assert_eq!(bound["role"], "executor");
    assert_eq!(bound["session_id"], "executor/rex-1");
    assert_eq!(bound["transport"], "rex_block");
    assert_eq!(
        bound["handle"], "rex://block:01deadbeef",
        "handle must be normalized from $REX_BLOCK"
    );
    assert_eq!(
        bound["pid"], live_pid,
        "pid must come from rex process foreground.pid"
    );
    assert_eq!(
        bound["cwd"], root_str,
        "cwd must come from rex process foreground.cwd"
    );
    assert_eq!(bound["liveness"], "live");

    // Persisted seat record reflects the same auto-filled fields.
    let sessions = read_json(&root.join(".orbit/sessions.json"));
    let rows = sessions["sessions"].as_array().expect("sessions rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["transport"], "rex_block");
    assert_eq!(rows[0]["handle"], "rex://block:01deadbeef");
    assert_eq!(rows[0]["pid"], live_pid);
    assert_eq!(rows[0]["cwd"], root_str);
    assert_eq!(rows[0]["liveness"], "live");

    let lines = assert_rex_log_all_autostart(&log);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("block inspect -s block:01deadbeef block:01deadbeef --json")),
        "bind must inspect the block with -s <block> scoping; calls:\n{lines:#?}"
    );
    assert!(
        lines.iter().any(|line| line.contains(
            "block call -s block:01deadbeef -b block:01deadbeef process"
        )),
        "bind must query process with -s <block> -b <block>; calls:\n{lines:#?}"
    );
}

#[test]
fn orbit_watch_resolves_rex_app_select_and_focus_fallback() {
    let area = TempArea::new("watch");
    create_task(&area, "rex_watch_task", "rex watch typed targets E2E");
    let live_pid = std::process::id();
    let live_pid_str = live_pid.to_string();
    let root_str = area.root().to_string_lossy().to_string();

    let state_dir = area.base.join("rex_state");
    fs::create_dir_all(&state_dir).expect("create rex state dir");
    fs::write(
        state_dir.join("inspect"),
        r#"{"block":{"block_id":"block:01deadbeef","session_id":"session:01aa","window_id":"window:01bb","label":"dev"}}"#,
    )
    .expect("write inspect fixture");
    let log = area.base.join("rex_watch_calls.log");
    let mock = write_rex_cli_mock(
        &area,
        "mock_rex_watch.sh",
        &state_dir,
        &log,
        live_pid,
        &root_str,
    );
    let mock_str = mock.to_string_lossy().to_string();

    // Bind the executor seat explicitly as a rex_block seat.
    success_json(&orbit_root_env(
        &area,
        &[
            "bind",
            "--task",
            "rex_watch_task",
            "--role",
            "executor",
            "--session",
            "executor/rex-1",
            "--harness",
            "pi",
            "--transport",
            "rex_block",
            "--handle",
            "rex://block:01deadbeef",
            "--pid",
            &live_pid_str,
        ],
        &[("ORBIT_REX_BIN", &mock_str)],
        &[],
    ));

    // 1. Connected `app` client reported with real Rex `client_id` schema -> -C app select.
    fs::write(
        state_dir.join("clients"),
        r#"{"clients":[{"client_id":"client:app-01","connection_state":"connected","info":{"kind":"app","name":"Rex","label":"max-air"}},{"client_id":"client:cli-02","connection_state":"connected","info":{"kind":"cli","name":"rex"}}]}"#,
    )
    .expect("write connected app client fixture");

    let app_select = success_json(&orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "rex_watch_task",
            "--role",
            "executor",
            "--format",
            "json",
        ],
        &[("ORBIT_REX_BIN", &mock_str)],
        &[],
    ));
    assert_eq!(app_select["task_id"], "rex_watch_task");
    assert_eq!(app_select["role"], "executor");
    assert_eq!(app_select["transport"], "rex_block");
    assert_eq!(app_select["seat_model"], "interactive_terminal");
    assert_eq!(
        app_select["watch_target"]["kind"], "external_command",
        "watch target must be an external command: {app_select}"
    );
    assert_eq!(
        app_select["watch_target"]["cmd"], mock_str,
        "watch cmd must be the resolved rex binary"
    );
    assert_eq!(
        app_select["watch_target"]["args"],
        json!([
            "-C",
            "client:app-01",
            "do",
            "session.select",
            "session_id=session:01aa",
            "window_id=window:01bb"
        ]),
        "connected Rex app client must be selected via -C <client_id> do session.select"
    );

    // 2. No connected app client -> focus -s <session_id> <block_id> fallback.
    fs::write(
        state_dir.join("clients"),
        r#"{"clients":[{"client_id":"client:cli-02","connection_state":"connected","info":{"kind":"cli","name":"rex"}}]}"#,
    )
    .expect("write cli-only client fixture");

    let focus_fallback = success_json(&orbit_root_env(
        &area,
        &[
            "watch",
            "--task",
            "rex_watch_task",
            "--role",
            "executor",
            "--format",
            "json",
        ],
        &[("ORBIT_REX_BIN", &mock_str)],
        &[],
    ));
    assert_eq!(focus_fallback["seat_model"], "interactive_terminal");
    assert_eq!(
        focus_fallback["watch_target"]["kind"], "external_command",
        "fallback watch target must be an external command: {focus_fallback}"
    );
    assert_eq!(
        focus_fallback["watch_target"]["args"],
        json!(["focus", "-s", "session:01aa", "block:01deadbeef"]),
        "without an app client, watch must fall back to rex focus -s <session_id> <block_id>"
    );

    let lines = assert_rex_log_all_autostart(&log);
    assert!(
        lines.iter().any(|line| line.contains("client ls --json")),
        "watch_target must query `rex client ls --json`; calls:\n{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("block inspect -s block:01deadbeef block:01deadbeef --json")),
        "watch_target must inspect the block with -s <block> scoping; calls:\n{lines:#?}"
    );
}
