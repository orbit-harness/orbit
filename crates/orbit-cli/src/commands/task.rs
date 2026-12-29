//! Task lifecycle, board, claims, migration, run, worktree, doctor commands.

use std::path::Path;

use orbit_actions::{
    ClaimAction, DecideAction, HandoffAction, ReleaseAction, WakeOutcome, WakeTriggerPolicy,
};
use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, SetStateV5Request};
use orbit_core::v4::{
    CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest, read_global_status,
    read_task_status,
};
use orbit_core::v5::migrate::{MigrationOptions, migrate_v4_to_v5};
use orbit_core::v5::schema::{ExecutionMode, TaskMode, WorkState};
use orbit_core::v5::sessions::write_scopes_overlap;
use orbit_core::{OrbitError, resolve_root};
use serde_json::json;

use orbit_core::storage::Storage;

use crate::cli::*;
use crate::commands::seat::canonical_path_string;
use crate::format::{format_global_status_text, format_task_status_text};
use crate::output::*;
use crate::power::{add_worktree, list_worktrees, remove_worktree, run_doctor, run_exec};
use crate::v5_detect::{is_v5_repo, is_v5_task};

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    let lock_timeout = cli.lock_timeout();
    match command {
        Commands::Status {
            format,
            all,
            task,
            role,
            attention,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            if let Some(task_id) = task {
                let data = if is_v5_task(&root, &task_id) {
                    let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly)?;
                    ro.task_status(&task_id, role.as_deref())?
                } else {
                    read_task_status(&root, &task_id, role.as_deref())?
                };
                match format {
                    OutputFormat::Text => println!("{}", format_task_status_text(&data)),
                    OutputFormat::Json => print_json(&data)?,
                }
            } else {
                if role.is_some() {
                    return Err(OrbitError::invalid("--role requires --task"));
                }
                let data = if is_v5_repo(&root) {
                    let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly)?;
                    ro.global_status(all, attention)?
                } else {
                    read_global_status(&root, all, attention)?
                };
                match format {
                    OutputFormat::Text => println!("{}", format_global_status_text(&data)),
                    OutputFormat::Json => print_json(&data)?,
                }
            }
            Ok(0)
        }
        Commands::InitTask {
            task,
            goal,
            by,
            mode,
            execution,
            stage,
            workspace,
            next,
            depends_on,
            write_scope,
            worktree,
            branch,
            from,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let mut rw =
                JsonlDirStorage::open(&root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
            let mut req = CreateTaskRequest::simple(&task, goal, &by);
            req.mode = TaskMode::parse_str(&mode)?;
            req.execution_mode = match execution.as_deref() {
                Some(raw) => ExecutionMode::parse_str(raw)?,
                None => orbit_core::install::resolve_default_execution_mode(Some(&root)),
            };
            req.stage = stage;
            req.workspace = workspace;
            if let Some(ws) = write_scope {
                req.write_scope = ws;
            }
            if let Some(wt_path) = worktree {
                orbit_core::v4::reader::check_task(&task)?;
                if rw.get_task(&task).is_ok() {
                    return Err(OrbitError::conflict(format!(
                        "task '{task}' already exists"
                    )));
                }
                let br = branch.unwrap_or_else(|| format!("task/{task}"));
                let wt = add_worktree(
                    &root,
                    &wt_path,
                    Some(&br),
                    from.as_deref(),
                    None,
                    &by,
                    lock_timeout,
                )?;
                if let Some(p) = wt.get("path").and_then(|v| v.as_str()) {
                    req.workspace = p.to_string();
                }
            }
            if req.mode == TaskMode::Solo {
                req.owner = by.clone();
                req.planner.clear();
            }
            if let Some(n) = next {
                req.next = n;
            }
            req.depends_on = depends_on
                .iter()
                .map(|raw| parse_dep_edge(raw))
                .collect::<Result<Vec<_>, _>>()?;

            let existing = rw.list_tasks(false)?;
            let req_ws = orbit_core::v4::resolve_workspace(&root, &req.workspace);
            let req_ws_canon = canonical_path_string(Path::new(&req_ws.path));
            let occupied: Vec<String> = existing
                .iter()
                .filter(|other| other.task_id != task)
                .filter(|other| {
                    let ws = orbit_core::v4::resolve_workspace(&root, &other.workspace);
                    ws.warning.is_none()
                        && canonical_path_string(Path::new(&ws.path)) == req_ws_canon
                })
                .map(|other| other.task_id.clone())
                .collect();
            if !occupied.is_empty() {
                eprintln!(
                    "WARN: workspace {} is already occupied by non-terminal task(s): {}; consider isolating parallel tasks with --worktree <path>",
                    req_ws_canon,
                    occupied.join(", ")
                );
            }
            if !req.write_scope.trim().is_empty() {
                for other in &existing {
                    if other.task_id == task {
                        continue;
                    }
                    if !write_scopes_overlap(&req.write_scope, &other.write_scope).is_empty() {
                        eprintln!(
                            "WARN: write_scope '{}' overlaps non-terminal task '{}' write_scope '{}'; use disjoint --write-scope or isolate with --worktree <path>",
                            req.write_scope.trim(),
                            other.task_id,
                            other.write_scope.trim()
                        );
                    }
                }
            }
            let created = rw.create_task(req)?;
            print_json(&created)?;
            Ok(0)
        }
        Commands::Handoff {
            task,
            by,
            msg,
            msg_file,
            state,
            stage,
            next,
            blocker,
            expected,
            op_id,
            decisions,
            print_prompt,
            inbox_role,
            wake,
            no_wake,
            next_role,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let text = read_text_flag(msg, msg_file, "--msg")?;
            if is_v5_task(&root, &task) {
                let parsed_state = match state {
                    Some(s) => Some(WorkState::parse_str(&s)?),
                    None => None,
                };
                let wake_policy = if no_wake {
                    WakeTriggerPolicy::NoWake
                } else if wake {
                    WakeTriggerPolicy::ForceWake
                } else {
                    WakeTriggerPolicy::AutoAlwaysOn
                };
                let outcome = orbit_actions::handoff(
                    &root,
                    HandoffAction {
                        task_id: task.clone(),
                        actor: by.clone(),
                        msg: text.clone(),
                        expected_revision: expected,
                        state: parsed_state,
                        stage,
                        next: next.clone(),
                        blocked_by: blocker,
                        decisions,
                        op_id,
                        inbox_target_role: inbox_role,
                        wake_policy,
                        next_role,
                        trust_file: None,
                    },
                    lock_timeout,
                )?;
                let cur = outcome.state;
                let mut payload = json!({
                    "task": cur.task_id,
                    "kind": "handoff",
                    "event_id": outcome.event.id,
                    "revision": cur.board_revision,
                    "state": cur.state.as_str(),
                    "stage": cur.stage,
                    "next": cur.next,
                });

                match outcome.wake {
                    WakeOutcome::NotEvaluated => {}
                    WakeOutcome::SkippedNoWake => {
                        payload["wake_status"] = json!("skipped_no_wake");
                    }
                    WakeOutcome::SkippedManual => {
                        payload["wake_status"] = json!("skipped_manual");
                    }
                    WakeOutcome::Enqueued {
                        target_role,
                        session_id,
                        hop_count,
                        ..
                    } => {
                        payload["hop_count"] = json!(hop_count);
                        payload["wake_status"] = json!("enqueued");
                        payload["wake_target_role"] = json!(target_role);
                        payload["wake_session"] = json!(session_id);
                    }
                    WakeOutcome::HumanGateCard {
                        reason_code,
                        card_id,
                        ..
                    } => {
                        payload["wake_status"] = json!("human_gate_card");
                        payload["wake_reason"] = json!(reason_code);
                        payload["card_id"] = json!(card_id);
                    }
                }

                print_json(&payload)?;
            } else {
                let bridge = CoordBridge::new(root, lock_timeout);
                let res = bridge.handoff(&HandoffRequest {
                    task,
                    by,
                    msg: text,
                    state,
                    stage,
                    next,
                    blocker,
                    expected,
                    op_id,
                    decisions,
                    print_prompt,
                })?;
                println!("{res}");
            }
            Ok(0)
        }
        Commands::Decide {
            task,
            by,
            msg,
            msg_file,
            kind,
            expected,
            op_id,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let text = read_text_flag(msg, msg_file, "--msg")?;
            if is_v5_task(&root, &task) {
                let outcome = orbit_actions::decide(
                    &root,
                    DecideAction {
                        task_id: task,
                        actor: by,
                        msg: text,
                        expected_revision: expected,
                        kind,
                        op_id,
                    },
                    lock_timeout,
                )?;
                print_json(&json!({
                    "task": outcome.state.task_id,
                    "kind": "decision",
                    "event_id": outcome.event.id,
                    "revision": outcome.state.board_revision,
                }))?;
            } else {
                let bridge = CoordBridge::new(root, lock_timeout);
                let res = bridge.decide(&DecideRequest {
                    task,
                    by,
                    msg: text,
                    kind,
                    expected,
                    op_id,
                })?;
                println!("{res}");
            }
            Ok(0)
        }
        Commands::SetState {
            task,
            by,
            state,
            next,
            blocker,
            msg,
            expected,
            op_id,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let parsed_state = WorkState::parse_str(&state)?;
            let mut rw =
                JsonlDirStorage::open(&root, OpenMode::ReadWrite)?.with_lock_timeout(lock_timeout);
            let (updated, event) = rw.set_state(SetStateV5Request {
                task_id: task,
                actor: by,
                state: parsed_state,
                expected_revision: expected,
                next,
                blocked_by: blocker,
                msg,
                op_id,
            })?;
            print_json(&json!({
                "task": updated.task_id,
                "kind": "set_state",
                "event_id": event.id,
                "revision": updated.board_revision,
                "state": updated.state.as_str(),
            }))?;
            Ok(0)
        }
        Commands::Claim {
            task,
            session,
            resources,
            job,
            slice,
            pid,
            host,
            ttl,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let record = orbit_actions::claim(
                &root,
                ClaimAction {
                    task_id: task,
                    slice_id: slice,
                    session,
                    resources,
                    job,
                    pid,
                    host,
                    ttl_seconds: ttl,
                },
                lock_timeout,
            )?;
            print_json(&record)?;
            Ok(0)
        }
        Commands::Release {
            task,
            session,
            claim,
            force,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            if is_v5_repo(&root) {
                let released = orbit_actions::release(
                    &root,
                    ReleaseAction {
                        claim_id: claim,
                        session,
                        force,
                    },
                    lock_timeout,
                )?;
                print_json(&released)?;
            } else {
                let bridge = CoordBridge::new(root, lock_timeout);
                let res = bridge.release(&ReleaseRequest {
                    task,
                    session,
                    claim,
                })?;
                println!("{res}");
            }
            Ok(0)
        }
        Commands::Migrate {
            dry_run,
            apply,
            force,
            backup_dir,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let effective_dry_run = dry_run || !apply;
            let report = migrate_v4_to_v5(
                &root,
                &MigrationOptions {
                    dry_run: effective_dry_run,
                    force_with_claims: force,
                    backup_dir,
                },
            )?;
            match format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => {
                    println!(
                        "Migration ({}): migrated={} preserved_closed={} skipped_v5={} claims={}",
                        if report.dry_run { "dry-run" } else { "applied" },
                        report.migrated_tasks.len(),
                        report.preserved_closed_tasks.len(),
                        report.skipped_v5_tasks.len(),
                        report.migrated_claims
                    );
                    if let Some(ref b) = report.backup_path {
                        println!("Backup: {b}");
                    }
                }
            }
            Ok(0)
        }
        Commands::Ready { task, format } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly)?;
            let items = match task {
                Some(ref tid) => ro.ready_slices(tid)?,
                None => ro.ready_tasks()?,
            };
            match format {
                OutputFormat::Json => print_json(&items)?,
                OutputFormat::Text => {
                    if items.is_empty() {
                        println!("(no ready items)");
                    } else {
                        for item in &items {
                            println!("{} [{}] — {}", item.id, item.state.as_str(), item.title);
                        }
                    }
                }
            }
            Ok(0)
        }
        Commands::Exec {
            task,
            slice,
            run_id,
            timeout_secs,
            cmd,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let record = run_exec(&root, &task, slice, run_id, timeout_secs, &cmd)?;
            print_json(&record)?;
            Ok(record.exit_code)
        }
        Commands::Worktree { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            match action {
                WorktreeCommands::List { format } => {
                    let entries = list_worktrees(&root)?;
                    match format {
                        OutputFormat::Json => print_json(&entries)?,
                        OutputFormat::Text => {
                            for e in &entries {
                                println!(
                                    "{} [{}]",
                                    e.path,
                                    e.branch.as_deref().unwrap_or("detached")
                                );
                                if !e.tasks.is_empty() {
                                    println!("  tasks: {}", e.tasks.join(", "));
                                }
                                if !e.seats.is_empty() {
                                    println!("  seats: {}", e.seats.join(", "));
                                }
                            }
                        }
                    }
                }
                WorktreeCommands::Add {
                    path,
                    branch,
                    from,
                    task,
                    by,
                } => {
                    let res = add_worktree(
                        &root,
                        &path,
                        branch.as_deref(),
                        from.as_deref(),
                        task.as_deref(),
                        &by,
                        lock_timeout,
                    )?;
                    print_json(&res)?;
                }
                WorktreeCommands::Remove { path, force } => {
                    let res = remove_worktree(&root, &path, force)?;
                    print_json(&res)?;
                }
            }
            Ok(0)
        }
        Commands::Doctor { format } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let report = run_doctor(&root)?;
            match format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => {
                    println!(
                        "Doctor: {} (mode={}, v5_tasks={}, v4_tasks={}, issues={}, warnings={})",
                        if report.ok { "OK" } else { "ISSUES" },
                        report.storage_mode,
                        report.v5_tasks_checked,
                        report.v4_tasks_checked,
                        report.issues.len(),
                        report.warnings.len()
                    );
                    for i in &report.issues {
                        println!("  ERROR: {i}");
                    }
                    for w in &report.warnings {
                        println!("  WARN: {w}");
                    }
                }
            }
            Ok(if report.ok { 0 } else { 1 })
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
