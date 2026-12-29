//! `orbit slice` commands.

use orbit_core::storage::{JsonlDirStorage, OpenMode, UpsertSliceRequest};
use orbit_core::v5::schema::WorkState;
use orbit_core::{OrbitError, resolve_root};

use orbit_core::storage::Storage;

use crate::cli::*;
use crate::output::*;

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    let lock_timeout = cli.lock_timeout();
    match command {
        Commands::Slice { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            match action {
                SliceCommands::Upsert(args) => {
                    let SliceUpsertArgs {
                        task,
                        slice,
                        by,
                        title,
                        owner,
                        expected_attempt,
                        bump_attempt,
                        state,
                        outcome,
                        depends_on,
                        msg,
                        op_id,
                    } = *args;
                    let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite)?
                        .with_lock_timeout(lock_timeout);
                    let parsed_state = match state {
                        Some(s) => Some(WorkState::parse_str(&s)?),
                        None => None,
                    };
                    let parsed_outcome = match outcome {
                        Some(o) => Some(Some(parse_outcome(&o)?)),
                        None => None,
                    };
                    let deps = if depends_on.is_empty() {
                        None
                    } else {
                        Some(
                            depends_on
                                .iter()
                                .map(|raw| parse_dep_edge(raw))
                                .collect::<Result<Vec<_>, _>>()?,
                        )
                    };
                    let (_state, updated_slice) = rw.upsert_slice(UpsertSliceRequest {
                        task_id: task,
                        slice_id: slice,
                        title,
                        actor: by,
                        expected_attempt_id: expected_attempt,
                        assign_owner: owner.map(Some),
                        bump_attempt,
                        state: parsed_state,
                        outcome: parsed_outcome,
                        depends_on: deps,
                        claim_refs: None,
                        msg,
                        op_id,
                    })?;
                    print_json(&updated_slice)?;
                }
                SliceCommands::List { task, format } => {
                    let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly)?;
                    let st = ro.get_task(&task)?;
                    match format {
                        OutputFormat::Json => print_json(&st.slices)?,
                        OutputFormat::Text => {
                            for s in &st.slices {
                                println!(
                                    "{} (attempt={}) [{}] owner={} — {}",
                                    s.slice_id,
                                    s.attempt_id,
                                    s.state.as_str(),
                                    s.owner.as_deref().unwrap_or("-"),
                                    s.title
                                );
                            }
                        }
                    }
                }
                SliceCommands::Ready { task, format } => {
                    let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly)?;
                    let items = ro.ready_slices(&task)?;
                    match format {
                        OutputFormat::Json => print_json(&items)?,
                        OutputFormat::Text => {
                            for item in &items {
                                println!("{} [{}] — {}", item.id, item.state.as_str(), item.title);
                            }
                        }
                    }
                }
            }
            Ok(0)
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
