//! Integration tests for RFC 0007 Slice 1C `orbitd` behavior:
//! 1. Dynamic inbox discovery wakes `tracker` and a custom registered role
//!    (`security_reviewer`) without `ROLE_LANES`.
//! 2. Stacked `notify` tickets to a busy/deferred seat coalesce into a single delivery once idle.
//! 3. Two sibling seats (`executor:backend`, `executor:ui`) receive isolated wakes/notifies
//!    without cross-superseding.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_actions::{
    HandoffAction, NotifyAction, NotifyOutcome, RegisterRoleAction, WakeRoleAction,
    WakeRoleOutcome, WakeTriggerPolicy, handoff, notify_seat, register_role, wake_role,
};
use orbit_core::lock::AdvisoryLock;
use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::roles::RoleScope;
use orbit_core::v5::schema::{ExecutionMode, InboxMessage, V5_STATE_FILE, WorkState};
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind, bind_role};
use orbitd::{
    BoxFuture, DaemonRuntime, DeliveryReceipt, DeliveryStatus, EffectJournal, EffectStatus,
    LaneConfig, ReadinessReport, ReadinessState, WakeContext, WakeTransport, discover_inbox_roles,
    run_tick,
};
use serde_json::json;

static SEQ: AtomicU64 = AtomicU64::new(0);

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
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbitd-dynamic-{tag}-{}-{seq}-{nanos}",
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
    let mut req =
        CreateTaskRequest::simple(task_id, "dynamic roles and notify fixture", "planner/p1");
    req.execution_mode = ExecutionMode::AlwaysOn;
    rw.create_task(req).expect("create task");
}

fn bind_seat(root: &Path, task_id: &str, role: &str, session_id: &str, handle: &str) {
    bind_role(
        root,
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: role.to_string(),
            session_id: session_id.to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::TmuxPane,
            handle: Some(handle.to_string()),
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

/// Recorded delivery tuple: `(ticket_id, session_id, prompt_text)`.
type RecordedDeliveries = Arc<Mutex<Vec<(String, String, String)>>>;

struct RecordingTransport {
    delivered: RecordedDeliveries,
    busy: Arc<AtomicBool>,
}

impl WakeTransport for RecordingTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::TmuxPane
    }

    fn check_readiness<'a>(&'a self, _ctx: &'a WakeContext) -> BoxFuture<'a, ReadinessReport> {
        let busy = self.busy.load(Ordering::SeqCst);
        Box::pin(async move {
            if busy {
                ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: "deferred busy_seat".to_string(),
                    payload: Some(json!({ "busy": true })),
                }
            } else {
                ReadinessReport {
                    state: ReadinessState::Ready,
                    detail: "ready".to_string(),
                    payload: None,
                }
            }
        })
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        let delivered = Arc::clone(&self.delivered);
        let ticket_id = ctx.ticket.id.clone();
        let session_id = ctx.session.session_id.clone();
        let prompt_text = ctx.prompt_text.clone();
        Box::pin(async move {
            delivered
                .lock()
                .expect("lock")
                .push((ticket_id, session_id, prompt_text));
            DeliveryReceipt {
                transport: TransportKind::TmuxPane,
                status: DeliveryStatus::Delivered,
                detail: "recorded delivery".to_string(),
                response_payload: None,
            }
        })
    }
}

fn notify_action(task_id: &str, target: &str, msg: &str) -> NotifyAction {
    NotifyAction {
        task_id: task_id.to_string(),
        actor: "planner/p1".to_string(),
        target: target.to_string(),
        msg: msg.to_string(),
        force: false,
        op_id: None,
    }
}

