use std::fs;
use std::path::Path;

use orbit_core::root::STATE_DIR;
use orbit_core::v4::reader::is_valid_task_id;
use orbit_core::v5::schema::{V5_CLAIMS_REL, V5_STATE_FILE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoStorageMode {
    V5,
    V4,
    Mixed,
    Empty,
}

impl RepoStorageMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V5 => "v5",
            Self::V4 => "v4",
            Self::Mixed => "mixed",
            Self::Empty => "empty",
        }
    }
}

/// Returns true if `<root>/.orbit/tasks/<task_id>/state.json` exists.
pub fn is_v5_task(root: &Path, task_id: &str) -> bool {
    root.join(STATE_DIR)
        .join("tasks")
        .join(task_id)
        .join(V5_STATE_FILE)
        .is_file()
}

/// Detect whether `root` uses v5, v4, mixed, or empty Orbit layout.
pub fn detect_repo_storage_mode(root: &Path) -> RepoStorageMode {
    let has_v5_claims = root.join(V5_CLAIMS_REL).is_file();
    let tasks_dir = root.join(STATE_DIR).join("tasks");
    let mut v5_tasks = 0usize;
    let mut v4_only_tasks = 0usize;

    if let Ok(entries) = fs::read_dir(&tasks_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_valid_task_id(&name) {
                continue;
            }
            if path.join(V5_STATE_FILE).is_file() {
                v5_tasks += 1;
            } else if path.join("state.md").is_file() {
                v4_only_tasks += 1;
            }
        }
    }

    if (v5_tasks > 0 || has_v5_claims) && v4_only_tasks > 0 {
        RepoStorageMode::Mixed
    } else if v5_tasks > 0 || has_v5_claims {
        RepoStorageMode::V5
    } else if v4_only_tasks > 0 || root.join(".orbit/shared/README.md").is_file() {
        RepoStorageMode::V4
    } else {
        RepoStorageMode::Empty
    }
}

pub fn is_v5_repo(root: &Path) -> bool {
    matches!(
        detect_repo_storage_mode(root),
        RepoStorageMode::V5 | RepoStorageMode::Mixed
    )
}
