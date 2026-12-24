mod format;

use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use orbit_core::v4::{
    CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest, read_global_status,
    read_task_status,
};
use orbit_core::{OrbitError, guide, resolve_root};

use crate::format::{format_global_status_text, format_task_status_text};

#[derive(Debug, Parser)]
#[command(
    name = "orbit",
    version,
    about = "Orbit — lightweight local-first multi-agent shared-board CLI"
)]
struct Cli {
    /// Canonical coordination root (defaults to ORBIT_TARGET_ROOT, ancestor ORBIT.md/.orbit, or Git common dir)
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    /// Lock timeout in seconds (0..=30)
    #[arg(long, global = true, default_value_t = 2.0)]
    timeout: f64,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Json,
    Text,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Read-only global or single-task status (native Rust v4 reader)
    Status {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
        /// Include closed (done/cancelled/archived) tasks
        #[arg(long)]
        all: bool,
        /// Scoped single-task status (reads zero sibling boards)
        #[arg(long)]
        task: Option<String>,
        /// Role perspective for --task pickup guidance
        #[arg(long)]
        role: Option<String>,
        /// Filter global status to blocked/review/unassigned/stale tasks
        #[arg(long)]
        attention: bool,
    },
    /// Print compile-time embedded, version-matched Orbit guides
    Guide {
        /// Topic name (omit to list available topics)
        topic: Option<String>,
    },
    /// Record an atomic handoff via CAS-safe CoordBridge
    Handoff {
        #[arg(long)]
        task: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        msg: Option<String>,
        #[arg(long)]
        msg_file: Option<String>,
        #[arg(long)]
        state: Option<String>,
        #[arg(long)]
        stage: Option<String>,
        #[arg(long)]
        next: Option<String>,
        #[arg(long)]
        blocker: Option<String>,
        #[arg(long)]
        expected: Option<String>,
        #[arg(long)]
        op_id: Option<String>,
        #[arg(long = "decision")]
        decisions: Vec<String>,
        #[arg(long)]
        print_prompt: bool,
    },
    /// Record an atomic decision via CAS-safe CoordBridge
    Decide {
        #[arg(long)]
        task: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        msg: Option<String>,
        #[arg(long)]
        msg_file: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        expected: Option<String>,
        #[arg(long)]
        op_id: Option<String>,
    },
    /// Release an active resource claim via CoordBridge
    Release {
        #[arg(long)]
        task: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        claim: String,
    },
    /// Launch the Ratatui terminal cockpit (Slice 1B/1C)
    Tui {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        readonly: bool,
        #[arg(long)]
        popup: bool,
        #[arg(long)]
        inline: bool,
    },
}

fn read_text_flag(
    msg: Option<String>,
    msg_file: Option<String>,
    label: &str,
) -> Result<String, OrbitError> {
    match (msg, msg_file) {
        (Some(_), Some(_)) => Err(OrbitError::invalid(format!(
            "pass either {label} or {label}-file, not both"
        ))),
        (None, None) => Err(OrbitError::invalid(format!(
            "{label} or {label}-file is required"
        ))),
        (Some(m), None) => Ok(m),
        (None, Some(path)) => {
            let mut raw = String::new();
            if path == "-" {
                io::stdin().read_to_string(&mut raw)?;
            } else {
                let meta = fs::symlink_metadata(&path)?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(OrbitError::invalid(format!(
                        "{label}-file must be an existing regular non-symlink file"
                    )));
                }
                raw = fs::read_to_string(&path)?;
            }
            if let Some(stripped) = raw.strip_suffix("\r\n") {
                Ok(stripped.to_string())
            } else if let Some(stripped) = raw.strip_suffix('\n') {
                Ok(stripped.to_string())
            } else {
                Ok(raw)
            }
        }
    }
}

fn run(cli: Cli) -> Result<(), OrbitError> {
    match cli.command {
        Commands::Guide { topic } => {
            match topic {
                None => {
                    println!("Available Orbit guides:");
                    for t in guide::list_topics() {
                        println!("  {:<10} — {}", t.name, t.summary);
                    }
                }
                Some(name) => {
                    let t = guide::get_topic(&name)?;
                    print!("{}", t.content);
                }
            }
            Ok(())
        }
        Commands::Status {
            format,
            all,
            task,
            role,
            attention,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            if let Some(task_id) = task {
                let data = read_task_status(&root, &task_id, role.as_deref())?;
                match format {
                    OutputFormat::Text => println!("{}", format_task_status_text(&data)),
                    OutputFormat::Json => println!(
                        "{}",
                        serde_json::to_string(&data)
                            .map_err(|e| OrbitError::invalid(e.to_string()))?
                    ),
                }
            } else {
                if role.is_some() {
                    return Err(OrbitError::invalid("--role requires --task"));
                }
                let data = read_global_status(&root, all, attention)?;
                match format {
                    OutputFormat::Text => println!("{}", format_global_status_text(&data)),
                    OutputFormat::Json => println!(
                        "{}",
                        serde_json::to_string(&data)
                            .map_err(|e| OrbitError::invalid(e.to_string()))?
                    ),
                }
            }
            Ok(())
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
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let text = read_text_flag(msg, msg_file, "--msg")?;
            let bridge = CoordBridge::new(root, cli.timeout);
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
            Ok(())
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
            let bridge = CoordBridge::new(root, cli.timeout);
            let res = bridge.decide(&DecideRequest {
                task,
                by,
                msg: text,
                kind,
                expected,
                op_id,
            })?;
            println!("{res}");
            Ok(())
        }
        Commands::Release {
            task,
            session,
            claim,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let bridge = CoordBridge::new(root, cli.timeout);
            let res = bridge.release(&ReleaseRequest {
                task,
                session,
                claim,
            })?;
            println!("{res}");
            Ok(())
        }
        Commands::Tui {
            task,
            readonly,
            popup,
            inline,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            orbit_tui::run(orbit_tui::TuiOptions {
                root,
                task,
                readonly,
                popup,
                inline,
            })
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{}", err.to_json_payload());
            let code = u8::try_from(err.code).unwrap_or(2);
            ExitCode::from(code)
        }
    }
}
