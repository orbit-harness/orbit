#![cfg(unix)]

//! E2E coverage for the `herdr_pane` wake transport against the documented Herdr 0.7.4
//! protocol boundary (`crates/orbitd/src/transport/herdr/README.md`).
//!
//! Exercises `HerdrPaneTransport` through the real `orbitd` tick pipeline using a mock
//! `ORBIT_HERDR_BIN` serving real Herdr CLI JSON envelopes:
//! 1. Layer 1 guards: scrollback offset deferral (`herdr_scrolled_back=true`), offline
//!    pane (`seat_offline`), agent harness on bare shell (`seat_agent_exited`), and
//!    `pane get` failure (`herdr_pane_unreachable`) — all with zero send calls.
//! 2. Native `pane.agent_status` busy deferral (`working`/`blocked`), settled `done`
//!    delivery WITHOUT a `--` separator, and stability sampling skipped on settled state.
//! 3. 2-sample streaming stability deferral (`pane_streaming=true`) and post-submit
//!    single retry Enter with exactly 1 `send-text` and 2 `send-keys enter` calls.
//! 4. Named-session `--session <name>` placement before every subcommand; `probe()`
//!    protocol checks and no-running-session state; `discover_seats()` over running
//!    sessions only with canonical default/named handles.
//! 5. Live isolated `herdr server` smoke under a temp `HOME` (RAII guard stops the
//!    server, kills the child, removes the temp dir), graceful skip when unavailable.
//!
//! All scenarios serialize on `TEST_SERIAL` because they mutate process env vars.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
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
    EffectJournal, EffectRecord, EffectStatus, HerdrPaneTransport, LaneConfig, LaneOutcome,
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
            "orbit-herdr-e2e-{tag}-{}-{seq}-{nanos}",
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
        format!("herdr transport fixture {task_id}"),
        "planner/p1",
    ))
    .expect("create task");
}

fn trust_root_file(area: &TempArea) {
    trust_root(
        area.root(),
        Some("herdr transport e2e root".to_string()),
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

fn bind_herdr_seat(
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
            transport: TransportKind::HerdrPane,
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
    .expect("bind herdr seat");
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
// Mock `herdr` scripts
// ---------------------------------------------------------------------------

/// Universal mock Herdr CLI serving state files from `state_dir`.
///
/// Every invocation is logged as `CALL|arg1|arg2...` (including any leading
/// `--session <name>` pair).
fn write_herdr_mock(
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
SESS=""
if [ "$1" = "--session" ]; then
  SESS="$2"
  shift 2
fi
cmd="$1"
shift
case "$cmd" in
  status)
    mode=$(cat "$STATE_DIR/status_mode" 2>/dev/null || echo live)
    if [ "$mode" = "none" ]; then
      printf '{"client":{"version":"0.7.4","protocol":16},"server":{"running":false}}\n'
    elif [ "$mode" = "old" ]; then
      printf '{"client":{"version":"0.7.4","protocol":14},"server":{"running":true,"version":"0.7.4","protocol":14}}\n'
    else
      printf '{"client":{"version":"0.7.4","protocol":16},"server":{"running":true,"version":"0.7.4","protocol":16}}\n'
    fi
    ;;
  session)
    if [ "$1" = "list" ]; then
      mode=$(cat "$STATE_DIR/status_mode" 2>/dev/null || echo live)
      if [ "$mode" = "none" ]; then
        printf '{"sessions":[{"name":"default","default":true,"running":false}]}\n'
      elif [ -f "$STATE_DIR/sessions" ]; then
        cat "$STATE_DIR/sessions"
      else
        printf '{"sessions":[{"name":"default","default":true,"running":true}]}\n'
      fi
    fi
    ;;
  pane)
    sub="$1"
    shift
    case "$sub" in
      get)
        pane="$1"
        if [ -f "$STATE_DIR/get_$pane.fail" ]; then
          printf '{"error":{"code":"pane_not_found","message":"pane %s not found"},"id":"cli:pane:get"}\n' "$pane" >&2
          exit 1
        fi
        if [ -f "$STATE_DIR/get_$pane" ]; then
          cat "$STATE_DIR/get_$pane"
        else
          printf '{"id":"cli:pane:get","result":{"pane":{"pane_id":"%s","agent_status":"unknown","cwd":"/tmp","foreground_cwd":"/tmp","scroll":{"offset_from_bottom":0,"max_offset_from_bottom":0,"viewport_rows":24},"tab_id":"w1:t1","terminal_id":"term_default"},"type":"pane_info"}}\n' "$pane"
        fi
        ;;
      process-info)
        pane=""
        while [ $# -gt 0 ]; do
          case "$1" in
            --pane) pane="$2"; shift 2 ;;
            *) shift ;;
          esac
        done
        if [ -f "$STATE_DIR/proc_$pane" ]; then
          cat "$STATE_DIR/proc_$pane"
        else
          printf '{"id":"cli:pane:process_info","result":{"process_info":{"pane_id":"%s","shell_pid":%s,"foreground_processes":[{"pid":%s,"name":"node","cwd":"/tmp"}]},"type":"pane_process_info"}}\n' "$pane" "$PID" "$PID"
        fi
        ;;
      read)
        pane="$1"
        if [ -f "$STATE_DIR/read_$pane" ]; then
          cat "$STATE_DIR/read_$pane"
        else
          printf '> '
        fi
        ;;
      send-text)
        pane="$1"
        : > "$STATE_DIR/sent_$pane"
        ;;
      send-keys)
        ;;
      list)
        key="$SESS"
        if [ -z "$key" ]; then key=default; fi
        if [ -f "$STATE_DIR/panes_$key" ]; then
          cat "$STATE_DIR/panes_$key"
        else
          printf '{"id":"cli:pane:list","result":{"panes":[],"type":"pane_list"}}\n'
        fi
        ;;
    esac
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

/// Mock Herdr CLI dedicated to streaming stability + single-retry-Enter capture flows.
fn write_herdr_retry_mock(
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
        printf '{"id":"cli:pane:get","result":{"pane":{"pane_id":"%s","agent_status":"unknown","cwd":"/tmp","foreground_cwd":"/tmp","scroll":{"offset_from_bottom":0,"max_offset_from_bottom":0,"viewport_rows":24},"tab_id":"w1:t1","terminal_id":"term_x"},"type":"pane_info"}}\n' "$pane"
        ;;
      process-info)
        pane=""
        while [ $# -gt 0 ]; do
          case "$1" in
            --pane) pane="$2"; shift 2 ;;
            *) shift ;;
          esac
        done
        printf '{"id":"cli:pane:process_info","result":{"process_info":{"pane_id":"%s","shell_pid":%s,"foreground_processes":[{"pid":%s,"name":"node","cwd":"/tmp"}]},"type":"pane_process_info"}}\n' "$pane" "$PID" "$PID"
        ;;
      read)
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
      send-text)
        : > "$STATE_DIR/sent"
        ;;
      send-keys)
        ;;
    esac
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
// Herdr call-log helpers
// ---------------------------------------------------------------------------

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

