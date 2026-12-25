#![cfg(unix)]

//! Stage 04 (Track 3B) Production ACP-First Always-On integration contract tests:
//! 1. Continuous-chain `hop_count` auto-reset on human check-in (`record_decision`,
//!    `answer_card`, stage transition, human handoff) while autonomous loops still hit `max_hops`.
//! 2. Local PID-less ACP seats (`pid: None`, non-empty `acp_session_id`) evaluate `Live`
//!    and deliver cleanly; remote-host ACP seats remain `Unverifiable`.
//! 3. `AcpTransport` prefers `session/resume` over `session/load` when advertised, and
//!    cleanly falls back to `session/load` when only `loadSession` is supported.
//! 4. Streaming `session/update` notifications reset the idle heartbeat timeout and append
//!    readable progress lines to `.orbit/tasks/<task>/runs/<ticket_id>/acp.log`.
//! 5. Safe ACP permission policy engine:
//!    - `supervised` (default): bridges `session/request_permission` to a live `Select`
//!      Decision Card and forwards the human's exact `optionId` over JSON-RPC.
//!    - `workspace_auto`: auto-approves workspace-safe read/test tool calls while still
//!      gating destructive commands (`rm -rf`) through a Decision Card.
//! 6. `acp_auth_required` fail-closed diagnostic surfaces `initialize.result.authMethods`.
//! 7. `DaemonRuntime::run_tick_nonblocking` dispatches per-role ACP turns in background
//!    workers without blocking other roles + `acp_client` (`probe_acp_adapter`,
//!    `list_acp_sessions`, `create_acp_session`) round-trip cleanly.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orbit_core::storage::{
    AnswerCardRequest, CreateTaskRequest, DecisionV5Request, HandoffV5Request, JsonlDirStorage,
    OpenCardRequest, OpenMode, Storage,
};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::{WakeDecision, evaluate_wake_policy, trust_root};
use orbit_core::v5::schema::{
    AcpPermissionPolicy, CardStatus, DecisionCardKind, ExecutionMode, InboxMessage, LivenessState,
    WorkState,
};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, bind_role, increment_task_hop_count, list_sessions,
    set_task_acp_permission_policy, set_task_execution_policy,
};
use orbitd::{
    DaemonRuntime, EffectJournal, EffectStatus, LaneConfig, create_acp_session, list_acp_sessions,
    probe_acp_adapter, run_tick,
};
use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);
static TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard {
    key: &'static str,
    old: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let old = std::env::var_os(key);
        // SAFETY: tests in this integration binary serialize via TEST_SERIAL.
        unsafe { std::env::set_var(key, val) };
        Self { key, old }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: tests in this integration binary serialize via TEST_SERIAL.
        unsafe {
            match &self.old {
                Some(v) => std::env::set_var(self.key, v),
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
            "orbit-stage04-{tag}-{}-{seq}-{nanos}",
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
        let config_guard = EnvGuard::set(
            "ORBIT_CONFIG_DIR",
            config_dir.to_str().expect("utf8 temp config dir"),
        );
        trust_root(
            &root,
            Some("stage04 test root".to_string()),
            Some(&trust_file),
        )
        .expect("trust root");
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

fn create_always_on_task(area: &TempArea, task_id: &str, max_hops: u32) {
    let mut rw = JsonlDirStorage::open(area.root(), OpenMode::ReadWrite).expect("open rw");
    rw.create_task(CreateTaskRequest::simple(
        task_id,
        format!("Stage 04 fixture {task_id}"),
        "planner/p1",
    ))
    .expect("create task");
    drop(rw);
    set_task_execution_policy(
        area.root(),
        task_id,
        "planner/p1",
        ExecutionMode::AlwaysOn,
        Some(max_hops),
        Some(3),
        Some(false),
        true,
        Some(&area.trust_file),
        5.0,
    )
    .expect("enable always-on");
}

fn enqueue_wake(root: &Path, task_id: &str, target_role: &str, ticket_id: &str, summary: &str) {
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).expect("open ro");
    let state = ro.get_task(task_id).expect("get task");
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open rw");
    rw.append_inbox(
        target_role,
        InboxMessage {
            id: ticket_id.to_string(),
            ts: now_board_timestamp(),
            task_id: task_id.to_string(),
            slice_id: None,
            from_actor: "planner/p1".to_string(),
            target_role: target_role.to_string(),
            kind: "wake".to_string(),
            summary: summary.to_string(),
            board_revision: state.board_revision,
            op_id: None,
        },
    )
    .expect("append wake ticket");
}

#[tokio::test]
async fn scenario_01_hop_count_resets_on_human_checkin_and_still_caps_autonomous_loops() {
    let _guard = TEST_SERIAL.lock().await;
    let area = TempArea::new("hops");
    create_always_on_task(&area, "hops_task", 3);

    // Bind live PID-less ACP seats for planner & executor.
    for (role, sid) in [("planner", "planner/p1"), ("executor", "executor/e1")] {
        bind_role(
            area.root(),
            BindRoleRequest {
                task_id: "hops_task".to_string(),
                role: role.to_string(),
                session_id: sid.to_string(),
                harness: Some("antigravity".to_string()),
                transport: TransportKind::Acp,
                handle: Some("cmd:true".to_string()),
                acp_session_id: Some(format!("sess_{role}")),
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: None,
                replace: true,
                liveness_override: None,
            },
            5.0,
        )
        .expect("bind seat");
    }

    // 1) Consecutive autonomous agent hops increment hop_count up to max_hops=3 and then block.
    for hop in 1..=3u32 {
        let mut rw = JsonlDirStorage::open(area.root(), OpenMode::ReadWrite).expect("open rw");
        let (st, _) = rw
            .apply_handoff(HandoffV5Request {
                task_id: "hops_task".to_string(),
                actor: if hop % 2 == 1 {
                    "planner/p1".to_string()
                } else {
                    "executor/e1".to_string()
                },
                msg: format!("autonomous hop {hop}"),
                expected_revision: None,
                state: Some(WorkState::Ready),
                stage: None,
                next: None,
                blocked_by: None,
                evidence: Vec::new(),
                op_id: None,
                inbox_target_role: None,
            })
            .expect("agent handoff");
        drop(rw);
        assert!(matches!(
            evaluate_wake_policy(&st, "executor", true),
            WakeDecision::Enqueue { .. }
        ));
        let bumped = increment_task_hop_count(area.root(), "hops_task", 5.0).expect("bump hop");
        assert_eq!(bumped.hop_count, hop);
    }

    // 4th autonomous wake must hit max_hops_exceeded!
    {
        let ro = JsonlDirStorage::open(area.root(), OpenMode::ReadOnly).expect("open ro");
        let st = ro.get_task("hops_task").expect("get task");
        assert_eq!(st.hop_count, 3);
        match evaluate_wake_policy(&st, "planner", true) {
            WakeDecision::HumanGateCard { reason_code, .. } => {
                assert_eq!(reason_code, "max_hops_exceeded");
            }
            other => panic!("expected max_hops_exceeded, got {other:?}"),
        }
    }

    // 2) Answering a Decision Card resets hop_count to 0!
    {
        let mut rw = JsonlDirStorage::open(area.root(), OpenMode::ReadWrite).expect("open rw");
        let (_, card) = rw
            .open_card(OpenCardRequest {
                task_id: "hops_task".to_string(),
                actor: "orbitd".to_string(),
                slice_id: None,
                title: "Max hops reached".to_string(),
                prompt: "Continue?".to_string(),
                context_refs: vec!["max_hops_exceeded".to_string()],
                kind: DecisionCardKind::Confirm {
                    confirm_label: None,
                    cancel_label: None,
                    default: Some(true),
                },
                timeout_at: None,
                op_id: None,
            })
            .expect("open card");
        let (after_answer, _) = rw
            .answer_card(AnswerCardRequest {
                task_id: "hops_task".to_string(),
                card_id: card.id,
                actor: "human".to_string(),
                status: CardStatus::Answered,
                value: json!(true),
                note: Some("approved next chain".to_string()),
                op_id: None,
            })
            .expect("answer card");
        assert_eq!(after_answer.hop_count, 0);
    }

    // 3) Advance hop_count to 2, then record_decision resets it to 0.
    increment_task_hop_count(area.root(), "hops_task", 5.0).expect("hop 1");
    let st2 = increment_task_hop_count(area.root(), "hops_task", 5.0).expect("hop 2");
    assert_eq!(st2.hop_count, 2);
    {
        let mut rw = JsonlDirStorage::open(area.root(), OpenMode::ReadWrite).expect("open rw");
        let (after_dec, _) = rw
            .apply_decision(DecisionV5Request {
                task_id: "hops_task".to_string(),
                actor: "planner/p1".to_string(),
                msg: "Human approved stage tweak".to_string(),
                expected_revision: None,
                kind: Some("decision".to_string()),
                evidence: Vec::new(),
                op_id: None,
            })
            .expect("record decision");
        assert_eq!(after_dec.hop_count, 0);
    }

    // 4) Advance hop_count to 1 -> stage transition resets it to 0;
    //    advance to 1 again -> human actor handoff resets it to 0.
    let st3 = increment_task_hop_count(area.root(), "hops_task", 5.0).expect("hop 1");
    assert_eq!(st3.hop_count, 1);
    {
        let mut rw = JsonlDirStorage::open(area.root(), OpenMode::ReadWrite).expect("open rw");
        let (after_stage, _) = rw
            .apply_handoff(HandoffV5Request {
                task_id: "hops_task".to_string(),
                actor: "planner/p1".to_string(),
                msg: "enter stage 02".to_string(),
                expected_revision: None,
                state: Some(WorkState::Running),
                stage: Some("02_next".to_string()),
                next: None,
                blocked_by: None,
                evidence: Vec::new(),
                op_id: None,
                inbox_target_role: None,
            })
            .expect("stage transition");
        assert_eq!(after_stage.hop_count, 0);
    }

    let st4 = increment_task_hop_count(area.root(), "hops_task", 5.0).expect("hop 1");
    assert_eq!(st4.hop_count, 1);
    {
        let mut rw = JsonlDirStorage::open(area.root(), OpenMode::ReadWrite).expect("open rw");
        let (after_human, _) = rw
            .apply_handoff(HandoffV5Request {
                task_id: "hops_task".to_string(),
                actor: "solo/orbit-tui".to_string(),
                msg: "human check-in".to_string(),
                expected_revision: None,
                state: Some(WorkState::Ready),
                stage: None,
                next: None,
                blocked_by: None,
                evidence: Vec::new(),
                op_id: None,
                inbox_target_role: None,
            })
            .expect("human handoff");
        assert_eq!(after_human.hop_count, 0);
    }
}

#[tokio::test]
async fn scenario_02_pidless_local_acp_seat_is_live_and_remote_stays_unverifiable() {
    let _guard = TEST_SERIAL.lock().await;
    let area = TempArea::new("pidless");
    create_always_on_task(&area, "pidless_task", 10);

    let mock_acp = area.write_script(
        "mock_acp_simple.py",
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    req = json.loads(raw)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"resume": {}}},
        }}
    elif m == "session/resume":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"sessionId": req["params"]["sessionId"]}}
    elif m == "session/prompt":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    );

    // Local ACP seat with pid: None MUST evaluate Live!
    let local_rec = bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "pidless_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/acp-local".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_acp.display())),
            acp_session_id: Some("sess_local_pidless".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: false,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind local pidless ACP seat");
    assert_eq!(local_rec.liveness, LivenessState::Live);

    // Remote ACP seat without verified remote endpoint MUST stay Unverifiable.
    let remote_rec = bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "pidless_task".to_string(),
            role: "reviewer".to_string(),
            session_id: "reviewer/acp-remote".to_string(),
            harness: Some("claude-code".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_acp.display())),
            acp_session_id: Some("sess_remote_1".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: Some("gpu-box-01".to_string()),
            pid: None,
            replace: false,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind remote ACP seat");
    assert_eq!(remote_rec.liveness, LivenessState::Unverifiable);

    // list_sessions must preserve the exact same liveness evaluation.
    let listed = list_sessions(area.root(), Some("pidless_task")).expect("list sessions");
    let exec_seat = listed
        .iter()
        .find(|s| s.role == "executor")
        .expect("exec seat");
    let rev_seat = listed
        .iter()
        .find(|s| s.role == "reviewer")
        .expect("rev seat");
    assert_eq!(exec_seat.liveness, LivenessState::Live);
    assert_eq!(rev_seat.liveness, LivenessState::Unverifiable);

    // Tick delivers cleanly to the PID-less local ACP seat.
    enqueue_wake(
        area.root(),
        "pidless_task",
        "executor",
        "wk_pidless_1",
        "Wake local pidless ACP",
    );
    let report = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("run_tick");
    let out = report
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_pidless_1")
        .expect("outcome");
    assert_eq!(out.status, EffectStatus::Delivered, "{out:?}");
}

