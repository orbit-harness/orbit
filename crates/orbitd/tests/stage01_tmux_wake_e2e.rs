#![cfg(unix)]

//! Stage 01 Slice 1C — `tmux_pane` wake-up E2E suite (`orbit_transport_opt`).
//!
//! Exercises the Tier 2A `TmuxPaneTransport` through the real `orbitd::run_tick`
//! pipeline (seat binding -> liveness gate -> effect journal -> Decision Cards):
//! 1. Clean wake delivers `capture-pane -p -e -t <pane>` -> single-line `send-keys -l`
//!    (<= 280 chars) -> `send-keys ... Enter`.
//! 2. OSC 7501 rev 0.4 `working` / `blocked` records defer until `done` (never clobber).
//! 3. TUI busy footer, unsent human draft text, and legacy OSC 7577 `draft=1` defer.
//! 4. Unverifiable (no PID) and exited-PID seats fail closed with Decision Cards and
//!    zero `tmux` invocations.
//! 5. Real `tmux` server smoke on an isolated `-L` socket verifies the wake prompt
//!    actually reaches the live pane buffer, tearing the server down via `Drop`.
//!
//! All scenarios serialize on `TEST_SERIAL` because `ORBIT_TMUX_BIN` and
//! `ORBIT_CONFIG_DIR` are process-global env vars. Temp dirs clean up on `Drop`.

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
    BindRoleRequest, TransportKind, bind_role, set_task_execution_policy,
};
use orbitd::transport::build_wake_prompt;
use orbitd::{
    EffectJournal, EffectRecord, EffectStatus, LaneConfig, LaneOutcome, TickReport, run_tick,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);
static TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct TmuxEnvGuard {
    old: Option<OsString>,
}

impl TmuxEnvGuard {
    fn set(path: &Path) -> Self {
        let old = std::env::var_os("ORBIT_TMUX_BIN");
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe { std::env::set_var("ORBIT_TMUX_BIN", path) };
        Self { old }
    }
}

impl Drop for TmuxEnvGuard {
    fn drop(&mut self) {
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe {
            match &self.old {
                Some(val) => std::env::set_var("ORBIT_TMUX_BIN", val),
                None => std::env::remove_var("ORBIT_TMUX_BIN"),
            }
        }
    }
}

struct ConfigEnvGuard {
    old: Option<OsString>,
}

impl ConfigEnvGuard {
    fn set(path: &Path) -> Self {
        let old = std::env::var_os("ORBIT_CONFIG_DIR");
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe { std::env::set_var("ORBIT_CONFIG_DIR", path) };
        Self { old }
    }
}

impl Drop for ConfigEnvGuard {
    fn drop(&mut self) {
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe {
            match &self.old {
                Some(val) => std::env::set_var("ORBIT_CONFIG_DIR", val),
                None => std::env::remove_var("ORBIT_CONFIG_DIR"),
            }
        }
    }
}

struct TempArea {
    base: PathBuf,
    root: PathBuf,
    trust_file: PathBuf,
    _config_guard: ConfigEnvGuard,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-stage01-tmux-{tag}-{}-{seq}-{nanos}",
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
        let config_guard = ConfigEnvGuard::set(&config_dir);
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
        format!("Stage 01 Slice 1C fixture {task_id}"),
        "planner/p1",
    ))
    .expect("create task");
}

