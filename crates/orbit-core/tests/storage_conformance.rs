use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::AdvisoryLock;
use orbit_core::error::{EXIT_CONFLICT, EXIT_INVALID, EXIT_LOCK_BUSY};
use orbit_core::root::safe_relative_path;
use orbit_core::storage::{
    AcquireClaimRequest, AnswerCardRequest, CompactEventsRequest, CreateTaskRequest,
    DecisionV5Request, EventQuery, HandoffV5Request, InMemoryStorage, JsonlDirStorage,
    OpenCardRequest, OpenMode, ReleaseClaimRequest, SetStateV5Request, Storage, UpsertSliceRequest,
};
use orbit_core::v4::reader::{parse_task_fields, read_global_status};
use orbit_core::v5::migrate::{MigrationOptions, migrate_v4_to_v5};
use orbit_core::v5::projector::{
    project_orbit_index, project_shared_readme, reconcile_cold_readme, render_hot_state_md,
};
use orbit_core::v5::schema::{
    CardOption, CardStatus, DecisionCardKind, DepEdge, DepKind, EventKind, ExecutionMode,
    InboxMessage, LivenessState, OrbitEvent, SliceOutcome, TaskMode, TaskStateV5, WorkState,
};
use orbit_core::v5::{evaluate_claim_liveness, evaluate_pid_liveness};
use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Memory,
    Jsonl,
}

impl Backend {
    fn label(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Jsonl => "jsonl",
        }
    }
}

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "orbit-v5-conf-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp root");
        let path = fs::canonicalize(&path).expect("canonical temp root");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn for_each_backend(tag: &str, mut run: impl FnMut(Backend, &Path, &mut dyn Storage)) {
    for backend in [Backend::Memory, Backend::Jsonl] {
        let tmp = TempRoot::new(&format!("{tag}-{}", backend.label()));
        let mut storage: Box<dyn Storage> = match backend {
            Backend::Memory => Box::new(InMemoryStorage::new(
                tmp.path().to_path_buf(),
                OpenMode::ReadWrite,
            )),
            Backend::Jsonl => Box::new(
                JsonlDirStorage::open(tmp.path(), OpenMode::ReadWrite).expect("open JsonlDir"),
            ),
        };
        run(backend, tmp.path(), storage.as_mut());
    }
}

fn create_req(task_id: &str, goal: &str) -> CreateTaskRequest {
    let mut req = CreateTaskRequest::simple(task_id, goal, "planner/p1");
    req.next = format!("executor/e1 — work on {task_id}");
    req
}

fn handoff_req(task_id: &str, msg: &str, expected: Option<&str>) -> HandoffV5Request {
    HandoffV5Request {
        task_id: task_id.to_string(),
        actor: "planner/p1".to_string(),
        msg: msg.to_string(),
        expected_revision: expected.map(str::to_string),
        state: Some(WorkState::Running),
        stage: None,
        next: Some(format!("executor/e1 — {msg}")),
        blocked_by: None,
        evidence: Vec::new(),
        op_id: None,
        inbox_target_role: None,
    }
}

fn decision_req(task_id: &str, msg: &str, expected: Option<&str>) -> DecisionV5Request {
    DecisionV5Request {
        task_id: task_id.to_string(),
        actor: "planner/p1".to_string(),
        msg: msg.to_string(),
        expected_revision: expected.map(str::to_string),
        kind: Some("decision".to_string()),
        evidence: Vec::new(),
        op_id: None,
    }
}

fn slice_create_req(
    task_id: &str,
    slice_id: &str,
    title: &str,
    owner: Option<&str>,
) -> UpsertSliceRequest {
    UpsertSliceRequest {
        task_id: task_id.to_string(),
        slice_id: slice_id.to_string(),
        title: Some(title.to_string()),
        actor: "planner/p1".to_string(),
        expected_attempt_id: None,
        assign_owner: owner.map(|o| Some(o.to_string())),
        write_scope: None,
        bump_attempt: false,
        state: Some(WorkState::Ready),
        outcome: None,
        depends_on: None,
        claim_refs: None,
        msg: None,
        op_id: None,
    }
}

fn open_confirm_card_req(task_id: &str, actor: &str, title: &str) -> OpenCardRequest {
    OpenCardRequest {
        task_id: task_id.to_string(),
        actor: actor.to_string(),
        slice_id: None,
        title: title.to_string(),
        prompt: format!("Confirm {title}?"),
        context_refs: Vec::new(),
        kind: DecisionCardKind::Confirm {
            default: Some(true),
            confirm_label: Some("Yes".to_string()),
            cancel_label: Some("No".to_string()),
        },
        timeout_at: None,
        op_id: None,
    }
}

fn inbox_message(id: &str, task_id: &str, role: &str, summary: &str) -> InboxMessage {
    InboxMessage {
        id: id.to_string(),
        ts: "2026-12-24T12:00:00Z".to_string(),
        task_id: task_id.to_string(),
        slice_id: Some("s1".to_string()),
        from_actor: "planner/p1".to_string(),
        target_role: role.to_string(),
        target_seat: None,
        kind: "handoff".to_string(),
        summary: summary.to_string(),
        board_revision: "rev123456789".to_string(),
        origin_event_id: None,
        op_id: None,
        force: false,
    }
}

#[test]
fn conformance_01_task_crud_and_v4_compatible_projection() {
    for_each_backend("a01", |backend, root, store| {
        let alpha = store
            .create_task(create_req("alpha_task", "Alpha goal"))
            .unwrap();
        assert_eq!(alpha.schema_version, 5);
        assert_eq!(alpha.task_id, "alpha_task");
        assert_eq!(alpha.goal, "Alpha goal");
        assert_eq!(alpha.state, WorkState::Ready);
        assert_eq!(alpha.mode, TaskMode::Cowork);
        assert_eq!(alpha.execution_mode, ExecutionMode::AlwaysOn);
        assert_eq!(alpha.rev_seq, 1);
        assert_eq!(alpha.board_revision.len(), 64);
        assert!(
            alpha
                .head_event_id
                .as_deref()
                .is_some_and(|id| id.starts_with("ev_000001_"))
        );

        let beta = store
            .create_task(create_req("beta_task", "Beta goal"))
            .unwrap();
        let beta_blocked = {
            let mut req = handoff_req(
                "beta_task",
                "blocked on human decision",
                Some(&beta.board_revision),
            );
            req.state = Some(WorkState::Blocked);
            req.blocked_by = Some("waiting on human".to_string());
            req.next = Some("user — decide".to_string());
            store.apply_handoff(req).unwrap().0
        };
        assert_eq!(beta_blocked.state, WorkState::Blocked);
        assert_eq!(beta_blocked.blocked_by, "waiting on human");

        store
            .create_task(create_req("gamma_task", "Gamma goal"))
            .unwrap();
        let (gamma_card_state, gamma_card) = store
            .open_card(open_confirm_card_req("gamma_task", "planner/p1", "Gamma"))
            .unwrap();
        assert_eq!(gamma_card_state.pending_cards().len(), 1);
        assert_eq!(gamma_card.status, CardStatus::Pending);
        assert_eq!(gamma_card.id, gamma_card_state.cards[0].id);

        let delta = store
            .create_task(create_req("delta_closed", "Closed goal"))
            .unwrap();
        let (delta_done, _) = store
            .set_state(SetStateV5Request {
                task_id: "delta_closed".to_string(),
                actor: "planner/p1".to_string(),
                state: WorkState::Done,
                expected_revision: Some(delta.board_revision.clone()),
                next: Some("closed".to_string()),
                blocked_by: None,
                msg: Some("complete".to_string()),
                op_id: None,
            })
            .unwrap();
        assert_eq!(delta_done.state, WorkState::Done);
        assert!(delta_done.state.is_terminal());

        let dup = store
            .create_task(create_req("alpha_task", "duplicate"))
            .unwrap_err();
        assert_eq!(dup.code, EXIT_CONFLICT);
        let bad_id = store
            .create_task(create_req("Bad-Task", "invalid id"))
            .unwrap_err();
        assert_eq!(bad_id.code, EXIT_INVALID);
        assert_eq!(
            store.get_task("missing_task").unwrap_err().code,
            EXIT_INVALID
        );
        assert_eq!(store.get_task("alpha_task").unwrap().task_id, "alpha_task");

        let open_names: Vec<String> = store
            .list_tasks(false)
            .unwrap()
            .into_iter()
            .map(|t| t.task_id)
            .collect();
        assert_eq!(open_names, vec!["alpha_task", "beta_task", "gamma_task"]);
        let all_names: Vec<String> = store
            .list_tasks(true)
            .unwrap()
            .into_iter()
            .map(|t| t.task_id)
            .collect();
        assert_eq!(
            all_names,
            vec!["alpha_task", "beta_task", "delta_closed", "gamma_task"]
        );

        let global = store.global_status(false, false).unwrap();
        assert_eq!(global.schema_version, 1);
        assert_eq!(global.closed_tasks, 1);
        assert_eq!(global.tasks.len(), 3);
        assert_eq!(global.root, root.to_string_lossy());
        let beta_summary = global.tasks.iter().find(|t| t.task == "beta_task").unwrap();
        assert!(
            beta_summary
                .attention_reasons
                .contains(&"blocked".to_string())
        );
        let gamma_summary = global
            .tasks
            .iter()
            .find(|t| t.task == "gamma_task")
            .unwrap();
        assert!(
            gamma_summary
                .attention_reasons
                .contains(&"pending_decision_card".to_string())
        );
        let alpha_summary = global
            .tasks
            .iter()
            .find(|t| t.task == "alpha_task")
            .unwrap();
        assert!(alpha_summary.attention_reasons.is_empty());

        let global_all = store.global_status(true, false).unwrap();
        assert_eq!(global_all.closed_tasks, 1);
        assert_eq!(global_all.tasks.len(), 4);
        let global_attention = store.global_status(false, true).unwrap();
        let attention_names: Vec<String> = global_attention
            .tasks
            .iter()
            .map(|t| t.task.clone())
            .collect();
        assert_eq!(attention_names, vec!["beta_task", "gamma_task"]);

        let beta_status = store.task_status("beta_task", Some("executor")).unwrap();
        assert_eq!(beta_status.task, "beta_task");
        assert_eq!(beta_status.state, "blocked");
        assert_eq!(beta_status.blocked, "waiting on human");
        assert_eq!(
            beta_status.board_path,
            root.join(".orbit/tasks/beta_task/state.md")
                .to_string_lossy()
                .to_string()
        );
        assert_eq!(beta_status.planner, "planner/p1");
        assert_eq!(beta_status.handoff_count, 1);
        assert_eq!(beta_status.role.as_deref(), Some("executor"));
        assert_eq!(beta_status.shared_status, "ok");
        let gamma_status = store.task_status("gamma_task", None).unwrap();
        assert!(
            gamma_status
                .readiness_warnings
                .iter()
                .any(|w| w.contains("pending decision card"))
        );

        if backend == Backend::Jsonl {
            let hot = fs::read_to_string(root.join(".orbit/tasks/beta_task/state.md")).unwrap();
            assert!(hot.starts_with("# Task: beta_task\n"));
            assert!(!hot.contains("## Closure"));
            assert!(!hot.contains("## Retained artifacts"));
            let fields = parse_task_fields(&hot);
            assert_eq!(fields.get("State").map(String::as_str), Some("blocked"));
            assert_eq!(fields.get("Goal").map(String::as_str), Some("Beta goal"));
            let v4_view = read_global_status(root, true, false).unwrap();
            assert_eq!(v4_view.closed_tasks, 1);
            assert_eq!(v4_view.tasks.len(), 4);
            assert!(v4_view.tasks.iter().any(|t| t.task == "alpha_task"));
            assert!(v4_view.tasks.iter().any(|t| t.task == "delta_closed"));
            assert!(
                fs::read_to_string(root.join("ORBIT.md"))
                    .unwrap()
                    .contains("alpha_task")
            );
        }
    });
}