#[tokio::test]
async fn dynamic_inbox_discovery_wakes_tracker_and_custom_role() {
    let area = TempArea::new("discovery");
    let root = area.root();
    setup_always_on_task(root, "dyn_task");

    register_role(
        root,
        RegisterRoleAction {
            scope: RoleScope::Repo,
            task_id: None,
            global_roles_dir: None,
            id: "security_reviewer".to_string(),
            description: "Audit auth and secrets boundaries".to_string(),
            brief: "Check trust boundaries and credential handling.".to_string(),
        },
    )
    .expect("register custom repo role");

    bind_seat(root, "dyn_task", "tracker", "tracker/t1", "%21");
    bind_seat(
        root,
        "dyn_task",
        "security_reviewer",
        "security_reviewer/sr1",
        "%22",
    );

    let tracker_ticket = match notify_seat(
        root,
        notify_action("dyn_task", "tracker", "Watch PR checks"),
        5.0,
    )
    .expect("notify tracker")
    {
        NotifyOutcome::Enqueued {
            ticket_id,
            target_role,
            ..
        } => {
            assert_eq!(target_role, "tracker");
            ticket_id
        }
        other => panic!("expected Enqueued notify for tracker, got {other:?}"),
    };
    let security_ticket = match notify_seat(
        root,
        notify_action("dyn_task", "security_reviewer", "Audit auth boundary"),
        5.0,
    )
    .expect("notify security_reviewer")
    {
        NotifyOutcome::Enqueued {
            ticket_id,
            target_role,
            ..
        } => {
            assert_eq!(target_role, "security_reviewer");
            ticket_id
        }
        other => panic!("expected Enqueued notify for security_reviewer, got {other:?}"),
    };

    let discovered = discover_inbox_roles(root);
    assert!(
        discovered.contains(&"tracker".to_string()),
        "{discovered:?}"
    );
    assert!(
        discovered.contains(&"security_reviewer".to_string()),
        "{discovered:?}"
    );

    let delivered = Arc::new(Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(RecordingTransport {
            delivered: delivered.clone(),
            busy: Arc::new(AtomicBool::new(false)),
        }),
    );
    let report = run_tick(&cfg).await.expect("tick dynamic roles");
    let deliveries = delivered.lock().unwrap().clone();
    assert_eq!(
        deliveries.len(),
        2,
        "expected both tracker and security_reviewer delivered; outcomes={:?}",
        report.lane_outcomes
    );

    let tracker_delivery = deliveries
        .iter()
        .find(|(_, sid, _)| sid == "tracker/t1")
        .expect("tracker delivery");
    assert_eq!(tracker_delivery.0, tracker_ticket);
    assert!(
        tracker_delivery
            .2
            .starts_with("[Orbit notify task=dyn_task role=tracker from=planner/p1]"),
        "unexpected tracker prompt: {}",
        tracker_delivery.2
    );
    assert!(tracker_delivery.2.contains("Watch PR checks"));

    let security_delivery = deliveries
        .iter()
        .find(|(_, sid, _)| sid == "security_reviewer/sr1")
        .expect("security_reviewer delivery");
    assert_eq!(security_delivery.0, security_ticket);
    assert!(
        security_delivery
            .2
            .starts_with("[Orbit notify task=dyn_task role=security_reviewer from=planner/p1]"),
        "unexpected security prompt: {}",
        security_delivery.2
    );

    let effects = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert_eq!(effects[&tracker_ticket].status, EffectStatus::Delivered);
    assert_eq!(effects[&security_ticket].status, EffectStatus::Delivered);
}

#[tokio::test]
async fn stacked_notify_tickets_coalesce_for_deferred_seat_once_idle() {
    let area = TempArea::new("coalesce-defer");
    let root = area.root();
    setup_always_on_task(root, "coalesce_task");
    bind_seat(root, "coalesce_task", "executor", "executor/e1", "%31");

    let busy = Arc::new(AtomicBool::new(true));
    let delivered = Arc::new(Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(RecordingTransport {
            delivered: delivered.clone(),
            busy: busy.clone(),
        }),
    );

    let first_ticket = match notify_seat(
        root,
        notify_action("coalesce_task", "executor", "first notify"),
        5.0,
    )
    .expect("first notify")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued first notify, got {other:?}"),
    };

    // Tick 1 (busy): first ticket deferred, zero deliveries.
    let rep1 = run_tick(&cfg).await.expect("busy tick 1");
    assert!(delivered.lock().unwrap().is_empty());
    assert!(
        rep1.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == first_ticket && o.status == EffectStatus::Deferred),
        "expected first ticket deferred: {:?}",
        rep1.lane_outcomes
    );

    // Stack a second notify while the seat is still busy/deferred.
    let second_ticket = match notify_seat(
        root,
        notify_action("coalesce_task", "executor", "second stacked notify"),
        5.0,
    )
    .expect("second notify")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued second notify, got {other:?}"),
    };

    // Tick 2 (still busy): older ticket superseded, newest deferred.
    let rep2 = run_tick(&cfg).await.expect("busy tick 2");
    assert!(delivered.lock().unwrap().is_empty());
    assert!(
        rep2.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == first_ticket && o.status == EffectStatus::Superseded),
        "older deferred notify must coalesce into superseded: {:?}",
        rep2.lane_outcomes
    );
    assert!(
        rep2.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == second_ticket && o.status == EffectStatus::Deferred),
        "newest notify must remain deferred: {:?}",
        rep2.lane_outcomes
    );

    // Tick 3 (idle): exactly ONE delivery — the newest stacked notify.
    busy.store(false, Ordering::SeqCst);
    let rep3 = run_tick(&cfg).await.expect("idle tick");
    let deliveries = delivered.lock().unwrap().clone();
    assert_eq!(
        deliveries.len(),
        1,
        "stacked notifies must coalesce into one delivery: {deliveries:?}; outcomes={:?}",
        rep3.lane_outcomes
    );
    assert_eq!(deliveries[0].0, second_ticket);
    assert_eq!(deliveries[0].1, "executor/e1");
    assert!(
        deliveries[0]
            .2
            .starts_with("[Orbit notify task=coalesce_task role=executor"),
        "unexpected prompt: {}",
        deliveries[0].2
    );
    assert!(deliveries[0].2.contains("second stacked notify"));

    let effects = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert_eq!(effects[&first_ticket].status, EffectStatus::Superseded);
    assert_eq!(effects[&second_ticket].status, EffectStatus::Delivered);
}

