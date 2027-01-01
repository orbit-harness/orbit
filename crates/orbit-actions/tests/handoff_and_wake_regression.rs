//! Integration regression tests for `orbit-actions` hardening:
//! 1. `op_id` handoff replay is fully idempotent (no duplicate inline decisions, no second
//!    inbox wake ticket, no double `hop_count` increment, no extra events).
//! 2. `ForceWake` with an unresolvable target role fails BEFORE mutating storage.
//! 3. `AutoAlwaysOn` in `WorkState::Running` only auto-wakes on explicit `next`/`next_role`
//!    delegation (never re-fires stale `cur.next`); `infer_role_from_next` handles `-`, `–`, `@`.
//! 4. Unnormalized `next_role` / `wake_role::target_role` values normalize cleanly (prevent
//!    self-wake and resolve bound seats instead of bogus `role_unbound` HumanGate cards).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_actions::{
    HandoffAction, WakeOutcome, WakeRoleAction, WakeRoleOutcome, WakeTriggerPolicy, bind_seat,
    handoff, infer_role_from_next, wake_role,
};
use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::policy::trust_root;
use orbit_core::v5::schema::{ExecutionMode, InboxMessage, TaskStateV5, WorkState};
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    trust_file: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-actions-regression-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        let root = base.join("repo");
        fs::create_dir_all(&root).expect("create fixture root");
        let root = fs::canonicalize(&root).expect("canonical fixture root");
        let trust_file = base.join("trust.json");
        Self {
            base,
            root,
            trust_file,
        }
    }

    fn seed_always_on_task(&self, task_id: &str) {
        let mut rw =
            JsonlDirStorage::open(&self.root, OpenMode::ReadWrite).expect("open fixture storage");
        let mut req =
            CreateTaskRequest::simple(task_id, "orbit-actions regression fixture", "planner/p1");
        req.execution_mode = ExecutionMode::AlwaysOn;
        rw.create_task(req).expect("create fixture task");
        trust_root(
            &self.root,
            Some("regression fixture trust".to_string()),
            Some(&self.trust_file),
        )
        .expect("trust fixture root");
    }

    fn bind_seat(&self, task_id: &str, role: &str, session_id: &str) {
        bind_seat(
            &self.root,
            BindRoleRequest {
                task_id: task_id.to_string(),
                role: role.to_string(),
                session_id: session_id.to_string(),
                harness: Some("pi".to_string()),
                transport: TransportKind::TmuxPane,
                handle: Some("%10".to_string()),
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: false,
                liveness_override: None,
            },
            2.0,
        )
        .expect("bind fixture seat");
    }

    fn state(&self, task_id: &str) -> TaskStateV5 {
        JsonlDirStorage::open(&self.root, OpenMode::ReadOnly)
            .expect("open read-only storage")
            .get_task(task_id)
            .expect("read fixture task state")
    }

    fn inbox(&self, role: &str) -> Vec<InboxMessage> {
        JsonlDirStorage::open(&self.root, OpenMode::ReadOnly)
            .expect("open read-only storage")
            .read_inbox(role)
            .unwrap_or_default()
    }

    fn total_inbox(&self) -> usize {
        ["planner", "executor", "reviewer", "solo"]
            .iter()
            .map(|role| self.inbox(role).len())
            .sum()
    }

    fn event_lines(&self, task_id: &str) -> usize {
        let path = self
            .root
            .join(".orbit")
            .join("tasks")
            .join(task_id)
            .join("events.jsonl");
        fs::read_to_string(path)
            .map(|raw| raw.lines().filter(|line| !line.trim().is_empty()).count())
            .unwrap_or(0)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[allow(clippy::too_many_arguments)]
fn handoff_req(
    task_id: &str,
    actor: &str,
    msg: &str,
    state: Option<WorkState>,
    next: Option<&str>,
    decisions: Vec<String>,
    op_id: Option<&str>,
    wake_policy: WakeTriggerPolicy,
    next_role: Option<&str>,
    trust_file: &Path,
) -> HandoffAction {
    HandoffAction {
        task_id: task_id.to_string(),
        actor: actor.to_string(),
        msg: msg.to_string(),
        expected_revision: None,
        state,
        stage: None,
        next: next.map(str::to_string),
        blocked_by: None,
        decisions,
        op_id: op_id.map(str::to_string),
        inbox_target_role: None,
        wake_policy,
        next_role: next_role.map(str::to_string),
        trust_file: Some(trust_file.to_path_buf()),
    }
}

#[test]
fn replayed_op_id_handoff_is_fully_idempotent() {
    let fixture = Fixture::new("replay");
    fixture.seed_always_on_task("replay_task");
    fixture.bind_seat("replay_task", "executor", "executor/e1");

    let make_req = || {
        handoff_req(
            "replay_task",
            "planner/p1",
            "Delegate slice with inline decision",
            Some(WorkState::Ready),
            Some("executor/e1 — implement slice"),
            vec!["Keep op_id replay idempotent".to_string()],
            Some("op_replay_handoff_1"),
            WakeTriggerPolicy::AutoAlwaysOn,
            None,
            &fixture.trust_file,
        )
    };

    let first = handoff(&fixture.root, make_req(), 2.0).expect("first handoff");
    assert!(
        matches!(
            &first.wake,
            WakeOutcome::Enqueued {
                target_role,
                session_id,
                hop_count: 1,
                ..
            } if target_role == "executor" && session_id == "executor/e1"
        ),
        "first cross-role handoff must enqueue wake for executor: {:?}",
        first.wake
    );
    assert_eq!(first.state.decision_count, 1);
    assert_eq!(first.state.hop_count, 1);
    let inbox_after_first = fixture.inbox("executor");
    assert_eq!(inbox_after_first.len(), 1);
    let first_ticket_id = inbox_after_first[0].id.clone();
    let events_after_first = fixture.event_lines("replay_task");
    let rev_after_first = first.state.board_revision.clone();
    let head_after_first = first.state.head_event_id.clone();

    // Replay the exact same op_id: storage returns the original event untouched and
    // orbit-actions must not re-apply decisions, re-enqueue wake, or bump hop_count.
    let replay = handoff(&fixture.root, make_req(), 2.0).expect("replayed handoff");
    assert_eq!(
        replay.wake,
        WakeOutcome::NotEvaluated,
        "replayed op_id must short-circuit wake evaluation"
    );
    assert_eq!(
        replay.event.id, first.event.id,
        "replay must return the original handoff event"
    );
    let state_after_replay = fixture.state("replay_task");
    assert_eq!(
        state_after_replay.decision_count, first.state.decision_count,
        "inline decisions must not duplicate on op_id replay"
    );
    assert_eq!(
        state_after_replay.hop_count, first.state.hop_count,
        "hop_count must not double-increment on op_id replay"
    );
    assert_eq!(state_after_replay.board_revision, rev_after_first);
    assert_eq!(state_after_replay.head_event_id, head_after_first);
    let inbox_after_replay = fixture.inbox("executor");
    assert_eq!(
        inbox_after_replay.len(),
        1,
        "replay must not append a second inbox wake ticket"
    );
    assert_eq!(inbox_after_replay[0].id, first_ticket_id);
    assert_eq!(
        fixture.event_lines("replay_task"),
        events_after_first,
        "replay must not append new events"
    );
}

#[test]
fn force_wake_with_unresolvable_target_fails_before_mutating_storage() {
    let fixture = Fixture::new("forcewake");
    fixture.seed_always_on_task("forcewake_task");
    fixture.bind_seat("forcewake_task", "executor", "executor/e1");

    let before = fixture.state("forcewake_task");
    let events_before = fixture.event_lines("forcewake_task");
    assert_eq!(fixture.total_inbox(), 0);

    let err = handoff(
        &fixture.root,
        handoff_req(
            "forcewake_task",
            "planner/p1",
            "Should fail closed before persistence",
            Some(WorkState::Ready),
            Some("human — review the plan"),
            vec!["Must not persist this decision".to_string()],
            Some("op_forcewake_unresolvable"),
            WakeTriggerPolicy::ForceWake,
            None,
            &fixture.trust_file,
        ),
        2.0,
    )
    .expect_err("ForceWake with unresolvable target must fail");
    assert!(
        err.to_string().contains("cannot infer target role"),
        "unexpected error message: {err}"
    );

    let after = fixture.state("forcewake_task");
    assert_eq!(
        after.board_revision, before.board_revision,
        "failed ForceWake must not mutate board_revision"
    );
    assert_eq!(after.head_event_id, before.head_event_id);
    assert_eq!(after.hop_count, before.hop_count);
    assert_eq!(after.handoff_count, before.handoff_count);
    assert_eq!(after.decision_count, before.decision_count);
    assert_eq!(
        fixture.event_lines("forcewake_task"),
        events_before,
        "failed ForceWake must not append events"
    );
    assert_eq!(
        fixture.total_inbox(),
        0,
        "failed ForceWake must not enqueue"
    );

    // Proves the failed attempt did not burn the op_id: reusing it with a resolvable target
    // now succeeds instead of replay-short-circuiting to NotEvaluated.
    let retried = handoff(
        &fixture.root,
        handoff_req(
            "forcewake_task",
            "planner/p1",
            "Retry with resolvable target",
            Some(WorkState::Ready),
            Some("executor/e1 — implement now"),
            Vec::new(),
            Some("op_forcewake_unresolvable"),
            WakeTriggerPolicy::ForceWake,
            None,
            &fixture.trust_file,
        ),
        2.0,
    )
    .expect("ForceWake with resolvable target succeeds");
    assert!(
        matches!(
            retried.wake,
            WakeOutcome::Enqueued {
                ref target_role,
                ..
            } if target_role == "executor"
        ),
        "unexpected retry wake outcome: {:?}",
        retried.wake
    );
}

#[test]
fn auto_always_on_running_requires_explicit_delegation_and_infers_role_separators() {
    let fixture = Fixture::new("running");
    fixture.seed_always_on_task("running_task");
    fixture.bind_seat("running_task", "executor", "executor/e1");

    // Set a stale cur.next pointing at executor without producing a wake (Save/NoWake path).
    let setup = handoff(
        &fixture.root,
        handoff_req(
            "running_task",
            "planner/p1",
            "Set next without wake",
            Some(WorkState::Running),
            Some("executor/e1 — implement slice"),
            Vec::new(),
            None,
            WakeTriggerPolicy::NoWake,
            None,
            &fixture.trust_file,
        ),
        2.0,
    )
    .expect("NoWake setup handoff");
    assert_eq!(setup.wake, WakeOutcome::SkippedNoWake);
    assert_eq!(
        fixture.state("running_task").next,
        "executor/e1 — implement slice"
    );
    assert_eq!(fixture.total_inbox(), 0);
    let hop_before = fixture.state("running_task").hop_count;

    // Running progress note WITHOUT explicit next/next_role must NOT re-fire stale cur.next.
    let progress = handoff(
        &fixture.root,
        handoff_req(
            "running_task",
            "planner/p1",
            "Progress update while running",
            Some(WorkState::Running),
            None,
            Vec::new(),
            None,
            WakeTriggerPolicy::AutoAlwaysOn,
            None,
            &fixture.trust_file,
        ),
        2.0,
    )
    .expect("running progress handoff");
    assert_eq!(
        progress.wake,
        WakeOutcome::NotEvaluated,
        "running progress without explicit next/next_role must not auto-wake stale next"
    );
    assert_eq!(fixture.total_inbox(), 0);
    assert_eq!(fixture.state("running_task").hop_count, hop_before);

    // Explicit next delegation while Running DOES enqueue wake (infer_role_from_next handles `-`).
    let delegate = handoff(
        &fixture.root,
        handoff_req(
            "running_task",
            "planner/p1",
            "Explicitly delegate while running",
            Some(WorkState::Running),
            Some("executor-1 — run the tests"),
            Vec::new(),
            None,
            WakeTriggerPolicy::AutoAlwaysOn,
            None,
            &fixture.trust_file,
        ),
        2.0,
    )
    .expect("explicit running delegation");
    assert!(
        matches!(
            &delegate.wake,
            WakeOutcome::Enqueued {
                target_role,
                hop_count,
                ..
            } if target_role == "executor" && *hop_count == hop_before + 1
        ),
        "explicit running delegation must enqueue wake: {:?}",
        delegate.wake
    );
    assert_eq!(fixture.inbox("executor").len(), 1);

    // Role inference accepts `-`, en dash `–`, and `@` separators.
    assert_eq!(
        infer_role_from_next("executor-1 — run the tests").as_deref(),
        Some("executor")
    );
    assert_eq!(
        infer_role_from_next("executor–2 — run the tests").as_deref(),
        Some("executor")
    );
    assert_eq!(
        infer_role_from_next("reviewer@host — audit diff").as_deref(),
        Some("reviewer")
    );
    assert_eq!(
        infer_role_from_next("solo:abc — finish").as_deref(),
        Some("solo")
    );
    assert_eq!(infer_role_from_next("human — review"), None);
}

#[test]
fn unnormalized_next_role_and_wake_role_target_role_normalize_cleanly() {
    let fixture = Fixture::new("normalize");
    fixture.seed_always_on_task("normalize_task");
    fixture.bind_seat("normalize_task", "executor", "executor/e1");
    fixture.bind_seat("normalize_task", "planner", "planner/p1");

    // Unnormalized `next_role: "Executor/e1"` normalizes to `executor` and resolves the
    // bound executor seat (no bogus `role_unbound` HumanGate card).
    let delegated = handoff(
        &fixture.root,
        handoff_req(
            "normalize_task",
            "planner/p1",
            "Delegate with unnormalized next_role",
            Some(WorkState::Ready),
            None,
            Vec::new(),
            Some("op_normalize_1"),
            WakeTriggerPolicy::AutoAlwaysOn,
            Some("Executor/e1"),
            &fixture.trust_file,
        ),
        2.0,
    )
    .expect("handoff with unnormalized next_role");
    assert!(
        matches!(
            &delegated.wake,
            WakeOutcome::Enqueued {
                target_role,
                session_id,
                ..
            } if target_role == "executor" && session_id == "executor/e1"
        ),
        "unnormalized next_role must normalize and resolve bound seat: {:?}",
        delegated.wake
    );
    assert_eq!(fixture.inbox("executor").len(), 1);

    // Unnormalized `next_role: "  PLANNER "` normalizes to `planner`, which equals the
    // caller role -> self-wake prevention returns NotEvaluated without enqueuing.
    let planner_before = fixture.inbox("planner").len();
    let self_wake = handoff(
        &fixture.root,
        handoff_req(
            "normalize_task",
            "planner/p1",
            "Self role progress",
            Some(WorkState::Ready),
            None,
            Vec::new(),
            Some("op_normalize_2"),
            WakeTriggerPolicy::AutoAlwaysOn,
            Some("  PLANNER "),
            &fixture.trust_file,
        ),
        2.0,
    )
    .expect("handoff with whitespace/case next_role");
    assert_eq!(
        self_wake.wake,
        WakeOutcome::NotEvaluated,
        "normalized target planner equals caller planner -> no self-wake"
    );
    assert_eq!(fixture.inbox("planner").len(), planner_before);

    // `wake_role::target_role` normalizes both `"Executor/e1"` and `"  PLANNER "`.
    let executor_wake = wake_role(
        &fixture.root,
        WakeRoleAction {
            task_id: "normalize_task".to_string(),
            actor: "planner/p1".to_string(),
            target_role: "Executor/e1".to_string(),
            summary: "wake executor via unnormalized role".to_string(),
            ticket_prefix: None,
            trust_file: Some(fixture.trust_file.clone()),
            force: false,
        },
        2.0,
    )
    .expect("wake_role with unnormalized executor role");
    assert!(
        matches!(
            &executor_wake,
            WakeRoleOutcome::Enqueued {
                target_role,
                session_id,
                ..
            } if target_role == "executor" && session_id == "executor/e1"
        ),
        "wake_role must normalize executor target instead of role_unbound card: {executor_wake:?}"
    );
    assert_eq!(fixture.inbox("executor").len(), 2);

    let planner_wake = wake_role(
        &fixture.root,
        WakeRoleAction {
            task_id: "normalize_task".to_string(),
            actor: "planner/p1".to_string(),
            target_role: "  PLANNER ".to_string(),
            summary: "wake planner via padded/case role".to_string(),
            ticket_prefix: None,
            trust_file: Some(fixture.trust_file.clone()),
            force: false,
        },
        2.0,
    )
    .expect("wake_role with padded planner role");
    assert!(
        matches!(
            &planner_wake,
            WakeRoleOutcome::Enqueued {
                target_role,
                session_id,
                ..
            } if target_role == "planner" && session_id == "planner/p1"
        ),
        "wake_role must normalize padded/case planner target instead of role_unbound card: {planner_wake:?}"
    );
    assert_eq!(fixture.inbox("planner").len(), planner_before + 1);

    // Verify hop counts accumulated across the three cross-role wake enqueues.
    let final_state = fixture.state("normalize_task");
    assert!(final_state.hop_count >= 3);
}

#[test]
fn handoff_wake_uses_refreshed_live_pid_from_sessions_json() {
    let fixture = Fixture::new("refreshed_pid");
    fixture.seed_always_on_task("refresh_task");

    // Bind executor with a dead PID so state.json records dead pid=999_999.
    orbit_core::v5::sessions::bind_role(
        &fixture.root,
        orbit_core::v5::sessions::BindRoleRequest {
            task_id: "refresh_task".into(),
            role: "executor".into(),
            session_id: "executor/e1".into(),
            harness: Some("pi".into()),
            transport: orbit_core::v5::sessions::TransportKind::RexBlock,
            handle: Some("rex://block:refresh-1".into()),
            acp_session_id: None,
            cwd: Some(fixture.root.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(999_999),
            replace: false,
            liveness_override: Some(orbit_core::v5::schema::LivenessState::Exited),
        },
        2.0,
    )
    .expect("bind exited executor");

    // Simulate in-place reopened-agent PID refresh (updates sessions.json only, not state.json).
    let refreshed = orbit_core::v5::sessions::refresh_seat_pid(
        &fixture.root,
        "refresh_task",
        "executor",
        "executor/e1",
        std::process::id(),
        None,
        2.0,
    )
    .expect("refresh_seat_pid");
    assert!(refreshed);

    let res = handoff(
        &fixture.root,
        handoff_req(
            "refresh_task",
            "planner/p1",
            "Handoff after in-place executor reopen",
            Some(WorkState::Ready),
            Some("executor — run tests"),
            Vec::new(),
            None,
            WakeTriggerPolicy::default(),
            None,
            &fixture.trust_file,
        ),
        2.0,
    )
    .expect("handoff should enqueue wake for refreshed live seat");
    assert!(
        matches!(
            res.wake,
            WakeOutcome::Enqueued {
                ref target_role,
                ..
            } if target_role == "executor"
        ),
        "handoff must sync refreshed sessions.json PID instead of opening seat_offline card: {:?}",
        res.wake
    );
    assert_eq!(fixture.inbox("executor").len(), 1);
}

#[test]
fn seat_key_handoff_retires_only_its_bound_session() {
    use orbit_core::effects::{EffectJournal, EffectStatus};
    for (actor, sid) in [
        ("executor", "executor/pi-1"),
        ("executor:w4", "executor/w4-1"),
    ] {
        let f = Fixture::new("seat_retire");
        f.seed_always_on_task("demo");
        f.bind_seat("demo", actor, sid);
        f.bind_seat("demo", "executor:w5", "executor/w5-1");
        let mut db = JsonlDirStorage::open(&f.root, OpenMode::ReadWrite).unwrap();
        let task = f.state("demo");
        for (id, target) in [("wake_self", sid), ("wake_other", "executor/w5-1")] {
            db.append_inbox(
                "executor",
                InboxMessage {
                    id: id.into(),
                    ts: orbit_core::v5::now_board_timestamp(),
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
        handoff(
            &f.root,
            handoff_req(
                "demo",
                actor,
                "done",
                Some(WorkState::Review),
                Some("planner"),
                vec![],
                None,
                WakeTriggerPolicy::NoWake,
                None,
                &f.trust_file,
            ),
            2.0,
        )
        .unwrap();
        let effects = EffectJournal::latest_by_ticket(&EffectJournal::read_all(&f.root).unwrap());
        assert_eq!(effects["wake_self"].status, EffectStatus::Superseded);
        assert!(!effects.contains_key("wake_other"));
    }
}
