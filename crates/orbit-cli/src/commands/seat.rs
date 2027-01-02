//! Role-seat commands: bind, unbind, seats.

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use orbit_actions::{NotifyAction, NotifyOutcome, infer_seat_from_next, notify_seat};
use orbit_core::storage::{JsonlDirStorage, OpenMode};
use orbit_core::v5::acp_catalog::find_acp_harness;
use orbit_core::v5::roles::{RoleRegistry, SeatKey};
use orbit_core::v5::roster_seen::{
    RosterDelta, commit_roster_seen, compute_roster_delta, refresh_hot_state_md_locked,
};
use orbit_core::v5::schema::{ExecutionMode, LivenessState};
use orbit_core::v5::sessions::{
    BindRoleRequest, SessionRecord, TransportKind, UnbindRoleRequest, list_sessions,
};
use orbit_core::{OrbitError, resolve_root};
use serde_json::json;

use orbit_core::storage::Storage;

use crate::cli::*;
#[cfg(feature = "daemon")]
use crate::commands::acp::acp_cwd_matches;
use crate::commands::acp::resolve_harness_command;
#[cfg(feature = "daemon")]
use crate::commands::daemon::build_tokio_runtime;
use crate::commands::interactive::resolve_bind_inputs;
use crate::format::{format_bind_text, format_unbind_text};
use crate::output::*;

pub(crate) fn canonical_path_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn resolve_bind_cwd(
    root: &std::path::Path,
    task: &str,
    explicit_cwd: Option<&std::path::Path>,
) -> Result<PathBuf, OrbitError> {
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
    let state = ro.get_task(task)?;
    let task_ws = orbit_core::v4::resolve_workspace(root, &state.workspace);
    let task_ws_canon =
        fs::canonicalize(&task_ws.path).unwrap_or_else(|_| PathBuf::from(&task_ws.path));
    if let Some(p) = explicit_cwd {
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| root.to_path_buf())
                .join(p)
        };
        let resolved = fs::canonicalize(&abs).unwrap_or(abs);
        if task_ws.is_worktree && resolved != task_ws_canon {
            eprintln!(
                "WARN: explicit --cwd {} differs from task '{}' workspace {}; binding seat to --cwd",
                resolved.display(),
                task,
                task_ws.path
            );
        }
        return Ok(resolved);
    }
    if task_ws.is_worktree {
        if let Ok(cur) = std::env::current_dir() {
            let cur_canon = fs::canonicalize(&cur).unwrap_or(cur);
            if cur_canon != task_ws_canon {
                eprintln!(
                    "WARN: current directory {} does not match task '{}' workspace {}; binding seat to task Workspace: {}",
                    cur_canon.display(),
                    task,
                    task_ws.path,
                    task_ws.path
                );
            }
        }
        return Ok(task_ws_canon);
    }
    // If invoked from inside a linked Git worktree belonging to `root`, prefer that worktree cwd!
    if let Ok(cur) = std::env::current_dir() {
        let cur_canon = fs::canonicalize(&cur).unwrap_or(cur);
        if let Ok(resolved_from_cur) = resolve_root(None, Some(&cur_canon))
            && resolved_from_cur == root
        {
            return Ok(cur_canon);
        }
    }
    Ok(task_ws_canon)
}

pub(crate) fn resolve_bind_acp_session(
    root: &std::path::Path,
    cwd: &std::path::Path,
    harness: Option<&str>,
    latest: bool,
    new_session: bool,
    timeout_secs: f64,
) -> Result<(Option<String>, Option<String>), OrbitError> {
    let harness = harness
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| {
            OrbitError::invalid(
                "--latest/--new-session with --transport acp requires --harness <h>",
            )
        })?;
    let (spec, argv) = resolve_harness_command(root, harness)?;
    #[cfg(feature = "daemon")]
    {
        let rt = build_tokio_runtime()?;
        if latest {
            let sessions = rt.block_on(orbitd::list_acp_sessions(&argv, cwd, timeout_secs))?;
            let chosen = sessions
                .iter()
                .find(|s| acp_cwd_matches(s.cwd.as_deref(), cwd))
                .or_else(|| sessions.first())
                .ok_or_else(|| {
                    OrbitError::invalid(format!(
                        "no ACP sessions found for harness '{}' and cwd {}",
                        spec.id,
                        cwd.display()
                    ))
                })?;
            let effective_cwd = chosen.cwd.clone().unwrap_or_else(|| {
                orbit_core::v5::acp_catalog::normalize_acp_cwd(cwd)
                    .display()
                    .to_string()
            });
            return Ok((Some(chosen.session_id.clone()), Some(effective_cwd)));
        }
        if new_session {
            let id = rt.block_on(orbitd::create_acp_session(&argv, cwd, timeout_secs))?;
            return Ok((
                Some(id),
                Some(
                    orbit_core::v5::acp_catalog::normalize_acp_cwd(cwd)
                        .display()
                        .to_string(),
                ),
            ));
        }
        Ok((
            None,
            Some(
                orbit_core::v5::acp_catalog::normalize_acp_cwd(cwd)
                    .display()
                    .to_string(),
            ),
        ))
    }
    #[cfg(not(feature = "daemon"))]
    {
        let _ = (argv, cwd, spec, latest, new_session, timeout_secs);
        Err(OrbitError::invalid(
            "orbit-cli was compiled without the `daemon` feature; rebuild with `--features daemon`",
        ))
    }
}

