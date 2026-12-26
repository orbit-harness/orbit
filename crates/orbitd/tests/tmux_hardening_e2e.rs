#![cfg(unix)]

//! E2E coverage for the hardened `tmux_pane` wake transport and daemon defer backoff.
//!
//! Exercises `TmuxPaneTransport` and `DaemonRuntime` through the real `orbitd` tick
//! pipeline (seat binding -> liveness gate -> readiness preflight -> effect journal ->
//! Decision Cards) using mock `tmux` binaries and deterministic env knobs:
//! 1. copy-mode defer (`pane_in_mode=1`), dead-pane fail-closed (`seat_offline`), and
//!    bare-shell fail-closed (`seat_agent_exited`) for agent harnesses.
//! 2. Pi bordered input-box draft detection, Pi Braille spinner busy detection, and
//!    clean idle bordered box delivery.
//! 3. Two-sample streaming stability deferral (`pane_streaming=true`) until output settles.
//! 4. Post-submit verification with exactly one retry `Enter` (never re-typing the prompt).
//! 5. `DaemonRuntime` per-ticket defer backoff (skips workers before expiry) plus
//!    deduplicated `Deferred` effect records (no `InFlight` spam for identical defers).
//!
//! All scenarios serialize on `TEST_SERIAL` because env vars (`ORBIT_TMUX_BIN`,
//! `ORBIT_CONFIG_DIR`, `ORBIT_TMUX_STABILITY_MS`, ...) are process-global. Temp dirs
//! clean up on `Drop`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    DaemonRuntime, EffectJournal, EffectRecord, EffectStatus, LaneConfig, LaneOutcome, TickReport,
    run_tick,
};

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
            "orbit-tmux-hardening-{tag}-{}-{seq}-{nanos}",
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
        format!("tmux hardening fixture {task_id}"),
        "planner/p1",
    ))
    .expect("create task");
}

fn trust_root_file(area: &TempArea) {
    trust_root(
        area.root(),
        Some("tmux hardening e2e root".to_string()),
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

fn bind_tmux_seat(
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

fn all_effects(root: &Path) -> Vec<EffectRecord> {
    EffectJournal::read_all(root).expect("read effect journal")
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

fn meta_line(dead: bool, in_mode: bool, current_command: &str, pid: u32) -> String {
    format!(
        "{}|{}|{}|{}|/tmp/orbit-fixture|c|2\n",
        if dead { 1 } else { 0 },
        if in_mode { 1 } else { 0 },
        current_command,
        pid
    )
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

fn send_key_calls(calls: &[Vec<String>]) -> Vec<Vec<String>> {
    calls
        .iter()
        .filter(|c| c.first().is_some_and(|a| a == "send-keys"))
        .cloned()
        .collect()
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

/// Mock `tmux` serving per-pane state from `state_dir/meta_<pane>` and
/// `state_dir/capture_<pane>` (pane `%42` -> `meta_42` / `capture_42`).
fn write_pane_mock(area: &TempArea, name: &str, state_dir: &Path, log: &Path) -> PathBuf {
    let body = format!(
        r#"#!/bin/sh
STATE_DIR='{state_dir}'
LOG='{log}'
line="CALL"
for a in "$@"; do
  line="$line|$a"
done
printf '%s\n' "$line" >> "$LOG"
cmd="$1"
pane=""
prev=""
for a in "$@"; do
  if [ "$prev" = "-t" ]; then pane="$a"; fi
  prev="$a"
done
key=$(printf '%s' "$pane" | tr -d '%')
case "$cmd" in
  display-message)
    f="$STATE_DIR/meta_$key"
    if [ -f "$f" ]; then cat "$f"; fi
    ;;
  capture-pane)
    f="$STATE_DIR/capture_$key"
    if [ -f "$f" ]; then cat "$f"; fi
    ;;
  send-keys)
    :
    ;;
esac
exit 0
"#,
        state_dir = state_dir.display(),
        log = log.display(),
    );
    area.write_script(name, &body)
}

/// Mock `tmux` serving a single pane from `state_dir/meta` and `state_dir/capture`.
fn write_single_pane_mock(area: &TempArea, name: &str, state_dir: &Path, log: &Path) -> PathBuf {
    let body = format!(
        r#"#!/bin/sh
STATE_DIR='{state_dir}'
LOG='{log}'
line="CALL"
for a in "$@"; do
  line="$line|$a"
done
printf '%s\n' "$line" >> "$LOG"
case "$1" in
  display-message)
    if [ -f "$STATE_DIR/meta" ]; then cat "$STATE_DIR/meta"; fi
    ;;
  capture-pane)
    if [ -f "$STATE_DIR/capture" ]; then cat "$STATE_DIR/capture"; fi
    ;;
  send-keys)
    :
    ;;
esac
exit 0
"#,
        state_dir = state_dir.display(),
        log = log.display(),
    );
    area.write_script(name, &body)
}

