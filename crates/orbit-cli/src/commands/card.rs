//! `orbit card` commands.

use orbit_actions::AnswerCardAction;
use orbit_core::storage::{JsonlDirStorage, OpenCardRequest, OpenMode};
use orbit_core::v5::schema::{CardOption, CardStatus, DecisionCardKind};
use orbit_core::{OrbitError, resolve_root};
use serde_json::Value;

use orbit_core::storage::Storage;

use crate::cli::*;
use crate::output::*;

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    let lock_timeout = cli.lock_timeout();
    match command {
        Commands::Card { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            match action {
                CardCommands::Open {
                    task,
                    by,
                    slice,
                    title,
                    prompt,
                    kind,
                    options,
                    recommended,
                    multi,
                    placeholder,
                    default_text,
                    max_len,
                    language,
                    context_refs,
                    timeout_at,
                    op_id,
                } => {
                    let card_kind = match kind.trim().to_ascii_lowercase().as_str() {
                        "select" => {
                            let parsed_opts = options
                                .iter()
                                .map(|raw| match raw.split_once(':') {
                                    Some((id, label)) => CardOption {
                                        id: id.trim().to_string(),
                                        label: label.trim().to_string(),
                                        description: None,
                                    },
                                    None => CardOption {
                                        id: raw.trim().to_string(),
                                        label: raw.trim().to_string(),
                                        description: None,
                                    },
                                })
                                .collect();
                            DecisionCardKind::Select {
                                options: parsed_opts,
                                recommended,
                                multi,
                            }
                        }
                        "confirm" => DecisionCardKind::Confirm {
                            default: default_text.as_deref().and_then(|s| s.parse::<bool>().ok()),
                            confirm_label: None,
                            cancel_label: None,
                        },
                        "input" => DecisionCardKind::Input {
                            placeholder,
                            default: default_text,
                            max_len,
                        },
                        "editor" => DecisionCardKind::Editor {
                            initial_text: default_text.unwrap_or_default(),
                            language_hint: language,
                        },
                        other => {
                            return Err(OrbitError::invalid(format!(
                                "invalid card kind '{other}'; expected select, confirm, input, or editor"
                            )));
                        }
                    };
                    let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite)?
                        .with_lock_timeout(lock_timeout);
                    let (_st, card) = rw.open_card(OpenCardRequest {
                        task_id: task,
                        actor: by,
                        slice_id: slice,
                        title,
                        prompt,
                        context_refs,
                        kind: card_kind,
                        timeout_at,
                        op_id,
                    })?;
                    print_json(&card)?;
                }
                CardCommands::List { task, all, format } => {
                    let ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly)?;
                    let st = ro.get_task(&task)?;
                    let cards: Vec<_> = st
                        .cards
                        .into_iter()
                        .filter(|c| all || c.status == CardStatus::Pending)
                        .collect();
                    match format {
                        OutputFormat::Json => print_json(&cards)?,
                        OutputFormat::Text => {
                            for c in &cards {
                                println!(
                                    "[{}] ({}) {:?} — {}: {}",
                                    c.id,
                                    c.kind.kind_name(),
                                    c.status,
                                    c.title,
                                    c.prompt
                                );
                            }
                        }
                    }
                }
                CardCommands::Answer {
                    task,
                    card,
                    by,
                    status,
                    value,
                    note,
                    op_id,
                } => {
                    let parsed_status = parse_card_status(&status)?;
                    let parsed_val: Value = match serde_json::from_str(&value) {
                        Ok(v) => v,
                        Err(_) => Value::String(value),
                    };
                    let outcome = orbit_actions::answer_card(
                        &root,
                        AnswerCardAction {
                            task_id: task,
                            card_id: card,
                            actor: by,
                            status: parsed_status,
                            value: parsed_val,
                            note,
                            op_id,
                        },
                        lock_timeout,
                    )?;
                    print_json(&outcome.card)?;
                }
            }
            Ok(0)
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
