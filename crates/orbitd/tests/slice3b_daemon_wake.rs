#![cfg(unix)]

//! Slice 3B (`orbitd`) deterministic E2E contract tests covering all 7 RFC 0002
//! Slice 3 exit criteria:
//! 1. Isolated per-role lanes (stalled executor never blocks planner/reviewer).
//! 2. Tier 1A Pi RPC waiting explicitly on `agent_settled` before prompt + ack.
//! 3. Tier 1B ACP capability detection + fail-closed when unavailable/missing cap.
//! 4. Tier 2 tmux / portable-pty OSC 7501+7577 & `draft_wait` (never clobber draft,
//!    inject once draft clears).
//! 5. Crash-safe stranded `in_flight` -> `unverifiable` retirement (zero duplicate
//!    sends) + `restart_limit` cutoff.
//! 6. Trust-gated `.orbit/hooks/*` execution + Bark/ntfy/Feishu/Telegram payloads.
//! 7. Capability-gated remote handshake (compatible succeeds; version/capability
//!    mismatch fails closed with no silent local fallback) + daemon status/loop
//!    contracts exercised by the CLI `orbit daemon tick/status` suite.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::{trust_root, untrust_root};
use orbit_core::v5::schema::{ExecutionMode, InboxMessage, LivenessState, TaskStateV5};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, bind_role, set_task_execution_policy,
};
use orbit_core::v5::wire::{HandshakeRequest, WireCapabilities};
use orbitd::{
    DaemonLoopOptions, EffectJournal, EffectRecord, EffectStatus, HookEvent, LaneConfig,
    LaneOutcome, NotificationProvider, OscPromptState, PtySession, TickReport,
    build_notification_payload, daemon_status, execute_remote_wake, has_unsent_draft,
    run_daemon_loop, run_tick, run_transition_hooks, serve_remote_handshake,
};
use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);
// Tests spawn child processes and one scenario toggles ORBIT_TMUX_BIN; serialize them
// in-process so env mutation never races another test's `Command::spawn`.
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
            "orbit-slice3b-{tag}-{}-{seq}-{nanos}",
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
        format!("Slice 3B fixture {task_id}"),
        "planner/p1",
    ))
    .expect("create task");
}

fn trust_root_file(area: &TempArea) {
    trust_root(
        area.root(),
        Some("slice3b test root".to_string()),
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

#[allow(clippy::too_many_arguments)]
fn bind_seat_with_acp(
    area: &TempArea,
    task_id: &str,
    role: &str,
    session_id: &str,
    transport: TransportKind,
    handle: Option<String>,
    acp_session_id: Option<String>,
    host: Option<&str>,
) {
    let record = bind_role(
        area.root(),
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: role.to_string(),
            session_id: session_id.to_string(),
            harness: Some("pi".to_string()),
            transport,
            handle,
            acp_session_id,
            cwd: None,
            model: None,
            thinking: None,
            host: host.map(str::to_string),
            pid: Some(std::process::id()),
            replace: false,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind role seat");
    if host.is_some_and(|h| !h.is_empty() && h != "localhost" && h != "127.0.0.1") {
        assert_eq!(record.liveness, LivenessState::Unverifiable);
    } else {
        assert_eq!(record.liveness, LivenessState::Live);
    }
}

fn bind_seat(
    area: &TempArea,
    task_id: &str,
    role: &str,
    session_id: &str,
    transport: TransportKind,
    handle: Option<String>,
    host: Option<&str>,
) {
    bind_seat_with_acp(
        area, task_id, role, session_id, transport, handle, None, host,
    );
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

fn card_for<'a>(state: &'a TaskStateV5, card_id: &str) -> &'a orbit_core::v5::schema::DecisionCard {
    state
        .cards
        .iter()
        .find(|c| c.id == card_id)
        .unwrap_or_else(|| panic!("missing decision card {card_id}"))
}

fn pi_rpc_mock_script() -> &'static str {
    r#"#!/bin/sh
CAP="$1"
printf '{"type":"status","state":"busy"}\n'
printf '{"type":"agent_settled"}\n'
IFS= read -r line || exit 0
printf '%s\n' "$line" >> "$CAP"
printf '{"type":"ack","accepted":true}\n'
"#
}

fn pi_rpc_missing_ack_script() -> &'static str {
    r#"#!/bin/sh
CAP="$1"
printf '{"type":"agent_settled"}\n'
IFS= read -r line || exit 0
printf '%s\n' "$line" >> "$CAP"
exit 0
"#
}

fn write_acp_mock_script(area: &TempArea) -> PathBuf {
    area.write_script(
        "acp_mock.py",
        r#"import json, sys
capture = sys.argv[1] if len(sys.argv) > 1 else ""
mode = sys.argv[2] if len(sys.argv) > 2 else "ok"

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def log_req(obj):
    if capture:
        with open(capture, "a") as f:
            f.write(json.dumps(obj) + "\n")

line = sys.stdin.readline()
if not line:
    sys.exit(0)
init_req = json.loads(line)
log_req(init_req)
assert init_req.get("method") == "initialize"
assert init_req["params"]["protocolVersion"] == 1
assert "clientCapabilities" in init_req["params"]
assert "clientInfo" in init_req["params"]

agent_caps = {
    "loadSession": mode != "no_load_session",
    "promptCapabilities": {"image": False, "audio": False, "embeddedContext": True},
}
send({
    "jsonrpc": "2.0",
    "id": init_req["id"],
    "result": {
        "protocolVersion": 1,
        "agentCapabilities": agent_caps,
        "agentInfo": {"name": "mock-acp-agent", "version": "1.0.0"},
        "authMethods": [],
    },
})
if mode == "no_load_session":
    sys.exit(0)

load_line = sys.stdin.readline()
if not load_line:
    sys.exit(0)
load_req = json.loads(load_line)
log_req(load_req)
assert load_req.get("method") == "session/load"
sid = load_req["params"]["sessionId"]
send({
    "jsonrpc": "2.0",
    "method": "session/update",
    "params": {"sessionId": sid, "update": {"type": "history_replay"}},
})
send({"jsonrpc": "2.0", "id": load_req["id"], "result": {}})

prompt_line = sys.stdin.readline()
if not prompt_line:
    sys.exit(0)
prompt_req = json.loads(prompt_line)
log_req(prompt_req)
assert prompt_req.get("method") == "session/prompt"
assert prompt_req["params"]["sessionId"] == sid
assert isinstance(prompt_req["params"]["prompt"], list)
assert prompt_req["params"]["prompt"][0]["type"] == "text"

send({
    "jsonrpc": "2.0",
    "method": "session/update",
    "params": {
        "sessionId": sid,
        "update": {"type": "agent_message", "content": {"type": "text", "text": "working"}},
    },
})

if mode == "permission":
    send({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "session/request_permission",
        "params": {
            "sessionId": sid,
            "toolCall": {"title": "rm -rf /tmp/sensitive"},
            "options": [{"optionId": "allow_once", "kind": "allow_once"}],
        },
    })
    perm_resp_line = sys.stdin.readline()
    if perm_resp_line:
        log_req(json.loads(perm_resp_line))
    send({"jsonrpc": "2.0", "id": prompt_req["id"], "result": {"stopReason": "cancelled"}})
    sys.exit(0)

send({"jsonrpc": "2.0", "id": prompt_req["id"], "result": {"stopReason": "end_turn"}})
"#,
    )
}

