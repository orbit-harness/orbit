use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::OrbitError;
use crate::common::{check_task, is_valid_session, resolve_stage_file, sanitize_line, sha256_hex};
use crate::model::{ClaimItem, STATUS_SCHEMA_VERSION, TaskStatus, TaskSummary};
use crate::v5::evaluate_claim_liveness;
use crate::v5::roles::{RoleRegistry, is_valid_inbox_role};

pub const V5_SCHEMA_VERSION: u32 = 5;
pub const V5_STATE_FILE: &str = "state.json";
pub const V5_EVENTS_FILE: &str = "events.jsonl";
pub const V5_CLAIMS_REL: &str = ".orbit/shared/claims.json";
pub const V5_SESSIONS_REL: &str = ".orbit/sessions.json";
pub const V5_INBOX_DIR: &str = ".orbit/inbox";

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

pub fn default_max_hops() -> u32 {
    10
}

pub fn default_restart_limit() -> u32 {
    2
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TaskMode {
    #[default]
    Cowork,
    Solo,
}

impl TaskMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cowork => "cowork",
            Self::Solo => "solo",
        }
    }

    pub fn parse_str(value: &str) -> Result<Self, OrbitError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "cowork" => Ok(Self::Cowork),
            "solo" => Ok(Self::Solo),
            other => Err(OrbitError::invalid(format!(
                "invalid task mode '{other}'; expected cowork or solo"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    Manual,
    #[default]
    #[serde(alias = "auto_wake", alias = "auto-wake")]
    AlwaysOn,
}

impl ExecutionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::AlwaysOn => "always_on",
        }
    }

    /// Human-facing label for CLI text output, TUI chrome, and docs.
    pub fn display_str(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::AlwaysOn => "auto-wake",
        }
    }

    pub fn parse_str(value: &str) -> Result<Self, OrbitError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "manual" => Ok(Self::Manual),
            "auto-wake" | "auto_wake" | "always_on" | "always-on" => Ok(Self::AlwaysOn),
            other => Err(OrbitError::invalid(format!(
                "invalid execution mode '{other}'; expected auto-wake or manual"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum WorkState {
    #[default]
    Ready,
    Running,
    Blocked,
    Review,
    Done,
    Cancelled,
}

impl WorkState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Blocked => "blocked",
            Self::Review => "review",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    pub fn parse_str(value: &str) -> Result<Self, OrbitError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "ready" => Ok(Self::Ready),
            "running" => Ok(Self::Running),
            "blocked" => Ok(Self::Blocked),
            "review" => Ok(Self::Review),
            "done" => Ok(Self::Done),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(OrbitError::invalid(format!(
                "invalid workflow state '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum LivenessState {
    Live,
    #[default]
    Unverifiable,
    Exited,
}

impl LivenessState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Unverifiable => "unverifiable",
            Self::Exited => "exited",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SliceOutcome {
    Succeeded,
    Failed,
    Blocked,
}

impl SliceOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DepKind {
    Blocks,
    DiscoveredFrom,
    ParentChild,
}

impl DepKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blocks => "blocks",
            Self::DiscoveredFrom => "discovered-from",
            Self::ParentChild => "parent-child",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DepEdge {
    pub target_id: String,
    pub kind: DepKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoleSeat {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(default)]
    pub liveness: LivenessState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termd_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    pub updated_at: String,
}

impl RoleSeat {
    /// Canonical task-local seat key: `<role>` (default slot) or `<role>:<slot>`.
    pub fn seat_key(&self) -> String {
        match self.slot.as_deref() {
            Some(slot) if !slot.is_empty() => format!("{}:{slot}", self.role),
            _ => self.role.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskSlice {
    pub slice_id: String,
    pub title: String,
    pub attempt_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_scope: Option<String>,
    #[serde(default)]
    pub state: WorkState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<SliceOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<DepEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claim_refs: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CardOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionCardKind {
    Select {
        options: Vec<CardOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recommended: Option<String>,
        #[serde(default)]
        multi: bool,
    },
    Confirm {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cancel_label: Option<String>,
    },
    Input {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_len: Option<usize>,
    },
    Editor {
        #[serde(default)]
        initial_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language_hint: Option<String>,
    },
}

impl DecisionCardKind {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Select { .. } => "select",
            Self::Confirm { .. } => "confirm",
            Self::Input { .. } => "input",
            Self::Editor { .. } => "editor",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CardStatus {
    #[default]
    Pending,
    Answered,
    Dismissed,
    Expired,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CardResponse {
    pub answered_by: String,
    pub answered_at: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionCard {
    pub id: String,
    pub created_at: String,
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_id: Option<String>,
    pub title: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_refs: Vec<String>,
    pub kind: DecisionCardKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_at: Option<String>,
    #[serde(default)]
    pub status: CardStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<CardResponse>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AcpPermissionPolicy {
    /// Bridge live `session/request_permission` requests to an Orbit Decision Card so the human
    /// chooses `allow_once` / `allow_always` / `reject_once` right inside `orbit tui` (default).
    #[default]
    Supervised,
    /// On trusted repos, auto-approve workspace-scoped read/edit/test tool calls (`allow_once`)
    /// while still gating destructive/out-of-workspace actions via Decision Card.
    WorkspaceAuto,
    /// Strictly cancel every `session/request_permission` immediately and raise a Decision Card.
    FailClosed,
}

impl AcpPermissionPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Supervised => "supervised",
            Self::WorkspaceAuto => "workspace_auto",
            Self::FailClosed => "fail_closed",
        }
    }

    pub fn parse_str(value: &str) -> Result<Self, OrbitError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "supervised" | "card" | "interactive" => Ok(Self::Supervised),
            "workspace_auto" | "workspace-auto" | "auto" => Ok(Self::WorkspaceAuto),
            "fail_closed" | "fail-closed" | "strict" => Ok(Self::FailClosed),
            other => Err(OrbitError::invalid(format!(
                "invalid acp permission policy '{other}'; expected supervised, workspace_auto, or fail_closed"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskStateV5 {
    pub schema_version: u32,
    pub task_id: String,
    pub goal: String,
    #[serde(default)]
    pub mode: TaskMode,
    #[serde(default)]
    pub execution_mode: ExecutionMode,
    #[serde(default)]
    pub acp_permission_policy: AcpPermissionPolicy,
    #[serde(default = "default_max_hops")]
    pub max_hops: u32,
    #[serde(default = "default_restart_limit")]
    pub restart_limit: u32,
    #[serde(default)]
    pub confirm_wake: bool,
    #[serde(default)]
    pub hop_count: u32,
    #[serde(default)]
    pub state: WorkState,
    pub stage: String,
    pub workspace: String,
    pub record_path: String,
    #[serde(default)]
    pub plan_path: String,
    #[serde(default)]
    pub planner: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub executors: String,
    #[serde(default)]
    pub reviewer: String,
    #[serde(default)]
    pub next: String,
    #[serde(default)]
    pub blocked_by: String,
    #[serde(default)]
    pub write_scope: String,
    #[serde(default)]
    pub acceptance: String,
    #[serde(default)]
    pub acceptance_check: String,
    #[serde(default)]
    pub dependencies: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_questions: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seats: BTreeMap<String, RoleSeat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<DepEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slices: Vec<TaskSlice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<DecisionCard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_event_id: Option<String>,
    #[serde(default)]
    pub handoff_count: usize,
    #[serde(default)]
    pub decision_count: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub compacted_handoff_count: usize,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub compacted_decision_count: usize,
    pub created_at: String,
    pub updated_at: String,
    pub rev_seq: u64,
    pub board_revision: String,
}

impl TaskStateV5 {
    pub fn recompute_revision(&mut self) -> Result<String, OrbitError> {
        self.board_revision.clear();
        let canonical = serde_json::to_vec(self)
            .map_err(|e| OrbitError::invalid(format!("failed to serialize task state: {e}")))?;
        let hash = sha256_hex(&canonical);
        self.board_revision = hash.clone();
        Ok(hash)
    }

    pub fn active_handoff_count(&self) -> usize {
        self.handoff_count
            .saturating_sub(self.compacted_handoff_count)
    }

    pub fn active_decision_count(&self) -> usize {
        self.decision_count
            .saturating_sub(self.compacted_decision_count)
    }

    pub fn pending_cards(&self) -> Vec<&DecisionCard> {
        self.cards
            .iter()
            .filter(|c| c.status == CardStatus::Pending)
            .collect()
    }

    pub fn to_task_summary(&self, claims: &[ClaimItem]) -> TaskSummary {
        let mut attention_reasons = Vec::new();
        if self.state == WorkState::Blocked {
            attention_reasons.push("blocked".to_string());
        } else if self.state == WorkState::Review {
            attention_reasons.push("review".to_string());
        }
        if !self.pending_cards().is_empty() {
            attention_reasons.push("pending_decision_card".to_string());
        }
        if claims
            .iter()
            .any(|c| c.task == self.task_id && !c.stale_hints.is_empty())
        {
            attention_reasons.push("stale_claim".to_string());
        }
        if self.active_handoff_count() > 15 {
            attention_reasons.push("handoffs_high".to_string());
        }
        if self.active_decision_count() > 20 {
            attention_reasons.push("decisions_high".to_string());
        }

        TaskSummary {
            task: self.task_id.clone(),
            mode: self.mode.as_str().to_string(),
            state: self.state.as_str().to_string(),
            stage: self.stage.clone(),
            workspace: self.workspace.clone(),
            board_revision: self.board_revision.clone(),
            next: self.next.clone(),
            owner: self.owner.clone(),
            planner: self.planner.clone(),
            executors: self.executors.clone(),
            blocked: self.blocked_by.clone(),
            handoff_count: Some(self.handoff_count),
            decision_count: Some(self.decision_count),
            archived_only: None,
            attention_reasons,
        }
    }

    pub fn to_task_status(
        &self,
        root: &Path,
        all_claims: &[ClaimItem],
        role: Option<&str>,
    ) -> TaskStatus {
        let task_claims: Vec<ClaimItem> = all_claims
            .iter()
            .filter(|c| c.task == self.task_id)
            .cloned()
            .collect();
        let other_claims_count = all_claims.len().saturating_sub(task_claims.len());

        let abs_or_joined = |raw: &str| {
            let path = Path::new(raw);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                root.join(path)
            }
        };
        let (stage_path, stage_exists) =
            if !self.plan_path.is_empty() && !self.plan_path.starts_with('(') {
                let full = abs_or_joined(&self.plan_path);
                (
                    Some(full.to_string_lossy().into_owned()),
                    Some(full.is_file()),
                )
            } else if !self.stage.is_empty() && self.stage != "single_stage" {
                let resolved = resolve_stage_file(root, &self.task_id, &self.stage);
                match resolved {
                    Some(res) => (Some(res.path), Some(res.exists)),
                    None => {
                        let full = abs_or_joined(&format!(
                            ".orbit/tasks/{}/stages/{}.md",
                            self.task_id, self.stage
                        ));
                        (Some(full.to_string_lossy().into_owned()), Some(false))
                    }
                }
            } else {
                (None, None)
            };

        let mut readiness_warnings = Vec::new();
        if self.active_handoff_count() > 15 {
            readiness_warnings.push(format!(
                "handoffs={} (>15); consider compacting events",
                self.active_handoff_count()
            ));
        }
        if self.active_decision_count() > 20 {
            readiness_warnings.push(format!(
                "decisions={} (>20); consider compacting decisions",
                self.active_decision_count()
            ));
        }
        if !self.pending_cards().is_empty() {
            readiness_warnings.push(format!(
                "{} pending decision card(s) awaiting human response",
                self.pending_cards().len()
            ));
        }

        let board_path = abs_or_joined(&format!(".orbit/tasks/{}/state.md", self.task_id));
        let record_path = if self.record_path.trim().is_empty() {
            let records_candidate =
                abs_or_joined(&format!(".orbit/tasks/{}/records.md", self.task_id));
            let legacy_readme = abs_or_joined(&format!(".orbit/tasks/{}/README.md", self.task_id));
            if records_candidate.is_file() || !legacy_readme.is_file() {
                records_candidate
            } else {
                legacy_readme
            }
        } else {
            abs_or_joined(&self.record_path)
        };
        let role_guidance = match role {
            Some(r) => {
                let registry = RoleRegistry::load(root, Some(&self.task_id))
                    .unwrap_or_else(|_| RoleRegistry::builtins_only());
                let mut lines = registry.role_guidance_for(r);
                lines.extend(registry.bound_peers_guidance(&self.seats, Some(r)));
                lines
            }
            None => Vec::new(),
        };
        let extra_raw: Vec<(&String, &RoleSeat)> = self
            .seats
            .iter()
            .filter(|(_, s)| {
                !matches!(
                    s.role.as_str(),
                    "planner" | "executor" | "reviewer" | "solo"
                )
            })
            .collect();
        let extra_roles: Vec<String> = if extra_raw.is_empty() {
            Vec::new()
        } else {
            let registry = RoleRegistry::load(root, Some(&self.task_id))
                .unwrap_or_else(|_| RoleRegistry::builtins_only());
            extra_raw
                .into_iter()
                .map(|(k, s)| match registry.get(&s.role) {
                    Some(spec) if !spec.description.trim().is_empty() => format!(
                        "{k} ({}) — {}",
                        s.session_id,
                        crate::common::sanitize_line(&spec.description, 120)
                    ),
                    _ => format!("{k} ({})", s.session_id),
                })
                .collect()
        };
        TaskStatus {
            schema_version: STATUS_SCHEMA_VERSION,
            root: root.to_string_lossy().into_owned(),
            task: self.task_id.clone(),
            mode: self.mode.as_str().to_string(),
            state: self.state.as_str().to_string(),
            stage: self.stage.clone(),
            workspace: self.workspace.clone(),
            board_revision: self.board_revision.clone(),
            board_path: board_path.to_string_lossy().into_owned(),
            stage_path,
            stage_exists,
            record_path: record_path.to_string_lossy().into_owned(),
            planner: self.planner.clone(),
            owner: self.owner.clone(),
            executors: self.executors.clone(),
            reviewer: self.reviewer.clone(),
            extra_roles,
            next: self.next.clone(),
            blocked: self.blocked_by.clone(),
            handoff_count: self.handoff_count,
            decision_count: self.decision_count,
            shared_status: "ok".to_string(),
            claims: task_claims,
            other_claims_count,
            readiness_warnings,
            role: role.map(|r| r.to_string()),
            role_guidance,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    TaskCreated,
    Handoff,
    Notify,
    Decision,
    StateChanged,
    SliceUpdated,
    CardOpened,
    CardAnswered,
    SeatUpdated,
    CompactionSummary,
    MigratedFromV4,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrbitEvent {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub ts: String,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_id: Option<String>,
    pub kind: EventKind,
    pub payload: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaimRecordV5 {
    pub claim_id: String,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_id: Option<String>,
    pub session: String,
    pub resources: Vec<String>,
    pub since: String,
    pub job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default)]
    pub liveness: LivenessState,
}

impl ClaimRecordV5 {
    pub fn to_claim_item(&self) -> ClaimItem {
        let (_liveness, stale_hints) = evaluate_claim_liveness(self);
        ClaimItem {
            claim: self.claim_id.clone(),
            task: self.task.clone(),
            session: self.session.clone(),
            resources: self.resources.clone(),
            since: self.since.clone(),
            job: self.job.clone(),
            stale_hints,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaimsFileV5 {
    pub schema_version: u32,
    pub revision: String,
    pub claims: Vec<ClaimRecordV5>,
}

impl Default for ClaimsFileV5 {
    fn default() -> Self {
        let mut f = Self {
            schema_version: V5_SCHEMA_VERSION,
            revision: String::new(),
            claims: Vec::new(),
        };
        let _ = f.recompute_revision();
        f
    }
}

impl ClaimsFileV5 {
    pub fn recompute_revision(&mut self) -> Result<String, OrbitError> {
        self.revision.clear();
        let bytes = serde_json::to_vec(self)
            .map_err(|e| OrbitError::invalid(format!("failed to serialize claims: {e}")))?;
        let hash = sha256_hex(&bytes);
        self.revision = hash.clone();
        Ok(hash)
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxMessage {
    pub id: String,
    pub ts: String,
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_id: Option<String>,
    pub from_actor: String,
    pub target_role: String,
    /// Optional per-seat / per-agent discriminator (e.g. `executor/pi-1` or `executor:backend`)
    /// so multiple agents sharing the same `(task_id, target_role)` coalesce, run lanes, and
    /// supersede independently without colliding.
    #[serde(
        default,
        alias = "role_id",
        alias = "seat_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_seat: Option<String>,
    pub kind: String,
    pub summary: String,
    pub board_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub force: bool,
}

pub fn check_slice_id(value: &str) -> Result<(), OrbitError> {
    check_task(value).map_err(|_| {
        OrbitError::invalid(
            "slice_id must be snake_case, start with a letter, and be <=64 characters",
        )
    })
}

pub fn check_actor(value: &str) -> Result<(), OrbitError> {
    if !is_valid_session(value) {
        return Err(OrbitError::invalid(format!(
            "invalid session/actor '{value}'"
        )));
    }
    Ok(())
}

pub fn check_role_name(value: &str) -> Result<(), OrbitError> {
    if is_valid_inbox_role(value) {
        Ok(())
    } else {
        Err(OrbitError::invalid(format!(
            "invalid role '{value}'; expected lowercase role slug [a-z][a-z0-9_]{{0,31}} or 'human'"
        )))
    }
}

pub fn check_resource_namespace(value: &str) -> Result<String, OrbitError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed != value
        || trimmed.contains('|')
        || trimmed
            .chars()
            .any(|c| (c as u32) < 32 || (c as u32) == 127)
    {
        return Err(OrbitError::invalid("invalid resource namespace"));
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() < 2
        || parts.iter().any(|p| {
            p.is_empty()
                || *p == "."
                || *p == ".."
                || !p
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
        })
    {
        return Err(OrbitError::invalid(
            "resource must be a canonical slash-separated namespace without dot segments",
        ));
    }
    Ok(trimmed.to_string())
}

pub fn resources_overlap(left: &str, right: &str) -> bool {
    left == right
        || left
            .strip_prefix(right)
            .is_some_and(|rest| rest.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub fn sanitize_msg(value: &str, max_len: usize) -> Result<String, OrbitError> {
    let cleaned = sanitize_line(value, max_len);
    if cleaned.is_empty() {
        return Err(OrbitError::invalid("message cannot be empty"));
    }
    Ok(cleaned)
}