#[test]
fn conformance_02_cas_stale_revision_and_op_id_replay() {
    for_each_backend("a02", |backend, _root, store| {
        let task = store
            .create_task(create_req("cas_task", "CAS task"))
            .unwrap();
        let initial_events = store
            .get_events("cas_task", &EventQuery::default())
            .unwrap();
        assert_eq!(initial_events.len(), 1);
        let initial_event_id = initial_events[0].id.clone();

        let stale = handoff_req(
            "cas_task",
            "stale write",
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
        );
        let err = store.apply_handoff(stale).unwrap_err();
        assert_eq!(err.code, EXIT_CONFLICT);
        assert_eq!(
            err.details.get("code").and_then(Value::as_str),
            Some("stale_board_revision")
        );
        assert_eq!(
            err.details.get("current_revision").and_then(Value::as_str),
            Some(task.board_revision.as_str())
        );
        let unchanged = store.get_task("cas_task").unwrap();
        assert_eq!(unchanged.board_revision, task.board_revision);
        assert_eq!(unchanged.rev_seq, 1);
        assert_eq!(
            store
                .get_events("cas_task", &EventQuery::default())
                .unwrap()
                .len(),
            1
        );

        let stale_decision = decision_req("cas_task", "stale decision", Some("deadbeefdeadbeef"));
        assert_eq!(
            store.apply_decision(stale_decision).unwrap_err().code,
            EXIT_CONFLICT
        );

        let mut req = handoff_req("cas_task", "first handoff", Some(&task.board_revision));
        req.op_id = Some("op-handoff-1".to_string());
        let (after_first, first_event) = store.apply_handoff(req.clone()).unwrap();
        assert_eq!(first_event.op_id.as_deref(), Some("op-handoff-1"));
        assert_eq!(
            first_event.parent_id.as_deref(),
            Some(initial_event_id.as_str())
        );
        assert_eq!(after_first.handoff_count, 1);
        assert_eq!(after_first.rev_seq, 2);
        assert_eq!(
            store
                .get_events("cas_task", &EventQuery::default())
                .unwrap()
                .len(),
            2
        );

        let (after_replay, replay_event) = store.apply_handoff(req).unwrap();
        assert_eq!(replay_event.id, first_event.id);
        assert_eq!(replay_event.op_id.as_deref(), Some("op-handoff-1"));
        assert_eq!(after_replay.board_revision, after_first.board_revision);
        assert_eq!(after_replay.handoff_count, 1);
        assert_eq!(after_replay.rev_seq, 2);
        let events_after = store
            .get_events("cas_task", &EventQuery::default())
            .unwrap();
        assert_eq!(events_after.len(), 2);
        assert_eq!(events_after[1].id, first_event.id);

        let mut decision = decision_req(
            "cas_task",
            "record decision",
            Some(&after_first.board_revision),
        );
        decision.op_id = Some("op-decision-1".to_string());
        let (after_decision, dec_ev) = store.apply_decision(decision.clone()).unwrap();
        assert_eq!(dec_ev.kind, EventKind::Decision);
        let (replayed_state, replayed_ev) = store.apply_decision(decision).unwrap();
        assert_eq!(replayed_ev.id, dec_ev.id);
        assert_eq!(replayed_state.board_revision, after_decision.board_revision);
        assert_eq!(
            store
                .get_events("cas_task", &EventQuery::default())
                .unwrap()
                .len(),
            3
        );

        if backend == Backend::Jsonl {
            let events_file =
                fs::read_to_string(_root.join(".orbit/tasks/cas_task/events.jsonl")).unwrap();
            assert_eq!(events_file.lines().count(), 3);
            assert!(
                events_file
                    .lines()
                    .all(|l| serde_json::from_str::<OrbitEvent>(l).is_ok())
            );
        }
    });
}

#[test]
fn conformance_03_jsonl_writer_lock_contention_exit_4() {
    let tmp = TempRoot::new("a03-lock");
    let root = tmp.path();
    let mut setup = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let task = setup
        .create_task(create_req("lock_task", "Lock contention"))
        .unwrap();
    let held = AdvisoryLock::acquire(root, ".orbit/tasks/lock_task/state.json", 1.0).unwrap();
    let mut contended = JsonlDirStorage::open(root, OpenMode::ReadWrite)
        .unwrap()
        .with_lock_timeout(0.05);
    let err = contended
        .apply_handoff(handoff_req(
            "lock_task",
            "blocked by lock",
            Some(&task.board_revision),
        ))
        .unwrap_err();
    assert_eq!(err.code, EXIT_LOCK_BUSY);
    assert!(err.message.contains("lock busy"));
    assert_eq!(
        contended
            .get_events("lock_task", &EventQuery::default())
            .unwrap()
            .len(),
        1
    );

    drop(held);
    let (state, event) = contended
        .apply_handoff(handoff_req(
            "lock_task",
            "after release",
            Some(&task.board_revision),
        ))
        .unwrap();
    assert_eq!(state.state, WorkState::Running);
    assert_eq!(event.parent_id.as_deref(), task.head_event_id.as_deref());
    assert_eq!(
        contended
            .get_events("lock_task", &EventQuery::default())
            .unwrap()
            .len(),
        2
    );
}

fn setup_readonly_fixture(store: &mut dyn Storage) -> (TaskStateV5, String, String) {
    let task = store
        .create_task(create_req("ro_task", "Read only contract"))
        .unwrap();
    let (state, event) = store
        .apply_handoff(handoff_req(
            "ro_task",
            "valid prior event",
            Some(&task.board_revision),
        ))
        .unwrap();
    let claim = store
        .acquire_claim(AcquireClaimRequest {
            task_id: "ro_task".to_string(),
            slice_id: None,
            session: "executor/e1".to_string(),
            resources: vec!["host/worker_ro/device/0".to_string()],
            job: "readonly fixture".to_string(),
            pid: None,
            host: None,
            ttl_seconds: None,
        })
        .unwrap();
    (state, event.id, claim.claim_id)
}

fn expect_all_mutations_readonly(
    store: &mut dyn Storage,
    task_id: &str,
    event_id: &str,
    claim_id: &str,
) {
    let check = |err: orbit_core::OrbitError, op: &str| {
        assert_eq!(err.code, EXIT_INVALID, "{op}: expected exit 2, got {err:?}");
        assert!(err.is_read_only(), "{op}: expected ReadOnly, got {err:?}");
    };

    let err = store
        .create_task(create_req("ro_new_task", "must fail"))
        .unwrap_err();
    check(err, "create_task");

    let err = store
        .apply_handoff(handoff_req(task_id, "must fail", None))
        .unwrap_err();
    check(err, "apply_handoff");

    let err = store
        .apply_decision(decision_req(task_id, "must fail", None))
        .unwrap_err();
    check(err, "apply_decision");

    let err = store
        .set_state(SetStateV5Request {
            task_id: task_id.to_string(),
            actor: "planner/p1".to_string(),
            state: WorkState::Running,
            expected_revision: None,
            next: None,
            blocked_by: None,
            msg: Some("must fail".to_string()),
            op_id: None,
        })
        .unwrap_err();
    check(err, "set_state");

    let err = store
        .upsert_slice(slice_create_req(task_id, "ro_slice", "RO slice", None))
        .unwrap_err();
    check(err, "upsert_slice");

    let err = store
        .open_card(open_confirm_card_req(task_id, "planner/p1", "RO card"))
        .unwrap_err();
    check(err, "open_card");

    let err = store
        .answer_card(AnswerCardRequest {
            task_id: task_id.to_string(),
            card_id: "card_missing".to_string(),
            actor: "solo/h1".to_string(),
            status: CardStatus::Answered,
            value: json!(true),
            note: None,
            op_id: None,
        })
        .unwrap_err();
    check(err, "answer_card");

    let err = store
        .rollback_event_head(task_id, "planner/p1", event_id)
        .unwrap_err();
    check(err, "rollback_event_head");

    let err = store
        .compact_events(CompactEventsRequest {
            task_id: task_id.to_string(),
            actor: "planner/p1".to_string(),
            keep_recent: 1,
            summary: "must fail".to_string(),
        })
        .unwrap_err();
    check(err, "compact_events");

    let err = store
        .acquire_claim(AcquireClaimRequest {
            task_id: task_id.to_string(),
            slice_id: None,
            session: "executor/e1".to_string(),
            resources: vec!["host/worker_ro/device/9".to_string()],
            job: "must fail".to_string(),
            pid: None,
            host: None,
            ttl_seconds: None,
        })
        .unwrap_err();
    check(err, "acquire_claim");

    let err = store
        .release_claim(ReleaseClaimRequest {
            claim_id: claim_id.to_string(),
            session: "executor/e1".to_string(),
            force: true,
        })
        .unwrap_err();
    check(err, "release_claim");

    let err = store
        .append_inbox(
            "executor",
            inbox_message("inb_ro", task_id, "executor", "must fail"),
        )
        .unwrap_err();
    check(err, "append_inbox");
}

#[test]
fn conformance_04_readonly_refuses_all_mutations_and_preserves_torn_tail() {
    // InMemory: the ReadOnly clone shares the same state and refuses every mutation.
    let mem_tmp = TempRoot::new("a04-memory");
    let mut mem_rw = InMemoryStorage::new(mem_tmp.path().to_path_buf(), OpenMode::ReadWrite);
    let (mem_state, mem_event, mem_claim) = setup_readonly_fixture(&mut mem_rw);
    let mut mem_ro = mem_rw.clone_with_mode(OpenMode::ReadOnly);
    assert_eq!(mem_ro.open_mode(), OpenMode::ReadOnly);
    assert_eq!(
        mem_ro
            .get_events("ro_task", &EventQuery::default())
            .unwrap()
            .len(),
        2
    );
    expect_all_mutations_readonly(&mut mem_ro, "ro_task", &mem_event, &mem_claim);
    assert_eq!(
        mem_rw.get_task("ro_task").unwrap().board_revision,
        mem_state.board_revision
    );
    assert_eq!(
        mem_rw
            .get_events("ro_task", &EventQuery::default())
            .unwrap()
            .len(),
        2
    );
    assert_eq!(mem_rw.list_claims().unwrap().len(), 1);

    // JsonlDir: ReadOnly leaves a simulated torn trailing events.jsonl line byte-for-byte
    // unchanged while still reading all valid prior events, and refuses every mutation.
    let jsonl_tmp = TempRoot::new("a04-jsonl");
    let root = jsonl_tmp.path();
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let (state, event_id, claim_id) = setup_readonly_fixture(&mut rw);
    let events_path = root.join(".orbit/tasks/ro_task/events.jsonl");
    let state_path = root.join(".orbit/tasks/ro_task/state.json");
    let mut raw = fs::read(&events_path).unwrap();
    let valid_len = raw.len();
    raw.extend_from_slice(b"{\"id\":\"torn_partial_without_newline\"");
    fs::write(&events_path, &raw).unwrap();
    let torn_bytes = fs::read(&events_path).unwrap();
    let torn_len = torn_bytes.len();
    let state_bytes_before = fs::read(&state_path).unwrap();

    let mut ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).unwrap();
    assert_eq!(ro.open_mode(), OpenMode::ReadOnly);
    assert_eq!(ro.root(), root);
    let events = ro.get_events("ro_task", &EventQuery::default()).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(
        fs::read(&events_path).unwrap(),
        torn_bytes,
        "ReadOnly get_events must not modify torn events.jsonl"
    );
    assert_eq!(fs::metadata(&events_path).unwrap().len() as usize, torn_len);
    assert_eq!(
        ro.get_task("ro_task").unwrap().board_revision,
        state.board_revision
    );
    assert_eq!(ro.list_tasks(true).unwrap().len(), 1);
    assert_eq!(ro.list_claims().unwrap().len(), 1);

    expect_all_mutations_readonly(&mut ro, "ro_task", &event_id, &claim_id);
    assert_eq!(
        fs::read(&events_path).unwrap(),
        torn_bytes,
        "ReadOnly mutations must leave torn events.jsonl byte-for-byte unchanged"
    );
    assert_eq!(fs::metadata(&events_path).unwrap().len() as usize, torn_len);
    assert_eq!(fs::read(&state_path).unwrap(), state_bytes_before);
    assert!(valid_len < torn_len);
}

