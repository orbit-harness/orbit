use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use orbit_core::OrbitError;
use orbit_core::root::{ROOT_INDEX, STATE_DIR, safe_relative_path};
use orbit_core::storage::{JsonlDirStorage, OpenMode, Storage};
use orbit_core::v4::reader::{check_task, is_valid_task_id, read_global_status, read_task_status};
use orbit_core::v4::resolve_workspace;
use orbit_core::v5::schema::{
    ExecutionMode, LivenessState, OrbitEvent, TaskStateV5, V5_EVENTS_FILE, V5_STATE_FILE,
};
use orbit_core::v5::sessions::{list_sessions, set_task_workspace, write_scopes_overlap};
use orbit_core::v5::{evaluate_claim_liveness, now_rfc3339};
use serde::{Deserialize, Serialize};

use crate::v5_detect::{RepoStorageMode, detect_repo_storage_mode};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecRunRecord {
    pub task_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slice_id: Option<String>,
    pub run_id: String,
    pub cmd: Vec<String>,
    pub exit_code: i32,
    pub outcome: String,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_rev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_dirty: Option<bool>,
    pub started_at: String,
    pub finished_at: String,
    pub log_path: String,
    pub record_path: String,
}

/// Run a bounded command under `.orbit/tasks/<task_id>/runs/<run_id>/`,
/// capturing `output.log` and structured `run.json`.
pub fn run_exec(
    root: &Path,
    task_id: &str,
    slice_id: Option<String>,
    run_id: Option<String>,
    timeout_secs: Option<u64>,
    cmd: &[String],
) -> Result<ExecRunRecord, OrbitError> {
    check_task(task_id)?;
    if cmd.is_empty() {
        return Err(OrbitError::invalid(
            "orbit exec requires a command after `--`",
        ));
    }
    let rid = match run_id {
        Some(r) if !r.trim().is_empty() => validate_run_id(r.trim())?,
        _ => format!(
            "run_{}_{}",
            chrono::Utc::now().format("%Y%m%dT%H%M%SZ"),
            std::process::id()
        ),
    };

    let raw_workspace = load_task_workspace(root, task_id);
    let resolved = resolve_workspace(root, &raw_workspace);
    if let Some(warning) = resolved.warning {
        return Err(OrbitError::invalid(format!(
            "task '{task_id}' workspace is unavailable: {warning}"
        )));
    }
    let exec_cwd = PathBuf::from(&resolved.path);

    let log_rel = format!(".orbit/tasks/{task_id}/runs/{rid}/output.log");
    let rec_rel = format!(".orbit/tasks/{task_id}/runs/{rid}/run.json");
    let log_path = safe_relative_path(root, &log_rel, true)?;
    let rec_path = safe_relative_path(root, &rec_rel, true)?;

    let log_file = File::create(&log_path)?;
    let log_err = log_file.try_clone()?;

    let started_at = now_rfc3339();
    let started = Instant::now();

    let mut child = Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(&exec_cwd)
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .spawn()
        .map_err(|e| OrbitError::invalid(format!("failed to spawn '{}': {e}", cmd[0])))?;

    let mut timed_out = false;
    let exit_code = if let Some(limit_secs) = timeout_secs {
        let deadline = Instant::now() + Duration::from_secs(limit_secs);
        loop {
            if let Some(status) = child.try_wait()? {
                break status.code().unwrap_or(1);
            }
            if Instant::now() >= deadline {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break 124;
            }
            thread::sleep(Duration::from_millis(20));
        }
    } else {
        let status = child.wait()?;
        status.code().unwrap_or(1)
    };

    let duration_ms = started.elapsed().as_millis() as u64;
    let finished_at = now_rfc3339();
    let outcome = if timed_out {
        "timed_out".to_string()
    } else if exit_code == 0 {
        "succeeded".to_string()
    } else {
        "failed".to_string()
    };

    let (git_rev, git_dirty) = probe_git_state(&exec_cwd);

    let record = ExecRunRecord {
        task_id: task_id.to_string(),
        slice_id,
        run_id: rid,
        cmd: cmd.to_vec(),
        exit_code,
        outcome,
        duration_ms,
        git_rev,
        git_dirty,
        started_at,
        finished_at,
        log_path: log_rel,
        record_path: rec_rel,
    };

    let bytes = serde_json::to_vec_pretty(&record)
        .map_err(|e| OrbitError::invalid(format!("serialize run.json: {e}")))?;
    let mut rec_file = File::create(&rec_path)?;
    rec_file.write_all(&bytes)?;
    rec_file.sync_all()?;

    Ok(record)
}