#[tokio::test]
async fn sibling_seats_receive_isolated_wakes_without_cross_superseding() {
    let area = TempArea::new("siblings");
    let root = area.root();
    setup_always_on_task(root, "siblings_task");
    bind_seat(
        root,
        "siblings_task",
        "executor:backend",
        "executor/b1",
        "%41",
    );
    bind_seat(root, "siblings_task", "executor:ui", "executor/u1", "%42");

    let wake_ticket = match wake_role(
        root,
        WakeRoleAction {
            task_id: "siblings_task".to_string(),
            actor: "planner/p1".to_string(),
            target_role: "executor:backend".to_string(),
            summary: "backend wake work".to_string(),
            ticket_prefix: None,
            trust_file: None,
            force: false,
        },
        5.0,
    )
    .expect("wake executor:backend")
    {
        WakeRoleOutcome::Enqueued {
            ticket_id,
            session_id,
            ..
        } => {
            assert_eq!(session_id, "executor/b1");
            ticket_id
        }
        other => panic!("expected Enqueued wake for executor:backend, got {other:?}"),
    };
    let notify_ticket = match notify_seat(
        root,
        notify_action("siblings_task", "executor:ui", "ui notify work"),
        5.0,
    )
    .expect("notify executor:ui")
    {
        NotifyOutcome::Enqueued {
            ticket_id,
            target_seat,
            ..
        } => {
            assert_eq!(target_seat, "executor/u1");
            ticket_id
        }
        other => panic!("expected Enqueued notify for executor:ui, got {other:?}"),
    };

    let delivered = Arc::new(Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(RecordingTransport {
            delivered: delivered.clone(),
            busy: Arc::new(AtomicBool::new(false)),
        }),
    );
    let report = run_tick(&cfg).await.expect("siblings tick");
    let deliveries = delivered.lock().unwrap().clone();
    assert_eq!(
        deliveries.len(),
        2,
        "sibling seats must both receive isolated deliveries: {deliveries:?}; outcomes={:?}",
        report.lane_outcomes
    );
    assert!(
        !report
            .lane_outcomes
            .iter()
            .any(|o| o.status == EffectStatus::Superseded),
        "sibling seats must not cross-supersede: {:?}",
        report.lane_outcomes
    );

    let backend = deliveries
        .iter()
        .find(|(_, sid, _)| sid == "executor/b1")
        .expect("backend delivery");
    assert_eq!(backend.0, wake_ticket);
    assert!(
        backend
            .2
            .starts_with("[Orbit wake task=siblings_task role=executor"),
        "unexpected backend prompt: {}",
        backend.2
    );
    assert!(backend.2.contains("backend wake work"));

    let ui = deliveries
        .iter()
        .find(|(_, sid, _)| sid == "executor/u1")
        .expect("ui delivery");
    assert_eq!(ui.0, notify_ticket);
    assert!(
        ui.2.starts_with("[Orbit notify task=siblings_task role=executor"),
        "unexpected ui prompt: {}",
        ui.2
    );
    assert!(ui.2.contains("ui notify work"));

    let effects = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert_eq!(effects[&wake_ticket].status, EffectStatus::Delivered);
    assert_eq!(effects[&notify_ticket].status, EffectStatus::Delivered);
}