#[test]
fn conformance_05_rw_repairs_torn_tail_and_preserves_prior_events() {
    let tmp = TempRoot::new("a05-torn");
    let root = tmp.path();
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let task = store
        .create_task(create_req("torn_task", "Torn tail recovery"))
        .unwrap();
    let (state1, ev2) = store
        .apply_handoff(handoff_req(
            "torn_task",
            "second valid event",
            Some(&task.board_revision),
        ))
        .unwrap();
    let events_path = root.join(".orbit/tasks/torn_task/events.jsonl");
    let valid_before = fs::read(&events_path).unwrap();
    let mut torn = valid_before.clone();
    torn.extend_from_slice(b"{\"id\":\"incomplete_tail\"");
    fs::write(&events_path, &torn).unwrap();
    assert!(fs::read(&events_path).unwrap().len() > valid_before.len());

    let (state2, ev3) = store
        .apply_decision(decision_req(
            "torn_task",
            "after torn repair",
            Some(&state1.board_revision),
        ))
        .unwrap();
    assert_eq!(state2.state, WorkState::Running);
    assert_eq!(ev3.parent_id.as_deref(), Some(ev2.id.as_str()));
    let repaired = fs::read_to_string(&events_path).unwrap();
    assert!(!repaired.contains("incomplete_tail"));
    assert!(repaired.ends_with('\n'));
    let parsed: Vec<OrbitEvent> = repaired
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid repaired JSONL line"))
        .collect();
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0].id, task.head_event_id.clone().unwrap());
    assert_eq!(parsed[1].id, ev2.id);
    assert_eq!(parsed[2].id, ev3.id);
    let prefix_len = valid_before.len();
    assert_eq!(&repaired.as_bytes()[..prefix_len], valid_before.as_slice());
    assert_eq!(
        store
            .get_events("torn_task", &EventQuery::default())
            .unwrap()
            .len(),
        3
    );

    // Malformed trailing line with newline is also repaired without losing prior events.
    let task2 = store
        .create_task(create_req("corrupt_task", "Corrupt tail recovery"))
        .unwrap();
    let (_state3, ev_b) = store
        .apply_handoff(handoff_req(
            "corrupt_task",
            "second valid event",
            Some(&task2.board_revision),
        ))
        .unwrap();
    let events_path2 = root.join(".orbit/tasks/corrupt_task/events.jsonl");
    let mut raw = fs::read(&events_path2).unwrap();
    raw.extend_from_slice(b"this is not valid json\n");
    fs::write(&events_path2, &raw).unwrap();
    let (_state4, ev_c) = store
        .apply_decision(decision_req("corrupt_task", "after corrupt", None))
        .unwrap();
    assert_eq!(ev_c.parent_id.as_deref(), Some(ev_b.id.as_str()));
    let repaired2 = fs::read_to_string(&events_path2).unwrap();
    assert!(!repaired2.contains("this is not valid json"));
    assert_eq!(repaired2.lines().count(), 3);
    assert!(
        repaired2
            .lines()
            .all(|line| serde_json::from_str::<OrbitEvent>(line).is_ok())
    );
}

#[test]
fn conformance_06_event_tree_branch_rollback_and_lossless_compaction() {
    for_each_backend("a06", |backend, root, store| {
        let task = store
            .create_task(create_req("tree_task", "Event tree task"))
            .unwrap();
        let ev1 = store
            .get_events("tree_task", &EventQuery::default())
            .unwrap()[0]
            .clone();
        assert_eq!(ev1.id, task.head_event_id.clone().unwrap());
        assert!(ev1.parent_id.is_none());

        let (state_after_ev2, ev2) = store
            .apply_handoff(handoff_req(
                "tree_task",
                "second",
                Some(&task.board_revision),
            ))
            .unwrap();
        assert_eq!(ev2.parent_id.as_deref(), Some(ev1.id.as_str()));

        let (state_after_ev3, ev3) = store
            .apply_decision(decision_req(
                "tree_task",
                "third",
                Some(&state_after_ev2.board_revision),
            ))
            .unwrap();
        assert_eq!(ev3.parent_id.as_deref(), Some(ev2.id.as_str()));

        let (state_after_ev4, ev4) = store
            .apply_handoff(handoff_req(
                "tree_task",
                "fourth",
                Some(&state_after_ev3.board_revision),
            ))
            .unwrap();
        assert_eq!(ev4.parent_id.as_deref(), Some(ev3.id.as_str()));
        assert_eq!(
            state_after_ev4.head_event_id.as_deref(),
            Some(ev4.id.as_str())
        );

        let all = store
            .get_events("tree_task", &EventQuery::default())
            .unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(
            all.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
            vec![
                ev1.id.clone(),
                ev2.id.clone(),
                ev3.id.clone(),
                ev4.id.clone()
            ]
        );
        assert_eq!(
            all.iter().map(|e| e.parent_id.clone()).collect::<Vec<_>>(),
            vec![
                None,
                Some(ev1.id.clone()),
                Some(ev2.id.clone()),
                Some(ev3.id.clone())
            ]
        );

        let head_chain = store
            .get_events(
                "tree_task",
                &EventQuery {
                    branch_head: Some(ev4.id.clone()),
                    limit: None,
                },
            )
            .unwrap();
        assert_eq!(
            head_chain.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
            vec![
                ev1.id.clone(),
                ev2.id.clone(),
                ev3.id.clone(),
                ev4.id.clone()
            ]
        );
        let old_chain = store
            .get_events(
                "tree_task",
                &EventQuery {
                    branch_head: Some(ev2.id.clone()),
                    limit: None,
                },
            )
            .unwrap();
        assert_eq!(
            old_chain.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
            vec![ev1.id.clone(), ev2.id.clone()]
        );
        let limited = store
            .get_events(
                "tree_task",
                &EventQuery {
                    branch_head: None,
                    limit: Some(2),
                },
            )
            .unwrap();
        assert_eq!(
            limited.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
            vec![ev3.id.clone(), ev4.id.clone()]
        );
        let limited_chain = store
            .get_events(
                "tree_task",
                &EventQuery {
                    branch_head: Some(ev4.id.clone()),
                    limit: Some(2),
                },
            )
            .unwrap();
        assert_eq!(
            limited_chain
                .iter()
                .map(|e| e.id.clone())
                .collect::<Vec<_>>(),
            vec![ev3.id.clone(), ev4.id.clone()]
        );

        let rolled = store
            .rollback_event_head("tree_task", "planner/p1", &ev2.id)
            .unwrap();
        assert_eq!(rolled.head_event_id.as_deref(), Some(ev2.id.as_str()));
        assert_eq!(rolled.state, state_after_ev2.state);
        assert_eq!(
            store
                .get_events("tree_task", &EventQuery::default())
                .unwrap()
                .len(),
            4,
            "rollback must keep historical events"
        );
        assert_eq!(
            store
                .rollback_event_head("tree_task", "planner/p1", "ev_missing")
                .unwrap_err()
                .code,
            EXIT_INVALID
        );

        let (branched, ev5) = store
            .apply_handoff(handoff_req(
                "tree_task",
                "branch fork after rollback",
                Some(&rolled.board_revision),
            ))
            .unwrap();
        assert_eq!(ev5.parent_id.as_deref(), Some(ev2.id.as_str()));
        assert_eq!(branched.head_event_id.as_deref(), Some(ev5.id.as_str()));
        let all_after_branch = store
            .get_events("tree_task", &EventQuery::default())
            .unwrap();
        assert_eq!(all_after_branch.len(), 5);
        assert!(all_after_branch.iter().any(|e| e.id == ev3.id));
        assert!(all_after_branch.iter().any(|e| e.id == ev4.id));
        let branch_chain = store
            .get_events(
                "tree_task",
                &EventQuery {
                    branch_head: Some(ev5.id.clone()),
                    limit: None,
                },
            )
            .unwrap();
        assert_eq!(
            branch_chain
                .iter()
                .map(|e| e.id.clone())
                .collect::<Vec<_>>(),
            vec![ev1.id.clone(), ev2.id.clone(), ev5.id.clone()]
        );

        let (compacted, comp_ev) = store
            .compact_events(CompactEventsRequest {
                task_id: "tree_task".to_string(),
                actor: "planner/p1".to_string(),
                keep_recent: 2,
                summary: "Compacted tree history".to_string(),
            })
            .unwrap();
        assert_eq!(comp_ev.kind, EventKind::CompactionSummary);
        assert_eq!(comp_ev.parent_id.as_deref(), Some(ev5.id.as_str()));
        assert_eq!(
            comp_ev.payload.get("msg").and_then(Value::as_str),
            Some("Compacted tree history")
        );
        assert_eq!(
            comp_ev.payload.get("summary").and_then(Value::as_str),
            Some("Compacted tree history")
        );
        assert_eq!(
            comp_ev
                .payload
                .get("archived_events")
                .and_then(Value::as_u64),
            Some(3)
        );
        assert_eq!(
            comp_ev.payload.get("keep_recent").and_then(Value::as_u64),
            Some(2)
        );
        assert_eq!(
            compacted.head_event_id.as_deref(),
            Some(comp_ev.id.as_str())
        );
        let all_compacted = store
            .get_events("tree_task", &EventQuery::default())
            .unwrap();
        assert_eq!(all_compacted.len(), 6);
        for prior_id in [&ev1.id, &ev2.id, &ev3.id, &ev4.id, &ev5.id] {
            assert!(all_compacted.iter().any(|e| &e.id == prior_id));
        }
        let compacted_chain = store
            .get_events(
                "tree_task",
                &EventQuery {
                    branch_head: Some(comp_ev.id.clone()),
                    limit: None,
                },
            )
            .unwrap();
        assert_eq!(
            compacted_chain
                .iter()
                .map(|e| e.id.clone())
                .collect::<Vec<_>>(),
            vec![
                ev1.id.clone(),
                ev2.id.clone(),
                ev5.id.clone(),
                comp_ev.id.clone()
            ]
        );
        if backend == Backend::Jsonl {
            let file =
                fs::read_to_string(root.join(".orbit/tasks/tree_task/events.jsonl")).unwrap();
            assert_eq!(file.lines().count(), 6);
            assert!(
                file.lines()
                    .all(|l| serde_json::from_str::<OrbitEvent>(l).is_ok())
            );
        }
    });
}

