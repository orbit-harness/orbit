//! Integration tests for wake-up hardening, `EffectStatus::Superseded`, ticket coalescing,
//! faster first retry + structured defer telemetry, `--force` wake semantics, and `trust.json` sunset.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_actions::{HandoffAction, WakeRoleAction, WakeTriggerPolicy, handoff, wake_role};
use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::schema::{ExecutionMode, InboxMessage, WorkState};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, bind_role, set_task_execution_policy,
};
use orbitd::{
    BoxFuture, DaemonRuntime, DeliveryReceipt, DeliveryStatus, EffectJournal, EffectRecord,
    EffectStatus, LaneConfig, ReadinessReport, ReadinessState, WakeContext, WakeTransport,
    daemon_status, infer_defer_reason, run_tick,
};
use serde_json::{Value, json};

struct TempArea {
    base: PathBuf,
    root: PathBuf,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "orbit-wake-hardening-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let root = base.join("repo");
        fs::create_dir_all(&root).expect("create temp repo");
        let root = fs::canonicalize(&root).expect("canonical temp repo");
        fs::write(root.join("ORBIT.md"), "# ORBIT\n").expect("write ORBIT.md");
        Self { base, root }
    }

    fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn setup_always_on_task(root: &Path, task_id: &str) {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open rw");
    rw.create_task(CreateTaskRequest::simple(
        task_id,
        "Wake hardening verification",
        "planner/p1",
    ))
    .expect("create task");
    // Ensure always-on works directly with NO trust.json file anywhere.
    let updated = set_task_execution_policy(
        root,
        task_id,
        "planner/p1",
        ExecutionMode::AlwaysOn,
        Some(10),
        Some(2),
        Some(false),
        false,
        None,
        5.0,
    )
    .expect("always-on must succeed without trust.json");
    assert_eq!(updated.execution_mode, ExecutionMode::AlwaysOn);

    for (role, sid) in [("planner", "planner/p1"), ("executor", "executor/e1")] {
        bind_role(
            root,
            BindRoleRequest {
                task_id: task_id.to_string(),
                role: role.to_string(),
                session_id: sid.to_string(),
                harness: Some("pi".to_string()),
                transport: TransportKind::TmuxPane,
                handle: Some("%9".to_string()),
                acp_session_id: None,
                cwd: Some(root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            5.0,
        )
        .expect("bind seat");
    }
}

struct MockReadinessTransport {
    state: ReadinessState,
    detail: String,
    payload: Option<Value>,
    deliver_calls: Arc<AtomicUsize>,
}

impl WakeTransport for MockReadinessTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::TmuxPane
    }

    fn check_readiness<'a>(&'a self, _ctx: &'a WakeContext) -> BoxFuture<'a, ReadinessReport> {
        let state = self.state.clone();
        let detail = self.detail.clone();
        let payload = self.payload.clone();
        Box::pin(async move {
            ReadinessReport {
                state,
                detail,
                payload,
            }
        })
    }

    fn deliver<'a>(&'a self, _ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        self.deliver_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            DeliveryReceipt {
                transport: TransportKind::TmuxPane,
                status: DeliveryStatus::Delivered,
                detail: "mock delivered".to_string(),
                response_payload: None,
            }
        })
    }
}

