use serde::{Deserialize, Serialize};

pub const STATUS_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaimItem {
    pub claim: String,
    pub task: String,
    pub session: String,
    pub resources: Vec<String>,
    pub since: String,
    pub job: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_hints: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskSummary {
    pub task: String,
    pub mode: String,
    pub state: String,
    pub stage: String,
    pub workspace: String,
    pub board_revision: String,
    pub next: String,
    pub owner: String,
    pub planner: String,
    pub executors: String,
    pub blocked: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attention_reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnreadableTask {
    pub task: String,
    pub state: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlobalStatus {
    pub schema_version: u32,
    pub root: String,
    pub tasks: Vec<TaskSummary>,
    pub closed_tasks: usize,
    pub include_closed: bool,
    pub attention: bool,
    pub claims: Vec<ClaimItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable_tasks: Vec<UnreadableTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskStatus {
    pub schema_version: u32,
    pub root: String,
    pub task: String,
    pub mode: String,
    pub state: String,
    pub stage: String,
    pub workspace: String,
    pub board_revision: String,
    pub board_path: String,
    pub stage_path: Option<String>,
    pub stage_exists: Option<bool>,
    pub record_path: String,
    pub planner: String,
    pub owner: String,
    pub executors: String,
    pub reviewer: String,
    pub next: String,
    pub blocked: String,
    pub handoff_count: usize,
    pub decision_count: usize,
    pub shared_status: String,
    pub claims: Vec<ClaimItem>,
    pub other_claims_count: usize,
    pub readiness_warnings: Vec<String>,
    pub role: Option<String>,
    pub role_guidance: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceResolution {
    pub path: String,
    pub is_worktree: bool,
    pub warning: Option<String>,
}