#[test]
fn conformance_07_parallel_slices_attempt_authority_and_dag() {
    for_each_backend("a07", |backend, root, store| {
        let _task = store
            .create_task(create_req("slices_task", "Parallel slices"))
            .unwrap();
        let (_, s1) = store
            .upsert_slice(slice_create_req(
                "slices_task",
                "s1_alpha",
                "Alpha",
                Some("executor/e1"),
            ))
            .unwrap();
        assert_eq!(s1.attempt_id, 1);
        assert_eq!(s1.owner.as_deref(), Some("executor/e1"));
        let (_, s2) = store
            .upsert_slice(slice_create_req(
                "slices_task",
                "s2_beta",
                "Beta",
                Some("executor/e2"),
            ))
            .unwrap();
        assert_eq!(s2.attempt_id, 1);

        // Disjoint slice updates succeed without a task-wide CAS collision.
        let (state_s1, s1_running) = store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "s1_alpha".to_string(),
                title: None,
                actor: "executor/e1".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Running),
                outcome: None,
                depends_on: None,
                claim_refs: None,
                msg: Some("s1 started".to_string()),
                op_id: None,
            })
            .unwrap();
        assert_eq!(s1_running.attempt_id, 1);
        assert_eq!(s1_running.state, WorkState::Running);
        let (_state_s2, _s2_running) = store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "s2_beta".to_string(),
                title: None,
                actor: "executor/e2".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Running),
                outcome: None,
                depends_on: None,
                claim_refs: None,
                msg: Some("s2 started".to_string()),
                op_id: None,
            })
            .unwrap();
        assert_ne!(
            store.get_task("slices_task").unwrap().board_revision,
            state_s1.board_revision
        );
        let current = store.get_task("slices_task").unwrap();
        assert_eq!(
            current
                .slices
                .iter()
                .find(|s| s.slice_id == "s1_alpha")
                .unwrap()
                .state,
            WorkState::Running
        );
        assert_eq!(
            current
                .slices
                .iter()
                .find(|s| s.slice_id == "s2_beta")
                .unwrap()
                .state,
            WorkState::Running
        );

        // Bump attempt on reassignment, then reject stale attempt with exit 3.
        let (_, s1_v2) = store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "s1_alpha".to_string(),
                title: None,
                actor: "planner/p1".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: Some(Some("executor/e3".to_string())),
                write_scope: None,
                bump_attempt: true,
                state: Some(WorkState::Done),
                outcome: Some(Some(SliceOutcome::Succeeded)),
                depends_on: None,
                claim_refs: None,
                msg: Some("reassigned and completed".to_string()),
                op_id: None,
            })
            .unwrap();
        assert_eq!(s1_v2.attempt_id, 2);
        assert_eq!(s1_v2.owner.as_deref(), Some("executor/e3"));
        assert_eq!(s1_v2.outcome, Some(SliceOutcome::Succeeded));
        let stale_err = store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "s1_alpha".to_string(),
                title: None,
                actor: "executor/e1".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Running),
                outcome: None,
                depends_on: None,
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap_err();
        assert_eq!(stale_err.code, EXIT_CONFLICT);
        assert_eq!(
            stale_err.details.get("code").and_then(Value::as_str),
            Some("stale_slice_attempt")
        );
        let after_stale = store.get_task("slices_task").unwrap();
        let s1_after = after_stale
            .slices
            .iter()
            .find(|s| s.slice_id == "s1_alpha")
            .unwrap();
        assert_eq!(s1_after.attempt_id, 2);
        assert_eq!(s1_after.state, WorkState::Done);
        assert_eq!(s1_after.owner.as_deref(), Some("executor/e3"));

        let missing_attempt_err = store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "s_new_rejected".to_string(),
                title: None,
                actor: "planner/p1".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Ready),
                outcome: None,
                depends_on: None,
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap_err();
        assert_eq!(missing_attempt_err.code, EXIT_CONFLICT);

        // blocks edges gate readiness; discovered_from edges do not.
        store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "s3_gamma".to_string(),
                title: Some("Gamma".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Ready),
                outcome: None,
                depends_on: Some(vec![DepEdge {
                    target_id: "s2_beta".to_string(),
                    kind: DepKind::Blocks,
                }]),
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "s4_delta".to_string(),
                title: Some("Delta".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Ready),
                outcome: None,
                depends_on: Some(vec![DepEdge {
                    target_id: "s2_beta".to_string(),
                    kind: DepKind::DiscoveredFrom,
                }]),
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "s5_epsilon".to_string(),
                title: Some("Epsilon".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Ready),
                outcome: None,
                depends_on: Some(vec![DepEdge {
                    target_id: "s1_alpha".to_string(),
                    kind: DepKind::Blocks,
                }]),
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        let ready = store.ready_slices("slices_task").unwrap();
        let ready_ids: Vec<String> = ready
            .iter()
            .filter_map(|item| item.slice_id.clone())
            .collect();
        assert!(ready_ids.contains(&"s4_delta".to_string()));
        assert!(ready_ids.contains(&"s5_epsilon".to_string()));
        assert!(!ready_ids.contains(&"s3_gamma".to_string()));
        assert!(!ready_ids.contains(&"s2_beta".to_string()));

        // Slice DAG cycle rejected cleanly without corrupting state.
        store
            .upsert_slice(slice_create_req("slices_task", "cyc_a", "Cycle A", None))
            .unwrap();
        store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "cyc_b".to_string(),
                title: Some("Cycle B".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Ready),
                outcome: None,
                depends_on: Some(vec![DepEdge {
                    target_id: "cyc_a".to_string(),
                    kind: DepKind::Blocks,
                }]),
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        let cycle_err = store
            .upsert_slice(UpsertSliceRequest {
                task_id: "slices_task".to_string(),
                slice_id: "cyc_a".to_string(),
                title: None,
                actor: "planner/p1".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: None,
                write_scope: None,
                bump_attempt: false,
                state: None,
                outcome: None,
                depends_on: Some(vec![DepEdge {
                    target_id: "cyc_b".to_string(),
                    kind: DepKind::Blocks,
                }]),
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap_err();
        assert_eq!(cycle_err.code, EXIT_INVALID);
        assert!(cycle_err.message.contains("dependency cycle"));
        let after_cycle = store.get_task("slices_task").unwrap();
        let cyc_a = after_cycle
            .slices
            .iter()
            .find(|s| s.slice_id == "cyc_a")
            .unwrap();
        assert!(cyc_a.depends_on.is_empty());
        assert!(after_cycle.slices.iter().any(|s| s.slice_id == "cyc_b"));

        // Task-level DAG readiness + cycle rejection.
        let done_task = store
            .create_task(create_req("dep_done_task", "Done dependency"))
            .unwrap();
        store
            .set_state(SetStateV5Request {
                task_id: "dep_done_task".to_string(),
                actor: "planner/p1".to_string(),
                state: WorkState::Done,
                expected_revision: Some(done_task.board_revision.clone()),
                next: None,
                blocked_by: None,
                msg: Some("done".to_string()),
                op_id: None,
            })
            .unwrap();
        store
            .create_task(create_req("task_blocker", "Blocker"))
            .unwrap();
        let mut blocked_req = create_req("task_blocked", "Blocked task");
        blocked_req.depends_on = vec![DepEdge {
            target_id: "task_blocker".to_string(),
            kind: DepKind::Blocks,
        }];
        store.create_task(blocked_req).unwrap();
        let mut discovered_req = create_req("task_discovered", "Discovered task");
        discovered_req.depends_on = vec![DepEdge {
            target_id: "task_blocker".to_string(),
            kind: DepKind::DiscoveredFrom,
        }];
        store.create_task(discovered_req).unwrap();
        let mut after_done_req = create_req("task_after_done", "After done task");
        after_done_req.depends_on = vec![DepEdge {
            target_id: "dep_done_task".to_string(),
            kind: DepKind::Blocks,
        }];
        store.create_task(after_done_req).unwrap();
        let ready_tasks = store.ready_tasks().unwrap();
        let ready_task_ids: Vec<String> = ready_tasks.into_iter().map(|r| r.id).collect();
        assert!(ready_task_ids.contains(&"task_discovered".to_string()));
        assert!(ready_task_ids.contains(&"task_after_done".to_string()));
        assert!(!ready_task_ids.contains(&"task_blocked".to_string()));
        assert!(!ready_task_ids.contains(&"dep_done_task".to_string()));

        let mut cyc_a_req = create_req("task_cycle_a", "Task cycle A");
        cyc_a_req.depends_on = vec![DepEdge {
            target_id: "task_cycle_b".to_string(),
            kind: DepKind::Blocks,
        }];
        store.create_task(cyc_a_req).unwrap();
        let mut cyc_b_req = create_req("task_cycle_b", "Task cycle B");
        cyc_b_req.depends_on = vec![DepEdge {
            target_id: "task_cycle_a".to_string(),
            kind: DepKind::Blocks,
        }];
        let task_cycle_err = store.create_task(cyc_b_req).unwrap_err();
        assert_eq!(task_cycle_err.code, EXIT_INVALID);
        assert!(task_cycle_err.message.contains("dependency cycle"));
        assert!(store.get_task("task_cycle_b").is_err());

        if backend == Backend::Jsonl {
            // Two independent JsonlDir handles update disjoint slices concurrently.
            let ctmp = TempRoot::new("a07-jsonl-concurrent");
            let mut setup = JsonlDirStorage::open(ctmp.path(), OpenMode::ReadWrite).unwrap();
            setup
                .create_task(create_req("concurrent_task", "Concurrent slices"))
                .unwrap();
            setup
                .upsert_slice(slice_create_req(
                    "concurrent_task",
                    "c1_slice",
                    "C1",
                    Some("executor/e1"),
                ))
                .unwrap();
            setup
                .upsert_slice(slice_create_req(
                    "concurrent_task",
                    "c2_slice",
                    "C2",
                    Some("executor/e2"),
                ))
                .unwrap();
            let root_path = ctmp.path().to_path_buf();
            let handles: Vec<_> = ["c1_slice", "c2_slice"]
                .into_iter()
                .enumerate()
                .map(|(idx, slice_id)| {
                    let root_path = root_path.clone();
                    std::thread::spawn(move || {
                        let mut s = JsonlDirStorage::open(&root_path, OpenMode::ReadWrite).unwrap();
                        s.upsert_slice(UpsertSliceRequest {
                            task_id: "concurrent_task".to_string(),
                            slice_id: slice_id.to_string(),
                            title: None,
                            actor: format!("executor/e{}", idx + 1),
                            expected_attempt_id: Some(1),
                            assign_owner: None,
                            write_scope: None,
                            bump_attempt: false,
                            state: Some(WorkState::Running),
                            outcome: None,
                            depends_on: None,
                            claim_refs: None,
                            msg: Some(format!("{slice_id} concurrent update")),
                            op_id: None,
                        })
                        .unwrap();
                    })
                })
                .collect();
            for handle in handles {
                handle.join().expect("concurrent slice writer");
            }
            let reader = JsonlDirStorage::open(&root_path, OpenMode::ReadOnly).unwrap();
            let final_state = reader.get_task("concurrent_task").unwrap();
            for slice_id in ["c1_slice", "c2_slice"] {
                let slice = final_state
                    .slices
                    .iter()
                    .find(|s| s.slice_id == slice_id)
                    .unwrap();
                assert_eq!(slice.state, WorkState::Running);
                assert_eq!(slice.attempt_id, 1);
            }
            assert_eq!(
                reader
                    .get_events("concurrent_task", &EventQuery::default())
                    .unwrap()
                    .len(),
                5
            );
            let _ = root;
        }
    });
}

