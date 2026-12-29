//! ACP command handlers (doctor, sessions, logs, config, models).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use orbit_core::install::{
    resolve_acp_profile, resolve_all_acp_profiles, resolve_configured_acp_harnesses,
    resolve_live_display_config, save_acp_harnesses, save_acp_profile, save_live_display_config,
};
use orbit_core::v5::acp_catalog::{
    AcpHarnessSpec, find_acp_harness, find_executable_in_path, load_acp_catalog,
    resolve_acp_command,
};
use orbit_core::v5::acp_events::{
    ACP_EVENTS_FILE, ACP_LOG_FILE, AcpLiveEvent, AcpTranscriptBlock, acp_run_dir,
    coalesce_acp_events, discover_role_runs, read_acp_events_incremental,
};
use orbit_core::{OrbitError, resolve_root};
use serde_json::{Value, json};

use crate::cli::*;
#[cfg(feature = "daemon")]
use crate::commands::daemon::build_tokio_runtime;
use crate::output::*;

fn handle_acp_command(
    root: &std::path::Path,
    action: AcpCommands,
    timeout_secs: f64,
) -> Result<i32, OrbitError> {
    match action {
        AcpCommands::List { format } => {
            let catalog = load_acp_catalog(Some(root));
            let (configured_raw, scope) = resolve_configured_acp_harnesses(Some(root));
            let configured_ids: std::collections::BTreeSet<String> = configured_raw
                .iter()
                .filter_map(|h| find_acp_harness(h, Some(root)).map(|s| s.id))
                .collect();
            let entries: Vec<AcpListEntry> = catalog
                .into_iter()
                .map(|spec| {
                    let is_cfg = configured_ids.contains(&spec.id);
                    acp_list_entry(&spec, root, is_cfg)
                })
                .collect();
            match format {
                OutputFormat::Json => print_json(&entries)?,
                OutputFormat::Text => {
                    println!(
                        "{:<2} {:<4} {:<13} {:<10} {:<5} COMMAND",
                        "", "TIER", "HARNESS", "STATUS", "PROTO"
                    );
                    for e in &entries {
                        let mark = if e.configured { "*" } else { " " };
                        let status = if e.binary_available {
                            "installed"
                        } else if e.available && e.source == "npx" {
                            "npx"
                        } else {
                            "missing"
                        };
                        let argv = if e.argv.is_empty() {
                            "(unresolved)".to_string()
                        } else {
                            e.argv.join(" ")
                        };
                        println!(
                            "{mark:<2} T{:<3} {:<13} {:<10} v{:<4} {argv}",
                            e.tier, e.id, status, e.protocol_version
                        );
                    }
                    if !configured_ids.is_empty() {
                        let list: Vec<&str> = configured_ids.iter().map(String::as_str).collect();
                        println!(
                            "\n* configured ({scope}): {} — edit with `orbit acp use <harnesses...>`",
                            list.join(", ")
                        );
                    }
                }
            }
            Ok(0)
        }
        AcpCommands::Use {
            harnesses,
            local,
            clear,
            format,
        } => {
            if clear && !harnesses.is_empty() {
                return Err(OrbitError::invalid(
                    "pass either harness names or --clear, not both",
                ));
            }
            if !clear && harnesses.is_empty() {
                let (configured, scope) = resolve_configured_acp_harnesses(Some(root));
                match format {
                    OutputFormat::Json => print_json(&json!({
                        "scope": scope,
                        "acp_harnesses": configured,
                    }))?,
                    OutputFormat::Text => {
                        if configured.is_empty() {
                            println!("ACP harnesses: (auto — none explicitly configured)");
                        } else {
                            println!("ACP harnesses ({scope}): {}", configured.join(", "));
                        }
                    }
                }
                return Ok(0);
            }
            let mut normalized = Vec::new();
            let mut seen = std::collections::BTreeSet::new();
            if !clear {
                for raw in &harnesses {
                    for part in raw.split(',') {
                        let trimmed = part.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let spec = find_acp_harness(trimmed, Some(root)).ok_or_else(|| {
                            OrbitError::invalid(format!(
                                "unknown ACP harness '{trimmed}'; run `orbit acp list` to see available harnesses"
                            ))
                        })?;
                        if seen.insert(spec.id.clone()) {
                            normalized.push(spec.id);
                        }
                    }
                }
            }
            let path =
                save_acp_harnesses(normalized.clone(), if local { Some(root) } else { None })?;
            let scope = if local { "repo_acp" } else { "global_acp" };
            match format {
                OutputFormat::Json => print_json(&json!({
                    "scope": scope,
                    "path": path.display().to_string(),
                    "acp_harnesses": normalized,
                }))?,
                OutputFormat::Text => {
                    if normalized.is_empty() {
                        println!("Cleared ACP harnesses in {}", path.display());
                    } else {
                        println!(
                            "Saved ACP harnesses ({scope}) to {}: {}",
                            path.display(),
                            normalized.join(", ")
                        );
                    }
                }
            }
            Ok(0)
        }
        AcpCommands::Doctor {
            harness,
            all,
            format,
        } => handle_acp_doctor(root, harness, all, timeout_secs, format),
        AcpCommands::Sessions {
            harness,
            cwd,
            format,
        } => handle_acp_sessions(root, &harness, cwd, timeout_secs, format),
        AcpCommands::Models {
            harness,
            cwd,
            session,
            format,
        } => handle_acp_models(
            root,
            &harness,
            cwd,
            session.as_deref(),
            timeout_secs,
            format,
        ),
        AcpCommands::Config {
            harness,
            model,
            thinking,
            live_thoughts,
            live_history,
            local,
            clear,
            format,
        } => handle_acp_config(
            root,
            harness,
            model,
            thinking,
            live_thoughts,
            live_history,
            local,
            clear,
            format,
        ),
        AcpCommands::Logs {
            task,
            role,
            ticket,
            follow,
            thoughts,
            no_thoughts,
            format,
        } => {
            let show_thoughts = if thoughts {
                true
            } else if no_thoughts {
                false
            } else {
                resolve_live_display_config(Some(root)).show_thoughts
            };
            handle_acp_logs(root, &task, role, ticket, follow, show_thoughts, format)
        }
    }
}