#[tokio::test]
async fn pre_injection_superseded_on_handoff_preserves_parallel_wip_and_retires_stale_wakes() {
    let area = TempArea::new("superseded");
    let root = area.root();
    setup_always_on_task(root, "race_task");

    // 1. Executor hands off -> enqueues wake W1 for planner.
    let exec_out = handoff(
        root,
        HandoffAction {
            task_id: "race_task".into(),
            actor: "executor/e1".into(),
            msg: "Executor finished slice".into(),
            expected_revision: None,
            state: Some(WorkState::Review),
            stage: None,
            next: Some("planner/p1 — review slice".into()),
            blocked_by: None,
            decisions: Vec::new(),
            op_id: None,
            inbox_target_role: None,
            wake_policy: WakeTriggerPolicy::AutoAlwaysOn,
            next_role: None,
            trust_file: None,
        },
        5.0,
    )
    .expect("executor handoff");
    let orbit_actions::WakeOutcome::Enqueued { ticket_id: w1, .. } = exec_out.wake else {
        panic!("expected wake W1 enqueued for planner");
    };

    // 2. While planner is busy, planner logs a pure parallel WIP checkpoint (running, no --next,
    //    no --expected). This MUST NOT prematurely swallow executor's wake W1!
    handoff(
        root,
        HandoffAction {
            task_id: "race_task".into(),
            actor: "planner/p1".into(),
            msg: "Planner parallel WIP checkpoint".into(),
            expected_revision: None,
            state: Some(WorkState::Running),
            stage: None,
            next: None,
            blocked_by: None,
            decisions: Vec::new(),
            op_id: None,
            inbox_target_role: None,
            wake_policy: WakeTriggerPolicy::NoWake,
            next_role: None,
            trust_file: None,
        },
        5.0,
    )
    .expect("planner WIP checkpoint");
    let eff_after_wip = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert!(
        !EffectJournal::is_ticket_terminal(&eff_after_wip, &w1),
        "WIP checkpoint without observing/moving next must NOT drop executor wake W1"
    );

    // 3. Now planner reviews executor's handoff and moves ownership to human -> W1 MUST be
    //    immediately retired as `Superseded` before planner's turn even ends (0 tokens wasted!).
    handoff(
        root,
        HandoffAction {
            task_id: "race_task".into(),
            actor: "planner/p1".into(),
            msg: "Reviewed executor slice, ready for human".into(),
            expected_revision: None,
            state: Some(WorkState::Review),
            stage: None,
            next: Some("human — approve push".into()),
            blocked_by: None,
            decisions: Vec::new(),
            op_id: None,
            inbox_target_role: None,
            wake_policy: WakeTriggerPolicy::NoWake,
            next_role: None,
            trust_file: None,
        },
        5.0,
    )
    .expect("planner wrap-up handoff");

    let eff_after_wrap = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert_eq!(eff_after_wrap[&w1].status, EffectStatus::Superseded);

    // 4. Subsequent orbitd tick must NOT inject W1 (0 deliver calls!).
    let deliver_calls = Arc::new(AtomicUsize::new(0));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(MockReadinessTransport {
            state: ReadinessState::Ready,
            detail: "ready".into(),
            payload: None,
            deliver_calls: deliver_calls.clone(),
        }),
    );
    let rep = run_tick(&cfg).await.expect("tick after superseded");
    assert!(rep.lane_outcomes.is_empty());
    assert_eq!(deliver_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn coalescing_terminal_retirement_and_deferred_status_visibility() {
    let area = TempArea::new("coalesce_defer");
    let root = area.root();
    setup_always_on_task(root, "coal_task");

    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).unwrap();
    let rev = ro.get_task("coal_task").unwrap().board_revision;
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    for (tid, summary) in [("wake_old_1", "older"), ("wake_new_2", "newest")] {
        rw.append_inbox(
            "executor",
            InboxMessage {
                id: tid.into(),
                ts: now_board_timestamp(),
                task_id: "coal_task".into(),
                slice_id: None,
                from_actor: "planner/p1".into(),
                target_role: "executor".into(),
                target_seat: None,
                kind: "wake".into(),
                summary: summary.into(),
                board_revision: rev.clone(),
                origin_event_id: None,
                op_id: None,
                force: false,
            },
        )
        .unwrap();
    }

    // First tick with draft_non_empty=true -> older ticket coalesced as Superseded; newest Deferred
    // with structured `defer_reason == "draft"` and `next_retry_at_ms` surfaced in daemon_status!
    let deliver_calls = Arc::new(AtomicUsize::new(0));
    let cfg_defer = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(MockReadinessTransport {
            state: ReadinessState::Deferred,
            detail: "draft_wait deferred tmux injection on pane %9 (modal_prompt=false, draft_non_empty=true, busy=false)".into(),
            payload: Some(json!({ "draft_non_empty": true })),
            deliver_calls: deliver_calls.clone(),
        }),
    );
    let rep = run_tick(&cfg_defer).await.expect("coalesce+defer tick");
    assert_eq!(deliver_calls.load(Ordering::SeqCst), 0);
    assert!(
        rep.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == "wake_old_1" && o.status == EffectStatus::Superseded)
    );
    assert!(
        rep.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == "wake_new_2" && o.status == EffectStatus::Deferred)
    );

    let st = daemon_status(root).expect("daemon_status");
    assert_eq!(st.deferred_wakes.len(), 1);
    assert_eq!(st.deferred_wakes[0].ticket_id, "wake_new_2");
    assert_eq!(st.deferred_wakes[0].reason, "draft");
    assert!(st.deferred_wakes[0].deferred_since_ms.is_some());
    assert!(st.deferred_wakes[0].next_retry_at_ms.is_some());
    assert_eq!(st.deferred_wakes[0].consecutive_defers, Some(1));

    // Close the task as Done -> next tick retires `wake_new_2` as Superseded (no injection, no card).
    handoff(
        root,
        HandoffAction {
            task_id: "coal_task".into(),
            actor: "planner/p1".into(),
            msg: "Task complete".into(),
            expected_revision: None,
            state: Some(WorkState::Done),
            stage: None,
            next: Some("done".into()),
            blocked_by: None,
            decisions: Vec::new(),
            op_id: None,
            inbox_target_role: None,
            wake_policy: WakeTriggerPolicy::NoWake,
            next_role: None,
            trust_file: None,
        },
        5.0,
    )
    .unwrap();
    let rep_done = run_tick(&cfg_defer).await.expect("done tick");
    assert!(
        rep_done
            .lane_outcomes
            .iter()
            .any(|o| o.ticket_id == "wake_new_2" && o.status == EffectStatus::Superseded)
    );
    assert_eq!(deliver_calls.load(Ordering::SeqCst), 0);
    assert!(daemon_status(root).unwrap().deferred_wakes.is_empty());
}