fn write_remote_mock_script(area: &TempArea) -> PathBuf {
    area.write_script(
        "remote_mock.py",
        r#"import json, sys
mode = sys.argv[1]
capture = sys.argv[2] if len(sys.argv) > 2 else ""
line = sys.stdin.readline()
if not line:
    sys.exit(0)
req = json.loads(line)
caps = {
    "transports": ["pi_rpc", "acp", "orbit_pty", "tmux_pane", "cold_resume", "external_card"],
    "supports_decision_cards": True,
    "supports_remote_pty": True,
    "supports_draft_wait": True,
    "supports_hooks": True,
}
if mode == "ok":
    resp = {"accepted": True, "server_name": "mock-remote", "negotiated_version": 1, "capabilities": caps}
elif mode == "mismatch_version":
    resp = {"accepted": True, "server_name": "mock-remote", "negotiated_version": 9, "capabilities": caps}
elif mode == "missing_cap":
    caps2 = dict(caps)
    caps2["transports"] = ["external_card"]
    caps2["supports_remote_pty"] = False
    resp = {"accepted": True, "server_name": "mock-remote", "negotiated_version": 1, "capabilities": caps2}
elif mode == "reject":
    resp = {"accepted": False, "server_name": "mock-remote", "negotiated_version": 1, "capabilities": caps, "rejection_reason": "policy_rejected"}
else:
    sys.exit(2)
sys.stdout.write(json.dumps(resp) + "\n")
sys.stdout.flush()
if mode == "ok":
    wake_line = sys.stdin.readline()
    if wake_line:
        wake = json.loads(wake_line)
        if capture:
            with open(capture, "w") as f:
                json.dump(wake, f)
        ack = {
            "accepted": True,
            "delivered": True,
            "host": "remote-box.invalid",
            "negotiated_version": 1,
            "detail": "mock remote delivered",
        }
        sys.stdout.write(json.dumps(ack) + "\n")
        sys.stdout.flush()
"#,
    )
}