#[test]
fn conformance_08_four_primitive_decision_cards_lifecycle() {
    for_each_backend("a08", |backend, root, store| {
        let _task = store
            .create_task(create_req("cards_task", "Decision cards"))
            .unwrap();

        // Invalid select recommendation is rejected without opening a card.
        let invalid_select = OpenCardRequest {
            task_id: "cards_task".to_string(),
            actor: "planner/p1".to_string(),
            slice_id: Some("s1".to_string()),
            title: "Bad select".to_string(),
            prompt: "Pick".to_string(),
            context_refs: Vec::new(),
            kind: DecisionCardKind::Select {
                options: vec![CardOption {
                    id: "uuid".to_string(),
                    label: "UUID".to_string(),
                    description: None,
                }],
                recommended: Some("missing".to_string()),
                multi: false,
            },
            timeout_at: None,
            op_id: None,
        };
        let invalid_err = store.open_card(invalid_select).unwrap_err();
        assert_eq!(invalid_err.code, EXIT_INVALID);
        assert_eq!(store.get_task("cards_task").unwrap().cards.len(), 0);

        // 1. Select (with recommended) -> answered.
        let (state1, select_card) = store
            .open_card(OpenCardRequest {
                task_id: "cards_task".to_string(),
                actor: "planner/p1".to_string(),
                slice_id: Some("s1".to_string()),
                title: "Storage choice".to_string(),
                prompt: "Choose storage".to_string(),
                context_refs: vec!["src/v5/schema.rs:L42".to_string()],
                kind: DecisionCardKind::Select {
                    options: vec![
                        CardOption {
                            id: "uuid".to_string(),
                            label: "UUID".to_string(),
                            description: Some("string id".to_string()),
                        },
                        CardOption {
                            id: "int64".to_string(),
                            label: "int64".to_string(),
                            description: None,
                        },
                    ],
                    recommended: Some("uuid".to_string()),
                    multi: false,
                },
                timeout_at: None,
                op_id: None,
            })
            .unwrap();
        assert_eq!(select_card.id, state1.cards[0].id);
        assert_eq!(select_card.status, CardStatus::Pending);
        assert_eq!(select_card.kind.kind_name(), "select");
        assert_eq!(
            select_card.kind,
            DecisionCardKind::Select {
                options: vec![
                    CardOption {
                        id: "uuid".to_string(),
                        label: "UUID".to_string(),
                        description: Some("string id".to_string()),
                    },
                    CardOption {
                        id: "int64".to_string(),
                        label: "int64".to_string(),
                        description: None,
                    },
                ],
                recommended: Some("uuid".to_string()),
                multi: false,
            }
        );
        let (answered_state, select_answered) = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: select_card.id.clone(),
                actor: "solo/h1".to_string(),
                status: CardStatus::Answered,
                value: json!("uuid"),
                note: Some("matches plan".to_string()),
                op_id: None,
            })
            .unwrap();
        assert_eq!(select_answered.status, CardStatus::Answered);
        assert_eq!(answered_state.pending_cards().len(), 0);
        let response = select_answered.response.as_ref().unwrap();
        assert_eq!(response.answered_by, "solo/h1");
        assert_eq!(response.value, json!("uuid"));
        assert_eq!(response.note.as_deref(), Some("matches plan"));

        // 2. Confirm -> reject wrong type, then answer bool.
        let (_, confirm_card) = store
            .open_card(open_confirm_card_req(
                "cards_task",
                "planner/p1",
                "Confirm deploy",
            ))
            .unwrap();
        let wrong_type = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: confirm_card.id.clone(),
                actor: "solo/h1".to_string(),
                status: CardStatus::Answered,
                value: json!("yes"),
                note: None,
                op_id: None,
            })
            .unwrap_err();
        assert_eq!(wrong_type.code, EXIT_INVALID);
        let (_, confirm_answered) = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: confirm_card.id.clone(),
                actor: "solo/h1".to_string(),
                status: CardStatus::Answered,
                value: json!(true),
                note: None,
                op_id: None,
            })
            .unwrap();
        assert_eq!(confirm_answered.status, CardStatus::Answered);
        assert_eq!(
            confirm_answered.response.as_ref().unwrap().value,
            json!(true)
        );

        // 3. Input -> reject over max_len, then answer string.
        let (_, input_card) = store
            .open_card(OpenCardRequest {
                task_id: "cards_task".to_string(),
                actor: "planner/p1".to_string(),
                slice_id: None,
                title: "Release name".to_string(),
                prompt: "Name it".to_string(),
                context_refs: Vec::new(),
                kind: DecisionCardKind::Input {
                    placeholder: Some("short name".to_string()),
                    default: Some("v1".to_string()),
                    max_len: Some(5),
                },
                timeout_at: None,
                op_id: None,
            })
            .unwrap();
        let too_long = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: input_card.id.clone(),
                actor: "solo/h1".to_string(),
                status: CardStatus::Answered,
                value: json!("toolong"),
                note: None,
                op_id: None,
            })
            .unwrap_err();
        assert_eq!(too_long.code, EXIT_INVALID);
        let (_, input_answered) = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: input_card.id.clone(),
                actor: "solo/h1".to_string(),
                status: CardStatus::Answered,
                value: json!("ok"),
                note: None,
                op_id: None,
            })
            .unwrap();
        assert_eq!(input_answered.status, CardStatus::Answered);
        assert_eq!(input_answered.response.as_ref().unwrap().value, json!("ok"));

        // 4. Editor -> answer multiline text.
        let (_, editor_card) = store
            .open_card(OpenCardRequest {
                task_id: "cards_task".to_string(),
                actor: "planner/p1".to_string(),
                slice_id: None,
                title: "Commit message".to_string(),
                prompt: "Edit message".to_string(),
                context_refs: Vec::new(),
                kind: DecisionCardKind::Editor {
                    initial_text: "feat: initial".to_string(),
                    language_hint: Some("markdown".to_string()),
                },
                timeout_at: None,
                op_id: None,
            })
            .unwrap();
        let (_, editor_answered) = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: editor_card.id.clone(),
                actor: "solo/h1".to_string(),
                status: CardStatus::Answered,
                value: json!("feat: final\n\nbody line"),
                note: None,
                op_id: None,
            })
            .unwrap();
        assert_eq!(editor_answered.status, CardStatus::Answered);
        assert_eq!(
            editor_answered.response.as_ref().unwrap().value,
            json!("feat: final\n\nbody line")
        );

        // Dismiss and expire (timeout) lifecycles.
        let (_, dismiss_card) = store
            .open_card(open_confirm_card_req(
                "cards_task",
                "planner/p1",
                "Dismiss me",
            ))
            .unwrap();
        let (_, dismissed) = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: dismiss_card.id.clone(),
                actor: "solo/h1".to_string(),
                status: CardStatus::Dismissed,
                value: Value::Null,
                note: Some("not needed".to_string()),
                op_id: None,
            })
            .unwrap();
        assert_eq!(dismissed.status, CardStatus::Dismissed);
        assert_eq!(
            dismissed.response.as_ref().unwrap().note.as_deref(),
            Some("not needed")
        );

        let (_, expire_card) = store
            .open_card(OpenCardRequest {
                task_id: "cards_task".to_string(),
                actor: "planner/p1".to_string(),
                slice_id: None,
                title: "Timed out card".to_string(),
                prompt: "Will expire".to_string(),
                context_refs: Vec::new(),
                kind: DecisionCardKind::Input {
                    placeholder: None,
                    default: None,
                    max_len: None,
                },
                timeout_at: Some("2020-01-01T00:00:00Z".to_string()),
                op_id: None,
            })
            .unwrap();
        let (_, expired) = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: expire_card.id.clone(),
                actor: "solo/timeout".to_string(),
                status: CardStatus::Expired,
                value: Value::Null,
                note: Some("timeout_at reached".to_string()),
                op_id: None,
            })
            .unwrap();
        assert_eq!(expired.status, CardStatus::Expired);
        assert_eq!(expired.timeout_at.as_deref(), Some("2020-01-01T00:00:00Z"));

        let duplicate_answer = store
            .answer_card(AnswerCardRequest {
                task_id: "cards_task".to_string(),
                card_id: select_card.id.clone(),
                actor: "solo/h1".to_string(),
                status: CardStatus::Answered,
                value: json!("uuid"),
                note: None,
                op_id: None,
            })
            .unwrap_err();
        assert_eq!(duplicate_answer.code, EXIT_CONFLICT);

        let task = store.get_task("cards_task").unwrap();
        assert_eq!(task.cards.len(), 6);
        assert!(task.pending_cards().is_empty());
        let card_ids: Vec<&str> = task.cards.iter().map(|c| c.id.as_str()).collect();
        let events = store
            .get_events("cards_task", &EventQuery::default())
            .unwrap();
        let opened: Vec<&OrbitEvent> = events
            .iter()
            .filter(|e| e.kind == EventKind::CardOpened)
            .collect();
        let answered: Vec<&OrbitEvent> = events
            .iter()
            .filter(|e| e.kind == EventKind::CardAnswered)
            .collect();
        assert_eq!(opened.len(), 6);
        assert_eq!(answered.len(), 6);
        for card_id in &card_ids {
            assert!(
                opened.iter().any(|e| {
                    e.payload.get("card_id").and_then(Value::as_str) == Some(*card_id)
                })
            );
            assert!(
                answered.iter().any(|e| {
                    e.payload.get("card_id").and_then(Value::as_str) == Some(*card_id)
                })
            );
        }
        let statuses: Vec<CardStatus> = task.cards.iter().map(|c| c.status).collect();
        assert_eq!(
            statuses,
            vec![
                CardStatus::Answered,
                CardStatus::Answered,
                CardStatus::Answered,
                CardStatus::Answered,
                CardStatus::Dismissed,
                CardStatus::Expired
            ]
        );
        if backend == Backend::Jsonl {
            let state_text =
                fs::read_to_string(root.join(".orbit/tasks/cards_task/state.md")).unwrap();
            assert!(state_text.contains("# Task: cards_task"));
            assert!(!state_text.contains("## Pending decisions"));
        }
    });
}