#[tokio::test]
async fn coalesced_notify_never_downgrades_pending_wake_ticket() {
    let area = TempArea::new("wake-beats-notify");
    let root = area.root();
    setup_always_on_task(root, "prio_task");
    bind_seat(root, "prio_task", "executor:backend", "executor/b1", "%91");

    // Enqueue a handoff `wake` first, then a later `notify` for the exact same seat.
    let wake_id = match wake_role(
        root,
        WakeRoleAction {
            task_id: "prio_task".to_string(),
            actor: "planner/p1".to_string(),
            target_role: "executor:backend".to_string(),
            summary: "Implement auth endpoint".to_string(),
            ticket_prefix: None,
            trust_file: None,
            force: false,
        },
        5.0,
    )
    .expect("enqueue wake")
    {
        WakeRoleOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued wake, got {other:?}"),
    };
    let notify_id = match notify_seat(
        root,
        notify_action(
            "prio_task",
            "executor:backend",
            "Also check rate limit header",
        ),
        5.0,
    )
    .expect("enqueue notify")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued notify, got {other:?}"),
    };

    let capture = Arc::new(Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(RecordingTransport {
            delivered: capture.clone(),
            busy: Arc::new(AtomicBool::new(false)),
        }),
    );
    let report = run_tick(&cfg).await.expect("run_tick");

    let deliveries = capture.lock().unwrap().clone();
    assert_eq!(
        deliveries.len(),
        1,
        "batch must coalesce into 1 delivery: {deliveries:?}; outcomes={:?}",
        report.lane_outcomes
    );
    let (delivered_id, delivered_seat, delivered_prompt) = &deliveries[0];
    assert_eq!(
        delivered_id, &wake_id,
        "primary delivered ticket must remain the wake ticket, not notify"
    );
    assert_eq!(delivered_seat, "executor/b1");
    assert!(
        delivered_prompt.starts_with("[Orbit wake task=prio_task role=executor"),
        "prompt must preserve [Orbit wake ...] prefix: {delivered_prompt}"
    );
    assert!(
        delivered_prompt.contains("Implement auth endpoint"),
        "prompt must keep handoff summary: {delivered_prompt}"
    );
    assert!(
        delivered_prompt.contains("Also check rate limit header"),
        "prompt must include appended notify summary: {delivered_prompt}"
    );

    let effects = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert_eq!(effects[&wake_id].status, EffectStatus::Delivered);
    assert_eq!(effects[&notify_id].status, EffectStatus::Superseded);
}

#[tokio::test]
async fn orbitd_appends_team_delta_within_240_chars_and_commits_snapshot_only_after_delivered() {
    let area = TempArea::new("roster-delta-wake");
    let root = area.root();
    setup_always_on_task(root, "team_task");
    bind_seat(root, "team_task", "planner", "planner/p1", "%11");
    bind_seat(root, "team_task", "executor:backend", "executor/b1", "%12");

    // Seed planner's initial snapshot with only executor:backend.
    let initial = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "team_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    orbit_core::v5::roster_seen::commit_roster_seen(
        root,
        "team_task",
        "planner",
        initial.pending_snapshot.as_ref().unwrap(),
    )
    .unwrap();

    // Mid-task: bind reviewer:security and edit reviewer ROLE.md description.
    bind_seat(root, "team_task", "reviewer:security", "reviewer/s1", "%13");
    orbit_core::v5::roles::register_role_file(
        root,
        orbit_core::v5::roles::RoleScope::Repo,
        None,
        None,
        "reviewer",
        "Auth, permissions, and token handling audits",
        "Audit auth.",
    )
    .unwrap();

    // Enqueue a wake to planner with a very long (>140 char) summary so we verify 240-char
    // budgeting preserves `| Team: +reviewer:security (see ## Team)` verbatim.
    let long_summary = "Please review login flow changes across token validator, middleware, cookie flags, session rotation, and error handling before releasing".to_string();
    let wake_id = match wake_role(
        root,
        WakeRoleAction {
            task_id: "team_task".to_string(),
            actor: "executor/b1".to_string(),
            target_role: "planner".to_string(),
            summary: long_summary,
            ticket_prefix: None,
            trust_file: None,
            force: false,
        },
        5.0,
    )
    .expect("wake planner")
    {
        WakeRoleOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };

    // 1. First tick while planner is BUSY (Deferred) -> snapshot MUST NOT advance!
    let busy_flag = Arc::new(AtomicBool::new(true));
    let capture = Arc::new(Mutex::new(Vec::new()));
    let cfg_busy = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(RecordingTransport {
            delivered: capture.clone(),
            busy: busy_flag.clone(),
        }),
    );
    let r1 = run_tick(&cfg_busy).await.expect("deferred tick");
    assert!(
        r1.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == wake_id && o.status == EffectStatus::Deferred),
        "expected Deferred outcome: {:?}",
        r1.lane_outcomes
    );
    let still_pending = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "team_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    assert!(
        still_pending.changed && still_pending.added == vec!["reviewer:security"],
        "snapshot must NOT update on Deferred delivery: {still_pending:?}"
    );

    // 2. Second tick once planner is idle -> Delivered with <=240 char prompt keeping Team suffix,
    //    updated state.md ## Team, and committed snapshot!
    busy_flag.store(false, std::sync::atomic::Ordering::SeqCst);
    let r2 = run_tick(&cfg_busy).await.expect("delivered tick");
    assert!(
        r2.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == wake_id && o.status == EffectStatus::Delivered),
        "expected Delivered outcome: {:?}",
        r2.lane_outcomes
    );
    let deliveries = capture.lock().unwrap().clone();
    assert_eq!(deliveries.len(), 1);
    let prompt = &deliveries[0].2;
    assert!(
        prompt.chars().count() <= 240,
        "prompt exceeded 240 chars ({}): {prompt}",
        prompt.chars().count()
    );
    assert!(
        prompt.contains("| Team: +reviewer:security (see ## Team)"),
        "prompt must preserve full Team suffix: {prompt}"
    );

    // state.md refreshed with updated ROLE.md description under ## Team.
    let board = std::fs::read_to_string(root.join(".orbit/tasks/team_task/state.md")).unwrap();
    assert!(board.contains("## Team"), "{board}");
    assert!(
        board.contains("| reviewer:security | Auth, permissions, and token handling audits |"),
        "{board}"
    );

    // Snapshot now committed -> no more delta!
    let after = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "team_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    assert!(
        !after.changed,
        "snapshot must be committed after Delivered: {after:?}"
    );
}

