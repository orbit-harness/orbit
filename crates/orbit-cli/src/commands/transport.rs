//! `orbit transport` command handlers.

use std::path::{Path, PathBuf};

use orbit_core::install::{
    TransportSettingsV5, normalize_transport_fallback_order, normalize_transport_setting,
    resolve_effective_transport_settings, save_transport_default, save_transport_settings,
};
use orbit_core::v5::sessions::TransportKind;
use orbit_core::{OrbitError, resolve_root};
use serde_json::json;

use crate::cli::*;
use crate::output::*;

pub(crate) fn handle_transport_command(
    explicit_root: Option<&Path>,
    action: TransportCommands,
) -> Result<i32, OrbitError> {
    let repo_root = resolve_root(explicit_root, None).ok();
    match action {
        TransportCommands::List { format } | TransportCommands::Doctor { format } => {
            #[cfg(feature = "daemon")]
            {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| OrbitError::invalid(format!("init tokio runtime: {e}")))?;
                let report = rt.block_on(orbitd::diagnose_transports(repo_root.as_deref()));
                match format {
                    OutputFormat::Json => print_json(&report)?,
                    OutputFormat::Text => {
                        println!(
                            "Default transport: {} (source: {})",
                            report.configured_default, report.default_source
                        );
                        println!(
                            "Fallback order:    {} (source: {})",
                            report.fallback_order.join(" > "),
                            report.fallback_source
                        );
                        println!(
                            "Selected backend:  {} ({})",
                            report.selected_transport, report.selected_seat_model_label
                        );
                        println!("Selection reason:  {}", report.selection_reason);
                        println!();
                        println!("Backends:");
                        for e in &report.entries {
                            let mark = if e.selected { "*" } else { " " };
                            let status = if !e.enabled {
                                "disabled"
                            } else if e.available {
                                "available"
                            } else {
                                "unavailable"
                            };
                            let ver = e
                                .version
                                .as_deref()
                                .map(|v| format!(" [{v}]"))
                                .unwrap_or_default();
                            println!(
                                "  {mark} {:<14} [{:<11}] ({}){ver} — {}",
                                e.transport.as_str(),
                                status,
                                e.seat_model_label,
                                e.detail
                            );
                        }
                        println!();
                        println!("{}", report.seat_model_guidance);
                        println!("{}", report.scrollback_guidance);
                    }
                }
                Ok(0)
            }
            #[cfg(not(feature = "daemon"))]
            {
                let _ = (format, repo_root);
                Err(OrbitError::invalid(
                    "orbit transport list/doctor requires the `daemon` feature enabled at compile time",
                ))
            }
        }
        TransportCommands::Use {
            backend,
            local,
            clear,
            format,
        } => {
            let scope_root = if local {
                Some(resolve_root(explicit_root, None)?)
            } else {
                None
            };
            let next_default = if clear {
                None
            } else {
                let raw = backend.ok_or_else(|| {
                    OrbitError::invalid(
                        "pass a transport backend (`auto`, `native_termd`, `herdr_pane`, `rex_block`, `tmux_pane`, `acp`, `external_card`) or `--clear`",
                    )
                })?;
                Some(normalize_transport_setting(&raw)?)
            };
            let saved_path = save_transport_default(next_default.clone(), scope_root.as_deref())?;
            let effective = resolve_effective_transport_settings(repo_root.as_deref());
            match format {
                OutputFormat::Json => print_json(&json!({
                    "scope": if local { "repo" } else { "global" },
                    "settings_path": saved_path.display().to_string(),
                    "saved_default": next_default,
                    "effective": effective,
                }))?,
                OutputFormat::Text => {
                    println!(
                        "Updated {} transport.default = {} ({})",
                        if local { "repo" } else { "global" },
                        next_default.as_deref().unwrap_or("(cleared -> auto)"),
                        saved_path.display()
                    );
                    println!(
                        "Effective default: {} (source: {})",
                        effective.default, effective.default_source
                    );
                }
            }
            Ok(0)
        }
        TransportCommands::Config {
            fallback,
            bin,
            termd_socket,
            enable,
            disable,
            local,
            clear,
            format,
        } => {
            let scope_root = if local {
                Some(resolve_root(explicit_root, None)?)
            } else {
                None
            };
            if local && (!bin.is_empty() || termd_socket.is_some()) {
                return Err(OrbitError::invalid(
                    "--bin and --termd-socket are global-only (~/.config/orbit/settings.json) for checkout safety; omit --local",
                ));
            }
            let is_write = clear
                || fallback.is_some()
                || !bin.is_empty()
                || termd_socket.is_some()
                || !enable.is_empty()
                || !disable.is_empty();
            let mut saved_path: Option<PathBuf> = None;
            if is_write {
                let mut current = if clear {
                    TransportSettingsV5::default()
                } else if let Some(ref r) = scope_root {
                    orbit_core::install::load_repo_settings_strict(r)?
                        .map(|s| s.transport)
                        .unwrap_or_default()
                } else {
                    orbit_core::install::load_global_settings_strict()?
                        .map(|s| s.transport)
                        .unwrap_or_default()
                };
                // Normalize pre-existing backend alias keys before mutating (apply aliases before
                // canonical keys so canonical entries always win, and strip bin/socket on `--local`).
                let mut norm_backends: std::collections::BTreeMap<
                    String,
                    orbit_core::install::TransportBackendOverride,
                > = std::collections::BTreeMap::new();
                let mut raw_entries: Vec<(String, orbit_core::install::TransportBackendOverride)> =
                    current.backends.into_iter().collect();
                raw_entries.sort_by_key(|(raw_k, _)| {
                    TransportKind::parse_str(raw_k)
                        .map(|k| k.as_str() == raw_k.trim())
                        .unwrap_or(false)
                });
                for (raw_k, over) in raw_entries {
                    let canon = TransportKind::parse_str(&raw_k)
                        .map(|k| k.as_str().to_string())
                        .unwrap_or_else(|_| raw_k.trim().to_ascii_lowercase());
                    let entry = norm_backends.entry(canon).or_default();
                    if over.enabled.is_some() {
                        entry.enabled = over.enabled;
                    }
                    if !local {
                        if over.bin.is_some() {
                            entry.bin = over.bin;
                        }
                        if over.socket.is_some() {
                            entry.socket = over.socket;
                        }
                    }
                }
                norm_backends.retain(|_, v| !v.is_empty());
                current.backends = norm_backends;
                if let Some(raw_fb) = fallback {
                    current.fallback_order = normalize_transport_fallback_order(&[raw_fb])?;
                }
                for spec in bin {
                    let (raw_k, raw_v) = spec.split_once('=').ok_or_else(|| {
                        OrbitError::invalid(format!(
                            "invalid --bin '{spec}'; expected <backend>=<path> (e.g. rex=/opt/homebrew/bin/rex)"
                        ))
                    })?;
                    let canon = TransportKind::parse_str(raw_k)?.as_str().to_string();
                    let val = raw_v.trim();
                    let entry = current.backends.entry(canon).or_default();
                    entry.bin = if val.is_empty() {
                        None
                    } else {
                        Some(val.to_string())
                    };
                }
                if let Some(sock) = termd_socket {
                    let entry = current
                        .backends
                        .entry("native_termd".to_string())
                        .or_default();
                    let trimmed = sock.trim();
                    entry.socket = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_string())
                    };
                }
                let mut enabled_set = std::collections::BTreeSet::new();
                for raw_en in enable {
                    let canon = TransportKind::parse_str(&raw_en)?.as_str().to_string();
                    enabled_set.insert(canon.clone());
                    current.backends.entry(canon).or_default().enabled = Some(true);
                }
                for raw_dis in disable {
                    let canon = TransportKind::parse_str(&raw_dis)?.as_str().to_string();
                    if enabled_set.contains(&canon) {
                        return Err(OrbitError::invalid(format!(
                            "cannot pass both --enable and --disable for backend '{canon}'"
                        )));
                    }
                    current.backends.entry(canon).or_default().enabled = Some(false);
                }
                current.backends.retain(|_, v| !v.is_empty());
                saved_path = Some(save_transport_settings(current, scope_root.as_deref())?);
            }
            let effective = resolve_effective_transport_settings(repo_root.as_deref());
            match format {
                OutputFormat::Json => print_json(&json!({
                    "scope": if local { "repo" } else { "global" },
                    "settings_path": saved_path.as_ref().map(|p| p.display().to_string()),
                    "effective": effective,
                }))?,
                OutputFormat::Text => {
                    if let Some(path) = saved_path {
                        println!("Saved transport settings to {}", path.display());
                    }
                    println!(
                        "Default:        {} (source: {})",
                        effective.default, effective.default_source
                    );
                    println!(
                        "Fallback order: {} (source: {})",
                        effective.fallback_order.join(" > "),
                        effective.fallback_source
                    );
                    if !effective.backends.is_empty() {
                        println!("Backend overrides:");
                        for (k, v) in &effective.backends {
                            println!(
                                "  {k}: enabled={:?} bin={:?} socket={:?}",
                                v.enabled, v.bin, v.socket
                            );
                        }
                    }
                }
            }
            Ok(0)
        }
    }
}

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    match command {
        Commands::Transport { action } => handle_transport_command(cli.root.as_deref(), action),
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