#[tokio::test]
async fn scenario_03_acp_prefers_session_resume_and_falls_back_to_session_load() {
    let _guard = TEST_SERIAL.lock().await;
    let area = TempArea::new("resume_vs_load");
    create_always_on_task(&area, "resume_task", 10);

    let resume_log = area.base.join("resume_frames.jsonl");
    let mock_resume = area.write_script(
        "mock_acp_resume.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
log_path = {:?}
for raw in sys.stdin:
    req = json.loads(raw)
    with open(log_path, "a") as f:
        f.write(json.dumps(req) + "\n")
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "protocolVersion": 1,
            "agentCapabilities": {{"loadSession": True, "sessionCapabilities": {{"resume": {{}}}}}},
        }}}}
    elif m == "session/resume":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"sessionId": req["params"]["sessionId"]}}}}
    elif m == "session/prompt":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}}
    else:
        resp = {{"jsonrpc": "2.0", "id": rid, "error": {{"code": -32601, "message": "unexpected method " + str(m)}}}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
            resume_log.display().to_string()
        ),
    );

    bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "resume_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/acp-resume".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_resume.display())),
            acp_session_id: Some("sess_resume_42".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind resume seat");

    enqueue_wake(
        area.root(),
        "resume_task",
        "executor",
        "wk_resume_1",
        "Use session/resume please",
    );
    let rep1 = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("tick resume");
    let out1 = rep1
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_resume_1")
        .expect("resume outcome");
    assert_eq!(out1.status, EffectStatus::Delivered, "{out1:?}");

    let frames: Vec<Value> = fs::read_to_string(&resume_log)
        .expect("read resume frames")
        .lines()
        .map(|l| serde_json::from_str(l).expect("parse frame"))
        .collect();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0]["method"], "initialize");
    assert_eq!(frames[1]["method"], "session/resume");
    assert_eq!(frames[1]["params"]["sessionId"], "sess_resume_42");
    assert_eq!(frames[2]["method"], "session/prompt");

    // Now rebind to an adapter advertising ONLY loadSession (no resume) and confirm fallback!
    let load_log = area.base.join("load_frames.jsonl");
    let mock_load = area.write_script(
        "mock_acp_load_only.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
log_path = {:?}
for raw in sys.stdin:
    req = json.loads(raw)
    with open(log_path, "a") as f:
        f.write(json.dumps(req) + "\n")
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "protocolVersion": 1,
            "agentCapabilities": {{"loadSession": True}},
        }}}}
    elif m == "session/load":
        replay = {{"jsonrpc": "2.0", "method": "session/update", "params": {{
            "sessionId": req["params"]["sessionId"],
            "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "prior history"}}}}
        }}}}
        sys.stdout.write(json.dumps(replay) + "\n")
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{}}}}
    elif m == "session/prompt":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
            load_log.display().to_string()
        ),
    );

    bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "resume_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/acp-load".to_string(),
            harness: Some("gemini".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_load.display())),
            acp_session_id: Some("sess_load_99".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind load-only seat");

    enqueue_wake(
        area.root(),
        "resume_task",
        "executor",
        "wk_load_1",
        "Fallback to session/load",
    );
    let rep2 = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("tick load");
    let out2 = rep2
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_load_1")
        .expect("load outcome");
    assert_eq!(out2.status, EffectStatus::Delivered, "{out2:?}");

    let frames2: Vec<Value> = fs::read_to_string(&load_log)
        .expect("read load frames")
        .lines()
        .map(|l| serde_json::from_str(l).expect("parse frame"))
        .collect();
    assert_eq!(frames2[1]["method"], "session/load");
    assert_eq!(frames2[2]["method"], "session/prompt");
}

