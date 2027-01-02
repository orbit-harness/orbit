//! Task execution-mode, trust, and manual wake commands.

use orbit_actions::ModeAction;
use orbit_core::v5::schema::{AcpPermissionPolicy, ExecutionMode};
use orbit_core::v5::sessions::{TransportKind, list_sessions};
use orbit_core::{OrbitError, resolve_root};
use serde_json::json;

use crate::cli::*;
use crate::commands::seat::resolve_target_seat;
use crate::output::*;

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    let lock_timeout = cli.lock_timeout();
    match command {
        Commands::Mode {
            task,
            by,
            execution,
            acp_permissions,
            max_hops,
            restart_limit,
            confirm_wake,
            reset_hops,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let execution_mode = match execution {
                Some(raw) => Some(ExecutionMode::parse_str(&raw)?),
                None => None,
            };
            let acp_permission_policy = match acp_permissions {
                Some(raw) => Some(AcpPermissionPolicy::parse_str(&raw)?),
                None => None,
            };
            let updated = orbit_actions::toggle_mode(
                &root,
                ModeAction {
                    task_id: task.clone(),
                    actor: by,
                    execution_mode,
                    acp_permission_policy,
                    max_hops,
                    restart_limit,
                    confirm_wake,
                    reset_hops,
                    trust_file: None,
                },
                lock_timeout,
            )?;
            let mut warnings: Vec<String> = Vec::new();
            if updated.execution_mode == ExecutionMode::AlwaysOn {
                #[cfg(feature = "daemon")]
                {
                    if let Ok(st) = orbitd::daemon_status(&root)
                        && !st.running
                    {
                        warnings.push(format!(
                            "orbitd daemon is not running; start it with `orbit daemon start --background --root {}`",
                            root.display()
                        ));
                    }
                }
                if let Ok(seats) = list_sessions(&root, Some(&task)) {
                    if seats.is_empty() {
                        warnings.push(
                            "no role seats bound yet; bind via `orbit run ...` (inside tmux) or `orbit bind`"
                                .to_string(),
                        );
                    } else {
                        for seat in seats {
                            if seat.transport == TransportKind::ExternalCard
                                || seat.liveness != orbit_core::v5::schema::LivenessState::Live
                            {
                                warnings.push(format!(
                                    "seat '{}' ({}, {}) cannot auto-wake; rebind with native_termd/herdr_pane/rex_block/tmux_pane/acp/pi_rpc or expect Human Attention Cards",
                                    seat.role,
                                    seat.transport.as_str(),
                                    seat.liveness.as_str()
                                ));
                            }
                        }
                    }
                }
            }
            match resolve_output_format(format) {
                OutputFormat::Json => print_json(&json!({
                    "task": updated.task_id,
                    "execution_mode": updated.execution_mode.as_str(),
                    "acp_permission_policy": updated.acp_permission_policy.as_str(),
                    "acp_permissions": updated.acp_permission_policy.as_str(),
                    "max_hops": updated.max_hops,
                    "restart_limit": updated.restart_limit,
                    "confirm_wake": updated.confirm_wake,
                    "hop_count": updated.hop_count,
                    "revision": updated.board_revision,
                    "warnings": warnings,
                }))?,
                OutputFormat::Text => {
                    println!(
                        "Mode: task={} execution={} acp_permission_policy={} max_hops={} restart_limit={} confirm_wake={} hop_count={}",
                        updated.task_id,
                        updated.execution_mode.as_str(),
                        updated.acp_permission_policy.as_str(),
                        updated.max_hops,
                        updated.restart_limit,
                        updated.confirm_wake,
                        updated.hop_count
                    );
                    for w in &warnings {
                        println!("  WARN: {w}");
                    }
                }
            }
            Ok(0)
        }
        Commands::Trust { action } => {
            let note = "trust.json has been sunset; always-on mode is enabled directly via `orbit mode` (backend bin/socket overrides remain global-only in ~/.config/orbit/settings.json)";
            match action {
                TrustCommands::Add { path, .. } | TrustCommands::Check { path } => {
                    let target = match path {
                        Some(p) => resolve_root(Some(&p), None)?,
                        None => resolve_root(cli.root.as_deref(), None)?,
                    };
                    print_json(&json!({
                        "root": target.to_string_lossy(),
                        "trusted": true,
                        "sunset": true,
                        "note": note,
                    }))?;
                }
                TrustCommands::Remove { path } => {
                    let target = match path {
                        Some(p) => resolve_root(Some(&p), None)?,
                        None => resolve_root(cli.root.as_deref(), None)?,
                    };
                    print_json(&json!({
                        "root": target.to_string_lossy(),
                        "sunset": true,
                        "note": note,
                    }))?;
                }
                TrustCommands::List { format } => match format {
                    OutputFormat::Json => print_json(&json!({
                        "schema_version": 1,
                        "trusted_roots": [],
                        "sunset": true,
                        "note": note,
                    }))?,
                    OutputFormat::Text => {
                        println!("{note}");
                    }
                },
            }
            Ok(0)
        }
        Commands::Wake {
            task,
            role,
            seat,
            by,
            msg,
            force,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let target = resolve_target_seat(&root, &task, role.as_deref(), seat.as_deref())?;
            let target_key = target.seat_key();
            let outcome = orbit_actions::wake_role(
                &root,
                orbit_actions::WakeRoleAction {
                    task_id: task.clone(),
                    actor: by,
                    target_role: target_key.clone(),
                    summary: msg,
                    ticket_prefix: Some(if force {
                        "wake_force_".to_string()
                    } else {
                        "wake_cli_".to_string()
                    }),
                    trust_file: None,
                    force,
                },
                lock_timeout,
            )?;
            match outcome {
                orbit_actions::WakeRoleOutcome::Enqueued {
                    ticket_id,
                    target_role,
                    session_id,
                    hop_count,
                    max_hops,
                } => match resolve_output_format(format) {
                    OutputFormat::Json => print_json(&json!({
                        "status": "enqueued",
                        "ticket_id": ticket_id,
                        "task": task,
                        "target_role": target_role,
                        "session_id": session_id,
                        "force": force,
                        "hop_count": hop_count,
                        "max_hops": max_hops,
                    }))?,
                    OutputFormat::Text => {
                        println!(
                            "Enqueued{} wake {} for {}/{} (hops {}/{})",
                            if force { " forced" } else { "" },
                            ticket_id,
                            task,
                            target_role,
                            hop_count,
                            max_hops
                        );
                    }
                },
                orbit_actions::WakeRoleOutcome::HumanGateCard {
                    reason_code,
                    card_id,
                    detail,
                } => match resolve_output_format(format) {
                    OutputFormat::Json => print_json(&json!({
                        "status": "human_gate_card",
                        "task": task,
                        "target_role": target_key,
                        "reason_code": reason_code,
                        "card_id": card_id,
                        "detail": detail,
                    }))?,
                    OutputFormat::Text => {
                        println!("Wake paused ({reason_code}, card {card_id}): {detail}");
                    }
                },
            }
            Ok(0)
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