struct AcpLogTarget {
    role: String,
    ticket: String,
    events_path: Option<PathBuf>,
    log_path: Option<PathBuf>,
    origin: &'static str,
}

fn acp_block_kind_str(kind: orbit_core::v5::acp_events::AcpLiveEventKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "event".to_string())
}

fn acp_block_to_json(block: &AcpTranscriptBlock) -> Value {
    json!({
        "ts": block.ts,
        "kind": acp_block_kind_str(block.kind),
        "tag": block.kind.tag(),
        "text": block.text,
        "tool_id": block.tool_id,
        "tool_name": block.tool_name,
        "status": block.status,
        "args": block.args,
        "result": block.result,
        "card_id": block.card_id,
    })
}

fn format_acp_block_text(block: &AcpTranscriptBlock) -> String {
    let tag = block.kind.tag();
    match block.kind {
        orbit_core::v5::acp_events::AcpLiveEventKind::Tool => {
            let name = block.tool_name.as_deref().unwrap_or("tool");
            let status = block.status.as_deref().unwrap_or("running");
            let mut out = format!("{}  [TOOL] {}  {}", block.ts, name, status);
            if !block.text.is_empty() {
                out.push_str(&format!("  {}", block.text));
            }
            if let Some(args) = block.args.as_deref().filter(|s| !s.is_empty()) {
                out.push_str(&format!(
                    "
  args: {args}"
                ));
            }
            if let Some(res) = block.result.as_deref().filter(|s| !s.is_empty()) {
                out.push_str(&format!(
                    "
  result: {res}"
                ));
            }
            out
        }
        orbit_core::v5::acp_events::AcpLiveEventKind::Perm => {
            let status = block.status.as_deref().unwrap_or("pending");
            let card = block.card_id.as_deref().unwrap_or("-");
            let mut out = format!(
                "{}  [PERM] {}  status={} card_id={}",
                block.ts, block.text, status, card
            );
            if let Some(res) = block.result.as_deref().filter(|s| !s.is_empty()) {
                out.push_str(&format!("  ({res})"));
            }
            out
        }
        _ => format!("{}  [{}] {}", block.ts, tag, block.text),
    }
}