#[tokio::test]
async fn force_wake_bypasses_soft_draft_deferral_but_preserves_copy_mode_and_fail_closed() {
    let area = TempArea::new("force_wake");
    let root = area.root();
    setup_always_on_task(root, "force_task");

    // 1. Force wake skips soft `draft_non_empty` deferral and delivers immediately.
    let w_soft = wake_role(
        root,
        WakeRoleAction {
            task_id: "force_task".into(),
            actor: "solo/orbit-cli".into(),
            target_role: "executor".into(),
            summary: "Force wake through draft".into(),
            ticket_prefix: Some("wake_force_".into()),
            trust_file: None,
            force: true,
        },
        5.0,
    )
    .expect("enqueue force wake");
    let orbit_actions::WakeRoleOutcome::Enqueued {
        ticket_id: force_tid,
        ..
    } = w_soft
    else {
        panic!("expected Enqueued");
    };

    let deliver_calls = Arc::new(AtomicUsize::new(0));
    let cfg_draft = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(MockReadinessTransport {
            state: ReadinessState::Deferred,
            detail: "draft_wait deferred (draft_non_empty=true)".into(),
            payload: Some(json!({ "draft_non_empty": true })),
            deliver_calls: deliver_calls.clone(),
        }),
    );
    let rep = run_tick(&cfg_draft).await.expect("force tick on draft");
    assert!(
        rep.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == force_tid && o.status == EffectStatus::Delivered)
    );
    assert_eq!(deliver_calls.load(Ordering::SeqCst), 1);

    // 2. Force wake STILL defers when `tmux_copy_mode == true` (cannot type into copy-mode).
    let w_copy = wake_role(
        root,
        WakeRoleAction {
            task_id: "force_task".into(),
            actor: "solo/orbit-cli".into(),
            target_role: "executor".into(),
            summary: "Force wake in copy-mode".into(),
            ticket_prefix: Some("wake_force_copy_".into()),
            trust_file: None,
            force: true,
        },
        5.0,
    )
    .expect("enqueue force wake copy-mode");
    let orbit_actions::WakeRoleOutcome::Enqueued {
        ticket_id: copy_tid,
        ..
    } = w_copy
    else {
        panic!("expected Enqueued");
    };
    let cfg_copy = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(MockReadinessTransport {
            state: ReadinessState::Deferred,
            detail: "draft_wait deferred (tmux_copy_mode=true)".into(),
            payload: Some(json!({ "tmux_copy_mode": true })),
            deliver_calls: deliver_calls.clone(),
        }),
    );
    let rep_copy = run_tick(&cfg_copy).await.expect("force tick on copy-mode");
    assert!(
        rep_copy
            .lane_outcomes
            .iter()
            .any(|o| o.ticket_id == copy_tid && o.status == EffectStatus::Deferred)
    );
    assert_eq!(deliver_calls.load(Ordering::SeqCst), 1);

    // 3. Force wake STILL fails closed on `seat_agent_exited` / `seat_password_prompt`.
    let cfg_fail = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(MockReadinessTransport {
            state: ReadinessState::FailedClosed {
                reason: "seat_agent_exited".into(),
            },
            detail: "pane returned to bare shell".into(),
            payload: None,
            deliver_calls: deliver_calls.clone(),
        }),
    );
    let rep_fail = run_tick(&cfg_fail)
        .await
        .expect("force tick on fail-closed");
    assert!(rep_fail.lane_outcomes.iter().any(|o| {
        o.ticket_id == copy_tid && o.status == EffectStatus::Failed && o.card_id.is_some()
    }));
    assert_eq!(deliver_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn self_review_regressions_modal_false_reason_torn_tail_in_flight_force_and_coalesce_backoff()
{
    // 1. `"modal_prompt=false, draft_non_empty=true"` must NEVER misclassify as `"modal"`.
    assert_eq!(
        infer_defer_reason(
            "draft_wait deferred tmux injection (modal_prompt=false, draft_non_empty=true, busy=false)",
            None
        ),
        "draft"
    );
    assert_eq!(
        infer_defer_reason(
            "draft_wait deferred tmux injection (modal_prompt=true, draft_non_empty=false, busy=false)",
            None
        ),
        "modal"
    );

    let area = TempArea::new("review_regs");
    let root = area.root();
    setup_always_on_task(root, "rev_task");

    // 2. `wake_role` rejects blank `--msg`, produces unique ticket IDs on repeated calls, and
    //    preserves `force: true` wakes across open-task handoffs.
    let blank_err = wake_role(
        root,
        WakeRoleAction {
            task_id: "rev_task".into(),
            actor: "solo/orbit-cli".into(),
            target_role: "planner".into(),
            summary: "   \n  ".into(),
            ticket_prefix: None,
            trust_file: None,
            force: false,
        },
        5.0,
    )
    .unwrap_err();
    assert_eq!(blank_err.code, 2);

    let w_a = wake_role(
        root,
        WakeRoleAction {
            task_id: "rev_task".into(),
            actor: "solo/orbit-cli".into(),
            target_role: "planner".into(),
            summary: "Same default msg".into(),
            ticket_prefix: Some("wake_cli_".into()),
            trust_file: None,
            force: false,
        },
        5.0,
    )
    .unwrap();
    let w_b = wake_role(
        root,
        WakeRoleAction {
            task_id: "rev_task".into(),
            actor: "solo/orbit-cli".into(),
            target_role: "planner".into(),
            summary: "Same default msg".into(),
            ticket_prefix: Some("wake_cli_".into()),
            trust_file: None,
            force: true,
        },
        5.0,
    )
    .unwrap();
    let (
        orbit_actions::WakeRoleOutcome::Enqueued {
            ticket_id: tid_a, ..
        },
        orbit_actions::WakeRoleOutcome::Enqueued {
            ticket_id: tid_b, ..
        },
    ) = (w_a, w_b)
    else {
        panic!("expected both wakes enqueued");
    };
    assert_ne!(
        tid_a, tid_b,
        "consecutive wakes must not collide on ticket_id"
    );

    // 3. Seed an `in_flight` record for `tid_a` + a torn trailing line in `effects.jsonl`.
    //    `handoff()` retiring wakes MUST repair the torn tail, MUST NOT overwrite `in_flight`,
    //    and MUST NOT retire `force: true` (`tid_b`) on an open task!
    let inflight = EffectRecord {
        seat_key: None,
        effect_id: EffectRecord::make_id(&tid_a, EffectStatus::InFlight, 1, "test"),
        ticket_id: tid_a.clone(),
        task_id: "rev_task".into(),
        target_role: "planner".into(),
        session_id: Some("planner/p1".into()),
        transport: "tmux_pane".into(),
        status: EffectStatus::InFlight,
        attempt: 1,
        detail: "in flight".into(),
        card_id: None,
        ts: now_board_timestamp(),
        defer_reason: None,
        deferred_since_ms: None,
        next_retry_at_ms: None,
        consecutive_defers: None,
    };
    EffectJournal::append(root, &inflight, 5.0).unwrap();
    let eff_path = root.join(".orbit/daemon/effects.jsonl");
    let mut raw = fs::read_to_string(&eff_path).unwrap();
    raw.push_str("{\"partial_torn_line\":");
    fs::write(&eff_path, raw).unwrap();

    handoff(
        root,
        HandoffAction {
            task_id: "rev_task".into(),
            actor: "planner/p1".into(),
            msg: "Moving to executor".into(),
            expected_revision: None,
            state: Some(WorkState::Ready),
            stage: None,
            next: Some("executor/e1 — run".into()),
            blocked_by: None,
            decisions: Vec::new(),
            op_id: None,
            inbox_target_role: None,
            wake_policy: WakeTriggerPolicy::NoWake,
            next_role: None,
            trust_file: None,
        },
        5.0,
    )
    .unwrap();
    let latest_after = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert_eq!(
        latest_after[&tid_a].status,
        EffectStatus::InFlight,
        "handoff must NEVER overwrite an in_flight ticket"
    );
    assert!(
        !EffectJournal::is_ticket_terminal(&latest_after, &tid_b),
        "handoff on an open task must NEVER retire a force:true wake"
    );

    // 4. DaemonRuntime coalescing while an older wake is sleeping in backoff: a new `--force`
    //    wake supersedes the sleeping deferred wake immediately (no ghost wake later!).
    let mut runtime = DaemonRuntime::new();
    let w_norm = wake_role(
        root,
        WakeRoleAction {
            task_id: "rev_task".into(),
            actor: "planner/p1".into(),
            target_role: "executor".into(),
            summary: "Normal wake".into(),
            ticket_prefix: Some("wake_norm_".into()),
            trust_file: None,
            force: false,
        },
        5.0,
    )
    .unwrap();
    let orbit_actions::WakeRoleOutcome::Enqueued {
        ticket_id: norm_tid,
        ..
    } = w_norm
    else {
        panic!("expected enqueued");
    };
    let deliver_calls = Arc::new(AtomicUsize::new(0));
    let cfg_defer = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(MockReadinessTransport {
            state: ReadinessState::Deferred,
            detail: "draft_wait deferred (draft_non_empty=true)".into(),
            payload: Some(json!({ "draft_non_empty": true })),
            deliver_calls: deliver_calls.clone(),
        }),
    );
    runtime.run_tick_nonblocking(&cfg_defer).await.unwrap();
    let _ = runtime.drain_active_lanes().await;
    assert_eq!(runtime.deferred_ticket_count(), 1);

    // While `norm_tid` is sleeping in backoff, enqueue a `--force` wake.
    let w_force = wake_role(
        root,
        WakeRoleAction {
            task_id: "rev_task".into(),
            actor: "solo/orbit-cli".into(),
            target_role: "executor".into(),
            summary: "Force override".into(),
            ticket_prefix: Some("wake_force_".into()),
            trust_file: None,
            force: true,
        },
        5.0,
    )
    .unwrap();
    let orbit_actions::WakeRoleOutcome::Enqueued {
        ticket_id: force_tid,
        ..
    } = w_force
    else {
        panic!("expected enqueued");
    };
    runtime.run_tick_nonblocking(&cfg_defer).await.unwrap();
    let out = runtime.drain_active_lanes().await;
    assert!(
        out.iter()
            .any(|o| o.ticket_id == norm_tid && o.status == EffectStatus::Superseded),
        "sleeping deferred wake must be superseded when --force arrives: {out:?}"
    );
    assert!(
        out.iter()
            .any(|o| o.ticket_id == force_tid && o.status == EffectStatus::Delivered),
        "--force wake must bypass backoff and deliver immediately: {out:?}"
    );
    assert_eq!(runtime.deferred_ticket_count(), 0);
    // 2 total deliveries: `tid_b` (planner's preserved force:true wake from step 2) + `force_tid`
    // (executor's force wake), with 0 deliveries for the superseded `norm_tid`.
    assert_eq!(deliver_calls.load(Ordering::SeqCst), 2);
}