// ---------------------------------------------------------------------------
// Scenario 1: copy-mode defer, dead pane fail-closed, bare-shell agent-exited
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tmux_copy_mode_and_pane_dead_and_bare_shell_agent_exited() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("guards");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();

    let state_dir = area.base.join("tmux_state");
    fs::create_dir_all(&state_dir).expect("create tmux state dir");
    let log = area.base.join("tmux_calls.log");
    let mock = write_pane_mock(&area, "mock_tmux_guards.sh", &state_dir, &log);
    let _tmux_env = EnvGuard::set_path("ORBIT_TMUX_BIN", &mock);

    // 1. Copy-mode pane (`pane_in_mode=1`) -> Deferred with tmux_copy_mode=true.
    create_task(root, "tmux_copy_mode_task");
    configure_always_on(&area, "tmux_copy_mode_task", 10, 2);
    fs::write(
        state_dir.join("meta_41"),
        meta_line(false, true, "node", live_pid),
    )
    .expect("write copy-mode meta");
    fs::write(state_dir.join("capture_41"), "> ").expect("write copy-mode capture");
    assert_eq!(
        bind_tmux_seat(
            &area,
            "tmux_copy_mode_task",
            "executor",
            "executor/copy-mode",
            "%41",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "tmux_copy_mode_task",
        "wake_copy_mode",
        "copy mode defer",
    );

    // 2. Dead pane (`pane_dead=1`) -> FailedClosed seat_offline.
    create_task(root, "tmux_dead_pane_task");
    configure_always_on(&area, "tmux_dead_pane_task", 10, 2);
    fs::write(
        state_dir.join("meta_42"),
        meta_line(true, false, "node", live_pid),
    )
    .expect("write dead pane meta");
    fs::write(state_dir.join("capture_42"), "> ").expect("write dead pane capture");
    assert_eq!(
        bind_tmux_seat(
            &area,
            "tmux_dead_pane_task",
            "planner",
            "planner/dead-pane",
            "%42",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "planner",
        "tmux_dead_pane_task",
        "wake_dead_pane",
        "dead pane fail closed",
    );

    // 3. Agent harness seat whose pane dropped back to zsh -> FailedClosed seat_agent_exited.
    create_task(root, "tmux_agent_exited_task");
    configure_always_on(&area, "tmux_agent_exited_task", 10, 2);
    fs::write(
        state_dir.join("meta_43"),
        meta_line(false, false, "zsh", live_pid),
    )
    .expect("write bare shell meta");
    fs::write(state_dir.join("capture_43"), "> ").expect("write bare shell capture");
    assert_eq!(
        bind_tmux_seat(
            &area,
            "tmux_agent_exited_task",
            "reviewer",
            "reviewer/agent-exited",
            "%43",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "reviewer",
        "tmux_agent_exited_task",
        "wake_agent_exited",
        "agent exited to shell",
    );

    let cfg = lane_config(&area, 4.0);
    let report = run_tick(&cfg).await.expect("guards tick");

    let copy_mode = outcome_for(&report, "executor", "wake_copy_mode");
    assert_eq!(copy_mode.status, EffectStatus::Deferred);
    assert!(
        copy_mode.detail.contains("tmux_copy_mode=true"),
        "unexpected copy-mode deferral detail: {}",
        copy_mode.detail
    );
    assert!(copy_mode.card_id.is_none());
    assert_eq!(
        latest_effects(root)["wake_copy_mode"].status,
        EffectStatus::Deferred
    );

    let dead = outcome_for(&report, "planner", "wake_dead_pane");
    assert_eq!(dead.status, EffectStatus::Failed);
    let dead_card_id = dead
        .card_id
        .clone()
        .expect("dead pane seat_offline Decision Card");
    let dead_state = task_state(root, "tmux_dead_pane_task");
    let dead_card = card_for(&dead_state, &dead_card_id);
    assert!(
        dead_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:seat_offline"),
        "unexpected dead pane card refs: {:?}",
        dead_card.context_refs
    );

    let exited = outcome_for(&report, "reviewer", "wake_agent_exited");
    assert_eq!(exited.status, EffectStatus::Failed);
    let exited_card_id = exited
        .card_id
        .clone()
        .expect("agent exited seat_agent_exited Decision Card");
    let exited_state = task_state(root, "tmux_agent_exited_task");
    let exited_card = card_for(&exited_state, &exited_card_id);
    assert!(
        exited_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:seat_agent_exited"),
        "unexpected agent-exited card refs: {:?}",
        exited_card.context_refs
    );

    let calls = tmux_calls(&log);
    assert!(
        send_key_calls(&calls).is_empty(),
        "none of copy-mode / dead pane / bare shell may ever receive send-keys: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .filter(|c| c.first().is_some_and(|a| a == "capture-pane"))
            .count()
            == 0,
        "copy-mode / dead pane / bare shell must all resolve at the display-message preflight: {calls:?}"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.first().is_some_and(|a| a == "display-message"))
            .count(),
        3,
        "expected one metadata preflight per pane: {calls:?}"
    );
}

// ---------------------------------------------------------------------------
// Scenario 2: Pi bordered input box draft & spinner defer, clean idle delivers
// ---------------------------------------------------------------------------

const PI_IDLE_BOX: &str = "\
Turn took 3m 41s
────────────────────────────────────────
│
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main
 8.7%/1.0M (auto) | $0.071";

const PI_DRAFT_BOX: &str = "\
Turn took 3m 41s
────────────────────────────────────────
│ half typed human message
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main
 8.7%/1.0M (auto) | $0.071";

const PI_SPINNER: &str = "\
⠋ Running cargo test --workspace...
────────────────────────────────────────
│
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tmux_pi_bordered_input_box_draft_and_spinner_defer_then_deliver() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("pi-box");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();

    let state_dir = area.base.join("tmux_state");
    fs::create_dir_all(&state_dir).expect("create tmux state dir");
    let log = area.base.join("tmux_calls.log");
    let mock = write_single_pane_mock(&area, "mock_tmux_pi.sh", &state_dir, &log);
    let _tmux_env = EnvGuard::set_path("ORBIT_TMUX_BIN", &mock);
    fs::write(
        state_dir.join("meta"),
        meta_line(false, false, "node", live_pid),
    )
    .expect("write node meta");

    create_task(root, "tmux_pi_task");
    configure_always_on(&area, "tmux_pi_task", 10, 2);
    assert_eq!(
        bind_tmux_seat(
            &area,
            "tmux_pi_task",
            "executor",
            "executor/pi-tmux",
            "%42",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "tmux_pi_task",
        "wake_pi_box",
        "pi input box gating",
    );
    let cfg = lane_config(&area, 4.0);

    // 1. Unsent draft inside Pi's bordered input box -> Deferred, zero send-keys.
    fs::write(state_dir.join("capture"), PI_DRAFT_BOX).expect("write pi draft box");
    let draft_report = run_tick(&cfg).await.expect("pi draft tick");
    let draft_out = outcome_for(&draft_report, "executor", "wake_pi_box");
    assert_eq!(draft_out.status, EffectStatus::Deferred);
    assert!(
        draft_out.detail.contains("draft_non_empty=true"),
        "unexpected pi draft deferral detail: {}",
        draft_out.detail
    );
    assert!(
        send_key_calls(&tmux_calls(&log)).is_empty(),
        "must never send-keys while Pi input box holds an unsent draft"
    );
    assert_eq!(
        latest_effects(root)["wake_pi_box"].status,
        EffectStatus::Deferred
    );

    // 2. Active Braille spinner above Pi's input box -> Deferred, zero send-keys.
    fs::write(state_dir.join("capture"), PI_SPINNER).expect("write pi spinner");
    let spinner_report = run_tick(&cfg).await.expect("pi spinner tick");
    let spinner_out = outcome_for(&spinner_report, "executor", "wake_pi_box");
    assert_eq!(spinner_out.status, EffectStatus::Deferred);
    assert!(
        spinner_out.detail.contains("busy=true"),
        "unexpected pi spinner deferral detail: {}",
        spinner_out.detail
    );
    assert!(
        send_key_calls(&tmux_calls(&log)).is_empty(),
        "must never send-keys while Pi spinner is active"
    );

    // 3. Clean idle Pi bordered input box -> Delivered.
    fs::write(state_dir.join("capture"), PI_IDLE_BOX).expect("write pi idle box");
    let idle_report = run_tick(&cfg).await.expect("pi idle tick");
    let idle_out = outcome_for(&idle_report, "executor", "wake_pi_box");
    assert_eq!(idle_out.status, EffectStatus::Delivered);
    assert!(idle_out.card_id.is_none());

    let calls = tmux_calls(&log);
    let sends = send_key_calls(&calls);
    assert_eq!(
        sends.len(),
        2,
        "only the final clean idle tick may send literal prompt + Enter: {calls:?}"
    );
    assert_eq!(
        sends[0].len(),
        5,
        "first send-keys must be literal `-l` prompt: {:?}",
        sends[0]
    );
    assert_eq!(
        sends[0][..4],
        ["send-keys", "-t", "%42", "-l"],
        "unexpected literal send-keys argv: {:?}",
        sends[0]
    );
    let literal = &sends[0][4];
    assert!(
        literal.contains("[Orbit wake task=tmux_pi_task role=executor"),
        "literal prompt missing wake header: {literal:?}"
    );
    assert_eq!(
        sends[1],
        args(&["send-keys", "-t", "%42", "Enter"]),
        "second send-keys must be Enter"
    );
    assert_eq!(
        latest_effects(root)["wake_pi_box"].status,
        EffectStatus::Delivered
    );
}

// ---------------------------------------------------------------------------
// Scenario 3: two-sample streaming stability defers while output changes
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tmux_two_sample_streaming_stability_defers_while_output_changes() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("streaming");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();

    let state_dir = area.base.join("tmux_state");
    fs::create_dir_all(&state_dir).expect("create tmux state dir");
    fs::write(state_dir.join("mode"), "stream\n").expect("write stream mode");
    let log = area.base.join("tmux_calls.log");
    let mock = area.write_script(
        "mock_tmux_stream.sh",
        &format!(
            r#"#!/bin/sh
STATE_DIR='{state_dir}'
LOG='{log}'
PID='{pid}'
line="CALL"
for a in "$@"; do
  line="$line|$a"
done
printf '%s\n' "$line" >> "$LOG"
case "$1" in
  display-message)
    printf '0|0|node|%s|/tmp/orbit-fixture|c|2\n' "$PID"
    ;;
  capture-pane)
    mode=$(cat "$STATE_DIR/mode" 2>/dev/null || echo stream)
    if [ "$mode" = "static" ]; then
      printf 'all settled output\n> '
    else
      n=$(cat "$STATE_DIR/counter" 2>/dev/null || echo 0)
      n=$((n + 1))
      printf '%s\n' "$n" > "$STATE_DIR/counter"
      printf 'stream line %s\n> ' "$n"
    fi
    ;;
  send-keys)
    :
    ;;