fn selected_log_targets(
    root: &Path,
    task: &str,
    role: Option<String>,
    ticket: Option<String>,
) -> Result<Vec<AcpLogTarget>, OrbitError> {
    let role_filter = role
        .map(|r| r.trim().to_ascii_lowercase())
        .filter(|r| !r.is_empty());
    if let Some(ticket) = ticket {
        let run_dir = acp_run_dir(root, task, &ticket);
        let events_path = run_dir.join(ACP_EVENTS_FILE);
        let log_path = run_dir.join(ACP_LOG_FILE);
        if !events_path.is_file() && !log_path.is_file() {
            return Err(OrbitError::invalid(format!(
                "no ACP transcript (acp_events.jsonl or acp.log) found for task '{task}' ticket '{ticket}'"
            )));
        }
        let mut detected_role = role_filter.clone().unwrap_or_else(|| "acp".to_string());
        if events_path.is_file() {
            let events = orbit_core::v5::acp_events::read_all_acp_events(&events_path);
            if let Some(first) = events.first() {
                detected_role = first.role.clone();
                if let Some(ref want) = role_filter
                    && !want.eq_ignore_ascii_case(&detected_role)
                {
                    return Err(OrbitError::invalid(format!(
                        "ticket '{ticket}' belongs to role '{}', not '{}'",
                        detected_role, want
                    )));
                }
            }
        }
        return Ok(vec![AcpLogTarget {
            role: detected_role,
            ticket,
            events_path: events_path.is_file().then_some(events_path),
            log_path: log_path.is_file().then_some(log_path),
            origin: "run",
        }]);
    }

    let by_role = discover_role_runs(root, task);
    let mut targets = Vec::new();
    let mut roles: Vec<String> = by_role.keys().cloned().collect();
    roles.sort();
    for r in roles {
        if let Some(ref want) = role_filter
            && !want.eq_ignore_ascii_case(&r)
        {
            continue;
        }
        if let Some(runs) = by_role.get(&r)
            && let Some(run) = runs.last()
        {
            let log_path = run
                .events_path
                .parent()
                .map(|p| p.join(ACP_LOG_FILE))
                .filter(|p| p.is_file());
            targets.push(AcpLogTarget {
                role: run.role.clone(),
                ticket: run.ticket_id.clone(),
                events_path: run.events_path.is_file().then(|| run.events_path.clone()),
                log_path,
                origin: "events",
            });
        }
    }

    if targets.is_empty() {
        // Graceful fallback: scan runs/*/acp.log when no structured acp_events.jsonl exists.
        let runs_dir = root.join(".orbit").join("tasks").join(task).join("runs");
        let mut candidates: Vec<(u64, PathBuf)> = Vec::new();
        if let Ok(entries) = fs::read_dir(&runs_dir) {
            for entry in entries.flatten() {
                let dir = entry.path();
                let log = dir.join(ACP_LOG_FILE);
                let meta = match fs::symlink_metadata(&log) {
                    Ok(m) if m.is_file() && !m.file_type().is_symlink() => m,
                    _ => continue,
                };
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                candidates.push((mtime, dir));
            }
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, dir) in candidates.into_iter().take(1) {
            let ticket = dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "acp_turn".to_string());
            let log_path = dir.join(ACP_LOG_FILE);
            targets.push(AcpLogTarget {
                role: role_filter.clone().unwrap_or_else(|| "acp".to_string()),
                ticket,
                events_path: None,
                log_path: log_path.is_file().then_some(log_path),
                origin: "log_fallback",
            });
        }
    }
    if targets.is_empty() {
        return Err(OrbitError::invalid(format!(
            "no ACP transcripts found for task '{task}'{}",
            role_filter
                .as_deref()
                .map(|r| format!(" role '{r}'"))
                .unwrap_or_default()
        )));
    }
    Ok(targets)
}

fn filter_acp_blocks(
    blocks: Vec<AcpTranscriptBlock>,
    show_thoughts: bool,
) -> Vec<AcpTranscriptBlock> {
    if show_thoughts {
        blocks
    } else {
        blocks
            .into_iter()
            .filter(|b| b.kind != orbit_core::v5::acp_events::AcpLiveEventKind::Thought)
            .collect()
    }
}