struct DraftWaitTransport {
    delivered: RecordedDeliveries,
    defer_on_deliver: Arc<AtomicBool>,
}

impl WakeTransport for DraftWaitTransport {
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
        let defer = self.defer_on_deliver.load(Ordering::SeqCst);
        let delivered = Arc::clone(&self.delivered);
        let ticket_id = ctx.ticket.id.clone();
        let session_id = ctx.session.session_id.clone();
        let prompt_text = ctx.prompt_text.clone();
        Box::pin(async move {
            if defer {
                DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::DraftWaitDeferred,
                    detail: "draft_wait deferred during deliver".to_string(),
                    response_payload: None,
                }
            } else {
                delivered
                    .lock()
                    .expect("lock")
                    .push((ticket_id, session_id, prompt_text));
                DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::Delivered,
                    detail: "delivered after draft cleared".to_string(),
                    response_payload: None,
                }
            }
        })
    }
}

#[tokio::test]
async fn draft_wait_deferred_does_not_commit_roster_seen_until_delivered() {
    let area = TempArea::new("draft-wait-roster");
    let root = area.root();
    setup_always_on_task(root, "draft_task");
    bind_seat(root, "draft_task", "planner", "planner/p1", "%21");
    bind_seat(root, "draft_task", "executor:backend", "executor/b1", "%22");

    let initial = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "draft_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    orbit_core::v5::roster_seen::commit_roster_seen(
        root,
        "draft_task",
        "planner",
        initial.pending_snapshot.as_ref().unwrap(),
    )
    .unwrap();

    bind_seat(
        root,
        "draft_task",
        "reviewer:security",
        "reviewer/s1",
        "%23",
    );
    let wake_id = match wake_role(
        root,
        WakeRoleAction {
            task_id: "draft_task".to_string(),
            actor: "executor/b1".to_string(),
            target_role: "planner".to_string(),
            summary: "Review draft wait behavior".to_string(),
            ticket_prefix: None,
            trust_file: None,
            force: false,
        },
        5.0,
    )
    .expect("wake planner")
    {
        WakeRoleOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };

    let defer_flag = Arc::new(AtomicBool::new(true));
    let capture = Arc::new(Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(DraftWaitTransport {
            delivered: capture.clone(),
            defer_on_deliver: defer_flag.clone(),
        }),
    );

    // 1. DraftWaitDeferred during deliver MUST NOT commit roster-seen snapshot.
    let r1 = run_tick(&cfg).await.expect("draft-wait tick");
    assert!(
        r1.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == wake_id && o.status == EffectStatus::Deferred),
        "expected Deferred on DraftWaitDeferred: {:?}",
        r1.lane_outcomes
    );
    let mid = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "draft_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    assert!(
        mid.changed && mid.added == vec!["reviewer:security"],
        "DraftWaitDeferred must NOT advance roster-seen snapshot: {mid:?}"
    );

    // 2. Retry once draft clears -> Delivered with Team suffix intact, THEN snapshot committed.
    defer_flag.store(false, Ordering::SeqCst);
    let r2 = run_tick(&cfg).await.expect("delivered retry tick");
    assert!(
        r2.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == wake_id && o.status == EffectStatus::Delivered),
        "expected Delivered on retry: {:?}",
        r2.lane_outcomes
    );
    let deliveries = capture.lock().unwrap().clone();
    assert_eq!(deliveries.len(), 1);
    assert!(
        deliveries[0]
            .2
            .contains("| Team: +reviewer:security (see ## Team)"),
        "retry prompt lost Team suffix: {}",
        deliveries[0].2
    );
    let after = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "draft_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    assert!(
        !after.changed,
        "snapshot must commit after Delivered: {after:?}"
    );
}

