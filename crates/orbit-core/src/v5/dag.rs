use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::OrbitError;
use crate::v5::schema::{DepKind, TaskSlice, TaskStateV5, WorkState};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReadyItem {
    pub id: String,
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_id: Option<String>,
    pub title: String,
    pub state: WorkState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// Validate that blocking edges across slices contain no cycles.
pub fn validate_slice_dag(slices: &[TaskSlice]) -> Result<(), OrbitError> {
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for s in slices {
        let deps = s
            .depends_on
            .iter()
            .filter(|e| matches!(e.kind, DepKind::Blocks | DepKind::ParentChild))
            .map(|e| e.target_id.as_str())
            .collect();
        adj.insert(s.slice_id.as_str(), deps);
    }
    detect_cycles(&adj, "slice")
}

/// Validate that blocking edges across tasks contain no cycles.
pub fn validate_task_dag(tasks: &[TaskStateV5]) -> Result<(), OrbitError> {
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    for t in tasks {
        let deps = t
            .depends_on
            .iter()
            .filter(|e| matches!(e.kind, DepKind::Blocks | DepKind::ParentChild))
            .map(|e| e.target_id.as_str())
            .collect();
        adj.insert(t.task_id.as_str(), deps);
    }
    detect_cycles(&adj, "task")
}

fn detect_cycles<'a>(adj: &HashMap<&'a str, Vec<&'a str>>, label: &str) -> Result<(), OrbitError> {
    let mut visited: HashSet<&'a str> = HashSet::new();
    let mut stack: HashSet<&'a str> = HashSet::new();

    for &node in adj.keys() {
        if !visited.contains(node) {
            dfs_cycle(node, adj, &mut visited, &mut stack, label)?;
        }
    }
    Ok(())
}

fn dfs_cycle<'a>(
    node: &'a str,
    adj: &HashMap<&'a str, Vec<&'a str>>,
    visited: &mut HashSet<&'a str>,
    stack: &mut HashSet<&'a str>,
    label: &str,
) -> Result<(), OrbitError> {
    visited.insert(node);
    stack.insert(node);
    if let Some(neighbors) = adj.get(node) {
        for &next in neighbors {
            if stack.contains(next) {
                return Err(OrbitError::invalid(format!(
                    "dependency cycle detected in {label} graph: {node} -> {next}"
                )));
            }
            if !visited.contains(next) && adj.contains_key(next) {
                dfs_cycle(next, adj, visited, stack, label)?;
            }
        }
    }
    stack.remove(node);
    Ok(())
}

/// Return unresolved `DepKind::Blocks` target IDs for a task.
/// `DiscoveredFrom` and `ParentChild` edges never block readiness.
pub fn unresolved_blockers_for_task(tasks: &[TaskStateV5], task: &TaskStateV5) -> Vec<String> {
    let by_id: HashMap<&str, WorkState> = tasks
        .iter()
        .map(|t| (t.task_id.as_str(), t.state))
        .collect();
    task.depends_on
        .iter()
        .filter(|e| e.kind == DepKind::Blocks)
        .filter(|e| by_id.get(e.target_id.as_str()).copied() != Some(WorkState::Done))
        .map(|e| e.target_id.clone())
        .collect()
}

/// Return unresolved `DepKind::Blocks` target slice IDs for a slice within `task`.
/// `DiscoveredFrom` and `ParentChild` edges never block readiness.
pub fn unresolved_blockers_for_slice(task: &TaskStateV5, slice: &TaskSlice) -> Vec<String> {
    let by_id: HashMap<&str, WorkState> = task
        .slices
        .iter()
        .map(|s| (s.slice_id.as_str(), s.state))
        .collect();
    slice
        .depends_on
        .iter()
        .filter(|e| e.kind == DepKind::Blocks)
        .filter(|e| by_id.get(e.target_id.as_str()).copied() != Some(WorkState::Done))
        .map(|e| e.target_id.clone())
        .collect()
}

/// List zero-blocker ready tasks (`state == Ready` and all `blocks` targets `Done`).
pub fn ready_tasks(tasks: &[TaskStateV5]) -> Vec<ReadyItem> {
    tasks
        .iter()
        .filter(|t| t.state == WorkState::Ready)
        .filter(|t| unresolved_blockers_for_task(tasks, t).is_empty())
        .map(|t| ReadyItem {
            id: t.task_id.clone(),
            task_id: t.task_id.clone(),
            slice_id: None,
            title: t.goal.clone(),
            state: t.state,
            owner: if t.owner.is_empty() {
                None
            } else {
                Some(t.owner.clone())
            },
        })
        .collect()
}

/// List zero-blocker ready slices within a task (`state == Ready` and all `blocks` slices `Done`).
pub fn ready_slices(task: &TaskStateV5) -> Vec<ReadyItem> {
    task.slices
        .iter()
        .filter(|s| s.state == WorkState::Ready)
        .filter(|s| unresolved_blockers_for_slice(task, s).is_empty())
        .map(|s| ReadyItem {
            id: format!("{}:{}", task.task_id, s.slice_id),
            task_id: task.task_id.clone(),
            slice_id: Some(s.slice_id.clone()),
            title: s.title.clone(),
            state: s.state,
            owner: s.owner.clone(),
        })
        .collect()
}