fn handle_acp_logs(
    root: &Path,
    task: &str,
    role: Option<String>,
    ticket: Option<String>,
    follow: bool,
    show_thoughts: bool,
    format: OutputFormat,
) -> Result<i32, OrbitError> {
    let targets = selected_log_targets(root, task, role, ticket)?;
    // Standard one-shot output for all selected targets.
    if !follow {
        if format == OutputFormat::Json && targets.len() == 1 {
            let target = &targets[0];
            if let Some(ref events_path) = target.events_path {
                let mut offset = 0u64;
                let events = read_acp_events_incremental(events_path, &mut offset);
                let blocks = filter_acp_blocks(coalesce_acp_events(&events), show_thoughts);
                let arr: Vec<Value> = blocks.iter().map(acp_block_to_json).collect();
                print_json(&arr)?;
            } else if let Some(ref log_path) = target.log_path {
                let lines = fs::read_to_string(log_path).unwrap_or_default();
                let arr: Vec<Value> = lines
                    .lines()
                    .map(|line| json!({"kind": "log", "text": line}))
                    .collect();
                print_json(&arr)?;
            }
            return Ok(0);
        }
        if format == OutputFormat::Json {
            let mut items = Vec::new();
            for target in &targets {
                let blocks = if let Some(ref events_path) = target.events_path {
                    let mut offset = 0u64;
                    let events = read_acp_events_incremental(events_path, &mut offset);
                    filter_acp_blocks(coalesce_acp_events(&events), show_thoughts)
                } else {
                    Vec::new()
                };
                items.push(json!({
                    "role": target.role,
                    "ticket": target.ticket,
                    "blocks": blocks.iter().map(acp_block_to_json).collect::<Vec<_>>(),
                    "origin": target.origin,
                }));
            }
            print_json(&items)?;
            return Ok(0);
        }
        for target in &targets {
            if targets.len() > 1 {
                println!(
                    "== {} · {} ({}) ==",
                    target.role, target.ticket, target.origin
                );
            }
            if let Some(ref events_path) = target.events_path {
                let mut offset = 0u64;
                let events = read_acp_events_incremental(events_path, &mut offset);
                for block in filter_acp_blocks(coalesce_acp_events(&events), show_thoughts) {
                    println!("{}", format_acp_block_text(&block));
                }
            } else if let Some(ref log_path) = target.log_path {
                let content = fs::read_to_string(log_path).unwrap_or_default();
                print!("{content}");
                if !content.ends_with('\n') && !content.is_empty() {
                    println!();
                }
            }
            let _ = io::stdout().flush();
        }
        return Ok(0);
    }

    // --follow: tail first target for new events / log lines until killed.
    let target = &targets[0];
    if let Some(ref events_path) = target.events_path {
        let mut offset = 0u64;
        let mut events: Vec<AcpLiveEvent> = read_acp_events_incremental(events_path, &mut offset);
        let mut blocks = filter_acp_blocks(coalesce_acp_events(&events), show_thoughts);
        let mut printed = if format == OutputFormat::Json {
            0usize
        } else {
            for block in &blocks {
                println!("{}", format_acp_block_text(block));
            }
            let _ = io::stdout().flush();
            blocks.len()
        };
        if format == OutputFormat::Json {
            let arr: Vec<Value> = blocks.iter().map(acp_block_to_json).collect();
            println!(
                "{}",
                serde_json::to_string(&arr).map_err(|e| OrbitError::invalid(e.to_string()))?
            );
            let _ = io::stdout().flush();
            printed = blocks.len();
        }
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let new_events = read_acp_events_incremental(events_path, &mut offset);
            if new_events.is_empty() {
                continue;
            }
            events.extend(new_events);
            blocks = filter_acp_blocks(coalesce_acp_events(&events), show_thoughts);
            if blocks.len() > printed {
                for block in &blocks[printed..] {
                    if format == OutputFormat::Json {
                        println!(
                            "{}",
                            serde_json::to_string(&acp_block_to_json(block))
                                .map_err(|e| OrbitError::invalid(e.to_string()))?
                        );
                    } else {
                        println!("{}", format_acp_block_text(block));
                    }
                }
                printed = blocks.len();
                let _ = io::stdout().flush();
            } else if !blocks.is_empty() && printed > 0 {
                // In-place tool/perm update changed the last already-printed block.
                let last = &blocks[blocks.len() - 1];
                if format == OutputFormat::Json {
                    println!(
                        "{}",
                        serde_json::to_string(&acp_block_to_json(last))
                            .map_err(|e| OrbitError::invalid(e.to_string()))?
                    );
                } else {
                    println!("{}", format_acp_block_text(last));
                }
                let _ = io::stdout().flush();
            }
        }
    } else if let Some(ref log_path) = target.log_path {
        let mut offset = 0u64;
        loop {
            if let Ok(bytes) = fs::read(log_path)
                && bytes.len() as u64 > offset
            {
                let start = offset as usize;
                let chunk = String::from_utf8_lossy(&bytes[start..]);
                if format == OutputFormat::Json {
                    for line in chunk.lines() {
                        let val = json!({"kind": "log", "text": line});
                        println!(
                            "{}",
                            serde_json::to_string(&val)
                                .map_err(|e| OrbitError::invalid(e.to_string()))?
                        );
                    }
                } else {
                    print!("{chunk}");
                }
                let _ = io::stdout().flush();
                offset = bytes.len() as u64;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    Ok(0)
}

#[allow(clippy::too_many_arguments)]
fn handle_acp_config(
    root: &std::path::Path,
    harness: Option<String>,
    model: Option<String>,
    thinking: Option<String>,
    live_thoughts: Option<String>,
    live_history: Option<usize>,
    local: bool,
    clear: bool,
    format: OutputFormat,
) -> Result<i32, OrbitError> {
    let target_root = if local { Some(root) } else { None };
    let scope = if local { "repo" } else { "global" };

    // Handle Live display config (`--live-thoughts` / `--live-history`) when supplied.
    let parsed_live_thoughts = match live_thoughts.as_deref() {
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "on" | "true" | "1" | "yes" => Some(true),
            "off" | "false" | "0" | "no" => Some(false),
            other => {
                return Err(OrbitError::invalid(format!(
                    "invalid --live-thoughts '{other}'; expected on|off"
                )));
            }
        },
        None => None,
    };
    let mutating_live = parsed_live_thoughts.is_some() || live_history.is_some();
    let mutating_profile = clear || model.is_some() || thinking.is_some();

    if mutating_live && !mutating_profile {
        let path = save_live_display_config(
            live_history.map(Some),
            parsed_live_thoughts.map(Some),
            target_root,
        )?;
        let effective = resolve_live_display_config(Some(root));
        match format {
            OutputFormat::Json => print_json(&json!({
                "scope": scope,
                "path": path.display().to_string(),
                "live": effective,
            }))?,
            OutputFormat::Text => {
                println!(
                    "Saved Live display config ({scope}) in {}: thoughts={} history_lines={}",
                    path.display(),
                    if effective.show_thoughts { "on" } else { "off" },
                    effective.history_lines
                );
            }
        }
        return Ok(0);
    }

    if mutating_live {
        let _ = save_live_display_config(
            live_history.map(Some),
            parsed_live_thoughts.map(Some),
            target_root,
        )?;
    }

    if mutating_profile {
        let raw_harness = harness.as_deref().ok_or_else(|| {
            OrbitError::invalid(
                "`orbit acp config` requires --harness <h> when setting or clearing",
            )
        })?;
        let spec = find_acp_harness(raw_harness, Some(root)).ok_or_else(|| {
            OrbitError::invalid(format!(
                "unknown ACP harness '{raw_harness}'; run `orbit acp list` to see available harnesses"
            ))
        })?;
        if clear && (model.is_some() || thinking.is_some()) {
            return Err(OrbitError::invalid(
                "pass either --clear or --model/--thinking, not both",
            ));
        }
        let new_profile = if clear {
            None
        } else {
            let mut existing = resolve_acp_profile(&spec.id, target_root);
            if let Some(m) = model {
                let t = m.trim();
                existing.model = if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                };
            }
            if let Some(th) = thinking {
                let t = th.trim();
                existing.thinking = if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                };
            }
            Some(existing)
        };
        let path = save_acp_profile(&spec.id, new_profile.clone(), target_root)?;
        let effective = resolve_acp_profile(&spec.id, Some(root));
        let live_cfg = resolve_live_display_config(Some(root));
        match format {
            OutputFormat::Json => print_json(&json!({
                "harness": spec.id,
                "scope": scope,
                "path": path.display().to_string(),
                "profile": new_profile.unwrap_or_default(),
                "effective": effective,
                "live": live_cfg,
            }))?,
            OutputFormat::Text => {
                if clear {
                    println!(
                        "Cleared ACP profile for '{}' in {}",
                        spec.id,
                        path.display()
                    );
                } else {
                    println!(
                        "Saved ACP profile ({scope}) for '{}' in {}: model={} thinking={}",
                        spec.id,
                        path.display(),
                        effective.model.as_deref().unwrap_or("(default)"),
                        effective.thinking.as_deref().unwrap_or("(default)")
                    );
                }
            }
        }
        return Ok(0);
    }

    if let Some(raw_harness) = harness {
        let spec = find_acp_harness(&raw_harness, Some(root)).ok_or_else(|| {
            OrbitError::invalid(format!(
                "unknown ACP harness '{raw_harness}'; run `orbit acp list` to see available harnesses"
            ))
        })?;
        let profile = resolve_acp_profile(&spec.id, Some(root));
        match format {
            OutputFormat::Json => print_json(&json!({
                "harness": spec.id,
                "profile": profile,
            }))?,
            OutputFormat::Text => {
                println!(
                    "ACP profile '{}': model={} thinking={}",
                    spec.id,
                    profile.model.as_deref().unwrap_or("(default)"),
                    profile.thinking.as_deref().unwrap_or("(default)")
                );
            }
        }
        return Ok(0);
    }

    let profiles = resolve_all_acp_profiles(Some(root));
    match format {
        OutputFormat::Json => print_json(&profiles)?,
        OutputFormat::Text => {
            if profiles.is_empty() {
                println!(
                    "(no ACP model/thinking profiles configured; set via `orbit acp config --harness <h> --model <m> --thinking <t>`)"
                );
            } else {
                println!("{:<14} {:<32} THINKING", "HARNESS", "MODEL");
                for (h, p) in &profiles {
                    println!(
                        "{:<14} {:<32} {}",
                        h,
                        p.model.as_deref().unwrap_or("(default)"),
                        p.thinking.as_deref().unwrap_or("(default)")
                    );
                }
            }
        }
    }
    Ok(0)
}