#[test]
fn conformance_09_claims_liveness_and_inbox() {
    assert_eq!(
        evaluate_pid_liveness(None, None),
        LivenessState::Unverifiable
    );
    assert_eq!(evaluate_pid_liveness(Some(0), None), LivenessState::Exited);
    #[cfg(unix)]
    {
        assert_eq!(
            evaluate_pid_liveness(Some(std::process::id()), None),
            LivenessState::Live
        );
        let local_host = orbit_core::v5::local_hostname();
        assert!(
            local_host.is_some(),
            "local_hostname() must resolve on Unix hosts"
        );
        assert_eq!(
            evaluate_pid_liveness(Some(std::process::id()), local_host.as_deref()),
            LivenessState::Live
        );
        assert_eq!(
            evaluate_pid_liveness(Some(u32::MAX), None),
            LivenessState::Exited
        );
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn short-lived child");
        let exited_pid = child.id();
        let _ = child.wait();
        assert_eq!(
            evaluate_pid_liveness(Some(exited_pid), None),
            LivenessState::Exited
        );
    }
    #[cfg(windows)]
    {
        assert_eq!(
            evaluate_pid_liveness(Some(std::process::id()), None),
            LivenessState::Live
        );
        let local_host = orbit_core::v5::local_hostname();
        assert!(
            local_host.is_some(),
            "local_hostname() must resolve on Windows hosts"
        );
        assert_eq!(
            evaluate_pid_liveness(Some(std::process::id()), local_host.as_deref()),
            LivenessState::Live
        );
        assert_eq!(
            evaluate_pid_liveness(Some(u32::MAX), None),
            LivenessState::Exited
        );
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
            .expect("spawn short-lived child");
        let exited_pid = child.id();
        let _ = child.wait();
        assert_eq!(
            evaluate_pid_liveness(Some(exited_pid), None),
            LivenessState::Exited
        );
    }
    assert_eq!(
        evaluate_pid_liveness(
            Some(std::process::id()),
            Some("remote-unverifiable.invalid")
        ),
        LivenessState::Unverifiable
    );

    for_each_backend("a09", |backend, root, store| {
        let _task = store
            .create_task(create_req("claim_task", "Claims task"))
            .unwrap();
        let live_expected = evaluate_pid_liveness(Some(std::process::id()), None);
        let live_claim = store
            .acquire_claim(AcquireClaimRequest {
                task_id: "claim_task".to_string(),
                slice_id: Some("slice_a".to_string()),
                session: "executor/e1".to_string(),
                resources: vec![
                    "host/worker_a/device/0".to_string(),
                    "host/worker_a/device/1".to_string(),
                ],
                job: "train job".to_string(),
                pid: Some(std::process::id()),
                host: None,
                ttl_seconds: Some(3600),
            })
            .unwrap();
        assert_eq!(live_claim.claim_id.len(), 32);
        assert_eq!(live_claim.liveness, live_expected);
        #[cfg(target_os = "linux")]
        assert_eq!(live_claim.liveness, LivenessState::Live);
        assert!(evaluate_claim_liveness(&live_claim).1.is_empty());

        let overlap = store
            .acquire_claim(AcquireClaimRequest {
                task_id: "claim_task".to_string(),
                slice_id: None,
                session: "executor/e2".to_string(),
                resources: vec!["host/worker_a/device/0/gpu".to_string()],
                job: "overlap child".to_string(),
                pid: None,
                host: None,
                ttl_seconds: None,
            })
            .unwrap_err();
        assert_eq!(overlap.code, EXIT_CONFLICT);
        assert_eq!(
            overlap.details.get("code").and_then(Value::as_str),
            Some("resource_conflict")
        );
        let prefix_overlap = store
            .acquire_claim(AcquireClaimRequest {
                task_id: "claim_task".to_string(),
                slice_id: None,
                session: "executor/e2".to_string(),
                resources: vec!["host/worker_a".to_string()],
                job: "overlap parent".to_string(),
                pid: None,
                host: None,
                ttl_seconds: None,
            })
            .unwrap_err();
        assert_eq!(prefix_overlap.code, EXIT_CONFLICT);
        assert_eq!(store.list_claims().unwrap().len(), 1);

        let exited_claim = store
            .acquire_claim(AcquireClaimRequest {
                task_id: "claim_task".to_string(),
                slice_id: None,
                session: "executor/e2".to_string(),
                resources: vec!["host/worker_b/device/2".to_string()],
                job: "exited job".to_string(),
                pid: Some(0),
                host: None,
                ttl_seconds: None,
            })
            .unwrap();
        assert_eq!(exited_claim.liveness, LivenessState::Exited);
        assert!(
            evaluate_claim_liveness(&exited_claim)
                .1
                .iter()
                .any(|h| h.contains("pid=0 not alive"))
        );
        let unverifiable_claim = store
            .acquire_claim(AcquireClaimRequest {
                task_id: "claim_task".to_string(),
                slice_id: None,
                session: "executor/e3".to_string(),
                resources: vec!["host/worker_c/device/3".to_string()],
                job: "remote job".to_string(),
                pid: Some(std::process::id()),
                host: Some("remote-unverifiable.invalid".to_string()),
                ttl_seconds: None,
            })
            .unwrap();
        assert_eq!(unverifiable_claim.liveness, LivenessState::Unverifiable);
        assert_eq!(store.list_claims().unwrap().len(), 3);

        let wrong_owner = store
            .release_claim(ReleaseClaimRequest {
                claim_id: live_claim.claim_id.clone(),
                session: "executor/e2".to_string(),
                force: false,
            })
            .unwrap_err();
        assert_eq!(wrong_owner.code, EXIT_CONFLICT);
        assert_eq!(store.list_claims().unwrap().len(), 3);
        let released = store
            .release_claim(ReleaseClaimRequest {
                claim_id: live_claim.claim_id.clone(),
                session: "executor/e1".to_string(),
                force: false,
            })
            .unwrap();
        assert_eq!(released.claim_id, live_claim.claim_id);
        let remaining = store.list_claims().unwrap();
        assert_eq!(remaining.len(), 2);
        assert!(!remaining.iter().any(|c| c.claim_id == live_claim.claim_id));
        assert_eq!(
            store
                .release_claim(ReleaseClaimRequest {
                    claim_id: "missing1".to_string(),
                    session: "executor/e1".to_string(),
                    force: true,
                })
                .unwrap_err()
                .code,
            EXIT_INVALID
        );

        let msg1 = inbox_message("inb_1", "claim_task", "executor", "first message");
        let msg2 = inbox_message("inb_2", "claim_task", "executor", "second message");
        let msg3 = inbox_message("inb_3", "claim_task", "planner", "planner message");
        store.append_inbox("executor", msg1.clone()).unwrap();
        store.append_inbox("executor", msg2.clone()).unwrap();
        store.append_inbox("planner", msg3.clone()).unwrap();
        let exec_inbox = store.read_inbox("executor").unwrap();
        assert_eq!(exec_inbox, vec![msg1.clone(), msg2.clone()]);
        assert_eq!(store.read_inbox("planner").unwrap(), vec![msg3]);
        assert!(store.read_inbox("reviewer").unwrap().is_empty());
        assert!(store.read_inbox("tracker").unwrap().is_empty());
        assert!(store.read_inbox("qa").unwrap().is_empty());
        for bad_role in ["../escape", "BadRole", "system", "all"] {
            assert_eq!(store.read_inbox(bad_role).unwrap_err().code, EXIT_INVALID);
            assert_eq!(
                store
                    .append_inbox(
                        bad_role,
                        inbox_message("inb_x", "claim_task", bad_role, "bad")
                    )
                    .unwrap_err()
                    .code,
                EXIT_INVALID
            );
        }
        if backend == Backend::Jsonl {
            let inbox_file = fs::read_to_string(root.join(".orbit/inbox/executor.jsonl")).unwrap();
            let lines: Vec<&str> = inbox_file.lines().collect();
            assert_eq!(lines.len(), 2);
            let parsed: Vec<InboxMessage> = lines
                .iter()
                .map(|line| serde_json::from_str(line).expect("valid inbox JSONL"))
                .collect();
            assert_eq!(parsed, vec![msg1, msg2]);
            assert!(inbox_file.ends_with('\n'));
            let shared = fs::read_to_string(root.join(".orbit/shared/README.md")).unwrap();
            assert!(shared.contains("<!-- orbit:claims:start -->"));
            assert!(shared.contains(&unverifiable_claim.claim_id));
            assert!(
                fs::read_to_string(root.join(".orbit/shared/claims.json"))
                    .unwrap()
                    .contains("claims")
            );
        }
    });
}

fn v4_active_board() -> &'static str {
    "# Task: legacy_active\n\n\
     ## Current state\n\n\
     - Goal: Active migration task\n\
     - Mode: cowork\n\
     - State: running\n\
     - Stage: single_stage\n\
     - Planner: planner/p1\n\
     - Executors: executor/e1\n\
     - Reviewer: (optional)\n\
     - Next: executor/e1 — continue migration\n\
     - Workspace: (current workspace)\n\
     - Records: .orbit/tasks/legacy_active/README.md\n\
     - Blocked by / Unblock:\n\n\
     ## Scope and acceptance\n\n\
     - Write scope & non-goals: crates/orbit-core/**\n\
     - Acceptance: migration works\n\
     - Planner-owned acceptance check (before `ready`): cargo test\n\
     - Dependencies: none\n\n\
     ## Open questions\n\n\
     - Preserve my prose?\n\n\
     ## Decisions\n\
     - 2026-12-24 10:01 planner/p1 — initial decision\n\n\
     ## Handoffs\n\
     - 2026-12-24 10:00 planner/p1 — initial handoff\n"
}

fn v4_closed_board() -> &'static str {
    "# Task: legacy_closed\n\n\
     ## Current state\n\n\
     - Goal: Closed migration task\n\
     - Mode: cowork\n\
     - State: done\n\
     - Stage: single_stage\n\
     - Planner: planner/p1\n\
     - Executors: executor/e1\n\
     - Reviewer: (optional)\n\
     - Next: finished\n\
     - Workspace: (current workspace)\n\n\
     ## Handoffs\n\
     - 2026-12-24 10:00 planner/p1 — closed handoff\n\n\
     ## Decisions\n\
     - 2026-12-24 10:01 planner/p1 — closed decision\n"
}

fn write_fixture_file(base: &Path, relative: &str, content: &str) {
    let path = base.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, content).expect("write fixture file");
}