esac
exit 0
"#,
            state_dir = state_dir.display(),
            log = log.display(),
            pid = live_pid,
        ),
    );

    let _stability_env = EnvGuard::set("ORBIT_TMUX_STABILITY_MS", "80");
    let _tmux_env = EnvGuard::set_path("ORBIT_TMUX_BIN", &mock);

    create_task(root, "tmux_stream_task");
    configure_always_on(&area, "tmux_stream_task", 10, 2);
    assert_eq!(
        bind_tmux_seat(
            &area,
            "tmux_stream_task",
            "executor",
            "executor/pi-tmux",
            "%42",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "tmux_stream_task",
        "wake_stream",
        "streaming stability gating",
    );
    let cfg = lane_config(&area, 4.0);

    // Tick 1: two captures differ (`stream line 1` vs `stream line 2`) -> Deferred.
    let streaming_report = run_tick(&cfg).await.expect("streaming tick");
    let streaming_out = outcome_for(&streaming_report, "executor", "wake_stream");
    assert_eq!(streaming_out.status, EffectStatus::Deferred);
    assert!(
        streaming_out.detail.contains("pane_streaming=true"),
        "unexpected streaming deferral detail: {}",
        streaming_out.detail
    );
    assert!(
        send_key_calls(&tmux_calls(&log)).is_empty(),
        "must never send-keys while pane output is streaming"
    );
    let counter: u32 = fs::read_to_string(state_dir.join("counter"))
        .expect("counter file")
        .trim()
        .parse()
        .expect("counter numeric");
    assert_eq!(counter, 2, "tick 1 must sample capture-pane twice");
    assert_eq!(
        latest_effects(root)["wake_stream"].status,
        EffectStatus::Deferred
    );

    // Tick 2: output settles (identical on both samples) -> Delivered.
    fs::write(state_dir.join("mode"), "static\n").expect("write static mode");
    let settled_report = run_tick(&cfg).await.expect("settled tick");
    let settled_out = outcome_for(&settled_report, "executor", "wake_stream");
    assert_eq!(settled_out.status, EffectStatus::Delivered);
    assert!(settled_out.card_id.is_none());

    let calls = tmux_calls(&log);
    let sends = send_key_calls(&calls);
    assert_eq!(
        sends.len(),
        2,
        "settled tick must deliver literal prompt + Enter only: {calls:?}"
    );
    assert_eq!(
        sends[0][..4],
        ["send-keys", "-t", "%42", "-l"],
        "unexpected literal send-keys argv: {:?}",
        sends[0]
    );
    assert!(
        sends[0][4].contains("streaming stability gating"),
        "literal prompt missing summary: {:?}",
        sends[0]
    );
    assert_eq!(
        sends[1],
        args(&["send-keys", "-t", "%42", "Enter"]),
        "settled delivery must finish with Enter"
    );
    assert_eq!(
        latest_effects(root)["wake_stream"].status,
        EffectStatus::Delivered
    );
}