#[cfg(feature = "daemon")]
fn handle_acp_models(
    root: &std::path::Path,
    harness: &str,
    cwd: Option<PathBuf>,
    session_id: Option<&str>,
    timeout_secs: f64,
    format: OutputFormat,
) -> Result<i32, OrbitError> {
    let (spec, argv) = resolve_harness_command(root, harness)?;
    let cwd_path = match cwd {
        Some(path) => {
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        }
        None => root.to_path_buf(),
    };
    let rt = build_tokio_runtime()?;
    let report = rt.block_on(orbitd::probe_acp_models(
        &spec.id,
        &argv,
        &cwd_path,
        session_id,
        timeout_secs,
    ))?;
    let saved = resolve_acp_profile(&spec.id, Some(root));
    match format {
        OutputFormat::Json => print_json(&json!({
            "harness": report.harness,
            "argv": report.argv,
            "current_model": report.current_model,
            "models": report.models,
            "current_thinking": report.current_thinking,
            "thinking_levels": report.thinking_levels,
            "configured_profile": saved,
        }))?,
        OutputFormat::Text => {
            println!(
                "ACP models for '{}' (active={} | orbit_default={}):",
                report.harness,
                report.current_model.as_deref().unwrap_or("-"),
                saved.model.as_deref().unwrap_or("(unset)")
            );
            if report.models.is_empty() {
                println!("  (adapter reported no selectable models)");
            } else {
                for m in &report.models {
                    let cur = if report.current_model.as_deref() == Some(m.value.as_str()) {
                        "*"
                    } else {
                        " "
                    };
                    println!("  {cur} {:<34} {}", m.value, m.name);
                }
            }
            println!(
                "\nThinking levels (active={} | orbit_default={}):",
                report.current_thinking.as_deref().unwrap_or("-"),
                saved.thinking.as_deref().unwrap_or("(unset)")
            );
            if report.thinking_levels.is_empty() {
                println!("  (adapter reported no selectable thinking levels)");
            } else {
                for t in &report.thinking_levels {
                    let cur = if report.current_thinking.as_deref() == Some(t.value.as_str()) {
                        "*"
                    } else {
                        " "
                    };
                    println!("  {cur} {:<14} {}", t.value, t.name);
                }
            }
        }
    }
    Ok(0)
}