#[tokio::test]
async fn deferred_wake_retains_coalesced_notify_across_retry_and_preserves_backoff() {
    let area = TempArea::new("defer-wake-notify");
    let root = area.root();
    setup_always_on_task(root, "defer_wn");
    bind_seat(root, "defer_wn", "planner", "planner/p1", "%31");
    bind_seat(root, "defer_wn", "executor", "executor/e1", "%32");

    let wake_id = match wake_role(
        root,
        WakeRoleAction {
            task_id: "defer_wn".to_string(),
            actor: "planner/p1".to_string(),
            target_role: "executor".to_string(),
            summary: "Implement auth slice".to_string(),
            ticket_prefix: None,
            trust_file: None,
            force: false,
        },
        5.0,
    )
    .expect("wake executor")
    {
        WakeRoleOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };
    let notify_1 = match notify_seat(
        root,
        NotifyAction {
            task_id: "defer_wn".to_string(),
            actor: "planner/p1".to_string(),
            target: "executor".to_string(),
            msg: "Also check token expiry".to_string(),
            force: false,
            op_id: None,
        },
        5.0,
    )
    .expect("notify 1")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };

    let defer_flag = Arc::new(AtomicBool::new(true));
    let capture = Arc::new(Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(DraftWaitTransport {
            delivered: capture.clone(),
            defer_on_deliver: defer_flag.clone(),
        }),
    );

    // 1. Non-blocking tick while busy -> primary wake Deferred, notify_1 NOT superseded yet!
    let mut rt = DaemonRuntime::new();
    let _ = rt.run_tick_nonblocking(&cfg).await.expect("spawn tick 1");
    let mut outcomes_1 = Vec::new();
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        let rep = rt.run_tick_nonblocking(&cfg).await.expect("harvest tick 1");
        if !rep.lane_outcomes.is_empty() {
            outcomes_1 = rep.lane_outcomes;
            break;
        }
    }
    assert!(
        outcomes_1
            .iter()
            .any(|o| o.ticket_id == wake_id && o.status == EffectStatus::Deferred),
        "expected wake Deferred: {outcomes_1:?}"
    );
    assert_eq!(
        rt.deferred_ticket_count(),
        1,
        "backoff must be tracked for deferred primary wake"
    );
    let eff_mid = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert!(
        !eff_mid.contains_key(&notify_1),
        "merged notify MUST NOT be marked Superseded while primary wake is Deferred: {eff_mid:?}"
    );

    // 2. A second notify arrives while primary wake is in backoff -> MUST NOT bypass wake backoff!
    let notify_2 = match notify_seat(
        root,
        NotifyAction {
            task_id: "defer_wn".to_string(),
            actor: "planner/p1".to_string(),
            target: "executor".to_string(),
            msg: "And rotate refresh keys".to_string(),
            force: false,
            op_id: None,
        },
        5.0,
    )
    .expect("notify 2")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };
    let rep_backoff = rt
        .run_tick_nonblocking(&cfg)
        .await
        .expect("backoff guard tick");
    assert_eq!(
        rt.active_worker_count(),
        0,
        "late notify must NOT bypass primary wake backoff: {rep_backoff:?}"
    );
    assert_eq!(
        rt.deferred_ticket_count(),
        1,
        "primary wake backoff must NOT be evicted by late notify"
    );

    // 3. Once draft clears, retry delivers primary wake WITH merged notices intact, THEN supersedes both notifies.
    defer_flag.store(false, Ordering::SeqCst);
    let r_final = run_tick(&cfg).await.expect("final delivery tick");
    assert!(
        r_final
            .lane_outcomes
            .iter()
            .any(|o| o.ticket_id == wake_id && o.status == EffectStatus::Delivered),
        "expected wake Delivered: {:?}",
        r_final.lane_outcomes
    );
    let deliveries = capture.lock().unwrap().clone();
    assert_eq!(deliveries.len(), 1, "expected single coalesced delivery");
    assert!(
        deliveries[0]
            .2
            .starts_with("[Orbit wake task=defer_wn role=executor"),
        "primary wake must not downgrade to notify: {}",
        deliveries[0].2
    );
    assert!(
        deliveries[0]
            .2
            .contains("Implement auth slice | +2 notices: And rotate refresh keys"),
        "merged notify summary was lost across defer retry: {}",
        deliveries[0].2
    );
    let eff_final = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert_eq!(eff_final[&notify_1].status, EffectStatus::Superseded);
    assert_eq!(eff_final[&notify_2].status, EffectStatus::Superseded);
}