// ---------------------------------------------------------------------------
// Scenario 4: single retry Enter when the wake prompt stays unsent in the box
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tmux_single_retry_enter_when_prompt_stays_unsent_in_input_box() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("retry-enter");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();

    let state_dir = area.base.join("tmux_state");
    fs::create_dir_all(&state_dir).expect("create tmux state dir");
    fs::write(state_dir.join("pre_capture"), "> ").expect("write pre-submit capture");
    fs::write(
        state_dir.join("after_capture"),
        "> [Orbit wake task=tmux_retry_task role=executor from=planner/p1] still sitting unsent in input box",
    )
    .expect("write after-submit capture");
    let log = area.base.join("tmux_calls.log");
    let mock = area.write_script(
        "mock_tmux_retry.sh",
        &format!(
            r#"#!/bin/sh
STATE_DIR='{state_dir}'
LOG='{log}'
PID='{pid}'
line="CALL"
for a in "$@"; do
  line="$line|$a"
done
printf '%s\n' "$line" >> "$LOG"
case "$1" in
  display-message)
    printf '0|0|node|%s|/tmp/orbit-fixture|c|2\n' "$PID"
    ;;
  capture-pane)
    if [ -f "$STATE_DIR/submitted" ]; then
      cat "$STATE_DIR/after_capture"
    else
      cat "$STATE_DIR/pre_capture"
    fi
    ;;
  send-keys)
    typed=0
    for a in "$@"; do
      if [ "$a" = "-l" ]; then typed=1; fi
    done
    if [ "$typed" = "1" ]; then
      : > "$STATE_DIR/submitted"
    fi
    ;;
