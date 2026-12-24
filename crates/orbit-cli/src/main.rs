mod format;
mod power;
mod v5_detect;

use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use orbit_core::storage::{
    AcquireClaimRequest, AnswerCardRequest, CreateTaskRequest, DecisionV5Request, HandoffV5Request,
    JsonlDirStorage, OpenCardRequest, OpenMode, ReleaseClaimRequest, SetStateV5Request, Storage,
    UpsertSliceRequest,
};
use orbit_core::v4::{
    CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest, read_global_status,
    read_task_status,
};
use orbit_core::v5::migrate::{MigrationOptions, migrate_v4_to_v5};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::{
    WakeDecision, evaluate_wake_policy, is_root_trusted, load_trust_registry, trust_root,
    untrust_root,
};
use orbit_core::v5::schema::{
    CardOption, CardStatus, DecisionCardKind, DepEdge, DepKind, ExecutionMode, InboxMessage,
    SliceOutcome, TaskMode, WorkState,
};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, UnbindRoleRequest, bind_role, increment_task_hop_count,
    list_sessions, set_task_execution_policy, unbind_role,
};
use orbit_core::{OrbitError, guide, resolve_root};
use serde_json::{Value, json};

use crate::format::{format_global_status_text, format_task_status_text};
use crate::power::{add_worktree, list_worktrees, remove_worktree, run_doctor, run_exec};
use crate::v5_detect::{is_v5_repo, is_v5_task};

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
    /// Read-only global or single-task status (auto-detects v5 JsonlDir or v4 Markdown)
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
    /// Create a new v5 task in JsonlDir storage (projects Hot state.md & ORBIT.md)
    InitTask {
        #[arg(long)]
        task: String,
        #[arg(long)]
        goal: String,
        #[arg(long)]
        by: String,
        #[arg(long, default_value = "cowork")]
        mode: String,
        #[arg(long, default_value = "single_stage")]
        stage: String,
        #[arg(long, default_value = "(current workspace)")]
        workspace: String,
        #[arg(long)]
        next: Option<String>,
        /// Dependency edge `<task_id>` or `<task_id>:<blocks|discovered-from|parent-child>`
        #[arg(long = "depends-on")]
        depends_on: Vec<String>,
    },
    /// Record an atomic handoff (native v5 JsonlDir or v4 CoordBridge)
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
        /// Optional v5 inbox target role (`planner|executor|reviewer|solo|human`)
        #[arg(long)]
        inbox_role: Option<String>,
        /// Evaluate always-on wake policy and enqueue inbox wake for bound target role (never spawns)
        #[arg(long)]
        wake: bool,
        /// Explicit target role for `--wake` (`planner|executor|reviewer|solo`; inferred from `--next` if omitted)
        #[arg(long)]
        next_role: Option<String>,
    },
    /// Record an atomic decision (native v5 JsonlDir or v4 CoordBridge)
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
    /// Transition workflow state on a v5 task
    SetState {
        #[arg(long)]
        task: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        state: String,
        #[arg(long)]
        next: Option<String>,
        #[arg(long)]
        blocker: Option<String>,
        #[arg(long)]
        msg: Option<String>,
        #[arg(long)]
        expected: Option<String>,
        #[arg(long)]
        op_id: Option<String>,
    },
    /// Acquire a resource claim on a v5 repo
    Claim {
        #[arg(long)]
        task: String,
        #[arg(long)]
        session: String,
        #[arg(long = "resource", required = true)]
        resources: Vec<String>,
        #[arg(long, default_value = "-")]
        job: String,
        #[arg(long)]
        slice: Option<String>,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        ttl: Option<u64>,
    },
    /// Release an active resource claim (native v5 JsonlDir or v4 CoordBridge)
    Release {
        #[arg(long)]
        task: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        claim: String,
        #[arg(long)]
        force: bool,
    },
    /// Lossless paused-writer & backup-gated v4 -> v5 migration
    Migrate {
        /// Preview migration without modifying files
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
        /// Apply v4 -> v5 migration after writing full backup
        #[arg(long, conflicts_with = "dry_run")]
        apply: bool,
        /// Allow migrating even if active claims exist
        #[arg(long)]
        force: bool,
        /// Optional explicit backup directory path
        #[arg(long)]
        backup_dir: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// List zero-blocker ready tasks or slices (respects `blocks` DAG edges)
    Ready {
        /// Optional task ID to list ready slices within that task
        #[arg(long)]
        task: Option<String>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Manage parallel slices (`(slice_id, attempt_id)` authority & DAG)
    Slice {
        #[command(subcommand)]
        action: SliceCommands,
    },
    /// Manage 4-primitive HITL Decision Cards (`select`, `confirm`, `input`, `editor`)
    Card {
        #[command(subcommand)]
        action: CardCommands,
    },
    /// Run a bounded command capturing `runs/<run_id>/{output.log,run.json}`
    Exec {
        #[arg(long)]
        task: String,
        #[arg(long)]
        slice: Option<String>,
        #[arg(long)]
        run_id: Option<String>,
        #[arg(long)]
        timeout_secs: Option<u64>,
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
    },
    /// Manage linked Git worktrees sharing the canonical Orbit root
    Worktree {
        #[command(subcommand)]
        action: WorktreeCommands,
    },
    /// Strictly read-only workspace health check (schema, torn JSONL, links, stale claims)
    Doctor {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Manage the disposable local-SSD SQLite query cache (`~/.cache/orbit/index.sqlite`)
    Index {
        #[command(subcommand)]
        action: IndexCommands,
    },
    /// Explicitly bind a human-controlled session to a v5 task role (refuses hijack unless --replace)
    Bind {
        #[arg(long)]
        task: String,
        #[arg(long)]
        role: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        harness: Option<String>,
        #[arg(long, default_value = "external_card")]
        transport: String,
        #[arg(long)]
        handle: Option<String>,
        /// Bound ACP v1 `sessionId` for `session/load` or `session/resume` wake (never auto-spawns)
        #[arg(long)]
        acp_session: Option<String>,
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        pid: Option<u32>,
        #[arg(long)]
        replace: bool,
    },
    /// Unbind a role seat from a v5 task
    Unbind {
        #[arg(long)]
        task: String,
        #[arg(long)]
        role: String,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// List bound role seats with freshly evaluated 3-valued liveness
    Seats {
        #[arg(long)]
        task: Option<String>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Configure task execution mode (`manual` vs `always-on`) and loop breakers (requires trust.json for always-on)
    Mode {
        #[arg(long)]
        task: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        execution: String,
        #[arg(long)]
        max_hops: Option<u32>,
        #[arg(long)]
        restart_limit: Option<u32>,
        #[arg(long)]
        confirm_wake: Option<bool>,
        #[arg(long)]
        reset_hops: bool,
    },
    /// Manage explicit project trust (`~/.config/orbit/trust.json`) for always-on wake & hooks
    Trust {
        #[command(subcommand)]
        action: TrustCommands,
    },
    /// Optional always-on wake daemon (`orbitd`: isolated per-role EffectWorker lanes)
    Daemon {
        #[command(subcommand)]
        action: DaemonCommands,
    },
    /// Run a wrapped persistent session (binds seat in `.orbit/sessions.json`, runs child, auto-unbinds on exit)
    Run {
        #[arg(long)]
        task: String,
        #[arg(long)]
        role: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        harness: Option<String>,
        #[arg(long, default_value = "orbit_pty")]
        transport: String,
        #[arg(long)]
        acp_session: Option<String>,
        #[arg(long)]
        replace: bool,
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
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

#[derive(Debug, clap::Args)]
struct SliceUpsertArgs {
    #[arg(long)]
    task: String,
    #[arg(long)]
    slice: String,
    #[arg(long)]
    by: String,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    owner: Option<String>,
    #[arg(long)]
    expected_attempt: Option<u64>,
    #[arg(long)]
    bump_attempt: bool,
    #[arg(long)]
    state: Option<String>,
    #[arg(long)]
    outcome: Option<String>,
    /// Dependency edge `<slice_id>` or `<slice_id>:<blocks|discovered-from|parent-child>`
    #[arg(long = "depends-on")]
    depends_on: Vec<String>,
    #[arg(long)]
    msg: Option<String>,
    #[arg(long)]
    op_id: Option<String>,
}

#[derive(Debug, Subcommand)]
enum SliceCommands {
    /// Create or update a slice with optional `(slice_id, attempt_id)` fencing
    Upsert(Box<SliceUpsertArgs>),
    /// List slices on a v5 task
    List {
        #[arg(long)]
        task: String,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// List zero-blocker ready slices on a v5 task
    Ready {
        #[arg(long)]
        task: String,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
}

#[derive(Debug, Subcommand)]
enum CardCommands {
    /// Open a 4-primitive HITL Decision Card
    Open {
        #[arg(long)]
        task: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        slice: Option<String>,
        #[arg(long)]
        title: String,
        #[arg(long)]
        prompt: String,
        /// Primitive kind: select | confirm | input | editor
        #[arg(long)]
        kind: String,
        /// Select options formatted as `id:Label` (repeatable)
        #[arg(long = "option")]
        options: Vec<String>,
        #[arg(long)]
        recommended: Option<String>,
        #[arg(long)]
        multi: bool,
        #[arg(long)]
        placeholder: Option<String>,
        #[arg(long)]
        default_text: Option<String>,
        #[arg(long)]
        max_len: Option<usize>,
        #[arg(long)]
        language: Option<String>,
        #[arg(long = "ref")]
        context_refs: Vec<String>,
        #[arg(long)]
        timeout_at: Option<String>,
        #[arg(long)]
        op_id: Option<String>,
    },
    /// List Decision Cards on a v5 task
    List {
        #[arg(long)]
        task: String,
        #[arg(long)]
        all: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Answer, dismiss, or expire a Decision Card
    Answer {
        #[arg(long)]
        task: String,
        #[arg(long)]
        card: String,
        #[arg(long)]
        by: String,
        /// Status: answered | dismissed | expired
        #[arg(long, default_value = "answered")]
        status: String,
        /// JSON value (or plain string fallback for select/input/editor)
        #[arg(long, default_value = "null")]
        value: String,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        op_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum WorktreeCommands {
    /// List linked Git worktrees
    List {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Add a linked Git worktree
    Add {
        path: PathBuf,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        from: Option<String>,
    },
    /// Remove a linked Git worktree
    Remove {
        path: PathBuf,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Subcommand)]
enum IndexCommands {
    /// Rebuild local SQLite cache from read-only JsonlDir SSOT
    Rebuild,
    /// Search indexed tasks, slices, and events
    Search {
        query: String,
        #[arg(long, default_value_t = 25)]
        limit: usize,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Show local SQLite cache status
    Status {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
}

#[derive(Debug, Subcommand)]
enum TrustCommands {
    /// Trust a canonical project root for always-on wake & hooks
    Add {
        path: Option<PathBuf>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Remove a project root from trust.json
    Remove { path: Option<PathBuf> },
    /// List trusted project roots
    List {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Check whether a project root is trusted
    Check { path: Option<PathBuf> },
}

#[derive(Debug, Subcommand)]
enum DaemonCommands {
    /// Run a single deterministic orbitd wake & recovery cycle
    Tick {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Run the async orbitd polling loop (bounded when `--max-ticks` is set)
    Start {
        #[arg(long, default_value_t = 500)]
        poll_ms: u64,
        #[arg(long)]
        max_ticks: Option<u64>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Inspect orbitd PID liveness, effect journal counts, and pending role inboxes (read-only)
    Status {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Stop a locally running orbitd daemon process cleanly
    Stop,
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

fn parse_dep_edge(raw: &str) -> Result<DepEdge, OrbitError> {
    let (target, kind_str) = match raw.split_once(':') {
        Some((t, k)) => (t.trim(), k.trim()),
        None => (raw.trim(), "blocks"),
    };
    let kind = match kind_str {
        "blocks" => DepKind::Blocks,
        "discovered-from" | "discovered_from" => DepKind::DiscoveredFrom,
        "parent-child" | "parent_child" => DepKind::ParentChild,
        other => {
            return Err(OrbitError::invalid(format!(
                "invalid dependency kind '{other}'; expected blocks, discovered-from, or parent-child"
            )));
        }
    };
    Ok(DepEdge {
        target_id: target.to_string(),
        kind,
    })
}

fn parse_outcome(raw: &str) -> Result<SliceOutcome, OrbitError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "succeeded" => Ok(SliceOutcome::Succeeded),
        "failed" => Ok(SliceOutcome::Failed),
        "blocked" => Ok(SliceOutcome::Blocked),
        other => Err(OrbitError::invalid(format!(
            "invalid slice outcome '{other}'; expected succeeded, failed, or blocked"
        ))),
    }
}

fn parse_card_status(raw: &str) -> Result<CardStatus, OrbitError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "answered" => Ok(CardStatus::Answered),
        "dismissed" => Ok(CardStatus::Dismissed),
        "expired" => Ok(CardStatus::Expired),
        other => Err(OrbitError::invalid(format!(
            "invalid card status '{other}'; expected answered, dismissed, or expired"
        ))),
    }
}

fn print_json<T: serde::Serialize>(val: &T) -> Result<(), OrbitError> {
    println!(
        "{}",
        serde_json::to_string(val).map_err(|e| OrbitError::invalid(e.to_string()))?
    );
    Ok(())
}

fn run(cli: Cli) -> Result<i32, OrbitError> {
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
            Ok(0)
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
            stage,
            workspace,
            next,
            depends_on,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let mut rw =
                JsonlDirStorage::open(&root, OpenMode::ReadWrite)?.with_lock_timeout(cli.timeout);
            let mut req = CreateTaskRequest::simple(&task, goal, &by);
            req.mode = TaskMode::parse_str(&mode)?;
            req.execution_mode = ExecutionMode::Manual;
            req.stage = stage;
            req.workspace = workspace;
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
            next_role,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let text = read_text_flag(msg, msg_file, "--msg")?;
            if is_v5_task(&root, &task) {
                let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite)?
                    .with_lock_timeout(cli.timeout);
                let parsed_state = match state {
                    Some(s) => Some(WorkState::parse_str(&s)?),
                    None => None,
                };
                let (updated, event) = rw.apply_handoff(HandoffV5Request {
                    task_id: task.clone(),
                    actor: by.clone(),
                    msg: text.clone(),
                    expected_revision: expected,
                    state: parsed_state,
                    stage,
                    next: next.clone(),
                    blocked_by: blocker,
                    evidence: Vec::new(),
                    op_id: op_id.clone(),
                    inbox_target_role: inbox_role,
                })?;
                let mut cur = updated;
                for d in decisions {
                    let (st, _) = rw.apply_decision(DecisionV5Request {
                        task_id: task.clone(),
                        actor: by.clone(),
                        msg: d,
                        expected_revision: Some(cur.board_revision.clone()),
                        kind: Some("decision".to_string()),
                        evidence: Vec::new(),
                        op_id: None,
                    })?;
                    cur = st;
                }

                let mut payload = json!({
                    "task": cur.task_id,
                    "kind": "handoff",
                    "event_id": event.id,
                    "revision": cur.board_revision,
                    "state": cur.state.as_str(),
                    "stage": cur.stage,
                    "next": cur.next,
                });

                if wake {
                    let target_role = next_role
                        .or_else(|| infer_role_from_next(&cur.next))
                        .ok_or_else(|| {
                            OrbitError::invalid(
                                "cannot infer target role for --wake; pass --next-role",
                            )
                        })?;
                    let trusted = is_root_trusted(&root, None)?;
                    match evaluate_wake_policy(&cur, &target_role, trusted) {
                        WakeDecision::SkipManual => {
                            payload["wake_status"] = json!("skipped_manual");
                        }
                        WakeDecision::Enqueue { target_role, seat } => {
                            let wake_msg = InboxMessage {
                                id: format!("wake_{}", event.id),
                                ts: now_board_timestamp(),
                                task_id: cur.task_id.clone(),
                                slice_id: None,
                                from_actor: by.clone(),
                                target_role: target_role.clone(),
                                kind: "wake".to_string(),
                                summary: text,
                                board_revision: cur.board_revision.clone(),
                                op_id,
                            };
                            rw.append_inbox(&target_role, wake_msg)?;
                            cur = increment_task_hop_count(&root, &cur.task_id, cli.timeout)?;
                            payload["revision"] = json!(cur.board_revision);
                            payload["hop_count"] = json!(cur.hop_count);
                            payload["wake_status"] = json!("enqueued");
                            payload["wake_target_role"] = json!(target_role);
                            payload["wake_session"] = json!(seat.session_id);
                        }
                        WakeDecision::HumanGateCard {
                            reason_code,
                            title,
                            prompt,
                            block_task,
                        } => {
                            if block_task {
                                let (blocked_state, _) = rw.set_state(SetStateV5Request {
                                    task_id: cur.task_id.clone(),
                                    actor: by.clone(),
                                    state: WorkState::Blocked,
                                    expected_revision: Some(cur.board_revision.clone()),
                                    next: Some(format!("human — resolve {reason_code}")),
                                    blocked_by: Some(format!("wake:{reason_code}: {title}")),
                                    msg: Some(format!("wake paused: {reason_code}")),
                                    op_id: None,
                                })?;
                                cur = blocked_state;
                            }
                            let (card_state, card) = rw.open_card(OpenCardRequest {
                                task_id: cur.task_id.clone(),
                                actor: by,
                                slice_id: None,
                                title,
                                prompt,
                                context_refs: vec![format!("wake:{reason_code}")],
                                kind: DecisionCardKind::Confirm {
                                    default: Some(false),
                                    confirm_label: Some("Approve".to_string()),
                                    cancel_label: Some("Keep paused".to_string()),
                                },
                                timeout_at: None,
                                op_id: None,
                            })?;
                            cur = card_state;
                            payload["revision"] = json!(cur.board_revision);
                            payload["state"] = json!(cur.state.as_str());
                            payload["wake_status"] = json!("human_gate_card");
                            payload["wake_reason"] = json!(reason_code);
                            payload["card_id"] = json!(card.id);
                        }
                    }
                }

                print_json(&payload)?;
            } else {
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
                let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite)?
                    .with_lock_timeout(cli.timeout);
                let (updated, event) = rw.apply_decision(DecisionV5Request {
                    task_id: task,
                    actor: by,
                    msg: text,
                    expected_revision: expected,
                    kind,
                    evidence: Vec::new(),
                    op_id,
                })?;
                print_json(&json!({
                    "task": updated.task_id,
                    "kind": "decision",
                    "event_id": event.id,
                    "revision": updated.board_revision,
                }))?;
            } else {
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
                JsonlDirStorage::open(&root, OpenMode::ReadWrite)?.with_lock_timeout(cli.timeout);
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
            let mut rw =
                JsonlDirStorage::open(&root, OpenMode::ReadWrite)?.with_lock_timeout(cli.timeout);
            let record = rw.acquire_claim(AcquireClaimRequest {
                task_id: task,
                slice_id: slice,
                session,
                resources,
                job,
                pid,
                host,
                ttl_seconds: ttl,
            })?;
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
                let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite)?
                    .with_lock_timeout(cli.timeout);
                let released = rw.release_claim(ReleaseClaimRequest {
                    claim_id: claim,
                    session,
                    force,
                })?;
                print_json(&released)?;
            } else {
                let bridge = CoordBridge::new(root, cli.timeout);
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
                        .with_lock_timeout(cli.timeout);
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
                        .with_lock_timeout(cli.timeout);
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
                    let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite)?
                        .with_lock_timeout(cli.timeout);
                    let (_st, answered) = rw.answer_card(AnswerCardRequest {
                        task_id: task,
                        card_id: card,
                        actor: by,
                        status: parsed_status,
                        value: parsed_val,
                        note,
                        op_id,
                    })?;
                    print_json(&answered)?;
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
                            }
                        }
                    }
                }
                WorktreeCommands::Add { path, branch, from } => {
                    let res = add_worktree(&root, &path, branch.as_deref(), from.as_deref())?;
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
        Commands::Index { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            handle_index_command(&root, action)?;
            Ok(0)
        }
        Commands::Bind {
            task,
            role,
            session,
            harness,
            transport,
            handle,
            acp_session,
            host,
            pid,
            replace,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let parsed_transport = TransportKind::parse_str(&transport)?;
            let record = bind_role(
                &root,
                BindRoleRequest {
                    task_id: task,
                    role,
                    session_id: session,
                    harness,
                    transport: parsed_transport,
                    handle,
                    acp_session_id: acp_session,
                    host,
                    pid,
                    replace,
                    liveness_override: None,
                },
                cli.timeout,
            )?;
            print_json(&record)?;
            Ok(0)
        }
        Commands::Unbind {
            task,
            role,
            session,
            force,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let removed = unbind_role(
                &root,
                UnbindRoleRequest {
                    task_id: task,
                    role,
                    session_id: session,
                    force,
                },
                cli.timeout,
            )?;
            print_json(&removed)?;
            Ok(0)
        }
        Commands::Seats { task, format } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let seats = list_sessions(&root, task.as_deref())?;
            match format {
                OutputFormat::Json => print_json(&seats)?,
                OutputFormat::Text => {
                    if seats.is_empty() {
                        println!("(no bound seats)");
                    } else {
                        for s in &seats {
                            println!(
                                "{} {}={} [{}] transport={}",
                                s.task_id,
                                s.role,
                                s.session_id,
                                s.liveness.as_str(),
                                s.transport.as_str()
                            );
                        }
                    }
                }
            }
            Ok(0)
        }
        Commands::Mode {
            task,
            by,
            execution,
            max_hops,
            restart_limit,
            confirm_wake,
            reset_hops,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let mode = ExecutionMode::parse_str(&execution)?;
            let updated = set_task_execution_policy(
                &root,
                &task,
                &by,
                mode,
                max_hops,
                restart_limit,
                confirm_wake,
                reset_hops,
                None,
                cli.timeout,
            )?;
            print_json(&json!({
                "task": updated.task_id,
                "execution_mode": updated.execution_mode.as_str(),
                "max_hops": updated.max_hops,
                "restart_limit": updated.restart_limit,
                "confirm_wake": updated.confirm_wake,
                "hop_count": updated.hop_count,
                "revision": updated.board_revision,
            }))?;
            Ok(0)
        }
        Commands::Trust { action } => {
            match action {
                TrustCommands::Add { path, note } => {
                    let target = match path {
                        Some(p) => resolve_root(Some(&p), None)?,
                        None => resolve_root(cli.root.as_deref(), None)?,
                    };
                    let reg = trust_root(&target, note, None)?;
                    print_json(&json!({
                        "trusted": true,
                        "root": target.to_string_lossy(),
                        "total_trusted": reg.trusted_roots.len(),
                    }))?;
                }
                TrustCommands::Remove { path } => {
                    let target = match path {
                        Some(p) => resolve_root(Some(&p), None)?,
                        None => resolve_root(cli.root.as_deref(), None)?,
                    };
                    let reg = untrust_root(&target, None)?;
                    print_json(&json!({
                        "trusted": false,
                        "root": target.to_string_lossy(),
                        "total_trusted": reg.trusted_roots.len(),
                    }))?;
                }
                TrustCommands::List { format } => {
                    let reg = load_trust_registry(None)?;
                    match format {
                        OutputFormat::Json => print_json(&reg)?,
                        OutputFormat::Text => {
                            if reg.trusted_roots.is_empty() {
                                println!("(no trusted roots)");
                            } else {
                                for e in &reg.trusted_roots {
                                    println!("{} (since {})", e.root, e.trusted_at);
                                }
                            }
                        }
                    }
                }
                TrustCommands::Check { path } => {
                    let target = match path {
                        Some(p) => resolve_root(Some(&p), None)?,
                        None => resolve_root(cli.root.as_deref(), None)?,
                    };
                    let trusted = is_root_trusted(&target, None)?;
                    print_json(&json!({
                        "root": target.to_string_lossy(),
                        "trusted": trusted,
                    }))?;
                }
            }
            Ok(0)
        }
        Commands::Daemon { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            match action {
                DaemonCommands::Tick { format } => {
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))?;
                    let cfg = orbitd::LaneConfig::new(&root).with_timeout_secs(cli.timeout);
                    let report = rt.block_on(orbitd::run_tick(&cfg))?;
                    match format {
                        OutputFormat::Json => print_json(&report)?,
                        OutputFormat::Text => {
                            println!(
                                "orbitd tick: skipped_untrusted={} recovered_stranded={} outcomes={}",
                                report.skipped_untrusted,
                                report.recovered_stranded.len(),
                                report.lane_outcomes.len()
                            );
                            for o in &report.lane_outcomes {
                                println!(
                                    "  role={} task={} ticket={} transport={} status={} detail={}",
                                    o.role,
                                    o.task_id,
                                    o.ticket_id,
                                    o.transport,
                                    o.status.as_str(),
                                    o.detail
                                );
                            }
                        }
                    }
                }
                DaemonCommands::Start {
                    poll_ms,
                    max_ticks,
                    format,
                } => {
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))?;
                    let reports =
                        rt.block_on(orbitd::run_daemon_loop(orbitd::DaemonLoopOptions {
                            root,
                            poll_ms,
                            max_ticks,
                            timeout_secs: cli.timeout,
                            trust_file: None,
                        }))?;
                    match format {
                        OutputFormat::Json => print_json(&json!({
                            "ticks": reports.len(),
                            "reports": reports,
                        }))?,
                        OutputFormat::Text => {
                            println!("orbitd stopped cleanly after {} tick(s)", reports.len());
                        }
                    }
                }
                DaemonCommands::Status { format } => {
                    let st = orbitd::daemon_status(&root)?;
                    match format {
                        OutputFormat::Json => print_json(&st)?,
                        OutputFormat::Text => {
                            println!(
                                "orbitd: running={} liveness={} total_effects={}",
                                st.running, st.liveness, st.total_effects
                            );
                            for (role, count) in &st.pending_inbox_by_role {
                                println!("  inbox[{role}]: {count} pending");
                            }
                        }
                    }
                }
                DaemonCommands::Stop => {
                    let res = orbitd::stop_daemon(&root)?;
                    print_json(&res)?;
                }
            }
            Ok(0)
        }
        Commands::Run {
            task,
            role,
            session,
            harness,
            transport,
            acp_session,
            replace,
            cmd,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let parsed_transport = TransportKind::parse_str(&transport)?;
            let (program, args) = cmd
                .split_first()
                .ok_or_else(|| OrbitError::invalid("orbit run requires a command after --"))?;
            let handle = format!("cmd:{}", cmd.join(" "));
            let wrapper_pid = std::process::id();

            bind_role(
                &root,
                BindRoleRequest {
                    task_id: task.clone(),
                    role: role.clone(),
                    session_id: session.clone(),
                    harness,
                    transport: parsed_transport,
                    handle: Some(handle),
                    acp_session_id: acp_session,
                    host: None,
                    pid: Some(wrapper_pid),
                    replace,
                    liveness_override: None,
                },
                cli.timeout,
            )?;

            let exit_code = if parsed_transport == TransportKind::OrbitPty {
                let mut pty = orbitd::PtySession::spawn(program, args, &root)?;
                let code = pty.wait_exit()?;
                let out = pty.transcript();
                if !out.is_empty() {
                    print!("{out}");
                }
                code
            } else {
                let status = std::process::Command::new(program)
                    .args(args)
                    .current_dir(&root)
                    .env("ORBIT_TASK_ID", &task)
                    .env("ORBIT_ROLE", &role)
                    .env("ORBIT_SESSION_ID", &session)
                    .status()?;
                status.code().unwrap_or(1)
            };

            let _ = unbind_role(
                &root,
                UnbindRoleRequest {
                    task_id: task,
                    role,
                    session_id: Some(session),
                    force: true,
                },
                cli.timeout,
            );
            Ok(exit_code)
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
            })?;
            Ok(0)
        }
    }
}

#[cfg(feature = "index")]
fn handle_index_command(root: &std::path::Path, action: IndexCommands) -> Result<(), OrbitError> {
    let mut index = orbit_index::LocalIndex::open(None)?;
    match action {
        IndexCommands::Rebuild => {
            let report = index.rebuild_repo(root)?;
            print_json(&report)?;
        }
        IndexCommands::Search {
            query,
            limit,
            format,
        } => {
            index.ensure_indexed(root)?;
            let hits = index.search(root, &query, limit)?;
            match format {
                OutputFormat::Json => print_json(&hits)?,
                OutputFormat::Text => {
                    for h in &hits {
                        println!("[{}] {}:{} — {}", h.kind, h.task_id, h.item_id, h.snippet);
                    }
                }
            }
        }
        IndexCommands::Status { format } => {
            let status = index.status(root)?;
            match format {
                OutputFormat::Json => print_json(&status)?,
                OutputFormat::Text => {
                    println!(
                        "Index: {} (tasks={}, slices={}, events={}, claims={}, bytes={})",
                        status.db_path,
                        status.tasks_indexed,
                        status.slices_indexed,
                        status.events_indexed,
                        status.claims_indexed,
                        status.db_bytes
                    );
                }
            }
        }
    }
    Ok(())
}

#[cfg(not(feature = "index"))]
fn handle_index_command(_root: &std::path::Path, _action: IndexCommands) -> Result<(), OrbitError> {
    Err(OrbitError::invalid(
        "orbit-cli was compiled without the `index` feature; rebuild with `--features index`",
    ))
}

fn infer_role_from_next(next: &str) -> Option<String> {
    let first = next.split_whitespace().next()?.to_ascii_lowercase();
    let prefix = first.split('/').next().unwrap_or(&first);
    match prefix {
        "planner" | "executor" | "reviewer" | "solo" => Some(prefix.to_string()),
        _ => None,
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            eprintln!("{}", err.to_json_payload());
            let code = u8::try_from(err.code).unwrap_or(2);
            ExitCode::from(code)
        }
    }
}