fn trust_root_file(area: &TempArea) {
    trust_root(
        area.root(),
        Some("stage01 tmux e2e test root".to_string()),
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

fn bind_tmux_seat_with_harness(
    area: &TempArea,
    task_id: &str,
    role: &str,
    session_id: &str,
    harness: Option<&str>,
    handle: &str,
    pid: Option<u32>,
) -> LivenessState {
    let record = bind_role(
        area.root(),
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: role.to_string(),
            session_id: session_id.to_string(),
            harness: harness.map(str::to_string),
            transport: TransportKind::TmuxPane,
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
    .expect("bind tmux seat");
    record.liveness
}

fn bind_tmux_seat(
    area: &TempArea,
    task_id: &str,
    role: &str,
    session_id: &str,
    handle: &str,
    pid: Option<u32>,
) -> LivenessState {
    bind_tmux_seat_with_harness(area, task_id, role, session_id, Some("pi"), handle, pid)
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

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

/// Fake `tmux` script that logs every invocation as `CALL|arg1|arg2...`, returns the
/// current contents of `capture` for `capture-pane`, and records `send-keys` silently.
fn write_tmux_mock(area: &TempArea, name: &str, log: &Path, capture: &Path) -> PathBuf {
    let body = format!(
        r#"#!/bin/sh
LOG='{log}'
CAP='{capture}'
line="CALL"
for a in "$@"; do
  line="$line|$a"
done
printf '%s\n' "$line" >> "$LOG"
case "$1" in
  capture-pane)
    if [ -f "$CAP" ]; then cat "$CAP"; fi
    ;;
  send-keys)
    :
    ;;
  *)
    exit 2
    ;;
esac
exit 0
"#,
        log = log.display(),
        capture = capture.display(),
    );
    area.write_script(name, &body)
}

fn tmux_calls(log: &Path) -> Vec<Vec<String>> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            line.strip_prefix("CALL|")
                .map(|rest| rest.split('|').map(str::to_string).collect())
        })
        .collect()
}

