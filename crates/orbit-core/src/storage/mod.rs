//! Pluggable synchronous storage trait, shared domain transition engine,
//! `InMemoryStorage`, and primary GPFS/NFS/Windows-safe `JsonlDirStorage`.

pub mod jsonl_dir;
pub mod memory;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::{Value, json};

use crate::OrbitError;
use crate::common::{check_task, sanitize_line, sha256_hex};
use crate::model::{ClaimItem, GlobalStatus, STATUS_SCHEMA_VERSION, TaskStatus, TaskSummary};
use crate::v5::dag::{
    ReadyItem, ready_slices as dag_ready_slices, ready_tasks as dag_ready_tasks,
    validate_slice_dag, validate_task_dag,
};
use crate::v5::schema::{
    CardResponse, CardStatus, ClaimRecordV5, ClaimsFileV5, DecisionCard, DecisionCardKind, DepEdge,
    EventKind, ExecutionMode, InboxMessage, OrbitEvent, SliceOutcome, TaskMode, TaskSlice,
    TaskStateV5, V5_SCHEMA_VERSION, WorkState, check_actor, check_resource_namespace,
    check_role_name, check_slice_id, resources_overlap, sanitize_msg,
};
use crate::v5::{evaluate_pid_liveness, now_board_timestamp};

pub use jsonl_dir::JsonlDirStorage;
pub use memory::InMemoryStorage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone)]
pub struct CreateTaskRequest {
    pub task_id: String,
    pub goal: String,
    pub mode: TaskMode,
    pub execution_mode: ExecutionMode,
    pub stage: String,
    pub workspace: String,
    pub planner: String,
    pub owner: String,
    pub executors: String,
    pub reviewer: String,
    pub next: String,
    pub write_scope: String,
    pub acceptance: String,
    pub acceptance_check: String,
    pub dependencies: String,
    pub depends_on: Vec<DepEdge>,
    pub actor: String,
    pub op_id: Option<String>,
}