fn write_pty_scripts(area: &TempArea) -> (PathBuf, PathBuf) {
    let interactive = area.write_script(
        "pty_interactive.py",
        r#"import sys
log = sys.argv[1]
sys.stdout.write("\x1b]7501;ready;draft=1\x07\r\n> half typed human draft")
sys.stdout.flush()
while True:
    line = sys.stdin.readline()
    if not line:
        break
    with open(log, "a") as f:
        f.write(line.strip() + "\n")
    if line.strip() == "clear-draft":
        sys.stdout.write("\r\n\x1b]7501;ready;draft=0\x07\r\n> ")
        sys.stdout.flush()
    elif "ORBIT_WAKE" in line:
        sys.stdout.write("\r\nORBIT_WAKE_ACK\r\n")
        sys.stdout.flush()
"#,
    );
    let wake = area.write_script(
        "pty_wake.py",
        r#"import os, sys
state_file, log = sys.argv[1], sys.argv[2]
state = open(state_file).read().strip() if os.path.exists(state_file) else "dirty"
with open(log, "a") as f:
    f.write(f"SPAWN:{state}\n")
if state == "dirty":
    sys.stdout.write("\x1b]7501;ready;draft=1\x07\r\n> human draft keep")
else:
    sys.stdout.write("\x1b]7577;idle;draft=0\x1b\\\r\n> ")
sys.stdout.flush()
while True:
    line = sys.stdin.readline()
    if not line:
        break
    with open(log, "a") as f:
        f.write(f"{state}:{line.strip()}\n")
    if state != "dirty":
        sys.stdout.write("\r\nORBIT_WAKE_ACK\r\n")
        sys.stdout.flush()
"#,
    );
    (interactive, wake)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_01_isolated_per_role_lanes_are_non_blocking() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("lanes");
    let root = area.root();
    trust_root_file(&area);
    create_task(root, "lanes_task");
    configure_always_on(&area, "lanes_task", 10, 2);

    let capture_dir = area.base.join("captures");
    fs::create_dir_all(&capture_dir).expect("create captures dir");
    let pi_mock = area.write_script("pi_ok.sh", pi_rpc_mock_script());
    let stalled = area.write_script(
        "pi_stalled.sh",
        "#!/bin/sh\n# block waiting for stdin before ever emitting agent_settled\nIFS= read -r _never || exit 0\n",
    );

    let planner_cap = capture_dir.join("planner.jsonl");
    let executor_cap = capture_dir.join("executor.jsonl");
    let reviewer_cap = capture_dir.join("reviewer.jsonl");

    bind_seat(
        &area,
        "lanes_task",
        "planner",
        "planner/p1",
        TransportKind::PiRpc,
        Some(format!(
            "cmd:/bin/sh {} {}",
            pi_mock.display(),
            planner_cap.display()
        )),
        None,
    );
    bind_seat(
        &area,
        "lanes_task",
        "executor",
        "executor/e1",
        TransportKind::PiRpc,
        Some(format!("cmd:/bin/sh {}", stalled.display())),
        None,
    );
    bind_seat(
        &area,
        "lanes_task",
        "reviewer",
        "reviewer/r1",
        TransportKind::PiRpc,
        Some(format!(
            "cmd:/bin/sh {} {}",
            pi_mock.display(),
            reviewer_cap.display()
        )),
        None,
    );

    enqueue_wake(
        root,
        "planner",
        "lanes_task",
        "wake_lanes_planner",
        "planner plan",
    );
    enqueue_wake(
        root,
        "executor",
        "lanes_task",
        "wake_lanes_executor",
        "executor work",
    );
    enqueue_wake(
        root,
        "reviewer",
        "lanes_task",
        "wake_lanes_reviewer",
        "reviewer audit",
    );

    let cfg = LaneConfig::new(root)
        .with_trust_file(&area.trust_file)
        .with_timeout_secs(1.2);
    let mut handle = tokio::spawn(async move { run_tick(&cfg).await });

    // While the stalled executor lane is still pending (blocks until 1.2s timeout),
    // both planner and reviewer must already have received their wake prompts.
    let deadline = Instant::now() + Duration::from_millis(900);
    let mut both_captured_while_executor_pending = false;
    while Instant::now() < deadline {
        let planner_done =
            planner_cap.is_file() && fs::read_to_string(&planner_cap).is_ok_and(|s| !s.is_empty());
        let reviewer_done = reviewer_cap.is_file()
            && fs::read_to_string(&reviewer_cap).is_ok_and(|s| !s.is_empty());
        if planner_done && reviewer_done {
            both_captured_while_executor_pending = !handle.is_finished();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        both_captured_while_executor_pending,
        "planner/reviewer must deliver while stalled executor lane is still in flight"
    );

    let report = (&mut handle)
        .await
        .expect("join tick task")
        .expect("run_tick ok");
    assert!(!report.skipped_untrusted);
    assert!(report.recovered_stranded.is_empty());

    let planner_out = outcome_for(&report, "planner", "wake_lanes_planner");
    assert_eq!(planner_out.status, EffectStatus::Delivered);
    assert_eq!(planner_out.transport, "pi_rpc");
    assert!(planner_out.card_id.is_none());

    let reviewer_out = outcome_for(&report, "reviewer", "wake_lanes_reviewer");
    assert_eq!(reviewer_out.status, EffectStatus::Delivered);
    assert!(reviewer_out.card_id.is_none());

    let executor_out = outcome_for(&report, "executor", "wake_lanes_executor");
    assert_eq!(executor_out.status, EffectStatus::Failed);
    assert!(executor_out.card_id.is_some());
    assert!(executor_out.detail.contains("agent_settled"));

    let planner_prompt: Value = serde_json::from_str(
        fs::read_to_string(&planner_cap)
            .expect("planner capture")
            .lines()
            .next()
            .expect("planner prompt line"),
    )
    .expect("planner prompt JSON");
    assert_eq!(planner_prompt["type"], "prompt");
    assert_eq!(planner_prompt["target_role"], "planner");
    assert!(
        planner_prompt["text"]
            .as_str()
            .unwrap_or_default()
            .contains("planner plan")
    );
    let reviewer_prompt: Value = serde_json::from_str(
        fs::read_to_string(&reviewer_cap)
            .expect("reviewer capture")
            .lines()
            .next()
            .expect("reviewer prompt line"),
    )
    .expect("reviewer prompt JSON");
    assert_eq!(reviewer_prompt["target_role"], "reviewer");
    assert!(
        !executor_cap.exists(),
        "stalled executor must not receive prompt"
    );

    let effects = latest_effects(root);
    assert_eq!(
        effects["wake_lanes_planner"].status,
        EffectStatus::Delivered
    );
    assert_eq!(
        effects["wake_lanes_reviewer"].status,
        EffectStatus::Delivered
    );
    assert_eq!(effects["wake_lanes_executor"].status, EffectStatus::Failed);
    let state = task_state(root, "lanes_task");
    let card = card_for(
        &state,
        executor_out.card_id.as_deref().expect("executor card"),
    );
    assert!(
        card.context_refs
            .iter()
            .any(|r| r == "daemon:pi_rpc_not_settled")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_02_pi_rpc_waits_for_agent_settled_before_prompt_and_ack() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("pi-rpc");
    let root = area.root();
    trust_root_file(&area);
    create_task(root, "pi_task");
    configure_always_on(&area, "pi_task", 10, 2);

    let capture = area.base.join("pi_capture.jsonl");
    let pi_mock = area.write_script("pi_ok.sh", pi_rpc_mock_script());
    bind_seat(
        &area,
        "pi_task",
        "executor",
        "executor/e1",
        TransportKind::PiRpc,
        Some(format!(
            "cmd:/bin/sh {} {}",
            pi_mock.display(),
            capture.display()
        )),
        None,
    );
    enqueue_wake(
        root,
        "executor",
        "pi_task",
        "wake_pi_ok",
        "deliver via pi rpc",
    );

    let cfg = LaneConfig::new(root)
        .with_trust_file(&area.trust_file)
        .with_timeout_secs(4.0);
    let report = run_tick(&cfg).await.expect("run tick");
    let outcome = outcome_for(&report, "executor", "wake_pi_ok");
    assert_eq!(outcome.status, EffectStatus::Delivered);
    assert_eq!(outcome.transport, "pi_rpc");
    assert!(outcome.detail.contains("agent_settled"));
    assert!(outcome.card_id.is_none());

    let raw = fs::read_to_string(&capture).expect("pi rpc capture exists");
    let prompt: Value =
        serde_json::from_str(raw.lines().next().expect("one prompt line")).expect("prompt JSON");
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(prompt["task_id"], "pi_task");
    assert_eq!(prompt["ticket_id"], "wake_pi_ok");
    assert_eq!(prompt["target_role"], "executor");
    assert_eq!(prompt["session_id"], "executor/e1");
    assert!(
        prompt["text"]
            .as_str()
            .unwrap_or_default()
            .contains("deliver via pi rpc")
    );
    assert_eq!(
        latest_effects(root)["wake_pi_ok"].status,
        EffectStatus::Delivered
    );

    // A pan that emits agent_settled but never acks must still fail closed.
    create_task(root, "pi_noack_task");
    configure_always_on(&area, "pi_noack_task", 10, 2);
    let noack_capture = area.base.join("pi_noack_capture.jsonl");
    let noack = area.write_script("pi_noack.sh", pi_rpc_missing_ack_script());
    bind_seat(
        &area,
        "pi_noack_task",
        "reviewer",
        "reviewer/r1",
        TransportKind::PiRpc,
        Some(format!(
            "cmd:/bin/sh {} {}",
            noack.display(),
            noack_capture.display()
        )),
        None,
    );
    enqueue_wake(root, "reviewer", "pi_noack_task", "wake_pi_noack", "no ack");
    let report2 = run_tick(&cfg).await.expect("run tick no ack");
    let noack_out = outcome_for(&report2, "reviewer", "wake_pi_noack");
    assert_eq!(noack_out.status, EffectStatus::Failed);
    let state = task_state(root, "pi_noack_task");
    let card = card_for(&state, noack_out.card_id.as_deref().expect("noack card"));
    assert!(
        card.context_refs
            .iter()
            .any(|r| r == "daemon:pi_rpc_no_ack")
    );
    assert!(
        noack_capture.is_file(),
        "prompt written only after agent_settled"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_03_acp_capability_probe_and_fail_closed() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("acp");
    let root = area.root();
    trust_root_file(&area);
    let acp_script = write_acp_mock_script(&area);

    // 1. Real ACP v1 lifecycle: initialize -> session/load -> session/prompt -> session/update -> stopReason=end_turn.
    create_task(root, "acp_ok_task");
    configure_always_on(&area, "acp_ok_task", 10, 2);
    let capture = area.base.join("acp_capture.jsonl");
    bind_seat_with_acp(
        &area,
        "acp_ok_task",
        "executor",
        "executor/e1",
        TransportKind::Acp,
        Some(format!(
            "cmd:/usr/bin/python3 -u {} {} ok",
            acp_script.display(),
            capture.display()
        )),
        Some("sess_bound_123".to_string()),
        None,
    );
    enqueue_wake(root, "executor", "acp_ok_task", "wake_acp_ok", "acp prompt");

    let cfg = LaneConfig::new(root)
        .with_trust_file(&area.trust_file)
        .with_timeout_secs(4.0);
    let report = run_tick(&cfg).await.expect("run tick acp ok");
    let ok_out = outcome_for(&report, "executor", "wake_acp_ok");
    assert_eq!(ok_out.status, EffectStatus::Delivered);
    assert_eq!(ok_out.transport, "acp");
    assert!(ok_out.detail.contains("stopReason=end_turn"));
    let frames: Vec<Value> = fs::read_to_string(&capture)
        .expect("acp capture")
        .lines()
        .map(|l| serde_json::from_str(l).expect("acp JSON line"))
        .collect();
    assert_eq!(
        frames.len(),
        3,
        "initialize + session/load + session/prompt"
    );
    assert_eq!(frames[0]["method"], "initialize");
    assert_eq!(frames[1]["method"], "session/load");
    assert_eq!(frames[1]["params"]["sessionId"], "sess_bound_123");
    assert_eq!(frames[2]["method"], "session/prompt");
    assert_eq!(frames[2]["params"]["sessionId"], "sess_bound_123");
    assert_eq!(frames[2]["params"]["prompt"][0]["type"], "text");
    assert!(
        frames[2]["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("acp prompt")
    );

    // 2. Agent lacks loadSession -> fails closed (never silently spawns session/new).
    create_task(root, "acp_noload_task");
    configure_always_on(&area, "acp_noload_task", 10, 2);
    bind_seat_with_acp(
        &area,
        "acp_noload_task",
        "reviewer",
        "reviewer/r1",
        TransportKind::Acp,
        Some(format!(
            "cmd:/usr/bin/python3 -u {} {} no_load_session",
            acp_script.display(),
            area.base.join("unused_acp_noload.jsonl").display()
        )),
        Some("sess_bound_456".to_string()),
        None,
    );
    enqueue_wake(
        root,
        "reviewer",
        "acp_noload_task",
        "wake_acp_noload",
        "no loadSession",
    );

    // 3. Missing acp_session_id on bound seat -> fails closed (never spawns session/new).
    create_task(root, "acp_nosid_task");
    configure_always_on(&area, "acp_nosid_task", 10, 2);
    bind_seat(
        &area,
        "acp_nosid_task",
        "planner",
        "planner/p1",
        TransportKind::Acp,
        Some(format!(
            "cmd:/usr/bin/python3 -u {} {} ok",
            acp_script.display(),
            area.base.join("unused_acp_nosid.jsonl").display()
        )),
        None,
    );
    enqueue_wake(
        root,
        "planner",
        "acp_nosid_task",
        "wake_acp_nosid",
        "no acp_session_id",
    );

    // 4. Agent requests permission mid-wake under strict fail_closed policy -> cancelled + Decision Card.
    create_task(root, "acp_perm_task");
    configure_always_on(&area, "acp_perm_task", 10, 2);
    orbit_core::v5::sessions::set_task_acp_permission_policy(
        root,
        "acp_perm_task",
        "planner/p1",
        orbit_core::v5::schema::AcpPermissionPolicy::FailClosed,
        5.0,
    )
    .expect("set fail_closed policy");
    let perm_capture = area.base.join("acp_perm_capture.jsonl");
    bind_seat_with_acp(
        &area,
        "acp_perm_task",
        "executor",
        "executor/e2",
        TransportKind::Acp,
        Some(format!(
            "cmd:/usr/bin/python3 -u {} {} permission",
            acp_script.display(),
            perm_capture.display()
        )),
        Some("sess_perm_789".to_string()),
        None,
    );
    enqueue_wake(
        root,
        "executor",
        "acp_perm_task",
        "wake_acp_perm",
        "needs permission",
    );

    // 5. Missing ACP adapter binary -> fails closed daemon:acp_unavailable.
    create_task(root, "acp_unavailable_task");
    configure_always_on(&area, "acp_unavailable_task", 10, 2);
    bind_seat_with_acp(
        &area,
        "acp_unavailable_task",
        "solo",
        "solo/s1",
        TransportKind::Acp,
        Some("cmd:/definitely/missing/orbit-acp-adapter".to_string()),
        Some("sess_missing_bin".to_string()),
        None,
    );
    enqueue_wake(
        root,
        "solo",
        "acp_unavailable_task",
        "wake_acp_unavailable",
        "unavailable",
    );

    let report2 = run_tick(&cfg)
        .await
        .expect("run tick acp fail-closed cases");

    let noload_out = outcome_for(&report2, "reviewer", "wake_acp_noload");
    assert_eq!(noload_out.status, EffectStatus::Failed);
    let noload_state = task_state(root, "acp_noload_task");
    let noload_card = card_for(
        &noload_state,
        noload_out.card_id.as_deref().expect("noload card"),
    );
    assert!(
        noload_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:acp_load_session_unsupported")
    );

    let nosid_out = outcome_for(&report2, "planner", "wake_acp_nosid");
    assert_eq!(nosid_out.status, EffectStatus::Failed);
    let nosid_state = task_state(root, "acp_nosid_task");
    let nosid_card = card_for(
        &nosid_state,
        nosid_out.card_id.as_deref().expect("nosid card"),
    );
    assert!(
        nosid_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:acp_session_id_missing")
    );

    let perm_out = outcome_for(&report2, "executor", "wake_acp_perm");
    assert_eq!(perm_out.status, EffectStatus::Failed);
    let perm_state = task_state(root, "acp_perm_task");
    let perm_card = card_for(
        &perm_state,
        perm_out.card_id.as_deref().expect("permission card"),
    );
    assert!(
        perm_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:acp_permission_required")
    );
    let perm_frames: Vec<Value> = fs::read_to_string(&perm_capture)
        .expect("perm capture")
        .lines()
        .map(|l| serde_json::from_str(l).expect("perm JSON"))
        .collect();
    assert_eq!(
        perm_frames.last().unwrap()["result"]["outcome"]["outcome"],
        "cancelled",
        "unattended orbitd must cancel permission request fail-closed"
    );

    let unavailable_out = outcome_for(&report2, "solo", "wake_acp_unavailable");
    assert_eq!(unavailable_out.status, EffectStatus::Failed);
    let unavailable_state = task_state(root, "acp_unavailable_task");
    let unavailable_card = card_for(
        &unavailable_state,
        unavailable_out
            .card_id
            .as_deref()
            .expect("unavailable card"),
    );
    assert!(
        unavailable_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:acp_unavailable")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_04_tier2_tmux_and_pty_osc_draft_wait_never_clobbers_human_draft() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("tier2");
    let root = area.root();
    trust_root_file(&area);

    // --- TmuxPaneTransport via a real injected fake `tmux` binary ---
    let tmux_state = area.base.join("tmux_state.txt");
    let tmux_log = area.base.join("tmux_send_log.txt");
    fs::write(&tmux_state, "dirty\n").expect("write tmux dirty state");
    let tmux_script = area.write_script(
        "fake_tmux.sh",
        &format!(
            r#"#!/bin/sh
STATE='{}'
LOG='{}'
case "$1" in
  capture-pane)
    if [ -f "$STATE" ] && [ "$(cat "$STATE")" = "dirty" ]; then
      printf '\033]7501;ready;draft=1\007\n> human draft never sent'
    else
      printf '\033]7577;idle;draft=0\033\\\n> '
    fi
    ;;
  send-keys)
    printf '%s\n' "$*" >> "$LOG"
    ;;
  *)
    exit 2
    ;;
esac
"#,
            tmux_state.display(),
            tmux_log.display()
        ),
    );

    create_task(root, "tmux_task");
    configure_always_on(&area, "tmux_task", 10, 2);
    bind_seat(
        &area,
        "tmux_task",
        "executor",
        "executor/tmux",
        TransportKind::TmuxPane,
        Some("%9".to_string()),
        None,
    );
    enqueue_wake(root, "executor", "tmux_task", "wake_tmux_1", "tmux wake");

    let cfg = LaneConfig::new(root)
        .with_trust_file(&area.trust_file)
        .with_timeout_secs(4.0);
    let _tmux_env = TmuxEnvGuard::set(&tmux_script);
    let dirty_report = run_tick(&cfg).await.expect("tmux dirty tick");
    let dirty_out = outcome_for(&dirty_report, "executor", "wake_tmux_1");
    assert_eq!(dirty_out.status, EffectStatus::Deferred);
    assert!(dirty_out.detail.contains("draft_non_empty=true"));
    assert!(
        !tmux_log.exists()
            || fs::read_to_string(&tmux_log)
                .unwrap_or_default()
                .trim()
                .is_empty(),
        "tmux must NOT send-keys while human draft is present"
    );
    let deferred_effect = &latest_effects(root)["wake_tmux_1"];
    assert_eq!(deferred_effect.status, EffectStatus::Deferred);
    assert!(!deferred_effect.status.is_terminal());

    // Simulate the human clearing/sending the draft: capture-pane now reports clean idle.
    fs::write(&tmux_state, "clean\n").expect("write tmux clean state");
    let clean_report = run_tick(&cfg).await.expect("tmux clean tick");
    let clean_out = outcome_for(&clean_report, "executor", "wake_tmux_1");
    assert_eq!(clean_out.status, EffectStatus::Delivered);
    assert!(clean_out.detail.contains("draft_wait"));
    let send_log =
        fs::read_to_string(&tmux_log).expect("tmux send log written after draft cleared");
    let send_lines: Vec<&str> = send_log.lines().collect();
    assert_eq!(
        send_lines.len(),
        2,
        "literal prompt + Enter only after clean capture"
    );
    assert!(send_lines[0].contains("-t %9 -l"));
    assert!(send_lines[0].contains("tmux wake"));
    assert!(send_lines[1].contains("-t %9 Enter"));
    assert_eq!(
        latest_effects(root)["wake_tmux_1"].status,
        EffectStatus::Delivered
    );

    // --- OrbitPtyTransport + PtySession draft_wait preserving same-session draft ---
    let (interactive_script, pty_wake_script) = write_pty_scripts(&area);
    let interactive_log = area.base.join("pty_interactive_log.txt");
    let pty = std::thread::spawn({
        let root = root.to_path_buf();
        let script = interactive_script.clone();
        let log = interactive_log.clone();
        move || -> (bool, usize, usize, String) {
            let mut session = PtySession::spawn(
                "/usr/bin/python3",
                &[
                    "-u".to_string(),
                    script.display().to_string(),
                    log.display().to_string(),
                ],
                &root,
            )
            .expect("spawn portable-pty session");
            let saw_draft =
                session.wait_for_output("half typed human draft", Duration::from_secs(2));
            let deferred = !session
                .try_inject_wake("ORBIT_WAKE BEFORE CLEAR")
                .expect("deferred inject");
            std::thread::sleep(Duration::from_millis(60));
            let preserved_draft = session.transcript().contains("half typed human draft");
            session
                .write_raw(b"clear-draft\n")
                .expect("clear draft signal");
            let clear_deadline = Instant::now() + Duration::from_secs(2);
            let mut cleared = false;
            while Instant::now() < clear_deadline {
                let st: OscPromptState = session.prompt_state();
                if st.ready && !st.draft_non_empty && !has_unsent_draft(&session.transcript()) {
                    cleared = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            let injected = cleared
                && session
                    .try_inject_wake("ORBIT_WAKE PROMPT")
                    .expect("inject after clear");
            let acked = session.wait_for_output("ORBIT_WAKE_ACK", Duration::from_secs(2));
            let log_text = fs::read_to_string(&log).unwrap_or_default();
            let wake_hits = log_text
                .lines()
                .filter(|line| line.contains("ORBIT_WAKE PROMPT"))
                .count();
            let before_clear_hits = log_text.matches("BEFORE CLEAR").count();
            let still_has_draft = session.transcript().contains("half typed human draft");
            session.kill();
            (
                saw_draft && deferred && preserved_draft && still_has_draft && injected && acked,
                before_clear_hits,
                wake_hits,
                log_text,
            )
        }
    })
    .join()
    .expect("join pty thread");
    assert!(
        pty.0,
        "portable-pty draft_wait must preserve human draft, then inject after clear (log={})",
        pty.3
    );
    assert_eq!(pty.1, 0, "wake must never be injected while draft present");
    assert_eq!(pty.2, 1, "wake prompt injected exactly once after clear");

    // OrbitPtyTransport through run_tick: dirty defers (non-terminal), clean retries -> Delivered.
    let pty_state = area.base.join("pty_state.txt");
    let pty_log = area.base.join("pty_run_tick_log.txt");
    fs::write(&pty_state, "dirty\n").expect("write pty dirty state");
    create_task(root, "pty_task");
    configure_always_on(&area, "pty_task", 10, 2);
    bind_seat(
        &area,
        "pty_task",
        "executor",
        "executor/pty",
        TransportKind::OrbitPty,
        Some(format!(
            "cmd:/usr/bin/python3 -u {} {} {}",
            pty_wake_script.display(),
            pty_state.display(),
            pty_log.display()
        )),
        None,
    );
    enqueue_wake(root, "executor", "pty_task", "wake_pty_1", "pty wake");

    let pty_dirty_report = run_tick(&cfg).await.expect("pty dirty tick");
    let pty_dirty_out = outcome_for(&pty_dirty_report, "executor", "wake_pty_1");
    assert_eq!(pty_dirty_out.status, EffectStatus::Deferred);
    assert!(pty_dirty_out.detail.contains("draft_wait"));
    let pty_log_dirty = fs::read_to_string(&pty_log).unwrap_or_default();
    assert!(pty_log_dirty.contains("SPAWN:dirty"));
    assert!(
        !pty_log_dirty.contains("ORBIT_WAKE"),
        "no wake injected into dirty PTY"
    );
    assert_eq!(
        latest_effects(root)["wake_pty_1"].status,
        EffectStatus::Deferred
    );

    fs::write(&pty_state, "clean\n").expect("write pty clean state");
    let pty_clean_report = run_tick(&cfg).await.expect("pty clean tick");
    let pty_clean_out = outcome_for(&pty_clean_report, "executor", "wake_pty_1");
    assert_eq!(pty_clean_out.status, EffectStatus::Delivered);
    assert!(pty_clean_out.detail.contains("ORBIT_WAKE_ACK"));
    let pty_log_clean = fs::read_to_string(&pty_log).expect("pty log after clean tick");
    assert!(pty_log_clean.contains("SPAWN:clean"));
    let wake_lines: Vec<&str> = pty_log_clean
        .lines()
        .filter(|line| line.starts_with("clean:") && line.contains("pty wake"))
        .collect();
    assert_eq!(
        wake_lines.len(),
        1,
        "wake delivered once after draft clears"
    );
    assert_eq!(
        latest_effects(root)["wake_pty_1"].status,
        EffectStatus::Delivered
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_05_crash_recovery_stranded_effect_and_restart_limit_cutoff() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("crash");
    let root = area.root();
    trust_root_file(&area);

    // --- Stranded `in_flight` effect retired to `unverifiable`, never resent ---
    create_task(root, "crash_task");
    configure_always_on(&area, "crash_task", 10, 2);
    let capture = area.base.join("crash_capture.jsonl");
    let pi_mock = area.write_script("pi_ok.sh", pi_rpc_mock_script());
    bind_seat(
        &area,
        "crash_task",
        "executor",
        "executor/crashed",
        TransportKind::PiRpc,
        Some(format!(
            "cmd:/bin/sh {} {}",
            pi_mock.display(),
            capture.display()
        )),
        None,
    );
    enqueue_wake(
        root,
        "executor",
        "crash_task",
        "wake_crashed_1",
        "stalled before crash",
    );
    let in_flight = EffectRecord {
        effect_id: EffectRecord::make_id("wake_crashed_1", EffectStatus::InFlight, 1, "crash"),
        ticket_id: "wake_crashed_1".to_string(),
        task_id: "crash_task".to_string(),
        target_role: "executor".to_string(),
        session_id: Some("executor/crashed".to_string()),
        transport: "pi_rpc".to_string(),
        status: EffectStatus::InFlight,
        attempt: 1,
        detail: "simulated daemon SIGKILL while delivery in flight".to_string(),
        card_id: None,
        ts: now_board_timestamp(),
    };
    EffectJournal::append(root, &in_flight, 5.0).expect("append stranded in_flight record");

    let cfg = LaneConfig::new(root)
        .with_trust_file(&area.trust_file)
        .with_timeout_secs(4.0);
    let report = run_tick(&cfg).await.expect("crash recovery tick");
    assert!(!report.skipped_untrusted);
    assert_eq!(report.recovered_stranded.len(), 1);
    let retired = &report.recovered_stranded[0];
    assert_eq!(retired.ticket_id, "wake_crashed_1");
    assert_eq!(retired.status, EffectStatus::Unverifiable);
    let stranded_card_id = retired
        .card_id
        .clone()
        .expect("stranded_effect card opened");
    assert!(
        report.lane_outcomes.is_empty(),
        "stranded terminal ticket must not be dispatched in same tick"
    );
    assert!(
        !capture.exists(),
        "retired stranded effect must never be blindly resent"
    );
    let state = task_state(root, "crash_task");
    let card = card_for(&state, &stranded_card_id);
    assert!(card.title.contains("Stranded wake effect"));
    assert!(
        card.context_refs
            .iter()
            .any(|r| r == "daemon:stranded_effect")
    );
    let effects = latest_effects(root);
    assert_eq!(effects["wake_crashed_1"].status, EffectStatus::Unverifiable);
    assert_eq!(
        effects["wake_crashed_1"].card_id.as_deref(),
        Some(stranded_card_id.as_str())
    );
    assert!(
        EffectJournal::in_flight_records(&EffectJournal::read_all(root).expect("read journal"))
            .is_empty()
    );

    // Subsequent tick neither recovers nor resends.
    let report_again = run_tick(&cfg).await.expect("second recovery tick");
    assert!(report_again.recovered_stranded.is_empty());
    assert!(report_again.lane_outcomes.is_empty());
    assert!(!capture.exists());

    // --- ColdResume restart_limit cutoff: 2 attempts fail, 3rd fails closed with card ---
    create_task(root, "restart_task");
    configure_always_on(&area, "restart_task", 10, 2);
    let resume_log = area.base.join("cold_resume_invocations.log");
    let resume_fail = area.write_script(
        "cold_fail.sh",
        &format!(
            "#!/bin/sh\nprintf 'invoked\\n' >> '{}'\nexit 1\n",
            resume_log.display()
        ),
    );
    bind_seat(
        &area,
        "restart_task",
        "executor",
        "executor/cold",
        TransportKind::ColdResume,
        Some(format!("cmd:/bin/sh {}", resume_fail.display())),
        None,
    );
    for idx in 1..=3 {
        enqueue_wake(
            root,
            "executor",
            "restart_task",
            &format!("wake_cold_{idx}"),
            &format!("cold resume attempt {idx}"),
        );
    }
    let restart_report = run_tick(&cfg).await.expect("restart limit tick");
    assert_eq!(
        restart_report.lane_outcomes.len(),
        3,
        "all three tickets processed sequentially in executor lane"
    );
    let out1 = outcome_for(&restart_report, "executor", "wake_cold_1");
    let out2 = outcome_for(&restart_report, "executor", "wake_cold_2");
    let out3 = outcome_for(&restart_report, "executor", "wake_cold_3");
    assert_eq!(out1.status, EffectStatus::Failed);
    assert_eq!(out2.status, EffectStatus::Failed);
    assert_eq!(out3.status, EffectStatus::Failed);
    assert!(out1.card_id.is_some());
    assert!(out2.card_id.is_some());
    let cutoff_card_id = out3.card_id.clone().expect("restart_limit card opened");
    assert!(out3.detail.contains("restart_limit reached (2/2)"));

    let restart_state = task_state(root, "restart_task");
    let cutoff_card = card_for(&restart_state, &cutoff_card_id);
    assert!(
        cutoff_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:restart_limit_exceeded")
    );
    assert_eq!(
        fs::read_to_string(&resume_log)
            .expect("cold resume invocations log")
            .lines()
            .count(),
        2,
        "cold_resume command must not execute after restart_limit cutoff"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_06_trust_gated_hooks_and_notification_payloads() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("hooks");
    let root = area.root();
    let hook_dir = root.join(".orbit/hooks");
    fs::create_dir_all(&hook_dir).expect("create hooks dir");
    let hook_body = r#"#!/bin/sh
PAYLOAD=$(cat)
printf 'event=%s task=%s payload=%s\n' "$ORBIT_EVENT" "$ORBIT_TASK_ID" "$PAYLOAD" >> "$ORBIT_ROOT/.orbit/hook-capture.log"
printf 'hook-ok'
"#;
    for name in ["on-wake.sh", "on-card.sh", "on-handoff.sh"] {
        fs::write(hook_dir.join(name), hook_body).expect("write hook script");
    }

    trust_root_file(&area);
    create_task(root, "hook_task");
    configure_always_on(&area, "hook_task", 10, 2);
    // Start from an untrusted registry to prove tick/hooks fail closed.
    untrust_root(root, Some(&area.trust_file)).expect("untrust fixture root");
    let capture = area.base.join("hook_pi_capture.jsonl");
    let pi_mock = area.write_script("pi_ok.sh", pi_rpc_mock_script());
    bind_seat(
        &area,
        "hook_task",
        "executor",
        "executor/e1",
        TransportKind::PiRpc,
        Some(format!(
            "cmd:/bin/sh {} {}",
            pi_mock.display(),
            capture.display()
        )),
        None,
    );
    enqueue_wake(root, "executor", "hook_task", "wake_hook_1", "trusted wake");
    let hook_capture = root.join(".orbit/hook-capture.log");

    let cfg = LaneConfig::new(root)
        .with_trust_file(&area.trust_file)
        .with_timeout_secs(4.0);

    // Untrusted: tick skips lanes + hooks; direct hook call skips cleanly.
    let untrusted_report = run_tick(&cfg).await.expect("untrusted tick");
    assert!(untrusted_report.skipped_untrusted);
    assert!(untrusted_report.lane_outcomes.is_empty());
    assert!(!capture.exists());
    assert!(!hook_capture.exists());
    let untrusted_hook = run_transition_hooks(
        root,
        HookEvent::OnWake,
        "hook_task",
        &json!({"ticket_id": "wake_hook_1"}),
        Some(&area.trust_file),
        5.0,
    )
    .await
    .expect("untrusted hook call");
    assert!(untrusted_hook.skipped_untrusted);
    assert!(untrusted_hook.executed.is_empty());
    assert!(!hook_capture.exists());

    // Trust the project: tick delivers wake + runs on-wake hook.
    trust_root_file(&area);
    let trusted_report = run_tick(&cfg).await.expect("trusted tick");
    assert!(!trusted_report.skipped_untrusted);
    let wake_out = outcome_for(&trusted_report, "executor", "wake_hook_1");
    assert_eq!(wake_out.status, EffectStatus::Delivered);
    let hook_lines: Vec<String> = fs::read_to_string(&hook_capture)
        .expect("on-wake hook capture")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(hook_lines.len(), 1);
    assert!(hook_lines[0].starts_with("event=on-wake task=hook_task payload="));
    let hook_payload: Value =
        serde_json::from_str(&hook_lines[0]["event=on-wake task=hook_task payload=".len()..])
            .expect("hook payload JSON");
    assert_eq!(hook_payload["ticket_id"], "wake_hook_1");
    assert_eq!(hook_payload["role"], "executor");
    assert_eq!(hook_payload["transport"], "pi_rpc");
    assert_eq!(hook_payload["status"], "delivered");

    // Direct trusted transition hook returns execution report (stdout + exit code).
    let handoff_report = run_transition_hooks(
        root,
        HookEvent::OnHandoff,
        "hook_task",
        &json!({"msg": "handoff test"}),
        Some(&area.trust_file),
        5.0,
    )
    .await
    .expect("trusted handoff hook");
    assert!(!handoff_report.skipped_untrusted);
    assert_eq!(handoff_report.executed.len(), 1);
    assert_eq!(handoff_report.executed[0].exit_code, 0);
    assert_eq!(handoff_report.executed[0].stdout, "hook-ok");
    assert!(
        fs::read_to_string(&hook_capture)
            .unwrap_or_default()
            .contains("event=on-handoff task=hook_task payload=")
    );

    // Fail-closed Decision Card triggers on-card hook too.
    create_task(root, "hook_unbound_task");
    configure_always_on(&area, "hook_unbound_task", 10, 2);
    enqueue_wake(
        root,
        "reviewer",
        "hook_unbound_task",
        "wake_hook_unbound",
        "unbound reviewer",
    );
    let card_report = run_tick(&cfg).await.expect("trusted card tick");
    let card_out = outcome_for(&card_report, "reviewer", "wake_hook_unbound");
    assert_eq!(card_out.status, EffectStatus::Failed);
    assert!(card_out.card_id.is_some());
    let all_hook_lines: Vec<String> = fs::read_to_string(&hook_capture)
        .expect("hook capture with on-card")
        .lines()
        .map(str::to_string)
        .collect();
    let card_hook_line = all_hook_lines
        .iter()
        .find(|l| l.starts_with("event=on-card"))
        .expect("on-card hook executed");
    assert!(card_hook_line.contains("\"reason\":\"role_unbound\""));

    // --- Built-in notification payload templates ---
    let bark = build_notification_payload(
        NotificationProvider::Bark,
        "Wake failed",
        "executor lane blocked",
        "task_42",
        HookEvent::OnCard,
        None,
    );
    assert_eq!(bark["title"], "Wake failed");
    assert_eq!(bark["body"], "executor lane blocked");
    assert_eq!(bark["group"], "orbit:task_42");
    assert_eq!(bark["sound"], "minuet");
    assert_eq!(bark["event"], "on-card");

    let ntfy_default = build_notification_payload(
        NotificationProvider::Ntfy,
        "Handoff",
        "planner -> executor",
        "task_42",
        HookEvent::OnHandoff,
        None,
    );
    assert_eq!(ntfy_default["topic"], "orbit-alerts");
    assert_eq!(ntfy_default["title"], "Handoff");
    assert_eq!(ntfy_default["message"], "planner -> executor");
    let ntfy_tags = ntfy_default["tags"].as_array().expect("ntfy tags array");
    assert!(ntfy_tags.iter().any(|v| v == "orbit"));
    assert!(ntfy_tags.iter().any(|v| v == "task_42"));
    assert!(ntfy_tags.iter().any(|v| v == "on-handoff"));
    let ntfy_custom = build_notification_payload(
        NotificationProvider::Ntfy,
        "Done",
        "all green",
        "task_42",
        HookEvent::OnDone,
        Some("orbit-prod"),
    );
    assert_eq!(ntfy_custom["topic"], "orbit-prod");
    assert_eq!(ntfy_custom["tags"].as_array().expect("tags").len(), 3);

    let feishu = build_notification_payload(
        NotificationProvider::Feishu,
        "Blocked",
        "need human decision",
        "task_42",
        HookEvent::OnBlocked,
        None,
    );
    assert_eq!(feishu["msg_type"], "text");
    let feishu_text = feishu["content"]["text"].as_str().expect("feishu text");
    assert!(feishu_text.contains("[Orbit/task_42] Blocked"));
    assert!(feishu_text.contains("need human decision"));
    assert!(feishu_text.contains("(on-blocked)"));

    let telegram = build_notification_payload(
        NotificationProvider::Telegram,
        "Review",
        "planner awaiting review",
        "task_42",
        HookEvent::OnHandoff,
        Some("chat-99"),
    );
    assert_eq!(telegram["chat_id"], "chat-99");
    assert_eq!(telegram["parse_mode"], "Markdown");
    let tg_text = telegram["text"].as_str().expect("telegram text");
    assert!(tg_text.contains("[Orbit/task_42] Review"));
    assert!(tg_text.contains("planner awaiting review"));
    let telegram_no_chat = build_notification_payload(
        NotificationProvider::Telegram,
        "Review",
        "body",
        "task_42",
        HookEvent::OnHandoff,
        None,
    );
    assert!(telegram_no_chat.get("chat_id").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_07_capability_gated_remote_handshake_and_daemon_contracts() {
    let _serial = TEST_SERIAL.lock().await;
    let area = TempArea::new("remote");
    let root = area.root();
    trust_root_file(&area);
    let remote_script = write_remote_mock_script(&area);

    // Core wire wrapper delegates strictly to orbit_core negotiate_handshake.
    let req = HandshakeRequest {
        client_name: "orbitd-test".to_string(),
        protocol_version: 1,
        min_protocol_version: 1,
        required_capabilities: vec!["pi_rpc".to_string(), "draft_wait".to_string()],
        remote_authority_required: true,
    };
    let caps = WireCapabilities::default();
    let wrapped = serve_remote_handshake(&req, "mock-remote", &caps).expect("serve handshake");
    assert!(wrapped.accepted);
    assert_eq!(wrapped.server_name, "mock-remote");
    assert_eq!(wrapped.negotiated_version, 1);
    let bad_version_req = HandshakeRequest {
        protocol_version: 9,
        min_protocol_version: 9,
        ..req.clone()
    };
    let mismatch = serve_remote_handshake(&bad_version_req, "mock-remote", &caps)
        .expect_err("serve mismatch must fail closed");
    assert_eq!(mismatch.code, 3);
    assert_eq!(
        mismatch
            .details
            .get("fallback_allowed")
            .and_then(Value::as_bool),
        Some(false)
    );

    // Direct execute_remote_wake: compatible succeeds, mismatches fail closed.
    let payload = orbitd::RemoteWakePayload {
        ticket_id: "wake_remote_ok".to_string(),
        task_id: "remote_ok_task".to_string(),
        target_role: "executor".to_string(),
        session_id: "executor/remote".to_string(),
        prompt_text: "remote prompt".to_string(),
    };
    let capture = area.base.join("remote_wake_capture.json");
    let ok_argv = vec![
        "/usr/bin/python3".to_string(),
        remote_script.display().to_string(),
        "ok".to_string(),
        capture.display().to_string(),
    ];
    let resp = execute_remote_wake(
        &ok_argv,
        "remote-box.invalid",
        vec!["pi_rpc".to_string()],
        &payload,
        5.0,
    )
    .await
    .expect("compatible remote wake");
    assert!(resp.accepted);
    assert!(resp.delivered);
    assert_eq!(resp.host, "remote-box.invalid");
    assert_eq!(resp.negotiated_version, 1);
    let captured: Value = serde_json::from_slice(&fs::read(&capture).expect("read remote capture"))
        .expect("remote capture JSON");
    assert_eq!(captured["ticket_id"], "wake_remote_ok");
    assert_eq!(captured["prompt_text"], "remote prompt");

    for (mode, expected_code, expected_cap) in [
        ("mismatch_version", "wire_version_mismatch", None),
        ("missing_cap", "wire_capability_missing", Some("pi_rpc")),
        ("reject", "remote_handshake_rejected", None),
    ] {
        let argv = vec![
            "/usr/bin/python3".to_string(),
            remote_script.display().to_string(),
            mode.to_string(),
        ];
        let err = execute_remote_wake(
            &argv,
            "remote-box.invalid",
            vec!["pi_rpc".to_string()],
            &payload,
            5.0,
        )
        .await
        .expect_err("mismatched remote must fail closed");
        assert_eq!(err.code, 3, "mode={mode}");
        assert_eq!(
            err.details.get("code").and_then(Value::as_str),
            Some(expected_code),
            "mode={mode}"
        );
        assert_eq!(
            err.details.get("fallback_allowed").and_then(Value::as_bool),
            Some(false),
            "mode={mode} must forbid silent local fallback"
        );
        if mode == "missing_cap" {
            let missing = err
                .details
                .get("missing_capabilities")
                .and_then(Value::as_array)
                .expect("missing_capabilities");
            assert!(missing.iter().any(|v| v == expected_cap.unwrap()));
        }
        assert!(err.message.contains("refusing silent local fallback"));
    }

    // Through run_tick: unverifiable remote seat dispatches over remote wire and delivers.
    create_task(root, "remote_ok_task");
    configure_always_on(&area, "remote_ok_task", 10, 2);
    let remote_capture = area.base.join("remote_tick_capture.json");
    bind_seat(
        &area,
        "remote_ok_task",
        "executor",
        "executor/remote",
        TransportKind::PiRpc,
        Some(format!(
            "remote:/usr/bin/python3 {} ok {}",
            remote_script.display(),
            remote_capture.display()
        )),
        Some("remote-box.invalid"),
    );
    enqueue_wake(
        root,
        "executor",
        "remote_ok_task",
        "wake_remote_ok",
        "remote ok",
    );

    let cfg = LaneConfig::new(root)
        .with_trust_file(&area.trust_file)
        .with_timeout_secs(5.0);
    let report = run_tick(&cfg).await.expect("remote ok tick");
    let ok_out = outcome_for(&report, "executor", "wake_remote_ok");
    assert_eq!(ok_out.status, EffectStatus::Delivered);
    assert_eq!(ok_out.transport, "remote_wire");
    assert!(ok_out.card_id.is_none());
    let tick_captured: Value =
        serde_json::from_slice(&fs::read(&remote_capture).expect("read remote tick capture"))
            .expect("remote tick capture JSON");
    assert_eq!(tick_captured["task_id"], "remote_ok_task");
    assert!(
        tick_captured["prompt_text"]
            .as_str()
            .unwrap_or_default()
            .contains("remote ok")
    );
    assert_eq!(
        latest_effects(root)["wake_remote_ok"].status,
        EffectStatus::Delivered
    );

    // Through run_tick: capability mismatch fails closed to Decision Card, no local fallback.
    create_task(root, "remote_bad_task");
    configure_always_on(&area, "remote_bad_task", 10, 2);
    bind_seat(
        &area,
        "remote_bad_task",
        "executor",
        "executor/remote-bad",
        TransportKind::PiRpc,
        Some(format!(
            "remote:/usr/bin/python3 {} missing_cap",
            remote_script.display()
        )),
        Some("remote-box.invalid"),
    );
    enqueue_wake(
        root,
        "executor",
        "remote_bad_task",
        "wake_remote_bad",
        "remote must fail closed",
    );
    let bad_report = run_tick(&cfg).await.expect("remote bad tick");
    let bad_out = outcome_for(&bad_report, "executor", "wake_remote_bad");
    assert_eq!(bad_out.status, EffectStatus::Failed);
    assert_eq!(bad_out.transport, "remote_wire");
    let bad_card_id = bad_out.card_id.clone().expect("remote failure card");
    assert!(bad_out.detail.contains("refusing silent local fallback"));
    let bad_state = task_state(root, "remote_bad_task");
    let bad_card = card_for(&bad_state, &bad_card_id);
    assert!(
        bad_card
            .context_refs
            .iter()
            .any(|r| r == "daemon:remote_handshake_failed")
    );
    assert!(bad_card.prompt.contains("refusing silent local fallback"));
    assert_eq!(
        latest_effects(root)["wake_remote_bad"].status,
        EffectStatus::Failed
    );

    // Daemon status report + bounded daemon loop write/clean PID state.
    let status_before = daemon_status(root).expect("daemon status before loop");
    assert!(!status_before.running);
    assert_eq!(status_before.liveness, "exited");
    assert!(status_before.pid_info.is_none());
    assert_eq!(status_before.effect_counts["delivered"], 1);
    assert_eq!(status_before.effect_counts["failed"], 1);
    assert_eq!(status_before.pending_inbox_by_role["executor"], 0);

    let reports = run_daemon_loop(DaemonLoopOptions {
        root: root.to_path_buf(),
        poll_ms: 25,
        max_ticks: Some(2),
        timeout_secs: 2.0,
        trust_file: Some(area.trust_file.clone()),
    })
    .await
    .expect("bounded daemon loop");
    assert_eq!(reports.len(), 2);
    assert!(!root.join(".orbit/daemon/pid.json").exists());
    let status_after = daemon_status(root).expect("daemon status after loop");
    assert!(!status_after.running);
    assert_eq!(status_after.liveness, "exited");
    assert!(status_after.pid_info.is_none());
}