#[cfg(not(feature = "daemon"))]
fn handle_acp_models(
    _root: &std::path::Path,
    _harness: &str,
    _cwd: Option<PathBuf>,
    _session_id: Option<&str>,
    _timeout_secs: f64,
    _format: OutputFormat,
) -> Result<i32, OrbitError> {
    Err(OrbitError::invalid(
        "orbit-cli was compiled without the `daemon` feature; rebuild with `--features daemon`",
    ))
}

fn acp_list_entry(spec: &AcpHarnessSpec, root: &std::path::Path, configured: bool) -> AcpListEntry {
    let binary_available = spec
        .bin
        .as_deref()
        .is_some_and(|bin| find_executable_in_path(bin).is_some());
    let npx_available = spec.npx_package.is_some() && find_executable_in_path("npx").is_some();
    match resolve_acp_command(Some(&spec.id), None, Some(root)) {
        Ok(resolved) => {
            let source = if resolved.available {
                resolved.source
            } else {
                "missing".to_string()
            };
            AcpListEntry {
                id: spec.id.clone(),
                harness: spec.id.clone(),
                name: spec.name.clone(),
                tier: spec.tier,
                kind: spec.kind.clone(),
                official: spec.official,
                configured,
                protocol_version: spec.protocol_version,
                bin: spec.bin.clone(),
                args: spec.args.clone(),
                npx_package: spec.npx_package.clone(),
                npx_args: spec.npx_args.clone(),
                aliases: spec.aliases.clone(),
                argv: resolved.argv.clone(),
                resolved_command: resolved.argv.clone(),
                command: resolved.argv,
                npx_fallback: source == "npx",
                source,
                available: resolved.available,
                binary_available,
                bin_available: binary_available,
                npx_available,
                error: None,
            }
        }
        Err(err) => AcpListEntry {
            id: spec.id.clone(),
            harness: spec.id.clone(),
            name: spec.name.clone(),
            tier: spec.tier,
            kind: spec.kind.clone(),
            official: spec.official,
            configured,
            protocol_version: spec.protocol_version,
            bin: spec.bin.clone(),
            args: spec.args.clone(),
            npx_package: spec.npx_package.clone(),
            npx_args: spec.npx_args.clone(),
            aliases: spec.aliases.clone(),
            argv: Vec::new(),
            resolved_command: Vec::new(),
            command: Vec::new(),
            source: "error".to_string(),
            available: false,
            binary_available,
            bin_available: binary_available,
            npx_available,
            npx_fallback: false,
            error: Some(err),
        },
    }
}