/// Resolve a CLI caller (`--by <actor>` or `--role <role>`) to a bound `(seat_key, session_id)`
/// on `task_id`, if any.
pub(crate) fn resolve_observer_seat(
    root: &Path,
    task_id: &str,
    actor_or_role: &str,
) -> Option<(String, String)> {
    let sessions = list_sessions(root, Some(task_id)).ok()?;
    let trimmed = actor_or_role.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(exact) = sessions
        .iter()
        .find(|s| s.session_id.eq_ignore_ascii_case(trimmed))
    {
        return Some((exact.seat_key(), exact.session_id.clone()));
    }
    let seat_tok = infer_seat_from_next(trimmed)?;
    let key = seat_tok.as_key();
    if let Some(by_key) = sessions.iter().find(|s| s.seat_key() == key) {
        return Some((by_key.seat_key(), by_key.session_id.clone()));
    }
    if !key.contains(':') {
        let mut matches = sessions.iter().filter(|s| s.role == key);
        let first = matches.next()?;
        if matches.next().is_none() {
            return Some((first.seat_key(), first.session_id.clone()));
        }
    }
    None
}

/// Write-path helper for CLI commands (`handoff`, `notify`, `slice`): computes the caller's
/// roster delta and refreshes `state.md` under lock when the team or `ROLE.md` changed.
/// Call [`commit_cli_roster_delta`] ONLY after emitting output to the user/agent.
pub(crate) fn prepare_cli_write_roster_delta(
    root: &Path,
    task_id: &str,
    actor: &str,
    lock_timeout: f64,
) -> Option<(String, RosterDelta)> {
    let (seat_key, session_id) = resolve_observer_seat(root, task_id, actor)?;
    let mut delta = compute_roster_delta(root, task_id, &seat_key, &session_id).ok()?;
    if delta.changed
        && !matches!(
            refresh_hot_state_md_locked(root, task_id, lock_timeout.min(1.0)),
            Ok(true)
        )
    {
        // Do not commit the snapshot if state.md refresh was skipped (busy lock) or failed;
        // otherwise a ROLE.md-only edit would stay stale in state.md with no future reminder.
        delta.pending_snapshot = None;
    }
    Some((seat_key, delta))
}

/// Persist the observer's `roster-seen` snapshot after CLI output has been emitted.
pub(crate) fn commit_cli_roster_delta(
    root: &Path,
    task_id: &str,
    seat_key: &str,
    delta: &RosterDelta,
) {
    if let Some(ref snap) = delta.pending_snapshot {
        let _ = commit_roster_seen(root, task_id, seat_key, snap);
    }
}