#[tokio::test]
async fn scenario_04_acp_streaming_updates_reset_idle_heartbeat_and_write_acp_log() {
    let _guard = TEST_SERIAL.lock().await;
    let _idle = EnvGuard::set("ORBIT_ACP_IDLE_TIMEOUT_SECS", "1.0");
    let _turn = EnvGuard::set("ORBIT_ACP_TURN_TIMEOUT_SECS", "10.0");

    let area = TempArea::new("streaming");
    create_always_on_task(&area, "stream_task", 10);

    let mock_stream = area.write_script(
        "mock_acp_stream.py",
        r#"#!/usr/bin/env python3
import json, sys, time
for raw in sys.stdin:
    req = json.loads(raw)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"resume": {}}},
        }}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "session/resume":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"sessionId": req["params"]["sessionId"]}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "session/prompt":
        updates = [
            {"sessionUpdate": "tool_call", "title": "cargo test --offline", "status": "running"},
            {"sessionUpdate": "plan", "entries": [{"content": "run tests", "status": "in_progress"}]},
            {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "All "}},
            {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "unit "}},
            {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "tests green!"}},
            {"sessionUpdate": "tool_call_update", "title": "cargo test --offline", "status": "completed"},
        ]
        # Total ~1.8s exceeds 1.0s idle timeout, proving each update resets idle heartbeat
        # and chunk coalescing merges the 3 token chunks into one readable [AGENT] line!
        for upd in updates:
            time.sleep(0.3)
            notif = {"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": req["params"]["sessionId"],
                "update": upd,
            }}
            sys.stdout.write(json.dumps(notif) + "\n")
            sys.stdout.flush()
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#,
    );

    bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "stream_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/acp-stream".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_stream.display())),
            acp_session_id: Some("sess_stream_1".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind stream seat");

    enqueue_wake(
        area.root(),
        "stream_task",
        "executor",
        "wk_stream_1",
        "Run slow streaming turn",
    );
    let rep = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("tick stream");
    let out = rep
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_stream_1")
        .expect("stream outcome");
    assert_eq!(out.status, EffectStatus::Delivered, "{out:?}");

    let log_path = area
        .root()
        .join(".orbit/tasks/stream_task/runs/wk_stream_1/acp.log");
    let log_text = fs::read_to_string(&log_path).expect("read acp.log");
    assert!(
        log_text.contains("[TOOL:running] cargo test --offline"),
        "{log_text}"
    );
    assert!(log_text.contains("[PLAN] updated (1 steps)"), "{log_text}");
    assert!(
        log_text.contains("[AGENT] All unit tests green!"),
        "{log_text}"
    );
    assert!(log_text.contains("[END] stopReason=end_turn"), "{log_text}");

    // Verify structured acp_events.jsonl was also emitted and coalesces cleanly!
    let ev_path = area
        .root()
        .join(".orbit/tasks/stream_task/runs/wk_stream_1/acp_events.jsonl");
    let events = orbit_core::v5::acp_events::read_all_acp_events(&ev_path);
    let blocks = orbit_core::v5::acp_events::coalesce_acp_events(&events);
    assert!(
        blocks.iter().any(
            |b| b.kind == orbit_core::v5::acp_events::AcpLiveEventKind::Agent
                && b.text == "All unit tests green!"
        ),
        "{blocks:?}"
    );
    assert!(
        blocks
            .iter()
            .any(|b| b.kind == orbit_core::v5::acp_events::AcpLiveEventKind::End),
        "{blocks:?}"
    );
}