fn send_key_calls(calls: &[Vec<String>]) -> Vec<&Vec<String>> {
    calls
        .iter()
        .filter(|c| c.first().is_some_and(|a| a == "send-keys"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_01_tmux_clean_wake_delivers_single_line_and_enter() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("clean");
    let root = area.root();
    trust_root_file(&area);
    create_task(root, "tmux_clean_task");
    configure_always_on(&area, "tmux_clean_task", 10, 2);

    let log = area.base.join("tmux_calls.log");
    let capture = area.base.join("tmux_capture.txt");
    fs::write(&capture, "> ").expect("write clean capture");
    let mock = write_tmux_mock(&area, "mock_tmux_clean.sh", &log, &capture);
    let _tmux_env = TmuxEnvGuard::set(&mock);

    let liveness = bind_tmux_seat(
        &area,
        "tmux_clean_task",
        "executor",
        "executor/pi-tmux",
        "%42",
        Some(std::process::id()),
    );
    assert_eq!(liveness, LivenessState::Live);

    let summary = "first line of summary\nsecond line   with   extra spaces and a trailing marker phrase for the clean wake";
    let rev = task_state(root, "tmux_clean_task").board_revision;
    enqueue_wake(
        root,
        "executor",
        "tmux_clean_task",
        "wake_tmux_clean",
        summary,
    );
    let expected_prompt =
        build_wake_prompt("tmux_clean_task", "executor", "planner/p1", summary, &rev);
    assert!(
        !expected_prompt.contains('\n'),
        "wake prompt builder must already be single-line"
    );

    let cfg = lane_config(&area, 4.0);
    let report = run_tick(&cfg).await.expect("clean tmux wake tick");
    let outcome = outcome_for(&report, "executor", "wake_tmux_clean");
    assert_eq!(outcome.status, EffectStatus::Delivered);
    assert_eq!(outcome.transport, "tmux_pane");
    assert!(outcome.detail.contains("draft_wait"));
    assert!(outcome.card_id.is_none());

    let calls = tmux_calls(&log);
    let sends = send_key_calls(&calls);
    assert_eq!(
        sends.len(),
        2,
        "expected literal send-keys + Enter, got {calls:?}"
    );
    assert_eq!(
        calls[0].first().map(String::as_str),
        Some("display-message"),
        "preflight must query tmux metadata first: {calls:?}"
    );
    assert_eq!(calls[1], args(&["capture-pane", "-p", "-e", "-t", "%42"]));
    assert_eq!(sends[0].len(), 5, "send-keys -l carries exactly one arg");
    assert_eq!(
        sends[0][..4],
        args(&["send-keys", "-t", "%42", "-l"])[..],
        "first send-keys must be literal text on the bound pane"
    );
    let literal = &sends[0][4];
    assert_eq!(literal, &expected_prompt, "prompt must reach tmux verbatim");
    assert!(!literal.contains('\n'), "must be single-line: {literal:?}");
    assert!(!literal.contains('\t'), "must not carry tabs: {literal:?}");
    assert!(
        !literal.contains("  "),
        "must collapse repeated whitespace: {literal:?}"
    );
    assert!(
        literal.contains("first line of summary second line with extra spaces"),
        "multiline summary must collapse into a single line: {literal:?}"
    );
    assert!(
        literal.chars().count() <= 280,
        "prompt must stay <= 280 chars, got {}",
        literal.chars().count()
    );
    assert_eq!(
        sends[1],
        &args(&["send-keys", "-t", "%42", "Enter"]),
        "literal prompt must be followed by Enter"
    );
    assert_eq!(
        calls.last().expect("post-submit verify capture"),
        &args(&["capture-pane", "-p", "-e", "-t", "%42"]),
        "final call must be post-submit verification capture-pane"
    );
    assert_eq!(
        latest_effects(root)["wake_tmux_clean"].status,
        EffectStatus::Delivered
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_02_tmux_osc7501_rev04_working_and_blocked_defer_then_deliver() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("osc7501");
    let root = area.root();
    trust_root_file(&area);
    create_task(root, "tmux_osc_task");
    configure_always_on(&area, "tmux_osc_task", 10, 2);

    let log = area.base.join("tmux_calls.log");
    let capture = area.base.join("tmux_capture.txt");
    let mock = write_tmux_mock(&area, "mock_tmux_osc.sh", &log, &capture);
    let _tmux_env = TmuxEnvGuard::set(&mock);

    let liveness = bind_tmux_seat(
        &area,
        "tmux_osc_task",
        "executor",
        "executor/pi-tmux",
        "%42",
        Some(std::process::id()),
    );
    assert_eq!(liveness, LivenessState::Live);

    enqueue_wake(
        root,
        "executor",
        "tmux_osc_task",
        "wake_osc_1",
        "osc 7501 rev 0.4 gating",
    );
    let cfg = lane_config(&area, 4.0);

    // 1. Real OSC 7501 rev 0.4 `working` record -> Deferred, zero send-keys.
    fs::write(&capture, "\x1b]7501;state=working:app=pi:id=t1\x1b\\\n> ")
        .expect("write working capture");
    let working_report = run_tick(&cfg).await.expect("working tick");
    let working_out = outcome_for(&working_report, "executor", "wake_osc_1");
    assert_eq!(working_out.status, EffectStatus::Deferred);
    assert!(
        working_out.detail.contains("busy=true"),
        "unexpected deferral detail: {}",
        working_out.detail
    );
    assert!(
        send_key_calls(&tmux_calls(&log)).is_empty(),
        "must never send-keys while OSC 7501 state=working"
    );
    let working_effect = &latest_effects(root)["wake_osc_1"];
    assert_eq!(working_effect.status, EffectStatus::Deferred);
    assert!(!working_effect.status.is_terminal());

    // 2. `blocked` (permission) record -> still Deferred, zero send-keys.
    fs::write(
        &capture,
        "\x1b]7501;state=blocked:app=claude:id=t1:kind=permission\x1b\\\n> ",
    )
    .expect("write blocked capture");
    let blocked_report = run_tick(&cfg).await.expect("blocked tick");
    let blocked_out = outcome_for(&blocked_report, "executor", "wake_osc_1");
    assert_eq!(blocked_out.status, EffectStatus::Deferred);
    assert!(
        blocked_out.detail.contains("busy=true"),
        "unexpected deferral detail: {}",
        blocked_out.detail
    );
    assert!(
        send_key_calls(&tmux_calls(&log)).is_empty(),
        "must never send-keys while OSC 7501 state=blocked"
    );
    assert_eq!(
        latest_effects(root)["wake_osc_1"].status,
        EffectStatus::Deferred
    );

    // 3. `done` record on clean prompt -> Delivered exactly once.
    fs::write(&capture, "\x1b]7501;state=done:app=claude:id=t1\x1b\\\n> ")
        .expect("write done capture");
    let done_report = run_tick(&cfg).await.expect("done tick");
    let done_out = outcome_for(&done_report, "executor", "wake_osc_1");
    assert_eq!(done_out.status, EffectStatus::Delivered);
    assert!(done_out.card_id.is_none());

    let calls = tmux_calls(&log);
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.first().is_some_and(|a| a == "capture-pane"))
            .count(),
        4,
        "three preflight captures (working, blocked, done; OSC settled skips stability sample) + one post-submit verify capture: {calls:?}"
    );
    let sends = send_key_calls(&calls);
    assert_eq!(
        sends.len(),
        2,
        "delivery sends literal prompt + Enter only after state=done: {calls:?}"
    );
    assert_eq!(
        sends[1],
        &args(&["send-keys", "-t", "%42", "Enter"]),
        "second send-keys must be Enter after literal prompt"
    );
    assert!(
        sends[0]
            .iter()
            .any(|a| a.contains("osc 7501 rev 0.4 gating")),
        "literal send-keys must carry the wake summary: {:?}",
        sends[0]
    );
    assert_eq!(
        latest_effects(root)["wake_osc_1"].status,
        EffectStatus::Delivered
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_03_tmux_unsent_draft_and_busy_footer_defer_then_deliver() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("draftwait");
    let root = area.root();
    trust_root_file(&area);
    create_task(root, "tmux_draft_task");
    configure_always_on(&area, "tmux_draft_task", 10, 2);

    let log = area.base.join("tmux_calls.log");
    let capture = area.base.join("tmux_capture.txt");
    let mock = write_tmux_mock(&area, "mock_tmux_draft.sh", &log, &capture);
    let _tmux_env = TmuxEnvGuard::set(&mock);

    let liveness = bind_tmux_seat(
        &area,
        "tmux_draft_task",
        "executor",
        "executor/pi-tmux",
        "%42",
        Some(std::process::id()),
    );
    assert_eq!(liveness, LivenessState::Live);

    enqueue_wake(
        root,
        "executor",
        "tmux_draft_task",
        "wake_draft_1",
        "draft_wait gating",
    );
    let cfg = lane_config(&area, 4.0);

    // 1. `agy` TUI busy footer -> Deferred, zero send-keys.
    fs::write(&capture, "⠋ thinking\n╭─ ⚙ WORKING [auto] ╱ agy").expect("write busy footer");
    let busy_report = run_tick(&cfg).await.expect("busy footer tick");
    let busy_out = outcome_for(&busy_report, "executor", "wake_draft_1");
    assert_eq!(busy_out.status, EffectStatus::Deferred);
    assert!(
        busy_out.detail.contains("busy=true"),
        "unexpected busy detail: {}",
        busy_out.detail
    );
    assert!(
        send_key_calls(&tmux_calls(&log)).is_empty(),
        "must never send-keys while TUI busy footer is visible"
    );
    assert_eq!(
        latest_effects(root)["wake_draft_1"].status,
        EffectStatus::Deferred
    );

    // 2. Unsent draft text above a ready footer -> Deferred, zero send-keys.
    fs::write(&capture, "> half typed\n────────\n╭─ READY ╱ agy").expect("write draft capture");
    let draft_report = run_tick(&cfg).await.expect("draft text tick");
    let draft_out = outcome_for(&draft_report, "executor", "wake_draft_1");
    assert_eq!(draft_out.status, EffectStatus::Deferred);
    assert!(
        draft_out.detail.contains("draft_non_empty=true"),
        "unexpected draft detail: {}",
        draft_out.detail
    );
    assert!(
        send_key_calls(&tmux_calls(&log)).is_empty(),
        "must never send-keys while pane holds an unsent human draft"
    );

    // 3. Legacy OSC 7577 draft=1 marker -> Deferred, zero send-keys.
    fs::write(
        &capture,
        "\x1b]7577;draft=1\x07\n> \n────────\n╭─ READY ╱ agy",
    )
    .expect("write osc7577 draft capture");
    let osc_draft_report = run_tick(&cfg).await.expect("osc 7577 draft tick");
    let osc_draft_out = outcome_for(&osc_draft_report, "executor", "wake_draft_1");
    assert_eq!(osc_draft_out.status, EffectStatus::Deferred);
    assert!(
        osc_draft_out.detail.contains("draft_non_empty=true"),
        "unexpected osc 7577 draft detail: {}",
        osc_draft_out.detail
    );
    assert!(
        send_key_calls(&tmux_calls(&log)).is_empty(),
        "must never send-keys while OSC 7577 draft=1"
    );
    assert_eq!(
        latest_effects(root)["wake_draft_1"].status,
        EffectStatus::Deferred
    );

    // 4. Clean empty prompt above ready footer -> Delivered.
    fs::write(&capture, "> \n────────\n╭─ READY ╱ agy").expect("write clean prompt");
    let clean_report = run_tick(&cfg).await.expect("clean prompt tick");
    let clean_out = outcome_for(&clean_report, "executor", "wake_draft_1");
    assert_eq!(clean_out.status, EffectStatus::Delivered);
    assert!(clean_out.card_id.is_none());

    let calls = tmux_calls(&log);
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.first().is_some_and(|a| a == "capture-pane"))
            .count(),
        6,
        "3 deferred captures + 2 stability captures on clean non-OSC tick + 1 post-submit verify capture: {calls:?}"
    );
    let sends = send_key_calls(&calls);
    assert_eq!(
        sends.len(),
        2,
        "only the final clean tick may send literal prompt + Enter: {calls:?}"
    );
    assert_eq!(
        sends[1],
        &args(&["send-keys", "-t", "%42", "Enter"]),
        "delivery must finish send-keys with Enter"
    );
    assert_eq!(
        latest_effects(root)["wake_draft_1"].status,
        EffectStatus::Delivered
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_04_tmux_unverifiable_and_exited_seats_fail_closed() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("liveness");
    let root = area.root();
    trust_root_file(&area);

    let log = area.base.join("tmux_calls.log");
    let capture = area.base.join("tmux_capture.txt");
    fs::write(&capture, "> ").expect("write clean capture");
    let mock = write_tmux_mock(&area, "mock_tmux_liveness.sh", &log, &capture);
    let _tmux_env = TmuxEnvGuard::set(&mock);

    // 1. Seat bound without PID -> liveness Unverifiable -> fails closed.
    create_task(root, "tmux_unverifiable_task");
    configure_always_on(&area, "tmux_unverifiable_task", 10, 2);
    let liveness = bind_tmux_seat(
        &area,
        "tmux_unverifiable_task",
        "executor",
        "executor/no-pid",
        "%42",
        None,
    );
    assert_eq!(liveness, LivenessState::Unverifiable);
    enqueue_wake(
        root,
        "executor",
        "tmux_unverifiable_task",
        "wake_unverifiable",
        "seat without pid",
    );

    // 2. Seat bound to an exited PID -> liveness Exited -> fails closed.
    create_task(root, "tmux_exited_task");
    configure_always_on(&area, "tmux_exited_task", 10, 2);
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .expect("spawn short-lived /bin/sh -c 'exit 0'");
    let dead_pid = child.id();
    let status = child.wait().expect("reap short-lived shell");
    assert!(status.success(), "short-lived shell must exit cleanly");
    let liveness = bind_tmux_seat(
        &area,
        "tmux_exited_task",
        "reviewer",
        "reviewer/dead-pid",
        "%43",
        Some(dead_pid),
    );
    assert_eq!(liveness, LivenessState::Exited);
    enqueue_wake(
        root,
        "reviewer",
        "tmux_exited_task",
        "wake_exited",
        "seat with exited pid",
    );

    let cfg = lane_config(&area, 4.0);
    let report = run_tick(&cfg).await.expect("fail-closed liveness tick");

    let unverifiable_out = outcome_for(&report, "executor", "wake_unverifiable");
    assert_eq!(unverifiable_out.status, EffectStatus::Failed);
    let unverifiable_card_id = unverifiable_out
        .card_id
        .clone()
        .expect("seat_unverifiable Decision Card opened");
    let unverifiable_state = task_state(root, "tmux_unverifiable_task");
    let unverifiable_card = card_for(&unverifiable_state, &unverifiable_card_id);
    assert!(
        unverifiable_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:seat_unverifiable"),
        "unexpected card context refs: {:?}",
        unverifiable_card.context_refs
    );
    assert_eq!(
        latest_effects(root)["wake_unverifiable"].status,
        EffectStatus::Failed
    );

    let exited_out = outcome_for(&report, "reviewer", "wake_exited");
    assert_eq!(exited_out.status, EffectStatus::Failed);
    let exited_card_id = exited_out
        .card_id
        .clone()
        .expect("seat_offline Decision Card opened");
    let exited_state = task_state(root, "tmux_exited_task");
    let exited_card = card_for(&exited_state, &exited_card_id);
    assert!(
        exited_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:seat_offline"),
        "unexpected card context refs: {:?}",
        exited_card.context_refs
    );
    assert_eq!(
        latest_effects(root)["wake_exited"].status,
        EffectStatus::Failed
    );

    assert!(
        tmux_calls(&log).is_empty(),
        "fail-closed seats must never invoke tmux: {:?}",
        tmux_calls(&log)
    );
    assert!(
        !log.exists(),
        "fail-closed seats must never even capture-pane"
    );
}

fn resolve_tmux_bin() -> Option<PathBuf> {
    let out = Command::new("sh")
        .args(["-c", "command -v tmux"])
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

fn tmux_socket_output(
    tmux_bin: &Path,
    socket_path: &Path,
    args: &[&str],
) -> Result<String, String> {
    let out = Command::new(tmux_bin)
        .arg("-S")
        .arg(socket_path)
        .args(args)
        .output()
        .map_err(|e| {
            format!(
                "spawn '{tmux_bin:?} -S {} {args:?}': {e}",
                socket_path.display()
            )
        })?;
    if !out.status.success() {
        return Err(format!(
            "tmux -S {} {args:?} failed: {}",
            socket_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

fn is_socket_blocked_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("operation not permitted") || lower.contains("permission denied")
}

struct TmuxServerGuard {
    tmux_bin: PathBuf,
    socket_path: PathBuf,
}

impl Drop for TmuxServerGuard {
    fn drop(&mut self) {
        let _ = Command::new(&self.tmux_bin)
            .arg("-S")
            .arg(&self.socket_path)
            .arg("kill-server")
            .output();
        let _ = fs::remove_file(&self.socket_path);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_05_real_tmux_live_pane_smoke() {
    let _serial = TEST_SERIAL.lock().await;
    let Some(tmux_bin) = resolve_tmux_bin() else {
        eprintln!("SKIP scenario_05_real_tmux_live_pane_smoke: `tmux` not found on PATH");
        return;
    };

    let area = TempArea::new("real");
    let root = area.root();
    trust_root_file(&area);

    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    // Keep Unix socket path short (<104 bytes `sun_path` limit on macOS).
    let socket_path = PathBuf::from(format!("/tmp/orbit-tmux-{}-{seq}.sock", std::process::id()));
    let session = "wake_smoke";
    if let Err(err) = tmux_socket_output(
        &tmux_bin,
        &socket_path,
        &["new-session", "-d", "-s", session, "/bin/sh"],
    ) {
        if is_socket_blocked_error(&err) {
            eprintln!(
                "SKIP scenario_05_real_tmux_live_pane_smoke: tmux socket blocked by host sandbox ({err})"
            );
            return;
        }
        panic!("start isolated tmux server + session: {err}");
    }
    let _server_guard = TmuxServerGuard {
        tmux_bin: tmux_bin.clone(),
        socket_path: socket_path.clone(),
    };

    let pane_id = match tmux_socket_output(
        &tmux_bin,
        &socket_path,
        &["display-message", "-p", "-t", session, "#{pane_id}"],
    ) {
        Ok(id) => id,
        Err(err) if is_socket_blocked_error(&err) => {
            eprintln!(
                "SKIP scenario_05_real_tmux_live_pane_smoke: tmux socket blocked by host sandbox ({err})"
            );
            return;
        }
        Err(err) => panic!("query real pane id: {err}"),
    };
    let pane_pid: u32 = tmux_socket_output(
        &tmux_bin,
        &socket_path,
        &["display-message", "-p", "-t", session, "#{pane_pid}"],
    )
    .expect("query real pane pid")
    .parse()
    .expect("pane pid is numeric");
    assert!(
        pane_id.starts_with('%'),
        "real tmux pane id must look like %N, got {pane_id:?}"
    );

    // Wrapper so `TmuxPaneTransport`'s `tmux ...` invocations hit our isolated -S socket.
    let wrapper = area.write_script(
        "tmux_socket_wrapper.sh",
        &format!(
            "#!/bin/sh\nexec '{tmux}' -S '{socket}' \"$@\"\n",
            tmux = tmux_bin.display(),
            socket = socket_path.display(),
        ),
    );
    let _tmux_env = TmuxEnvGuard::set(&wrapper);

    create_task(root, "tmux_real_task");
    configure_always_on(&area, "tmux_real_task", 10, 2);
    // Intentional shell pane (`/bin/sh` with `harness: None`) so the bare-shell agent-exit
    // guard permits live shell smoke testing while still protecting declared agent harnesses.
    let liveness = bind_tmux_seat_with_harness(
        &area,
        "tmux_real_task",
        "executor",
        "executor/real-tmux",
        None,
        &pane_id,
        Some(pane_pid),
    );
    assert_eq!(liveness, LivenessState::Live);

    const MARKER: &str = "REAL_TMUX_WAKE_MARKER_9f3a";
    enqueue_wake(
        root,
        "executor",
        "tmux_real_task",
        "wake_real_tmux",
        &format!("live pane smoke {MARKER}"),
    );

    let cfg = lane_config(&area, 6.0);
    let report = run_tick(&cfg).await.expect("real tmux wake tick");
    let outcome = outcome_for(&report, "executor", "wake_real_tmux");
    assert_eq!(
        outcome.status,
        EffectStatus::Delivered,
        "real tmux deliver failed: {}",
        outcome.detail
    );
    assert_eq!(outcome.transport, "tmux_pane");
    assert!(outcome.card_id.is_none());

    // The wake prompt must have actually landed in the live tmux pane buffer. Real
    // tmux panes are 80 columns wide, so the prompt wraps across visual lines; compare
    // with all whitespace stripped so line wrapping cannot hide the prompt text.
    let deadline = Instant::now() + Duration::from_secs(3);
    let captured = loop {
        let pane_text = tmux_socket_output(
            &tmux_bin,
            &socket_path,
            &["capture-pane", "-p", "-t", &pane_id],
        )
        .expect("capture real tmux pane");
        let flattened: String = pane_text.split_whitespace().collect::<String>();
        if flattened.contains(MARKER) {
            break pane_text;
        }
        if Instant::now() >= deadline {
            panic!("wake prompt never appeared in live tmux pane; capture:\n{pane_text}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let flattened: String = captured.split_whitespace().collect::<String>();
    assert!(
        flattened.contains(MARKER),
        "live pane buffer missing wake marker:\n{captured}"
    );
    assert!(
        flattened.contains("[Orbitwaketask=tmux_real_taskrole=executor"),
        "live pane buffer missing Orbit wake prompt header:\n{captured}"
    );
    assert_eq!(
        latest_effects(root)["wake_real_tmux"].status,
        EffectStatus::Delivered
    );
    // `_server_guard` Drop tears down the isolated server via `tmux -S <socket_path> kill-server`.
}