esac
exit 0
"#,
            state_dir = state_dir.display(),
            log = log.display(),
            pid = live_pid,
        ),
    );

    let _stability_env = EnvGuard::set("ORBIT_TMUX_STABILITY_MS", "0");
    let _submit_env = EnvGuard::set("ORBIT_TMUX_SUBMIT_DELAY_MS", "20");
    let _verify_env = EnvGuard::set("ORBIT_TMUX_VERIFY_DELAY_MS", "30");
    let _tmux_env = EnvGuard::set_path("ORBIT_TMUX_BIN", &mock);

    create_task(root, "tmux_retry_task");
    configure_always_on(&area, "tmux_retry_task", 10, 2);
    assert_eq!(
        bind_tmux_seat(
            &area,
            "tmux_retry_task",
            "executor",
            "executor/pi-tmux",
            "%42",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    let summary = "retry Enter delivery guard";
    let rev = task_state(root, "tmux_retry_task").board_revision;
    enqueue_wake(root, "executor", "tmux_retry_task", "wake_retry", summary);
    let expected_prompt =
        build_wake_prompt("tmux_retry_task", "executor", "planner/p1", summary, &rev);

    let cfg = lane_config(&area, 4.0);
    let report = run_tick(&cfg).await.expect("retry enter tick");
    let outcome = outcome_for(&report, "executor", "wake_retry");
    assert_eq!(outcome.status, EffectStatus::Delivered);
    assert!(
        outcome.detail.contains("retried Enter once"),
        "delivery detail must mention the single Enter retry: {}",
        outcome.detail
    );
    assert!(outcome.card_id.is_none());
    assert!(
        latest_effects(root)["wake_retry"]
            .detail
            .contains("retried Enter once"),
        "effect journal detail must record the Enter retry: {}",
        latest_effects(root)["wake_retry"].detail
    );

    let calls = tmux_calls(&log);
    let sends = send_key_calls(&calls);
    assert_eq!(
        sends.len(),
        3,
        "expected exactly 1 literal send-keys + 2 Enter send-keys, got {sends:?}"
    );
    let literal_sends: Vec<&Vec<String>> = sends
        .iter()
        .filter(|c| c.iter().any(|a| a == "-l"))
        .collect();
    let enter_sends: Vec<&Vec<String>> = sends
        .iter()
        .filter(|c| c.last().is_some_and(|a| a == "Enter"))
        .collect();
    assert_eq!(
        literal_sends.len(),
        1,
        "prompt text must be typed exactly once (never re-typed on retry): {sends:?}"
    );
    assert_eq!(
        enter_sends.len(),
        2,
        "expected first Enter + exactly one retry Enter: {sends:?}"
    );
    assert_eq!(
        literal_sends[0][..4],
        ["send-keys", "-t", "%42", "-l"],
        "unexpected literal send-keys argv: {:?}",
        literal_sends[0]
    );
    assert_eq!(
        literal_sends[0][4], expected_prompt,
        "typed prompt must equal the built wake prompt"
    );
    for enter in &enter_sends {
        assert_eq!(
            **enter,
            args(&["send-keys", "-t", "%42", "Enter"]),
            "unexpected Enter argv: {enter:?}"
        );
    }
    let literal_index = sends
        .iter()
        .position(|c| c.iter().any(|a| a == "-l"))
        .expect("literal send index");
    let enter_indices: Vec<usize> = sends
        .iter()
        .enumerate()
        .filter(|(_, c)| c.last().is_some_and(|a| a == "Enter"))
        .map(|(i, _)| i)
        .collect();
    assert!(
        literal_index < enter_indices[0] && enter_indices[0] < enter_indices[1],
        "order must be literal prompt -> Enter -> retry Enter: {sends:?}"
    );
    assert_eq!(
        latest_effects(root)["wake_retry"].status,
        EffectStatus::Delivered
    );
}

// ---------------------------------------------------------------------------
// Scenario 5: DaemonRuntime defer backoff + deduplicated effects journal
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_runtime_defer_backoff_and_deduplicated_effects_journal() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("backoff");
    let root = area.root();
    trust_root_file(&area);
    let live_pid = std::process::id();

    let state_dir = area.base.join("tmux_state");
    fs::create_dir_all(&state_dir).expect("create tmux state dir");
    fs::write(
        state_dir.join("meta"),
        meta_line(false, false, "node", live_pid),
    )
    .expect("write meta");
    fs::write(state_dir.join("capture"), "output\n> half typed draft")
        .expect("write draft capture");
    let log = area.base.join("tmux_calls.log");
    let mock = write_single_pane_mock(&area, "mock_tmux_backoff.sh", &state_dir, &log);

    let _backoff_env = EnvGuard::set("ORBIT_DEFER_BACKOFF_BASE_MS", "250");
    let _tmux_env = EnvGuard::set_path("ORBIT_TMUX_BIN", &mock);

    create_task(root, "tmux_backoff_task");
    configure_always_on(&area, "tmux_backoff_task", 10, 2);
    assert_eq!(
        bind_tmux_seat(
            &area,
            "tmux_backoff_task",
            "executor",
            "executor/pi-tmux",
            "%42",
            Some("pi"),
            Some(live_pid),
        ),
        LivenessState::Live
    );
    enqueue_wake(
        root,
        "executor",
        "tmux_backoff_task",
        "wake_backoff",
        "defer backoff and dedup",
    );
    let cfg = lane_config(&area, 4.0);
    let mut runtime = DaemonRuntime::new();

    // Tick 1: spawns worker, drains to Deferred, records 250ms backoff.
    let tick1 = runtime
        .run_tick_nonblocking(&cfg)
        .await
        .expect("backoff tick 1");
    assert!(
        tick1.lane_outcomes.is_empty(),
        "nonblocking tick runs lanes in the background: {:?}",
        tick1.lane_outcomes
    );
    let out1 = runtime.drain_active_lanes().await;
    assert_eq!(
        out1.len(),
        1,
        "expected one deferred lane outcome: {out1:?}"
    );
    assert_eq!(out1[0].status, EffectStatus::Deferred);
    assert!(
        out1[0].detail.contains("draft_non_empty=true"),
        "unexpected deferral detail: {}",
        out1[0].detail
    );
    assert_eq!(runtime.deferred_ticket_count(), 1);
    assert_eq!(runtime.active_worker_count(), 0);
    let calls_after_tick1 = tmux_calls(&log);
    assert_eq!(
        calls_after_tick1.len(),
        2,
        "tick 1 must run display-message + capture-pane only: {calls_after_tick1:?}"
    );
    assert!(
        send_key_calls(&calls_after_tick1).is_empty(),
        "draft_wait must never send-keys"
    );

    // Tick 2 immediately (before 250ms backoff expires): no worker spawned, zero tmux calls.
    let tick2 = runtime
        .run_tick_nonblocking(&cfg)
        .await
        .expect("backoff tick 2");
    assert!(tick2.lane_outcomes.is_empty());
    assert_eq!(
        runtime.active_worker_count(),
        0,
        "defer backoff must skip spawning a worker before expiry"
    );
    let drained2 = runtime.drain_active_lanes().await;
    assert!(
        drained2.is_empty(),
        "backoff tick 2 must not have any running worker: {drained2:?}"
    );
    assert_eq!(
        tmux_calls(&log).len(),
        calls_after_tick1.len(),
        "backoff must not invoke tmux before expiry"
    );
    assert_eq!(runtime.deferred_ticket_count(), 1);

    // Tick 3 after backoff expiry: retries, still deferred with identical detail.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let tick3 = runtime
        .run_tick_nonblocking(&cfg)
        .await
        .expect("backoff tick 3");
    assert!(tick3.lane_outcomes.is_empty());
    let out3 = runtime.drain_active_lanes().await;
    assert_eq!(
        out3.len(),
        1,
        "backoff expiry must retry the ticket: {out3:?}"
    );
    assert_eq!(out3[0].status, EffectStatus::Deferred);
    assert_eq!(
        out3[0].detail, out1[0].detail,
        "identical defer reason expected across retries"
    );
    assert!(
        tmux_calls(&log).len() > calls_after_tick1.len(),
        "tick 3 must re-invoke tmux after backoff expiry"
    );

    // Journal must contain exactly one Deferred row for this ticket and zero InFlight rows.
    let records = all_effects(root);
    let ticket_records: Vec<&EffectRecord> = records
        .iter()
        .filter(|r| r.ticket_id == "wake_backoff")
        .collect();
    assert_eq!(
        ticket_records.len(),
        1,
        "identical deferrals must not append duplicate journal rows: {ticket_records:?}"
    );
    assert_eq!(ticket_records[0].status, EffectStatus::Deferred);
    assert_eq!(ticket_records[0].detail, out1[0].detail);
    assert!(
        EffectJournal::in_flight_records(&records).is_empty(),
        "deferred preflight must never write an InFlight row: {records:?}"
    );
    assert_eq!(
        latest_effects(root)["wake_backoff"].status,
        EffectStatus::Deferred
    );
}