type RecordedDeliveries = Arc<std::sync::Mutex<Vec<(String, String, Option<String>)>>>;

struct RecordingTransport {
    delivered: RecordedDeliveries,
}

impl WakeTransport for RecordingTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::TmuxPane
    }

    fn check_readiness<'a>(&'a self, _ctx: &'a WakeContext) -> BoxFuture<'a, ReadinessReport> {
        Box::pin(async move {
            ReadinessReport {
                state: ReadinessState::Ready,
                detail: "ready".to_string(),
                payload: None,
            }
        })
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        let delivered = Arc::clone(&self.delivered);
        let ticket_id = ctx.ticket.id.clone();
        let session_id = ctx.session.session_id.clone();
        let handle = ctx.session.handle.clone();
        Box::pin(async move {
            delivered
                .lock()
                .expect("lock")
                .push((ticket_id, session_id, handle));
            DeliveryReceipt {
                transport: TransportKind::TmuxPane,
                status: DeliveryStatus::Delivered,
                detail: "recorded delivery".to_string(),
                response_payload: None,
            }
        })
    }
}

#[tokio::test]
async fn multi_seat_same_role_coalesces_per_seat_and_isolates_handoff_superseding() {
    use orbit_core::v5::schema::LivenessState;
    use orbit_core::v5::sessions::{SessionRecord, SessionsFileV5};

    // 1. Verify backward-compatible JSON serde aliases (`role_id` / `seat_id` -> `target_seat`).
    let from_role_id: InboxMessage = serde_json::from_value(json!({
        "id": "w_alias_1",
        "ts": "2026-12-29 00:00",
        "task_id": "t1",
        "from_actor": "planner/p1",
        "target_role": "executor",
        "role_id": "executor/e2",
        "kind": "wake",
        "summary": "alias check",
        "board_revision": "rev1"
    }))
    .expect("deserialize role_id alias");
    assert_eq!(from_role_id.target_seat.as_deref(), Some("executor/e2"));

    let from_seat_id: InboxMessage = serde_json::from_value(json!({
        "id": "w_alias_2",
        "ts": "2026-12-29 00:00",
        "task_id": "t1",
        "from_actor": "planner/p1",
        "target_role": "executor",
        "seat_id": "executor:backend",
        "kind": "wake",
        "summary": "seat_id alias check",
        "board_revision": "rev1"
    }))
    .expect("deserialize seat_id alias");
    assert_eq!(
        from_seat_id.target_seat.as_deref(),
        Some("executor:backend")
    );

    // 2. Seed two sibling agents sharing the SAME `(task_id, role = "executor")` in sessions.json.
    let area = TempArea::new("multi_seat_coalesce");
    let root = area.root();
    setup_always_on_task(root, "multi_task");
    let now = now_board_timestamp();
    let mut sf = SessionsFileV5 {
        schema_version: 5,
        revision: String::new(),
        sessions: vec![
            SessionRecord {
                task_id: "multi_task".into(),
                role: "executor".into(),
                slot: None,
                session_id: "executor/e1".into(),
                harness: Some("pi".into()),
                transport: TransportKind::TmuxPane,
                handle: Some("%11".into()),
                termd_generation: None,
                acp_session_id: None,
                cwd: Some(root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                liveness: LivenessState::Live,
                bound_at: now.clone(),
                updated_at: now.clone(),
            },
            SessionRecord {
                task_id: "multi_task".into(),
                role: "executor".into(),
                slot: None,
                session_id: "executor/e2".into(),
                harness: Some("pi".into()),
                transport: TransportKind::TmuxPane,
                handle: Some("%22".into()),
                termd_generation: None,
                acp_session_id: None,
                cwd: Some(root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                liveness: LivenessState::Live,
                bound_at: now.clone(),
                updated_at: now.clone(),
            },
        ],
    };
    sf.recompute_revision().unwrap();
    fs::write(
        root.join(".orbit/sessions.json"),
        serde_json::to_vec_pretty(&sf).unwrap(),
    )
    .unwrap();

    // 3. Enqueue two wakes for `executor/e1` and one wake for `executor/e2` in the same role inbox.
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).unwrap();
    let rev = ro.get_task("multi_task").unwrap().board_revision;
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    for (tid, seat, summary) in [
        ("wake_e1_old", "executor/e1", "e1 old work"),
        ("wake_e2_1", "executor/e2", "e2 parallel work"),
        ("wake_e1_new", "executor/e1", "e1 latest work"),
    ] {
        rw.append_inbox(
            "executor",
            InboxMessage {
                id: tid.into(),
                ts: now_board_timestamp(),
                task_id: "multi_task".into(),
                slice_id: None,
                from_actor: "planner/p1".into(),
                target_role: "executor".into(),
                target_seat: Some(seat.into()),
                kind: "wake".into(),
                summary: summary.into(),
                board_revision: rev.clone(),
                origin_event_id: None,
                op_id: None,
                force: false,
            },
        )
        .unwrap();
    }

    // 4. `executor/e1` handing off while open MUST NOT retire `executor/e2`'s pending wake!
    let mut rw2 = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    rw2.append_inbox(
        "executor",
        InboxMessage {
            id: "wake_e2_keep".into(),
            ts: now_board_timestamp(),
            task_id: "multi_task".into(),
            slice_id: None,
            from_actor: "planner/p1".into(),
            target_role: "executor".into(),
            target_seat: Some("executor/e2".into()),
            kind: "wake".into(),
            summary: "e2 second wake".into(),
            board_revision: rev.clone(),
            origin_event_id: None,
            op_id: None,
            force: false,
        },
    )
    .unwrap();

    // Run a single tick:
    // - `executor/e1` coalesces `wake_e1_old` -> Superseded, delivers `wake_e1_new` to `%11`.
    // - `executor/e2` coalesces `wake_e2_1` -> Superseded, delivers `wake_e2_keep` to `%22`.
    // Neither seat's tickets coalesce into or clobber the sibling seat!
    let delivered = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(RecordingTransport {
            delivered: Arc::clone(&delivered),
        }),
    );
    let rep = run_tick(&cfg).await.expect("multi-seat tick");
    assert!(
        rep.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == "wake_e1_old" && o.status == EffectStatus::Superseded),
        "older wake for executor/e1 must coalesce: {:?}",
        rep.lane_outcomes
    );
    assert!(
        rep.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == "wake_e2_1" && o.status == EffectStatus::Superseded),
        "older wake for executor/e2 must coalesce independently: {:?}",
        rep.lane_outcomes
    );
    let deliveries = delivered.lock().expect("lock").clone();
    assert_eq!(deliveries.len(), 2, "both sibling seats must deliver");
    assert!(deliveries.iter().any(|(tid, sid, h)| {
        tid == "wake_e1_new" && sid == "executor/e1" && h.as_deref() == Some("%11")
    }));
    assert!(deliveries.iter().any(|(tid, sid, h)| {
        tid == "wake_e2_keep" && sid == "executor/e2" && h.as_deref() == Some("%22")
    }));

    // 5. Enqueue fresh wakes for BOTH `executor/e1` and `executor/e2`, then have `executor/e1`
    //    hand off ownership to planner: ONLY `executor/e1`'s wake is retired as Superseded;
    //    `executor/e2`'s wake stays alive!
    let rev2 = ro.get_task("multi_task").unwrap().board_revision;
    for (tid, seat) in [
        ("wake_e1_after", "executor/e1"),
        ("wake_e2_after", "executor/e2"),
    ] {
        rw2.append_inbox(
            "executor",
            InboxMessage {
                id: tid.into(),
                ts: now_board_timestamp(),
                task_id: "multi_task".into(),
                slice_id: None,
                from_actor: "planner/p1".into(),
                target_role: "executor".into(),
                target_seat: Some(seat.into()),
                kind: "wake".into(),
                summary: "post-tick wake".into(),
                board_revision: rev2.clone(),
                origin_event_id: None,
                op_id: None,
                force: false,
            },
        )
        .unwrap();
    }
    handoff(
        root,
        HandoffAction {
            task_id: "multi_task".into(),
            actor: "executor/e1".into(),
            msg: "e1 finished its slice".into(),
            expected_revision: None,
            state: Some(WorkState::Review),
            stage: None,
            next: Some("planner/p1 — review e1".into()),
            blocked_by: None,
            decisions: Vec::new(),
            op_id: None,
            inbox_target_role: None,
            wake_policy: WakeTriggerPolicy::NoWake,
            next_role: None,
            trust_file: None,
        },
        5.0,
    )
    .expect("e1 handoff");

    let latest = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert_eq!(
        latest.get("wake_e1_after").map(|r| r.status),
        Some(EffectStatus::Superseded),
        "executor/e1 handoff must retire its own pending wake"
    );
    assert!(
        !EffectJournal::is_ticket_terminal(&latest, "wake_e2_after"),
        "executor/e1 handoff must NEVER retire sibling executor/e2's pending wake"
    );
}