fn load_task_workspace(root: &Path, task_id: &str) -> String {
    let mode = detect_repo_storage_mode(root);
    if matches!(mode, RepoStorageMode::V5 | RepoStorageMode::Mixed)
        && let Ok(ro) = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        && let Ok(task) = ro.get_task(task_id)
    {
        return task.workspace;
    }
    if let Ok(status) = read_task_status(root, task_id, None) {
        return status.workspace;
    }
    String::new()
}

fn validate_run_id(value: &str) -> Result<String, OrbitError> {
    if value.is_empty()
        || value.len() > 80
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        || value == "."
        || value == ".."
    {
        return Err(OrbitError::invalid(
            "run_id must be <=80 safe characters [A-Za-z0-9_.-]",
        ));
    }
    Ok(value.to_string())
}

fn probe_git_state(root: &Path) -> (Option<String>, Option<bool>) {
    let rev = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let dirty = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty());

    (rev, dirty)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seats: Vec<String>,
}

fn canonical_path_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

pub fn list_worktrees(root: &Path) -> Result<Vec<WorktreeEntry>, OrbitError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .map_err(|e| OrbitError::invalid(format!("failed to invoke git worktree: {e}")))?;
    if !output.status.success() {
        return Err(OrbitError::invalid(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();
    let mut cur: Option<WorktreeEntry> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if let Some(entry) = cur.take() {
                entries.push(entry);
            }
            continue;
        }
        if let Some(path) = trimmed.strip_prefix("worktree ") {
            if let Some(entry) = cur.take() {
                entries.push(entry);
            }
            cur = Some(WorktreeEntry {
                path: path.to_string(),
                head: None,
                branch: None,
                bare: false,
                detached: false,
                tasks: Vec::new(),
                seats: Vec::new(),
            });
        } else if let Some(entry) = cur.as_mut() {
            if let Some(head) = trimmed.strip_prefix("HEAD ") {
                entry.head = Some(head.to_string());
            } else if let Some(branch) = trimmed.strip_prefix("branch ") {
                entry.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_string(),
                );
            } else if trimmed == "bare" {
                entry.bare = true;
            } else if trimmed == "detached" {
                entry.detached = true;
            }
        }
    }
    if let Some(entry) = cur {
        entries.push(entry);
    }

    let tasks = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .ok()
        .and_then(|ro| ro.list_tasks(false).ok())
        .unwrap_or_default();
    let sessions = list_sessions(root, None).unwrap_or_default();
    for entry in &mut entries {
        let entry_canon = canonical_path_string(Path::new(&entry.path));
        for task in &tasks {
            let ws = resolve_workspace(root, &task.workspace);
            if ws.warning.is_none()
                && canonical_path_string(Path::new(&ws.path)) == entry_canon
                && !entry.tasks.iter().any(|t| t == &task.task_id)
            {
                entry.tasks.push(task.task_id.clone());
            }
        }
        for seat in &sessions {
            if let Some(cwd) = seat.cwd.as_deref().map(str::trim).filter(|c| !c.is_empty())
                && canonical_path_string(Path::new(cwd)) == entry_canon
            {
                let label = format!("{}/{} ({})", seat.task_id, seat.role, seat.session_id);
                if !entry.seats.contains(&label) {
                    entry.seats.push(label);
                }
            }
        }
        entry.tasks.sort();
        entry.seats.sort();
    }
    Ok(entries)
}

