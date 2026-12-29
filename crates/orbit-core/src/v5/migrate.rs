use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::OrbitError;
use crate::common::is_valid_task_id;
use crate::lock::AdvisoryLock;
use crate::root::{ROOT_INDEX, STATE_DIR, safe_relative_path, validate_canonical_root};
use crate::v4::reader::read_global_status;
use crate::v5::projector::{
    project_orbit_index, project_shared_readme, render_hot_state_md_with_root,
};
use crate::v5::schema::{
    ClaimRecordV5, ClaimsFileV5, EventKind, ExecutionMode, LivenessState, OrbitEvent, TaskMode,
    TaskStateV5, V5_CLAIMS_REL, V5_EVENTS_FILE, V5_SCHEMA_VERSION, V5_STATE_FILE, WorkState,
};
use crate::v5::{now_board_timestamp, now_rfc3339};

#[derive(Debug, Clone, Default)]
pub struct MigrationOptions {
    pub dry_run: bool,
    pub force_with_claims: bool,
    pub backup_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MigrationReport {
    pub dry_run: bool,
    pub backup_path: Option<String>,
    pub migrated_tasks: Vec<String>,
    pub preserved_closed_tasks: Vec<String>,
    pub skipped_v5_tasks: Vec<String>,
    pub migrated_claims: usize,
    pub warnings: Vec<String>,
}

/// Lossless, paused-writer & backup-gated v4 -> v5 migrator.
///
/// - Refuses when active claims exist unless `force_with_claims` is set.
/// - Creates a full backup copy of `ORBIT.md` + `.orbit/` before mutating disk.
/// - Converts active tasks to `state.json` + `events.jsonl` + projected Hot `state.md`.
/// - Converts closed tasks (`done`/`cancelled`) to `state.json` + `events.jsonl`
///   while leaving their existing `state.md` bodies **byte-for-byte intact**.
pub fn migrate_v4_to_v5(
    root: &Path,
    opts: &MigrationOptions,
) -> Result<MigrationReport, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let _lock = if !opts.dry_run {
        Some(AdvisoryLock::acquire(&canonical, ".orbit/migrate-v5", 5.0)?)
    } else {
        None
    };

    let v4_status = read_global_status(&canonical, true, false)?;
    if !v4_status.claims.is_empty() && !opts.force_with_claims {
        return Err(OrbitError::conflict(format!(
            "active claims ({}) present; pause writers and release claims before migrating (or pass --force)",
            v4_status.claims.len()
        )));
    }

    let mut report = MigrationReport {
        dry_run: opts.dry_run,
        backup_path: None,
        migrated_tasks: Vec::new(),
        preserved_closed_tasks: Vec::new(),
        skipped_v5_tasks: Vec::new(),
        migrated_claims: v4_status.claims.len(),
        warnings: Vec::new(),
    };

    let tasks_dir = canonical.join(STATE_DIR).join("tasks");
    if !tasks_dir.is_dir() {
        return Ok(report);
    }

    let mut planned_tasks: Vec<(TaskStateV5, Vec<OrbitEvent>, bool)> = Vec::new();
    let mut entries: Vec<PathBuf> = fs::read_dir(&tasks_dir)?
        .filter_map(|r| r.ok().map(|e| e.path()))
        .collect();
    entries.sort();

    for entry in entries {
        if !entry.is_dir() {
            continue;
        }
        let Some(task_id) = entry.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_valid_task_id(task_id) {
            continue;
        }
        let state_json = entry.join(V5_STATE_FILE);
        if state_json.is_file() {
            report.skipped_v5_tasks.push(task_id.to_string());
            continue;
        }
        let state_md_path = entry.join("state.md");
        if !state_md_path.is_file() {
            continue;
        }
        let raw_md = fs::read_to_string(&state_md_path)?;
        let history_path = entry.join("history.md");
        let raw_history = if history_path.is_file() {
            Some(fs::read_to_string(&history_path)?)
        } else {
            None
        };
        let (task_state, events) = parse_v4_board_to_v5(task_id, &raw_md, raw_history.as_deref())?;
        let is_closed = task_state.state.is_terminal();
        if is_closed {
            report.preserved_closed_tasks.push(task_id.to_string());
        } else {
            report.migrated_tasks.push(task_id.to_string());
        }
        planned_tasks.push((task_state, events, is_closed));
    }

    if opts.dry_run {
        return Ok(report);
    }

    // Backup before modifying any files.
    let backup_root = match &opts.backup_dir {
        Some(dir) => dir.clone(),
        None => default_backup_dir(&canonical),
    };
    create_v4_backup(&canonical, &backup_root)?;
    report.backup_path = Some(backup_root.to_string_lossy().into_owned());