#[test]
fn conformance_10_filesystem_safety_hot_cold_projector_and_migration() {
    // Test shared projector contracts against both storage backends.
    for_each_backend("a10", |backend, root, store| {
        let mut req = create_req("hot_task", "Preserve hot board");
        req.write_scope = "crates/orbit-core/**".to_string();
        req.acceptance = "all conformance green".to_string();
        req.acceptance_check = "cargo test".to_string();
        req.dependencies = "none".to_string();
        store.create_task(req).unwrap();
        store
            .upsert_slice(slice_create_req("hot_task", "hot_slice", "Hot slice", None))
            .unwrap();
        let (task, card) = store
            .open_card(open_confirm_card_req("hot_task", "planner/p1", "Hot card"))
            .unwrap();
        let (task, _) = store
            .apply_handoff(handoff_req(
                "hot_task",
                "hot handoff",
                Some(&task.board_revision),
            ))
            .unwrap();
        let events = store
            .get_events("hot_task", &EventQuery::default())
            .unwrap();
        let hot = render_hot_state_md(&task, &events, 20, 15);
        assert!(hot.starts_with("# Task: hot_task\n"));
        assert!(!hot.contains("## Closure"));
        assert!(!hot.contains("## Retained artifacts"));
        for heading in [
            "## Current state",
            "## Active slices",
            "## Pending decisions",
            "## Scope and acceptance",
            "## Decisions",
            "## Handoffs",
        ] {
            assert!(hot.contains(heading), "hot board missing {heading}");
        }
        assert!(hot.contains("hot_slice"));
        assert!(hot.contains(&card.id));
        assert!(hot.contains("crates/orbit-core/**"));
        let fields = parse_task_fields(&hot);
        assert_eq!(
            fields.get("Goal").map(String::as_str),
            Some("Preserve hot board")
        );
        assert_eq!(fields.get("State").map(String::as_str), Some("running"));
        assert_eq!(
            fields.get("Planner").map(String::as_str),
            Some("planner/p1")
        );
        assert_eq!(
            fields.get("Stage").map(String::as_str),
            Some("single_stage")
        );

        let claim = store
            .acquire_claim(AcquireClaimRequest {
                task_id: "hot_task".to_string(),
                slice_id: None,
                session: "executor/e1".to_string(),
                resources: vec!["host/hot/device/1".to_string()],
                job: "hot job".to_string(),
                pid: None,
                host: None,
                ttl_seconds: None,
            })
            .unwrap();
        let claims = store.list_claims().unwrap();
        let existing_shared = "# Shared coordination\n\nHUMAN_INTRO\n\n\
            <!-- orbit:claims:start -->\n\
            | Claim | Task | Session | Resources | Since | Job |\n\
            |---|---|---|---|---|---|\n\
            <!-- orbit:claims:end -->\n\nHUMAN_FOOTER\n";
        let projected_shared = project_shared_readme(Some(existing_shared), &claims);
        assert!(projected_shared.contains("HUMAN_INTRO"));
        assert!(projected_shared.contains("HUMAN_FOOTER"));
        assert!(projected_shared.contains(&claim.claim_id));
        assert!(projected_shared.contains("host/hot/device/1"));
        assert_eq!(
            projected_shared
                .matches("<!-- orbit:claims:start -->")
                .count(),
            1
        );
        let generated_shared = project_shared_readme(None, &claims);
        assert!(generated_shared.starts_with("# Shared coordination\n"));
        assert!(generated_shared.contains(&claim.claim_id));

        let existing_orbit = "# ORBIT\n\nHUMAN_ORBIT_PROSE\n\n\
            ## Active task index\n\n\
            | Added | Task ID | Purpose | State board |\n\
            |---|---|---|---|\n\
            | old | stale_task | old | old |\n\n\
            ## Setup provenance\n\nHUMAN_PROVENANCE\n";
        let tasks = store.list_tasks(true).unwrap();
        let projected_orbit = project_orbit_index(Some(existing_orbit), &tasks);
        assert!(projected_orbit.contains("HUMAN_ORBIT_PROSE"));
        assert!(projected_orbit.contains("HUMAN_PROVENANCE"));
        assert!(projected_orbit.contains("| hot_task |"));
        assert!(!projected_orbit.contains("| stale_task |"));

        let existing_cold = "# Custom cold prose\n\nHUMAN_COLD\n\n\
            <!-- orbit:cold:stages:start -->\nold stages\n<!-- orbit:cold:stages:end -->\n\n\
            <!-- orbit:cold:closure:start -->\nold closure\n<!-- orbit:cold:closure:end -->\n\n\
            AFTER_COLD\n";
        let stage_rows = vec![(
            "stage_01".to_string(),
            "plan".to_string(),
            "rev1".to_string(),
            "accepted".to_string(),
        )];
        let reconciled = reconcile_cold_readme(Some(existing_cold), &task, &stage_rows);
        assert!(reconciled.contains("HUMAN_COLD"));
        assert!(reconciled.contains("AFTER_COLD"));
        assert!(reconciled.contains("stage_01"));
        assert!(reconciled.contains("Handoffs: `1`"));
        assert!(!reconciled.contains("old stages"));
        assert!(!reconciled.contains("old closure"));
        let no_markers = "# Human only\n\ndo not touch\n";
        assert_eq!(
            reconcile_cold_readme(Some(no_markers), &task, &stage_rows),
            no_markers
        );
        let scaffold = reconcile_cold_readme(None, &task, &stage_rows);
        assert!(scaffold.contains("<!-- orbit:cold:stages:start -->"));
        assert!(scaffold.contains("hot_task"));

        if backend == Backend::Jsonl {
            let disk_hot = fs::read_to_string(root.join(".orbit/tasks/hot_task/state.md")).unwrap();
            assert!(!disk_hot.contains("## Closure"));
            assert!(!disk_hot.contains("## Retained artifacts"));
            assert!(disk_hot.contains("## Active slices"));
            assert!(disk_hot.contains("## Pending decisions"));
            let v4_view = read_global_status(root, true, false).unwrap();
            assert!(v4_view.tasks.iter().any(|t| t.task == "hot_task"));
        }
    });

    // Filesystem safety: reject traversal, symlink targets/parents, and hardlinked files.
    let safety = TempRoot::new("a10-safety");
    let root = safety.path();
    write_fixture_file(root, "real.txt", "hello\n");
    assert!(safe_relative_path(root, "../outside.txt", false).is_err());
    assert!(safe_relative_path(root, ".orbit/../escape.txt", false).is_err());
    assert!(safe_relative_path(root, "/etc/passwd", false).is_err());
    let traversal = safe_relative_path(root, "../outside.txt", false).unwrap_err();
    assert_eq!(traversal.code, EXIT_INVALID);

    let hard_a = root.join("hard_a.txt");
    let hard_b = root.join("hard_b.txt");
    fs::write(&hard_a, "linked\n").unwrap();
    fs::hard_link(&hard_a, &hard_b).unwrap();
    let hard_err = safe_relative_path(root, "hard_b.txt", false).unwrap_err();
    assert_eq!(hard_err.code, EXIT_INVALID);
    assert!(hard_err.message.contains("non-hardlinked"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let real_dir = root.join("real_dir");
        fs::create_dir_all(&real_dir).unwrap();
        symlink("real.txt", root.join("link_target.txt")).unwrap();
        symlink(&real_dir, root.join("link_parent")).unwrap();
        let symlink_target_err = safe_relative_path(root, "link_target.txt", false).unwrap_err();
        assert_eq!(symlink_target_err.code, EXIT_INVALID);
        assert!(symlink_target_err.message.contains("symlink"));
        let symlink_parent_err =
            safe_relative_path(root, "link_parent/file.txt", false).unwrap_err();
        assert_eq!(symlink_parent_err.code, EXIT_INVALID);
        assert!(symlink_parent_err.message.contains("symlink"));

        // Storage-level symlink target rejection.
        let sym_target_root = TempRoot::new("a10-symlink-target");
        let mut sym_store =
            JsonlDirStorage::open(sym_target_root.path(), OpenMode::ReadWrite).unwrap();
        sym_store
            .create_task(create_req("sym_task", "Symlink target"))
            .unwrap();
        let state_path = sym_target_root
            .path()
            .join(".orbit/tasks/sym_task/state.json");
        let copy_path = sym_target_root.path().join("state_copy.json");
        fs::copy(&state_path, &copy_path).unwrap();
        fs::remove_file(&state_path).unwrap();
        symlink(&copy_path, &state_path).unwrap();
        let ro = JsonlDirStorage::open(sym_target_root.path(), OpenMode::ReadOnly).unwrap();
        let storage_sym_err = ro.get_task("sym_task").unwrap_err();
        assert_eq!(storage_sym_err.code, EXIT_INVALID);
        assert!(storage_sym_err.message.contains("symlink"));

        // Storage-level symlink parent rejection.
        let sym_parent_root = TempRoot::new("a10-symlink-parent");
        let outside = TempRoot::new("a10-outside");
        fs::create_dir_all(sym_parent_root.path().join(".orbit")).unwrap();
        symlink(outside.path(), sym_parent_root.path().join(".orbit/shared")).unwrap();
        let mut parent_store =
            JsonlDirStorage::open(sym_parent_root.path(), OpenMode::ReadWrite).unwrap();
        let parent_err = parent_store
            .acquire_claim(AcquireClaimRequest {
                task_id: "sym_parent_task".to_string(),
                slice_id: None,
                session: "executor/e1".to_string(),
                resources: vec!["host/sym/device/0".to_string()],
                job: "symlink parent".to_string(),
                pid: None,
                host: None,
                ttl_seconds: None,
            })
            .unwrap_err();
        assert_eq!(parent_err.code, EXIT_INVALID);
        assert!(parent_err.message.contains("symlink"));

        // Storage-level symlink root rejection.
        let root_link_parent = TempRoot::new("a10-root-link");
        let root_link = root_link_parent.path().join("linked_root");
        symlink(sym_parent_root.path(), &root_link).unwrap();
        let root_link_err = JsonlDirStorage::open(&root_link, OpenMode::ReadOnly)
            .expect_err("symlink root must be rejected");
        assert_eq!(root_link_err.code, EXIT_INVALID);
        assert!(root_link_err.message.contains("canonical root"));
    }

    // Storage-level hardlink target rejection on JsonlDir.
    let hard_root = TempRoot::new("a10-hardlink-storage");
    let mut hard_store = JsonlDirStorage::open(hard_root.path(), OpenMode::ReadWrite).unwrap();
    hard_store
        .create_task(create_req("hard_task", "Hardlink target"))
        .unwrap();
    let hard_state = hard_root.path().join(".orbit/tasks/hard_task/state.json");
    fs::hard_link(&hard_state, hard_root.path().join("state_link_copy.json")).unwrap();
    let hard_ro = JsonlDirStorage::open(hard_root.path(), OpenMode::ReadOnly).unwrap();
    let hard_storage_err = hard_ro.get_task("hard_task").unwrap_err();
    assert_eq!(hard_storage_err.code, EXIT_INVALID);
    assert!(hard_storage_err.message.contains("non-hardlinked"));

    // Disk-level projected Markdown preserves human prose outside markers.
    let project_root = TempRoot::new("a10-projection");
    let proj_root = project_root.path();
    write_fixture_file(
        proj_root,
        "ORBIT.md",
        "# ORBIT — custom header\n\nHUMAN_ORBIT_PROSE\n\n\
         ## Active task index\n\n\
         | Added | Task ID | Purpose | State board |\n\
         |---|---|---|---|\n\n\
         ## Setup provenance\n\nHUMAN_PROVENANCE\n",
    );
    write_fixture_file(
        proj_root,
        ".orbit/shared/README.md",
        "# Shared coordination\n\nHUMAN_SHARED_PROSE\n\n\
         <!-- orbit:claims:start -->\n\
         | Claim | Task | Session | Resources | Since | Job |\n\
         |---|---|---|---|---|---|\n\
         <!-- orbit:claims:end -->\n\nHUMAN_SHARED_FOOTER\n",
    );
    let mut proj_store = JsonlDirStorage::open(proj_root, OpenMode::ReadWrite).unwrap();
    proj_store
        .create_task(create_req("proj_active", "Projection active"))
        .unwrap();
    let proj_closed = proj_store
        .create_task(create_req("proj_closed", "Projection closed"))
        .unwrap();
    proj_store
        .set_state(SetStateV5Request {
            task_id: "proj_closed".to_string(),
            actor: "planner/p1".to_string(),
            state: WorkState::Done,
            expected_revision: Some(proj_closed.board_revision.clone()),
            next: Some("closed".to_string()),
            blocked_by: None,
            msg: Some("done".to_string()),
            op_id: None,
        })
        .unwrap();
    proj_store
        .acquire_claim(AcquireClaimRequest {
            task_id: "proj_active".to_string(),
            slice_id: None,
            session: "executor/e1".to_string(),
            resources: vec!["host/proj/device/0".to_string()],
            job: "projection job".to_string(),
            pid: None,
            host: None,
            ttl_seconds: None,
        })
        .unwrap();
    let orbit_doc = fs::read_to_string(proj_root.join("ORBIT.md")).unwrap();
    assert!(orbit_doc.contains("HUMAN_ORBIT_PROSE"));
    assert!(orbit_doc.contains("HUMAN_PROVENANCE"));
    assert!(orbit_doc.contains("proj_active"));
    assert!(!orbit_doc.contains("| proj_closed |"));
    let shared_doc = fs::read_to_string(proj_root.join(".orbit/shared/README.md")).unwrap();
    assert!(shared_doc.contains("HUMAN_SHARED_PROSE"));
    assert!(shared_doc.contains("HUMAN_SHARED_FOOTER"));
    assert!(shared_doc.contains("host/proj/device/0"));
    assert!(
        fs::read_to_string(proj_root.join(".orbit/tasks/proj_active/state.md"))
            .unwrap()
            .contains("# Task: proj_active")
    );

    // v4 -> v5 migration: dry-run, backup gate, claims refusal, closed body preservation.
    let mig = TempRoot::new("a10-migration");
    let mig_root = mig.path();
    write_fixture_file(
        mig_root,
        "ORBIT.md",
        "# ORBIT — migration fixture\n\nHUMAN_ORBIT_PROSE\n\n\
         ## Active task index\n\n\
         | Added | Task ID | Purpose | State board |\n\
         |---|---|---|---|\n\
         | 2026-12-24 | legacy_active | Active migration task | `.orbit/tasks/legacy_active/state.md` |\n\n\
         ## Setup provenance\n\nHUMAN_PROVENANCE\n",
    );
    write_fixture_file(
        mig_root,
        ".orbit/shared/README.md",
        "# Shared coordination\n\nHUMAN_SHARED_PROSE\n\n\
         <!-- orbit:claims:start -->\n\
         | Claim | Task | Session | Resources | Since | Job |\n\
         |---|---|---|---|---|---|\n\
         | 0123456789abcdef0123456789abcdef | legacy_active | executor/pi-1 | host/worker_a/device/0 | 2026-12-24 12:00 | pid=999999; ttl=30m; migration claim |\n\
         <!-- orbit:claims:end -->\n\nHUMAN_SHARED_FOOTER\n",
    );
    write_fixture_file(
        mig_root,
        ".orbit/tasks/legacy_active/state.md",
        v4_active_board(),
    );
    write_fixture_file(
        mig_root,
        ".orbit/tasks/legacy_active/history.md",
        "# History\n\n## Handoffs\n\
         - 2026-12-24 09:00 planner/p1 — archived handoff\n\n\
         ## Decisions\n\
         - 2026-12-24 09:01 planner/p1 — archived decision\n",
    );
    write_fixture_file(
        mig_root,
        ".orbit/tasks/legacy_active/README.md",
        "# Legacy active\n\nHUMAN_ACTIVE_README\n",
    );
    write_fixture_file(
        mig_root,
        ".orbit/tasks/legacy_closed/state.md",
        v4_closed_board(),
    );
    write_fixture_file(
        mig_root,
        ".orbit/tasks/legacy_closed/README.md",
        "# Legacy closed\n\nHUMAN_CLOSED_README\n",
    );
    let closed_bytes_before =
        fs::read(mig_root.join(".orbit/tasks/legacy_closed/state.md")).unwrap();
    let active_readme_before =
        fs::read(mig_root.join(".orbit/tasks/legacy_active/README.md")).unwrap();
    let orbit_before = fs::read(mig_root.join("ORBIT.md")).unwrap();

    let refused = migrate_v4_to_v5(mig_root, &MigrationOptions::default()).unwrap_err();
    assert_eq!(refused.code, EXIT_CONFLICT);
    assert!(refused.message.contains("active claims"));
    assert!(!mig_root.join(".orbit/shared/claims.json").exists());
    assert!(
        !mig_root
            .join(".orbit/tasks/legacy_active/state.json")
            .exists()
    );
    assert_eq!(
        fs::read(mig_root.join(".orbit/tasks/legacy_closed/state.md")).unwrap(),
        closed_bytes_before
    );
    assert_eq!(fs::read(mig_root.join("ORBIT.md")).unwrap(), orbit_before);

    let dry = migrate_v4_to_v5(
        mig_root,
        &MigrationOptions {
            dry_run: true,
            force_with_claims: true,
            backup_dir: None,
        },
    )
    .unwrap();
    assert!(dry.dry_run);
    assert!(dry.backup_path.is_none());
    assert_eq!(dry.migrated_tasks, vec!["legacy_active"]);
    assert_eq!(dry.preserved_closed_tasks, vec!["legacy_closed"]);
    assert_eq!(dry.migrated_claims, 1);
    assert!(
        !mig_root
            .join(".orbit/tasks/legacy_active/state.json")
            .exists()
    );
    assert_eq!(
        fs::read(mig_root.join(".orbit/tasks/legacy_closed/state.md")).unwrap(),
        closed_bytes_before
    );

    let backup_dir = mig_root.join("backup-custom");
    let applied = migrate_v4_to_v5(
        mig_root,
        &MigrationOptions {
            dry_run: false,
            force_with_claims: true,
            backup_dir: Some(backup_dir.clone()),
        },
    )
    .unwrap();
    assert!(!applied.dry_run);
    assert_eq!(applied.migrated_tasks, vec!["legacy_active"]);
    assert_eq!(applied.preserved_closed_tasks, vec!["legacy_closed"]);
    assert_eq!(applied.migrated_claims, 1);
    assert_eq!(
        applied.backup_path.as_deref(),
        Some(backup_dir.to_string_lossy().as_ref())
    );
    assert_eq!(fs::read(backup_dir.join("ORBIT.md")).unwrap(), orbit_before);
    assert_eq!(
        fs::read(backup_dir.join(".orbit/tasks/legacy_closed/state.md")).unwrap(),
        closed_bytes_before
    );

    assert_eq!(
        fs::read(mig_root.join(".orbit/tasks/legacy_closed/state.md")).unwrap(),
        closed_bytes_before,
        "closed v4 state.md must remain byte-for-byte intact"
    );
    assert_eq!(
        fs::read(mig_root.join(".orbit/tasks/legacy_active/README.md")).unwrap(),
        active_readme_before,
        "cold human README prose must not be clobbered"
    );
    assert!(
        mig_root
            .join(".orbit/tasks/legacy_active/state.json")
            .is_file()
    );
    assert!(
        mig_root
            .join(".orbit/tasks/legacy_active/events.jsonl")
            .is_file()
    );
    assert!(
        mig_root
            .join(".orbit/tasks/legacy_closed/state.json")
            .is_file()
    );
    assert!(mig_root.join(".orbit/shared/claims.json").is_file());
    let hot_active =
        fs::read_to_string(mig_root.join(".orbit/tasks/legacy_active/state.md")).unwrap();
    assert!(!hot_active.contains("## Closure"));
    assert!(!hot_active.contains("## Retained artifacts"));
    assert!(hot_active.contains("- Goal: Active migration task"));
    assert!(hot_active.contains("- State: running"));
    assert!(hot_active.contains("- Next: executor/e1 — continue migration"));
    assert!(hot_active.contains("## Scope and acceptance"));
    assert!(hot_active.contains("## Open questions"));
    assert!(hot_active.contains("Preserve my prose?"));
    let v4_after = read_global_status(mig_root, true, false).unwrap();
    assert!(v4_after.tasks.iter().any(|t| t.task == "legacy_active"));
    assert!(v4_after.tasks.iter().any(|t| t.task == "legacy_closed"));
    let orbit_after = fs::read_to_string(mig_root.join("ORBIT.md")).unwrap();
    assert!(orbit_after.contains("HUMAN_ORBIT_PROSE"));
    assert!(orbit_after.contains("HUMAN_PROVENANCE"));
    assert!(orbit_after.contains("legacy_active"));
    assert!(!orbit_after.contains("| legacy_closed |"));
    let shared_after = fs::read_to_string(mig_root.join(".orbit/shared/README.md")).unwrap();
    assert!(shared_after.contains("HUMAN_SHARED_PROSE"));
    assert!(shared_after.contains("HUMAN_SHARED_FOOTER"));
    assert!(shared_after.contains("0123456789abcdef0123456789abcdef"));

    let mig_store = JsonlDirStorage::open(mig_root, OpenMode::ReadOnly).unwrap();
    let active_v5 = mig_store.get_task("legacy_active").unwrap();
    assert_eq!(active_v5.goal, "Active migration task");
    assert_eq!(active_v5.state, WorkState::Running);
    assert_eq!(active_v5.next, "executor/e1 — continue migration");
    assert_eq!(active_v5.write_scope, "crates/orbit-core/**");
    assert_eq!(active_v5.acceptance, "migration works");
    assert_eq!(active_v5.acceptance_check, "cargo test");
    assert_eq!(active_v5.dependencies, "none");
    assert_eq!(active_v5.open_questions, vec!["Preserve my prose?"]);
    assert_eq!(active_v5.handoff_count, 2);
    assert_eq!(active_v5.decision_count, 2);
    let events = mig_store
        .get_events("legacy_active", &EventQuery::default())
        .unwrap();
    assert_eq!(events.len(), 5);
    assert_eq!(events[0].kind, EventKind::MigratedFromV4);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::Decision)
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::Handoff)
            .count(),
        2
    );
    let closed_v5 = mig_store.get_task("legacy_closed").unwrap();
    assert_eq!(closed_v5.state, WorkState::Done);
    let claims = mig_store.list_claims().unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].claim_id, "0123456789abcdef0123456789abcdef");
    assert_eq!(claims[0].pid, Some(999999));
    assert_eq!(claims[0].ttl_seconds, Some(1800));
    assert_eq!(active_v5.compacted_handoff_count, 1);
    assert_eq!(active_v5.compacted_decision_count, 1);
    assert_eq!(active_v5.active_handoff_count(), 1);
    assert_eq!(active_v5.active_decision_count(), 1);

    // Archived README-only legacy directories stay visible in v5 `global_status(true, false)`.
    write_fixture_file(
        mig_root,
        ".orbit/tasks/archived_readme_only/README.md",
        "# Archived legacy record\n",
    );
    let global_all = mig_store.global_status(true, false).unwrap();
    assert!(
        global_all
            .tasks
            .iter()
            .any(|t| t.task == "archived_readme_only"
                && t.state == "archived"
                && t.archived_only == Some(true))
    );
    let global_active = mig_store.global_status(false, false).unwrap();
    assert!(
        !global_active
            .tasks
            .iter()
            .any(|t| t.task == "archived_readme_only")
    );
}