#[tokio::test]
async fn stale_wake_does_not_drop_valid_later_notify() {
    let area = TempArea::new("stale-wake-notify");
    let root = area.root();
    setup_always_on_task(root, "stale_wn");
    bind_seat(root, "stale_wn", "planner", "planner/p1", "%41");
    bind_seat(root, "stale_wn", "executor", "executor/e1", "%42");

    // 1. Planner hands off to executor (capture origin_event_id + old board_revision).
    let ho = handoff(
        root,
        HandoffAction {
            task_id: "stale_wn".to_string(),
            actor: "planner/p1".to_string(),
            msg: "Initial delegated slice".to_string(),
            expected_revision: None,
            state: Some(WorkState::Ready),
            stage: None,
            next: Some("executor/e1 — implement".to_string()),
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
    .expect("handoff to executor");

    // 2. Executor already finishes and hands back to planner.
    handoff(
        root,
        HandoffAction {
            task_id: "stale_wn".to_string(),
            actor: "executor/e1".to_string(),
            msg: "Slice finished".to_string(),
            expected_revision: None,
            state: Some(WorkState::Review),
            stage: None,
            next: Some("planner/p1 — review".to_string()),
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
    .expect("executor handoff back");

    // 3. Put a delayed/raced stale wake ticket for executor/e1 into the inbox alongside a fresh valid notify.
    let wake_id = "wake_stale_raced_1".to_string();
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open rw");
    rw.append_inbox(
        "executor",
        InboxMessage {
            id: wake_id.clone(),
            ts: now_board_timestamp(),
            task_id: "stale_wn".to_string(),
            slice_id: None,
            from_actor: "planner/p1".to_string(),
            target_role: "executor".to_string(),
            target_seat: Some("executor/e1".to_string()),
            kind: "wake".to_string(),
            summary: "Stale delegated slice".to_string(),
            board_revision: ho.state.board_revision.clone(),
            origin_event_id: Some(ho.event.id.clone()),
            op_id: None,
            force: false,
        },
    )
    .expect("append stale wake");
    drop(rw);

    // Planner sends a fresh valid notify to executor while the stale wake is still pending.
    let notify_id = match notify_seat(
        root,
        NotifyAction {
            task_id: "stale_wn".to_string(),
            actor: "planner/p1".to_string(),
            target: "executor".to_string(),
            msg: "Keep test logs for benchmark".to_string(),
            force: false,
            op_id: None,
        },
        5.0,
    )
    .expect("fresh notify")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };

    let capture = Arc::new(Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(RecordingTransport {
            delivered: capture.clone(),
            busy: Arc::new(AtomicBool::new(false)),
        }),
    );

    // Tick 1: stale wake is retired as Superseded, and valid notify MUST survive!
    let r1 = run_tick(&cfg).await.expect("tick 1");
    assert!(
        r1.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == wake_id && o.status == EffectStatus::Superseded),
        "expected stale wake Superseded: {:?}",
        r1.lane_outcomes
    );
    let eff_1 = EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap());
    assert!(
        !eff_1.contains_key(&notify_id),
        "valid notify must NOT be killed by stale wake: {eff_1:?}"
    );

    // Tick 2: valid notify is delivered cleanly!
    let r2 = run_tick(&cfg).await.expect("tick 2");
    assert!(
        r2.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == notify_id && o.status == EffectStatus::Delivered),
        "expected valid notify Delivered on next tick: {:?}",
        r2.lane_outcomes
    );
    let deliveries = capture.lock().unwrap().clone();
    assert_eq!(deliveries.len(), 1);
    assert!(
        deliveries[0]
            .2
            .starts_with("[Orbit notify task=stale_wn role=executor"),
        "expected notify prompt: {}",
        deliveries[0].2
    );
    assert!(
        deliveries[0].2.contains("Keep test logs for benchmark"),
        "expected notify message: {}",
        deliveries[0].2
    );
}

#[tokio::test]
async fn busy_lock_refresh_skip_does_not_commit_roster_seen() {
    let area = TempArea::new("busy-lock-roster");
    let root = area.root();
    setup_always_on_task(root, "lock_task");
    bind_seat(root, "lock_task", "planner", "planner/p1", "%51");
    bind_seat(root, "lock_task", "reviewer:security", "reviewer/s1", "%52");

    // Seed initial planner snapshot.
    let initial = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "lock_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    orbit_core::v5::roster_seen::commit_roster_seen(
        root,
        "lock_task",
        "planner",
        initial.pending_snapshot.as_ref().unwrap(),
    )
    .unwrap();

    // Edit reviewer ROLE.md description without running bind/handoff.
    register_role(
        root,
        RegisterRoleAction {
            id: "reviewer".to_string(),
            description: "Updated auth and token security review".to_string(),
            brief: "Audit auth diffs.".to_string(),
            scope: RoleScope::Repo,
            task_id: None,
            global_roles_dir: None,
        },
    )
    .expect("override reviewer role");

    let n1 = match notify_seat(
        root,
        NotifyAction {
            task_id: "lock_task".to_string(),
            actor: "reviewer/s1".to_string(),
            target: "planner".to_string(),
            msg: "First ping while lock held".to_string(),
            force: false,
            op_id: None,
        },
        5.0,
    )
    .expect("notify 1")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };

    let capture = Arc::new(Mutex::new(Vec::new()));
    let cfg = LaneConfig::new(root).with_transport(
        TransportKind::TmuxPane,
        Arc::new(RecordingTransport {
            delivered: capture.clone(),
            busy: Arc::new(AtomicBool::new(false)),
        }),
    );

    // Hold task state.json lock so refresh_hot_state_md_locked returns Ok(false).
    let state_rel = format!(".orbit/tasks/lock_task/{V5_STATE_FILE}");
    let lock_guard = AdvisoryLock::acquire(root, &state_rel, 2.0).expect("hold task lock");
    let r1 = run_tick(&cfg).await.expect("tick while lock held");
    drop(lock_guard);

    assert!(
        r1.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == n1 && o.status == EffectStatus::Delivered),
        "wake delivery must not block on busy refresh lock: {:?}",
        r1.lane_outcomes
    );
    // Snapshot MUST remain uncommitted because state.md could not be refreshed yet!
    let mid = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "lock_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    assert!(
        mid.changed && mid.modified == vec!["reviewer:security"],
        "snapshot must NOT commit when refresh_hot_state_md_locked skipped: {mid:?}"
    );

    // Next wake after lock released refreshes state.md AND commits snapshot.
    let n2 = match notify_seat(
        root,
        NotifyAction {
            task_id: "lock_task".to_string(),
            actor: "reviewer/s1".to_string(),
            target: "planner".to_string(),
            msg: "Second ping after lock free".to_string(),
            force: false,
            op_id: None,
        },
        5.0,
    )
    .expect("notify 2")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };
    let r2 = run_tick(&cfg).await.expect("tick after lock free");
    assert!(
        r2.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == n2 && o.status == EffectStatus::Delivered),
        "expected second notify Delivered: {:?}",
        r2.lane_outcomes
    );
    let board = fs::read_to_string(root.join(".orbit/tasks/lock_task/state.md")).unwrap();
    assert!(
        board.contains("Updated auth and token security review"),
        "state.md ## Team must refresh once lock is free:\n{board}"
    );
    let after = orbit_core::v5::roster_seen::compute_roster_delta(
        root,
        "lock_task",
        "planner",
        "planner/p1",
    )
    .unwrap();
    assert!(
        !after.changed,
        "snapshot must commit after refresh + Delivered: {after:?}"
    );
}