    // Write claims.json + projected shared/README.md.
    let mut claims_file = ClaimsFileV5 {
        schema_version: V5_SCHEMA_VERSION,
        revision: String::new(),
        claims: v4_status
            .claims
            .iter()
            .map(|c| {
                let (pid, ttl) = parse_pid_ttl_from_job(&c.job);
                ClaimRecordV5 {
                    claim_id: c.claim.clone(),
                    task: c.task.clone(),
                    slice_id: None,
                    session: c.session.clone(),
                    resources: c.resources.clone(),
                    since: c.since.clone(),
                    job: c.job.clone(),
                    pid,
                    host: None,
                    ttl_seconds: ttl,
                    liveness: LivenessState::Unverifiable,
                }
            })
            .collect(),
    };
    claims_file.recompute_revision()?;
    let claims_path = safe_relative_path(&canonical, V5_CLAIMS_REL, true)?;
    let claims_bytes = serde_json::to_vec_pretty(&claims_file)
        .map_err(|e| OrbitError::invalid(format!("serialize claims.json: {e}")))?;
    atomic_write(&claims_path, &claims_bytes)?;

    let shared_readme_path = canonical.join(".orbit/shared/README.md");
    let existing_shared = fs::read_to_string(&shared_readme_path).ok();
    let projected_shared = project_shared_readme(existing_shared.as_deref(), &claims_file.claims);
    let safe_shared = safe_relative_path(&canonical, ".orbit/shared/README.md", true)?;
    atomic_write(&safe_shared, projected_shared.as_bytes())?;

    // Write each task's state.json, events.jsonl, and (for active tasks only) Hot state.md.
    let mut all_states = Vec::new();
    for (task_state, events, is_closed) in planned_tasks {
        let task_rel = format!(".orbit/tasks/{}", task_state.task_id);
        let state_json_path =
            safe_relative_path(&canonical, &format!("{task_rel}/{V5_STATE_FILE}"), true)?;
        let events_path =
            safe_relative_path(&canonical, &format!("{task_rel}/{V5_EVENTS_FILE}"), true)?;

        let mut jsonl = String::new();
        for ev in &events {
            let line = serde_json::to_string(ev)
                .map_err(|e| OrbitError::invalid(format!("serialize event: {e}")))?;
            jsonl.push_str(&line);
            jsonl.push('\n');
        }
        atomic_write(&events_path, jsonl.as_bytes())?;

        let state_bytes = serde_json::to_vec_pretty(&task_state)
            .map_err(|e| OrbitError::invalid(format!("serialize state.json: {e}")))?;
        atomic_write(&state_json_path, &state_bytes)?;

        if !is_closed {
            let hot_md = render_hot_state_md_with_root(&canonical, &task_state, &events, 20, 15);
            let md_path = safe_relative_path(&canonical, &format!("{task_rel}/state.md"), true)?;
            atomic_write(&md_path, hot_md.as_bytes())?;
        }
        all_states.push(task_state);
    }

    // Refresh ORBIT.md Active task index cleanly if ORBIT.md exists.
    let orbit_index_path = canonical.join(ROOT_INDEX);
    if orbit_index_path.is_file() {
        let existing_index = fs::read_to_string(&orbit_index_path).ok();
        let projected_index = project_orbit_index(existing_index.as_deref(), &all_states);
        let safe_index = safe_relative_path(&canonical, ROOT_INDEX, false)?;
        atomic_write(&safe_index, projected_index.as_bytes())?;
    }

    Ok(report)
}

fn default_backup_dir(root: &Path) -> PathBuf {
    let ts = now_rfc3339().replace([':', '-'], "");
    let git_dir = root.join(".git");
    if git_dir.is_dir() {
        git_dir.join("orbit-backups").join(format!("v4-to-v5-{ts}"))
    } else {
        root.join(STATE_DIR)
            .join(".backups")
            .join(format!("v4-to-v5-{ts}"))
    }
}

fn create_v4_backup(root: &Path, backup_dir: &Path) -> Result<(), OrbitError> {
    fs::create_dir_all(backup_dir)?;
    let orbit_md = root.join(ROOT_INDEX);
    if orbit_md.is_file() {
        fs::copy(&orbit_md, backup_dir.join(ROOT_INDEX))?;
    }
    let dot_orbit = root.join(STATE_DIR);
    if dot_orbit.is_dir() {
        copy_dir_filtered(&dot_orbit, &backup_dir.join(STATE_DIR))?;
    }
    Ok(())
}

