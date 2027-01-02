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
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::OrbitError;
use orbit_core::storage::{
    AcquireClaimRequest, AnswerCardRequest, DecisionV5Request, HandoffV5Request, JsonlDirStorage,
    NotifyV5Request, OpenCardRequest, OpenMode, ReleaseClaimRequest, SetStateV5Request, Storage,
};
use orbit_core::v4::reader::sha256_hex;
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::{WakeDecision, evaluate_wake_policy};
use orbit_core::v5::roles::{
    RoleRegistry, RoleScope, RoleSpec, RoleStatus, SeatKey, register_role_file,
    set_role_status_file,
};
use orbit_core::v5::schema::{
    AcpPermissionPolicy, CardStatus, ClaimRecordV5, DecisionCard, DecisionCardKind, ExecutionMode,
    InboxMessage, LivenessState, OrbitEvent, TaskStateV5, WorkState, check_actor,
};
pub use orbit_core::v5::sessions::SeatBindingExpectation;
use orbit_core::v5::sessions::{
    BindRoleRequest, SessionRecord, UnbindRoleRequest, bind_role, increment_task_hop_count,
    list_sessions, set_task_acp_permission_policy, set_task_execution_policy, unbind_role,
    unbind_role_with_action_checked,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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
    pub force: bool,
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

/// Parse the leading agent token of a `next` field / actor string into a dynamic
/// [`SeatKey`] (`<role>` or `<role>:<slot>`).
///
/// Handles legacy separators (`executor/e1`, `executor-1`, `executor–2`, `reviewer@host`)
/// by stripping the separator suffix when the full token is not itself a valid seat key
/// (so slot names containing `-` such as `executor:front-end` still parse verbatim).
/// Reserved identifiers (`human`, `user`, `all`, `system`) and invalid slugs return `None`.
pub fn infer_seat_from_next(next: &str) -> Option<SeatKey> {
    let first = next.split_whitespace().next()?;
    let cleaned =
        first.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '[' | ']'));
    let lower = cleaned.to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if let Ok(seat) = SeatKey::parse(&lower) {
        return Some(seat);
    }
    // Legacy composite tokens: strip at `/`, em/en dash, or `@` first, then `-`, then `:`.
    let stripped = lower.split(['/', '—', '–', '@']).next().unwrap_or(&lower);
    if let Ok(seat) = SeatKey::parse(stripped) {
        return Some(seat);
    }
    let stripped = stripped.split('-').next().unwrap_or(stripped);
    if let Ok(seat) = SeatKey::parse(stripped) {
        return Some(seat);
    }
    let stripped = stripped.split(':').next().unwrap_or(stripped);
    SeatKey::parse(stripped).ok()
}

/// Infer a dynamic Orbit role (any registered slug, e.g. `planner`, `executor`, `reviewer`,
/// `tracker`, `solo`, or a custom role) from the leading token of a `next` field or actor
/// string (e.g. `"executor/pi-1 — run tests"`).
pub fn infer_role_from_next(next: &str) -> Option<String> {
    infer_seat_from_next(next).map(|seat| seat.role)
}