#[tokio::test]
async fn scenario_05_acp_supervised_permission_decision_card_bridge_and_workspace_auto() {
    let _guard = TEST_SERIAL.lock().await;
    let _perm_timeout = EnvGuard::set("ORBIT_ACP_PERMISSION_TIMEOUT_SECS", "15.0");

    let area = TempArea::new("perm_bridge");
    create_always_on_task(&area, "perm_task", 10);

    // Part A: default Supervised mode bridges session/request_permission to Decision Card.
    let perm_reply_log = area.base.join("perm_reply.json");
    let mock_perm = area.write_script(
        "mock_acp_perm.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
reply_path = {:?}
for raw in sys.stdin:
    req = json.loads(raw)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "protocolVersion": 1,
            "agentCapabilities": {{"loadSession": True, "sessionCapabilities": {{"resume": {{}}}}}},
        }}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "session/resume":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"sessionId": req["params"]["sessionId"]}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "session/prompt":
        perm_req = {{
            "jsonrpc": "2.0",
            "id": 9001,
            "method": "session/request_permission",
            "params": {{
                "sessionId": req["params"]["sessionId"],
                "toolCall": {{"toolCallId": "tc_1", "title": "edit src/lib.rs", "kind": "edit"}},
                "options": [
                    {{"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"}},
                    {{"optionId": "reject_once", "name": "Reject", "kind": "reject_once"}},
                ],
            }},
        }}
        sys.stdout.write(json.dumps(perm_req) + "\n")
        sys.stdout.flush()
        reply_raw = sys.stdin.readline()
        reply = json.loads(reply_raw)
        with open(reply_path, "w") as f:
            json.dump(reply, f)
        outcome = reply.get("result", {{}}).get("outcome", {{}})
        stop = "end_turn" if outcome.get("optionId") == "allow_once" else "cancelled"
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": stop}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#,
            perm_reply_log.display().to_string()
        ),
    );

    bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "perm_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/acp-perm".to_string(),
            harness: Some("claude-code".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_perm.display())),
            acp_session_id: Some("sess_perm_1".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind perm seat");

    enqueue_wake(
        area.root(),
        "perm_task",
        "executor",
        "wk_perm_sup",
        "Please edit src/lib.rs",
    );

    // Concurrent human watcher answers the supervised Decision Card with "allow_once".
    let root_for_human = area.root().to_path_buf();
    let human_task = tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(ro) = JsonlDirStorage::open(&root_for_human, OpenMode::ReadOnly)
                && let Ok(task) = ro.get_task("perm_task")
                && let Some(card) = task.cards.iter().find(|c| {
                    c.status == CardStatus::Pending
                        && c.context_refs
                            .iter()
                            .any(|r| r == "acp_permission:wk_perm_sup")
                })
            {
                if let DecisionCardKind::Select { options, .. } = &card.kind {
                    assert!(options.iter().any(|o| o.id == "allow_once"));
                    assert!(options.iter().any(|o| o.id == "reject_once"));
                    assert!(options.iter().any(|o| o.id == "cancel"));
                } else {
                    panic!("expected Select card for supervised ACP permission");
                }
                let mut rw =
                    JsonlDirStorage::open(&root_for_human, OpenMode::ReadWrite).expect("open rw");
                rw.answer_card(AnswerCardRequest {
                    task_id: "perm_task".to_string(),
                    card_id: card.id.clone(),
                    actor: "human".to_string(),
                    status: CardStatus::Answered,
                    value: json!("allow_once"),
                    note: Some("approved edit".to_string()),
                    op_id: None,
                })
                .expect("answer permission card");
                return true;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        false
    });

    let rep_sup = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("tick supervised");
    assert!(human_task.await.expect("human join"), "human answered card");
    let out_sup = rep_sup
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_perm_sup")
        .expect("supervised outcome");
    assert_eq!(out_sup.status, EffectStatus::Delivered, "{out_sup:?}");

    let reply_json: Value =
        serde_json::from_str(&fs::read_to_string(&perm_reply_log).expect("read reply"))
            .expect("parse reply");
    assert_eq!(reply_json["id"], 9001);
    assert_eq!(reply_json["result"]["outcome"]["outcome"], "selected");
    assert_eq!(reply_json["result"]["outcome"]["optionId"], "allow_once");

    // Part B: WorkspaceAuto auto-approves safe workspace reads without a Decision Card,
    //         yet STILL gates `rm -rf` through a Decision Card!
    set_task_acp_permission_policy(
        area.root(),
        "perm_task",
        "human",
        AcpPermissionPolicy::WorkspaceAuto,
        5.0,
    )
    .expect("set workspace_auto");

    let safe_reply_log = area.base.join("safe_reply.json");
    let danger_reply_log = area.base.join("danger_reply.json");
    let mock_auto = area.write_script(
        "mock_acp_auto.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
safe_path = {:?}
danger_path = {:?}
root_path = {:?}
for raw in sys.stdin:
    req = json.loads(raw)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "protocolVersion": 1,
            "agentCapabilities": {{"loadSession": True, "sessionCapabilities": {{"resume": {{}}}}}},
        }}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "session/resume":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"sessionId": req["params"]["sessionId"]}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "session/prompt":
        safe_req = {{
            "jsonrpc": "2.0", "id": 9101, "method": "session/request_permission",
            "params": {{
                "sessionId": req["params"]["sessionId"],
                "toolCall": {{"title": "read README.md", "kind": "read", "locations": [{{"path": root_path + "/README.md"}}]}},
                "options": [{{"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"}}],
            }},
        }}
        sys.stdout.write(json.dumps(safe_req) + "\n")
        sys.stdout.flush()
        r1 = json.loads(sys.stdin.readline())
        with open(safe_path, "w") as f:
            json.dump(r1, f)

        danger_req = {{
            "jsonrpc": "2.0", "id": 9102, "method": "session/request_permission",
            "params": {{
                "sessionId": req["params"]["sessionId"],
                "toolCall": {{"title": "rm -rf /tmp/danger", "kind": "execute"}},
                "options": [{{"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"}}],
            }},
        }}
        sys.stdout.write(json.dumps(danger_req) + "\n")
        sys.stdout.flush()
        r2 = json.loads(sys.stdin.readline())
        with open(danger_path, "w") as f:
            json.dump(r2, f)

        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#,
            safe_reply_log.display().to_string(),
            danger_reply_log.display().to_string(),
            area.root().display().to_string()
        ),
    );

    bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "perm_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/acp-auto".to_string(),
            harness: Some("claude-code".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_auto.display())),
            acp_session_id: Some("sess_auto_1".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind auto seat");

    enqueue_wake(
        area.root(),
        "perm_task",
        "executor",
        "wk_perm_auto",
        "Safe read then dangerous rm",
    );

    let root_for_cancel = area.root().to_path_buf();
    let cancel_task = tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(ro) = JsonlDirStorage::open(&root_for_cancel, OpenMode::ReadOnly)
                && let Ok(task) = ro.get_task("perm_task")
                && let Some(card) = task.cards.iter().find(|c| {
                    c.status == CardStatus::Pending
                        && c.context_refs
                            .iter()
                            .any(|r| r == "acp_permission:wk_perm_auto")
                })
            {
                assert!(
                    card.title.contains("rm -rf"),
                    "only dangerous op should open card, got: {}",
                    card.title
                );
                let mut rw =
                    JsonlDirStorage::open(&root_for_cancel, OpenMode::ReadWrite).expect("open rw");
                rw.answer_card(AnswerCardRequest {
                    task_id: "perm_task".to_string(),
                    card_id: card.id.clone(),
                    actor: "human".to_string(),
                    status: CardStatus::Answered,
                    value: json!("cancel"),
                    note: Some("denied rm -rf".to_string()),
                    op_id: None,
                })
                .expect("cancel dangerous op");
                return true;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        false
    });

    let rep_auto = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("tick workspace_auto");
    assert!(
        cancel_task.await.expect("cancel join"),
        "human cancelled rm -rf card"
    );
    let out_auto = rep_auto
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_perm_auto")
        .expect("auto outcome");
    assert_eq!(out_auto.status, EffectStatus::Delivered, "{out_auto:?}");

    let r1: Value = serde_json::from_str(&fs::read_to_string(&safe_reply_log).expect("safe reply"))
        .expect("parse r1");
    assert_eq!(r1["result"]["outcome"]["outcome"], "selected");
    assert_eq!(r1["result"]["outcome"]["optionId"], "allow_once");

    let r2: Value =
        serde_json::from_str(&fs::read_to_string(&danger_reply_log).expect("danger reply"))
            .expect("parse r2");
    assert_eq!(r2["result"]["outcome"]["outcome"], "cancelled");
}