fn copy_dir_filtered(src: &Path, dst: &Path) -> Result<(), OrbitError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".locks" || name == ".backups" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            copy_dir_filtered(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), OrbitError> {
    let parent = path
        .parent()
        .ok_or_else(|| OrbitError::invalid("missing parent directory"))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("orbit-tmp");
    let tmp = parent.join(format!(".{name}.tmp.{}", std::process::id()));
    let mut file = fs::File::create(&tmp)?;
    use std::io::Write;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

fn parse_pid_ttl_from_job(job: &str) -> (Option<u32>, Option<u64>) {
    let mut pid = None;
    let mut ttl = None;
    for token in job.split(|c: char| c.is_whitespace() || matches!(c, ';' | ',' | '(' | ')')) {
        if let Some(rest) = token.strip_prefix("pid=")
            && let Ok(val) = rest.parse::<u32>()
        {
            pid = Some(val);
        } else if let Some(rest) = token.strip_prefix("ttl=") {
            // v4 `coord.py claim --ttl` stores minutes (`ttl=15m`); accept explicit
            // seconds (`ttl=30s`) and bare values as seconds for older boards.
            let (digits, multiplier) = if let Some(minutes) = rest.strip_suffix('m') {
                (minutes, 60u64)
            } else if let Some(seconds) = rest.strip_suffix('s') {
                (seconds, 1u64)
            } else {
                (rest, 1u64)
            };
            if let Ok(val) = digits.parse::<u64>() {
                ttl = Some(val.saturating_mul(multiplier));
            }
        }
    }
    (pid, ttl)
}

/// Parse a v4 Markdown `state.md` (and optional `history.md`) into a lossless
/// `TaskStateV5` + chained `events.jsonl` vector.
pub fn parse_v4_board_to_v5(
    task_id: &str,
    raw_md: &str,
    raw_history: Option<&str>,
) -> Result<(TaskStateV5, Vec<OrbitEvent>), OrbitError> {
    let mut current_section = String::new();
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut scope_fields: BTreeMap<String, String> = BTreeMap::new();
    let mut open_questions: Vec<String> = Vec::new();
    let mut decision_bullets: Vec<String> = Vec::new();
    let mut handoff_bullets: Vec<String> = Vec::new();

    for raw_line in raw_md.lines() {
        let trimmed = raw_line.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            current_section = heading.trim().to_ascii_lowercase();
            continue;
        }
        if let Some(bullet) = trimmed.strip_prefix("- ") {
            match current_section.as_str() {
                "current state" => {
                    if let Some((k, v)) = split_kv(bullet) {
                        fields.insert(k, v);
                    }
                }
                "scope and acceptance" => {
                    if let Some((k, v)) = split_kv(bullet) {
                        scope_fields.insert(k, v);
                    }
                }
                "open questions" => {
                    if !bullet.is_empty() {
                        open_questions.push(bullet.to_string());
                    }
                }
                "decisions" => {
                    decision_bullets.push(bullet.to_string());
                }
                "handoffs" => {
                    handoff_bullets.push(bullet.to_string());
                }
                _ => {}
            }
        }
    }

    // Prepend any archived history.md handoffs/decisions so migration is 100% lossless.
    let mut archived_decisions = Vec::new();
    let mut archived_handoffs = Vec::new();
    if let Some(hist) = raw_history {
        let mut hsec = String::new();
        for line in hist.lines() {
            let trimmed = line.trim();
            if let Some(heading) = trimmed.strip_prefix("## ") {
                hsec = heading.trim().to_ascii_lowercase();
            } else if let Some(bullet) = trimmed.strip_prefix("- ") {
                if hsec.contains("decision") {
                    archived_decisions.push(bullet.to_string());
                } else if hsec.contains("handoff") {
                    archived_handoffs.push(bullet.to_string());
                }
            }
        }
    }
    let compacted_decision_count = archived_decisions.len();
    let compacted_handoff_count = archived_handoffs.len();
    archived_decisions.extend(decision_bullets);
    archived_handoffs.extend(handoff_bullets);

    let mode = fields
        .get("mode")
        .and_then(|v| TaskMode::parse_str(v).ok())
        .unwrap_or(TaskMode::Cowork);
    let state = fields
        .get("state")
        .or_else(|| fields.get("status"))
        .and_then(|v| WorkState::parse_str(v).ok())
        .unwrap_or(WorkState::Ready);

    let now = now_board_timestamp();
    let mut events = Vec::new();
    let mut seq: u64 = 1;

    let root_ev_id = format!("ev_{seq:06}");
    seq += 1;
    events.push(OrbitEvent {
        id: root_ev_id.clone(),
        parent_id: None,
        ts: now.clone(),
        actor: "system/migrate".to_string(),
        op_id: None,
        kind: EventKind::MigratedFromV4,
        payload: json!({"source": "v4_state_md", "task_id": task_id}),
        evidence: Vec::new(),
    });
    let mut prev_id = Some(root_ev_id);

    for bullet in &archived_decisions {
        let (ts, actor, msg) = parse_history_bullet(bullet, &now);
        let id = format!("ev_{seq:06}");
        seq += 1;
        events.push(OrbitEvent {
            id: id.clone(),
            parent_id: prev_id.clone(),
            ts,
            actor,
            op_id: None,
            kind: EventKind::Decision,
            payload: json!({"msg": msg}),
            evidence: Vec::new(),
        });
        prev_id = Some(id);
    }

    for bullet in &archived_handoffs {
        let (ts, actor, msg) = parse_history_bullet(bullet, &now);
        let id = format!("ev_{seq:06}");
        seq += 1;
        events.push(OrbitEvent {
            id: id.clone(),
            parent_id: prev_id.clone(),
            ts,
            actor,
            op_id: None,
            kind: EventKind::Handoff,
            payload: json!({"msg": msg}),
            evidence: Vec::new(),
        });
        prev_id = Some(id);
    }

    let mut task_state = TaskStateV5 {
        schema_version: V5_SCHEMA_VERSION,
        task_id: task_id.to_string(),
        goal: fields.get("goal").cloned().unwrap_or_default(),
        mode,
        execution_mode: ExecutionMode::AlwaysOn,
        acp_permission_policy: crate::v5::schema::AcpPermissionPolicy::default(),
        max_hops: crate::v5::schema::default_max_hops(),
        restart_limit: crate::v5::schema::default_restart_limit(),
        confirm_wake: false,
        hop_count: 0,
        state,
        stage: fields
            .get("stage")
            .cloned()
            .unwrap_or_else(|| "single_stage".to_string()),
        workspace: fields
            .get("workspace")
            .cloned()
            .unwrap_or_else(|| "(current workspace)".to_string()),
        record_path: fields
            .get("records")
            .cloned()
            .unwrap_or_else(|| format!(".orbit/tasks/{task_id}/README.md")),
        plan_path: fields.get("plan").cloned().unwrap_or_default(),
        planner: fields.get("planner").cloned().unwrap_or_default(),
        owner: fields.get("owner").cloned().unwrap_or_default(),
        executors: fields.get("executors").cloned().unwrap_or_default(),
        reviewer: fields
            .get("reviewer")
            .cloned()
            .unwrap_or_else(|| "(optional)".to_string()),
        next: fields.get("next").cloned().unwrap_or_default(),
        blocked_by: fields
            .get("blocked by / unblock")
            .or_else(|| fields.get("blocked by"))
            .cloned()
            .unwrap_or_default(),
        write_scope: scope_fields
            .get("write scope & non-goals")
            .cloned()
            .unwrap_or_default(),
        acceptance: scope_fields.get("acceptance").cloned().unwrap_or_default(),
        acceptance_check: scope_fields
            .get("planner-owned acceptance check (before `ready`)")
            .or_else(|| scope_fields.get("planner-owned acceptance check"))
            .cloned()
            .unwrap_or_default(),
        dependencies: scope_fields
            .get("dependencies")
            .cloned()
            .unwrap_or_default(),
        open_questions,
        seats: BTreeMap::new(),
        depends_on: Vec::new(),
        slices: Vec::new(),
        cards: Vec::new(),
        head_event_id: prev_id,
        handoff_count: archived_handoffs.len(),
        decision_count: archived_decisions.len(),
        compacted_handoff_count,
        compacted_decision_count,
        created_at: now.clone(),
        updated_at: now,
        rev_seq: 1,
        board_revision: String::new(),
    };
    task_state.recompute_revision()?;
    Ok((task_state, events))
}