/// Pure read-only helper for `orbit status --task <id> --role <r>`: computes the roster delta
/// WITHOUT modifying `state.md`, `roster-seen/`, or acquiring any write locks.
pub(crate) fn readonly_status_roster_delta(
    root: &Path,
    task_id: &str,
    role_or_seat: &str,
) -> Option<RosterDelta> {
    let (seat_key, session_id) = resolve_observer_seat(root, task_id, role_or_seat)?;
    let delta = compute_roster_delta(root, task_id, &seat_key, &session_id).ok()?;
    delta.changed.then_some(delta)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_bind_command(
    root: &std::path::Path,
    task: Option<String>,
    role: Option<String>,
    slot: Option<String>,
    session: Option<String>,
    harness: Option<String>,
    transport: Option<String>,
    handle: Option<String>,
    acp_session: Option<String>,
    latest: bool,
    new_session: bool,
    cwd: Option<PathBuf>,
    model: Option<String>,
    thinking: Option<String>,
    host: Option<String>,
    pid: Option<u32>,
    replace: bool,
    notify: bool,
    format: Option<OutputFormat>,
    acp_timeout: f64,
    lock_timeout: f64,
) -> Result<i32, OrbitError> {
    let was_interactive_wizard = task.is_none() || role.is_none() || session.is_none();
    let resolved = resolve_bind_inputs(
        root,
        task,
        role,
        session,
        harness,
        transport,
        handle,
        acp_session.clone(),
        latest,
        new_session,
        cwd,
        pid,
    )?;
    let task = resolved.task;
    let role = resolved.role;
    let session = resolved.session;
    let harness = resolved.harness;
    let transport = resolved.transport;
    let handle = resolved.handle;
    let latest = resolved.latest;
    let new_session = resolved.new_session;
    let cwd = resolved.cwd;
    let pid = resolved.pid;
    let root = root.to_path_buf();

    let parsed_transport = TransportKind::parse_str(&transport)?;
    if latest && parsed_transport != TransportKind::Acp {
        return Err(OrbitError::invalid("--latest requires --transport acp"));
    }
    if new_session
        && !matches!(
            parsed_transport,
            TransportKind::Acp | TransportKind::NativeTermd
        )
    {
        return Err(OrbitError::invalid(
            "--new-session requires --transport acp or --transport native_termd",
        ));
    }
    let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly)?;
    let task_state = ro.get_task(&task)?;
    let task_ws = orbit_core::v4::resolve_workspace(&root, &task_state.workspace);
    let task_ws_path =
        fs::canonicalize(&task_ws.path).unwrap_or_else(|_| PathBuf::from(&task_ws.path));
    let bind_cwd = resolve_bind_cwd(&root, &task, cwd.as_deref())?;
    #[cfg(feature = "daemon")]
    let bind_transport_cfg = orbitd::TransportConfig::for_root(Some(&root));
    let mut resolved_termd_generation: Option<u64> = None;
    #[cfg_attr(not(feature = "termd"), allow(unused_mut))]
    let mut created_termd_id_for_rollback: Option<String> = None;
    let (resolved_handle, resolved_pid, detected_terminal_cwd) = if parsed_transport
        == TransportKind::NativeTermd
    {
        if new_session {
            let harness_raw = harness
                .as_deref()
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .ok_or_else(|| {
                    OrbitError::invalid(
                        "--new-session with --transport native_termd requires --harness <h>",
                    )
                })?;
            let argv = orbit_core::v5::acp_catalog::resolve_interactive_command(harness_raw)
                .ok_or_else(|| {
                    OrbitError::invalid(format!(
                        "harness '{harness_raw}' has no interactive_cmd configured in harnesses.json"
                    ))
                })?;
            #[cfg(feature = "termd")]
            {
                let (cols, rows) = orbit_core::settings::resolve_termd_default_size(Some(&root));
                let seat_key = match slot.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(sl) => format!("{role}:{sl}"),
                    None => role.clone(),
                };
                let mut labels = std::collections::BTreeMap::new();
                labels.insert("orbit_task_id".to_string(), task.clone());
                labels.insert("orbit_seat_key".to_string(), seat_key);
                labels.insert("orbit_session_id".to_string(), session.clone());
                labels.insert("harness".to_string(), harness_raw.to_string());
                let created = crate::commands::termd::create_native_termd_session(
                    &root,
                    &bind_cwd,
                    argv,
                    cols,
                    rows,
                    labels,
                    acp_timeout,
                )?;
                resolved_termd_generation = Some(created.generation);
                created_termd_id_for_rollback = Some(created.term_id.clone());
                (
                    Some(format!("termd://{}", created.term_id)),
                    created.child_pid.or(pid),
                    Some(bind_cwd.display().to_string()),
                )
            }
            #[cfg(not(feature = "termd"))]
            {
                let _ = argv;
                return Err(OrbitError::invalid(
                    "orbit-cli was compiled without the `termd` feature; rebuild with `--features termd`",
                ));
            }
        } else {
            let raw_handle = handle
                .map(|h| h.trim().to_string())
                .filter(|h| !h.is_empty())
                .or_else(|| {
                    std::env::var("ORBIT_TERMD_TERM_ID")
                        .ok()
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty())
                });
            let eff_handle = raw_handle.map(|h| {
                if h.starts_with("termd://") || h.starts_with("remote:") {
                    h
                } else {
                    format!("termd://{h}")
                }
            });
            #[cfg_attr(not(feature = "termd"), allow(unused_mut))]
            let mut eff_pid = pid;
            let detected_cwd: Option<String> = None;
            #[cfg(feature = "termd")]
            if let Some(ref h) = eff_handle
                && let Some(tid) = h.strip_prefix("termd://")
            {
                let summary =
                    crate::commands::termd::get_native_termd_session(&root, tid, lock_timeout)?;
                if summary.liveness != orbit_protocol::TermLiveness::Live {
                    return Err(OrbitError::invalid(format!(
                        "native termd session '{tid}' has already exited; refusing to bind dead session"
                    )));
                }
                resolved_termd_generation = Some(summary.generation);
                if eff_pid.is_none() {
                    eff_pid = summary.child_pid;
                }
            }
            #[cfg(not(feature = "termd"))]
            if let Some(ref h) = eff_handle
                && let Some(tid) = h.strip_prefix("termd://")
                && std::env::var("ORBIT_TERMD_TERM_ID")
                    .ok()
                    .as_deref()
                    .map(str::trim)
                    == Some(tid)
            {
                resolved_termd_generation = std::env::var("ORBIT_TERMD_GENERATION")
                    .ok()
                    .and_then(|v| v.trim().parse::<u64>().ok());
            }
            (eff_handle, eff_pid, detected_cwd)
        }
    } else if parsed_transport == TransportKind::TmuxPane {
        let eff_handle = handle
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
            .or_else(|| {
                std::env::var("TMUX_PANE")
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            });
        #[cfg(feature = "daemon")]
        let (eff_pid, detected_cwd) = {
            let mut eff_pid = pid;
            let mut detected_cwd: Option<String> = None;
            if let Some(ref pane) = eff_handle
                && (eff_pid.is_none() || cwd.is_none())
                && let Some(meta) =
                    orbitd::query_tmux_pane_meta_sync(pane, bind_transport_cfg.tmux_bin.as_deref())
            {
                if eff_pid.is_none() {
                    eff_pid = meta.pane_pid;
                }
                if cwd.is_none() {
                    detected_cwd = meta.current_path;
                }
            }
            (eff_pid, detected_cwd)
        };
        #[cfg(not(feature = "daemon"))]
        let (eff_pid, detected_cwd) = (pid, None);
        (eff_handle, eff_pid, detected_cwd)
    } else if parsed_transport == TransportKind::RexBlock {
        let raw_handle = handle
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
            .or_else(|| {
                std::env::var("REX_BLOCK")
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            });
        let eff_handle = raw_handle.map(|h| {
            if h.starts_with("rex://") {
                h
            } else {
                format!("rex://{h}")
            }
        });
        #[cfg(feature = "daemon")]
        let (eff_pid, detected_cwd) = {
            let mut eff_pid = pid;
            let mut detected_cwd: Option<String> = None;
            if let Some(ref rex_handle) = eff_handle
                && (eff_pid.is_none() || cwd.is_none())
                && let Some(meta) = orbitd::query_rex_block_meta_sync(
                    rex_handle,
                    bind_transport_cfg.rex_bin.as_deref(),
                )
            {
                if eff_pid.is_none() {
                    eff_pid = meta.pid;
                }
                if cwd.is_none() {
                    detected_cwd = meta.cwd;
                }
            }
            (eff_pid, detected_cwd)
        };
        #[cfg(not(feature = "daemon"))]
        let (eff_pid, detected_cwd) = (pid, None);
        (eff_handle, eff_pid, detected_cwd)
    } else if parsed_transport == TransportKind::HerdrPane {
        let raw_handle = handle
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
            .or_else(|| {
                std::env::var("HERDR_PANE_ID")
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            });
        let herdr_session = std::env::var("HERDR_SESSION")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("default"));
        let eff_handle = raw_handle.map(|h| {
            if h.starts_with("herdr://") || h.contains('/') {
                if h.starts_with("herdr://") {
                    h
                } else {
                    format!("herdr://{h}")
                }
            } else if let Some(ref sess) = herdr_session {
                format!("herdr://{sess}/{h}")
            } else {
                format!("herdr://{h}")
            }
        });
        #[cfg(feature = "daemon")]
        let (eff_pid, detected_cwd) = {
            let mut eff_pid = pid;
            let mut detected_cwd: Option<String> = None;
            if let Some(ref herdr_handle) = eff_handle
                && (eff_pid.is_none() || cwd.is_none())
                && let Some(meta) = orbitd::query_herdr_pane_meta_sync(
                    herdr_handle,
                    bind_transport_cfg.herdr_bin.as_deref(),
                )
            {
                if eff_pid.is_none() {
                    eff_pid = meta.pid;
                }
                if cwd.is_none() {
                    detected_cwd = meta.cwd;
                }
            }
            (eff_pid, detected_cwd)
        };
        #[cfg(not(feature = "daemon"))]
        let (eff_pid, detected_cwd) = (pid, None);
        (eff_handle, eff_pid, detected_cwd)
    } else {
        (handle, pid, None)
    };
    let (resolved_acp_session, effective_cwd) = if (latest || new_session)
        && parsed_transport == TransportKind::Acp
    {
        resolve_bind_acp_session(
            &root,
            &bind_cwd,
            harness.as_deref(),
            latest,
            new_session,
            acp_timeout,
        )?
    } else if cwd.is_some() {
        (acp_session, Some(bind_cwd.display().to_string()))
    } else if task_ws.is_worktree {
        if let Some(ref dcwd) = detected_terminal_cwd {
            let dcanon = fs::canonicalize(dcwd).unwrap_or_else(|_| PathBuf::from(dcwd));
            if dcanon != task_ws_path {
                eprintln!(
                    "WARN: detected terminal cwd {} differs from task '{}' workspace {}; binding seat to task Workspace: {}",
                    dcanon.display(),
                    task,
                    task_ws.path,
                    task_ws.path
                );
            }
        }
        (acp_session, Some(task_ws_path.display().to_string()))
    } else if let Some(dcwd) = detected_terminal_cwd {
        (acp_session, Some(dcwd))
    } else if parsed_transport == TransportKind::Acp {
        (acp_session, Some(bind_cwd.display().to_string()))
    } else {
        (acp_session, None)
    };
    let effective_cwd = effective_cwd.map(|raw| {
        orbit_core::v5::acp_catalog::normalize_acp_cwd(Path::new(&raw))
            .display()
            .to_string()
    });
    if let Some(ref eff_cwd) = effective_cwd {
        let eff_canon = canonical_path_string(Path::new(eff_cwd));
        let nonterminal_ids: Vec<String> = ro
            .list_tasks(false)?
            .into_iter()
            .map(|t| t.task_id)
            .collect();
        let mut collisions = Vec::new();
        for seat in list_sessions(&root, None).unwrap_or_default() {
            if seat.task_id == task || seat.liveness != LivenessState::Live {
                continue;
            }
            if !nonterminal_ids.iter().any(|id| id == &seat.task_id) {
                continue;
            }
            if let Some(scwd) = seat.cwd.as_deref().map(str::trim).filter(|c| !c.is_empty())
                && canonical_path_string(Path::new(scwd)) == eff_canon
            {
                collisions.push(format!(
                    "{}/{} ({})",
                    seat.task_id, seat.role, seat.session_id
                ));
            }
        }
        if !collisions.is_empty() {
            eprintln!(
                "WARN: cwd {} is shared with live seat(s) on another non-terminal task: {}; use one worktree + branch per task",
                eff_canon,
                collisions.join(", ")
            );
        }
    }
    let canonical_harness = if parsed_transport == TransportKind::Acp {
        harness.map(|raw| {
            find_acp_harness(&raw, Some(&root))
                .map(|s| s.id)
                .unwrap_or(raw)
        })
    } else {
        harness
    };
    let bind_req = BindRoleRequest {
        task_id: task,
        role,
        session_id: session,
        harness: canonical_harness,
        transport: parsed_transport,
        handle: resolved_handle,
        acp_session_id: resolved_acp_session,
        cwd: effective_cwd,
        model: model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        thinking: thinking
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        host,
        pid: resolved_pid,
        replace,
        liveness_override: None,
    }
    .with_slot(slot.as_deref());
    let bind_res = bind_req.and_then(|req| {
        orbit_actions::bind_seat_with_generation(
            &root,
            req,
            resolved_termd_generation,
            lock_timeout,
        )
    });
    let record = match bind_res {
        Ok(rec) => rec,
        Err(err) => {
            // Roll back any newly spawned native termd session so failed binds (e.g., occupied
            // seat without `--replace`) never leak an orphan child process.
            #[cfg(feature = "termd")]
            if let Some(ref tid) = created_termd_id_for_rollback {
                crate::commands::termd::terminate_native_termd_session(&root, tid, lock_timeout);
            }
            #[cfg(not(feature = "termd"))]
            let _ = &created_termd_id_for_rollback;
            return Err(err);
        }
    };
    if matches!(
        parsed_transport,
        TransportKind::RexBlock | TransportKind::HerdrPane | TransportKind::TmuxPane
    ) && record
        .handle
        .as_deref()
        .is_some_and(|h| !h.trim().is_empty() && !h.starts_with("remote:"))
        && record.liveness == LivenessState::Unverifiable
        && resolved_pid.is_none()
    {
        eprintln!(
            "WARN: local {} handle '{}' bound with liveness=unverifiable because multiplexer metadata (pid/cwd) could not be probed (e.g. sandboxed shell); always-on wakes will fail closed until rebound outside the sandbox or with --pid <PID>",
            record.transport.as_str(),
            record.handle.as_deref().unwrap_or("")
        );
    }
    let effective_fmt = resolve_output_format(format);
    let task_seats = list_sessions(&root, Some(&record.task_id)).unwrap_or_default();
    let task_exec_mode = JsonlDirStorage::open(&root, OpenMode::ReadOnly)
        .and_then(|ro| ro.get_task(&record.task_id))
        .map(|t| t.execution_mode)
        .ok();
    let live_planner = if record.role != "planner" && record.role != "solo" {
        task_seats
            .iter()
            .find(|s| s.role == "planner" && s.liveness == LivenessState::Live)
            .cloned()
    } else {
        None
    };

    let mut printed_peers_list = false;
    if effective_fmt == OutputFormat::Text {
        println!("{}", format_bind_text(&record));
        if let Ok(registry) = RoleRegistry::load(&root, Some(&record.task_id)) {
            if let Some(spec) = registry.get(&record.role) {
                println!("Role '{}': {}", spec.id, spec.description);
                if !spec.brief.trim().is_empty() {
                    println!("Brief: {}", spec.brief.trim());
                }
            }
            let seat_map: std::collections::BTreeMap<_, _> = task_seats
                .iter()
                .map(|s| (s.seat_key(), s.to_role_seat()))
                .collect();
            for peer_line in registry.bound_peers_guidance(&seat_map, Some(&record.seat_key())) {
                println!("{peer_line}");
            }
            printed_peers_list = true;
        }
    }

    // Only seed this newly bound seat's initial roster-seen snapshot when peer context was
    // actually printed (Text mode). In JSON/piped mode only the bound SessionRecord is printed,
    // so leaving roster-seen uncommitted ensures the seat receives cold-start team awareness on
    // its first status/handoff/notify/wake.
    if printed_peers_list
        && let Ok(delta) = compute_roster_delta(
            &root,
            &record.task_id,
            &record.seat_key(),
            &record.session_id,
        )
        && let Some(ref snap) = delta.pending_snapshot
    {
        let _ = commit_roster_seen(&root, &record.task_id, &record.seat_key(), snap);
    }

    // Optionally notify a live planner: explicit `--notify`, OR interactive omitted-flags wizard
    // confirmation (never prompts when explicit CLI flags are passed, avoiding PTY hangs).
    let mut notify_json_status: Option<serde_json::Value> = None;
    let is_manual_mode = task_exec_mode == Some(ExecutionMode::Manual);
    if notify && is_manual_mode {
        if effective_fmt == OutputFormat::Text {
            println!(
                "Skipped --notify: task '{}' is in manual mode (switch to auto-wake to enable planner pings)",
                record.task_id
            );
        } else {
            notify_json_status = Some(json!({
                "status": "skipped_manual_mode",
                "detail": format!("task '{}' is in manual mode", record.task_id),
            }));
        }
    } else if let Some(planner) = live_planner {
        let should_notify = if notify {
            true
        } else if !is_manual_mode
            && was_interactive_wizard
            && effective_fmt == OutputFormat::Text
            && io::stdin().is_terminal()
            && io::stdout().is_terminal()
        {
            print!(
                "Notify live planner '{}' now to re-plan? [y/N]: ",
                planner.session_id
            );
            let _ = io::stdout().flush();
            let mut answer = String::new();
            if io::stdin().read_line(&mut answer).is_ok() {
                matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
            } else {
                false
            }
        } else {
            false
        };

        if should_notify {
            match notify_seat(
                &root,
                NotifyAction {
                    task_id: record.task_id.clone(),
                    actor: record.session_id.clone(),
                    target: planner.seat_key(),
                    msg: format!(
                        "Joined task as {} ({})",
                        record.seat_key(),
                        record.session_id
                    ),
                    force: false,
                    op_id: None,
                },
                lock_timeout,
            ) {
                Ok(NotifyOutcome::Enqueued {
                    ticket_id,
                    target_seat,
                    ..
                }) => {
                    if effective_fmt == OutputFormat::Text {
                        println!("Notified planner ({target_seat}, ticket {ticket_id})");
                    } else {
                        notify_json_status = Some(json!({
                            "status": "enqueued",
                            "target_seat": target_seat,
                            "ticket_id": ticket_id,
                        }));
                    }
                }
                Ok(NotifyOutcome::HumanGateCard {
                    reason_code,
                    card_id,
                    detail,
                }) => {
                    if effective_fmt == OutputFormat::Text {
                        println!("Planner notify paused ({reason_code}, card {card_id}): {detail}");
                    } else {
                        notify_json_status = Some(json!({
                            "status": "paused",
                            "reason_code": reason_code,
                            "card_id": card_id,
                            "detail": detail,
                        }));
                    }
                }
                Err(e) => {
                    if effective_fmt == OutputFormat::Text {
                        eprintln!(
                            "WARN: failed to notify planner '{}': {e}",
                            planner.session_id
                        );
                    } else {
                        notify_json_status = Some(json!({
                            "status": "error",
                            "error": e.to_string(),
                        }));
                    }
                }
            }
        } else if effective_fmt == OutputFormat::Text && !is_manual_mode {
            println!(
                "Tip: planner '{}' is live; announce your seat with `orbit notify --task {} --to {} --by {} --msg \"Joined as {}\"` (or pass `--notify` on bind)",
                planner.session_id,
                record.task_id,
                planner.seat_key(),
                record.session_id,
                record.seat_key()
            );
        }
    } else if notify {
        if effective_fmt == OutputFormat::Text {
            println!(
                "Skipped --notify: no live planner seat is bound on task '{}'",
                record.task_id
            );
        } else {
            notify_json_status = Some(json!({
                "status": "skipped_no_live_planner",
                "detail": format!("no live planner seat is bound on task '{}'", record.task_id),
            }));
        }
    }

    if effective_fmt == OutputFormat::Json {
        let mut out = serde_json::to_value(&record)
            .map_err(|e| OrbitError::invalid(format!("serialize bind record: {e}")))?;
        if let Some(notify_val) = notify_json_status
            && let Some(obj) = out.as_object_mut()
        {
            obj.insert("notify".to_string(), notify_val);
        }
        print_json(&out)?;
    }
    Ok(0)
}