#[tokio::test]
async fn scenario_06_acp_auth_required_surfaces_auth_methods_guidance() {
    let _guard = TEST_SERIAL.lock().await;
    let area = TempArea::new("auth_req");
    create_always_on_task(&area, "auth_task", 10);

    let mock_auth = area.write_script(
        "mock_acp_auth.py",
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    req = json.loads(raw)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"resume": {}}},
            "authMethods": [
                {"id": "oauth", "name": "Google OAuth", "description": "Run `gemini` once to log in"}
            ],
        }}
    elif m == "session/resume":
        resp = {"jsonrpc": "2.0", "id": rid, "error": {"code": -32000, "message": "auth_required: not logged in"}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    );

    bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "auth_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/acp-auth".to_string(),
            harness: Some("gemini".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_auth.display())),
            acp_session_id: Some("sess_auth_1".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind auth seat");

    enqueue_wake(area.root(), "auth_task", "executor", "wk_auth_1", "Wake");
    let rep = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("tick auth");
    let out = rep
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_auth_1")
        .expect("auth outcome");
    assert_eq!(out.status, EffectStatus::Failed, "{out:?}");
    let card_id = out.card_id.as_deref().expect("auth card opened");

    let ro = JsonlDirStorage::open(area.root(), OpenMode::ReadOnly).expect("open ro");
    let task = ro.get_task("auth_task").expect("get task");
    let card = task
        .cards
        .iter()
        .find(|c| c.id == card_id)
        .expect("find card");
    assert!(card.title.contains("acp_auth_required"), "{}", card.title);
    assert!(card.prompt.contains("Google OAuth"), "{}", card.prompt);
    assert!(
        card.prompt.contains("Run `gemini` once to log in"),
        "{}",
        card.prompt
    );
}