#[test]
fn conformance_initializes_readme_scaffold_and_plan_projection() {
    let tmp = TempRoot::new("readme-plan");
    let root = tmp.path();
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();

    let fresh = store
        .create_task(create_req("fresh_task", "Fresh records scaffold"))
        .unwrap();
    assert_eq!(fresh.max_hops, 50);
    assert_eq!(fresh.record_path, ".orbit/tasks/fresh_task/records.md");
    let records = fs::read_to_string(root.join(".orbit/tasks/fresh_task/records.md")).unwrap();
    assert!(records.contains("# Task: fresh_task"));
    for heading in ["## Purpose", "## Stages", "## Validation"] {
        assert!(records.contains(heading), "records.md missing {heading}");
    }

    let existing_path =
        safe_relative_path(root, ".orbit/tasks/kept_readme/records.md", true).unwrap();
    fs::write(&existing_path, "# Human authored\nKEEP_ME\n").unwrap();
    let stage_path = root.join(".orbit/tasks/kept_readme/stages/02_execution.md");
    fs::create_dir_all(stage_path.parent().unwrap()).unwrap();
    fs::write(&stage_path, "# Stage 02\n").unwrap();
    let mut req = create_req("kept_readme", "Stage plan projection");
    req.stage = "02_execution".to_string();
    store.create_task(req).unwrap();

    assert_eq!(
        fs::read_to_string(&existing_path).unwrap(),
        "# Human authored\nKEEP_ME\n",
        "init-task must never overwrite an existing records.md"
    );
    let hot = fs::read_to_string(root.join(".orbit/tasks/kept_readme/state.md")).unwrap();
    assert!(
        hot.contains("- Plan: .orbit/tasks/kept_readme/stages/02_execution.md\n"),
        "hot state.md missing resolved stage plan: {hot}"
    );

    let mut with_plan = fresh;
    with_plan.plan_path = ".orbit/tasks/fresh_task/PLAN.md".to_string();
    let rendered = render_hot_state_md(&with_plan, &[], 20, 15);
    assert!(rendered.contains("- Plan: .orbit/tasks/fresh_task/PLAN.md\n"));
}

#[test]
fn conformance_acp_permission_card_preserves_hop_count_while_normal_card_resets() {
    use orbit_core::v5::sessions::increment_task_hop_count;

    let tmp = TempRoot::new("hop-perm");
    let root = tmp.path();
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    store
        .create_task(create_req("hop_task", "Hop count preservation test"))
        .unwrap();

    // Simulate 2 automated wakes in an unsupervised chain.
    assert_eq!(
        increment_task_hop_count(root, "hop_task", 5.0)
            .unwrap()
            .hop_count,
        1
    );
    assert_eq!(
        increment_task_hop_count(root, "hop_task", 5.0)
            .unwrap()
            .hop_count,
        2
    );
    assert_eq!(store.get_task("hop_task").unwrap().hop_count, 2);

    // Mid-turn ACP permission card (tagged with `acp_permission:<ticket>`) must NOT reset hop_count.
    let (_, perm_card) = store
        .open_card(OpenCardRequest {
            task_id: "hop_task".into(),
            actor: "orbitd".into(),
            slice_id: None,
            title: "ACP permission (executor): grep test".into(),
            prompt: "Approve tool call?".into(),
            context_refs: vec!["acp_permission:wake_ev_000143_abc".into()],
            kind: DecisionCardKind::Select {
                options: vec![
                    CardOption {
                        id: "allow_once".into(),
                        label: "Allow once".into(),
                        description: None,
                    },
                    CardOption {
                        id: "cancel".into(),
                        label: "Cancel".into(),
                        description: None,
                    },
                ],
                recommended: Some("allow_once".into()),
                multi: false,
            },
            timeout_at: None,
            op_id: None,
        })
        .unwrap();
    let (after_perm, _) = store
        .answer_card(AnswerCardRequest {
            task_id: "hop_task".into(),
            card_id: perm_card.id,
            actor: "human".into(),
            status: CardStatus::Answered,
            value: json!("allow_once"),
            note: None,
            op_id: None,
        })
        .unwrap();
    assert_eq!(
        after_perm.hop_count, 2,
        "answering an acp_permission card must preserve hop_count"
    );

    // Normal human Decision Card (no `acp_permission:` ref) still resets hop_count to 0.
    let (_, gate_card) = store
        .open_card(OpenCardRequest {
            task_id: "hop_task".into(),
            actor: "planner/p1".into(),
            slice_id: None,
            title: "Approve push".into(),
            prompt: "Push to origin?".into(),
            context_refs: vec!["stage:05".into()],
            kind: DecisionCardKind::Confirm {
                default: Some(true),
                confirm_label: Some("Yes".into()),
                cancel_label: Some("No".into()),
            },
            timeout_at: None,
            op_id: None,
        })
        .unwrap();
    let (after_gate, _) = store
        .answer_card(AnswerCardRequest {
            task_id: "hop_task".into(),
            card_id: gate_card.id,
            actor: "human".into(),
            status: CardStatus::Answered,
            value: json!(true),
            note: None,
            op_id: None,
        })
        .unwrap();
    assert_eq!(
        after_gate.hop_count, 0,
        "answering a normal human Decision Card must reset hop_count"
    );
}