impl CreateTaskRequest {
    pub fn simple(
        task_id: impl Into<String>,
        goal: impl Into<String>,
        actor: impl Into<String>,
    ) -> Self {
        let actor_str = actor.into();
        Self {
            task_id: task_id.into(),
            goal: goal.into(),
            mode: TaskMode::Cowork,
            execution_mode: ExecutionMode::AlwaysOn,
            stage: "single_stage".to_string(),
            workspace: "(current workspace)".to_string(),
            planner: actor_str.clone(),
            owner: String::new(),
            executors: String::new(),
            reviewer: "(optional)".to_string(),
            next: format!("{actor_str} — define plan"),
            write_scope: String::new(),
            acceptance: String::new(),
            acceptance_check: String::new(),
            dependencies: String::new(),
            depends_on: Vec::new(),
            actor: actor_str,
            op_id: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HandoffV5Request {
    pub task_id: String,
    pub actor: String,
    pub msg: String,
    pub expected_revision: Option<String>,
    pub state: Option<WorkState>,
    pub stage: Option<String>,
    pub next: Option<String>,
    pub blocked_by: Option<String>,
    pub evidence: Vec<String>,
    pub op_id: Option<String>,
    pub inbox_target_role: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DecisionV5Request {
    pub task_id: String,
    pub actor: String,
    pub msg: String,
    pub expected_revision: Option<String>,
    pub kind: Option<String>,
    pub evidence: Vec<String>,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SetStateV5Request {
    pub task_id: String,
    pub actor: String,
    pub state: WorkState,
    pub expected_revision: Option<String>,
    pub next: Option<String>,
    pub blocked_by: Option<String>,
    pub msg: Option<String>,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct UpsertSliceRequest {
    pub task_id: String,
    pub slice_id: String,
    pub title: Option<String>,
    pub actor: String,
    /// Required fencing token `(slice_id, attempt_id)` when advancing an existing slice.
    pub expected_attempt_id: Option<u64>,
    pub assign_owner: Option<Option<String>>,
    /// Increments `attempt_id` on reassignment/retry so stale attempts fail closed.
    pub bump_attempt: bool,
    pub state: Option<WorkState>,
    pub outcome: Option<Option<SliceOutcome>>,
    pub depends_on: Option<Vec<DepEdge>>,
    pub claim_refs: Option<Vec<String>>,
    pub msg: Option<String>,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OpenCardRequest {
    pub task_id: String,
    pub actor: String,
    pub slice_id: Option<String>,
    pub title: String,
    pub prompt: String,
    pub context_refs: Vec<String>,
    pub kind: DecisionCardKind,
    pub timeout_at: Option<String>,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AnswerCardRequest {
    pub task_id: String,
    pub card_id: String,
    pub actor: String,
    pub status: CardStatus,
    pub value: Value,
    pub note: Option<String>,
    pub op_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AcquireClaimRequest {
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
pub struct ReleaseClaimRequest {
    pub claim_id: String,
    pub session: String,
    pub force: bool,
}

#[derive(Debug, Clone)]
pub struct CompactEventsRequest {
    pub task_id: String,
    pub actor: String,
    pub keep_recent: usize,
    pub summary: String,
}

#[derive(Debug, Clone, Default)]
pub struct EventQuery {
    /// When set, returns the linear ancestor chain ending at `branch_head` (oldest -> newest).
    pub branch_head: Option<String>,
    pub limit: Option<usize>,
}

/// Unified synchronous storage abstraction for Orbit v5.
pub trait Storage {
    fn open_mode(&self) -> OpenMode;
    fn root(&self) -> &Path;

    fn list_tasks(&self, include_closed: bool) -> Result<Vec<TaskStateV5>, OrbitError>;
    fn get_task(&self, task_id: &str) -> Result<TaskStateV5, OrbitError>;
    fn get_events(&self, task_id: &str, query: &EventQuery) -> Result<Vec<OrbitEvent>, OrbitError>;

    fn create_task(&mut self, req: CreateTaskRequest) -> Result<TaskStateV5, OrbitError>;
    fn apply_handoff(
        &mut self,
        req: HandoffV5Request,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError>;
    fn apply_decision(
        &mut self,
        req: DecisionV5Request,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError>;
    fn set_state(
        &mut self,
        req: SetStateV5Request,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError>;
    fn upsert_slice(
        &mut self,
        req: UpsertSliceRequest,
    ) -> Result<(TaskStateV5, TaskSlice), OrbitError>;
    fn open_card(
        &mut self,
        req: OpenCardRequest,
    ) -> Result<(TaskStateV5, DecisionCard), OrbitError>;
    fn answer_card(
        &mut self,
        req: AnswerCardRequest,
    ) -> Result<(TaskStateV5, DecisionCard), OrbitError>;
    fn rollback_event_head(
        &mut self,
        task_id: &str,
        actor: &str,
        target_event_id: &str,
    ) -> Result<TaskStateV5, OrbitError>;
    fn compact_events(
        &mut self,
        req: CompactEventsRequest,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError>;

    fn list_claims(&self) -> Result<Vec<ClaimRecordV5>, OrbitError>;
    fn acquire_claim(&mut self, req: AcquireClaimRequest) -> Result<ClaimRecordV5, OrbitError>;
    fn release_claim(&mut self, req: ReleaseClaimRequest) -> Result<ClaimRecordV5, OrbitError>;

    fn append_inbox(&mut self, role: &str, msg: InboxMessage) -> Result<(), OrbitError>;
    fn read_inbox(&self, role: &str) -> Result<Vec<InboxMessage>, OrbitError>;

    fn list_archived_only_tasks(&self) -> Result<Vec<TaskSummary>, OrbitError> {
        Ok(Vec::new())
    }

    fn global_status(
        &self,
        include_closed: bool,
        attention: bool,
    ) -> Result<GlobalStatus, OrbitError> {
        let all_tasks = self.list_tasks(true)?;
        let archived_only = self.list_archived_only_tasks()?;
        let claims_v5 = self.list_claims()?;
        let claims: Vec<ClaimItem> = claims_v5.iter().map(|c| c.to_claim_item()).collect();

        let closed_tasks =
            all_tasks.iter().filter(|t| t.state.is_terminal()).count() + archived_only.len();
        let mut summaries = Vec::new();
        for t in &all_tasks {
            if !include_closed && t.state.is_terminal() {
                continue;
            }
            let summary = t.to_task_summary(&claims);
            if attention && summary.attention_reasons.is_empty() {
                continue;
            }
            summaries.push(summary);
        }
        if include_closed && !attention {
            summaries.extend(archived_only);
        }
        summaries.sort_by(|a, b| a.task.cmp(&b.task));

        Ok(GlobalStatus {
            schema_version: STATUS_SCHEMA_VERSION,
            root: self.root().to_string_lossy().into_owned(),
            tasks: summaries,
            closed_tasks,
            include_closed,
            attention,
            claims,
            unreadable_tasks: Vec::new(),
        })
    }

    fn task_status(&self, task_id: &str, role: Option<&str>) -> Result<TaskStatus, OrbitError> {
        let task = self.get_task(task_id)?;
        let claims: Vec<ClaimItem> = self
            .list_claims()?
            .iter()
            .map(|c| c.to_claim_item())
            .collect();
        Ok(task.to_task_status(self.root(), &claims, role))
    }

    fn ready_tasks(&self) -> Result<Vec<ReadyItem>, OrbitError> {
        let all = self.list_tasks(true)?;
        Ok(dag_ready_tasks(&all))
    }

    fn ready_slices(&self, task_id: &str) -> Result<Vec<ReadyItem>, OrbitError> {
        let task = self.get_task(task_id)?;
        Ok(dag_ready_slices(&task))
    }
}

// ---------------------------------------------------------------------------
// Shared pure domain transitions (used identically by InMemory & JsonlDir)
// ---------------------------------------------------------------------------

pub(crate) fn require_writable(mode: OpenMode) -> Result<(), OrbitError> {
    if mode != OpenMode::ReadWrite {
        return Err(OrbitError::read_only(
            "storage opened in read-only mode; mutations are forbidden",
        ));
    }
    Ok(())
}

pub(crate) fn check_expected_revision(
    current: &str,
    expected: Option<&str>,
) -> Result<(), OrbitError> {
    let Some(exp) = expected else {
        return Ok(());
    };
    let trimmed = exp.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if current == trimmed || (trimmed.len() >= 12 && current.starts_with(trimmed)) {
        return Ok(());
    }
    let mut details = serde_json::Map::new();
    details.insert("code".to_string(), json!("stale_board_revision"));
    details.insert("expected_revision".to_string(), json!(trimmed));
    details.insert("current_revision".to_string(), json!(current));
    Err(
        OrbitError::conflict("stale board revision; re-read state before mutating")
            .with_details(details),
    )
}

pub(crate) fn next_event_id(events: &[OrbitEvent], task_id: &str) -> String {
    let seq = events.len() as u64 + 1;
    let seed = format!(
        "{task_id}:{seq}:{}",
        events.last().map(|e| e.id.as_str()).unwrap_or("root")
    );
    let short = &sha256_hex(seed.as_bytes())[..6];
    format!("ev_{seq:06}_{short}")
}

pub(crate) fn find_op_id<'a>(
    events: &'a [OrbitEvent],
    op_id: Option<&str>,
) -> Option<&'a OrbitEvent> {
    let needle = op_id?.trim();
    if needle.is_empty() {
        return None;
    }
    events
        .iter()
        .rev()
        .find(|e| e.op_id.as_deref() == Some(needle))
}

pub(crate) fn filter_events(events: &[OrbitEvent], query: &EventQuery) -> Vec<OrbitEvent> {
    let mut out = if let Some(head_id) = &query.branch_head {
        let by_id: HashMap<&str, &OrbitEvent> = events.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut chain = Vec::new();
        let mut cur = Some(head_id.as_str());
        let mut guard = 0usize;
        while let Some(id) = cur {
            if guard > events.len() + 1 {
                break;
            }
            guard += 1;
            let Some(ev) = by_id.get(id) else {
                break;
            };
            chain.push((*ev).clone());
            cur = ev.parent_id.as_deref();
        }
        chain.reverse();
        chain
    } else {
        events.to_vec()
    };

    if let Some(limit) = query.limit
        && out.len() > limit
    {
        let start = out.len() - limit;
        out = out.split_off(start);
    }
    out
}

pub(crate) fn build_created_task(
    req: CreateTaskRequest,
    existing_tasks: &[TaskStateV5],
) -> Result<(TaskStateV5, OrbitEvent), OrbitError> {
    check_task(&req.task_id)?;
    check_actor(&req.actor)?;
    let goal = sanitize_msg(&req.goal, 512)?;
    if existing_tasks.iter().any(|t| t.task_id == req.task_id) {
        return Err(OrbitError::conflict(format!(
            "task '{}' already exists",
            req.task_id
        )));
    }
    for edge in &req.depends_on {
        check_task(&edge.target_id)?;
    }

    let now = now_board_timestamp();
    let ev_id = next_event_id(&[], &req.task_id);
    let event = OrbitEvent {
        id: ev_id.clone(),
        parent_id: None,
        ts: now.clone(),
        actor: req.actor.clone(),
        op_id: req.op_id.clone(),
        kind: EventKind::TaskCreated,
        payload: json!({
            "msg": format!("created task {}", req.task_id),
            "goal": goal,
            "mode": req.mode.as_str(),
        }),
        evidence: Vec::new(),
    };

    let mut state = TaskStateV5 {
        schema_version: V5_SCHEMA_VERSION,
        task_id: req.task_id.clone(),
        goal,
        mode: req.mode,
        execution_mode: req.execution_mode,
        acp_permission_policy: crate::v5::schema::AcpPermissionPolicy::default(),
        max_hops: crate::v5::schema::default_max_hops(),
        restart_limit: crate::v5::schema::default_restart_limit(),
        confirm_wake: false,
        hop_count: 0,
        state: WorkState::Ready,
        stage: if req.stage.trim().is_empty() {
            "single_stage".to_string()
        } else {
            sanitize_line(&req.stage, 128)
        },
        workspace: if req.workspace.trim().is_empty() {
            "(current workspace)".to_string()
        } else {
            sanitize_line(&req.workspace, 512)
        },
        record_path: format!(".orbit/tasks/{}/records.md", req.task_id),
        plan_path: String::new(),
        planner: sanitize_line(&req.planner, 140),
        owner: sanitize_line(&req.owner, 140),
        executors: sanitize_line(&req.executors, 256),
        reviewer: if req.reviewer.trim().is_empty() {
            "(optional)".to_string()
        } else {
            sanitize_line(&req.reviewer, 140)
        },
        next: sanitize_line(&req.next, 512),
        blocked_by: String::new(),
        write_scope: sanitize_line(&req.write_scope, 512),
        acceptance: sanitize_line(&req.acceptance, 512),
        acceptance_check: sanitize_line(&req.acceptance_check, 512),
        dependencies: sanitize_line(&req.dependencies, 512),
        open_questions: Vec::new(),
        seats: BTreeMap::new(),
        depends_on: req.depends_on,
        slices: Vec::new(),
        cards: Vec::new(),
        head_event_id: Some(ev_id),
        handoff_count: 0,
        decision_count: 0,
        compacted_handoff_count: 0,
        compacted_decision_count: 0,
        created_at: now.clone(),
        updated_at: now,
        rev_seq: 1,
        board_revision: String::new(),
    };

    let mut all_check = existing_tasks.to_vec();
    all_check.push(state.clone());
    validate_task_dag(&all_check)?;

    state.recompute_revision()?;
    Ok((state, event))
}

pub(crate) struct HandoffTransitionResult {
    pub event: OrbitEvent,
    pub inbox: Option<(String, InboxMessage)>,
    pub replayed: bool,
}

pub(crate) fn apply_handoff_transition(
    state: &mut TaskStateV5,
    events: &[OrbitEvent],
    req: HandoffV5Request,
) -> Result<HandoffTransitionResult, OrbitError> {
    check_actor(&req.actor)?;
    if let Some(existing) = find_op_id(events, req.op_id.as_deref()) {
        return Ok(HandoffTransitionResult {
            event: existing.clone(),
            inbox: None,
            replayed: true,
        });
    }
    check_expected_revision(&state.board_revision, req.expected_revision.as_deref())?;
    let msg = sanitize_msg(&req.msg, 1024)?;

    if let Some(new_state) = req.state {
        if new_state == WorkState::Blocked
            && req.blocked_by.as_deref().unwrap_or("").trim().is_empty()
            && state.blocked_by.trim().is_empty()
        {
            return Err(OrbitError::invalid(
                "blocked state requires a non-empty blocked_by reason",
            ));
        }
        state.state = new_state;
        if new_state != WorkState::Blocked {
            state.blocked_by.clear();
        }
    }
    let mut stage_changed = false;
    if let Some(stage) = req.stage {
        let cleaned = sanitize_line(&stage, 128);
        if !cleaned.is_empty() {
            if cleaned != state.stage {
                stage_changed = true;
            }
            state.stage = cleaned;
        }
    }
    if stage_changed || is_human_actor(&req.actor) {
        state.hop_count = 0;
    }
    if let Some(next) = req.next {
        state.next = sanitize_line(&next, 512);
    }
    if let Some(blocker) = req.blocked_by {
        state.blocked_by = sanitize_line(&blocker, 512);
    }

    let now = now_board_timestamp();
    let ev_id = next_event_id(events, &state.task_id);
    let event = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: req.actor.clone(),
        op_id: req.op_id.clone(),
        kind: EventKind::Handoff,
        payload: json!({
            "msg": msg,
            "state": state.state.as_str(),
            "stage": state.stage,
            "next": state.next,
        }),
        evidence: req.evidence,
    };

    state.head_event_id = Some(ev_id.clone());
    state.handoff_count += 1;
    state.updated_at = now.clone();
    state.rev_seq += 1;
    state.recompute_revision()?;

    let inbox = if let Some(role) = req.inbox_target_role {
        check_role_name(&role)?;
        let inbox_msg = InboxMessage {
            id: format!("inb_{ev_id}"),
            ts: now,
            task_id: state.task_id.clone(),
            slice_id: None,
            from_actor: req.actor,
            target_role: role.clone(),
            target_seat: state.seats.get(&role).map(|s| s.session_id.clone()),
            kind: "handoff".to_string(),
            summary: msg,
            board_revision: state.board_revision.clone(),
            origin_event_id: Some(ev_id),
            op_id: req.op_id,
            force: false,
        };
        Some((role, inbox_msg))
    } else {
        None
    };

    Ok(HandoffTransitionResult {
        event,
        inbox,
        replayed: false,
    })
}

pub(crate) fn apply_decision_transition(
    state: &mut TaskStateV5,
    events: &[OrbitEvent],
    req: DecisionV5Request,
) -> Result<(OrbitEvent, bool), OrbitError> {
    check_actor(&req.actor)?;
    if let Some(existing) = find_op_id(events, req.op_id.as_deref()) {
        return Ok((existing.clone(), true));
    }
    check_expected_revision(&state.board_revision, req.expected_revision.as_deref())?;
    let msg = sanitize_msg(&req.msg, 1024)?;

    let now = now_board_timestamp();
    let ev_id = next_event_id(events, &state.task_id);
    let event = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: req.actor,
        op_id: req.op_id,
        kind: EventKind::Decision,
        payload: json!({
            "msg": msg,
            "kind": req.kind.unwrap_or_else(|| "decision".to_string()),
        }),
        evidence: req.evidence,
    };

    state.head_event_id = Some(ev_id);
    state.decision_count += 1;
    // Human-approved decision resets the continuous unsupervised wake chain counter.
    state.hop_count = 0;
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    Ok((event, false))
}

pub(crate) fn apply_set_state_transition(
    state: &mut TaskStateV5,
    events: &[OrbitEvent],
    req: SetStateV5Request,
) -> Result<(OrbitEvent, bool), OrbitError> {
    check_actor(&req.actor)?;
    if let Some(existing) = find_op_id(events, req.op_id.as_deref()) {
        return Ok((existing.clone(), true));
    }
    check_expected_revision(&state.board_revision, req.expected_revision.as_deref())?;
    if req.state == WorkState::Blocked
        && req.blocked_by.as_deref().unwrap_or("").trim().is_empty()
        && state.blocked_by.trim().is_empty()
    {
        return Err(OrbitError::invalid(
            "blocked state requires a non-empty blocked_by reason",
        ));
    }

    let prev = state.state;
    state.state = req.state;
    if let Some(next) = req.next {
        state.next = sanitize_line(&next, 512);
    }
    if req.state == WorkState::Blocked {
        if let Some(b) = req.blocked_by {
            state.blocked_by = sanitize_line(&b, 512);
        }
    } else {
        state.blocked_by.clear();
    }

    let now = now_board_timestamp();
    let ev_id = next_event_id(events, &state.task_id);
    let summary = req
        .msg
        .map(|m| sanitize_line(&m, 512))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| format!("state {} -> {}", prev.as_str(), req.state.as_str()));
    let event = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: req.actor,
        op_id: req.op_id,
        kind: EventKind::StateChanged,
        payload: json!({
            "msg": summary,
            "from": prev.as_str(),
            "to": req.state.as_str(),
        }),
        evidence: Vec::new(),
    };

    state.head_event_id = Some(ev_id);
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    Ok((event, false))
}

pub(crate) fn apply_upsert_slice_transition(
    state: &mut TaskStateV5,
    events: &[OrbitEvent],
    req: UpsertSliceRequest,
) -> Result<(TaskSlice, Option<OrbitEvent>), OrbitError> {
    check_slice_id(&req.slice_id)?;
    check_actor(&req.actor)?;
    if find_op_id(events, req.op_id.as_deref()).is_some() {
        let existing = state
            .slices
            .iter()
            .find(|s| s.slice_id == req.slice_id)
            .cloned()
            .ok_or_else(|| OrbitError::invalid("slice not found for replayed op_id"))?;
        return Ok((existing, None));
    }

    let now = now_board_timestamp();
    let mut slices_copy = state.slices.clone();
    let updated_slice =
        if let Some(slice) = slices_copy.iter_mut().find(|s| s.slice_id == req.slice_id) {
            if let Some(expected_attempt) = req.expected_attempt_id
                && slice.attempt_id != expected_attempt
            {
                let mut details = serde_json::Map::new();
                details.insert("code".to_string(), json!("stale_slice_attempt"));
                details.insert("slice_id".to_string(), json!(req.slice_id));
                details.insert("expected_attempt_id".to_string(), json!(expected_attempt));
                details.insert("current_attempt_id".to_string(), json!(slice.attempt_id));
                return Err(OrbitError::conflict(format!(
                    "stale attempt_id for slice '{}': expected {}, current {}",
                    req.slice_id, expected_attempt, slice.attempt_id
                ))
                .with_details(details));
            }
            if let Some(title) = req.title {
                slice.title = sanitize_msg(&title, 256)?;
            }
            if let Some(owner_opt) = req.assign_owner {
                if let Some(ref o) = owner_opt {
                    check_actor(o)?;
                }
                slice.owner = owner_opt;
            }
            if req.bump_attempt {
                slice.attempt_id += 1;
            }
            if let Some(st) = req.state {
                slice.state = st;
            }
            if let Some(outcome_opt) = req.outcome {
                slice.outcome = outcome_opt;
            }
            if let Some(deps) = req.depends_on {
                for e in &deps {
                    check_slice_id(&e.target_id)?;
                }
                slice.depends_on = deps;
            }
            if let Some(claims) = req.claim_refs {
                slice.claim_refs = claims;
            }
            slice.updated_at = now.clone();
            slice.clone()
        } else {
            if let Some(expected_attempt) = req.expected_attempt_id
                && expected_attempt != 0
            {
                return Err(OrbitError::conflict(format!(
                    "slice '{}' does not exist yet (expected_attempt_id={expected_attempt})",
                    req.slice_id
                )));
            }
            let title = match req.title {
                Some(t) => sanitize_msg(&t, 256)?,
                None => req.slice_id.clone(),
            };
            let owner = match req.assign_owner {
                Some(opt) => {
                    if let Some(ref o) = opt {
                        check_actor(o)?;
                    }
                    opt
                }
                None => None,
            };
            let deps = req.depends_on.unwrap_or_default();
            for e in &deps {
                check_slice_id(&e.target_id)?;
            }
            let created = TaskSlice {
                slice_id: req.slice_id.clone(),
                title,
                attempt_id: 1,
                owner,
                state: req.state.unwrap_or(WorkState::Ready),
                outcome: req.outcome.flatten(),
                depends_on: deps,
                claim_refs: req.claim_refs.unwrap_or_default(),
                updated_at: now.clone(),
            };
            slices_copy.push(created.clone());
            created
        };

    validate_slice_dag(&slices_copy)?;
    state.slices = slices_copy;

    let ev_id = next_event_id(events, &state.task_id);
    let event = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: req.actor,
        op_id: req.op_id,
        kind: EventKind::SliceUpdated,
        payload: json!({
            "msg": req.msg.unwrap_or_else(|| format!(
                "slice {} (attempt {}) -> {}",
                updated_slice.slice_id,
                updated_slice.attempt_id,
                updated_slice.state.as_str()
            )),
            "slice_id": updated_slice.slice_id,
            "attempt_id": updated_slice.attempt_id,
            "state": updated_slice.state.as_str(),
            "outcome": updated_slice.outcome.map(|o| o.as_str()),
        }),
        evidence: Vec::new(),
    };
    state.head_event_id = Some(ev_id);
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    Ok((updated_slice, Some(event)))
}

pub(crate) fn apply_open_card_transition(
    state: &mut TaskStateV5,
    events: &[OrbitEvent],
    req: OpenCardRequest,
) -> Result<(DecisionCard, Option<OrbitEvent>), OrbitError> {
    check_actor(&req.actor)?;
    if let Some(existing_ev) = find_op_id(events, req.op_id.as_deref())
        && let Some(cid) = existing_ev.payload.get("card_id").and_then(|v| v.as_str())
        && let Some(card) = state.cards.iter().find(|c| c.id == cid)
    {
        return Ok((card.clone(), None));
    }
    let title = sanitize_msg(&req.title, 256)?;
    let prompt = sanitize_msg(&req.prompt, 1024)?;
    if let DecisionCardKind::Select {
        ref options,
        ref recommended,
        ..
    } = req.kind
    {
        if options.is_empty() {
            return Err(OrbitError::invalid(
                "select decision card requires at least one option",
            ));
        }
        if let Some(rec) = recommended
            && !options.iter().any(|o| o.id == *rec)
        {
            return Err(OrbitError::invalid(format!(
                "recommended option '{rec}' not found in select options"
            )));
        }
    }

    let now = now_board_timestamp();
    let seq = state.cards.len() + 1;
    let seed = format!("{}:{seq}:{title}", state.task_id);
    let card_id = format!("card_{seq:03}_{}", &sha256_hex(seed.as_bytes())[..6]);
    let card = DecisionCard {
        id: card_id.clone(),
        created_at: now.clone(),
        created_by: req.actor.clone(),
        slice_id: req.slice_id,
        title: title.clone(),
        prompt,
        context_refs: req.context_refs,
        kind: req.kind,
        timeout_at: req.timeout_at,
        status: CardStatus::Pending,
        response: None,
    };
    state.cards.push(card.clone());

    let ev_id = next_event_id(events, &state.task_id);
    let event = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: req.actor,
        op_id: req.op_id,
        kind: EventKind::CardOpened,
        payload: json!({
            "msg": format!("opened decision card {card_id}: {title}"),
            "card_id": card_id,
            "kind": card.kind.kind_name(),
        }),
        evidence: Vec::new(),
    };

    state.head_event_id = Some(ev_id);
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    Ok((card, Some(event)))
}

pub(crate) fn apply_answer_card_transition(
    state: &mut TaskStateV5,
    events: &[OrbitEvent],
    req: AnswerCardRequest,
) -> Result<(DecisionCard, Option<OrbitEvent>), OrbitError> {
    check_actor(&req.actor)?;
    if find_op_id(events, req.op_id.as_deref()).is_some()
        && let Some(card) = state.cards.iter().find(|c| c.id == req.card_id)
    {
        return Ok((card.clone(), None));
    }
    if req.status == CardStatus::Pending {
        return Err(OrbitError::invalid(
            "answer_card status must be answered, dismissed, or expired",
        ));
    }

    let card = state
        .cards
        .iter_mut()
        .find(|c| c.id == req.card_id)
        .ok_or_else(|| OrbitError::invalid(format!("decision card '{}' not found", req.card_id)))?;
    if card.status != CardStatus::Pending {
        return Err(OrbitError::conflict(format!(
            "decision card '{}' is already {:?}",
            req.card_id, card.status
        )));
    }

    if req.status == CardStatus::Answered {
        validate_card_answer(&card.kind, &req.value)?;
    }

    let now = now_board_timestamp();
    card.status = req.status;
    card.response = Some(CardResponse {
        answered_by: req.actor.clone(),
        answered_at: now.clone(),
        value: req.value.clone(),
        note: req.note.clone(),
    });
    let updated = card.clone();

    let ev_id = next_event_id(events, &state.task_id);
    let event = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: req.actor,
        op_id: req.op_id,
        kind: EventKind::CardAnswered,
        payload: json!({
            "msg": format!("decision card {} -> {:?}", updated.id, updated.status),
            "card_id": updated.id,
            "status": updated.status,
            "value": req.value,
        }),
        evidence: Vec::new(),
    };

    state.head_event_id = Some(ev_id);
    let is_acp_perm_card = updated
        .context_refs
        .iter()
        .any(|r| r.starts_with("acp_permission:"));
    if matches!(req.status, CardStatus::Answered | CardStatus::Dismissed) && !is_acp_perm_card {
        // Human response to a non-permission Decision Card resets the continuous unsupervised
        // wake chain counter. Mid-turn ACP tool permission approvals preserve `hop_count` so
        // the real wake count stays accurate.
        state.hop_count = 0;
    }
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    Ok((updated, Some(event)))
}

fn validate_card_answer(kind: &DecisionCardKind, value: &Value) -> Result<(), OrbitError> {
    match kind {
        DecisionCardKind::Select { options, multi, .. } => {
            if *multi {
                let arr = value.as_array().ok_or_else(|| {
                    OrbitError::invalid("multi-select card expects a JSON array of option IDs")
                })?;
                for item in arr {
                    let id = item
                        .as_str()
                        .ok_or_else(|| OrbitError::invalid("select option ID must be a string"))?;
                    if !options.iter().any(|o| o.id == id) {
                        return Err(OrbitError::invalid(format!("unknown option id '{id}'")));
                    }
                }
            } else {
                let id = value
                    .as_str()
                    .ok_or_else(|| OrbitError::invalid("select card expects a string option ID"))?;
                if !options.iter().any(|o| o.id == id) {
                    return Err(OrbitError::invalid(format!("unknown option id '{id}'")));
                }
            }
            Ok(())
        }
        DecisionCardKind::Confirm { .. } => {
            if value.is_boolean() {
                Ok(())
            } else {
                Err(OrbitError::invalid("confirm card expects a boolean value"))
            }
        }
        DecisionCardKind::Input { max_len, .. } => {
            let text = value
                .as_str()
                .ok_or_else(|| OrbitError::invalid("input card expects a string value"))?;
            if let Some(limit) = max_len
                && text.chars().count() > *limit
            {
                return Err(OrbitError::invalid(format!(
                    "input exceeds max_len {limit}"
                )));
            }
            Ok(())
        }
        DecisionCardKind::Editor { .. } => {
            if value.is_string() {
                Ok(())
            } else {
                Err(OrbitError::invalid("editor card expects a string value"))
            }
        }
    }
}

pub(crate) fn apply_acquire_claim(
    claims_file: &mut ClaimsFileV5,
    req: AcquireClaimRequest,
) -> Result<ClaimRecordV5, OrbitError> {
    check_task(&req.task_id)?;
    check_actor(&req.session)?;
    if let Some(ref sid) = req.slice_id {
        check_slice_id(sid)?;
    }
    if req.resources.is_empty() {
        return Err(OrbitError::invalid("at least one resource is required"));
    }

    let mut normalized = Vec::with_capacity(req.resources.len());
    for raw in &req.resources {
        let res = check_resource_namespace(raw)?;
        if normalized
            .iter()
            .any(|existing: &String| resources_overlap(existing, &res))
        {
            return Err(OrbitError::invalid(format!(
                "redundant or overlapping resource '{res}' in request"
            )));
        }
        normalized.push(res);
    }

    for existing in &claims_file.claims {
        for ex_res in &existing.resources {
            for want in &normalized {
                if resources_overlap(ex_res, want) {
                    let mut details = serde_json::Map::new();
                    details.insert("code".to_string(), json!("resource_conflict"));
                    details.insert("conflicting_claim".to_string(), json!(existing.claim_id));
                    details.insert("conflicting_resource".to_string(), json!(ex_res));
                    return Err(OrbitError::conflict(format!(
                        "resource '{want}' overlaps active claim '{}' ({ex_res})",
                        existing.claim_id
                    ))
                    .with_details(details));
                }
            }
        }
    }

    let now = now_board_timestamp();
    let seed = format!(
        "{}:{}:{}:{}:{}",
        req.task_id,
        req.session,
        normalized.join(","),
        now,
        claims_file.claims.len()
    );
    // Keep claim IDs 32 lowercase hex chars so projected shared/README.md
    // remains parseable by the v4 reader (32-hex claim contract).
    let claim_id = sha256_hex(seed.as_bytes())[..32].to_string();
    let liveness = evaluate_pid_liveness(req.pid, req.host.as_deref());
    let record = ClaimRecordV5 {
        claim_id,
        task: req.task_id,
        slice_id: req.slice_id,
        session: req.session,
        resources: normalized,
        since: now,
        job: sanitize_line(&req.job, 256),
        pid: req.pid,
        host: req.host,
        ttl_seconds: req.ttl_seconds,
        liveness,
    };
    claims_file.claims.push(record.clone());
    claims_file.recompute_revision()?;
    Ok(record)
}

pub(crate) fn apply_release_claim(
    claims_file: &mut ClaimsFileV5,
    req: ReleaseClaimRequest,
) -> Result<ClaimRecordV5, OrbitError> {
    check_actor(&req.session)?;
    let idx = claims_file
        .claims
        .iter()
        .position(|c| c.claim_id == req.claim_id)
        .ok_or_else(|| OrbitError::invalid(format!("claim '{}' not found", req.claim_id)))?;
    if !req.force && claims_file.claims[idx].session != req.session {
        return Err(OrbitError::conflict(format!(
            "claim '{}' is owned by '{}', not '{}'",
            req.claim_id, claims_file.claims[idx].session, req.session
        )));
    }
    let removed = claims_file.claims.remove(idx);
    claims_file.recompute_revision()?;
    Ok(removed)
}

pub(crate) fn apply_compact_events(
    state: &mut TaskStateV5,
    events: &[OrbitEvent],
    req: CompactEventsRequest,
) -> Result<OrbitEvent, OrbitError> {
    check_actor(&req.actor)?;
    let summary = sanitize_msg(&req.summary, 1024)?;
    let archived_count = events.len().saturating_sub(req.keep_recent);
    let archived_slice = &events[..archived_count];
    let compacted_handoffs = archived_slice
        .iter()
        .filter(|e| e.kind == EventKind::Handoff)
        .count();
    let compacted_decisions = archived_slice
        .iter()
        .filter(|e| e.kind == EventKind::Decision)
        .count();
    let now = now_board_timestamp();
    let ev_id = next_event_id(events, &state.task_id);
    let event = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: req.actor,
        op_id: None,
        kind: EventKind::CompactionSummary,
        payload: json!({
            "msg": summary,
            "summary": summary,
            "archived_events": archived_count,
            "keep_recent": req.keep_recent,
        }),
        evidence: Vec::new(),
    };
    state.compacted_handoff_count = state.compacted_handoff_count.max(compacted_handoffs);
    state.compacted_decision_count = state.compacted_decision_count.max(compacted_decisions);
    state.head_event_id = Some(ev_id);
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    Ok(event)
}

fn is_human_actor(actor: &str) -> bool {
    let lower = actor.trim().to_ascii_lowercase();
    lower == "human"
        || lower.starts_with("human/")
        || lower == "user"
        || lower.starts_with("user/")
        || lower == "solo/orbit-tui"
}