fn split_kv(bullet: &str) -> Option<(String, String)> {
    let (raw_k, raw_v) = bullet.split_once(':')?;
    let key = raw_k
        .trim()
        .trim_matches('*')
        .trim_matches('`')
        .trim()
        .to_ascii_lowercase();
    let val = raw_v.trim().trim_matches('`').trim().to_string();
    Some((key, val))
}

fn parse_history_bullet(bullet: &str, fallback_ts: &str) -> (String, String, String) {
    // Expected: `YYYY-MM-DD HH:MM actor — msg` (or `--` / `-`)
    let sep = if bullet.contains(" — ") {
        " — "
    } else if bullet.contains(" -- ") {
        " -- "
    } else {
        return (
            fallback_ts.to_string(),
            "legacy/v4".to_string(),
            bullet.to_string(),
        );
    };
    let Some((prefix, msg)) = bullet.split_once(sep) else {
        return (
            fallback_ts.to_string(),
            "legacy/v4".to_string(),
            bullet.to_string(),
        );
    };
    let parts: Vec<&str> = prefix.split_whitespace().collect();
    if parts.len() >= 3 && parts[0].len() == 10 && parts[1].len() == 5 {
        let ts = format!("{} {}", parts[0], parts[1]);
        let actor = parts[2..].join(" ");
        (ts, actor, msg.trim().to_string())
    } else {
        (
            fallback_ts.to_string(),
            prefix.trim().to_string(),
            msg.trim().to_string(),
        )
    }
}