#[tokio::test]
async fn scenario_07_daemon_runtime_nonblocking_lanes_and_acp_client_helpers() {
    let _guard = TEST_SERIAL.lock().await;
    let area = TempArea::new("nonblocking_client");
    create_always_on_task(&area, "nb_task", 10);

    let mock_slow = area.write_script(
        "mock_acp_slow.py",
        r#"#!/usr/bin/env python3
import json, sys, time
for raw in sys.stdin:
    req = json.loads(raw)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {
            "protocolVersion": 1,
            "agentInfo": {"name": "mock-acp", "version": "1.2.3"},
            "agentCapabilities": {
                "loadSession": True,
                "sessionCapabilities": {"resume": {}, "list": {}, "fork": {}},
            },
            "authMethods": [{"id": "tok", "name": "API Token"}],
        }}
    elif m == "session/list":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {
            "sessions": [
                {"sessionId": "sess_old", "cwd": "/tmp", "title": "Old", "updatedAt": "2026-12-24T10:00:00Z"},
                {"sessionId": "sess_newest", "cwd": "/tmp", "title": "Newest", "updatedAt": "2026-12-25T15:00:00Z"},
            ]
        }}
    elif m == "session/new":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"sessionId": "sess_created_99"}}
    elif m == "session/resume":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"sessionId": req["params"]["sessionId"]}}
    elif m == "session/prompt":
        if "SLOW" in json.dumps(req):
            time.sleep(1.1)
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    );

    // Part A: test acp_client helpers (probe_acp_adapter, list_acp_sessions, create_acp_session).
    let argv = vec![mock_slow.display().to_string()];
    let probe = probe_acp_adapter("mock", &argv, area.root(), 5.0).await;
    assert!(probe.ok, "{probe:?}");
    assert_eq!(probe.protocol_version, Some(1));
    assert_eq!(probe.agent_name.as_deref(), Some("mock-acp"));
    assert_eq!(probe.agent_version.as_deref(), Some("1.2.3"));
    assert!(probe.load_session);
    assert!(probe.session_resume);
    assert!(probe.session_list);
    assert!(probe.session_fork);
    assert_eq!(probe.auth_methods.len(), 1);

    let sessions = list_acp_sessions(&argv, area.root(), 5.0)
        .await
        .expect("list_acp_sessions");
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].session_id, "sess_newest");

    let created_id = create_acp_session(&argv, area.root(), 5.0)
        .await
        .expect("create_acp_session");
    assert_eq!(created_id, "sess_created_99");

    // Part B: DaemonRuntime::run_tick_nonblocking does NOT block Planner behind slow Executor!
    for (role, sid) in [("executor", "executor/nb"), ("planner", "planner/nb")] {
        bind_role(
            area.root(),
            BindRoleRequest {
                task_id: "nb_task".to_string(),
                role: role.to_string(),
                session_id: sid.to_string(),
                harness: Some("antigravity".to_string()),
                transport: TransportKind::Acp,
                handle: Some(format!("cmd:{}", mock_slow.display())),
                acp_session_id: Some(format!("sess_{role}")),
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: None,
                replace: true,
                liveness_override: None,
            },
            5.0,
        )
        .expect("bind nb seat");
    }

    enqueue_wake(
        area.root(),
        "nb_task",
        "executor",
        "wk_nb_slow",
        "SLOW turn",
    );
    enqueue_wake(area.root(), "nb_task", "planner", "wk_nb_fast", "FAST turn");

    let cfg = LaneConfig::new(area.root()).with_trust_file(&area.trust_file);
    let mut runtime = DaemonRuntime::new();

    let t0 = Instant::now();
    let tick1 = runtime.run_tick_nonblocking(&cfg).await.expect("tick1");
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "nonblocking tick must return immediately, took {:?}",
        t0.elapsed()
    );
    assert!(tick1.recovered_stranded.is_empty());
    assert_eq!(runtime.active_worker_count(), 2);

    // Wait briefly (~350ms): planner should already be done while executor is still running!
    tokio::time::sleep(Duration::from_millis(350)).await;
    let tick2 = runtime.run_tick_nonblocking(&cfg).await.expect("tick2");
    assert!(
        tick2
            .lane_outcomes
            .iter()
            .any(|o| o.ticket_id == "wk_nb_fast" && o.status == EffectStatus::Delivered),
        "fast planner should finish before slow executor: {:?}",
        tick2.lane_outcomes
    );
    // Crucial: tick2 MUST NOT falsely retire executor's legitimately running in_flight effect!
    assert!(tick2.recovered_stranded.is_empty());
    assert_eq!(runtime.active_worker_count(), 1);

    // Drain remaining active executor worker and verify both tickets are Delivered.
    let drained = runtime.drain_active_lanes().await;
    assert!(
        drained
            .iter()
            .any(|o| o.ticket_id == "wk_nb_slow" && o.status == EffectStatus::Delivered),
        "slow executor should finish cleanly on drain: {drained:?}"
    );
    let effects = EffectJournal::read_all(area.root()).expect("read effects");
    let latest = EffectJournal::latest_by_ticket(&effects);
    assert_eq!(latest["wk_nb_fast"].status, EffectStatus::Delivered);
    assert_eq!(latest["wk_nb_slow"].status, EffectStatus::Delivered);
}