fn sync_router_files(root: &Path, wt: &Path) -> Result<Vec<String>, OrbitError> {
    let mut synced = Vec::new();
    for (rel, require_marker) in [
        ("AGENTS.md", false),
        (".claude/rules/orbit.md", false),
        ("CLAUDE.md", true),
    ] {
        let src = root.join(rel);
        if !src.is_file() {
            continue;
        }
        let dst = wt.join(rel);
        if dst.exists() {
            continue;
        }
        if require_marker {
            let Ok(content) = fs::read_to_string(&src) else {
                continue;
            };
            if !content.contains("orbit:router:start") {
                continue;
            }
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dst)?;
        synced.push(rel.to_string());
    }
    Ok(synced)
}

pub fn add_worktree(
    root: &Path,
    path: &Path,
    branch: Option<&str>,
    from_ref: Option<&str>,
    task_id: Option<&str>,
    actor: &str,
    lock_timeout: f64,
) -> Result<serde_json::Value, OrbitError> {
    if let Some(tid) = task_id {
        let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
        ro.get_task(tid).map_err(|e| {
            OrbitError::invalid(format!(
                "task '{tid}' must exist before adding a worktree: {e}"
            ))
        })?;
    }
    let target = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args(["worktree", "add"]);
    if let Some(b) = branch {
        cmd.args(["-b", b]);
    }
    cmd.arg(&target);
    if let Some(base) = from_ref {
        cmd.arg(base);
    }
    let output = cmd
        .output()
        .map_err(|e| OrbitError::invalid(format!("failed to invoke git worktree add: {e}")))?;
    if !output.status.success() {
        return Err(OrbitError::invalid(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    let canonical_wt = fs::canonicalize(&target).unwrap_or(target);
    let canonical_wt_str = canonical_wt.to_string_lossy().into_owned();
    let synced = sync_router_files(root, &canonical_wt)?;
    let mut payload = serde_json::json!({
        "action": "add",
        "path": canonical_wt_str,
        "branch": branch,
        "canonical_root": root.to_string_lossy(),
        "synced_router_files": synced,
    });
    if let Some(tid) = task_id {
        set_task_workspace(
            root,
            tid,
            actor,
            Some(&canonical_wt_str),
            None,
            lock_timeout,
        )?;
        payload["task_id"] = serde_json::json!(tid);
    }
    Ok(payload)
}

fn cleanup_synced_router_files(root: &Path, wt: &Path) {
    for rel in ["AGENTS.md", ".claude/rules/orbit.md", "CLAUDE.md"] {
        let src = root.join(rel);
        let dst = wt.join(rel);
        if !src.is_file() || !dst.is_file() {
            continue;
        }
        let tracked = Command::new("git")
            .arg("-C")
            .arg(wt)
            .args(["ls-files", "--error-unmatch", "--", rel])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if tracked {
            continue;
        }
        let same = match (fs::read(&src), fs::read(&dst)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if same {
            let _ = fs::remove_file(&dst);
        }
    }
    for dir in [".claude/rules", ".claude"] {
        let _ = fs::remove_dir(wt.join(dir));
    }
}

pub fn remove_worktree(
    root: &Path,
    path: &Path,
    force: bool,
) -> Result<serde_json::Value, OrbitError> {
    let target = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let resolved_path = fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
    if !force {
        let resolved_str = resolved_path.to_string_lossy().into_owned();
        let mut blocker_tasks = Vec::new();
        let mut blocker_seats = Vec::new();
        let mut blocker_claims = Vec::new();
        if let Ok(ro) = JsonlDirStorage::open(root, OpenMode::ReadOnly) {
            let all_tasks = ro.list_tasks(true).unwrap_or_default();
            for task in &all_tasks {
                if task.state.is_terminal() {
                    continue;
                }
                let ws = resolve_workspace(root, &task.workspace);
                if ws.warning.is_none()
                    && canonical_path_string(Path::new(&ws.path)) == resolved_str
                {
                    blocker_tasks.push(task.task_id.clone());
                }
            }
            for claim in ro.list_claims().unwrap_or_default() {
                let (_, stale_hints) = evaluate_claim_liveness(&claim);
                if !stale_hints.is_empty() {
                    continue;
                }
                let task_ws_matches = all_tasks
                    .iter()
                    .find(|t| t.task_id == claim.task)
                    .is_some_and(|t| {
                        let ws = resolve_workspace(root, &t.workspace);
                        ws.warning.is_none()
                            && canonical_path_string(Path::new(&ws.path)) == resolved_str
                    });
                let references_path = claim.resources.iter().any(|r| r.contains(&resolved_str))
                    || claim.job.contains(&resolved_str);
                if task_ws_matches || references_path {
                    blocker_claims.push(claim.claim_id.clone());
                }
            }
        }
        for seat in list_sessions(root, None).unwrap_or_default() {
            if seat.liveness != LivenessState::Live {
                continue;
            }
            if let Some(cwd) = seat.cwd.as_deref().map(str::trim).filter(|c| !c.is_empty())
                && canonical_path_string(Path::new(cwd)) == resolved_str
            {
                blocker_seats.push(format!("{}/{}", seat.task_id, seat.role));
            }
        }
        blocker_tasks.sort();
        blocker_tasks.dedup();
        blocker_seats.sort();
        blocker_seats.dedup();
        blocker_claims.sort();
        blocker_claims.dedup();
        if !blocker_tasks.is_empty() || !blocker_seats.is_empty() || !blocker_claims.is_empty() {
            let mut parts = Vec::new();
            if !blocker_tasks.is_empty() {
                parts.push(format!(
                    "non-terminal task(s): {}",
                    blocker_tasks.join(", ")
                ));
            }
            if !blocker_seats.is_empty() {
                parts.push(format!("live seat(s): {}", blocker_seats.join(", ")));
            }
            if !blocker_claims.is_empty() {
                parts.push(format!("active claim(s): {}", blocker_claims.join(", ")));
            }
            return Err(OrbitError::conflict(format!(
                "cannot remove worktree {} — still referenced by {}",
                resolved_path.display(),
                parts.join("; ")
            )));
        }
        // Only clean identical untracked router copies AFTER all safety guards pass!
        cleanup_synced_router_files(root, &resolved_path);
    }
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args(["worktree", "remove"]);
    if force {
        cmd.arg("--force");
    }
    cmd.arg(&target);
    let output = cmd
        .output()
        .map_err(|e| OrbitError::invalid(format!("failed to invoke git worktree remove: {e}")))?;
    if !output.status.success() {
        return Err(OrbitError::invalid(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(serde_json::json!({
        "action": "remove",
        "path": resolved_path.to_string_lossy(),
        "canonical_root": root.to_string_lossy(),
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DoctorReport {
    pub ok: bool,
    pub root: String,
    pub storage_mode: String,
    pub v5_tasks_checked: usize,
    pub v4_tasks_checked: usize,
    pub torn_jsonl_files: Vec<String>,
    pub stale_claims: Vec<String>,
    pub broken_links: Vec<String>,
    pub issues: Vec<String>,
    pub warnings: Vec<String>,
    /// Read-only per-harness hook adapter health for configured harnesses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harness_hooks: Vec<crate::setup::hooks::HarnessHookHealth>,
    /// Non-fatal hook diagnostics (corrupt JSON, Codex `config.toml` hints).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hook_warnings: Vec<String>,
}

/// Strictly read-only repository health check.
/// NEVER mutates files or repairs torn JSONL tails.
pub fn run_doctor(root: &Path) -> Result<DoctorReport, OrbitError> {
    let mode = detect_repo_storage_mode(root);
    let mut report = DoctorReport {
        ok: true,
        root: root.to_string_lossy().into_owned(),
        storage_mode: mode.as_str().to_string(),
        v5_tasks_checked: 0,
        v4_tasks_checked: 0,
        torn_jsonl_files: Vec::new(),
        stale_claims: Vec::new(),
        broken_links: Vec::new(),
        issues: Vec::new(),
        warnings: Vec::new(),
        harness_hooks: Vec::new(),
        hook_warnings: Vec::new(),
    };

    // Check v5 tasks & torn JSONL tails without mutating disk.
    let mut active_v5_tasks: Vec<TaskStateV5> = Vec::new();
    let tasks_dir = root.join(STATE_DIR).join("tasks");
    if tasks_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&tasks_dir)
    {
        let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|name| is_valid_task_id(name))
            .collect();
        names.sort();

        for task_id in names {
            let tdir = tasks_dir.join(&task_id);
            let state_json = tdir.join(V5_STATE_FILE);
            if state_json.is_file() {
                report.v5_tasks_checked += 1;
                match ro.get_task(&task_id) {
                    Ok(state) => {
                        if !state.state.is_terminal() {
                            for (label, raw_path) in [
                                ("record_path", state.record_path.as_str()),
                                ("plan_path", state.plan_path.as_str()),
                            ] {
                                let rel = raw_path.trim();
                                if rel.is_empty() || (label == "plan_path" && rel.starts_with('('))
                                {
                                    continue;
                                }
                                if !root.join(rel).is_file() {
                                    report.broken_links.push(format!(
                                        ".orbit/tasks/{task_id}/state.md -> {rel} ({label} missing)"
                                    ));
                                }
                            }
                            active_v5_tasks.push(state);
                        }
                    }
                    Err(err) => report.issues.push(format!("v5 task '{task_id}': {err}")),
                }
                let events_path = tdir.join(V5_EVENTS_FILE);
                if events_path.is_file() && has_torn_jsonl_tail(&events_path) {
                    let rel = format!(".orbit/tasks/{task_id}/{V5_EVENTS_FILE}");
                    report.torn_jsonl_files.push(rel.clone());
                    report
                        .issues
                        .push(format!("torn or invalid JSONL tail detected in {rel}"));
                }
            } else if tdir.join("state.md").is_file() {
                report.v4_tasks_checked += 1;
            }
            for md_name in ["state.md", "records.md", "README.md"] {
                let md_path = tdir.join(md_name);
                if md_path.is_file() {
                    check_markdown_links(&md_path, root, &mut report.broken_links);
                }
            }
        }
    }

    let orbit_index = root.join(ROOT_INDEX);
    if orbit_index.is_file() {
        check_markdown_links(&orbit_index, root, &mut report.broken_links);
    }
    for link in &report.broken_links {
        report.issues.push(format!("broken link: {link}"));
    }

    // Claims & 3-valued liveness inspection (read-only).
    if matches!(mode, RepoStorageMode::V5 | RepoStorageMode::Mixed) {
        let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
        match ro.list_claims() {
            Ok(claims) => {
                for c in claims {
                    let (liveness, hints) = evaluate_claim_liveness(&c);
                    if !hints.is_empty() {
                        let entry = format!(
                            "{} ({}, liveness={}): {}",
                            c.claim_id,
                            c.task,
                            liveness.as_str(),
                            hints.join(", ")
                        );
                        report.stale_claims.push(entry.clone());
                        report.warnings.push(format!("stale claim: {entry}"));
                    }
                }
            }
            Err(err) => report.issues.push(format!("claims.json unreadable: {err}")),
        }
    } else if mode == RepoStorageMode::V4
        && let Ok(v4) = read_global_status(root, true, false)
    {
        for c in v4.claims {
            if !c.stale_hints.is_empty() {
                let entry = format!("{} ({}): {}", c.claim, c.task, c.stale_hints.join(", "));
                report.stale_claims.push(entry.clone());
                report.warnings.push(format!("stale claim: {entry}"));
            }
        }
        for bad in v4.unreadable_tasks {
            report
                .issues
                .push(format!("unreadable v4 task '{}': {}", bad.task, bad.error));
        }
    }

    // Workspace, worktree, write_scope, and bound-seat health checks (read-only).
    if matches!(mode, RepoStorageMode::V5 | RepoStorageMode::Mixed) && !active_v5_tasks.is_empty() {
        let mut tasks_by_ws: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut ws_by_task: BTreeMap<String, (String, bool)> = BTreeMap::new();

        for state in &active_v5_tasks {
            let ws = resolve_workspace(root, &state.workspace);
            if ws.warning.is_some() {
                report.issues.push(format!(
                    "missing workspace for active task '{}': {}",
                    state.task_id, state.workspace
                ));
            } else {
                let ws_canon = canonical_path_string(Path::new(&ws.path));
                tasks_by_ws
                    .entry(ws_canon.clone())
                    .or_default()
                    .push(state.task_id.clone());
                ws_by_task.insert(state.task_id.clone(), (ws_canon, ws.is_worktree));
            }
        }

        for (ws_path, mut tids) in tasks_by_ws {
            if tids.len() >= 2 {
                tids.sort();
                report.warnings.push(format!(
                    "shared checkout {}: active tasks {} share one working tree; isolate with `orbit worktree add --task <id>`",
                    ws_path,
                    tids.join(", ")
                ));
            }
        }

        for i in 0..active_v5_tasks.len() {
            for j in (i + 1)..active_v5_tasks.len() {
                let a = &active_v5_tasks[i];
                let b = &active_v5_tasks[j];
                let overlaps = write_scopes_overlap(&a.write_scope, &b.write_scope);
                if !overlaps.is_empty() {
                    let pairs: Vec<String> = overlaps
                        .into_iter()
                        .map(|(ta, tb)| format!("{ta} <-> {tb}"))
                        .collect();
                    report.warnings.push(format!(
                        "overlapping write_scope between '{}' and '{}': {}",
                        a.task_id,
                        b.task_id,
                        pairs.join(", ")
                    ));
                }
            }
        }

        let active_map: BTreeMap<&str, &TaskStateV5> = active_v5_tasks
            .iter()
            .map(|t| (t.task_id.as_str(), t))
            .collect();
        for seat in list_sessions(root, None).unwrap_or_default() {
            let Some(task) = active_map.get(seat.task_id.as_str()) else {
                continue;
            };
            if let Some((task_ws_canon, is_wt)) = ws_by_task.get(&seat.task_id)
                && *is_wt
                && let Some(scwd) = seat.cwd.as_deref().map(str::trim).filter(|c| !c.is_empty())
            {
                let scwd_canon = canonical_path_string(Path::new(scwd));
                if scwd_canon != *task_ws_canon {
                    report.warnings.push(format!(
                        "seat cwd mismatch on '{}' ({}): seat cwd '{}' differs from task workspace '{}'",
                        seat.task_id, seat.role, scwd_canon, task_ws_canon
                    ));
                }
            }
            if task.execution_mode == ExecutionMode::AlwaysOn
                && seat.liveness == LivenessState::Unverifiable
            {
                report.warnings.push(format!(
                    "unverifiable seat on always-on task '{}' ({} / {}): wakes will fail closed until rebound with live pid/metadata",
                    seat.task_id,
                    seat.seat_key(),
                    seat.session_id
                ));
            }
        }
    }

    // Validate layered ROLE.md registry files (repo/global + active task-local).
    if let Err(err) = orbit_core::v5::roles::RoleRegistry::load(root, None) {
        report
            .issues
            .push(format!("invalid ROLE.md in role registry: {err}"));
    } else if let Ok(ro) = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        && let Ok(tasks) = ro.list_tasks(false)
    {
        for task in tasks {
            if let Err(err) = orbit_core::v5::roles::RoleRegistry::load(root, Some(&task.task_id)) {
                report.issues.push(format!(
                    "invalid task-local ROLE.md on task '{}': {err}",
                    task.task_id
                ));
            }
        }
    }

    // Read-only harness hook adapter health for configured harnesses (never mutates configs).
    let global_paths = orbit_core::install::OrbitGlobalPaths::resolve(None);
    let global_settings = orbit_core::install::load_global_settings();
    let hooks_enabled = global_settings
        .as_ref()
        .and_then(orbit_core::settings::GlobalSettingsV5::effective_enable_agent_hooks)
        .unwrap_or(true);
    let configured_harnesses = global_settings
        .as_ref()
        .map(|g| g.effective_harnesses().to_vec())
        .unwrap_or_default();
    if !configured_harnesses.is_empty() {
        let (harness_hooks, hook_warnings) =
            crate::setup::hooks::diagnose_hooks(&global_paths, &configured_harnesses);
        report.harness_hooks = harness_hooks;
        report.hook_warnings = hook_warnings;
        if hooks_enabled {
            for entry in &report.harness_hooks {
                if entry.status != "installed" {
                    report.issues.push(format!("harness '{}' hook adapter is {} ({}). Check the file and run `orbit install --global --refresh` or opt out with `--no-hooks`.",entry.harness,entry.status,entry.path));
                }
            }
            report.issues.extend(
                report
                    .hook_warnings
                    .iter()
                    .filter(|w| w.contains("hooks = false"))
                    .cloned(),
            );
        }
    }

    // Warn if an index.sqlite was mistakenly placed inside .orbit/
    if root.join(STATE_DIR).join("index.sqlite").exists() {
        report.issues.push(
            "found .orbit/index.sqlite inside .orbit/; SQLite cache must live on local SSD (~/.cache/orbit/index.sqlite)"
                .to_string(),
        );
    }

    report.ok = report.issues.is_empty();
    Ok(report)
}

fn has_torn_jsonl_tail(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return true;
    };
    let mut offset = 0usize;
    while offset < bytes.len() {
        let slice = &bytes[offset..];
        let Some(nl_rel) = slice.iter().position(|&b| b == b'\n') else {
            return !slice.iter().all(|b| b.is_ascii_whitespace());
        };
        let line = &slice[..nl_rel];
        offset += nl_rel + 1;
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        if serde_json::from_slice::<OrbitEvent>(line).is_err() {
            return true;
        }
    }
    false
}

fn check_markdown_links(file_path: &Path, root: &Path, broken: &mut Vec<String>) {
    let Ok(content) = fs::read_to_string(file_path) else {
        return;
    };
    let Some(parent) = file_path.parent() else {
        return;
    };
    let rel_file = file_path
        .strip_prefix(root)
        .unwrap_or(file_path)
        .to_string_lossy();

    let mut rest = content.as_str();
    while let Some(idx) = rest.find("](") {
        let after = &rest[(idx + 2)..];
        let Some(end) = after.find(')') else {
            break;
        };
        let target = after[..end].trim();
        rest = &after[(end + 1)..];
        if target.is_empty()
            || target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("mailto:")
            || target.starts_with('#')
            || target.starts_with("file://")
        {
            continue;
        }
        let path_part = target.split('#').next().unwrap_or(target).trim();
        if path_part.is_empty() || path_part.contains('<') || path_part.contains('>') {
            continue;
        }
        let resolved = parent.join(path_part);
        if !resolved.exists() {
            broken.push(format!("{rel_file} -> {path_part}"));
        }
    }
}
