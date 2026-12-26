//! Shared 100% synchronous Orbit task mutations and always-on wake policy evaluation
//! (RFC 0003 & RFC 0004 §5.2).
//!
//! Used identically by `orbit-cli`, `orbit-tui`, and future `orbit-app` so all clients
//! enforce identical CAS revision checks, trust-gate verification, and inbox wake semantics
//! without duplicating storage or wake-policy logic.
//!
//! Architectural invariants:
//! - Depends strictly on `orbit-core` (zero async runtime, zero PTY/socket I/O, zero UI crates).
//! - Saving a handoff with `WakeTriggerPolicy::NoWake` records the handoff without enqueuing
//!   any wake ticket (matching RFC 0003's "Save alone produces no wake ticket" invariant).

use std::path::{Path, PathBuf};

use orbit_core::OrbitError;
use orbit_core::storage::{
    AcquireClaimRequest, AnswerCardRequest, DecisionV5Request, HandoffV5Request, JsonlDirStorage,
    OpenCardRequest, OpenMode, ReleaseClaimRequest, SetStateV5Request, Storage,
};
use orbit_core::v4::reader::sha256_hex;
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::{WakeDecision, evaluate_wake_policy, is_root_trusted};
use orbit_core::v5::schema::{
    AcpPermissionPolicy, CardStatus, ClaimRecordV5, DecisionCard, DecisionCardKind, ExecutionMode,
    InboxMessage, OrbitEvent, TaskStateV5, WorkState,
};
use orbit_core::v5::sessions::{
    BindRoleRequest, SessionRecord, UnbindRoleRequest, bind_role, increment_task_hop_count,
    list_sessions, set_task_acp_permission_policy, set_task_execution_policy, unbind_role,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Controls whether a `handoff` action evaluates always-on wake policy after persisting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeTriggerPolicy {
    /// Auto-evaluate wake on cross-role `ready` / `review` handoffs when task is `always_on`.
    #[default]
    AutoAlwaysOn,
    /// Explicitly evaluate wake policy (requires an inferable or explicit `next_role`).
    ForceWake,
    /// Record handoff only; never evaluate or enqueue wake tickets (`--no-wake` / TUI Save).
    NoWake,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeOutcome {
    NotEvaluated,
    SkippedNoWake,
    SkippedManual,
    Enqueued {
        ticket_id: String,
        target_role: String,
        session_id: String,
        hop_count: u32,
        max_hops: u32,
    },
    HumanGateCard {
        reason_code: String,
        card_id: String,
        detail: String,
        task_blocked: bool,
    },
}

#[derive(Debug, Clone)]
pub struct HandoffAction {
    pub task_id: String,
    pub actor: String,
    pub msg: String,
    pub expected_revision: Option<String>,
    pub state: Option<WorkState>,
    pub stage: Option<String>,
    pub next: Option<String>,
    pub blocked_by: Option<String>,
    pub decisions: Vec<String>,
    pub op_id: Option<String>,
    pub inbox_target_role: Option<String>,
    pub wake_policy: WakeTriggerPolicy,
    pub next_role: Option<String>,
    pub trust_file: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct HandoffOutcome {
    pub state: TaskStateV5,
    pub event: OrbitEvent,
    pub wake: WakeOutcome,
}

#[derive(Debug, Clone)]
pub struct DecideAction {
    pub task_id: String,
    pub actor: String,
    pub msg: String,
    pub expected_revision: Option<String>,
    pub kind: Option<String>,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DecideOutcome {
    pub state: TaskStateV5,
    pub event: OrbitEvent,
}

#[derive(Debug, Clone)]
pub struct ClaimAction {
    pub task_id: String,
    pub slice_id: Option<String>,
    pub session: String,
    pub resources: Vec<String>,
    pub job: String,
    pub pid: Option<u32>,
    pub host: Option<String>,
    pub ttl_seconds: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ReleaseAction {
    pub claim_id: String,
    pub session: String,
    pub force: bool,
}

#[derive(Debug, Clone)]
pub struct AnswerCardAction {
    pub task_id: String,
    pub card_id: String,
    pub actor: String,
    pub status: CardStatus,
    pub value: Value,
    pub note: Option<String>,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AnswerCardOutcome {
    pub state: TaskStateV5,
    pub card: DecisionCard,
}

#[derive(Debug, Clone)]
pub struct ModeAction {
    pub task_id: String,
    pub actor: String,
    pub execution_mode: Option<ExecutionMode>,
    pub acp_permission_policy: Option<AcpPermissionPolicy>,
    pub max_hops: Option<u32>,
    pub restart_limit: Option<u32>,
    pub confirm_wake: Option<bool>,
    pub reset_hops: bool,
    pub trust_file: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct WakeRoleAction {
    pub task_id: String,
    pub actor: String,
    pub target_role: String,
    pub summary: String,
    pub ticket_prefix: Option<String>,
    pub trust_file: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeRoleOutcome {
    Enqueued {
        ticket_id: String,
        target_role: String,
        session_id: String,
        hop_count: u32,
        max_hops: u32,
    },
    HumanGateCard {
        reason_code: String,
        card_id: String,
        detail: String,
    },
}

/// Infer a canonical Orbit role (`planner`, `executor`, `reviewer`, `solo`) from the
/// leading token of a `next` field or actor string (e.g. `"executor/pi-1 — run tests"`).
pub fn infer_role_from_next(next: &str) -> Option<String> {
    let first = next.split_whitespace().next()?.to_ascii_lowercase();
    let prefix = first
        .split(['/', ':', '—'])
        .next()
        .unwrap_or(&first)
        .trim_matches(|c: char| !c.is_ascii_alphanumeric());
    match prefix {
        "planner" | "executor" | "reviewer" | "solo" => Some(prefix.to_string()),
        _ => None,
    }
}

/// Execute a canonical v5 handoff, optional inline decisions, and policy-governed wake evaluation.
pub fn handoff(
    root: &Path,
    req: HandoffAction,
    lock_timeout: f64,
) -> Result<HandoffOutcome, OrbitError> {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    let (mut cur, event) = rw.apply_handoff(HandoffV5Request {
        task_id: req.task_id.clone(),
        actor: req.actor.clone(),
        msg: req.msg.clone(),
        expected_revision: req.expected_revision,
        state: req.state,
        stage: req.stage,
        next: req.next,
        blocked_by: req.blocked_by,
        evidence: Vec::new(),
        op_id: req.op_id.clone(),
        inbox_target_role: req.inbox_target_role,
    })?;

    for d in req.decisions {
        let (st, _) = rw.apply_decision(DecisionV5Request {
            task_id: req.task_id.clone(),
            actor: req.actor.clone(),
            msg: d,
            expected_revision: Some(cur.board_revision.clone()),
            kind: Some("decision".to_string()),
            evidence: Vec::new(),
            op_id: None,
        })?;
        cur = st;
    }

    let inferred_role = req
        .next_role
        .clone()
        .or_else(|| infer_role_from_next(&cur.next));
    let caller_role = infer_role_from_next(&req.actor);

    let wake = match req.wake_policy {
        WakeTriggerPolicy::NoWake => WakeOutcome::SkippedNoWake,
        WakeTriggerPolicy::AutoAlwaysOn => {
            let auto_target = if cur.execution_mode == ExecutionMode::AlwaysOn
                && matches!(
                    cur.state,
                    WorkState::Ready | WorkState::Running | WorkState::Review
                ) {
                inferred_role.filter(|target| caller_role.as_deref() != Some(target.as_str()))
            } else {
                None
            };
            if let Some(target_role) = auto_target {
                dispatch_handoff_wake(
                    root,
                    &mut rw,
                    &mut cur,
                    &event,
                    &req.actor,
                    &req.msg,
                    req.op_id,
                    &target_role,
                    req.trust_file.as_deref(),
                    lock_timeout,
                )?
            } else {
                WakeOutcome::NotEvaluated
            }
        }
        WakeTriggerPolicy::ForceWake => {
            let target_role = inferred_role.ok_or_else(|| {
                OrbitError::invalid("cannot infer target role for --wake; pass --next-role")
            })?;
            dispatch_handoff_wake(
                root,
                &mut rw,
                &mut cur,
                &event,
                &req.actor,
                &req.msg,
                req.op_id,
                &target_role,
                req.trust_file.as_deref(),
                lock_timeout,
            )?
        }
    };

    Ok(HandoffOutcome {
        state: cur,
        event,
        wake,
    })
}

#[allow(clippy::too_many_arguments)]
fn dispatch_handoff_wake(
    root: &Path,
    rw: &mut JsonlDirStorage,
    cur: &mut TaskStateV5,
    event: &OrbitEvent,
    actor: &str,
    summary: &str,
    op_id: Option<String>,
    target_role: &str,
    trust_file: Option<&Path>,
    lock_timeout: f64,
) -> Result<WakeOutcome, OrbitError> {
    let trusted = is_root_trusted(root, trust_file)?;
    match evaluate_wake_policy(cur, target_role, trusted) {
        WakeDecision::SkipManual => Ok(WakeOutcome::SkippedManual),
        WakeDecision::Enqueue { target_role, seat } => {
            let ticket_id = format!("wake_{}", event.id);
            let wake_msg = InboxMessage {
                id: ticket_id.clone(),
                ts: now_board_timestamp(),
                task_id: cur.task_id.clone(),
                slice_id: None,
                from_actor: actor.to_string(),
                target_role: target_role.clone(),
                kind: "wake".to_string(),
                summary: summary.to_string(),
                board_revision: cur.board_revision.clone(),
                op_id,
            };
            rw.append_inbox(&target_role, wake_msg)?;
            *cur = increment_task_hop_count(root, &cur.task_id, lock_timeout)?;
            Ok(WakeOutcome::Enqueued {
                ticket_id,
                target_role,
                session_id: seat.session_id,
                hop_count: cur.hop_count,
                max_hops: cur.max_hops,
            })
        }
        WakeDecision::HumanGateCard {
            reason_code,
            title,
            prompt,
            block_task,
        } => {
            if block_task {
                let (blocked_state, _) = rw.set_state(SetStateV5Request {
                    task_id: cur.task_id.clone(),
                    actor: actor.to_string(),
                    state: WorkState::Blocked,
                    expected_revision: Some(cur.board_revision.clone()),
                    next: Some(format!("human — resolve {reason_code}")),
                    blocked_by: Some(format!("wake:{reason_code}: {title}")),
                    msg: Some(format!("wake paused: {reason_code}")),
                    op_id: None,
                })?;
                *cur = blocked_state;
            }
            let (card_state, card) = rw.open_card(OpenCardRequest {
                task_id: cur.task_id.clone(),
                actor: actor.to_string(),
                slice_id: None,
                title,
                prompt: prompt.clone(),
                context_refs: vec![format!("wake:{reason_code}")],
                kind: DecisionCardKind::Confirm {
                    default: Some(false),
                    confirm_label: Some("Approve".to_string()),
                    cancel_label: Some("Keep paused".to_string()),
                },
                timeout_at: None,
                op_id: None,
            })?;
            *cur = card_state;
            Ok(WakeOutcome::HumanGateCard {
                reason_code: reason_code.to_string(),
                card_id: card.id,
                detail: prompt,
                task_blocked: block_task,
            })
        }
    }
}

/// Record a canonical v5 decision.
pub fn decide(
    root: &Path,
    req: DecideAction,
    lock_timeout: f64,
) -> Result<DecideOutcome, OrbitError> {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    let (state, event) = rw.apply_decision(DecisionV5Request {
        task_id: req.task_id,
        actor: req.actor,
        msg: req.msg,
        expected_revision: req.expected_revision,
        kind: req.kind,
        evidence: Vec::new(),
        op_id: req.op_id,
    })?;
    Ok(DecideOutcome { state, event })
}

/// Acquire a v5 resource claim.
pub fn claim(
    root: &Path,
    req: ClaimAction,
    lock_timeout: f64,
) -> Result<ClaimRecordV5, OrbitError> {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    rw.acquire_claim(AcquireClaimRequest {
        task_id: req.task_id,
        slice_id: req.slice_id,
        session: req.session,
        resources: req.resources,
        job: req.job,
        pid: req.pid,
        host: req.host,
        ttl_seconds: req.ttl_seconds,
    })
}

/// Release a v5 resource claim.
pub fn release(
    root: &Path,
    req: ReleaseAction,
    lock_timeout: f64,
) -> Result<ClaimRecordV5, OrbitError> {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    rw.release_claim(ReleaseClaimRequest {
        claim_id: req.claim_id,
        session: req.session,
        force: req.force,
    })
}

/// Answer, dismiss, or expire a v5 Decision Card.
pub fn answer_card(
    root: &Path,
    req: AnswerCardAction,
    lock_timeout: f64,
) -> Result<AnswerCardOutcome, OrbitError> {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    let (state, card) = rw.answer_card(AnswerCardRequest {
        task_id: req.task_id,
        card_id: req.card_id,
        actor: req.actor,
        status: req.status,
        value: req.value,
        note: req.note,
        op_id: req.op_id,
    })?;
    Ok(AnswerCardOutcome { state, card })
}

/// Update execution mode (`manual` | `always_on`) and/or ACP permission policy on a v5 task.
pub fn toggle_mode(
    root: &Path,
    req: ModeAction,
    lock_timeout: f64,
) -> Result<TaskStateV5, OrbitError> {
    if req.execution_mode.is_none() && req.acp_permission_policy.is_none() {
        return Err(OrbitError::invalid(
            "mode action requires execution_mode and/or acp_permission_policy",
        ));
    }
    let mut updated = None;
    if let Some(mode) = req.execution_mode {
        updated = Some(set_task_execution_policy(
            root,
            &req.task_id,
            &req.actor,
            mode,
            req.max_hops,
            req.restart_limit,
            req.confirm_wake,
            req.reset_hops,
            req.trust_file.as_deref(),
            lock_timeout,
        )?);
    }
    if let Some(policy) = req.acp_permission_policy {
        updated = Some(set_task_acp_permission_policy(
            root,
            &req.task_id,
            &req.actor,
            policy,
            lock_timeout,
        )?);
    }
    match updated {
        Some(st) => Ok(st),
        None => JsonlDirStorage::open(root, OpenMode::ReadOnly)?.get_task(&req.task_id),
    }
}

/// Explicitly request waking a target role (used by TUI `w` action and future `orbit-app`).
///
/// Shares the exact trust, execution mode, hop-limit, and seat-liveness checks as `handoff`
/// and fails closed to a Human Gate Decision Card whenever preconditions are unmet.
pub fn wake_role(
    root: &Path,
    req: WakeRoleAction,
    lock_timeout: f64,
) -> Result<WakeRoleOutcome, OrbitError> {
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
    let mut task = ro.get_task(&req.task_id)?;
    let sessions = list_sessions(root, Some(&req.task_id))?;
    // Sync freshest liveness from `.orbit/sessions.json` into our policy evaluation snapshot.
    for s in sessions {
        task.seats.insert(s.role.clone(), s.to_role_seat());
    }
    let trusted = is_root_trusted(root, req.trust_file.as_deref()).unwrap_or(false);

    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    match evaluate_wake_policy(&task, &req.target_role, trusted) {
        WakeDecision::SkipManual => {
            let detail = "Task is in manual mode; enable always-on first".to_string();
            let (_st, card) = rw.open_card(OpenCardRequest {
                task_id: req.task_id.clone(),
                actor: req.actor,
                slice_id: None,
                title: format!("Wake gate (manual_mode) for role '{}'", req.target_role),
                prompt: detail.clone(),
                context_refs: vec!["wake:manual_mode".to_string()],
                kind: DecisionCardKind::Confirm {
                    default: Some(false),
                    confirm_label: Some("Acknowledge".to_string()),
                    cancel_label: Some("Cancel".to_string()),
                },
                timeout_at: None,
                op_id: None,
            })?;
            Ok(WakeRoleOutcome::HumanGateCard {
                reason_code: "manual_mode".to_string(),
                card_id: card.id,
                detail,
            })
        }
        WakeDecision::HumanGateCard {
            reason_code,
            prompt,
            ..
        } => {
            let (_st, card) = rw.open_card(OpenCardRequest {
                task_id: req.task_id.clone(),
                actor: req.actor,
                slice_id: None,
                title: format!("Wake gate ({reason_code}) for role '{}'", req.target_role),
                prompt: prompt.clone(),
                context_refs: vec![format!("wake:{reason_code}")],
                kind: DecisionCardKind::Confirm {
                    default: Some(false),
                    confirm_label: Some("Acknowledge".to_string()),
                    cancel_label: Some("Cancel".to_string()),
                },
                timeout_at: None,
                op_id: None,
            })?;
            Ok(WakeRoleOutcome::HumanGateCard {
                reason_code: reason_code.to_string(),
                card_id: card.id,
                detail: prompt,
            })
        }
        WakeDecision::Enqueue { target_role, seat } => {
            let ts = now_board_timestamp();
            let ticket_seed = format!(
                "{}:{}:{}:{}",
                req.task_id, target_role, task.board_revision, req.summary
            );
            let prefix = req
                .ticket_prefix
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("wake_act_");
            let ticket_id = format!("{prefix}{}", &sha256_hex(ticket_seed.as_bytes())[..12]);
            rw.append_inbox(
                &target_role,
                InboxMessage {
                    id: ticket_id.clone(),
                    ts,
                    task_id: req.task_id.clone(),
                    slice_id: None,
                    from_actor: req.actor,
                    target_role: target_role.clone(),
                    kind: "wake".to_string(),
                    summary: req.summary,
                    board_revision: task.board_revision,
                    op_id: None,
                },
            )?;
            let updated = increment_task_hop_count(root, &req.task_id, lock_timeout)?;
            Ok(WakeRoleOutcome::Enqueued {
                ticket_id,
                target_role,
                session_id: seat.session_id,
                hop_count: updated.hop_count,
                max_hops: updated.max_hops,
            })
        }
    }
}

/// Bind a human-controlled session to `(task_id, role)`.
pub fn bind_seat(
    root: &Path,
    req: BindRoleRequest,
    lock_timeout: f64,
) -> Result<SessionRecord, OrbitError> {
    bind_role(root, req, lock_timeout)
}

/// Unbind `(task_id, role)`.
pub fn unbind_seat(
    root: &Path,
    req: UnbindRoleRequest,
    lock_timeout: f64,
) -> Result<SessionRecord, OrbitError> {
    unbind_role(root, req, lock_timeout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::storage::CreateTaskRequest;
    use orbit_core::v5::policy::trust_root;
    use orbit_core::v5::sessions::TransportKind;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_root(tag: &str) -> (PathBuf, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-actions-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        let root = base.join("repo");
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(&root).unwrap();
        let trust = base.join("trust.json");
        (root, trust)
    }

    fn seed_task(root: &Path, task_id: &str) -> TaskStateV5 {
        let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
        let mut req =
            CreateTaskRequest::simple(task_id, "Orbit actions parity fixture", "planner/p1");
        req.execution_mode = ExecutionMode::Manual;
        rw.create_task(req).unwrap()
    }

    #[test]
    fn handoff_wake_parity_manual_and_always_on_and_cas() {
        let (root_a, trust_a) = temp_root("parity-a");
        let (root_b, trust_b) = temp_root("parity-b");

        for (root, trust) in [(&root_a, &trust_a), (&root_b, &trust_b)] {
            seed_task(root, "parity_task");
            trust_root(root, Some("test".into()), Some(trust)).unwrap();
            bind_seat(
                root,
                BindRoleRequest {
                    task_id: "parity_task".into(),
                    role: "executor".into(),
                    session_id: "executor/e1".into(),
                    harness: Some("pi".into()),
                    transport: TransportKind::TmuxPane,
                    handle: Some("%10".into()),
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
            .unwrap();
        }

        // 1. In manual mode, AutoAlwaysOn does NOT enqueue a wake ticket.
        let manual_a = handoff(
            &root_a,
            HandoffAction {
                task_id: "parity_task".into(),
                actor: "planner/p1".into(),
                msg: "Ready for slice".into(),
                expected_revision: None,
                state: Some(WorkState::Ready),
                stage: Some("01_stage".into()),
                next: Some("executor/e1 — implement slice".into()),
                blocked_by: None,
                decisions: vec!["Keep sync boundary".into()],
                op_id: None,
                inbox_target_role: None,
                wake_policy: WakeTriggerPolicy::AutoAlwaysOn,
                next_role: None,
                trust_file: Some(trust_a.clone()),
            },
            2.0,
        )
        .unwrap();
        assert_eq!(manual_a.wake, WakeOutcome::NotEvaluated);

        // 2. Enable always_on on both fixtures via toggle_mode.
        for (root, trust) in [(&root_a, &trust_a), (&root_b, &trust_b)] {
            toggle_mode(
                root,
                ModeAction {
                    task_id: "parity_task".into(),
                    actor: "planner/p1".into(),
                    execution_mode: Some(ExecutionMode::AlwaysOn),
                    acp_permission_policy: None,
                    max_hops: Some(5),
                    restart_limit: None,
                    confirm_wake: Some(false),
                    reset_hops: true,
                    trust_file: Some(trust.clone()),
                },
                2.0,
            )
            .unwrap();
        }

        // 3. NoWake (TUI Save semantics) MUST NOT enqueue a wake even in always_on mode.
        let save_only = handoff(
            &root_a,
            HandoffAction {
                task_id: "parity_task".into(),
                actor: "planner/p1".into(),
                msg: "Save draft note".into(),
                expected_revision: None,
                state: Some(WorkState::Ready),
                stage: None,
                next: Some("executor/e1 — run tests".into()),
                blocked_by: None,
                decisions: Vec::new(),
                op_id: None,
                inbox_target_role: None,
                wake_policy: WakeTriggerPolicy::NoWake,
                next_role: None,
                trust_file: Some(trust_a.clone()),
            },
            2.0,
        )
        .unwrap();
        assert_eq!(save_only.wake, WakeOutcome::SkippedNoWake);
        assert!(
            JsonlDirStorage::open(&root_a, OpenMode::ReadOnly)
                .unwrap()
                .read_inbox("executor")
                .unwrap()
                .is_empty()
        );

        // 4. Stale CAS revision fails closed with exit code 3.
        let stale_err = handoff(
            &root_a,
            HandoffAction {
                task_id: "parity_task".into(),
                actor: "planner/p1".into(),
                msg: "Should conflict".into(),
                expected_revision: Some("0000deadbeef".into()),
                state: None,
                stage: None,
                next: None,
                blocked_by: None,
                decisions: Vec::new(),
                op_id: None,
                inbox_target_role: None,
                wake_policy: WakeTriggerPolicy::NoWake,
                next_role: None,
                trust_file: Some(trust_a.clone()),
            },
            2.0,
        )
        .unwrap_err();
        assert_eq!(stale_err.code, 3);

        // 5. AutoAlwaysOn cross-role handoff enqueues identical wake ticket and increments hop_count.
        let auto_b = handoff(
            &root_b,
            HandoffAction {
                task_id: "parity_task".into(),
                actor: "planner/p1".into(),
                msg: "Execute slice 1".into(),
                expected_revision: None,
                state: Some(WorkState::Ready),
                stage: None,
                next: Some("executor/e1 — run tests".into()),
                blocked_by: None,
                decisions: Vec::new(),
                op_id: None,
                inbox_target_role: None,
                wake_policy: WakeTriggerPolicy::AutoAlwaysOn,
                next_role: None,
                trust_file: Some(trust_b.clone()),
            },
            2.0,
        )
        .unwrap();
        assert!(matches!(
            auto_b.wake,
            WakeOutcome::Enqueued {
                ref target_role,
                ref session_id,
                hop_count: 1,
                ..
            } if target_role == "executor" && session_id == "executor/e1"
        ));
        let inbox_b = JsonlDirStorage::open(&root_b, OpenMode::ReadOnly)
            .unwrap()
            .read_inbox("executor")
            .unwrap();
        assert_eq!(inbox_b.len(), 1);
        assert_eq!(inbox_b[0].summary, "Execute slice 1");

        // 5b. AutoAlwaysOn cross-role handoff in `running` state also enqueues wake,
        // while same-role `running` progress updates never self-wake.
        let self_running = handoff(
            &root_b,
            HandoffAction {
                task_id: "parity_task".into(),
                actor: "planner/p1".into(),
                msg: "Still drafting plan".into(),
                expected_revision: None,
                state: Some(WorkState::Running),
                stage: None,
                next: Some("planner/p1 — finish draft".into()),
                blocked_by: None,
                decisions: Vec::new(),
                op_id: None,
                inbox_target_role: None,
                wake_policy: WakeTriggerPolicy::AutoAlwaysOn,
                next_role: None,
                trust_file: Some(trust_b.clone()),
            },
            2.0,
        )
        .unwrap();
        assert_eq!(self_running.wake, WakeOutcome::NotEvaluated);

        let running_delegate = handoff(
            &root_b,
            HandoffAction {
                task_id: "parity_task".into(),
                actor: "planner/p1".into(),
                msg: "Delegate while running".into(),
                expected_revision: None,
                state: Some(WorkState::Running),
                stage: None,
                next: Some("executor/e1 — implement tests".into()),
                blocked_by: None,
                decisions: Vec::new(),
                op_id: None,
                inbox_target_role: None,
                wake_policy: WakeTriggerPolicy::AutoAlwaysOn,
                next_role: None,
                trust_file: Some(trust_b.clone()),
            },
            2.0,
        )
        .unwrap();
        assert!(matches!(
            running_delegate.wake,
            WakeOutcome::Enqueued {
                ref target_role,
                ref session_id,
                hop_count: 2,
                ..
            } if target_role == "executor" && session_id == "executor/e1"
        ));

        let blocked_no_auto = handoff(
            &root_b,
            HandoffAction {
                task_id: "parity_task".into(),
                actor: "planner/p1".into(),
                msg: "Waiting on human decision".into(),
                expected_revision: None,
                state: Some(WorkState::Blocked),
                stage: None,
                next: Some("executor/e1 — resume after unblock".into()),
                blocked_by: Some("human approval".into()),
                decisions: Vec::new(),
                op_id: None,
                inbox_target_role: None,
                wake_policy: WakeTriggerPolicy::AutoAlwaysOn,
                next_role: None,
                trust_file: Some(trust_b.clone()),
            },
            2.0,
        )
        .unwrap();
        assert_eq!(blocked_no_auto.wake, WakeOutcome::NotEvaluated);

        // 6. Explicit wake_role shares the exact same policy and enqueues cleanly.
        let wake_a = wake_role(
            &root_a,
            WakeRoleAction {
                task_id: "parity_task".into(),
                actor: "solo/orbit-tui".into(),
                target_role: "executor".into(),
                summary: "Explicit wake".into(),
                ticket_prefix: None,
                trust_file: Some(trust_a.clone()),
            },
            2.0,
        )
        .unwrap();
        assert!(matches!(
            wake_a,
            WakeRoleOutcome::Enqueued {
                hop_count: 1,
                max_hops: 5,
                ..
            }
        ));

        let _ = fs::remove_dir_all(root_a.parent().unwrap());
        let _ = fs::remove_dir_all(root_b.parent().unwrap());
    }
}
