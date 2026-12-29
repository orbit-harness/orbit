//! `orbit search` and deprecated `orbit index` command dispatch.

use orbit_core::{OrbitError, resolve_root};

use crate::cli::*;
use crate::output::*;

pub(crate) fn handle_index_command(
    root: &std::path::Path,
    action: IndexCommands,
) -> Result<(), OrbitError> {
    match action {
        IndexCommands::Search {
            query,
            limit,
            format,
        } => {
            let hits = crate::search::direct_search(root, &query, limit)?;
            match format {
                OutputFormat::Json => print_json(&hits)?,
                OutputFormat::Text => {
                    for h in &hits {
                        println!("[{}] {}:{} — {}", h.kind, h.task_id, h.item_id, h.snippet);
                    }
                }
            }
        }
        IndexCommands::Rebuild => {
            let report = crate::search::compat_report(root)?;
            print_json(&report)?;
        }
        IndexCommands::Status { format } => {
            let report = crate::search::compat_report(root)?;
            match format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => {
                    println!(
                        "Index: SQLite cache removed; `orbit search` now scans .orbit/ directly (mode={}, tasks={}, slices={}, events={}, legacy_db={}, exists={})",
                        report.mode,
                        report.tasks_scanned,
                        report.slices_scanned,
                        report.events_scanned,
                        report.legacy_db_path,
                        report.legacy_db_exists
                    );
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    match command {
        Commands::Index { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            eprintln!("{}", crate::search::INDEX_DEPRECATION_NOTICE);
            handle_index_command(&root, action)?;
            Ok(0)
        }
        Commands::Search {
            query,
            limit,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            handle_index_command(
                &root,
                IndexCommands::Search {
                    query,
                    limit,
                    format,
                },
            )?;
            Ok(0)
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