#[tokio::test]
async fn scenario_08_acp_seat_cwd_propagates_to_worktree_and_load_replay_refreshes_deadline() {
    let _guard = TEST_SERIAL.lock().await;
    let _attach = EnvGuard::set("ORBIT_ACP_ATTACH_TIMEOUT_SECS", "2.0");

    let area = TempArea::new("seat_cwd");
    create_always_on_task(&area, "cwd_task", 10);
    let exec_wt = area.base.join("linked_worktree");
    fs::create_dir_all(&exec_wt).expect("create linked worktree");
    let exec_wt = fs::canonicalize(&exec_wt).expect("canonical worktree");

    let observed_path = area.base.join("observed_cwd.json");
    let mock_cwd = area.write_script(
        "mock_acp_cwd.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time
obs_path = {:?}
for raw in sys.stdin:
    req = json.loads(raw)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "protocolVersion": 1,
            "agentCapabilities": {{"loadSession": True}},
        }}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "session/load":
        with open(obs_path, "w") as f:
            json.dump({{"os_cwd": os.getcwd(), "param_cwd": req["params"]["cwd"]}}, f)
        # Emit 4 replay updates spaced 0.7s apart (~2.8s > 2.0s attach_timeout!)
        for i in range(4):
            time.sleep(0.7)
            replay = {{"jsonrpc": "2.0", "method": "session/update", "params": {{
                "sessionId": req["params"]["sessionId"],
                "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": f"hist {{i}}"}}}}
            }}}}
            sys.stdout.write(json.dumps(replay) + "\n")
            sys.stdout.flush()
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "session/prompt":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
"#,
            observed_path.display().to_string()
        ),
    );

    bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "cwd_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-acp".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_cwd.display())),
            acp_session_id: Some("sess_exec_wt".to_string()),
            cwd: Some(exec_wt.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind worktree ACP seat");

    enqueue_wake(
        area.root(),
        "cwd_task",
        "executor",
        "wk_cwd_1",
        "Run in worktree",
    );
    let rep = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("tick cwd");
    let out = rep
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_cwd_1")
        .expect("cwd outcome");
    assert_eq!(out.status, EffectStatus::Delivered, "{out:?}");

    let obs: Value =
        serde_json::from_str(&fs::read_to_string(&observed_path).expect("read observed cwd"))
            .expect("parse obs");
    let expected_cwd = exec_wt.display().to_string();
    assert_eq!(obs["os_cwd"], expected_cwd);
    assert_eq!(obs["param_cwd"], expected_cwd);
}