pub(crate) fn resolve_harness_command(
    root: &std::path::Path,
    harness: &str,
) -> Result<(AcpHarnessSpec, Vec<String>), OrbitError> {
    let spec = find_acp_harness(harness, Some(root)).ok_or_else(|| {
        OrbitError::invalid(format!(
            "unknown ACP harness '{harness}'; run `orbit acp list` to see configured harnesses"
        ))
    })?;
    let resolved =
        resolve_acp_command(Some(&spec.id), None, Some(root)).map_err(OrbitError::invalid)?;
    if !resolved.available {
        return Err(OrbitError::invalid(format!(
            "ACP adapter for harness '{}' is not installed: {} (run `orbit acp list`)",
            spec.id,
            resolved.argv.join(" ")
        )));
    }
    Ok((spec, resolved.argv))
}

#[cfg(feature = "daemon")]
fn handle_acp_doctor(
    root: &std::path::Path,
    harness: Option<String>,
    all: bool,
    timeout_secs: f64,
    format: OutputFormat,
) -> Result<i32, OrbitError> {
    let rt = build_tokio_runtime()?;
    if let Some(harness) = harness {
        let (spec, argv) = resolve_harness_command(root, &harness)?;
        let report = rt.block_on(orbitd::probe_acp_adapter(
            &spec.id,
            &argv,
            root,
            timeout_secs,
        ));
        match format {
            OutputFormat::Json => print_json(&report)?,
            OutputFormat::Text => print_acp_probe_text(&report),
        }
        return Ok(if report.ok { 0 } else { 1 });
    }

    let (configured, scope) = if all {
        (Vec::new(), "all")
    } else {
        resolve_configured_acp_harnesses(Some(root))
    };

    // Determine which harnesses to probe:
    // - Explicit `acp_harnesses` (repo or global): probe every listed harness (including `npx` fallback).
    // - Global `harnesses` fallback from `orbit install`: probe locally installed binaries in that list.
    // - `--all` or no settings file: probe every locally installed ACP binary on PATH.
    let explicit_acp = matches!(scope, "repo_acp" | "global_acp");
    let mut targets: Vec<(String, Vec<String>)> = Vec::new();
    let mut pre_failed: Vec<(usize, orbitd::AcpProbeReport)> = Vec::new();

    if explicit_acp {
        for raw in &configured {
            let Some(spec) = find_acp_harness(raw, Some(root)) else {
                continue;
            };
            match resolve_acp_command(Some(&spec.id), None, Some(root)) {
                Ok(resolved) if resolved.available => targets.push((spec.id, resolved.argv)),
                Ok(resolved) => {
                    let idx = targets.len() + pre_failed.len();
                    pre_failed.push((
                        idx,
                        orbitd::AcpProbeReport {
                            harness: spec.id,
                            argv: resolved.argv,
                            ok: false,
                            protocol_version: None,
                            agent_name: None,
                            agent_version: None,
                            load_session: false,
                            session_resume: false,
                            session_list: false,
                            session_fork: false,
                            auth_methods: Vec::new(),
                            error: Some("ACP adapter binary/npx not available on PATH".to_string()),
                        },
                    ));
                }
                Err(e) => {
                    let idx = targets.len() + pre_failed.len();
                    pre_failed.push((
                        idx,
                        orbitd::AcpProbeReport {
                            harness: spec.id,
                            argv: Vec::new(),
                            ok: false,
                            protocol_version: None,
                            agent_name: None,
                            agent_version: None,
                            load_session: false,
                            session_resume: false,
                            session_list: false,
                            session_fork: false,
                            auth_methods: Vec::new(),
                            error: Some(e),
                        },
                    ));
                }
            }
        }
    } else {
        let allowed_ids: Option<std::collections::BTreeSet<String>> =
            if scope == "global_harnesses" && !configured.is_empty() {
                Some(
                    configured
                        .iter()
                        .filter_map(|h| find_acp_harness(h, Some(root)).map(|s| s.id))
                        .collect(),
                )
            } else {
                None
            };
        for spec in load_acp_catalog(Some(root)) {
            if let Some(allowed) = &allowed_ids
                && !allowed.contains(&spec.id)
            {
                continue;
            }
            let Ok(resolved) = resolve_acp_command(Some(&spec.id), None, Some(root)) else {
                continue;
            };
            if !resolved.available || resolved.source != "binary" {
                continue;
            }
            targets.push((spec.id, resolved.argv));
        }
    }

    // Probe all selected adapters concurrently while preserving deterministic order.
    let root_owned = root.to_path_buf();
    let mut probed: Vec<(usize, orbitd::AcpProbeReport)> = rt.block_on(async move {
        let mut set = tokio::task::JoinSet::new();
        for (idx, (id, argv)) in targets.into_iter().enumerate() {
            let cwd = root_owned.clone();
            set.spawn(async move {
                let rep = orbitd::probe_acp_adapter(&id, &argv, &cwd, timeout_secs).await;
                (idx, rep)
            });
        }
        let mut out = Vec::new();
        while let Some(res) = set.join_next().await {
            if let Ok(item) = res {
                out.push(item);
            }
        }
        out
    });
    probed.extend(pre_failed);
    probed.sort_by_key(|(idx, _)| *idx);
    let reports: Vec<orbitd::AcpProbeReport> = probed.into_iter().map(|(_, r)| r).collect();

    match format {
        OutputFormat::Json => print_json(&reports)?,
        OutputFormat::Text => {
            if reports.is_empty() {
                println!(
                    "(no matching installed ACP adapters found; pass `--all` to scan all binaries or `orbit acp use <harnesses...>`)"
                );
            } else {
                for report in &reports {
                    print_acp_probe_text(report);
                }
            }
        }
    }
    Ok(if reports.iter().all(|r| r.ok) { 0 } else { 1 })
}