#[tokio::test]
async fn replayed_session_wake_matches_exact_handoff_seat_key() {
    for (actor, sid) in [
        ("executor", "executor/pi-1"),
        ("executor:w4", "executor/w4-1"),
    ] {
        let area = TempArea::new("seat_replay");
        let root = area.root();
        setup_always_on_task(root, "demo");
        for (role, session, handle) in
            [(actor, sid, "%41"), ("executor:w5", "executor/w5-1", "%51")]
        {
            bind_role(
                root,
                BindRoleRequest {
                    task_id: "demo".into(),
                    role: role.into(),
                    session_id: session.into(),
                    harness: Some("pi".into()),
                    transport: TransportKind::TmuxPane,
                    handle: Some(handle.into()),
                    acp_session_id: None,
                    cwd: None,
                    model: None,
                    thinking: None,
                    host: None,
                    pid: Some(std::process::id()),
                    replace: true,
                    liveness_override: None,
                },
                2.0,
            )
            .unwrap();
        }
        let mut db = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
        let task = db.get_task("demo").unwrap();
        db.apply_handoff(orbit_core::storage::HandoffV5Request {
            task_id: "demo".into(),
            actor: actor.into(),
            msg: "done".into(),
            expected_revision: None,
            state: Some(WorkState::Review),
            stage: None,
            next: Some("planner".into()),
            blocked_by: None,
            evidence: vec![],
            op_id: None,
            inbox_target_role: None,
        })
        .unwrap();
        for (id, target) in [("wake_self", sid), ("wake_other", "executor/w5-1")] {
            db.append_inbox(
                "executor",
                InboxMessage {
                    id: id.into(),
                    ts: now_board_timestamp(),
                    task_id: "demo".into(),
                    slice_id: None,
                    from_actor: "planner/p1".into(),
                    target_role: "executor".into(),
                    target_seat: Some(target.into()),
                    kind: "wake".into(),
                    summary: "work".into(),
                    board_revision: task.board_revision.clone(),
                    origin_event_id: task.head_event_id.clone(),
                    op_id: None,
                    force: false,
                },
            )
            .unwrap();
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let cfg = LaneConfig::new(root).with_transport(
            TransportKind::TmuxPane,
            Arc::new(MockReadinessTransport {
                state: ReadinessState::Ready,
                detail: "ready".into(),
                payload: None,
                deliver_calls: calls.clone(),
            }),
        );
        run_tick(&cfg).await.unwrap();
        let effects = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
        assert_eq!(effects["wake_self"].status, EffectStatus::Superseded);
        assert_eq!(effects["wake_other"].status, EffectStatus::Delivered);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