#[tokio::test]
async fn scenario_09_acp_model_and_thinking_config_applied_via_set_config_option() {
    let _guard = TEST_SERIAL.lock().await;
    let area = TempArea::new("model_thinking");
    create_always_on_task(&area, "cfg_task", 10);

    let frames_log = area.base.join("cfg_frames.jsonl");
    let mock_cfg = area.write_script(
        "mock_acp_cfg.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
log_path = {:?}
for raw in sys.stdin:
    req = json.loads(raw)
    with open(log_path, "a") as f:
        f.write(json.dumps(req) + "\n")
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "protocolVersion": 1,
            "agentCapabilities": {{"loadSession": True, "sessionCapabilities": {{"resume": {{}}}}}},
        }}}}
    elif m == "session/new":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "sessionId": "sess_probe_1",
            "configOptions": [
                {{"id": "model", "category": "model", "type": "select", "currentValue": "m-default",
                  "options": [{{"value": "m-default", "name": "Default"}}, {{"value": "m-pro", "name": "Pro"}}]}},
                {{"id": "thought_level", "category": "thought_level", "type": "select", "currentValue": "medium",
                  "options": [{{"value": "low", "name": "Low"}}, {{"value": "high", "name": "High"}}]}},
            ],
        }}}}
    elif m == "session/resume":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"sessionId": req["params"]["sessionId"]}}}}
    elif m == "session/set_config_option":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"configOptions": []}}}}
    elif m == "session/prompt":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
            frames_log.display().to_string()
        ),
    );

    // 1. Verify probe_acp_models extracts both model & thought_level choices cleanly.
    let argv = vec![mock_cfg.display().to_string()];
    let probed = orbitd::probe_acp_models("mock", &argv, area.root(), None, 5.0)
        .await
        .expect("probe_acp_models");
    assert_eq!(probed.current_model.as_deref(), Some("m-default"));
    assert_eq!(probed.models.len(), 2);
    assert_eq!(probed.current_thinking.as_deref(), Some("medium"));
    assert_eq!(probed.thinking_levels.len(), 2);

    // 2. Bind seat with explicit model + thinking overrides and verify AcpTransport sends
    //    session/set_config_option for both before session/prompt!
    bind_role(
        area.root(),
        BindRoleRequest {
            task_id: "cfg_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/acp-cfg".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::Acp,
            handle: Some(format!("cmd:{}", mock_cfg.display())),
            acp_session_id: Some("sess_cfg_1".to_string()),
            cwd: None,
            model: Some("m-pro".to_string()),
            thinking: Some("high".to_string()),
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind seat with model/thinking");

    enqueue_wake(
        area.root(),
        "cfg_task",
        "executor",
        "wk_cfg_1",
        "Run with m-pro high",
    );
    let rep = run_tick(&LaneConfig::new(area.root()).with_trust_file(&area.trust_file))
        .await
        .expect("tick cfg");
    let out = rep
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == "wk_cfg_1")
        .expect("cfg outcome");
    assert_eq!(out.status, EffectStatus::Delivered, "{out:?}");

    let frames: Vec<Value> = fs::read_to_string(&frames_log)
        .expect("read cfg frames")
        .lines()
        .map(|l| serde_json::from_str(l).expect("parse frame"))
        .collect();
    assert!(frames.iter().any(|f| {
        f["method"] == "session/set_config_option"
            && f["params"]["configId"] == "model"
            && f["params"]["value"] == "m-pro"
    }));
    assert!(frames.iter().any(|f| {
        f["method"] == "session/set_config_option"
            && f["params"]["configId"] == "thought_level"
            && f["params"]["value"] == "high"
    }));

    let log_text = fs::read_to_string(
        area.root()
            .join(".orbit/tasks/cfg_task/runs/wk_cfg_1/acp.log"),
    )
    .expect("read acp.log");
    assert!(log_text.contains("[CONFIG] model=m-pro ok"), "{log_text}");
    assert!(
        log_text.contains("[CONFIG] thought_level=high ok"),
        "{log_text}"
    );
}