/// Resolve a bound seat by explicit `<role>:<slot>` / `seat_key` first, then by an unambiguous
/// bare role; bare roles with >=2 bound seats fail loudly listing all seat keys.
pub(crate) fn resolve_target_seat(
    root: &Path,
    task: &str,
    role: Option<&str>,
    seat: Option<&str>,
) -> Result<SessionRecord, OrbitError> {
    let seats = list_sessions(root, Some(task))?;
    let available = || {
        seats
            .iter()
            .map(|s| s.seat_key())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if seats.is_empty() {
        return Err(OrbitError::invalid(format!(
            "no bound seats on task '{task}'; run `orbit seats --task {task}`"
        )));
    }
    if let Some(seat_raw) = seat.map(str::trim).filter(|s| !s.is_empty()) {
        let key = SeatKey::parse(seat_raw)?.as_key();
        if let Some(found) = seats.iter().find(|s| s.seat_key() == key) {
            return Ok(found.clone());
        }
        if let Some(found) = seats.iter().find(|s| s.session_id == seat_raw) {
            return Ok(found.clone());
        }
        return Err(OrbitError::invalid(format!(
            "seat '{key}' is not bound on task '{task}' (bound: {})",
            available()
        )));
    }
    let role_raw = role
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OrbitError::invalid("pass --role <role> or --seat <role>:<slot>"))?;
    let lower = role_raw.to_ascii_lowercase();
    if lower.contains(':') {
        let key = SeatKey::parse(&lower)?.as_key();
        if let Some(found) = seats.iter().find(|s| s.seat_key() == key) {
            return Ok(found.clone());
        }
        return Err(OrbitError::invalid(format!(
            "seat '{key}' is not bound on task '{task}' (bound: {})",
            available()
        )));
    }
    let matching: Vec<&SessionRecord> = seats.iter().filter(|s| s.role == lower).collect();
    match matching.as_slice() {
        [] => Err(OrbitError::invalid(format!(
            "role '{lower}' is not bound on task '{task}'; run `orbit seats --task {task}` (bound: {})",
            available()
        ))),
        [only] => Ok((*only).clone()),
        many => {
            let keys = many
                .iter()
                .map(|s| s.seat_key())
                .collect::<Vec<_>>()
                .join(", ");
            Err(OrbitError::invalid(format!(
                "role '{lower}' is ambiguous on task '{task}' (matches {keys}); pass --seat <seat_key> or --role <role>:<slot>"
            )))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_seat_retire_command(
    root: &Path,
    task: String,
    seat: String,
    by: String,
    next: Option<String>,
    release_claims: bool,
    force: bool,
    format: Option<OutputFormat>,
    lock_timeout: f64,
) -> Result<i32, OrbitError> {
    let outcome = orbit_actions::retire_seat(
        root,
        orbit_actions::RetireSeatAction {
            task_id: task,
            actor: by,
            seat,
            new_next: next,
            release_claims,
            force,
        },
        lock_timeout,
    )?;
    match resolve_output_format(format) {
        OutputFormat::Json => print_json(&json!({
            "task": outcome.task_id,
            "kind": "seat_retired",
            "seat_key": outcome.seat_key,
            "session_id": outcome.session_id,
            "new_next": outcome.new_next,
            "released_claim_ids": outcome.released_claim_ids,
            "cancelled_wakes": outcome.cancelled_wakes,
            "event_id": outcome.event_id,
            "state": outcome.state.state.as_str(),
            "next": outcome.state.next,
        }))?,
        OutputFormat::Text => {
            println!(
                "Retired seat {}/{} (session {})",
                outcome.task_id, outcome.seat_key, outcome.session_id
            );
            if let Some(ref next) = outcome.new_next {
                println!("  Next: {next}");
            }
            if !outcome.released_claim_ids.is_empty() {
                println!(
                    "  Released claims: {}",
                    outcome.released_claim_ids.join(", ")
                );
            }
            if outcome.cancelled_wakes > 0 {
                println!("  Cancelled queued wakes: {}", outcome.cancelled_wakes);
            }
        }
    }
    Ok(0)
}

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    let acp_timeout = cli.acp_timeout();
    let lock_timeout = cli.lock_timeout();
    match command {
        Commands::Bind {
            task,
            role,
            slot,
            session,
            harness,
            transport,
            handle,
            acp_session,
            latest,
            new_session,
            cwd,
            model,
            thinking,
            host,
            pid,
            replace,
            notify,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            run_bind_command(
                &root,
                task,
                role,
                slot,
                session,
                harness,
                transport,
                handle,
                acp_session,
                latest,
                new_session,
                cwd,
                model,
                thinking,
                host,
                pid,
                replace,
                notify,
                format,
                acp_timeout,
                lock_timeout,
            )
        }
        Commands::Unbind {
            task,
            role,
            slot,
            seat,
            session,
            force,
            next,
            release_claims,
            retire,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let use_safe_retire = retire || seat.is_some() || next.is_some() || release_claims;
            let target = match (role, seat) {
                (Some(_), Some(_)) => {
                    return Err(OrbitError::invalid(
                        "pass either --role or --seat, not both",
                    ));
                }
                (None, None) => {
                    return Err(OrbitError::invalid("--role or --seat is required"));
                }
                (Some(role), None) => SeatKey::from_parts(&role, slot.as_deref())?.as_key(),
                (None, Some(seat)) => {
                    if slot.is_some() {
                        return Err(OrbitError::invalid("--slot cannot be combined with --seat"));
                    }
                    SeatKey::parse(&seat)?.as_key()
                }
            };
            if use_safe_retire {
                let actor = session.clone().unwrap_or_else(|| "human".to_string());
                return run_seat_retire_command(
                    &root,
                    task,
                    target,
                    actor,
                    next,
                    release_claims,
                    force,
                    format,
                    lock_timeout,
                );
            }
            let removed = orbit_actions::unbind_seat(
                &root,
                UnbindRoleRequest {
                    task_id: task,
                    role: target,
                    session_id: session,
                    force,
                },
                lock_timeout,
            )?;
            match resolve_output_format(format) {
                OutputFormat::Json => print_json(&removed)?,
                OutputFormat::Text => println!("{}", format_unbind_text(&removed)),
            }
            Ok(0)
        }
        Commands::Seats {
            task,
            current,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let mut seats = list_sessions(&root, task.as_deref())?;
            if current {
                let env_handles = collect_current_pane_handles(|k| std::env::var(k).ok());
                seats.retain(|s| seat_matches_current_pane(s, &env_handles));
            }
            let rows: Vec<_> = seats
                .iter()
                .map(|s| {
                    let status = orbit_core::v5::seat_status::read_seat_status(
                        &root,
                        &s.task_id,
                        &s.seat_key(),
                    )
                    .ok()
                    .flatten();
                    crate::format::SeatRow::new(s, status)
                })
                .collect();
            match resolve_output_format(format) {
                OutputFormat::Json => print_json(&rows)?,
                OutputFormat::Text if rows.is_empty() => {
                    if current {
                        println!("(no bound seat for current pane)");
                    } else {
                        println!("(no bound seats)");
                    }
                }
                OutputFormat::Text => {
                    for row in rows {
                        println!("{}", row.text());
                    }
                }
            }
            Ok(0)
        }
        Commands::Seat { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            match action {
                SeatCommands::Retire {
                    task,
                    seat,
                    by,
                    next,
                    release_claims,
                    force,
                    format,
                } => run_seat_retire_command(
                    &root,
                    task,
                    seat,
                    by,
                    next,
                    release_claims,
                    force,
                    format,
                    lock_timeout,
                ),
            }
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PaneHandle {
    Rex(String),
    Herdr {
        session: Option<String>,
        pane: String,
    },
    Tmux(String),
}

fn parse_rex_handle(raw: &str) -> Option<PaneHandle> {
    let trimmed = raw.trim();
    let norm = trimmed.strip_prefix("rex://").unwrap_or(trimmed).trim();
    (!norm.is_empty()).then(|| PaneHandle::Rex(norm.to_owned()))
}

fn parse_herdr_handle(raw: &str, default_session: Option<&str>) -> Option<PaneHandle> {
    let trimmed = raw.trim();
    let norm = trimmed.strip_prefix("herdr://").unwrap_or(trimmed).trim();
    if norm.is_empty() {
        return None;
    }
    if let Some((sess, pane)) = norm.split_once('/') {
        let pane = pane.trim();
        if pane.is_empty() {
            return None;
        }
        let sess = sess.trim();
        let session =
            (!sess.is_empty() && !sess.eq_ignore_ascii_case("default")).then(|| sess.to_owned());
        return Some(PaneHandle::Herdr {
            session,
            pane: pane.to_owned(),
        });
    }
    let session = default_session
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .map(str::to_owned);
    Some(PaneHandle::Herdr {
        session,
        pane: norm.to_owned(),
    })
}

fn parse_tmux_handle(raw: &str) -> Option<PaneHandle> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| PaneHandle::Tmux(trimmed.to_owned()))
}

fn pane_handles_match(a: &PaneHandle, b: &PaneHandle) -> bool {
    match (a, b) {
        (PaneHandle::Rex(x), PaneHandle::Rex(y)) => x == y,
        (PaneHandle::Tmux(x), PaneHandle::Tmux(y)) => x == y,
        (
            PaneHandle::Herdr {
                session: sx,
                pane: px,
            },
            PaneHandle::Herdr {
                session: sy,
                pane: py,
            },
        ) => px == py && (sx.is_none() || sy.is_none() || sx == sy),
        _ => false,
    }
}

fn collect_current_pane_handles(get: impl Fn(&str) -> Option<String>) -> Vec<PaneHandle> {
    let mut handles = Vec::new();
    let herdr_session = get("HERDR_SESSION")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("default"));
    if let Some(raw) = get("HERDR_PANE_ID")
        && let Some(h) = parse_herdr_handle(&raw, herdr_session.as_deref())
    {
        handles.push(h);
    }
    if let Some(raw) = get("REX_BLOCK")
        && let Some(h) = parse_rex_handle(&raw)
    {
        handles.push(h);
    }
    if let Some(raw) = get("TMUX_PANE")
        && let Some(h) = parse_tmux_handle(&raw)
    {
        handles.push(h);
    }
    handles
}

fn seat_matches_current_pane(seat: &SessionRecord, env_handles: &[PaneHandle]) -> bool {
    if env_handles.is_empty() {
        return false;
    }
    let Some(raw) = seat.handle.as_deref() else {
        return false;
    };
    let parsed = match seat.transport {
        TransportKind::RexBlock => parse_rex_handle(raw),
        TransportKind::HerdrPane => parse_herdr_handle(raw, None),
        TransportKind::TmuxPane => parse_tmux_handle(raw),
        TransportKind::Acp
        | TransportKind::ExternalCard
        | TransportKind::NativeTermd
        | TransportKind::PiRpc
        | TransportKind::OrbitPty
        | TransportKind::ColdResume => None,
    };
    parsed.is_some_and(|seat_h| {
        env_handles
            .iter()
            .any(|env_h| pane_handles_match(&seat_h, env_h))
    })
}

#[cfg(test)]
mod current_seat_tests {
    use super::*;

    fn mk_seat(transport: TransportKind, handle: Option<&str>) -> SessionRecord {
        serde_json::from_value(serde_json::json!({
            "task_id": "demo",
            "role": "planner",
            "session_id": "planner/01a2cf61",
            "transport": transport.as_str(),
            "handle": handle,
            "liveness": "live",
            "bound_at": "",
            "updated_at": ""
        }))
        .unwrap()
    }

    #[test]
    fn current_pane_matching_is_exact_and_immune_to_uuidv7_prefix_collision() {
        let planner = mk_seat(
            TransportKind::RexBlock,
            Some("rex://block:01a2cf61-71ac-7b4e-b456-e29be69391ec"),
        );
        let executor = mk_seat(
            TransportKind::RexBlock,
            Some("rex://block:01a2cf61-77c4-7883-99fa-597786898bde"),
        );

        let env_executor = collect_current_pane_handles(|k| match k {
            "REX_BLOCK" => Some("block:01a2cf61-77c4-7883-99fa-597786898bde".into()),
            _ => None,
        });
        assert!(seat_matches_current_pane(&executor, &env_executor));
        assert!(
            !seat_matches_current_pane(&planner, &env_executor),
            "shared UUIDv7 timestamp prefix must never match a sibling Rex block"
        );

        let env_prefixed = collect_current_pane_handles(|k| match k {
            "REX_BLOCK" => Some("rex://block:01a2cf61-71ac-7b4e-b456-e29be69391ec".into()),
            _ => None,
        });
        assert!(seat_matches_current_pane(&planner, &env_prefixed));
        assert!(!seat_matches_current_pane(&executor, &env_prefixed));
    }

    #[test]
    fn current_pane_matching_handles_herdr_sessions_tmux_and_empty_env() {
        let herdr_s1 = mk_seat(TransportKind::HerdrPane, Some("herdr://s1/w1:p2"));
        let herdr_bare = mk_seat(TransportKind::HerdrPane, Some("herdr://w1:p2"));
        let tmux = mk_seat(TransportKind::TmuxPane, Some("%42"));

        let env_s1 = collect_current_pane_handles(|k| match k {
            "HERDR_SESSION" => Some("s1".into()),
            "HERDR_PANE_ID" => Some("w1:p2".into()),
            _ => None,
        });
        assert!(seat_matches_current_pane(&herdr_s1, &env_s1));
        assert!(seat_matches_current_pane(&herdr_bare, &env_s1));

        let env_s2 = collect_current_pane_handles(|k| match k {
            "HERDR_SESSION" => Some("s2".into()),
            "HERDR_PANE_ID" => Some("w1:p2".into()),
            _ => None,
        });
        assert!(
            !seat_matches_current_pane(&herdr_s1, &env_s2),
            "distinct explicit Herdr sessions must not collide on the same pane id"
        );
        assert!(seat_matches_current_pane(&herdr_bare, &env_s2));

        let env_bare_herdr = collect_current_pane_handles(|k| match k {
            "HERDR_PANE_ID" => Some("w1:p2".into()),
            _ => None,
        });
        assert!(seat_matches_current_pane(&herdr_s1, &env_bare_herdr));

        let env_tmux = collect_current_pane_handles(|k| match k {
            "TMUX_PANE" => Some("%42".into()),
            _ => None,
        });
        assert!(seat_matches_current_pane(&tmux, &env_tmux));
        assert!(!seat_matches_current_pane(&herdr_s1, &env_tmux));

        let empty = collect_current_pane_handles(|_| None);
        assert!(!seat_matches_current_pane(&tmux, &empty));
    }
}