/// Execute a canonical v5 handoff, optional inline decisions, and policy-governed wake evaluation.
pub fn handoff(
    root: &Path,
    req: HandoffAction,
    lock_timeout: f64,
) -> Result<HandoffOutcome, OrbitError> {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    let explicit_next = req.next.is_some() || req.next_role.is_some();
    let next_seat_norm = req
        .next_role
        .as_deref()
        .map(|r| {
            infer_seat_from_next(r)
                .map(|seat| seat.as_key())
                .ok_or_else(|| {
                    OrbitError::invalid(format!(
                        "invalid --next-role '{r}'; expected <role> or <role>:<slot>"
                    ))
                })
        })
        .transpose()?;
    // Validate ForceWake target BEFORE mutating storage so a failed `--wake` never leaves a
    // committed handoff behind (retries would otherwise duplicate it).
    if req.wake_policy == WakeTriggerPolicy::ForceWake && next_seat_norm.is_none() {
        let resolvable = match req.next.as_deref() {
            Some(n) => infer_seat_from_next(n).is_some(),
            None => infer_seat_from_next(&rw.get_task(&req.task_id)?.next).is_some(),
        };
        if !resolvable {
            return Err(OrbitError::invalid(
                "cannot infer target role for --wake; pass --next-role",
            ));
        }
    }
    let head_before = rw.get_task(&req.task_id)?.head_event_id;
    let expected_rev_provided = req.expected_revision.is_some();
    let effective_next = req.next.or_else(|| next_seat_norm.clone());
    let (mut cur, event) = rw.apply_handoff(HandoffV5Request {
        task_id: req.task_id.clone(),
        actor: req.actor.clone(),
        msg: req.msg.clone(),
        expected_revision: req.expected_revision,
        state: req.state,
        stage: req.stage,
        next: effective_next,
        blocked_by: req.blocked_by,
        evidence: Vec::new(),
        op_id: req.op_id.clone(),
        inbox_target_role: req.inbox_target_role,
    })?;

    // `op_id` replay: storage returned the original event without appending anything. Never
    // re-apply inline decisions, re-enqueue wake tickets, or re-increment `hop_count`.
    if cur.head_event_id == head_before {
        return Ok(HandoffOutcome {
            state: cur,
            event,
            wake: WakeOutcome::NotEvaluated,
        });
    }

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

    let inferred_target =
        next_seat_norm.or_else(|| infer_seat_from_next(&cur.next).map(|seat| seat.as_key()));
    let caller_seat = infer_seat_from_next(&req.actor);
    let caller_role = caller_seat.as_ref().map(|seat| seat.role.clone());
    let caller_seat_key = caller_seat.as_ref().map(|seat| seat.as_key());

    // Pre-injection race guard: when `caller_role` closes the task or hands ownership away
    // from itself (explicit `--next`/`--next-role` or CAS `--expected`), immediately retire
    // non-forced pending wake tickets queued for `(task_id, caller_role)` as `superseded`
    // BEFORE this turn finishes so `orbitd` never delivers a ghost wake after the role goes idle.
    // Preserves `force: true` wakes unless the task is closed, and never touches `in_flight` tickets.
    if let Some(ref role) = caller_role {
        let moved_ownership_away = inferred_target.as_deref() != caller_seat_key.as_deref()
            && (explicit_next || expected_rev_provided);
        if (cur.state.is_terminal() || moved_ownership_away)
            && let Err(e) = retire_pending_wakes_as_superseded(
                root,
                &rw,
                &cur.task_id,
                role,
                &event.id,
                &req.actor,
                &cur.seats,
                cur.state.is_terminal(),
                lock_timeout,
            )
        {
            eprintln!(
                "orbit-actions: failed to retire pending wakes for task '{}' role '{role}': {e}",
                cur.task_id
            );
        }
    }

    let wake = match req.wake_policy {
        WakeTriggerPolicy::NoWake => WakeOutcome::SkippedNoWake,
        WakeTriggerPolicy::AutoAlwaysOn => {
            // `running` progress notes must not re-fire a stale `next`: only an explicit
            // `--next` / `--next-role` delegation auto-wakes while the task is running.
            let state_allows = match cur.state {
                WorkState::Ready | WorkState::Review => true,
                WorkState::Running => explicit_next,
                _ => false,
            };
            let auto_target = if cur.execution_mode == ExecutionMode::AlwaysOn && state_allows {
                inferred_target.filter(|target| {
                    let same_seat = caller_seat_key.as_deref() == Some(target.as_str());
                    let same_bare_role =
                        !target.contains(':') && caller_role.as_deref() == Some(target.as_str());
                    !same_seat && !same_bare_role
                })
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
            let target_role = inferred_target.ok_or_else(|| {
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
    _trust_file: Option<&Path>,
    lock_timeout: f64,
) -> Result<WakeOutcome, OrbitError> {
    let mut eval_state = cur.clone();
    if let Ok(sessions) = list_sessions(root, Some(&cur.task_id)) {
        for s in sessions {
            eval_state.seats.insert(s.seat_key(), s.to_role_seat());
        }
    }
    match evaluate_wake_policy(&eval_state, target_role, true) {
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
                target_seat: Some(seat.session_id.clone()),
                kind: "wake".to_string(),
                summary: summary.to_string(),
                board_revision: cur.board_revision.clone(),
                origin_event_id: Some(event.id.clone()),
                op_id,
                force: false,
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

/// Explicitly request waking a target role (used by `orbit wake`, TUI `w` action, and `orbit-app`).
///
/// Shares the exact execution mode, hop-limit, and seat-liveness checks as `handoff`
/// and fails closed to a Human Gate Decision Card whenever preconditions are unmet.
pub fn wake_role(
    root: &Path,
    mut req: WakeRoleAction,
    lock_timeout: f64,
) -> Result<WakeRoleOutcome, OrbitError> {
    check_actor(&req.actor)?;
    let clean_summary = req.summary.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean_summary.is_empty() {
        return Err(OrbitError::invalid(
            "wake message (--msg) must not be empty",
        ));
    }
    if clean_summary.chars().count() > 1024 {
        return Err(OrbitError::invalid(
            "wake message (--msg) exceeds 1024-character limit",
        ));
    }
    req.summary = clean_summary;

    req.target_role = infer_seat_from_next(&req.target_role)
        .map(|seat| seat.as_key())
        .ok_or_else(|| {
            OrbitError::invalid(format!(
                "invalid target role '{}'; expected <role> or <role>:<slot>",
                req.target_role
            ))
        })?;
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
    let mut task = ro.get_task(&req.task_id)?;
    if task.state.is_terminal() {
        return Err(OrbitError::conflict(format!(
            "cannot wake role '{}' on closed task '{}' (state={})",
            req.target_role,
            task.task_id,
            task.state.as_str()
        )));
    }
    let sessions = list_sessions(root, Some(&req.task_id))?;
    // Sync freshest liveness from `.orbit/sessions.json` into our policy evaluation snapshot.
    for s in sessions {
        task.seats.insert(s.seat_key(), s.to_role_seat());
    }
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    match evaluate_wake_policy(&task, &req.target_role, true) {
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
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let ticket_seed = format!(
                "{}:{}:{}:{}:{}:{}:{}",
                req.task_id,
                target_role,
                task.board_revision,
                req.summary,
                req.force,
                std::process::id(),
                nonce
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
                    target_seat: Some(seat.session_id.clone()),
                    kind: "wake".to_string(),
                    summary: req.summary,
                    board_revision: task.board_revision,
                    origin_event_id: task.head_event_id,
                    op_id: None,
                    force: req.force,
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

/// Retire any non-terminal, non-`in_flight` pending `wake` tickets in `.orbit/inbox/<role>.jsonl`
/// for `task_id` by appending terminal `status: "superseded"` entries to `.orbit/daemon/effects.jsonl`.
///
/// Called synchronously during `handoff()` when `role` advances or closes a task, preventing
/// deferred wakes from firing as ghost replays once `role`'s current turn ends.
#[allow(clippy::too_many_arguments)]
fn retire_pending_wakes_as_superseded(
    root: &Path,
    storage: &JsonlDirStorage,
    task_id: &str,
    role: &str,
    superseding_event_id: &str,
    actor: &str,
    seats: &std::collections::BTreeMap<String, orbit_core::v5::schema::RoleSeat>,
    task_is_terminal: bool,
    lock_timeout: f64,
) -> Result<usize, OrbitError> {
    // Never collapse a sibling's explicit session ID to the bare role.
    let actor_key = infer_seat_from_next(actor).map(|s| s.as_key());
    let bound_session = actor_key
        .as_ref()
        .filter(|_| !actor.contains('/'))
        .and_then(|key| seats.get(key))
        .map(|binding| binding.session_id.as_str());
    let pending_tickets: Vec<orbit_core::effects::RetireWakeTicket> = storage
        .read_inbox(role)?
        .into_iter()
        .filter(|m| {
            (m.kind == "wake" || (task_is_terminal && m.kind == "notify"))
                && m.task_id == task_id
                && (task_is_terminal || !m.force)
                && (task_is_terminal
                    || m.target_seat
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .is_none_or(|seat| seat == actor || Some(seat) == bound_session))
        })
        .map(|m| orbit_core::effects::RetireWakeTicket {
            ticket_id: m.id,
            task_id: task_id.to_string(),
            target_role: role.to_string(),
        })
        .collect();
    if pending_tickets.is_empty() {
        return Ok(0);
    }
    orbit_core::effects::EffectJournal::retire_pending_wakes(
        root,
        &pending_tickets,
        actor,
        superseding_event_id,
        lock_timeout,
    )
}

/// Explicit non-owning `notify` ping action (RFC 0007).
///
/// `target` is required and must name an explicit `<role>` or `<role>:<slot>` seat key.
/// Unlike `handoff`, a notify NEVER transfers ownership (`state.next`, `state.state`, and
/// `state.stage` remain untouched).
#[derive(Debug, Clone)]
pub struct NotifyAction {
    pub task_id: String,
    pub actor: String,
    pub target: String,
    pub msg: String,
    pub force: bool,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyOutcome {
    Enqueued {
        ticket_id: String,
        target_role: String,
        target_seat: String,
        hop_count: u32,
        max_hops: u32,
        event_id: String,
    },
    HumanGateCard {
        reason_code: String,
        card_id: String,
        detail: String,
    },
}

/// Record a coalesced non-owning `notify` ping for `target` (`<role>` or `<role>:<slot>`).
///
/// Appends an `EventKind::Notify` audit event, evaluates the shared wake policy, and on
/// `Enqueue` appends an `InboxMessage { kind: "notify" }` to `.orbit/inbox/<base_role>.jsonl`
/// while incrementing `hop_count`. Never mutates `state.next`, `state.state`, or `state.stage`.
pub fn notify_seat(
    root: &Path,
    mut req: NotifyAction,
    lock_timeout: f64,
) -> Result<NotifyOutcome, OrbitError> {
    check_actor(&req.actor)?;
    if req.target.trim().is_empty() {
        return Err(OrbitError::invalid(
            "notify requires an explicit --to <role> or <role>:<slot> target",
        ));
    }
    let target_seat = infer_seat_from_next(&req.target).ok_or_else(|| {
        OrbitError::invalid(format!(
            "invalid notify target '{}'; expected <role> or <role>:<slot>",
            req.target
        ))
    })?;
    req.target = target_seat.as_key();
    let clean_summary = req.msg.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean_summary.is_empty() {
        return Err(OrbitError::invalid(
            "notify message (--msg) must not be empty",
        ));
    }
    if clean_summary.chars().count() > 1024 {
        return Err(OrbitError::invalid(
            "notify message (--msg) exceeds 1024-character limit",
        ));
    }
    req.msg = clean_summary;

    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
    let initial_task = ro.get_task(&req.task_id)?;
    if initial_task.state.is_terminal() {
        return Err(OrbitError::conflict(format!(
            "cannot notify target '{}' on closed task '{}' (state={})",
            req.target,
            initial_task.task_id,
            initial_task.state.as_str()
        )));
    }
    let sessions = list_sessions(root, Some(&req.task_id))?;

    // Guard against self-notify BEFORE writing `EventKind::Notify`: compare by resolved
    // `seat_key` / `session_id` so sibling slots (`executor:backend` -> `executor:ui`) still
    // work while same-seat self-pings fail cleanly with exit 2.
    let caller_seat = infer_seat_from_next(&req.actor);
    let caller_seat_key = caller_seat.as_ref().map(|s| s.as_key());
    let mut preview_seats = initial_task.seats.clone();
    for s in &sessions {
        preview_seats.insert(s.seat_key(), s.to_role_seat());
    }
    let resolved_target_seat = if let Some(exact) = preview_seats.get(&req.target) {
        Some(exact)
    } else if !req.target.contains(':') {
        let role_matches: Vec<&orbit_core::v5::schema::RoleSeat> = preview_seats
            .values()
            .filter(|s| s.role == req.target)
            .collect();
        match role_matches.as_slice() {
            [only] => Some(*only),
            many => {
                let live_only: Vec<&orbit_core::v5::schema::RoleSeat> = many
                    .iter()
                    .copied()
                    .filter(|s| s.liveness == LivenessState::Live)
                    .collect();
                if live_only.len() == 1 {
                    Some(live_only[0])
                } else {
                    None
                }
            }
        }
    } else {
        None
    };
    let is_self_notify = caller_seat_key.as_deref() == Some(req.target.as_str())
        || resolved_target_seat.is_some_and(|seat| {
            seat.session_id.eq_ignore_ascii_case(&req.actor)
                || caller_seat_key
                    .as_deref()
                    .is_some_and(|ck| ck == seat.seat_key())
        });
    if is_self_notify {
        let mut details = Map::new();
        details.insert(
            "code".to_string(),
            serde_json::json!("notify_self_forbidden"),
        );
        details.insert("actor".to_string(), serde_json::json!(req.actor));
        details.insert("target".to_string(), serde_json::json!(req.target));
        return Err(OrbitError::invalid(format!(
            "cannot notify self: target '{}' resolves to caller '{}'",
            req.target, req.actor
        ))
        .with_details(details));
    }

    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    let head_before = initial_task.head_event_id.clone();
    let (mut task, event) = rw.apply_notify(NotifyV5Request {
        task_id: req.task_id.clone(),
        actor: req.actor.clone(),
        target: req.target.clone(),
        msg: req.msg.clone(),
        op_id: req.op_id.clone(),
    })?;
    // Sync freshest liveness from `.orbit/sessions.json` into the post-notify policy snapshot
    // without overwriting sibling seats (`<role>:<slot>` keyed entries stay distinct).
    for s in sessions {
        task.seats.insert(s.seat_key(), s.to_role_seat());
    }
    // `op_id` replay returned the original Notify event without mutating state; never enqueue
    // a duplicate inbox ticket.
    if req.op_id.is_some() && task.head_event_id == head_before {
        let (target_role, target_seat) = match SeatKey::parse(&req.target) {
            Ok(sk) => match task.seats.get(&sk.as_key()) {
                Some(seat) => (seat.role.clone(), seat.session_id.clone()),
                None => (sk.role.clone(), String::new()),
            },
            Err(_) => (req.target.clone(), String::new()),
        };
        return Ok(NotifyOutcome::Enqueued {
            ticket_id: format!("notify_{}", event.id),
            target_role,
            target_seat,
            hop_count: task.hop_count,
            max_hops: task.max_hops,
            event_id: event.id,
        });
    }

    match evaluate_wake_policy(&task, &req.target, true) {
        WakeDecision::SkipManual => {
            let detail = "Task is in manual mode; enable always-on first".to_string();
            let (_st, card) = rw.open_card(OpenCardRequest {
                task_id: req.task_id.clone(),
                actor: req.actor.clone(),
                slice_id: None,
                title: format!("Notify gate (manual_mode) for target '{}'", req.target),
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
            Ok(NotifyOutcome::HumanGateCard {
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
                actor: req.actor.clone(),
                slice_id: None,
                title: format!("Notify gate ({reason_code}) for target '{}'", req.target),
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
            Ok(NotifyOutcome::HumanGateCard {
                reason_code: reason_code.to_string(),
                card_id: card.id,
                detail: prompt,
            })
        }
        WakeDecision::Enqueue { target_role, seat } => {
            let ticket_id = format!("notify_{}", event.id);
            rw.append_inbox(
                &target_role,
                InboxMessage {
                    id: ticket_id.clone(),
                    ts: now_board_timestamp(),
                    task_id: req.task_id.clone(),
                    slice_id: None,
                    from_actor: req.actor.clone(),
                    target_role: target_role.clone(),
                    target_seat: Some(seat.session_id.clone()),
                    kind: "notify".to_string(),
                    summary: req.msg.clone(),
                    board_revision: task.board_revision.clone(),
                    origin_event_id: Some(event.id.clone()),
                    op_id: req.op_id.clone(),
                    force: req.force,
                },
            )?;
            let updated = increment_task_hop_count(root, &req.task_id, lock_timeout)?;
            Ok(NotifyOutcome::Enqueued {
                ticket_id,
                target_role,
                target_seat: seat.session_id,
                hop_count: updated.hop_count,
                max_hops: updated.max_hops,
                event_id: event.id,
            })
        }
    }
}

/// Explicit safe seat retirement request (RFC 0007).
#[derive(Debug, Clone)]
pub struct RetireSeatAction {
    pub task_id: String,
    pub actor: String,
    pub seat: String,
    pub new_next: Option<String>,
    pub release_claims: bool,
    pub force: bool,
}

#[derive(Debug, Clone)]
pub struct RetireSeatOutcome {
    pub task_id: String,
    pub seat_key: String,
    pub session_id: String,
    pub removed: SessionRecord,
    pub new_next: Option<String>,
    pub released_claim_ids: Vec<String>,
    pub cancelled_wakes: usize,
    pub event_id: Option<String>,
    pub state: TaskStateV5,
}

/// Determine whether `state.next` still points at the retiring seat (exact seat key, its
/// session id, or its base role when it is the last live seat of that role).
fn next_points_to_retiring_seat(
    state: &TaskStateV5,
    seat_key: &SeatKey,
    seat: &SessionRecord,
    sessions: &[SessionRecord],
) -> bool {
    let next = state.next.trim();
    if next.is_empty() {
        return false;
    }
    let seat_key_str = seat_key.as_key();
    let session_lower = seat.session_id.to_ascii_lowercase();
    let first = next
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let first_cleaned =
        first.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '[' | ']'));
    if first_cleaned == seat_key_str || first_cleaned == session_lower {
        return true;
    }
    let Some(token) = infer_seat_from_next(next) else {
        return false;
    };
    if token.as_key() == seat_key_str {
        return true;
    }
    if token.role == seat_key.role && token.slot.is_none() {
        let other_live = sessions.iter().any(|s| {
            s.task_id == state.task_id
                && s.role == seat_key.role
                && s.seat_key() != seat_key_str
                && s.liveness == LivenessState::Live
        });
        return !other_live;
    }
    false
}

/// Safely retire a bound seat: refuses a stale `Next` owner unless `new_next`/`force` is given,
/// refuses active claims unless `release_claims`/`force` is given, cancels queued non-forced
/// `wake`/`notify` tickets for the seat as `superseded` (`seat_retired`), unbinds from
/// `sessions.json`/`state.seats`, and emits a `SeatUpdated` event with `action: "retired"`.
pub fn retire_seat(
    root: &Path,
    req: RetireSeatAction,
    lock_timeout: f64,
) -> Result<RetireSeatOutcome, OrbitError> {
    retire_seat_checked(root, req, None, None, lock_timeout)
}

/// Safely retire a bound seat only if its current `session_id` still matches `expected_session_id`.
/// Protects interactive callers (such as `orbit-tui` confirmation modals) from retiring,
/// releasing claims for, or terminating a newly rebound replacement seat.
pub fn retire_seat_for_session(
    root: &Path,
    req: RetireSeatAction,
    expected_session_id: &str,
    lock_timeout: f64,
) -> Result<RetireSeatOutcome, OrbitError> {
    retire_seat_checked(root, req, Some(expected_session_id), None, lock_timeout)
}

/// Safely retire a bound seat only if its exact binding identity (`session_id`, `transport`,
/// `handle`, `termd_generation`) still matches `expected` atomically under lock. Protects
/// against both different-session rebinds and same-`session_id` `--replace` handle swaps.
pub fn retire_seat_for_binding(
    root: &Path,
    req: RetireSeatAction,
    expected: &SeatBindingExpectation,
    lock_timeout: f64,
) -> Result<RetireSeatOutcome, OrbitError> {
    retire_seat_checked(
        root,
        req,
        Some(expected.session_id.as_str()),
        Some(expected),
        lock_timeout,
    )
}

fn retire_seat_checked(
    root: &Path,
    req: RetireSeatAction,
    expected_session_id: Option<&str>,
    expected_binding: Option<&SeatBindingExpectation>,
    lock_timeout: f64,
) -> Result<RetireSeatOutcome, OrbitError> {
    check_actor(&req.actor)?;
    let seat_key = SeatKey::parse(&req.seat)?;
    let seat_key_str = seat_key.as_key();

    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
    let state = ro.get_task(&req.task_id)?;
    let sessions = list_sessions(root, Some(&req.task_id))?;
    let seat = sessions
        .iter()
        .find(|s| s.task_id == req.task_id && s.seat_key() == seat_key_str)
        .or_else(|| {
            if seat_key.slot.is_some() || expected_binding.is_some() {
                return None;
            }
            let matching: Vec<&SessionRecord> = sessions
                .iter()
                .filter(|s| s.task_id == req.task_id && s.role == seat_key.role)
                .collect();
            if matching.len() == 1 {
                Some(matching[0])
            } else {
                None
            }
        })
        .cloned()
        .ok_or_else(|| {
            let mut details = Map::new();
            details.insert("code".to_string(), serde_json::json!("seat_unbound"));
            details.insert("seat_key".to_string(), serde_json::json!(seat_key_str));
            OrbitError::invalid(format!(
                "seat '{seat_key_str}' on task '{}' is not currently bound",
                req.task_id
            ))
            .with_details(details)
        })?;

    if let Some(exp) = expected_binding
        && !exp.matches(&seat)
    {
        let mut details = Map::new();
        details.insert("code".to_string(), serde_json::json!("binding_mismatch"));
        details.insert("task_id".to_string(), serde_json::json!(req.task_id));
        details.insert("seat_key".to_string(), serde_json::json!(seat_key_str));
        details.insert(
            "expected_session_id".to_string(),
            serde_json::json!(exp.session_id),
        );
        details.insert(
            "actual_session_id".to_string(),
            serde_json::json!(seat.session_id),
        );
        details.insert("expected_handle".to_string(), serde_json::json!(exp.handle));
        details.insert("actual_handle".to_string(), serde_json::json!(seat.handle));
        return Err(OrbitError::conflict(format!(
            "seat '{seat_key_str}' on task '{}' binding changed (now {} / {} / {:?} gen {:?}); refresh and reconfirm",
            req.task_id,
            seat.session_id,
            seat.transport.as_str(),
            seat.handle,
            seat.termd_generation
        ))
        .with_details(details));
    }

    if let Some(expected) = expected_session_id
        && seat.session_id != expected
    {
        let mut details = Map::new();
        details.insert("code".to_string(), serde_json::json!("session_mismatch"));
        details.insert("task_id".to_string(), serde_json::json!(req.task_id));
        details.insert("seat_key".to_string(), serde_json::json!(seat_key_str));
        details.insert(
            "expected_session_id".to_string(),
            serde_json::json!(expected),
        );
        details.insert(
            "actual_session_id".to_string(),
            serde_json::json!(seat.session_id),
        );
        return Err(OrbitError::conflict(format!(
            "seat '{seat_key_str}' on task '{}' is now bound to '{}', not '{expected}'; refresh and reconfirm",
            req.task_id, seat.session_id
        ))
        .with_details(details));
    }

    // 1. Stale-`Next` guard (never auto-reassign to another agent).
    let next_update: Option<String> = if next_points_to_retiring_seat(
        &state, &seat_key, &seat, &sessions,
    ) {
        if let Some(next_target) = req
            .new_next
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            Some(next_target.to_string())
        } else if req.force {
            Some(format!("human — reassign after {seat_key_str} retired"))
        } else {
            let mut details = Map::new();
            details.insert("code".to_string(), serde_json::json!("seat_owns_next"));
            details.insert("task_id".to_string(), serde_json::json!(req.task_id));
            details.insert("seat_key".to_string(), serde_json::json!(seat_key_str));
            details.insert("next".to_string(), serde_json::json!(state.next));
            return Err(OrbitError::conflict(format!(
                "seat '{seat_key_str}' still owns task.next (\"{}\"); pass --next <target> or --force to reset to human",
                state.next
            ))
            .with_details(details));
        }
    } else {
        None
    };

    // 2. Active-claim guard (read-only validation BEFORE mutating anything).
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
    let claims: Vec<ClaimRecordV5> = rw
        .list_claims()?
        .into_iter()
        .filter(|c| {
            c.task == req.task_id
                && (c.session == seat.session_id
                    || (expected_session_id.is_none() && c.session == seat_key_str))
        })
        .collect();
    if !claims.is_empty() && !(req.release_claims || req.force) {
        let claim_ids: Vec<&str> = claims.iter().map(|c| c.claim_id.as_str()).collect();
        let mut details = Map::new();
        details.insert("code".to_string(), serde_json::json!("seat_holds_claims"));
        details.insert("task_id".to_string(), serde_json::json!(req.task_id));
        details.insert("seat_key".to_string(), serde_json::json!(seat_key_str));
        details.insert("claims".to_string(), serde_json::json!(claim_ids));
        return Err(OrbitError::conflict(format!(
            "seat '{seat_key_str}' holds active claims ({}); pass --release-claims or --force to release them",
            claim_ids.join(", ")
        ))
        .with_details(details));
    }

    // 3. Unbind + emit SeatUpdated `action: "retired"` (atomically applying `new_next` and,
    // when `expected_session_id` / `expected_binding` is set, enforcing lock-protected identity
    // before any claim release, card dismissal, or wake cancellation runs).
    let removed = unbind_role_with_action_checked(
        root,
        UnbindRoleRequest {
            task_id: req.task_id.clone(),
            role: seat_key_str.clone(),
            session_id: Some(seat.session_id.clone()),
            force: expected_session_id.is_none() && expected_binding.is_none() && req.force,
        },
        "retired",
        next_update.as_deref(),
        Some(&req.actor),
        expected_binding,
        lock_timeout,
    )?;

    // 3a. Release claims belonging strictly to the removed binding.
    let mut released_claim_ids = Vec::new();
    for claim in &claims {
        rw.release_claim(ReleaseClaimRequest {
            claim_id: claim.claim_id.clone(),
            session: claim.session.clone(),
            force: false,
        })?;
        released_claim_ids.push(claim.claim_id.clone());
    }

    // 3b. Dismiss any pending `daemon:seat_crashed` Decision Card scoped to the retired seat
    // so stale wake-gate cards do not linger after the seat is explicitly retired.
    let seat_tag = format!("seat:{seat_key_str}");
    if !state.state.is_terminal() {
        for card in state.cards.iter().filter(|c| {
            c.status == CardStatus::Pending
                && c.context_refs.iter().any(|r| r == "daemon:seat_crashed")
                && c.context_refs.iter().any(|r| r == &seat_tag)
        }) {
            let _ = rw.answer_card(AnswerCardRequest {
                task_id: req.task_id.clone(),
                card_id: card.id.clone(),
                actor: req.actor.clone(),
                status: CardStatus::Dismissed,
                value: serde_json::json!(null),
                note: Some("seat retired".to_string()),
                op_id: None,
            });
        }
    }
    let updated_state = JsonlDirStorage::open(root, OpenMode::ReadOnly)?.get_task(&req.task_id)?;
    let event_id = updated_state.head_event_id.clone();

    // 4. Cancel queued non-forced wake/notify tickets for this seat (never touches in_flight).
    let other_seats_same_role = sessions.iter().any(|s| {
        s.task_id == req.task_id && s.role == seat_key.role && s.seat_key() != seat_key_str
    });
    let pending_tickets: Vec<orbit_core::effects::RetireWakeTicket> = rw
        .read_inbox(&seat_key.role)?
        .into_iter()
        .filter(|m| {
            matches!(m.kind.as_str(), "wake" | "notify")
                && m.task_id == req.task_id
                && !m.force
                && match m
                    .target_seat
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(ts) => ts == removed.session_id || ts == seat_key_str,
                    None => !other_seats_same_role,
                }
        })
        .map(|m| orbit_core::effects::RetireWakeTicket {
            ticket_id: m.id,
            task_id: req.task_id.clone(),
            target_role: seat_key.role.clone(),
        })
        .collect();
    let cancelled_wakes = if pending_tickets.is_empty() {
        0
    } else {
        let superseding = event_id
            .clone()
            .unwrap_or_else(|| format!("seat_retired_{seat_key_str}"));
        orbit_core::effects::EffectJournal::retire_pending_wakes_with_reason(
            root,
            &pending_tickets,
            &req.actor,
            &superseding,
            "seat_retirement",
            "seat_retired",
            lock_timeout,
        )?
    };

    Ok(RetireSeatOutcome {
        task_id: req.task_id,
        seat_key: seat_key_str,
        session_id: removed.session_id.clone(),
        removed,
        new_next: next_update,
        released_claim_ids,
        cancelled_wakes,
        event_id,
        state: updated_state,
    })
}

/// Role-registry action request for registering/updating a `ROLE.md` definition.
#[derive(Debug, Clone)]
pub struct RegisterRoleAction {
    pub scope: RoleScope,
    pub task_id: Option<String>,
    pub global_roles_dir: Option<PathBuf>,
    pub id: String,
    pub description: String,
    pub brief: String,
}

/// Role-registry action request for retiring/restoring a `ROLE.md` definition.
#[derive(Debug, Clone)]
pub struct RoleStatusAction {
    pub scope: RoleScope,
    pub task_id: Option<String>,
    pub global_roles_dir: Option<PathBuf>,
    pub id: String,
}

/// List active (or all) roles from the 4-layer `ROLE.md` registry.
pub fn list_roles(
    root: &Path,
    task_id: Option<&str>,
    global_roles_dir: Option<&Path>,
    include_retired: bool,
) -> Result<Vec<RoleSpec>, OrbitError> {
    let reg = RoleRegistry::load_with_global_dir(root, task_id, global_roles_dir)?;
    Ok(reg.list(include_retired).into_iter().cloned().collect())
}

/// Show a single role from the 4-layer `ROLE.md` registry.
pub fn show_role(
    root: &Path,
    task_id: Option<&str>,
    global_roles_dir: Option<&Path>,
    id: &str,
) -> Result<RoleSpec, OrbitError> {
    let reg = RoleRegistry::load_with_global_dir(root, task_id, global_roles_dir)?;
    let key = id.trim().to_ascii_lowercase();
    reg.get(&key).cloned().ok_or_else(|| {
        let mut details = Map::new();
        details.insert("code".to_string(), serde_json::json!("role_not_registered"));
        details.insert("role".to_string(), serde_json::json!(key));
        OrbitError::invalid(format!("role '{id}' is not registered")).with_details(details)
    })
}

/// Register or update a role's `ROLE.md` definition in the requested writable scope.
pub fn register_role(root: &Path, req: RegisterRoleAction) -> Result<RoleSpec, OrbitError> {
    register_role_file(
        root,
        req.scope,
        req.task_id.as_deref(),
        req.global_roles_dir.as_deref(),
        &req.id,
        &req.description,
        &req.brief,
    )
}

/// Soft-retire a role (`status: retired`) in the requested writable scope.
pub fn retire_role(root: &Path, req: RoleStatusAction) -> Result<RoleSpec, OrbitError> {
    set_role_status_file(
        root,
        req.scope,
        req.task_id.as_deref(),
        req.global_roles_dir.as_deref(),
        &req.id,
        RoleStatus::Retired,
    )
}

/// Restore a previously retired role (`status: active`) in the requested writable scope.
pub fn restore_role(root: &Path, req: RoleStatusAction) -> Result<RoleSpec, OrbitError> {
    set_role_status_file(
        root,
        req.scope,
        req.task_id.as_deref(),
        req.global_roles_dir.as_deref(),
        &req.id,
        RoleStatus::Active,
    )
}

/// Bind a human-controlled session to `(task_id, role)`.
pub fn bind_seat(
    root: &Path,
    req: BindRoleRequest,
    lock_timeout: f64,
) -> Result<SessionRecord, OrbitError> {
    bind_role(root, req, lock_timeout)
}

/// Bind a human-controlled `native_termd` session while persisting its authoritative `termd_generation`.
pub fn bind_seat_with_generation(
    root: &Path,
    req: BindRoleRequest,
    termd_generation: Option<u64>,
    lock_timeout: f64,
) -> Result<SessionRecord, OrbitError> {
    orbit_core::v5::sessions::bind_role_with_generation(root, req, termd_generation, lock_timeout)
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
                force: false,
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
    #[test]
    fn retire_pending_wakes_surfaces_oversized_inbox_error() {
        let (root, _trust) = temp_root("oversized-inbox");
        seed_task(&root, "wake_task");
        let inbox = root.join(".orbit/inbox/executor.jsonl");
        fs::create_dir_all(inbox.parent().unwrap()).unwrap();
        let f = fs::File::create(&inbox).unwrap();
        f.set_len(33 * 1024 * 1024).unwrap();
        drop(f);
        let rw = JsonlDirStorage::open(&root, OpenMode::ReadOnly).unwrap();
        let err = retire_pending_wakes_as_superseded(
            &root,
            &rw,
            "wake_task",
            "executor",
            "ev_000001_wake",
            "planner/p1",
            &Default::default(),
            false,
            2.0,
        )
        .expect_err("oversized inbox must surface an explicit error");
        assert!(
            err.to_string().contains("maximum safe size"),
            "unexpected error: {err}"
        );
        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn retire_seat_dismisses_scoped_crash_card_only() {
        let (root, _trust) = temp_root("retire-crash-card");
        seed_task(&root, "retire_card_task");
        bind_seat(
            &root,
            BindRoleRequest {
                task_id: "retire_card_task".into(),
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
                replace: true,
                liveness_override: None,
            },
            2.0,
        )
        .unwrap();

        let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        rw.open_card(OpenCardRequest {
            task_id: "retire_card_task".into(),
            actor: "solo/orbitd".into(),
            slice_id: None,
            title: "Wake gate (seat_crashed) for executor".into(),
            prompt: "executor/e1 crashed".into(),
            context_refs: vec!["daemon:seat_crashed".into(), "seat:executor".into()],
            kind: DecisionCardKind::Confirm {
                default: Some(false),
                confirm_label: None,
                cancel_label: None,
            },
            timeout_at: None,
            op_id: None,
        })
        .unwrap();
        rw.open_card(OpenCardRequest {
            task_id: "retire_card_task".into(),
            actor: "solo/orbitd".into(),
            slice_id: None,
            title: "Wake gate (seat_crashed) for planner".into(),
            prompt: "planner/p1 crashed".into(),
            context_refs: vec!["daemon:seat_crashed".into(), "seat:planner".into()],
            kind: DecisionCardKind::Confirm {
                default: Some(false),
                confirm_label: None,
                cancel_label: None,
            },
            timeout_at: None,
            op_id: None,
        })
        .unwrap();
        drop(rw);

        let outcome = retire_seat(
            &root,
            RetireSeatAction {
                task_id: "retire_card_task".into(),
                seat: "executor".into(),
                actor: "solo/orbit-tui".into(),
                new_next: None,
                release_claims: true,
                force: true,
            },
            2.0,
        )
        .unwrap();
        assert_eq!(outcome.seat_key, "executor");
        assert_eq!(outcome.state.cards.len(), 2);
        assert_eq!(outcome.state.cards[0].status, CardStatus::Dismissed);
        assert_eq!(
            outcome.state.cards[0]
                .response
                .as_ref()
                .and_then(|r| r.note.as_deref()),
            Some("seat retired")
        );
        assert_eq!(outcome.state.cards[1].status, CardStatus::Pending);

        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn retire_seat_for_session_rejects_rebound_seat_and_preserves_claims() {
        let (root, _trust) = temp_root("retire-session-mismatch");
        seed_task(&root, "rebind_task");
        bind_seat_with_generation(
            &root,
            BindRoleRequest {
                task_id: "rebind_task".into(),
                role: "executor".into(),
                session_id: "executor/session_a".into(),
                harness: Some("pi".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_a".into()),
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            Some(1),
            2.0,
        )
        .unwrap();

        // Seat is rebound from session_a -> session_b while confirmation modal is open, and
        // session_b acquires an active claim.
        bind_seat_with_generation(
            &root,
            BindRoleRequest {
                task_id: "rebind_task".into(),
                role: "executor".into(),
                session_id: "executor/session_b".into(),
                harness: Some("pi".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_b".into()),
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            Some(2),
            2.0,
        )
        .unwrap();

        let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        let claim = rw
            .acquire_claim(orbit_core::storage::AcquireClaimRequest {
                task_id: "rebind_task".into(),
                slice_id: None,
                session: "executor/session_b".into(),
                resources: vec!["shared/test".into()],
                job: "held by B".into(),
                pid: Some(std::process::id()),
                host: None,
                ttl_seconds: Some(300),
            })
            .unwrap();
        drop(rw);

        // Confirming stale session_a must fail with conflict and leave session_b + its claim intact.
        let err = retire_seat_for_session(
            &root,
            RetireSeatAction {
                task_id: "rebind_task".into(),
                seat: "executor".into(),
                actor: "solo/orbit-tui".into(),
                new_next: None,
                release_claims: true,
                force: true,
            },
            "executor/session_a",
            2.0,
        )
        .expect_err("stale session_a retirement must fail closed");
        assert_eq!(err.code, 3);
        assert!(err.message.contains("executor/session_b"));

        let sessions = list_sessions(&root, Some("rebind_task")).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "executor/session_b");
        assert_eq!(sessions[0].handle.as_deref(), Some("termd://term_b"));

        let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly).unwrap();
        let claims = ro.list_claims().unwrap();
        assert!(
            claims.iter().any(|c| c.claim_id == claim.claim_id),
            "session_b claim must remain intact after rejected stale retirement"
        );

        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn retire_seat_for_binding_rejects_same_session_id_handle_swap_and_preserves_claims() {
        let (root, _trust) = temp_root("retire-same-id-swap");
        seed_task(&root, "swap_task");
        let original = bind_seat_with_generation(
            &root,
            BindRoleRequest {
                task_id: "swap_task".into(),
                role: "executor".into(),
                session_id: "executor/same_id".into(),
                harness: Some("pi".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_a".into()),
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            Some(1),
            2.0,
        )
        .unwrap();
        let expected = SeatBindingExpectation::from_record(&original);

        // Same-session_id `--replace` onto a new native termd handle (`term_b`).
        bind_seat_with_generation(
            &root,
            BindRoleRequest {
                task_id: "swap_task".into(),
                role: "executor".into(),
                session_id: "executor/same_id".into(),
                harness: Some("pi".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_b".into()),
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            Some(2),
            2.0,
        )
        .unwrap();

        let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        let claim = rw
            .acquire_claim(orbit_core::storage::AcquireClaimRequest {
                task_id: "swap_task".into(),
                slice_id: None,
                session: "executor/same_id".into(),
                resources: vec!["shared/swap".into()],
                job: "held by term_b".into(),
                pid: Some(std::process::id()),
                host: None,
                ttl_seconds: Some(300),
            })
            .unwrap();
        drop(rw);

        let err = retire_seat_for_binding(
            &root,
            RetireSeatAction {
                task_id: "swap_task".into(),
                seat: "executor".into(),
                actor: "solo/orbit-tui".into(),
                new_next: None,
                release_claims: true,
                force: true,
            },
            &expected,
            2.0,
        )
        .expect_err("same-session_id replacement onto term_b must fail closed");
        assert_eq!(err.code, 3);
        assert!(err.message.contains("term_b"));

        let sessions = list_sessions(&root, Some("swap_task")).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].handle.as_deref(), Some("termd://term_b"));

        let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly).unwrap();
        assert!(
            ro.list_claims()
                .unwrap()
                .iter()
                .any(|c| c.claim_id == claim.claim_id),
            "claim held by replacement term_b must remain intact"
        );

        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn retire_seat_for_binding_rejects_moved_slot_with_same_session_and_handle() {
        let (root, _trust) = temp_root("retire-moved-slot");
        seed_task(&root, "move_task");
        let original = bind_seat_with_generation(
            &root,
            BindRoleRequest {
                task_id: "move_task".into(),
                role: "executor".into(),
                session_id: "executor/moved".into(),
                harness: Some("pi".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_m".into()),
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            Some(1),
            2.0,
        )
        .unwrap();
        let expected = SeatBindingExpectation::from_record(&original);
        assert_eq!(expected.seat_key, "executor");

        // Unbind bare `executor` and rebind the exact same session/transport/handle/generation
        // onto `executor:2` as the sole remaining executor seat.
        unbind_seat(
            &root,
            UnbindRoleRequest {
                task_id: "move_task".into(),
                role: "executor".into(),
                session_id: Some("executor/moved".into()),
                force: true,
            },
            2.0,
        )
        .unwrap();
        bind_seat_with_generation(
            &root,
            BindRoleRequest {
                task_id: "move_task".into(),
                role: "executor:2".into(),
                session_id: "executor/moved".into(),
                harness: Some("pi".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_m".into()),
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            Some(1),
            2.0,
        )
        .unwrap();

        let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        let claim = rw
            .acquire_claim(orbit_core::storage::AcquireClaimRequest {
                task_id: "move_task".into(),
                slice_id: None,
                session: "executor/moved".into(),
                resources: vec!["shared/moved".into()],
                job: "held on executor:2".into(),
                pid: Some(std::process::id()),
                host: None,
                ttl_seconds: Some(300),
            })
            .unwrap();
        drop(rw);

        // Stale confirmation targeting bare `executor` MUST NOT fall back to `executor:2`.
        let err = retire_seat_for_binding(
            &root,
            RetireSeatAction {
                task_id: "move_task".into(),
                seat: "executor".into(),
                actor: "solo/orbit-tui".into(),
                new_next: None,
                release_claims: true,
                force: true,
            },
            &expected,
            2.0,
        )
        .expect_err("stale bare executor confirmation must not retire executor:2");
        assert!(err.message.contains("not currently bound"));

        let sessions = list_sessions(&root, Some("move_task")).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].seat_key(), "executor:2");
        let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly).unwrap();
        assert!(
            ro.list_claims()
                .unwrap()
                .iter()
                .any(|c| c.claim_id == claim.claim_id),
            "claim held on executor:2 must remain intact"
        );

        let _ = fs::remove_dir_all(root.parent().unwrap());
    }
}
