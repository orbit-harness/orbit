#![cfg(unix)]

//! E2E coverage for the `rex_block` wake transport against the documented Rex 1.0.1
//! protocol boundary (`crates/orbitd/src/transport/rex/README.md`).
//!
//! Exercises `RexBlockTransport` through the real `orbitd` tick pipeline using a mock
//! `ORBIT_REX_BIN`:
//! 1. Process liveness guards: `--autostart=false` + `-s <block>` always passed;
//!    `last_exit != null` -> `seat_offline`, agent harness on bare shell ->
//!    `seat_agent_exited`, failing `process` call -> `rex_block_unreachable`.
//! 2. `input_mode` no-echo deferral, `program_status` working/blocked deferral with
//!    live-PID owner cross-check (stale dead-PID records ignored), `done` settles and
//!    skips the 2-sample stability delay.
//! 3. 2-sample streaming stability deferral (`pane_streaming=true`), then post-submit
//!    unsent prompt retry with exactly 1 `send` and 2 `send-key enter` calls.
//! 4. Remote `-S <server>` forwarding on every call; `probe()` api_revision checks and
//!    server-stopped `rex version` fallback; `discover_seats()` via `ls --json` +
//!    per-session `block ls -s <sid> --json --short=false` (never `block ls -A --json`).
//! 5. Live read-only smoke against a real local `rex` server (graceful skip when Rex
//!    or its server is unavailable / sandbox blocks the socket), creating and always
//!    killing a disposable Rex session via an RAII guard.
//!
//! All scenarios serialize on `TEST_SERIAL` because they mutate process env vars.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::trust_root;
use orbit_core::v5::schema::{
    DecisionCard, ExecutionMode, InboxMessage, LivenessState, TaskStateV5,
};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, bind_role, list_sessions, set_task_execution_policy,
};
use orbitd::{
    EffectJournal, EffectRecord, EffectStatus, LaneConfig, LaneOutcome, RexBlockTransport,
    SeatModel, TickReport, TransportConfig, WakeTransport, WatchTarget, resolve_watch_target,
    run_tick,
};
use serde_json::Value;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);
static TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard {
    key: &'static str,
    old: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let old = std::env::var_os(key);
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe { std::env::set_var(key, value) };
        Self { key, old }
    }

    fn set_path(key: &'static str, path: &Path) -> Self {
        let old = std::env::var_os(key);
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe { std::env::set_var(key, path) };
        Self { key, old }
    }

    fn remove(key: &'static str) -> Self {
        let old = std::env::var_os(key);
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe { std::env::remove_var(key) };
        Self { key, old }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe {
            match &self.old {
                Some(val) => std::env::set_var(self.key, val),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

struct TempArea {
    base: PathBuf,
    root: PathBuf,
    trust_file: PathBuf,
    _config_guard: EnvGuard,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-rex-e2e-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&base).expect("create temp area");
        let base = fs::canonicalize(&base).expect("canonical temp area");
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create temp root");
        let root = fs::canonicalize(&root).expect("canonical temp root");
        let trust_file = base.join("trust.json");
        let config_dir = base.join("config");
        fs::create_dir_all(&config_dir).expect("create temp config dir");
        let config_guard = EnvGuard::set_path("ORBIT_CONFIG_DIR", &config_dir);
        Self {
            base,
            root,
            trust_file,
            _config_guard: config_guard,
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

fn create_task(root: &Path, task_id: &str) {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open rw storage");
    rw.create_task(CreateTaskRequest::simple(
        task_id,
        format!("rex transport fixture {task_id}"),
        "planner/p1",
    ))
    .expect("create task");
}

fn trust_root_file(area: &TempArea) {
    trust_root(
        area.root(),
        Some("rex transport e2e root".to_string()),
        Some(&area.trust_file),
    )
    .expect("trust root");
}

fn configure_always_on(area: &TempArea, task_id: &str, max_hops: u32, restart_limit: u32) {
    set_task_execution_policy(
        area.root(),
        task_id,
        "planner/p1",
        ExecutionMode::AlwaysOn,
        Some(max_hops),
        Some(restart_limit),
        Some(false),
        true,
        Some(&area.trust_file),
        5.0,
    )
    .expect("set always-on policy");
}

fn bind_rex_seat(
    area: &TempArea,
    task_id: &str,
    role: &str,
    session_id: &str,
    handle: &str,
    harness: Option<&str>,
    pid: Option<u32>,
) -> LivenessState {
    let record = bind_role(
        area.root(),
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: role.to_string(),
            session_id: session_id.to_string(),
            harness: harness.map(str::to_string),
            transport: TransportKind::RexBlock,
            handle: Some(handle.to_string()),
            acp_session_id: None,
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid,
            replace: false,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind rex seat");
    record.liveness
}

fn enqueue_wake(root: &Path, role: &str, task_id: &str, ticket_id: &str, summary: &str) {
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).expect("open ro storage");
    let state = ro.get_task(task_id).expect("read task state");
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open rw storage");
    rw.append_inbox(
        role,
        InboxMessage {
            id: ticket_id.to_string(),
            ts: now_board_timestamp(),
            task_id: task_id.to_string(),
            slice_id: None,
            from_actor: "planner/p1".to_string(),
            target_role: role.to_string(),
            kind: "wake".to_string(),
            summary: summary.to_string(),
            board_revision: state.board_revision,
            op_id: None,
        },
    )
    .expect("append wake ticket");
}

fn task_state(root: &Path, task_id: &str) -> TaskStateV5 {
    JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .expect("open ro storage")
        .get_task(task_id)
        .expect("get task state")
}

fn latest_effects(root: &Path) -> BTreeMap<String, EffectRecord> {
    let records = EffectJournal::read_all(root).expect("read effect journal");
    EffectJournal::latest_by_ticket(&records)
}

fn outcome_for<'a>(report: &'a TickReport, role: &str, ticket_id: &str) -> &'a LaneOutcome {
    report
        .lane_outcomes
        .iter()
        .find(|o| o.role == role && o.ticket_id == ticket_id)
        .unwrap_or_else(|| {
            panic!(
                "missing lane outcome role={role} ticket={ticket_id}; got {:?}",
                report.lane_outcomes
            )
        })
}

fn card_for<'a>(state: &'a TaskStateV5, card_id: &str) -> &'a DecisionCard {
    state
        .cards
        .iter()
        .find(|c| c.id == card_id)
        .unwrap_or_else(|| panic!("missing decision card {card_id}"))
}

fn lane_config(area: &TempArea, timeout_secs: f64) -> LaneConfig {
    LaneConfig::new(area.root())
        .with_trust_file(&area.trust_file)
        .with_timeout_secs(timeout_secs)
}

// ---------------------------------------------------------------------------
// Mock `rex` scripts
// ---------------------------------------------------------------------------

