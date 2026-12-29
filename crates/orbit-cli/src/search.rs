//! Direct-scan search over the `JsonlDir` SSOT (RFC 0006 Optional PR A).
//!
//! The disposable SQLite query cache crate was removed; `orbit search`
//! now always scans `.orbit/` directly, returns the exact same `SearchHit` JSON schema and
//! matching semantics as the former index, and never depends on optional features.

use std::path::{Path, PathBuf};

use orbit_core::storage::{EventQuery, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::now_rfc3339;
use orbit_core::v5::schema::{TaskSlice, TaskStateV5};
use orbit_core::{OrbitError, validate_canonical_root};
use serde::{Deserialize, Serialize};

/// Printed to stderr for every transitional `orbit index …` invocation.
pub const INDEX_DEPRECATION_NOTICE: &str = "WARN: `orbit index` is deprecated and will be removed in the next version; `orbit search` now scans .orbit/ directly without SQLite.";
/// Printed to stderr when `orbit install --global --no-local-index` is passed.
pub const NO_LOCAL_INDEX_DEPRECATION_NOTICE: &str = "WARN: `--no-local-index` is deprecated and will be removed in the next version; `orbit search` now scans .orbit/ directly without SQLite.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchHit {
    pub kind: String,
    pub task_id: String,
    pub item_id: String,
    pub snippet: String,
    pub ts: String,
}

/// Structured report emitted by the deprecated `orbit index rebuild` / `orbit index status`
/// subcommands during the one-version transition window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexCompatReport {
    pub deprecated: bool,
    pub index: String,
    pub mode: String,
    pub legacy_db_path: String,
    pub legacy_db_exists: bool,
    pub tasks_scanned: usize,
    pub slices_scanned: usize,
    pub events_scanned: usize,
    pub checked_at: String,
}

/// Resolve the legacy local-SSD SQLite cache path (`~/.cache/orbit/index.sqlite`).
/// Never creates or deletes anything; used only for diagnostic reporting.
pub fn resolve_legacy_cache_db_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("ORBIT_CACHE_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("index.sqlite");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("orbit").join("index.sqlite");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join(".cache")
                .join("orbit")
                .join("index.sqlite");
        }
    }
    std::env::temp_dir()
        .join("orbit-cache")
        .join("index.sqlite")
}

fn matches_needle(haystack: &str, needle: &str) -> bool {
    haystack.to_ascii_lowercase().contains(needle)
}

fn payload_msg(payload: &serde_json::Value) -> &str {
    payload
        .get("msg")
        .or_else(|| payload.get("summary"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

fn event_kind_str(kind: orbit_core::v5::schema::EventKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "event".to_string())
}

/// Always-fresh direct scan across tasks (including closed ones), slices, and events.
///
/// Matching semantics and output schema mirror the former SQLite index search:
/// - empty/whitespace-only query -> `OrbitError::invalid("search query cannot be empty")`
/// - `cap = limit.clamp(1, 500)`
/// - tasks ordered by `task_id` ASC, then slices by `(task_id ASC, slice_id ASC)`, then events
///   in reverse insertion order (`task_id` DESC, each task's events newest first)
pub fn direct_search(root: &Path, query: &str, limit: usize) -> Result<Vec<SearchHit>, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(OrbitError::invalid("search query cannot be empty"));
    }
    let needle = trimmed.to_ascii_lowercase();
    let cap = limit.clamp(1, 500);
    let storage = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let tasks = sorted_tasks_asc(&storage)?;
    let mut hits = Vec::new();

    for task in &tasks {
        if hits.len() >= cap {
            break;
        }
        let matched = matches_needle(&task.task_id, &needle)
            || matches_needle(&task.goal, &needle)
            || matches_needle(&task.next, &needle)
            || matches_needle(&task.stage, &needle);
        if matched {
            hits.push(SearchHit {
                kind: "task".to_string(),
                task_id: task.task_id.clone(),
                item_id: task.task_id.clone(),
                snippet: format!("{} (next: {})", task.goal, task.next),
                ts: task.updated_at.clone(),
            });
        }
    }

    if hits.len() < cap {
        'slices: for task in &tasks {
            let mut slices: Vec<&TaskSlice> = task.slices.iter().collect();
            slices.sort_by(|a, b| a.slice_id.cmp(&b.slice_id));
            for slice in slices {
                if hits.len() >= cap {
                    break 'slices;
                }
                let owner = slice.owner.as_deref().unwrap_or("");
                if matches_needle(&slice.slice_id, &needle)
                    || matches_needle(&slice.title, &needle)
                    || matches_needle(owner, &needle)
                {
                    hits.push(SearchHit {
                        kind: "slice".to_string(),
                        task_id: task.task_id.clone(),
                        item_id: slice.slice_id.clone(),
                        snippet: slice.title.clone(),
                        ts: slice.updated_at.clone(),
                    });
                }
            }
        }
    }

    if hits.len() < cap {
        let mut tasks_desc: Vec<&TaskStateV5> = tasks.iter().collect();
        tasks_desc.sort_by(|a, b| b.task_id.cmp(&a.task_id));
        'events: for task in tasks_desc {
            let mut events = storage.get_events(&task.task_id, &EventQuery::default())?;
            events.reverse();
            for ev in events {
                if hits.len() >= cap {
                    break 'events;
                }
                let msg = payload_msg(&ev.payload);
                let kind_str = event_kind_str(ev.kind);
                if matches_needle(msg, &needle)
                    || matches_needle(&ev.actor, &needle)
                    || matches_needle(&kind_str, &needle)
                {
                    hits.push(SearchHit {
                        kind: "event".to_string(),
                        task_id: task.task_id.clone(),
                        item_id: ev.id.clone(),
                        snippet: format!("{}: {}", ev.actor, msg),
                        ts: ev.ts.clone(),
                    });
                }
            }
        }
    }

    Ok(hits)
}

/// Build the deprecated `orbit index rebuild` / `orbit index status` compatibility report.
pub fn compat_report(root: &Path) -> Result<IndexCompatReport, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let storage = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let tasks = sorted_tasks_asc(&storage)?;
    let mut slices_scanned = 0usize;
    let mut events_scanned = 0usize;
    for task in &tasks {
        slices_scanned += task.slices.len();
        events_scanned += storage
            .get_events(&task.task_id, &EventQuery::default())?
            .len();
    }
    let legacy_db = resolve_legacy_cache_db_path();
    Ok(IndexCompatReport {
        deprecated: true,
        index: "removed".to_string(),
        mode: "direct_scan".to_string(),
        legacy_db_exists: legacy_db.is_file(),
        legacy_db_path: legacy_db.to_string_lossy().into_owned(),
        tasks_scanned: tasks.len(),
        slices_scanned,
        events_scanned,
        checked_at: now_rfc3339(),
    })
}

fn sorted_tasks_asc(storage: &JsonlDirStorage) -> Result<Vec<TaskStateV5>, OrbitError> {
    let mut tasks = storage.list_tasks(true)?;
    tasks.sort_by(|a, b| a.task_id.cmp(&b.task_id));
    Ok(tasks)
}