#[tokio::test]
async fn deferred_notify_survives_non_terminal_target_handoff_and_delivers() {
    let area = TempArea::new("deferred-notify-survives-handoff");
    let root = area.root();
    setup_always_on_task(root, "notify_survive");
    bind_seat(root, "notify_survive", "planner", "planner/p1", "%51");
    bind_seat(root, "notify_survive", "executor", "executor/e1", "%52");
    bind_seat(root, "notify_survive", "reviewer", "reviewer/r1", "%53");

    // 1. Planner is working; Reviewer sends an advisory notify to Planner.
    let notify_id = match notify_seat(
        root,
        NotifyAction {
            task_id: "notify_survive".to_string(),
            actor: "reviewer/r1".to_string(),
            target: "planner".to_string(),
            msg: "Important security finding before Stage 02".to_string(),
            force: false,
            op_id: None,
        },
        5.0,
    )
    .expect("reviewer notify planner")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued, got {other:?}"),
    };

    // 2. First tick while Planner is busy -> notify is Deferred (not delivered yet).
    let delivered: RecordedDeliveries = Arc::new(Mutex::new(Vec::new()));
    let busy = Arc::new(AtomicBool::new(true));
    let transport = Arc::new(RecordingTransport {
        delivered: delivered.clone(),
        busy: busy.clone(),
    });
    let cfg =
        LaneConfig::new(root.to_path_buf()).with_transport(TransportKind::TmuxPane, transport);
    let r1 = run_tick(&cfg).await.expect("tick while planner busy");
    assert!(
        r1.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == notify_id && o.status == EffectStatus::Deferred),
        "notify must defer while planner is busy: {:?}",
        r1.lane_outcomes
    );

    // 3. Before receiving the deferred notify, Planner advances the board with a non-terminal
    //    handoff to Executor (moving Next away from Planner).
    handoff(
        root,
        HandoffAction {
            task_id: "notify_survive".to_string(),
            actor: "planner/p1".to_string(),
            msg: "Handing Stage 02 to executor".to_string(),
            expected_revision: None,
            state: Some(WorkState::Ready),
            stage: None,
            next: Some("executor/e1 — implement".to_string()),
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
    .expect("planner non-terminal handoff");

    // 4. Planner becomes ready/idle -> deferred peer notify MUST survive and deliver (NOT superseded).
    busy.store(false, Ordering::SeqCst);
    let r2 = run_tick(&cfg).await.expect("tick once planner idle");
    assert!(
        r2.lane_outcomes
            .iter()
            .any(|o| o.ticket_id == notify_id && o.status == EffectStatus::Delivered),
        "deferred peer notify must survive non-terminal handoff and deliver: {:?}",
        r2.lane_outcomes
    );
    let injected = delivered.lock().unwrap().clone();
    assert!(
        injected.iter().any(|(tid, sid, prompt)| tid == &notify_id
            && sid == "planner/p1"
            && prompt.contains("Important security finding")),
        "expected reviewer's deferred notify prompt to be delivered to planner: {injected:?}"
    );
}