#[cfg(feature = "daemon")]
fn print_acp_probe_text(report: &orbitd::AcpProbeReport) {
    println!(
        "ACP doctor: ok={} harness={} protocolVersion={} agentInfo={} {}",
        report.ok,
        report.harness,
        report
            .protocol_version
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string()),
        report.agent_name.as_deref().unwrap_or("-"),
        report.agent_version.as_deref().unwrap_or("-")
    );
    println!(
        "  loadSession={} session/resume={} session/list={} session/fork={} authMethods={}",
        report.load_session,
        report.session_resume,
        report.session_list,
        report.session_fork,
        report
            .auth_methods
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>()
            .join(",")
    );
    if let Some(err) = report.error.as_deref() {
        println!("  error: {err}");
    }
}

#[cfg(feature = "daemon")]
fn handle_acp_sessions(
    root: &std::path::Path,
    harness: &str,
    cwd: Option<PathBuf>,
    timeout_secs: f64,
    format: OutputFormat,
) -> Result<i32, OrbitError> {
    let (_, argv) = resolve_harness_command(root, harness)?;
    let cwd_path = match cwd {
        Some(path) => {
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        }
        None => root.to_path_buf(),
    };
    let rt = build_tokio_runtime()?;
    let sessions = rt.block_on(orbitd::list_acp_sessions(&argv, &cwd_path, timeout_secs))?;
    match format {
        OutputFormat::Json => print_json(&sessions)?,
        OutputFormat::Text => {
            if sessions.is_empty() {
                println!("(no ACP sessions discovered)");
            } else {
                for s in &sessions {
                    println!(
                        "sessionId={} title={} updatedAt={} cwd={}",
                        s.session_id,
                        s.title.as_deref().unwrap_or("-"),
                        s.updated_at.as_deref().unwrap_or("-"),
                        s.cwd.as_deref().unwrap_or("-")
                    );
                }
            }
        }
    }
    Ok(0)
}

#[cfg(not(feature = "daemon"))]
fn handle_acp_doctor(
    _root: &std::path::Path,
    _harness: Option<String>,
    _all: bool,
    _timeout_secs: f64,
    _format: OutputFormat,
) -> Result<i32, OrbitError> {
    Err(OrbitError::invalid(
        "orbit-cli was compiled without the `daemon` feature; rebuild with `--features daemon`",
    ))
}

#[cfg(not(feature = "daemon"))]
fn handle_acp_sessions(
    _root: &std::path::Path,
    _harness: &str,
    _cwd: Option<PathBuf>,
    _timeout_secs: f64,
    _format: OutputFormat,
) -> Result<i32, OrbitError> {
    Err(OrbitError::invalid(
        "orbit-cli was compiled without the `daemon` feature; rebuild with `--features daemon`",
    ))
}

#[cfg(feature = "daemon")]
pub(crate) fn acp_cwd_matches(session_cwd: Option<&str>, target: &std::path::Path) -> bool {
    let Some(raw) = session_cwd else {
        return true;
    };
    let p = PathBuf::from(raw);
    let canon = fs::canonicalize(&p).unwrap_or(p);
    let target_canon = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    canon == target_canon
}

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    let acp_timeout = cli.acp_timeout();
    match command {
        Commands::Acp { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            handle_acp_command(&root, action, acp_timeout)
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