/// Split an invocation into `(session_flag, tail)` stripping a leading
/// `--session <name>` pair.
fn herdr_split(call: &[String]) -> (Option<&str>, &[String]) {
    if call.first().map(String::as_str) == Some("--session") {
        (
            call.get(1).map(String::as_str),
            call.get(2..).unwrap_or(&[]),
        )
    } else {
        (None, call)
    }
}

fn herdr_tail(call: &[String]) -> &[String] {
    herdr_split(call).1
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn is_send_call(call: &[String]) -> bool {
    let tail = herdr_tail(call);
    tail.len() >= 2 && tail[0] == "pane" && (tail[1] == "send-text" || tail[1] == "send-keys")
}

fn assert_no_send_calls(calls: &[Vec<String>]) {
    for call in calls {
        assert!(!is_send_call(call), "unexpected herdr send call: {call:?}");
    }
}

fn pane_get_json(pane_id: &str, agent_status: &str, scroll_offset: u64) -> String {
    format!(
        r#"{{"id":"cli:pane:get","result":{{"pane":{{"pane_id":"{pane_id}","agent":"pi","agent_status":"{agent_status}","cwd":"/tmp","foreground_cwd":"/tmp","scroll":{{"offset_from_bottom":{scroll_offset},"max_offset_from_bottom":10,"viewport_rows":24}},"tab_id":"w1:t1","terminal_id":"term_{pane_id}"}},"type":"pane_info"}}}}"#
    )
}

fn process_info_json(pane_id: &str, shell_pid: Option<u32>, fg: &[(&str, u32)]) -> String {
    let shell = shell_pid
        .map(|p| p.to_string())
        .unwrap_or_else(|| "null".to_string());
    let procs: Vec<String> = fg
        .iter()
        .map(|(name, pid)| {
            format!(r#"{{"pid":{pid},"name":"{name}","argv0":"{name}","cwd":"/tmp"}}"#)
        })
        .collect();
    format!(
        r#"{{"id":"cli:pane:process_info","result":{{"process_info":{{"pane_id":"{pane_id}","shell_pid":{shell},"foreground_processes":[{}]}},"type":"pane_process_info"}}}}"#,
        procs.join(",")
    )
}

// ---------------------------------------------------------------------------
// Scenario 1: Layer 1 guards (scrollback / offline / bare shell / unreachable)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn herdr_guards_scrollback_offline_bare_shell_and_unreachable() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("guards");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();

    let state_dir = area.base.join("herdr_state");
    fs::create_dir_all(&state_dir).expect("create herdr state dir");
    let log = area.base.join("herdr_calls.log");
    let mock = write_herdr_mock(&area, "mock_herdr_guards.sh", &state_dir, &log, live_pid);
    let _herdr_env = EnvGuard::set_path("ORBIT_HERDR_BIN", &mock);
    let _herdr_session_env = EnvGuard::remove("HERDR_SESSION");
    let _herdr_pane_env = EnvGuard::remove("HERDR_PANE_ID");

    // 1. User scrolled up in scrollback (offset_from_bottom=5) -> Deferred.
    create_task(root, "herdr_scroll_task");
    configure_always_on(&area, "herdr_scroll_task", 10, 2);
    fs::write(
        state_dir.join("get_w1:p1"),
        pane_get_json("w1:p1", "unknown", 5),
    )
    .expect("write scrollback pane fixture");
    assert_eq!(
        bind_herdr_seat(
            &area,
            "herdr_scroll_task",
            "executor",
            "executor/herdr-scroll",
            "herdr://w1:p1",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "herdr_scroll_task",
        "wake_herdr_scroll",
        "scrolled back defer",
    );

    // 2. No foreground processes and shell_pid null -> FailedClosed seat_offline.
    create_task(root, "herdr_offline_task");
    configure_always_on(&area, "herdr_offline_task", 10, 2);
    fs::write(
        state_dir.join("proc_w1:p2"),
        process_info_json("w1:p2", None, &[]),
    )
    .expect("write offline process fixture");
    assert_eq!(
        bind_herdr_seat(
            &area,
            "herdr_offline_task",
            "planner",
            "planner/herdr-offline",
            "herdr://w1:p2",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "planner",
        "herdr_offline_task",
        "wake_herdr_offline",
        "offline pane",
    );

    // 3. Agent harness (`pi`) with foreground back to bare shell (zsh) -> seat_agent_exited.
    create_task(root, "herdr_shell_task");
    configure_always_on(&area, "herdr_shell_task", 10, 2);
    fs::write(
        state_dir.join("proc_w1:p3"),
        process_info_json("w1:p3", Some(live_pid), &[("zsh", live_pid)]),
    )
    .expect("write bare-shell process fixture");
    assert_eq!(
        bind_herdr_seat(
            &area,
            "herdr_shell_task",
            "reviewer",
            "reviewer/herdr-shell",
            "herdr://w1:p3",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "reviewer",
        "herdr_shell_task",
        "wake_herdr_shell",
        "agent exited to bare shell",
    );

    // 4. `pane get` non-zero (pane_not_found) -> FailedClosed herdr_pane_unreachable.
    create_task(root, "herdr_unreachable_task");
    configure_always_on(&area, "herdr_unreachable_task", 10, 2);
    fs::write(state_dir.join("get_w1:p4.fail"), "pane_not_found")
        .expect("write unreachable marker");
    assert_eq!(
        bind_herdr_seat(
            &area,
            "herdr_unreachable_task",
            "solo",
            "solo/herdr-missing",
            "herdr://w1:p4",
            None,
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "solo",
        "herdr_unreachable_task",
        "wake_herdr_missing",
        "pane not found",
    );

    let cfg = lane_config(&area, 4.0);
    let report = run_tick(&cfg).await.expect("herdr guards tick");

    let scroll = outcome_for(&report, "executor", "wake_herdr_scroll");
    assert_eq!(scroll.status, EffectStatus::Deferred);
    assert!(
        scroll.detail.contains("herdr_scrolled_back=true"),
        "unexpected scrollback deferral detail: {}",
        scroll.detail
    );
    assert!(scroll.card_id.is_none());
    assert_eq!(
        latest_effects(root)["wake_herdr_scroll"].status,
        EffectStatus::Deferred
    );

    let offline = outcome_for(&report, "planner", "wake_herdr_offline");
    assert_eq!(offline.status, EffectStatus::Failed);
    let offline_card_id = offline
        .card_id
        .clone()
        .expect("offline seat_offline Decision Card");
    let offline_state = task_state(root, "herdr_offline_task");
    let offline_card = card_for(&offline_state, &offline_card_id);
    assert!(
        offline_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:seat_offline"),
        "unexpected offline card refs: {:?}",
        offline_card.context_refs
    );

    let shell = outcome_for(&report, "reviewer", "wake_herdr_shell");
    assert_eq!(shell.status, EffectStatus::Failed);
    let shell_card_id = shell
        .card_id
        .clone()
        .expect("bare shell seat_agent_exited Decision Card");
    let shell_state = task_state(root, "herdr_shell_task");
    let shell_card = card_for(&shell_state, &shell_card_id);
    assert!(
        shell_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:seat_agent_exited"),
        "unexpected bare-shell card refs: {:?}",
        shell_card.context_refs
    );

    let missing = outcome_for(&report, "solo", "wake_herdr_missing");
    assert_eq!(missing.status, EffectStatus::Failed);
    let missing_card_id = missing
        .card_id
        .clone()
        .expect("unreachable herdr_pane_unreachable Decision Card");
    let missing_state = task_state(root, "herdr_unreachable_task");
    let missing_card = card_for(&missing_state, &missing_card_id);
    assert!(
        missing_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:herdr_pane_unreachable"),
        "unexpected unreachable card refs: {:?}",
        missing_card.context_refs
    );

    let calls = herdr_calls(&log);
    assert_no_send_calls(&calls);
    assert_eq!(
        calls.len(),
        6,
        "expected 4 pane get calls + 2 process-info probes (scroll/offline/shell/unreachable): {calls:?}"
    );
    let tails: Vec<Vec<String>> = calls.iter().map(|c| herdr_tail(c).to_vec()).collect();
    let get_count = tails
        .iter()
        .filter(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "get")
        .count();
    let proc_count = tails
        .iter()
        .filter(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "process-info")
        .count();
    assert_eq!(get_count, 4, "expected one pane get per task: {tails:?}");
    assert_eq!(
        proc_count, 2,
        "only offline + bare-shell panes should reach process-info (scrollback defers, get failure stops): {tails:?}"
    );
    assert!(
        tails
            .iter()
            .all(|t| !(t.len() >= 2 && t[0] == "pane" && t[1] == "read")),
        "Layer 1 guards must resolve before any pane read: {tails:?}"
    );
}

// ---------------------------------------------------------------------------
// Scenario 2: agent_status deferral, settled done delivery without `--`
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn herdr_agent_status_defer_then_settled_deliver_without_double_dash() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("agent-status");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();
    let pane_id = "w1:p1";
    let handle = format!("herdr://{pane_id}");

    let state_dir = area.base.join("herdr_state");
    fs::create_dir_all(&state_dir).expect("create herdr state dir");
    fs::write(state_dir.join(format!("read_{pane_id}")), "> ").expect("write clean read");
    let log = area.base.join("herdr_calls.log");
    let mock = write_herdr_mock(&area, "mock_herdr_status.sh", &state_dir, &log, live_pid);
    let _herdr_env = EnvGuard::set_path("ORBIT_HERDR_BIN", &mock);
    let _herdr_session_env = EnvGuard::remove("HERDR_SESSION");
    let _herdr_pane_env = EnvGuard::remove("HERDR_PANE_ID");

    create_task(root, "herdr_status_task");
    configure_always_on(&area, "herdr_status_task", 10, 2);
    assert_eq!(
        bind_herdr_seat(
            &area,
            "herdr_status_task",
            "executor",
            "executor/herdr-status",
            &handle,
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "herdr_status_task",
        "wake_herdr_status",
        "herdr agent status gating",
    );
    let cfg = lane_config(&area, 4.0);

    // 1. agent_status = working -> Deferred herdr_agent_status_busy=true.
    fs::write(
        state_dir.join(format!("get_{pane_id}")),
        pane_get_json(pane_id, "working", 0),
    )
    .expect("write working pane fixture");
    let working_report = run_tick(&cfg).await.expect("working tick");
    let working = outcome_for(&working_report, "executor", "wake_herdr_status");
    assert_eq!(working.status, EffectStatus::Deferred);
    assert!(
        working.detail.contains("herdr_agent_status_busy=true")
            && working.detail.contains("status=working"),
        "unexpected working deferral detail: {}",
        working.detail
    );
    let calls = herdr_calls(&log);
    assert_no_send_calls(&calls);
    assert_eq!(
        latest_effects(root)["wake_herdr_status"].status,
        EffectStatus::Deferred
    );

    // 2. agent_status = blocked -> Deferred herdr_agent_status_busy=true.
    fs::write(
        state_dir.join(format!("get_{pane_id}")),
        pane_get_json(pane_id, "blocked", 0),
    )
    .expect("write blocked pane fixture");
    let blocked_report = run_tick(&cfg).await.expect("blocked tick");
    let blocked = outcome_for(&blocked_report, "executor", "wake_herdr_status");
    assert_eq!(blocked.status, EffectStatus::Deferred);
    assert!(
        blocked.detail.contains("herdr_agent_status_busy=true")
            && blocked.detail.contains("status=blocked"),
        "unexpected blocked deferral detail: {}",
        blocked.detail
    );
    assert_no_send_calls(&herdr_calls(&log));

    // 3. agent_status = done -> settled; clean read -> Delivered without `--`.
    fs::write(
        state_dir.join(format!("get_{pane_id}")),
        pane_get_json(pane_id, "done", 0),
    )
    .expect("write done pane fixture");
    let done_report = run_tick(&cfg).await.expect("done tick");
    let done = outcome_for(&done_report, "executor", "wake_herdr_status");
    assert_eq!(done.status, EffectStatus::Delivered);
    assert_eq!(done.transport, "herdr_pane");
    assert!(
        done.detail.contains("injected wake prompt"),
        "unexpected delivered detail: {}",
        done.detail
    );
    assert!(
        !done.detail.contains("retried Enter"),
        "clean read must not retry Enter: {}",
        done.detail
    );
    assert!(done.card_id.is_none());

    let calls = herdr_calls(&log);
    let tails: Vec<Vec<String>> = calls.iter().map(|c| herdr_tail(c).to_vec()).collect();
    let send_texts: Vec<&Vec<String>> = tails
        .iter()
        .filter(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "send-text")
        .collect();
    let send_keys: Vec<&Vec<String>> = tails
        .iter()
        .filter(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "send-keys")
        .collect();
    let reads: Vec<&Vec<String>> = tails
        .iter()
        .filter(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "read")
        .collect();
    assert_eq!(
        send_texts.len(),
        1,
        "expected exactly one pane send-text: {tails:?}"
    );
    assert_eq!(
        send_keys.len(),
        1,
        "expected exactly one pane send-keys enter: {tails:?}"
    );
    assert_eq!(
        reads.len(),
        2,
        "settled `done` must skip Layer 4 stability sampling (readiness read + post-submit verify read only): {tails:?}"
    );

    let send = send_texts[0];
    assert_eq!(
        &send[..3],
        args(&["pane", "send-text", pane_id]).as_slice(),
        "unexpected send-text argv: {send:?}"
    );
    assert_eq!(
        send.len(),
        4,
        "Herdr send-text takes pane_id and the literal prompt (NO `--` separator!): {send:?}"
    );
    assert!(
        !send.iter().any(|a| a == "--"),
        "must never pass `--` to herdr pane send-text (Herdr types it literally): {send:?}"
    );
    assert!(
        send[3].contains("[Orbit wake task=herdr_status_task role=executor"),
        "literal prompt missing wake header: {:?}",
        send[3]
    );
    assert!(
        !send[3].contains('\n'),
        "literal prompt must be single-line: {:?}",
        send[3]
    );
    assert_eq!(
        send_keys[0],
        &args(&["pane", "send-keys", pane_id, "enter"]),
        "unexpected send-keys argv: {send_keys:?}"
    );
    assert_eq!(
        latest_effects(root)["wake_herdr_status"].status,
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
│ [Orbit wake task=herdr_retry_task role=executor from=planner/p1] Read .orbit/tasks/herdr_retry_task/state.md
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main
 8.7%/1.0M (auto) | $0.071";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn herdr_streaming_stability_and_single_retry_enter() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("streaming-retry");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();
    let pane_id = "w1:p1";
    let handle = format!("herdr://{pane_id}");

    let state_dir = area.base.join("herdr_state");
    fs::create_dir_all(&state_dir).expect("create herdr state dir");
    fs::write(state_dir.join("mode"), "stream\n").expect("write stream mode");
    fs::write(state_dir.join("pre_capture"), PI_IDLE_BOX).expect("write clean pi box");
    fs::write(state_dir.join("after_capture"), PI_UNSENT_WAKE_BOX)
        .expect("write unsent wake pi box");
    let log = area.base.join("herdr_calls.log");
    let mock = write_herdr_retry_mock(&area, "mock_herdr_retry.sh", &state_dir, &log, live_pid);

    let _stability_env = EnvGuard::set("ORBIT_HERDR_STABILITY_MS", "80");
    let _submit_env = EnvGuard::set("ORBIT_HERDR_SUBMIT_DELAY_MS", "20");
    let _verify_env = EnvGuard::set("ORBIT_HERDR_VERIFY_DELAY_MS", "30");
    let _herdr_env = EnvGuard::set_path("ORBIT_HERDR_BIN", &mock);
    let _herdr_session_env = EnvGuard::remove("HERDR_SESSION");
    let _herdr_pane_env = EnvGuard::remove("HERDR_PANE_ID");

    create_task(root, "herdr_retry_task");
    configure_always_on(&area, "herdr_retry_task", 10, 2);
    assert_eq!(
        bind_herdr_seat(
            &area,
            "herdr_retry_task",
            "executor",
            "executor/herdr-retry",
            &handle,
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "herdr_retry_task",
        "wake_herdr_retry",
        "herdr retry enter guard",
    );
    let cfg = lane_config(&area, 4.0);

    // Tick 1: two reads differ (`stream line 1` vs `stream line 2`) -> Deferred.
    let streaming_report = run_tick(&cfg).await.expect("streaming tick");
    let streaming = outcome_for(&streaming_report, "executor", "wake_herdr_retry");
    assert_eq!(streaming.status, EffectStatus::Deferred);
    assert!(
        streaming.detail.contains("pane_streaming=true"),
        "unexpected streaming deferral detail: {}",
        streaming.detail
    );
    let calls = herdr_calls(&log);
    assert_no_send_calls(&calls);
    let counter: u32 = fs::read_to_string(state_dir.join("counter"))
        .expect("counter file")
        .trim()
        .parse()
        .expect("counter numeric");
    assert_eq!(counter, 2, "tick 1 must sample pane read twice");
    assert_eq!(
        latest_effects(root)["wake_herdr_retry"].status,
        EffectStatus::Deferred
    );

    // Tick 2: reads settle; post-submit verify still shows the prompt in the Pi
    // bordered input box -> exactly one retry Enter (never re-types the prompt).
    fs::write(state_dir.join("mode"), "retry\n").expect("write retry mode");
    let retry_report = run_tick(&cfg).await.expect("retry enter tick");
    let retry = outcome_for(&retry_report, "executor", "wake_herdr_retry");
    assert_eq!(retry.status, EffectStatus::Delivered);
    assert!(
        retry.detail.contains("retried Enter once"),
        "delivery detail must mention the single Enter retry: {}",
        retry.detail
    );
    assert!(retry.card_id.is_none());
    assert!(
        latest_effects(root)["wake_herdr_retry"]
            .detail
            .contains("retried Enter once"),
        "effect journal detail must record the Enter retry: {}",
        latest_effects(root)["wake_herdr_retry"].detail
    );

    let calls = herdr_calls(&log);
    let tails: Vec<Vec<String>> = calls.iter().map(|c| herdr_tail(c).to_vec()).collect();
    let send_texts: Vec<&Vec<String>> = tails
        .iter()
        .filter(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "send-text")
        .collect();
    let send_keys: Vec<&Vec<String>> = tails
        .iter()
        .filter(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "send-keys")
        .collect();
    assert_eq!(
        send_texts.len(),
        1,
        "prompt text must be sent exactly once across both ticks: {tails:?}"
    );
    assert_eq!(
        send_keys.len(),
        2,
        "expected first Enter + exactly one retry Enter: {tails:?}"
    );
    let send = send_texts[0];
    assert_eq!(
        send.len(),
        4,
        "send-text argv must be pane_id + literal prompt without `--`: {send:?}"
    );
    assert!(
        !send.iter().any(|a| a == "--"),
        "must not pass `--`: {send:?}"
    );
    assert!(
        send[3].contains("[Orbit wake task=herdr_retry_task role=executor"),
        "literal prompt missing wake header: {:?}",
        send[3]
    );
    assert!(
        send[3].contains("herdr retry enter guard"),
        "literal prompt missing summary: {:?}",
        send[3]
    );
    let expected_enter = args(&["pane", "send-keys", pane_id, "enter"]);
    for enter in &send_keys {
        assert_eq!(
            **enter, expected_enter,
            "unexpected send-keys enter argv: {enter:?}"
        );
    }
    let send_index = tails
        .iter()
        .position(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "send-text")
        .expect("send-text index");
    let enter_indices: Vec<usize> = tails
        .iter()
        .enumerate()
        .filter(|(_, t)| t.len() >= 2 && t[0] == "pane" && t[1] == "send-keys")
        .map(|(i, _)| i)
        .collect();
    assert!(
        send_index < enter_indices[0] && enter_indices[0] < enter_indices[1],
        "order must be send-text -> enter -> retry enter: {tails:?}"
    );
    assert_eq!(
        latest_effects(root)["wake_herdr_retry"].status,
        EffectStatus::Delivered
    );
}

// ---------------------------------------------------------------------------
// Scenario 4: named --session placement + probe/discover contracts
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn herdr_named_session_flag_probe_and_discover() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("named-probe");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();
    let pane_id = "w2:p3";

    let state_dir = area.base.join("herdr_state");
    fs::create_dir_all(&state_dir).expect("create herdr state dir");
    let log = area.base.join("herdr_calls.log");
    let mock = write_herdr_mock(&area, "mock_herdr_named.sh", &state_dir, &log, live_pid);

    let _stability_env = EnvGuard::set("ORBIT_HERDR_STABILITY_MS", "0");
    let _submit_env = EnvGuard::set("ORBIT_HERDR_SUBMIT_DELAY_MS", "10");
    let _verify_env = EnvGuard::set("ORBIT_HERDR_VERIFY_DELAY_MS", "30");
    let _herdr_env = EnvGuard::set_path("ORBIT_HERDR_BIN", &mock);
    let _herdr_session_env = EnvGuard::remove("HERDR_SESSION");
    let _herdr_pane_env = EnvGuard::remove("HERDR_PANE_ID");
    let _herdr_env_flag = EnvGuard::remove("HERDR_ENV");

    // --- Part A: named-session handle places `--session demo` before every subcommand ---
    create_task(root, "herdr_named_task");
    configure_always_on(&area, "herdr_named_task", 10, 2);
    fs::write(
        state_dir.join(format!("get_{pane_id}")),
        pane_get_json(pane_id, "done", 0),
    )
    .expect("write named pane fixture");
    fs::write(state_dir.join(format!("read_{pane_id}")), "> ").expect("write clean read");
    assert_eq!(
        bind_herdr_seat(
            &area,
            "herdr_named_task",
            "executor",
            "executor/herdr-named",
            "herdr://demo/w2:p3",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "herdr_named_task",
        "wake_herdr_named",
        "named session forwarding",
    );
    let cfg = lane_config(&area, 4.0);
    let report = run_tick(&cfg).await.expect("named session tick");
    let named = outcome_for(&report, "executor", "wake_herdr_named");
    assert_eq!(
        named.status,
        EffectStatus::Delivered,
        "named-session herdr delivery failed: {}",
        named.detail
    );

    let calls = herdr_calls(&log);
    assert_eq!(
        calls.len(),
        6,
        "expected pane get + process-info + 2 reads + send-text + send-keys: {calls:?}"
    );
    for call in &calls {
        let (session, _) = herdr_split(call);
        assert_eq!(
            session,
            Some("demo"),
            "every named-session call must lead with `--session demo` before the subcommand: {call:?}"
        );
        assert_eq!(
            call.first().map(String::as_str),
            Some("--session"),
            "session flag must be a leading global option: {call:?}"
        );
    }
    let tails: Vec<Vec<String>> = calls.iter().map(|c| herdr_tail(c).to_vec()).collect();
    assert_eq!(
        tails
            .iter()
            .filter(|t| *t == &args(&["pane", "get", pane_id]))
            .count(),
        1,
        "expected one pane get: {tails:?}"
    );
    assert_eq!(
        tails
            .iter()
            .filter(|t| *t == &args(&["pane", "process-info", "--pane", pane_id]))
            .count(),
        1,
        "expected one process-info: {tails:?}"
    );
    let expected_read = args(&[
        "pane",
        "read",
        pane_id,
        "--source",
        "recent-unwrapped",
        "--lines",
        "64",
        "--format",
        "text",
    ]);
    assert_eq!(
        tails.iter().filter(|t| *t == &expected_read).count(),
        2,
        "expected readiness read + post-submit verify read: {tails:?}"
    );
    let expected_send_key = args(&["pane", "send-keys", pane_id, "enter"]);
    assert_eq!(
        tails.iter().filter(|t| *t == &expected_send_key).count(),
        1,
        "expected one enter send-keys: {tails:?}"
    );
    let send_tail = tails
        .iter()
        .find(|t| t.len() >= 2 && t[0] == "pane" && t[1] == "send-text")
        .expect("named send-text call");
    assert_eq!(
        &send_tail[..3],
        args(&["pane", "send-text", pane_id]).as_slice(),
        "unexpected send-text prefix: {send_tail:?}"
    );
    assert_eq!(
        send_tail.len(),
        4,
        "send-text must not add `--`: {send_tail:?}"
    );
    assert!(
        send_tail[3].contains("[Orbit wake task=herdr_named_task role=executor"),
        "named send prompt missing wake header: {:?}",
        send_tail[3]
    );

    // --- Part B: probe() + discover_seats() ---
    fs::write(&log, "").expect("clear herdr call log");
    let transport = HerdrPaneTransport;
    let transport_cfg = TransportConfig::default();

    fs::write(
        state_dir.join("sessions"),
        r#"{"sessions":[{"name":"default","default":true,"running":true},{"name":"demo","default":false,"running":true}]}"#,
    )
    .expect("write probe sessions fixture");

    // probe live: protocol 16, two running sessions.
    let probe_live = transport.probe(&transport_cfg).await;
    assert_eq!(probe_live.transport, TransportKind::HerdrPane);
    assert_eq!(probe_live.seat_model, SeatModel::InteractiveTerminal);
    assert!(
        probe_live.available,
        "probe should be available: {probe_live:?}"
    );
    assert_eq!(
        probe_live.version.as_deref(),
        Some("herdr 0.7.4 (protocol 16)"),
        "unexpected probe version: {probe_live:?}"
    );
    assert!(
        probe_live.detail.contains("Herdr server live")
            && probe_live.detail.contains("2 running session(s)"),
        "unexpected probe detail: {}",
        probe_live.detail
    );

    // probe old protocol: warns but stays available.
    fs::write(state_dir.join("status_mode"), "old\n").expect("write old protocol mode");
    let probe_old = transport.probe(&transport_cfg).await;
    assert!(
        probe_old.available,
        "old protocol is a warning, not unavailable"
    );
    assert_eq!(probe_old.seat_model, SeatModel::InteractiveTerminal);
    assert_eq!(
        probe_old.version.as_deref(),
        Some("herdr 0.7.4 (protocol 14)"),
        "unexpected old protocol probe version: {probe_old:?}"
    );
    assert!(
        probe_old.detail.contains("protocol 14 < recommended 16"),
        "older protocol must be surfaced: {}",
        probe_old.detail
    );

    // probe no running session: available=false with CLI version.
    fs::write(state_dir.join("status_mode"), "none\n").expect("write none mode");
    let probe_none = transport.probe(&transport_cfg).await;
    assert!(
        !probe_none.available,
        "no running session must be unavailable: {probe_none:?}"
    );
    assert_eq!(probe_none.transport, TransportKind::HerdrPane);
    assert_eq!(probe_none.seat_model, SeatModel::InteractiveTerminal);
    assert_eq!(
        probe_none.version.as_deref(),
        Some("herdr 0.7.4 (protocol 16)"),
        "unavailable probe must still report CLI version: {probe_none:?}"
    );
    assert!(
        probe_none.detail.contains("no running session"),
        "unexpected no-session probe detail: {}",
        probe_none.detail
    );

    // discover_seats: only running sessions; default + named canonical handles.
    fs::remove_file(state_dir.join("status_mode")).expect("remove status_mode override");
    fs::write(
        state_dir.join("sessions"),
        r#"{"sessions":[{"name":"default","default":true,"running":true},{"name":"demo","default":false,"running":true},{"name":"stopped","default":false,"running":false}]}"#,
    )
    .expect("write discover sessions fixture");
    fs::write(
        state_dir.join("panes_default"),
        r#"{"id":"cli:pane:list","result":{"panes":[{"pane_id":"w1:p1","agent":"pi","agent_status":"idle","label":"shell","cwd":"/tmp","foreground_cwd":"/repo","tab_id":"w1:t1"}],"type":"pane_list"}}"#,
    )
    .expect("write default panes fixture");
    fs::write(
        state_dir.join("panes_demo"),
        r#"{"id":"cli:pane:list","result":{"panes":[{"pane_id":"w2:p3","label":"code","tab_id":"w2:t4"}],"type":"pane_list"}}"#,
    )
    .expect("write demo panes fixture");
    fs::write(
        state_dir.join("proc_w1:p1"),
        r#"{"id":"cli:pane:process_info","result":{"process_info":{"pane_id":"w1:p1","shell_pid":4242,"foreground_processes":[{"pid":4242,"name":"node","cwd":"/repo"}]},"type":"pane_process_info"}}"#,
    )
    .expect("write default proc fixture");
    fs::write(
        state_dir.join("proc_w2:p3"),
        format!(
            r#"{{"id":"cli:pane:process_info","result":{{"process_info":{{"pane_id":"w2:p3","shell_pid":{live_pid},"foreground_processes":[{{"pid":{live_pid},"name":"node","cwd":"/repo2"}}]}},"type":"pane_process_info"}}}}"#
        ),
    )
    .expect("write demo proc fixture");

    fs::write(&log, "").expect("clear herdr call log before discover");
    let seats = transport.discover_seats(&transport_cfg).await;
    assert_eq!(
        seats.len(),
        2,
        "only running sessions' panes should be discovered: {seats:?}"
    );
    let default_seat = seats
        .iter()
        .find(|s| s.handle == "herdr://w1:p1")
        .expect("default session seat with canonical handle");
    assert_eq!(default_seat.transport, TransportKind::HerdrPane);
    assert_eq!(default_seat.pid, Some(4242));
    assert_eq!(default_seat.cwd.as_deref(), Some("/repo"));
    assert_eq!(default_seat.label, "default / shell (w1:p1, pi)");
    assert!(!default_seat.is_current);
    let named_seat = seats
        .iter()
        .find(|s| s.handle == "herdr://demo/w2:p3")
        .expect("named session seat with canonical handle");
    assert_eq!(named_seat.transport, TransportKind::HerdrPane);
    assert_eq!(named_seat.pid, Some(live_pid));
    assert_eq!(named_seat.cwd.as_deref(), Some("/repo2"));
    assert_eq!(named_seat.label, "demo / code (w2:p3, node)");
    assert!(!named_seat.is_current);

    let calls = herdr_calls(&log);
    let split: Vec<(Option<&str>, Vec<String>)> = calls
        .iter()
        .map(|c| {
            let (session, tail) = herdr_split(c);
            (session, tail.to_vec())
        })
        .collect();
    assert!(
        split
            .iter()
            .any(|(s, t)| s.is_none() && t == &args(&["session", "list", "--json"])),
        "discover_seats must enumerate sessions via `session list --json`: {split:?}"
    );
    assert!(
        split
            .iter()
            .any(|(s, t)| s.is_none() && t == &args(&["pane", "list"])),
        "default session pane list must not pass --session: {split:?}"
    );
    assert!(
        split
            .iter()
            .any(|(s, t)| *s == Some("demo") && t == &args(&["pane", "list"])),
        "named session pane list must pass `--session demo` before `pane list`: {split:?}"
    );
    assert!(
        split
            .iter()
            .any(|(s, t)| s.is_none() && t == &args(&["pane", "process-info", "--pane", "w1:p1"])),
        "default pane process-info must omit --session: {split:?}"
    );
    assert!(
        split
            .iter()
            .any(|(s, t)| *s == Some("demo")
                && t == &args(&["pane", "process-info", "--pane", "w2:p3"])),
        "named pane process-info must pass `--session demo`: {split:?}"
    );
    assert!(
        split.iter().all(|(s, _)| *s != Some("stopped")),
        "non-running sessions must be skipped entirely: {split:?}"
    );
    assert!(
        split
            .iter()
            .filter(|(_, t)| t == &args(&["pane", "list"]))
            .count()
            == 2,
        "expected exactly one pane list per running session: {split:?}"
    );
}

// ---------------------------------------------------------------------------
// Scenario 5: live isolated Herdr server smoke (graceful skip when unavailable)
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

fn isolated_herdr_socket_path(home: &Path) -> PathBuf {
    home.join(".config").join("herdr").join("herdr.sock")
}

fn isolated_hc_terminal_socket_path(home: &Path) -> PathBuf {
    home.join(".local")
        .join("state")
        .join("herdr-core")
        .join("default")
        .join("default.sock")
}

fn configure_isolated_herdr_cmd(cmd: &mut Command, home: &Path) {
    for var in [
        "HERDR_SOCKET_PATH",
        "HC_TERMINAL_SOCKET",
        "HERDR_ENV",
        "HERDR_SESSION",
        "HERDR_PANE_ID",
        "HERDR_TAB_ID",
        "HERDR_WORKSPACE_ID",
        "HERDR_STARTUP_CWD",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_STATE_HOME", home.join(".local").join("state"))
        .env("HERDR_SOCKET_PATH", isolated_herdr_socket_path(home))
        .env("HC_TERMINAL_SOCKET", isolated_hc_terminal_socket_path(home));
}

struct HerdrServerGuard {
    herdr_bin: PathBuf,
    home: PathBuf,
    child: Child,
}

impl Drop for HerdrServerGuard {
    fn drop(&mut self) {
        let isolated_sock = isolated_herdr_socket_path(&self.home);
        // Safety invariant: ONLY invoke `herdr server stop` against the isolated temp socket.
        // Never allow ambient `HERDR_SOCKET_PATH` from an outer Herdr pane to shut down the
        // developer's live Herdr server.
        if isolated_sock.exists() {
            let mut stop_cmd = Command::new(&self.herdr_bin);
            stop_cmd.args(["server", "stop"]);
            configure_isolated_herdr_cmd(&mut stop_cmd, &self.home);
            let _ = stop_cmd.output();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn classify_sandbox_block(stderr: &str) -> bool {
    stderr.contains("Operation not permitted")
        || stderr.contains("Permission denied")
        || stderr.contains("sandbox")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn herdr_live_isolated_server_smoke_if_available() {
    let _serial = TEST_SERIAL.lock().await;
    let Some(herdr_bin) = resolve_bin_on_path("herdr") else {
        eprintln!("SKIP herdr_live_isolated_server_smoke_if_available: `herdr` not found on PATH");
        return;
    };

    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    // Short /tmp HOME keeps the Herdr socket path well under macOS sun_path limits and
    // never touches the real ~/.config/herdr state. Clear and override ALL ambient Herdr
    // socket env vars (`HERDR_SOCKET_PATH`, `HC_TERMINAL_SOCKET`, `XDG_*`) so running this
    // test from inside a live Herdr pane can NEVER connect to or stop the host Herdr server.
    let home = PathBuf::from(format!(
        "/tmp/orbit-herdr-live-{}-{seq}",
        std::process::id()
    ));
    let isolated_sock = isolated_herdr_socket_path(&home);
    fs::create_dir_all(&home).expect("create isolated herdr HOME");

    let _home_env = EnvGuard::set_path("HOME", &home);
    let _xdg_config_env = EnvGuard::set_path("XDG_CONFIG_HOME", &home.join(".config"));
    let _xdg_state_env = EnvGuard::set_path("XDG_STATE_HOME", &home.join(".local").join("state"));
    let _xdg_runtime_env = EnvGuard::remove("XDG_RUNTIME_DIR");
    let _herdr_sock_env = EnvGuard::set_path("HERDR_SOCKET_PATH", &isolated_sock);
    let _hc_sock_env = EnvGuard::set_path(
        "HC_TERMINAL_SOCKET",
        &isolated_hc_terminal_socket_path(&home),
    );
    let _herdr_env = EnvGuard::remove("ORBIT_HERDR_BIN");
    let _herdr_session_env = EnvGuard::remove("HERDR_SESSION");
    let _herdr_pane_env = EnvGuard::remove("HERDR_PANE_ID");
    let _herdr_tab_env = EnvGuard::remove("HERDR_TAB_ID");
    let _herdr_ws_env = EnvGuard::remove("HERDR_WORKSPACE_ID");
    let _herdr_startup_env = EnvGuard::remove("HERDR_STARTUP_CWD");
    let _herdr_env_flag = EnvGuard::remove("HERDR_ENV");

    let mut server_cmd = Command::new(&herdr_bin);
    server_cmd
        .arg("server")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_isolated_herdr_cmd(&mut server_cmd, &home);
    let child = match server_cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = fs::remove_dir_all(&home);
            panic!("failed to spawn herdr server: {e}");
        }
    };
    let mut guard = HerdrServerGuard {
        herdr_bin: herdr_bin.clone(),
        home: home.clone(),
        child,
    };

    // Wait for the isolated server to become ready on its isolated socket.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    while Instant::now() < deadline {
        let mut status_cmd = Command::new(&herdr_bin);
        status_cmd.args(["status", "--json"]);
        configure_isolated_herdr_cmd(&mut status_cmd, &home);
        if let Ok(out) = status_cmd.output() {
            if out.status.success()
                && let Ok(parsed) = serde_json::from_slice::<Value>(&out.stdout)
                && parsed["server"]["running"].as_bool() == Some(true)
            {
                let reported_sock = parsed["server"]["socket"].as_str().unwrap_or("");
                assert!(
                    Path::new(reported_sock).starts_with(&home),
                    "isolated herdr status reported non-isolated socket '{reported_sock}' (expected under {})",
                    home.display()
                );
                ready = true;
                break;
            }
            let status_stderr = String::from_utf8_lossy(&out.stderr);
            if classify_sandbox_block(&status_stderr) {
                eprintln!(
                    "SKIP herdr_live_isolated_server_smoke_if_available: sandbox blocked herdr socket ({})",
                    status_stderr.trim()
                );
                return;
            }
        }
        if let Ok(Some(status)) = guard.child.try_wait() {
            let mut stderr = String::new();
            if let Some(mut pipe) = guard.child.stderr.take() {
                use std::io::Read;
                let _ = pipe.read_to_string(&mut stderr);
            }
            if classify_sandbox_block(&stderr) {
                eprintln!(
                    "SKIP herdr_live_isolated_server_smoke_if_available: sandbox blocked herdr socket ({})",
                    stderr.trim()
                );
                return;
            }
            panic!(
                "isolated herdr server exited early with {status}: {}",
                stderr.trim()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !ready {
        let mut stderr = String::new();
        if let Ok(Some(_)) = guard.child.try_wait()
            && let Some(mut pipe) = guard.child.stderr.take()
        {
            use std::io::Read;
            let _ = pipe.read_to_string(&mut stderr);
        }
        if classify_sandbox_block(&stderr) {
            eprintln!(
                "SKIP herdr_live_isolated_server_smoke_if_available: sandbox blocked herdr socket ({})",
                stderr.trim()
            );
            return;
        }
        panic!(
            "isolated herdr server did not become ready within 5s (stderr: {})",
            stderr.trim()
        );
    }

    // Create a disposable workspace inside the isolated server.
    let mut create_cmd = Command::new(&herdr_bin);
    create_cmd.args(["workspace", "create", "--cwd", "/tmp", "--label", "smoke"]);
    configure_isolated_herdr_cmd(&mut create_cmd, &home);
    let create = create_cmd.output().expect("run herdr workspace create");
    if !create.status.success() {
        let stderr = String::from_utf8_lossy(&create.stderr).trim().to_string();
        if classify_sandbox_block(&stderr) {
            eprintln!(
                "SKIP herdr_live_isolated_server_smoke_if_available: sandbox blocked herdr workspace create ({stderr})"
            );
            return;
        }
        panic!("herdr workspace create failed: {stderr}");
    }
    let created: Value =
        serde_json::from_slice(&create.stdout).expect("herdr workspace create JSON output");
    let pane_id = created["result"]["root_pane"]["pane_id"]
        .as_str()
        .expect("result.root_pane.pane_id in workspace create output")
        .to_string();
    let handle = format!("herdr://{pane_id}");

    let area = TempArea::new("live");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();
    let _stability_env = EnvGuard::set("ORBIT_HERDR_STABILITY_MS", "120");
    let _submit_env = EnvGuard::set("ORBIT_HERDR_SUBMIT_DELAY_MS", "60");
    let _verify_env = EnvGuard::set("ORBIT_HERDR_VERIFY_DELAY_MS", "80");

    let herdr_cfg = TransportConfig {
        herdr_bin: Some(herdr_bin.to_string_lossy().to_string()),
        ..Default::default()
    };
    let transport = HerdrPaneTransport;

    // Allow the fresh shell in the workspace to settle its startup output.
    tokio::time::sleep(Duration::from_millis(800)).await;

    let probe = transport.probe(&herdr_cfg).await;
    assert!(
        probe.available,
        "live isolated herdr probe should be available: {probe:?}"
    );
    assert_eq!(probe.seat_model, SeatModel::InteractiveTerminal);
    assert!(
        probe
            .version
            .as_deref()
            .is_some_and(|v| v.contains("herdr 0.7.4") && v.contains("protocol 16")),
        "unexpected live probe version: {probe:?}"
    );

    let discovered = transport.discover_seats(&herdr_cfg).await;
    assert!(
        discovered.iter().any(|s| s.handle == handle),
        "live discover_seats must include fresh pane {handle}: {discovered:?}"
    );

    create_task(root, "herdr_live_task");
    configure_always_on(&area, "herdr_live_task", 10, 2);
    assert_eq!(
        bind_herdr_seat(
            &area,
            "herdr_live_task",
            "executor",
            "executor/herdr-live",
            &handle,
            None,
            Some(live_pid),
        ),
        LivenessState::Live
    );
    let marker = format!("HERDR_LIVE_SMOKE_MARKER_{}_{seq}", std::process::id());
    enqueue_wake(
        root,
        "executor",
        "herdr_live_task",
        "wake_herdr_live",
        &format!("live herdr smoke {marker}"),
    );
    let cfg = lane_config(&area, 8.0);

    let mut delivered: Option<LaneOutcome> = None;
    let mut last_detail = String::new();
    for attempt in 0..6 {
        let report = run_tick(&cfg).await.expect("live herdr tick");
        let outcome = outcome_for(&report, "executor", "wake_herdr_live");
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
                "live herdr wake failed on attempt {attempt}: {other:?}; detail={}",
                outcome.detail
            ),
        }
    }
    let delivered = delivered.unwrap_or_else(|| {
        panic!("live herdr wake never delivered after retries; last defer detail: {last_detail}")
    });
    assert!(
        delivered.detail.contains("injected wake prompt"),
        "unexpected live delivery detail: {}",
        delivered.detail
    );
    assert_eq!(
        latest_effects(root)["wake_herdr_live"].status,
        EffectStatus::Delivered
    );

    // Real `pane read` must show the wake prompt reached the live pane.
    let mut read_cmd = Command::new(&herdr_bin);
    read_cmd.args([
        "pane",
        "read",
        &pane_id,
        "--source",
        "recent-unwrapped",
        "--lines",
        "64",
        "--format",
        "text",
    ]);
    configure_isolated_herdr_cmd(&mut read_cmd, &home);
    let read_out = read_cmd.output().expect("run live herdr pane read");
    assert!(
        read_out.status.success(),
        "live herdr pane read failed: {}",
        String::from_utf8_lossy(&read_out.stderr)
    );
    let read_text = String::from_utf8_lossy(&read_out.stdout).to_string();
    let flattened: String = read_text.split_whitespace().collect::<String>();
    let marker_flat: String = marker.split_whitespace().collect::<String>();
    assert!(
        flattened.contains(&marker_flat),
        "live herdr pane read missing wake marker {marker}; read:\n{read_text}"
    );
    assert!(
        flattened.contains("[Orbitwaketask=herdr_live_taskrole=executor"),
        "live herdr pane read missing wake prompt header:\n{read_text}"
    );

    // Typed watch_target resolution against the live isolated server (outside Herdr env).
    let seats = list_sessions(root, Some("herdr_live_task")).expect("list sessions");
    let seat = seats
        .iter()
        .find(|s| s.role == "executor")
        .expect("live herdr seat record");
    let watch = resolve_watch_target(seat, &herdr_cfg);
    match watch {
        WatchTarget::ExternalCommand { cmd, args, label } => {
            assert_eq!(
                PathBuf::from(&cmd),
                herdr_bin,
                "watch cmd must be the resolved herdr binary"
            );
            assert!(
                args.is_empty(),
                "outside Herdr, a default-session seat must attach via bare `herdr` (empty args): {args:?}"
            );
            assert!(
                label.contains("Attach default Herdr session"),
                "unexpected watch label: {label:?}"
            );
        }
        other => panic!("expected ExternalCommand watch target, got {other:?}"),
    }

    // RAII guard Drop runs `herdr server stop`, kills the child, and removes the temp HOME.
    drop(guard);
    assert!(
        !home.exists(),
        "RAII guard must remove the isolated herdr HOME dir {}",
        home.display()
    );
}