/// Universal mock Rex CLI serving state files from `state_dir`.
///
/// Every invocation is logged as `CALL|arg1|arg2...`; a missing leading
/// `--autostart=false` fails closed and appends `MISSING_AUTOSTART_FALSE`.
fn write_rex_mock(area: &TempArea, name: &str, state_dir: &Path, log: &Path, pid: u32) -> PathBuf {
    let template = r#"#!/bin/sh
STATE_DIR='__STATE_DIR__'
LOG='__LOG__'
PID='__PID__'
line="CALL"
for a in "$@"; do
  line="$line|$a"
done
printf '%s\n' "$line" >> "$LOG"
if [ "$1" != "--autostart=false" ]; then
  printf 'MISSING_AUTOSTART_FALSE\n' >> "$LOG"
  echo 'missing --autostart=false' >&2
  exit 3
fi
shift
if [ "$1" = "--timeout" ]; then shift 2; fi
if [ "$1" = "-S" ]; then shift 2; fi
cmd="$1"
shift
case "$cmd" in
  whoami)
    mode=$(cat "$STATE_DIR/mode" 2>/dev/null || echo ok)
    if [ "$mode" = "stopped" ]; then
      echo 'server not running' >&2
      exit 1
    fi
    if [ "$mode" = "old_rev" ]; then
      printf '{"rex_version":"0.9.0","api_revision":29,"session_count":1}\n'
    else
      printf '{"rex_version":"1.0.1","api_revision":31,"session_count":2}\n'
    fi
    ;;
  version)
    printf 'rex 1.0.1\ncommit: mock\n'
    ;;
  ls)
    if [ -f "$STATE_DIR/sessions" ]; then cat "$STATE_DIR/sessions"; else printf '{"sessions":[]}\n'; fi
    ;;
  block)
    sub="$1"
    shift
    case "$sub" in
      inspect)
        if [ -f "$STATE_DIR/inspect" ]; then cat "$STATE_DIR/inspect"; else printf '{"id":"block:01a2b3c4","session_id":"session:s1","window_id":"window:w1","label":"dev"}\n'; fi
        ;;
      ls)
        sid=""
        while [ $# -gt 0 ]; do
          case "$1" in
            -s) sid="$2"; shift 2 ;;
            *) shift ;;
          esac
        done
        if [ -f "$STATE_DIR/blocks_$sid" ]; then
          cat "$STATE_DIR/blocks_$sid"
        elif [ -f "$STATE_DIR/blocks" ]; then
          cat "$STATE_DIR/blocks"
        else
          printf '{"blocks":[]}\n'
        fi
        ;;
      call)
        sid=""
        bid=""
        method=""
        while [ $# -gt 0 ]; do
          case "$1" in
            -s) sid="$2"; shift 2 ;;
            -b) bid="$2"; shift 2 ;;
            *) method="$1"; shift ;;
          esac
        done
        case "$method" in
          process)
            if [ -f "$STATE_DIR/proc_$bid.fail" ]; then
              echo '{"error":"not_found"}' >&2
              exit 1
            fi
            if [ -f "$STATE_DIR/proc_$bid" ]; then
              cat "$STATE_DIR/proc_$bid"
            elif [ -f "$STATE_DIR/proc" ]; then
              cat "$STATE_DIR/proc"
            else
              printf '{"last_exit":null,"foreground":{"pid":%s,"name":"node","cwd":"/tmp/orbit-fixture"},"child":{"pid":%s,"name":"node"}}\n' "$PID" "$PID"
            fi
            ;;
          input_mode)
            if [ -f "$STATE_DIR/input_mode" ]; then cat "$STATE_DIR/input_mode"; else printf '{"echo":true,"canonical":true,"signals":true}\n'; fi
            ;;
          program_status)
            if [ -f "$STATE_DIR/program_status" ]; then cat "$STATE_DIR/program_status"; else printf '{"records":[]}\n'; fi
            ;;
        esac
        ;;
    esac
    ;;
  capture)
    if [ -f "$STATE_DIR/capture" ]; then cat "$STATE_DIR/capture"; else printf '> '; fi
    ;;
  send)
    : > "$STATE_DIR/sent"
    ;;
  send-key)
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
        .replace("__PID__", &pid.to_string());
    area.write_script(name, &body)
}

/// Mock Rex CLI dedicated to streaming stability + single-retry-Enter capture flows.
fn write_rex_retry_mock(
    area: &TempArea,
    name: &str,
    state_dir: &Path,
    log: &Path,
    pid: u32,
) -> PathBuf {
    let template = r#"#!/bin/sh
STATE_DIR='__STATE_DIR__'
LOG='__LOG__'
PID='__PID__'
line="CALL"
for a in "$@"; do
  line="$line|$a"
done
printf '%s\n' "$line" >> "$LOG"
if [ "$1" != "--autostart=false" ]; then
  printf 'MISSING_AUTOSTART_FALSE\n' >> "$LOG"
  echo 'missing --autostart=false' >&2
  exit 3
fi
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
            printf '{"last_exit":null,"foreground":{"pid":%s,"name":"node","cwd":"/tmp/orbit-fixture"},"child":{"pid":%s,"name":"node"}}\n' "$PID" "$PID"
            ;;
          input_mode)
            printf '{"echo":true,"canonical":true,"signals":true}\n'
            ;;
          program_status)
            printf '{"records":[]}\n'
            ;;
        esac
        ;;
    esac
    ;;
  capture)
    mode=$(cat "$STATE_DIR/mode" 2>/dev/null || echo stream)
    if [ "$mode" = "stream" ]; then
      n=$(cat "$STATE_DIR/counter" 2>/dev/null || echo 0)
      n=$((n + 1))
      printf '%s\n' "$n" > "$STATE_DIR/counter"
      printf 'stream line %s\n> ' "$n"
    else
      if [ -f "$STATE_DIR/sent" ]; then cat "$STATE_DIR/after_capture"; else cat "$STATE_DIR/pre_capture"; fi
    fi
    ;;
  send)
    : > "$STATE_DIR/sent"
    ;;
  send-key)
    ;;
esac
exit 0
"#;
    let body = template
        .replace("__STATE_DIR__", &state_dir.display().to_string())
        .replace("__LOG__", &log.display().to_string())
        .replace("__PID__", &pid.to_string());
    area.write_script(name, &body)
}

// ---------------------------------------------------------------------------
// Rex call-log helpers
// ---------------------------------------------------------------------------

fn rex_calls(log: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            line.strip_prefix("CALL|")
                .map(|rest| rest.split('|').map(str::to_string).collect())
        })
        .collect()
}

/// Slice of `call` after `--autostart=false --timeout <dur> [-S <server>]`.
fn rex_tail(call: &[String]) -> &[String] {
    let mut idx = 3usize;
    if call.get(idx).map(String::as_str) == Some("-S") {
        idx += 2;
    }
    call.get(idx..).unwrap_or(&[])
}

fn flag_value<'a>(call: &'a [String], flag: &str) -> Option<&'a str> {
    rex_tail(call)
        .windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn assert_all_calls_autostart(calls: &[Vec<String>]) {
    for call in calls {
        assert_eq!(
            call.first().map(String::as_str),
            Some("--autostart=false"),
            "every rex invocation must pass --autostart=false: {call:?}"
        );
        assert_eq!(
            call.get(1).map(String::as_str),
            Some("--timeout"),
            "every rex invocation must pass --timeout <ms>: {call:?}"
        );
    }
}

fn assert_no_send_calls(calls: &[Vec<String>]) {
    for call in calls {
        let tail = rex_tail(call);
        assert_ne!(
            tail.first().map(String::as_str),
            Some("send"),
            "unexpected rex send call: {call:?}"
        );
        assert_ne!(
            tail.first().map(String::as_str),
            Some("send-key"),
            "unexpected rex send-key call: {call:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Scenario 1: process guards (offline / bare shell / unreachable)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rex_process_guards_offline_and_bare_shell_agent_exited() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("guards");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();

    let state_dir = area.base.join("rex_state");
    fs::create_dir_all(&state_dir).expect("create rex state dir");
    let log = area.base.join("rex_calls.log");
    let mock = write_rex_mock(&area, "mock_rex_guards.sh", &state_dir, &log, live_pid);
    let _rex_env = EnvGuard::set_path("ORBIT_REX_BIN", &mock);

    // 1. Process exited (`last_exit` non-null) -> FailedClosed seat_offline.
    create_task(root, "rex_offline_task");
    configure_always_on(&area, "rex_offline_task", 10, 2);
    fs::write(
        state_dir.join("proc_block:offline01"),
        format!(
            r#"{{"last_exit":{{"code":0}},"foreground":{{"pid":{live_pid},"name":"node","cwd":"/tmp/orbit-fixture"}}}}"#
        ),
    )
    .expect("write offline process state");
    assert_eq!(
        bind_rex_seat(
            &area,
            "rex_offline_task",
            "executor",
            "executor/rex-offline",
            "rex://block:offline01",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "rex_offline_task",
        "wake_rex_offline",
        "rex process exited",
    );

    // 2. Agent harness (`pi`) with foreground back to bare shell (zsh) -> seat_agent_exited.
    create_task(root, "rex_shell_task");
    configure_always_on(&area, "rex_shell_task", 10, 2);
    fs::write(
        state_dir.join("proc_block:shell02"),
        format!(
            r#"{{"last_exit":null,"foreground":{{"pid":{live_pid},"name":"zsh","argv0":"-zsh","cwd":"/tmp/orbit-fixture"}},"child":{{"pid":{live_pid},"name":"zsh"}}}}"#
        ),
    )
    .expect("write bare shell process state");
    assert_eq!(
        bind_rex_seat(
            &area,
            "rex_shell_task",
            "planner",
            "planner/rex-shell",
            "rex://block:shell02",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "planner",
        "rex_shell_task",
        "wake_rex_shell",
        "rex agent exited to bare shell",
    );

    // 3. `process` call fails with not_found -> seat_offline... no: rex_block_unreachable.
    create_task(root, "rex_unreachable_task");
    configure_always_on(&area, "rex_unreachable_task", 10, 2);
    fs::write(state_dir.join("proc_block:missing03.fail"), "not_found")
        .expect("write unreachable marker");
    assert_eq!(
        bind_rex_seat(
            &area,
            "rex_unreachable_task",
            "reviewer",
            "reviewer/rex-missing",
            "rex://block:missing03",
            None,
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "reviewer",
        "rex_unreachable_task",
        "wake_rex_missing",
        "rex block not found",
    );

    let cfg = lane_config(&area, 4.0);
    let report = run_tick(&cfg).await.expect("rex guards tick");

    let offline = outcome_for(&report, "executor", "wake_rex_offline");
    assert_eq!(offline.status, EffectStatus::Failed);
    let offline_card_id = offline
        .card_id
        .clone()
        .expect("offline seat_offline Decision Card");
    let offline_state = task_state(root, "rex_offline_task");
    let offline_card = card_for(&offline_state, &offline_card_id);
    assert!(
        offline_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:seat_offline"),
        "unexpected offline card refs: {:?}",
        offline_card.context_refs
    );

    let shell = outcome_for(&report, "planner", "wake_rex_shell");
    assert_eq!(shell.status, EffectStatus::Failed);
    let shell_card_id = shell
        .card_id
        .clone()
        .expect("bare shell seat_agent_exited Decision Card");
    let shell_state = task_state(root, "rex_shell_task");
    let shell_card = card_for(&shell_state, &shell_card_id);
    assert!(
        shell_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:seat_agent_exited"),
        "unexpected bare-shell card refs: {:?}",
        shell_card.context_refs
    );

    let missing = outcome_for(&report, "reviewer", "wake_rex_missing");
    assert_eq!(missing.status, EffectStatus::Failed);
    let missing_card_id = missing
        .card_id
        .clone()
        .expect("unreachable rex_block_unreachable Decision Card");
    let missing_state = task_state(root, "rex_unreachable_task");
    let missing_card = card_for(&missing_state, &missing_card_id);
    assert!(
        missing_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:rex_block_unreachable"),
        "unexpected unreachable card refs: {:?}",
        missing_card.context_refs
    );

    let calls = rex_calls(&log);
    assert_all_calls_autostart(&calls);
    assert_no_send_calls(&calls);
    assert!(
        !fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("MISSING_AUTOSTART_FALSE"),
        "mock observed an invocation without --autostart=false"
    );
    assert_eq!(
        calls.len(),
        3,
        "expected exactly one process probe per block (all fail at Layer 1): {calls:?}"
    );
    for call in &calls {
        let tail = rex_tail(call);
        assert_eq!(
            tail.first().map(String::as_str),
            Some("block"),
            "expected block call: {call:?}"
        );
        assert_eq!(
            tail.last().map(String::as_str),
            Some("process"),
            "expected process method: {call:?}"
        );
    }
    // Every block call must carry `-s <block_id>` AND `-b <block_id>` with matching ids.
    let blocks_seen: Vec<String> = calls
        .iter()
        .map(|call| {
            let sid = flag_value(call, "-s")
                .unwrap_or_else(|| panic!("block call missing -s <block>: {call:?}"));
            let bid = flag_value(call, "-b")
                .unwrap_or_else(|| panic!("block call missing -b <block>: {call:?}"));
            assert_eq!(
                sid, bid,
                "session-scoping -s must match -b block id: {call:?}"
            );
            sid.to_string()
        })
        .collect();
    for expected in ["block:offline01", "block:shell02", "block:missing03"] {
        assert!(
            blocks_seen.iter().any(|b| b == expected),
            "expected a process probe for {expected}; saw {blocks_seen:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Scenario 2: input_mode no-echo + program_status defer, stale owner ignored
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rex_input_mode_no_echo_and_program_status_defer_then_deliver() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("osc");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();
    let block_id = "block:01a2b3c4";
    let handle = format!("rex://{block_id}");

    let state_dir = area.base.join("rex_state");
    fs::create_dir_all(&state_dir).expect("create rex state dir");
    fs::write(state_dir.join("capture"), "> ").expect("write clean capture");
    let log = area.base.join("rex_calls.log");
    let mock = write_rex_mock(&area, "mock_rex_osc.sh", &state_dir, &log, live_pid);
    let _rex_env = EnvGuard::set_path("ORBIT_REX_BIN", &mock);

    create_task(root, "rex_osc_task");
    configure_always_on(&area, "rex_osc_task", 10, 2);
    assert_eq!(
        bind_rex_seat(
            &area,
            "rex_osc_task",
            "executor",
            "executor/rex-osc",
            &handle,
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "rex_osc_task",
        "wake_rex_osc",
        "rex readiness layers",
    );
    let cfg = lane_config(&area, 4.0);

    // 1. No-echo canonical password prompt -> Deferred rex_no_echo_prompt=true.
    fs::write(
        state_dir.join("input_mode"),
        r#"{"echo": false, "canonical": true, "signals": true}"#,
    )
    .expect("write no-echo input_mode");
    let no_echo_report = run_tick(&cfg).await.expect("no-echo tick");
    let no_echo_out = outcome_for(&no_echo_report, "executor", "wake_rex_osc");
    assert_eq!(no_echo_out.status, EffectStatus::Deferred);
    assert!(
        no_echo_out.detail.contains("rex_no_echo_prompt=true"),
        "unexpected no-echo deferral detail: {}",
        no_echo_out.detail
    );
    let calls = rex_calls(&log);
    assert_all_calls_autostart(&calls);
    assert_no_send_calls(&calls);
    assert_eq!(
        latest_effects(root)["wake_rex_osc"].status,
        EffectStatus::Deferred
    );

    // 2. Normal input_mode, program_status=working with live owner PID -> Deferred busy.
    fs::write(
        state_dir.join("input_mode"),
        r#"{"echo": true, "canonical": true, "signals": true}"#,
    )
    .expect("write normal input_mode");
    fs::write(
        state_dir.join("program_status"),
        format!(
            r#"{{"records":[{{"id":"task/1","state":"working","owner":{{"pid":{live_pid},"name":"node"}}}}]}}"#
        ),
    )
    .expect("write working program_status");
    let working_report = run_tick(&cfg).await.expect("working tick");
    let working_out = outcome_for(&working_report, "executor", "wake_rex_osc");
    assert_eq!(working_out.status, EffectStatus::Deferred);
    assert!(
        working_out.detail.contains("rex_program_status_busy=true"),
        "unexpected working deferral detail: {}",
        working_out.detail
    );
    assert_no_send_calls(&rex_calls(&log));

    // 3. program_status=blocked (permission) -> Deferred with kind/msg surfaced.
    fs::write(
        state_dir.join("program_status"),
        format!(
            r#"{{"records":[{{"id":"task/1","state":"blocked","kind":"permission","msg":"Approve?","owner":{{"pid":{live_pid},"name":"node"}}}}]}}"#
        ),
    )
    .expect("write blocked program_status");
    let blocked_report = run_tick(&cfg).await.expect("blocked tick");
    let blocked_out = outcome_for(&blocked_report, "executor", "wake_rex_osc");
    assert_eq!(blocked_out.status, EffectStatus::Deferred);
    assert!(
        blocked_out.detail.contains("rex_program_status_busy=true"),
        "unexpected blocked deferral detail: {}",
        blocked_out.detail
    );
    assert!(
        blocked_out.detail.contains("state=blocked")
            && blocked_out.detail.contains("kind=permission")
            && blocked_out.detail.contains("msg=Approve?"),
        "blocked detail must surface state/kind/msg: {}",
        blocked_out.detail
    );
    assert_no_send_calls(&rex_calls(&log));

    // 4. done record + stale working owned by dead PID 99999 (ignored) -> Delivered.
    fs::write(
        state_dir.join("program_status"),
        format!(
            r#"{{"records":[{{"id":"stale/1","state":"working","owner":{{"pid":99999,"name":"zsh"}}}},{{"id":"task/1","state":"done","owner":{{"pid":{live_pid},"name":"node"}}}}]}}"#
        ),
    )
    .expect("write done + stale program_status");
    let done_report = run_tick(&cfg).await.expect("done tick");
    let done_out = outcome_for(&done_report, "executor", "wake_rex_osc");
    assert_eq!(done_out.status, EffectStatus::Delivered);
    assert_eq!(done_out.transport, "rex_block");
    assert!(
        done_out.detail.contains("injected wake prompt"),
        "unexpected delivered detail: {}",
        done_out.detail
    );
    assert!(
        !done_out.detail.contains("retried Enter"),
        "clean capture must not retry Enter: {}",
        done_out.detail
    );
    assert!(done_out.card_id.is_none());

    let calls = rex_calls(&log);
    assert_all_calls_autostart(&calls);
    let sends: Vec<&Vec<String>> = calls
        .iter()
        .filter(|c| rex_tail(c).first().map(String::as_str) == Some("send"))
        .collect();
    let send_keys: Vec<&Vec<String>> = calls
        .iter()
        .filter(|c| rex_tail(c).first().map(String::as_str) == Some("send-key"))
        .collect();
    let captures: Vec<&Vec<String>> = calls
        .iter()
        .filter(|c| rex_tail(c).first().map(String::as_str) == Some("capture"))
        .collect();
    assert_eq!(sends.len(), 1, "expected exactly one rex send: {calls:?}");
    assert_eq!(
        send_keys.len(),
        1,
        "expected exactly one rex send-key enter: {calls:?}"
    );
    assert_eq!(
        send_keys[0].last().map(String::as_str),
        Some("enter"),
        "send-key must submit enter: {:?}",
        send_keys[0]
    );
    assert_eq!(
        flag_value(sends[0], "-s"),
        Some(block_id),
        "send must be session-scoped with -s <block>: {:?}",
        sends[0]
    );
    assert_eq!(
        flag_value(sends[0], "-b"),
        Some(block_id),
        "send must target -b <block>: {:?}",
        sends[0]
    );
    let send_tail = rex_tail(sends[0]);
    assert_eq!(
        send_tail.get(5).map(String::as_str),
        Some("--"),
        "send must pass -- before the literal prompt: {send_tail:?}"
    );
    assert!(
        send_tail[6].contains("[Orbit wake task=rex_osc_task role=executor"),
        "literal prompt missing wake header: {:?}",
        send_tail[6]
    );
    assert!(
        !send_tail[6].contains('\n'),
        "literal prompt must be single-line: {:?}",
        send_tail[6]
    );
    assert_eq!(
        send_keys[0].iter().map(String::as_str).collect::<Vec<_>>(),
        vec![
            "--autostart=false",
            "--timeout",
            send_keys[0][2].as_str(),
            "send-key",
            "-s",
            block_id,
            "-b",
            block_id,
            "enter",
        ],
        "unexpected send-key argv: {:?}",
        send_keys[0]
    );
    assert_eq!(
        captures.len(),
        2,
        "with a settled OSC `done` status, Layer 5 stability sampling must be skipped (readiness + post-submit capture only): {calls:?}"
    );
    assert_eq!(
        latest_effects(root)["wake_rex_osc"].status,
        EffectStatus::Delivered
    );
}

// ---------------------------------------------------------------------------
// Scenario 3: streaming stability deferral + single retry Enter in Pi box
// ---------------------------------------------------------------------------

const PI_IDLE_BOX: &str = "\
Turn took 3m 41s
────────────────────────────────────────
│
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main
 8.7%/1.0M (auto) | $0.071";

const PI_UNSENT_WAKE_BOX: &str = "\
Turn took 3m 41s
────────────────────────────────────────
│ [Orbit wake task=rex_retry_task role=executor from=planner/p1] Read .orbit/tasks/rex_retry_task/state.md
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main
 8.7%/1.0M (auto) | $0.071";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rex_streaming_stability_and_single_retry_enter() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("streaming-retry");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();
    let block_id = "block:01a2b3c4";
    let handle = format!("rex://{block_id}");

    let state_dir = area.base.join("rex_state");
    fs::create_dir_all(&state_dir).expect("create rex state dir");
    fs::write(state_dir.join("mode"), "stream\n").expect("write stream mode");
    fs::write(state_dir.join("pre_capture"), PI_IDLE_BOX).expect("write clean pi box");
    fs::write(state_dir.join("after_capture"), PI_UNSENT_WAKE_BOX)
        .expect("write unsent wake pi box");
    let log = area.base.join("rex_calls.log");
    let mock = write_rex_retry_mock(&area, "mock_rex_retry.sh", &state_dir, &log, live_pid);

    let _stability_env = EnvGuard::set("ORBIT_REX_STABILITY_MS", "80");
    let _submit_env = EnvGuard::set("ORBIT_REX_SUBMIT_DELAY_MS", "20");
    let _verify_env = EnvGuard::set("ORBIT_REX_VERIFY_DELAY_MS", "30");
    let _rex_env = EnvGuard::set_path("ORBIT_REX_BIN", &mock);

    create_task(root, "rex_retry_task");
    configure_always_on(&area, "rex_retry_task", 10, 2);
    assert_eq!(
        bind_rex_seat(
            &area,
            "rex_retry_task",
            "executor",
            "executor/rex-retry",
            &handle,
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "rex_retry_task",
        "wake_rex_retry",
        "rex retry enter guard",
    );
    let cfg = lane_config(&area, 4.0);

    // Tick 1: two captures differ (`stream line 1` vs `stream line 2`) -> Deferred.
    let streaming_report = run_tick(&cfg).await.expect("streaming tick");
    let streaming_out = outcome_for(&streaming_report, "executor", "wake_rex_retry");
    assert_eq!(streaming_out.status, EffectStatus::Deferred);
    assert!(
        streaming_out.detail.contains("pane_streaming=true"),
        "unexpected streaming deferral detail: {}",
        streaming_out.detail
    );
    let calls = rex_calls(&log);
    assert_all_calls_autostart(&calls);
    assert_no_send_calls(&calls);
    let counter: u32 = fs::read_to_string(state_dir.join("counter"))
        .expect("counter file")
        .trim()
        .parse()
        .expect("counter numeric");
    assert_eq!(counter, 2, "tick 1 must sample capture-pane twice");
    assert_eq!(
        latest_effects(root)["wake_rex_retry"].status,
        EffectStatus::Deferred
    );

    // Tick 2: captures settle cleanly; post-submit capture still holds the prompt
    // inside the Pi bordered input box -> exactly one retry Enter (no re-typed text).
    fs::write(state_dir.join("mode"), "retry\n").expect("write retry mode");
    let retry_report = run_tick(&cfg).await.expect("retry enter tick");
    let retry_out = outcome_for(&retry_report, "executor", "wake_rex_retry");
    assert_eq!(retry_out.status, EffectStatus::Delivered);
    assert!(
        retry_out.detail.contains("retried Enter once"),
        "delivery detail must mention the single Enter retry: {}",
        retry_out.detail
    );
    assert!(retry_out.card_id.is_none());
    assert!(
        latest_effects(root)["wake_rex_retry"]
            .detail
            .contains("retried Enter once"),
        "effect journal detail must record the Enter retry: {}",
        latest_effects(root)["wake_rex_retry"].detail
    );

    let calls = rex_calls(&log);
    assert_all_calls_autostart(&calls);
    let sends: Vec<&Vec<String>> = calls
        .iter()
        .filter(|c| rex_tail(c).first().map(String::as_str) == Some("send"))
        .collect();
    let send_keys: Vec<&Vec<String>> = calls
        .iter()
        .filter(|c| rex_tail(c).first().map(String::as_str) == Some("send-key"))
        .collect();
    assert_eq!(
        sends.len(),
        1,
        "prompt text must be sent exactly once across both ticks: {calls:?}"
    );
    assert_eq!(
        send_keys.len(),
        2,
        "expected first Enter + exactly one retry Enter: {calls:?}"
    );
    let send_tail = rex_tail(sends[0]);
    assert_eq!(
        send_tail.first().map(String::as_str),
        Some("send"),
        "unexpected send tail: {send_tail:?}"
    );
    assert_eq!(
        flag_value(sends[0], "-s"),
        Some(block_id),
        "send must pass -s <block>: {:?}",
        sends[0]
    );
    assert_eq!(
        flag_value(sends[0], "-b"),
        Some(block_id),
        "send must pass -b <block>: {:?}",
        sends[0]
    );
    assert_eq!(
        send_tail.get(5).map(String::as_str),
        Some("--"),
        "send must separate literal prompt with --: {send_tail:?}"
    );
    assert!(
        send_tail[6].contains("[Orbit wake task=rex_retry_task role=executor"),
        "literal prompt missing wake header: {:?}",
        send_tail[6]
    );
    assert!(
        send_tail[6].contains("rex retry enter guard"),
        "literal prompt missing summary: {:?}",
        send_tail[6]
    );
    for enter in &send_keys {
        let tail = rex_tail(enter);
        assert_eq!(
            tail,
            args(&["send-key", "-s", block_id, "-b", block_id, "enter"]),
            "unexpected send-key argv: {enter:?}"
        );
    }
    let send_index = calls
        .iter()
        .position(|c| rex_tail(c).first().map(String::as_str) == Some("send"))
        .expect("send call index");
    let enter_indices: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| rex_tail(c).first().map(String::as_str) == Some("send-key"))
        .map(|(i, _)| i)
        .collect();
    assert!(
        send_index < enter_indices[0] && enter_indices[0] < enter_indices[1],
        "order must be send -> enter -> retry enter: {calls:?}"
    );
    assert_eq!(
        latest_effects(root)["wake_rex_retry"].status,
        EffectStatus::Delivered
    );
}

// ---------------------------------------------------------------------------
// Scenario 4: remote -S forwarding + probe/discover contracts
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rex_remote_server_flag_and_probe_discover() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("remote-probe");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();
    let block_id = "block:remote01";
    let server = "devbox.ts.net";
    let handle = format!("rex://{block_id}@{server}");

    let state_dir = area.base.join("rex_state");
    fs::create_dir_all(&state_dir).expect("create rex state dir");
    let log = area.base.join("rex_calls.log");
    let mock = write_rex_mock(&area, "mock_rex_remote.sh", &state_dir, &log, live_pid);

    let _stability_env = EnvGuard::set("ORBIT_REX_STABILITY_MS", "0");
    let _submit_env = EnvGuard::set("ORBIT_REX_SUBMIT_DELAY_MS", "10");
    let _verify_env = EnvGuard::set("ORBIT_REX_VERIFY_DELAY_MS", "30");
    let _rex_env = EnvGuard::set_path("ORBIT_REX_BIN", &mock);
    let _rex_block_env = EnvGuard::remove("REX_BLOCK");

    // --- Part A: remote `-S <server>` forwarded on every call ---
    create_task(root, "rex_remote_task");
    configure_always_on(&area, "rex_remote_task", 10, 2);
    assert_eq!(
        bind_rex_seat(
            &area,
            "rex_remote_task",
            "executor",
            "executor/rex-remote",
            &handle,
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "rex_remote_task",
        "wake_rex_remote",
        "remote server forwarding",
    );
    let cfg = lane_config(&area, 4.0);
    let report = run_tick(&cfg).await.expect("remote rex tick");
    let outcome = outcome_for(&report, "executor", "wake_rex_remote");
    assert_eq!(
        outcome.status,
        EffectStatus::Delivered,
        "remote rex delivery failed: {}",
        outcome.detail
    );

    let calls = rex_calls(&log);
    assert_all_calls_autostart(&calls);
    assert!(
        !fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("MISSING_AUTOSTART_FALSE"),
        "mock observed an invocation without --autostart=false"
    );
    assert_eq!(
        calls.len(),
        7,
        "expected process + input_mode + program_status + 2 captures + send + send-key: {calls:?}"
    );
    for call in &calls {
        assert_eq!(
            call.get(3).map(String::as_str),
            Some("-S"),
            "every rex invocation must forward -S for a remote handle: {call:?}"
        );
        assert_eq!(
            call.get(4).map(String::as_str),
            Some(server),
            "every rex invocation must forward the remote server host: {call:?}"
        );
        assert!(
            matches!(
                call.get(5).map(String::as_str),
                Some("block" | "capture" | "send" | "send-key")
            ),
            "unexpected tail after -S {server}: {call:?}"
        );
        assert_eq!(
            flag_value(call, "-s"),
            Some(block_id),
            "every remote block call must pass -s <block>: {call:?}"
        );
        assert_eq!(
            flag_value(call, "-b"),
            Some(block_id),
            "every remote block call must pass -b <block>: {call:?}"
        );
    }
    let tails: Vec<Vec<String>> = calls.iter().map(|c| rex_tail(c).to_vec()).collect();
    assert_eq!(
        tails
            .iter()
            .filter(|t| *t == &args(&["block", "call", "-s", block_id, "-b", block_id, "process",]))
            .count(),
        1,
        "expected one process call: {tails:?}"
    );
    assert_eq!(
        tails
            .iter()
            .filter(|t| *t
                == &args(&[
                    "block",
                    "call",
                    "-s",
                    block_id,
                    "-b",
                    block_id,
                    "input_mode",
                ]))
            .count(),
        1,
        "expected one input_mode call: {tails:?}"
    );
    assert_eq!(
        tails
            .iter()
            .filter(|t| *t
                == &args(&[
                    "block",
                    "call",
                    "-s",
                    block_id,
                    "-b",
                    block_id,
                    "program_status",
                ]))
            .count(),
        1,
        "expected one program_status call: {tails:?}"
    );
    let expected_capture = args(&[
        "capture", "-s", block_id, "-b", block_id, "--trim", "--unwrap",
    ]);
    assert_eq!(
        tails.iter().filter(|t| *t == &expected_capture).count(),
        2,
        "expected readiness capture + post-submit verify capture: {tails:?}"
    );
    let expected_send_prefix = args(&["send", "-s", block_id, "-b", block_id, "--"]);
    let send_tail = tails
        .iter()
        .find(|t| t.first().map(String::as_str) == Some("send"))
        .expect("remote send call");
    assert_eq!(&send_tail[..6], expected_send_prefix.as_slice());
    assert!(
        send_tail[6].contains("[Orbit wake task=rex_remote_task role=executor"),
        "remote send prompt missing wake header: {:?}",
        send_tail[6]
    );
    let expected_send_key = args(&["send-key", "-s", block_id, "-b", block_id, "enter"]);
    assert_eq!(
        tails.iter().filter(|t| *t == &expected_send_key).count(),
        1,
        "expected one send-key enter call: {tails:?}"
    );

    // --- Part B: probe() + discover_seats() ---
    fs::write(&log, "").expect("clear rex call log");
    let transport = RexBlockTransport;
    let transport_cfg = TransportConfig::default();

    // probe: live server with api_revision 31.
    let probe_ok = transport.probe(&transport_cfg).await;
    assert_eq!(probe_ok.transport, TransportKind::RexBlock);
    assert_eq!(probe_ok.seat_model, SeatModel::InteractiveTerminal);
    assert!(
        probe_ok.available,
        "probe should be available: {probe_ok:?}"
    );
    assert_eq!(
        probe_ok.version.as_deref(),
        Some("rex 1.0.1 (api_revision 31)"),
        "unexpected probe version: {probe_ok:?}"
    );
    assert!(
        probe_ok.detail.contains("Rex server live"),
        "unexpected probe detail: {}",
        probe_ok.detail
    );

    // probe: older api_revision warns but stays available.
    fs::write(state_dir.join("mode"), "old_rev\n").expect("write old_rev mode");
    let probe_old = transport.probe(&transport_cfg).await;
    assert!(probe_old.available);
    assert_eq!(probe_old.seat_model, SeatModel::InteractiveTerminal);
    assert_eq!(
        probe_old.version.as_deref(),
        Some("rex 0.9.0 (api_revision 29)"),
        "unexpected old-rev probe version: {probe_old:?}"
    );
    assert!(
        probe_old
            .detail
            .contains("api_revision 29 < recommended 31"),
        "older api_revision must be surfaced: {}",
        probe_old.detail
    );

    // probe: server stopped -> fallback to `rex version`, available=false.
    fs::write(state_dir.join("mode"), "stopped\n").expect("write stopped mode");
    let probe_stopped = transport.probe(&transport_cfg).await;
    assert!(
        !probe_stopped.available,
        "stopped server must be unavailable: {probe_stopped:?}"
    );
    assert_eq!(probe_stopped.transport, TransportKind::RexBlock);
    assert_eq!(probe_stopped.seat_model, SeatModel::InteractiveTerminal);
    assert_eq!(
        probe_stopped.version.as_deref(),
        Some("rex 1.0.1"),
        "server-stopped probe must fall back to `rex version`: {probe_stopped:?}"
    );
    assert!(
        probe_stopped.detail.contains("Rex server unavailable")
            && probe_stopped.detail.contains("server not running"),
        "unexpected stopped probe detail: {}",
        probe_stopped.detail
    );

    // discover_seats: enumerate `ls --json` then per-session `block ls -s ... --json --short=false`.
    fs::remove_file(state_dir.join("mode")).expect("remove mode override");
    fs::write(
        state_dir.join("sessions"),
        r#"{"sessions":[{"session_id":"session:s1","label":"work"},{"session_id":"session:s2","label":"empty"}]}"#,
    )
    .expect("write sessions fixture");
    fs::write(
        state_dir.join("blocks_session:s1"),
        r#"{"blocks":[{"block_id":"block:term1","creator_name":"com.superlogical.terminal","placement":"placed","label":"shell"},{"block_id":"block:notterm","creator_name":"com.other","placement":"placed","label":"other"},{"block_id":"block:closed1","creator_name":"com.superlogical.terminal","placement":"closed","label":"gone"}]}"#,
    )
    .expect("write session s1 blocks fixture");
    fs::write(state_dir.join("blocks_session:s2"), r#"{"blocks":[]}"#)
        .expect("write session s2 blocks fixture");
    fs::write(
        state_dir.join("proc_block:term1"),
        format!(
            r#"{{"last_exit":null,"foreground":{{"pid":{live_pid},"name":"node","cwd":"/repo"}},"child":{{"pid":{live_pid},"name":"node"}}}}"#
        ),
    )
    .expect("write proc fixture for term1");

    let seats = transport.discover_seats(&transport_cfg).await;
    assert_eq!(
        seats.len(),
        1,
        "only the open terminal block from session s1 should be discovered: {seats:?}"
    );
    let seat = &seats[0];
    assert_eq!(seat.transport, TransportKind::RexBlock);
    assert_eq!(seat.handle, "rex://block:term1");
    assert_eq!(seat.pid, Some(live_pid));
    assert_eq!(seat.cwd.as_deref(), Some("/repo"));
    assert_eq!(
        seat.label, "work / shell (block:term1, node)",
        "unexpected seat label"
    );
    assert!(!seat.is_current);

    let calls = rex_calls(&log);
    assert_all_calls_autostart(&calls);
    assert!(
        !fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("MISSING_AUTOSTART_FALSE"),
        "mock observed an invocation without --autostart=false"
    );
    let tails: Vec<Vec<String>> = calls.iter().map(|c| rex_tail(c).to_vec()).collect();
    assert!(
        tails.iter().any(|t| t == &args(&["whoami", "--json"])),
        "probe must call whoami --json: {tails:?}"
    );
    assert!(
        tails.iter().any(|t| t == &args(&["version"])),
        "stopped probe must fall back to rex version: {tails:?}"
    );
    assert!(
        tails.iter().any(|t| t == &args(&["ls", "--json"])),
        "discover_seats must enumerate sessions via ls --json: {tails:?}"
    );
    assert!(
        tails
            .iter()
            .any(|t| t == &args(&["block", "ls", "-s", "session:s1", "--json", "--short=false"])),
        "discover_seats must list blocks per session: {tails:?}"
    );
    assert!(
        tails
            .iter()
            .any(|t| t == &args(&["block", "ls", "-s", "session:s2", "--json", "--short=false"])),
        "discover_seats must list blocks for every session: {tails:?}"
    );
    assert!(
        tails.iter().any(|t| t
            == &args(&[
                "block",
                "call",
                "-s",
                "session:s1",
                "-b",
                "block:term1",
                "process",
            ])),
        "discover_seats must resolve process info with -s <session> -b <block>: {tails:?}"
    );
    assert_eq!(
        tails
            .iter()
            .filter(|t| t.first().map(String::as_str) == Some("block")
                && t.get(1).map(String::as_str) == Some("call"))
            .count(),
        1,
        "only the open terminal block should get a process probe: {tails:?}"
    );
    for tail in &tails {
        assert!(
            !tail.iter().any(|a| a == "-A" || a == "--all"),
            "discover_seats must never call `block ls -A/--all --json` (rejected by real rex): {tail:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Scenario 5: live real Rex server smoke (graceful skip when unavailable)
// ---------------------------------------------------------------------------

fn resolve_bin_on_path(name: &str) -> Option<PathBuf> {
    let out = Command::new("sh")
        .args(["-c", &format!("command -v {name}")])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

struct RexSessionGuard {
    rex_bin: PathBuf,
    session_id: String,
}

impl Drop for RexSessionGuard {
    fn drop(&mut self) {
        let _ = Command::new(&self.rex_bin)
            .args([
                "--autostart=false",
                "--timeout",
                "5s",
                "kill",
                &self.session_id,
            ])
            .output();
    }
}

fn rex_session_ids(rex_bin: &Path) -> Option<Vec<String>> {
    let out = Command::new(rex_bin)
        .args(["--autostart=false", "--timeout", "3s", "ls", "--json"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let value: Value = serde_json::from_slice(&out.stdout).ok()?;
    Some(
        value["sessions"]
            .as_array()?
            .iter()
            .filter_map(|s| s["session_id"].as_str().map(str::to_string))
            .collect(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rex_live_server_smoke_if_available() {
    let _serial = TEST_SERIAL.lock().await;
    let Some(rex_bin) = resolve_bin_on_path("rex") else {
        eprintln!("SKIP rex_live_server_smoke_if_available: `rex` not found on PATH");
        return;
    };
    let rex_cfg = TransportConfig {
        rex_bin: Some(rex_bin.to_string_lossy().to_string()),
        ..Default::default()
    };
    let transport = RexBlockTransport;
    let probe = transport.probe(&rex_cfg).await;
    if !probe.available {
        eprintln!(
            "SKIP rex_live_server_smoke_if_available: read-only probe unavailable ({})",
            probe.detail
        );
        return;
    }

    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let label = format!("orbit-rex-e2e-{}-{seq}", std::process::id());
    let create = Command::new(&rex_bin)
        .args([
            "--autostart=false",
            "--timeout",
            "5s",
            "new",
            &label,
            "-c",
            "/tmp",
            "--json",
        ])
        .output()
        .expect("run rex new");
    if !create.status.success() {
        let stderr = String::from_utf8_lossy(&create.stderr).trim().to_string();
        if stderr.contains("Operation not permitted")
            || stderr.contains("Permission denied")
            || stderr.contains("server not running")
            || stderr.contains("connection refused")
        {
            eprintln!(
                "SKIP rex_live_server_smoke_if_available: rex server/socket unavailable ({stderr})"
            );
            return;
        }
        panic!("rex new failed: {stderr}");
    }
    let created: Value = serde_json::from_slice(&create.stdout).expect("rex new JSON output");
    let session_id = created["session_id"]
        .as_str()
        .expect("session_id in rex new output")
        .to_string();
    let window_id = created["initial_windows"][0]["window_id"]
        .as_str()
        .expect("window_id in rex new output")
        .to_string();
    let block_id = created["initial_windows"][0]["block_ids"][0]
        .as_str()
        .expect("block_ids[0] in rex new output")
        .to_string();
    let session_guard = RexSessionGuard {
        rex_bin: rex_bin.clone(),
        session_id: session_id.clone(),
    };

    let area = TempArea::new("live");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();
    let _rex_env = EnvGuard::remove("ORBIT_REX_BIN");
    let _rex_block_env = EnvGuard::remove("REX_BLOCK");
    let _stability_env = EnvGuard::set("ORBIT_REX_STABILITY_MS", "120");
    let _submit_env = EnvGuard::set("ORBIT_REX_SUBMIT_DELAY_MS", "60");
    let _verify_env = EnvGuard::set("ORBIT_REX_VERIFY_DELAY_MS", "80");

    // Allow the fresh login shell to settle its startup output.
    tokio::time::sleep(Duration::from_millis(800)).await;

    create_task(root, "rex_live_task");
    configure_always_on(&area, "rex_live_task", 10, 2);
    let handle = format!("rex://{block_id}");
    assert_eq!(
        bind_rex_seat(
            &area,
            "rex_live_task",
            "executor",
            "executor/rex-live",
            &handle,
            None,
            Some(live_pid),
        ),
        LivenessState::Live
    );
    let marker = format!("REX_LIVE_SMOKE_MARKER_{}_{seq}", std::process::id());
    enqueue_wake(
        root,
        "executor",
        "rex_live_task",
        "wake_rex_live",
        &format!("live rex smoke {marker}"),
    );
    let cfg = lane_config(&area, 8.0);

    let mut delivered: Option<LaneOutcome> = None;
    let mut last_detail = String::new();
    for attempt in 0..6 {
        let report = run_tick(&cfg).await.expect("live rex tick");
        let outcome = outcome_for(&report, "executor", "wake_rex_live");
        match outcome.status {
            EffectStatus::Delivered => {
                delivered = Some(outcome.clone());
                break;
            }
            EffectStatus::Deferred => {
                last_detail = outcome.detail.clone();
                tokio::time::sleep(Duration::from_millis(180)).await;
            }
            other => panic!(
                "live rex wake failed on attempt {attempt}: {other:?}; detail={}",
                outcome.detail
            ),
        }
    }
    let delivered = delivered.unwrap_or_else(|| {
        panic!("live rex wake never delivered after retries; last defer detail: {last_detail}")
    });
    assert!(
        delivered.detail.contains("injected wake prompt"),
        "unexpected live delivery detail: {}",
        delivered.detail
    );
    assert_eq!(
        latest_effects(root)["wake_rex_live"].status,
        EffectStatus::Delivered
    );

    // Real capture must show the wake prompt reached the live pane.
    let cap = Command::new(&rex_bin)
        .args([
            "--autostart=false",
            "--timeout",
            "5s",
            "capture",
            "-s",
            &block_id,
            "-b",
            &block_id,
            "--trim",
            "--unwrap",
        ])
        .output()
        .expect("run real rex capture");
    assert!(
        cap.status.success(),
        "real rex capture failed: {}",
        String::from_utf8_lossy(&cap.stderr)
    );
    let captured = String::from_utf8_lossy(&cap.stdout).to_string();
    let flattened: String = captured.split_whitespace().collect::<String>();
    let marker_flat: String = marker.split_whitespace().collect::<String>();
    assert!(
        flattened.contains(&marker_flat),
        "live rex capture missing wake marker {marker}; capture:\n{captured}"
    );

    // Typed watch_target resolution against the real server.
    let seats = list_sessions(root, Some("rex_live_task")).expect("list sessions");
    let seat = seats
        .iter()
        .find(|s| s.role == "executor")
        .expect("live rex seat record");
    let watch = resolve_watch_target(seat, &rex_cfg);
    match watch {
        WatchTarget::ExternalCommand { cmd, args, label } => {
            assert_eq!(
                PathBuf::from(&cmd),
                rex_bin,
                "watch cmd must be the resolved rex binary"
            );
            assert!(!label.is_empty(), "watch target label must be non-empty");
            if args.first().map(String::as_str) == Some("-C") {
                assert!(
                    args.get(1).is_some_and(|c| c.starts_with("client:")),
                    "app-select watch target must carry a client id: {args:?}"
                );
                assert_eq!(
                    args.get(2).map(String::as_str),
                    Some("do"),
                    "app-select args: {args:?}"
                );
                assert_eq!(
                    args.get(3).map(String::as_str),
                    Some("session.select"),
                    "app-select args: {args:?}"
                );
                assert!(
                    args.iter()
                        .any(|a| a == &format!("session_id={session_id}")),
                    "app-select must pass session_id={session_id}: {args:?}"
                );
                assert!(
                    args.iter().any(|a| a == &format!("window_id={window_id}")),
                    "app-select must pass window_id={window_id}: {args:?}"
                );
            } else {
                assert_eq!(
                    args.first().map(String::as_str),
                    Some("focus"),
                    "fallback watch target must use rex focus: {args:?}"
                );
                assert_eq!(
                    args.get(1).map(String::as_str),
                    Some("-s"),
                    "focus fallback must pass -s: {args:?}"
                );
                assert_eq!(
                    args.get(3).map(String::as_str),
                    Some(block_id.as_str()),
                    "focus fallback must target the block: {args:?}"
                );
            }
        }
        other => panic!("expected ExternalCommand watch target for live rex seat, got {other:?}"),
    }

    // Explicit cleanup + verification that the disposable session is gone.
    drop(session_guard);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ids = rex_session_ids(&rex_bin).unwrap_or_default();
        if !ids.iter().any(|id| id == &session_id) {
            break;
        }
        if Instant::now() >= deadline {
            panic!("disposable rex session {session_id} was not cleaned up");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
