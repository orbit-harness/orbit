mod format;
mod power;
mod v5_detect;

use std::fs;
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use orbit_actions::{
    AnswerCardAction, ClaimAction, DecideAction, HandoffAction, ModeAction, ReleaseAction,
    WakeOutcome, WakeTriggerPolicy,
};
use orbit_core::bundle::{EMBEDDED_SKILLS, SUPPORTED_HARNESSES, skills_for_profile};
use orbit_core::install::{
    InitRepoReport, InitRepoRequest, InstallGlobalReport, InstallGlobalRequest, OrbitGlobalPaths,
    TransportSettingsV5, UninstallGlobalReport, UninstallGlobalRequest, UninstallRepoReport,
    UninstallRepoRequest, UpdateGlobalRequest, detect_harnesses, init_repo, install_global,
    load_global_settings, migrate_saved_skills, normalize_harnesses, normalize_skills,
    normalize_transport_fallback_order, normalize_transport_setting, resolve_acp_profile,
    resolve_all_acp_profiles, resolve_configured_acp_harnesses,
    resolve_effective_transport_settings, resolve_live_display_config, resolve_ui_language,
    save_acp_harnesses, save_acp_profile, save_live_display_config, save_transport_default,
    save_transport_settings, uninstall_global, uninstall_repo, update_global, verify_sha256sums,
};
use orbit_core::storage::{
    CreateTaskRequest, JsonlDirStorage, OpenCardRequest, OpenMode, SetStateV5Request, Storage,
    UpsertSliceRequest,
};
use orbit_core::v4::{
    CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest, read_global_status,
    read_task_status,
};
use orbit_core::v5::acp_catalog::{
    AcpHarnessSpec, find_acp_harness, find_executable_in_path, load_acp_catalog,
    resolve_acp_command,
};
use orbit_core::v5::acp_events::{
    ACP_EVENTS_FILE, ACP_LOG_FILE, AcpLiveEvent, AcpTranscriptBlock, acp_run_dir,
    coalesce_acp_events, discover_role_runs, read_acp_events_incremental,
};
use orbit_core::v5::migrate::{MigrationOptions, migrate_v4_to_v5};
use orbit_core::v5::schema::{
    AcpPermissionPolicy, CardOption, CardStatus, DecisionCardKind, DepEdge, DepKind, ExecutionMode,
    LivenessState, SliceOutcome, TaskMode, WorkState,
};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, UnbindRoleRequest, bind_role, list_sessions, unbind_role,
    write_scopes_overlap,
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

    /// Lock or probe timeout in seconds (0..=30; defaults to 2s for locks, 12s for ACP probes)
    #[arg(long, global = true)]
    timeout: Option<f64>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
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
        /// Initial wake execution mode (`auto-wake` default, or `manual`; `always-on` accepted as alias)
        #[arg(long)]
        execution: Option<String>,
        #[arg(long, default_value = "single_stage")]
        stage: String,
        #[arg(long, default_value = "(current workspace)")]
        workspace: String,
        #[arg(long)]
        next: Option<String>,
        /// Dependency edge `<task_id>` or `<task_id>:<blocks|discovered-from|parent-child>`
        #[arg(long = "depends-on")]
        depends_on: Vec<String>,
        /// Declared file/path write scope for collision warnings (e.g. `crates/orbitd/**`)
        #[arg(long = "write-scope")]
        write_scope: Option<String>,
        /// Create a linked Git worktree and bind the task workspace to it
        #[arg(long)]
        worktree: Option<PathBuf>,
        /// Branch for `--worktree` (defaults to `task/<task_id>`)
        #[arg(long)]
        branch: Option<String>,
        /// Base ref for `--worktree`
        #[arg(long)]
        from: Option<String>,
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
        /// Evaluate always-on wake policy and enqueue inbox wake for bound target role (never spawns; auto-evaluated in always-on mode on ready/review cross-role handoffs unless `--no-wake` is set)
        #[arg(long, conflicts_with = "no_wake")]
        wake: bool,
        /// Suppress automatic always-on wake evaluation for this handoff
        #[arg(long = "no-wake", conflicts_with = "wake")]
        no_wake: bool,
        /// Explicit target role for wake (`planner|executor|reviewer|solo`; inferred from `--next` if omitted)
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
    /// Inspect ACP (Agent Client Protocol v1) harnesses, probe adapters, and list sessions
    Acp {
        #[command(subcommand)]
        action: AcpCommands,
    },
    /// Inspect, diagnose, and configure wake transport backends (native_termd, herdr, rex, tmux, acp)
    Transport {
        #[command(subcommand)]
        action: TransportCommands,
    },
    /// Manage the disposable local-SSD SQLite query cache (`~/.cache/orbit/index.sqlite`)
    Index {
        #[command(subcommand)]
        action: IndexCommands,
    },
    /// Search indexed tasks, slices, and events (shortcut for `orbit index search`)
    Search {
        query: String,
        #[arg(long, default_value_t = 25)]
        limit: usize,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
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
        #[arg(long, conflicts_with_all = ["latest", "new_session"])]
        acp_session: Option<String>,
        /// ACP only: probe `session/list` for task workspace cwd and bind most recent session
        #[arg(long, conflicts_with_all = ["acp_session", "new_session"])]
        latest: bool,
        /// ACP only: create a fresh session via `initialize` + `session/new` and bind it
        #[arg(long, conflicts_with_all = ["acp_session", "latest"])]
        new_session: bool,
        /// Working directory for this seat (e.g. a linked Git worktree path for Executor ACP sessions)
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Optional per-seat ACP model override (overrides global/repo `acp_profiles`)
        #[arg(long)]
        model: Option<String>,
        /// Optional per-seat ACP thinking/reasoning level override (e.g. `low`, `medium`, `high`, `xhigh`, `max`)
        #[arg(long)]
        thinking: Option<String>,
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
    /// Inspect or attach to a bound role seat's live session (typed WatchTarget)
    Watch {
        #[arg(long)]
        task: String,
        #[arg(long)]
        role: String,
        /// Execute the resolved external attach/focus command directly
        #[arg(long)]
        exec: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Configure task execution mode (`auto-wake` vs `manual`) and loop breakers
    Mode {
        #[arg(long)]
        task: String,
        /// Actor recording the mode change (defaults to `human`)
        #[arg(long, default_value = "human")]
        by: String,
        /// Wake execution mode (`auto-wake` or `manual`; `always-on` accepted as alias)
        #[arg(long)]
        execution: Option<String>,
        #[arg(long = "acp-permissions")]
        acp_permissions: Option<String>,
        #[arg(long)]
        max_hops: Option<u32>,
        #[arg(long)]
        restart_limit: Option<u32>,
        #[arg(long)]
        confirm_wake: Option<bool>,
        #[arg(long)]
        reset_hops: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Deprecated compatibility command (`trust.json` has been sunset; `always-on` works directly)
    #[command(hide = true)]
    Trust {
        #[command(subcommand)]
        action: TrustCommands,
    },
    /// Explicitly enqueue a wake for a bound role (supports `--force` to bypass soft draft/busy deferrals while preserving policy & seat liveness checks)
    Wake {
        #[arg(long)]
        task: String,
        #[arg(long)]
        role: String,
        #[arg(long, default_value = "solo/orbit-cli")]
        by: String,
        #[arg(long, default_value = "Explicit wake requested via orbit wake")]
        msg: String,
        /// Skip soft readiness deferrals (`draft`, `busy`, `modal`, `scroll`, `streaming`); still enforces policy, seat liveness, bare-shell, password prompt, and tmux copy-mode safety
        #[arg(long)]
        force: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Optional auto-wake daemon (`orbitd`: isolated per-role EffectWorker lanes)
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
        /// Wake transport (`herdr_pane`/`rex_block`/`tmux_pane` auto-selected when inside a multiplexer; otherwise `orbit_pty`)
        #[arg(long)]
        transport: Option<String>,
        #[arg(long)]
        acp_session: Option<String>,
        #[arg(long)]
        replace: bool,
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
    },
    /// Launch the Ratatui terminal cockpit
    Tui {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        readonly: bool,
        #[arg(long)]
        popup: bool,
        #[arg(long)]
        inline: bool,
        /// Force pure ASCII borders/symbols and disable inline graphics probing (also `ORBIT_ASCII=1`)
        #[arg(long)]
        ascii: bool,
        /// Color theme (`terminal` | `gray` | `dark` | `light`; overrides `ORBIT_THEME` and settings)
        #[arg(long)]
        theme: Option<String>,
    },
    /// Install Orbit globally (`~/.local/bin/orbit`, `~/.config/orbit/`, harnesses & opt-in skills)
    Install {
        /// Install globally into user home (respects ORBIT_HOME / ORBIT_CONFIG_DIR)
        #[arg(long)]
        global: bool,
        /// Force interactive guided module picker (also auto-enabled on TTY when no flags given)
        #[arg(long, conflicts_with = "yes")]
        interactive: bool,
        /// Accept detected defaults without prompting
        #[arg(long, conflicts_with = "interactive")]
        yes: bool,
        /// Reuse existing ~/.config/orbit/settings.json and refresh binary/skills without prompting
        #[arg(long, conflicts_with = "interactive")]
        refresh: bool,
        /// Skill preset profile: core | full | minimal
        #[arg(long, default_value = "core")]
        profile: String,
        /// Comma-separated harnesses (pi,antigravity,codex,claude-code)
        #[arg(long = "harnesses")]
        harnesses: Vec<String>,
        /// Comma-separated skills to install globally
        #[arg(long = "skills")]
        skills: Vec<String>,
        /// Install ~28-word conditional global router activating only when ORBIT.md exists
        #[arg(long)]
        global_router: bool,
        /// Write optional tmux display-popup helper snippet (`~/.config/orbit/tmux-popup.conf`)
        #[arg(long)]
        tui_popup: bool,
        /// Disable disposable local SQLite search index in global settings
        #[arg(long)]
        no_local_index: bool,
        /// Preferred UI & guided-setup language: en | zh
        #[arg(long)]
        lang: Option<String>,
        /// Preferred default wake transport: auto | native_termd | herdr_pane | rex_block | tmux_pane | acp | external_card
        #[arg(long)]
        transport: Option<String>,
        /// Override destination bin directory (defaults to ~/.local/bin)
        #[arg(long)]
        bin_dir: Option<PathBuf>,
        /// Preview install actions without modifying any files
        #[arg(long)]
        dry_run: bool,
        /// Output format (defaults to human-readable text on interactive terminals, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// 1-second per-repo Orbit data-root init (worktree & non-Git aware, optional --vendor fallback)
    Init {
        /// Comma-separated harnesses (defaults to global settings or auto-detected)
        #[arg(long = "harnesses")]
        harnesses: Vec<String>,
        /// Skill preset recorded in install-manifest.json: core | full | minimal
        #[arg(long, default_value = "core")]
        profile: String,
        /// Bundle standalone Python `.orbit/tools/coord.py` + `coord_lib/` fallback
        #[arg(long)]
        vendor: bool,
        /// Overwrite existing ORBIT.md / template scaffolds
        #[arg(long)]
        force: bool,
        /// Preview init actions without modifying files
        #[arg(long)]
        dry_run: bool,
        /// Output format (defaults to human-readable text on interactive terminals, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Verify SHA256SUMS and update global Orbit binary + skills (online GitHub Releases or --source-dir)
    Update {
        /// Verify checksums and display CHANGELOG delta without modifying files
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
        /// Apply verified update atomically
        #[arg(long, conflicts_with = "dry_run")]
        apply: bool,
        /// Non-interactive apply (equivalent to --apply)
        #[arg(long, conflicts_with = "dry_run")]
        yes: bool,
        /// Force re-download and reinstall even if already on the target version
        #[arg(long)]
        force: bool,
        /// Release tag to fetch online (e.g. v0.3.6; defaults to latest when --source-dir is omitted)
        #[arg(long)]
        version: Option<String>,
        /// GitHub repository for online release downloads (defaults to ORBIT_RELEASE_REPO or orbit-harness/orbit)
        #[arg(long)]
        repo: Option<String>,
        /// Local staging/release directory containing binary, SHA256SUMS, and optional CHANGELOG.md (offline mode)
        #[arg(long)]
        source_dir: Option<PathBuf>,
        /// Explicit path to SHA256SUMS (defaults to `<source-dir>/SHA256SUMS`)
        #[arg(long)]
        checksums: Option<PathBuf>,
        /// Explicit path to CHANGELOG.md (defaults to `<source-dir>/CHANGELOG.md`)
        #[arg(long)]
        changelog: Option<PathBuf>,
        /// Binary filename inside source_dir & SHA256SUMS (defaults to `orbit` / `orbit.exe`)
        #[arg(long)]
        binary_name: Option<String>,
        /// Target version label recorded in global settings.json (offline --source-dir override)
        #[arg(long)]
        target_version: Option<String>,
        /// Override destination bin directory (defaults to ~/.local/bin)
        #[arg(long)]
        bin_dir: Option<PathBuf>,
        /// Output format (defaults to human-readable text on interactive terminals, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Safely uninstall Orbit binary, Orbit-owned skills & router markers (preserves config & repo tasks by default)
    Uninstall {
        /// Also remove ~/.config/orbit/ (settings.json, repos.json, trust.json)
        #[arg(long)]
        purge: bool,
        /// Remove Orbit scaffolding from the current repository instead of global uninstall
        #[arg(long)]
        repo: bool,
        /// With --repo: also delete .orbit/ task boards and ORBIT.md
        #[arg(long, requires = "repo")]
        purge_tasks: bool,
        /// Preview all paths to remove/preserve without touching files
        #[arg(long)]
        dry_run: bool,
        /// Confirm removal without interactive prompt
        #[arg(long)]
        yes: bool,
        /// Override installed binary directory (defaults to ~/.local/bin)
        #[arg(long)]
        bin_dir: Option<PathBuf>,
        /// Output format (defaults to human-readable text on interactive terminals, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
        /// Bind an existing v5 task workspace to the new worktree
        #[arg(long)]
        task: Option<String>,
        /// Actor recorded for task workspace update
        #[arg(long, default_value = "planner")]
        by: String,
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
    /// Deprecated no-op (`trust.json` has been sunset; `always-on` works directly)
    Add {
        path: Option<PathBuf>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Deprecated no-op (`trust.json` has been sunset)
    Remove { path: Option<PathBuf> },
    /// Deprecated no-op (`trust.json` has been sunset)
    List {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Deprecated no-op (`trust.json` has been sunset)
    Check { path: Option<PathBuf> },
}

#[derive(Debug, Subcommand)]
enum DaemonCommands {
    /// Run a single deterministic orbitd wake & recovery cycle
    Tick {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Start the `orbitd` wake daemon (runs in the background by default on an interactive TTY; pass `--foreground` or `--max-ticks` to stay attached)
    Start {
        #[arg(long, default_value_t = 500)]
        poll_ms: u64,
        #[arg(long)]
        max_ticks: Option<u64>,
        /// Force running in the background (default on an interactive TTY unless `--foreground` or `--max-ticks` is set)
        #[arg(long, alias = "bg", alias = "detach", conflicts_with = "foreground")]
        background: bool,
        /// Run the `orbitd` polling loop attached to the current terminal
        #[arg(long, alias = "fg", conflicts_with = "background")]
        foreground: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Inspect orbitd PID liveness, effect journal counts, and pending role inboxes (read-only)
    Status {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Stop a locally running orbitd daemon process cleanly
    Stop {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
}

#[derive(Debug, Subcommand)]
enum TransportCommands {
    /// List available wake transport backends grouped by Interactive Terminal vs. Headless ACP seat
    List {
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Probe transports in fallback_order and explain why the active backend is selected
    Doctor {
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Set the default wake transport (`auto`, `native_termd`, `herdr_pane`, `rex_block`, `tmux_pane`, `acp`, `external_card`)
    Use {
        /// Transport name or alias (`auto`, `herdr`, `rex`, `tmux`, `native_termd`, `acp`, `external_card`)
        #[arg(conflicts_with = "clear")]
        backend: Option<String>,
        /// Save to repo-local `.orbit/settings.json` instead of `~/.config/orbit/settings.json`
        #[arg(long)]
        local: bool,
        /// Clear explicit `transport.default` override (reverts to `auto`)
        #[arg(long)]
        clear: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// View or update `transport` settings (`fallback_order`, per-backend binary/socket/enabled overrides)
    Config {
        /// Comma-separated fallback priority list (e.g. `native_termd,herdr_pane,rex_block,tmux_pane,acp,external_card`)
        #[arg(long)]
        fallback: Option<String>,
        /// Override a backend executable path (`<backend>=<path>`, e.g. `rex=/opt/homebrew/bin/rex`)
        #[arg(long)]
        bin: Vec<String>,
        /// Override `native_termd` Unix socket path
        #[arg(long = "termd-socket")]
        termd_socket: Option<String>,
        /// Explicitly enable a backend (`herdr`, `rex`, `tmux`, `native_termd`, `acp`, ...)
        #[arg(long)]
        enable: Vec<String>,
        /// Explicitly disable a backend (`herdr`, `rex`, `tmux`, `native_termd`, `acp`, ...)
        #[arg(long)]
        disable: Vec<String>,
        /// Save to repo-local `.orbit/settings.json` instead of `~/.config/orbit/settings.json`
        #[arg(long)]
        local: bool,
        /// Clear all saved `transport` settings at the chosen scope
        #[arg(long)]
        clear: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
}

#[derive(Debug, Subcommand)]
enum AcpCommands {
    /// List all configured ACP harnesses from the merged catalog (embedded + overrides)
    List {
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Configure which ACP harnesses Orbit probes by default (saved to global or repo settings.json)
    Use {
        /// Harness IDs or aliases (space- or comma-separated, e.g. `antigravity pi` or `agy,pi`)
        harnesses: Vec<String>,
        /// Save to repo-local `.orbit/settings.json` instead of `~/.config/orbit/settings.json`
        #[arg(long)]
        local: bool,
        /// Clear explicit `acp_harnesses` preference (reverts to auto-detection)
        #[arg(long)]
        clear: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Live-probe configured (or --all / --harness) ACP adapters via JSON-RPC `initialize` (zero LLM spend)
    Doctor {
        #[arg(long)]
        harness: Option<String>,
        /// Ignore configured `acp_harnesses` and probe every locally installed ACP binary on PATH
        #[arg(long)]
        all: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// List discoverable ACP sessions via `initialize` + `session/list`
    #[command(visible_alias = "session")]
    Sessions {
        #[arg(long)]
        harness: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Live-discover available ACP models and thinking levels for a harness (zero LLM spend)
    #[command(visible_alias = "model")]
    Models {
        #[arg(long)]
        harness: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Optional existing ACP session ID to probe via `session/resume` instead of `session/new`
        #[arg(long)]
        session: Option<String>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// View or configure default ACP model/thinking profiles and Live display settings (global or repo settings.json)
    Config {
        #[arg(long)]
        harness: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        thinking: Option<String>,
        /// Show or hide `[THOUGHT]` blocks across roles in `orbit tui` Live tab & `orbit acp logs` (`on`|`off`)
        #[arg(long = "live-thoughts")]
        live_thoughts: Option<String>,
        /// Max lines retained in memory in `orbit tui` Live tab (default 500, range 50..=10000)
        #[arg(long = "live-history")]
        live_history: Option<usize>,
        /// Save to repo-local `.orbit/settings.json` instead of `~/.config/orbit/settings.json`
        #[arg(long)]
        local: bool,
        /// Clear saved profile for `--harness`
        #[arg(long)]
        clear: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
        format: OutputFormat,
    },
    /// Print coalesced ACP live transcript blocks from acp_events.jsonl (or acp.log fallback)
    #[command(visible_alias = "log")]
    Logs {
        #[arg(long)]
        task: String,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        ticket: Option<String>,
        /// Tail live updates as new events are appended
        #[arg(long)]
        follow: bool,
        /// Force-show `[THOUGHT]` blocks (overrides `live_show_thoughts` config)
        #[arg(long, conflicts_with = "no_thoughts")]
        thoughts: bool,
        /// Hide `[THOUGHT]` blocks (overrides `live_show_thoughts` config)
        #[arg(long = "no-thoughts", conflicts_with = "thoughts")]
        no_thoughts: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
}

#[derive(serde::Serialize)]
struct AcpListEntry {
    id: String,
    harness: String,
    name: String,
    tier: u8,
    kind: String,
    official: bool,
    configured: bool,
    protocol_version: u32,
    bin: Option<String>,
    args: Vec<String>,
    npx_package: Option<String>,
    npx_args: Vec<String>,
    aliases: Vec<String>,
    argv: Vec<String>,
    resolved_command: Vec<String>,
    command: Vec<String>,
    source: String,
    available: bool,
    binary_available: bool,
    bin_available: bool,
    npx_available: bool,
    npx_fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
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

fn path_env_contains_dir(dir: &Path) -> bool {
    let Some(raw) = std::env::var_os("PATH") else {
        return false;
    };
    let target = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    std::env::split_paths(&raw).any(|entry| {
        entry == dir
            || fs::canonicalize(&entry)
                .map(|p| p == target)
                .unwrap_or(false)
    })
}

fn find_initialized_orbit_root(explicit_root: Option<&Path>) -> Option<PathBuf> {
    let candidate = resolve_root(explicit_root, None).ok()?;
    if candidate.join("ORBIT.md").is_file() || candidate.join(".orbit").is_dir() {
        Some(candidate)
    } else {
        None
    }
}

fn print_bare_orbit_overview(explicit_root: Option<&Path>) {
    let orbit_root = find_initialized_orbit_root(explicit_root);
    let is_zh = resolve_ui_language(orbit_root.as_deref()) == "zh";
    let version = env!("CARGO_PKG_VERSION");
    let global_paths = OrbitGlobalPaths::resolve(None);
    let global_installed = global_paths.settings_file.is_file();

    if let Some(root) = orbit_root {
        let active_tasks = read_global_status(&root, false, false)
            .map(|s| s.tasks.len())
            .unwrap_or(0);
        #[cfg(feature = "daemon")]
        let daemon_live = orbitd::daemon_status(&root)
            .map(|s| s.running)
            .unwrap_or(false);
        #[cfg(not(feature = "daemon"))]
        let daemon_live = false;

        if is_zh {
            println!("Orbit v{version} — 本地优先多 Agent 共享任务板");
            println!("  当前仓库：{}", root.display());
            println!(
                "  活跃任务：{active_tasks} · 守护进程 orbitd：{}",
                if daemon_live {
                    "运行中"
                } else {
                    "未启动"
                }
            );
            println!();
            println!("常用命令：");
            println!(
                "  orbit tui                     打开 4 标签终端驾驶舱（看板 / 实时 / 文件 / 差异）"
            );
            println!("  orbit status --format text    查看当前任务状态与资源锁");
            println!("  orbit doctor --format text    只读健康体检");
            println!("  orbit acp doctor --format text  探测已配置的 ACP v1 适配器（零 Token）");
            println!("  orbit --help                  查看全部子命令");
            println!();
            println!(
                "配置文件：{}（全局）· {}/.orbit/settings.json（仓库覆盖）",
                global_paths.settings_file.display(),
                root.display()
            );
        } else {
            println!("Orbit v{version} — local-first multi-agent shared task board");
            println!("  Workspace: {}", root.display());
            println!(
                "  Active tasks: {active_tasks} · daemon (orbitd): {}",
                if daemon_live { "running" } else { "stopped" }
            );
            println!();
            println!("Quick commands:");
            println!(
                "  orbit tui                       Open the 4-tab terminal cockpit (Board / Live / Files / Diff)"
            );
            println!("  orbit status --format text      View active tasks and resource claims");
            println!("  orbit doctor --format text      Run read-only workspace health check");
            println!(
                "  orbit acp doctor --format text  Probe configured ACP v1 adapters (zero LLM spend)"
            );
            println!("  orbit --help                    Show all commands");
            println!();
            println!(
                "Config: {} (global) · {}/.orbit/settings.json (repo override)",
                global_paths.settings_file.display(),
                root.display()
            );
        }
    } else if is_zh {
        println!("Orbit v{version} — 本地优先多 Agent 共享任务板");
        println!("  当前目录未检测到 Orbit 仓库（缺少 ORBIT.md 或 .orbit/）。");
        if global_installed {
            println!(
                "  全局配置：{}（已就绪）",
                global_paths.settings_file.display()
            );
        } else {
            println!("  提示：尚未完成全局安装，请先运行 `orbit install --global`。");
        }
        println!();
        println!("快速开始：");
        println!("  orbit install --global          交互式引导安装（语言、技能、Harness、TUI）");
        println!("  orbit init                      在当前代码仓库 1 秒初始化 Orbit");
        println!(
            "  orbit tui                       打开 4 标签终端驾驶舱（与 agy/pi/codex/claude 配合使用，而非替代它们）"
        );
        println!("  orbit acp doctor --format text  探测本地 ACP v1 Agent 适配器");
        println!("  orbit --help                    查看全部子命令");
        println!();
        println!("文档：https://orbit-harness.github.io/orbit/");
    } else {
        println!("Orbit v{version} — local-first multi-agent shared task board");
        println!(
            "  No Orbit workspace found in the current directory (missing ORBIT.md / .orbit/)."
        );
        if global_installed {
            println!(
                "  Global config: {} (ready)",
                global_paths.settings_file.display()
            );
        } else {
            println!("  Tip: global setup not found yet — run `orbit install --global` first.");
        }
        println!();
        println!("Get started:");
        println!(
            "  orbit install --global          Guided setup (language, skills, harnesses, TUI)"
        );
        println!(
            "  orbit init                      Initialize Orbit in the current repository (~1s)"
        );
        println!(
            "  orbit tui                       Open the 4-tab cockpit (works alongside agy/pi/codex/claude — does not replace them)"
        );
        println!(
            "  orbit acp doctor --format text  Probe configured ACP v1 adapters (zero LLM spend)"
        );
        println!("  orbit --help                    Show all commands");
        println!();
        println!("Docs: https://orbit-harness.github.io/orbit/");
    }
}

fn print_install_text_report(report: &InstallGlobalReport) {
    let is_zh = report.language.as_deref() == Some("zh");
    let bin_parent = Path::new(&report.binary_path).parent();
    let in_path = bin_parent.map(path_env_contains_dir).unwrap_or(true);
    let settings_path = Path::new(&report.config_dir).join("settings.json");
    let use_color = io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").ok().as_deref() != Some("dumb");
    let (badge_ok, bold_green, bold_cyan, bold_yellow, reset) = if use_color {
        (
            "\x1b[1;30;42m",
            "\x1b[1;32m",
            "\x1b[1;36m",
            "\x1b[1;33m",
            "\x1b[0m",
        )
    } else {
        ("", "", "", "", "")
    };

    if is_zh {
        if report.dry_run {
            println!(
                "{bold_cyan}ℹ Orbit 全局安装预演（v{}）{reset}",
                env!("CARGO_PKG_VERSION")
            );
        } else {
            println!();
            if use_color {
                println!(
                    "{badge_ok} 安装成功 {reset} {bold_green}✓ Orbit 全局安装完成（v{}）！{reset}",
                    env!("CARGO_PKG_VERSION")
                );
            } else {
                println!(
                    "安装成功：✓ Orbit 全局安装完成（v{}）",
                    env!("CARGO_PKG_VERSION")
                );
            }
        }
        println!("  二进制：  {}", report.binary_path);
        println!("  配置文件：{}", settings_path.display());
        println!("  目标工具：{}", report.harnesses.join(", "));
        println!("  已装技能：{}", report.skills.join(", "));
        if let Some(tr) = &report.default_transport {
            println!("  默认传输：{tr}");
        }
        println!(
            "  唤醒模式：{}（默认）",
            report.default_execution_mode.display_str()
        );
        println!(
            "  已启模块：tui_popup={} · global_router={} · local_index={}",
            report.enable_tui_popup, report.enable_global_router, report.enable_local_index
        );
        if let Some(snippet) = &report.tmux_popup_snippet {
            println!("  tmux 配置：{snippet}");
        }
        if !in_path && let Some(dir) = bin_parent {
            println!();
            println!(
                "{bold_yellow}提示：{reset}{} 暂不在 PATH 中，可执行：",
                dir.display()
            );
            println!("  export PATH=\"{}:$PATH\"", dir.display());
        }
        println!();
        println!("{bold_cyan}重要说明（协同方式）：{reset}");
        println!(
            "  orbit tui 是与你的编码 Agent CLI（如 agy / pi / codex / claude）配合使用的任务驾驶舱，而不是替代它们。"
        );
        println!(
            "  请继续在你常用的 Agent CLI 中对话与写代码，同时在旁边终端打开 orbit tui 实时查看任务进度、Live 流、文件与 Diff。"
        );
        println!();
        println!("{bold_cyan}快速上手指南：{reset}");
        println!("  1. 进入你的代码仓库并初始化：   cd <your-repo> && orbit init");
        println!(
            "  2. 在 Agent CLI 中重载技能并开新会话（Antigravity: /skills reload · Pi: /reload）"
        );
        println!("  3. 在旁边终端打开驾驶舱协同：   orbit tui");
        println!(
            "  4. 如需自动唤醒：              orbit transport doctor && orbit daemon start --background"
        );
        println!();
        println!("文档与配置说明：https://orbit-harness.github.io/orbit/zh/");
    } else {
        if report.dry_run {
            println!(
                "{bold_cyan}i Orbit global install preview (v{}){reset}",
                env!("CARGO_PKG_VERSION")
            );
        } else {
            println!();
            if use_color {
                println!(
                    "{badge_ok} SUCCESS {reset} {bold_green}✓ Orbit global install complete (v{})!{reset}",
                    env!("CARGO_PKG_VERSION")
                );
            } else {
                println!(
                    "SUCCESS: ✓ Orbit global install complete (v{})",
                    env!("CARGO_PKG_VERSION")
                );
            }
        }
        println!("  Binary:    {}", report.binary_path);
        println!("  Config:    {}", settings_path.display());
        println!("  Harnesses: {}", report.harnesses.join(", "));
        if let Some(tr) = &report.default_transport {
            println!("  Transport: {tr}");
        }
        println!(
            "  Wake mode: {} (default)",
            report.default_execution_mode.display_str()
        );
        println!("  Skills:    {}", report.skills.join(", "));
        println!(
            "  Modules:   tui_popup={} · global_router={} · local_index={}",
            report.enable_tui_popup, report.enable_global_router, report.enable_local_index
        );
        if let Some(snippet) = &report.tmux_popup_snippet {
            println!("  tmux snippet: {snippet}");
        }
        if !in_path && let Some(dir) = bin_parent {
            println!();
            println!(
                "{bold_yellow}Note:{reset} {} is not on your PATH yet. Add it with:",
                dir.display()
            );
            println!("  export PATH=\"{}:$PATH\"", dir.display());
        }
        println!();
        println!("{bold_cyan}How Orbit works with your Agent CLI:{reset}");
        println!(
            "  orbit tui works ALONGSIDE your coding agent CLI (Antigravity / Pi / Codex / Claude Code) — it does NOT replace them."
        );
        println!(
            "  Keep chatting and coding in your agent CLI as usual, and run orbit tui in a side pane to monitor tasks, live ACP streams, files, and diffs."
        );
        println!();
        println!("{bold_cyan}Quick start:{reset}");
        println!("  1. Initialize a repository (~1s):   cd <your-repo> && orbit init");
        println!(
            "  2. Reload skills & open a fresh agent CLI chat (Antigravity: /skills reload · Pi: /reload)"
        );
        println!("  3. Open orbit tui in a side pane:   orbit tui");
        println!(
            "  4. Optional auto-wake daemon:     orbit transport doctor && orbit daemon start --background"
        );
        println!();
        println!("Docs & config reference: https://orbit-harness.github.io/orbit/");
    }
}

fn print_init_text_report(report: &InitRepoReport, is_zh: bool) {
    let global_settings = OrbitGlobalPaths::resolve(None).settings_file;
    if is_zh {
        println!(
            "✓ Orbit 仓库初始化{}",
            if report.dry_run { "预演" } else { "完成" }
        );
        println!("  仓库根目录：{}", report.canonical_root);
        println!(
            "  环境信息：  git={} · worktree={} · vendor={}",
            report.is_git_repo, report.is_linked_worktree, report.vendored
        );
        println!("  目标工具：  {}", report.harnesses.join(", "));
        if !report.created_or_updated.is_empty() {
            println!("  已写入文件：{}", report.created_or_updated.join(", "));
        }
        println!();
        println!("下一步：");
        println!("  1. 打开终端驾驶舱查看任务板：  orbit tui");
        println!("  2. 新开 Agent 会话创建或绑定任务： /create-task 或 /bind-task");
        println!("  3. 可选开启 auto-wake 自动唤醒：orbit daemon start --background");
        println!(
            "  配置位置：{}（全局）· {}/.orbit/settings.json（仓库级覆盖）",
            global_settings.display(),
            report.canonical_root
        );
    } else {
        println!(
            "✓ Orbit workspace {} ({})",
            if report.dry_run {
                "init preview"
            } else {
                "initialized"
            },
            report.canonical_root
        );
        println!(
            "  Environment: git={} · worktree={} · vendor={}",
            report.is_git_repo, report.is_linked_worktree, report.vendored
        );
        println!("  Harnesses:   {}", report.harnesses.join(", "));
        if !report.created_or_updated.is_empty() {
            println!("  Files:       {}", report.created_or_updated.join(", "));
        }
        println!();
        println!("Next steps:");
        println!("  1. Open the 4-tab TUI cockpit:  orbit tui");
        println!("  2. Start a fresh agent chat:    /create-task or /bind-task");
        println!("  3. Optional auto-wake daemon:   orbit daemon start --background");
        println!(
            "  Config files: {} (global) · {}/.orbit/settings.json (repo override)",
            global_settings.display(),
            report.canonical_root
        );
    }
}

struct CliSpinner {
    stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl CliSpinner {
    fn start(enabled: bool, message: &str) -> Self {
        let interactive = enabled
            && io::stderr().is_terminal()
            && std::env::var_os("NO_COLOR").is_none()
            && std::env::var("TERM").ok().as_deref() != Some("dumb");
        if !interactive {
            return Self {
                stop: None,
                handle: None,
            };
        }
        let ascii = matches!(
            std::env::var("ORBIT_ASCII").ok().as_deref(),
            Some("1" | "true" | "yes")
        );
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = std::sync::Arc::clone(&stop);
        let msg = message.to_string();
        let handle = std::thread::spawn(move || {
            let frames: &[&str] = if ascii {
                &["-", "\\", "|", "/"]
            } else {
                &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
            };
            let mut idx = 0usize;
            while !stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                let mut err = io::stderr();
                let _ = write!(err, "\r\x1b[2K\x1b[36m{}\x1b[0m {}", frames[idx], msg);
                let _ = err.flush();
                idx = (idx + 1) % frames.len();
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            let mut err = io::stderr();
            let _ = write!(err, "\r\x1b[2K");
            let _ = err.flush();
        });
        Self {
            stop: Some(stop),
            handle: Some(handle),
        }
    }

    fn clear(mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CliSpinner {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct OnlineUpdateStaging {
    root: PathBuf,
    dir: PathBuf,
}

impl Drop for OnlineUpdateStaging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn current_release_target() -> Result<String, OrbitError> {
    if let Ok(over) = std::env::var("ORBIT_TARGET")
        && !over.trim().is_empty()
    {
        return Ok(over.trim().to_string());
    }
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => {
            return Err(OrbitError::invalid(format!(
                "unsupported platform {os}/{arch} for online self-update; pass --source-dir"
            )));
        }
    };
    Ok(target.to_string())
}

fn resolve_latest_release_tag(repo: &str) -> Result<String, OrbitError> {
    // 1. Prefer rate-limit-free GitHub /releases/latest HTTP redirect.
    let redirect = std::process::Command::new("curl")
        .args([
            "-fsSLI",
            "-o",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "-w",
            "%{url_effective}",
            &format!("https://github.com/{repo}/releases/latest"),
        ])
        .output();
    if let Ok(out) = redirect
        && out.status.success()
    {
        let url = String::from_utf8_lossy(&out.stdout);
        if let Some(tag) = url.trim().rsplit("/releases/tag/").next()
            && url.contains("/releases/tag/")
            && !tag.is_empty()
        {
            return Ok(tag.trim().to_string());
        }
    }

    // 2. Fallback to GitHub REST API.
    let api = std::process::Command::new("curl")
        .args([
            "-fsSL",
            &format!("https://api.github.com/repos/{repo}/releases/latest"),
        ])
        .output()
        .map_err(|e| OrbitError::invalid(format!("curl failed resolving latest release: {e}")))?;
    if api.status.success()
        && let Ok(val) = serde_json::from_slice::<Value>(&api.stdout)
        && let Some(tag) = val.get("tag_name").and_then(Value::as_str)
        && !tag.trim().is_empty()
    {
        return Ok(tag.trim().to_string());
    }
    Err(OrbitError::invalid(format!(
        "could not resolve latest release tag for {repo}; pass --version <tag> or --source-dir <dir>"
    )))
}

fn resolve_online_target_tag(repo: &str, requested_version: &str) -> Result<String, OrbitError> {
    if requested_version.eq_ignore_ascii_case("latest") {
        resolve_latest_release_tag(repo)
    } else if requested_version.starts_with('v') {
        Ok(requested_version.to_string())
    } else {
        Ok(format!("v{requested_version}"))
    }
}

fn fetch_online_update_staging(
    repo: &str,
    tag: &str,
    bin_name: &str,
) -> Result<OnlineUpdateStaging, OrbitError> {
    let target = current_release_target()?;
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    let asset = format!("orbit-{tag}-{target}.{ext}");
    let base_url = format!("https://github.com/{repo}/releases/download/{tag}");
    let archive_url = format!("{base_url}/{asset}");
    let sums_url = format!("{base_url}/SHA256SUMS");
    let changelog_url = format!("{base_url}/CHANGELOG.md");

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("orbit-update-{}-{nanos}", std::process::id()));
    let extract_dir = root.join("staged");
    fs::create_dir_all(&extract_dir)?;
    let archive_local = root.join(&asset);
    let sums_local = root.join("SHA256SUMS");

    let dl_archive = std::process::Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&archive_local)
        .arg(&archive_url)
        .output()
        .map_err(|e| OrbitError::invalid(format!("failed to invoke curl: {e}")))?;
    if !dl_archive.status.success() {
        let _ = fs::remove_dir_all(&root);
        return Err(OrbitError::invalid(format!(
            "failed to download release archive {archive_url}: {}",
            String::from_utf8_lossy(&dl_archive.stderr).trim()
        )));
    }
    let dl_sums = std::process::Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&sums_local)
        .arg(&sums_url)
        .output()
        .map_err(|e| OrbitError::invalid(format!("failed to invoke curl: {e}")))?;
    if !dl_sums.status.success() {
        let _ = fs::remove_dir_all(&root);
        return Err(OrbitError::invalid(format!(
            "failed to download SHA256SUMS from {sums_url}: {}",
            String::from_utf8_lossy(&dl_sums.stderr).trim()
        )));
    }

    // Fail-closed archive SHA-256 verification BEFORE extraction (exit 3 on mismatch).
    let sums_text = fs::read_to_string(&sums_local)?;
    let archive_bytes = fs::read(&archive_local)?;
    if let Err(err) = verify_sha256sums(&sums_text, &asset, &archive_bytes) {
        let _ = fs::remove_dir_all(&root);
        return Err(err);
    }

    // Extract archive into staged dir.
    let extract_ok = if ext == "zip" {
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                    archive_local.display(),
                    extract_dir.display()
                ),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        std::process::Command::new("tar")
            .arg("-xzf")
            .arg(&archive_local)
            .arg("-C")
            .arg(&extract_dir)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !extract_ok {
        let _ = fs::remove_dir_all(&root);
        return Err(OrbitError::invalid(format!(
            "failed to extract downloaded release archive {asset}"
        )));
    }

    let extracted_bin = extract_dir.join(bin_name);
    if !extracted_bin.is_file() {
        let _ = fs::remove_dir_all(&root);
        return Err(OrbitError::invalid(format!(
            "downloaded archive {asset} did not contain '{bin_name}'"
        )));
    }
    let bin_bytes = fs::read(&extracted_bin)?;
    let bin_sha = orbit_core::v4::reader::sha256_hex(&bin_bytes);
    fs::write(
        extract_dir.join("SHA256SUMS"),
        format!("{bin_sha}  {bin_name}\n"),
    )?;

    // Best-effort CHANGELOG.md download for delta display.
    let changelog_local = extract_dir.join("CHANGELOG.md");
    let _ = std::process::Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&changelog_local)
        .arg(&changelog_url)
        .status();

    Ok(OnlineUpdateStaging {
        root,
        dir: extract_dir,
    })
}

fn print_update_text_report(report: &orbit_core::install::UpdateGlobalReport, is_zh: bool) {
    let sha_short = &report.verified_sha256[..report.verified_sha256.len().min(12)];
    println!(
        "Orbit update ({}): {} -> {} sha256={}",
        if report.applied { "applied" } else { "dry-run" },
        report.previous_version,
        report.target_version,
        sha_short
    );
    if is_zh {
        println!("  二进制：  {}", report.binary_path);
        println!("  已刷新技能：{}", report.refreshed_skills.join(", "));
        if !report.changelog_delta.is_empty() {
            println!("\n变更摘要：\n{}", report.changelog_delta);
        }
    } else {
        println!("  Binary: {}", report.binary_path);
        println!("  Skills: {}", report.refreshed_skills.join(", "));
        if !report.changelog_delta.is_empty() {
            println!("\nNew changes:\n{}", report.changelog_delta);
        }
    }
}

fn print_uninstall_global_text_report(report: &UninstallGlobalReport, is_zh: bool) {
    if is_zh {
        println!(
            "{} Orbit 全局卸载{}",
            if report.dry_run { "ℹ" } else { "✓" },
            if report.dry_run {
                "预演（未修改文件）"
            } else {
                "完成"
            }
        );
        if !report.removed_paths.is_empty() {
            println!("  已移除（{} 项）：", report.removed_paths.len());
            for p in &report.removed_paths {
                println!("    - {p}");
            }
        }
        if !report.updated_paths.is_empty() {
            println!("  已清理 Orbit 标记块（保留你自己的内容）：");
            for p in &report.updated_paths {
                println!("    ~ {p}");
            }
        }
        if !report.preserved_paths.is_empty() {
            println!("  已保留配置（如需彻底删除请加 --purge）：");
            for p in &report.preserved_paths {
                println!("    = {p}");
            }
        }
        println!("  注：各项目仓库内的 .orbit/ 任务记录未被修改。");
    } else {
        println!(
            "{} Orbit global uninstall {}",
            if report.dry_run { "i" } else { "✓" },
            if report.dry_run {
                "preview (no files modified)"
            } else {
                "complete"
            }
        );
        if !report.removed_paths.is_empty() {
            println!("  Removed ({}):", report.removed_paths.len());
            for p in &report.removed_paths {
                println!("    - {p}");
            }
        }
        if !report.updated_paths.is_empty() {
            println!("  Cleaned Orbit markers (your own rules preserved):");
            for p in &report.updated_paths {
                println!("    ~ {p}");
            }
        }
        if !report.preserved_paths.is_empty() {
            println!("  Preserved config (pass --purge to delete):");
            for p in &report.preserved_paths {
                println!("    = {p}");
            }
        }
        println!("  Note: project-local .orbit/ task boards were not touched.");
    }
}

fn print_uninstall_repo_text_report(report: &UninstallRepoReport, is_zh: bool) {
    if is_zh {
        println!(
            "{} Orbit 仓库卸载{}（{}）",
            if report.dry_run { "ℹ" } else { "✓" },
            if report.dry_run { "预演" } else { "完成" },
            report.canonical_root
        );
        for p in &report.removed_paths {
            println!("  - 移除：{p}");
        }
        for p in &report.updated_paths {
            println!("  ~ 清理标记：{p}");
        }
        if !report.preserved_paths.is_empty() {
            println!("  = 已保留任务历史（如需一并删除请加 --purge-tasks）：");
            for p in &report.preserved_paths {
                println!("    {p}");
            }
        }
    } else {
        println!(
            "{} Orbit repo uninstall {} ({})",
            if report.dry_run { "i" } else { "✓" },
            if report.dry_run {
                "preview"
            } else {
                "complete"
            },
            report.canonical_root
        );
        for p in &report.removed_paths {
            println!("  - removed: {p}");
        }
        for p in &report.updated_paths {
            println!("  ~ cleaned markers: {p}");
        }
        if !report.preserved_paths.is_empty() {
            println!("  = preserved task history (pass --purge-tasks to delete):");
            for p in &report.preserved_paths {
                println!("    {p}");
            }
        }
    }
}

#[cfg(feature = "daemon")]
fn stop_registered_daemons() {
    let paths = OrbitGlobalPaths::resolve(None);
    if let Ok(raw) = fs::read(&paths.repos_file)
        && let Ok(reg) = serde_json::from_slice::<orbit_core::install::ReposRegistryV5>(&raw)
    {
        for repo in reg.repos {
            let root = PathBuf::from(&repo.root);
            if root.is_dir() {
                let _ = orbitd::stop_daemon(&root);
            }
        }
    }
}

fn run(cli: Cli) -> Result<i32, OrbitError> {
    if let Some(t) = cli.timeout
        && !(t.is_finite() && (0.0..=30.0).contains(&t))
    {
        return Err(OrbitError::invalid(format!(
            "--timeout must be a finite number of seconds in 0..=30 (got {t})"
        )));
    }
    let acp_timeout = cli.timeout.unwrap_or(12.0);
    let daemon_timeout = cli.timeout.unwrap_or(8.0);
    let lock_timeout = cli.timeout.unwrap_or(2.0);
    let Some(command) = cli.command else {
        print_bare_orbit_overview(cli.root.as_deref());
        return Ok(0);
    };
    match command {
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
        Commands::Acp { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            handle_acp_command(&root, action, acp_timeout)
        }
        Commands::Transport { action } => handle_transport_command(cli.root.as_deref(), action),
        Commands::Index { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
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
        Commands::Bind {
            task,
            role,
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
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let parsed_transport = TransportKind::parse_str(&transport)?;
            if (latest || new_session) && parsed_transport != TransportKind::Acp {
                return Err(OrbitError::invalid(
                    "--latest and --new-session require --transport acp",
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
            let (resolved_handle, resolved_pid, detected_terminal_cwd) =
                if parsed_transport == TransportKind::TmuxPane {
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
                            && let Some(meta) = orbitd::query_tmux_pane_meta_sync(
                                pane,
                                bind_transport_cfg.tmux_bin.as_deref(),
                            )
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
            let (resolved_acp_session, effective_cwd) = if latest || new_session {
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
            let record = orbit_actions::bind_seat(
                &root,
                BindRoleRequest {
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
                },
                lock_timeout,
            )?;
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
            let removed = orbit_actions::unbind_seat(
                &root,
                UnbindRoleRequest {
                    task_id: task,
                    role,
                    session_id: session,
                    force,
                },
                lock_timeout,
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
        Commands::Watch {
            task,
            role,
            exec,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            handle_watch_command(&root, &task, &role, exec, format)
        }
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
                                    "seat '{}' ({}, {}) cannot auto-wake; rebind with herdr_pane/rex_block/tmux_pane/acp/pi_rpc or expect Human Attention Cards",
                                    seat.role,
                                    seat.transport.as_str(),
                                    seat.liveness.as_str()
                                ));
                            }
                        }
                    }
                }
            }
            match format {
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
            by,
            msg,
            force,
            format,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let outcome = orbit_actions::wake_role(
                &root,
                orbit_actions::WakeRoleAction {
                    task_id: task.clone(),
                    actor: by,
                    target_role: role.clone(),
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
                } => match format {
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
                } => match format {
                    OutputFormat::Json => print_json(&json!({
                        "status": "human_gate_card",
                        "task": task,
                        "target_role": role,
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
        Commands::Daemon { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            handle_daemon_command(&root, action, daemon_timeout)?;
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
            let run_cwd = std::env::current_dir().unwrap_or_else(|_| root.clone());
            let herdr_pane = std::env::var("HERDR_PANE_ID")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let herdr_session = std::env::var("HERDR_SESSION")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("default"));
            let rex_block = std::env::var("REX_BLOCK")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let tmux_pane = std::env::var("TMUX_PANE")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let parsed_transport = match transport.as_deref() {
                Some(raw) => TransportKind::parse_str(raw)?,
                None if herdr_pane.is_some() => TransportKind::HerdrPane,
                None if rex_block.is_some() => TransportKind::RexBlock,
                None if tmux_pane.is_some() => TransportKind::TmuxPane,
                None => TransportKind::OrbitPty,
            };
            let (program, args) = cmd
                .split_first()
                .ok_or_else(|| OrbitError::invalid("orbit run requires a command after --"))?;
            let handle = if parsed_transport == TransportKind::HerdrPane {
                herdr_pane
                    .map(|p| {
                        if let Some(ref sess) = herdr_session {
                            format!("herdr://{sess}/{p}")
                        } else {
                            format!("herdr://{p}")
                        }
                    })
                    .unwrap_or_else(|| format!("cmd:{}", cmd.join(" ")))
            } else if parsed_transport == TransportKind::RexBlock {
                rex_block
                    .map(|b| {
                        if b.starts_with("rex://") {
                            b
                        } else {
                            format!("rex://{b}")
                        }
                    })
                    .unwrap_or_else(|| format!("cmd:{}", cmd.join(" ")))
            } else if parsed_transport == TransportKind::TmuxPane {
                tmux_pane.unwrap_or_else(|| format!("cmd:{}", cmd.join(" ")))
            } else {
                format!("cmd:{}", cmd.join(" "))
            };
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
                    cwd: Some(run_cwd.display().to_string()),
                    model: None,
                    thinking: None,
                    host: None,
                    pid: Some(wrapper_pid),
                    replace,
                    liveness_override: None,
                },
                lock_timeout,
            )?;

            let interactive_tty = io::stdin().is_terminal() && io::stdout().is_terminal();
            let exit_code = if parsed_transport == TransportKind::OrbitPty && !interactive_tty {
                run_pty_session(program, args, &run_cwd)?
            } else {
                let status = std::process::Command::new(program)
                    .args(args)
                    .current_dir(&run_cwd)
                    .env("ORBIT_ROOT", &root)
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
                lock_timeout,
            );
            Ok(exit_code)
        }
        Commands::Tui {
            task,
            readonly,
            popup,
            inline,
            ascii,
            theme,
        } => {
            let Some(root) = resolve_or_offer_init_for_tui(cli.root.as_deref(), readonly)? else {
                return Ok(0);
            };
            handle_tui_command(root, task, readonly, popup, inline, ascii, theme)?;
            Ok(0)
        }
        Commands::Install {
            global,
            interactive,
            yes,
            refresh,
            profile,
            harnesses,
            skills,
            global_router,
            tui_popup,
            no_local_index,
            lang,
            transport,
            bin_dir,
            dry_run,
            format,
        } => {
            if !global {
                return Err(OrbitError::invalid(
                    "pass `--global` for global install (or run `orbit init` for per-repo setup)",
                ));
            }
            let paths = OrbitGlobalPaths::resolve(bin_dir.as_deref());
            let existing_settings = load_global_settings();
            let detected_harnesses = detect_harnesses(&paths.home_dir);
            let mut chosen_harnesses = if !harnesses.is_empty() {
                normalize_harnesses(&harnesses)?
            } else if refresh
                && let Some(ref ex) = existing_settings
                && !ex.harnesses.is_empty()
            {
                ex.harnesses.clone()
            } else {
                detected_harnesses.clone()
            };
            let mut chosen_skills = if !skills.is_empty() {
                normalize_skills(&skills)?
            } else if refresh && let Some(ref ex) = existing_settings {
                migrate_saved_skills(&ex.skills)
            } else {
                skills_for_profile(&profile)
            };
            let mut chosen_global_router = if refresh && !global_router {
                existing_settings
                    .as_ref()
                    .map(|ex| ex.enable_global_router)
                    .unwrap_or(global_router)
            } else {
                global_router
            };
            let mut chosen_tui_popup = if refresh && !tui_popup {
                existing_settings
                    .as_ref()
                    .map(|ex| ex.enable_tui_popup)
                    .unwrap_or(tui_popup)
            } else {
                tui_popup
            };
            let mut chosen_local_index = if refresh && !no_local_index {
                existing_settings
                    .as_ref()
                    .map(|ex| ex.enable_local_index)
                    .unwrap_or(!no_local_index)
            } else {
                !no_local_index
            };
            #[cfg_attr(not(feature = "tui"), allow(unused_mut))]
            let mut chosen_save_acp_harnesses = false;
            #[cfg_attr(not(feature = "tui"), allow(unused_mut))]
            let mut chosen_lang = lang.or_else(|| {
                if refresh {
                    existing_settings
                        .as_ref()
                        .and_then(|ex| ex.language.clone())
                } else {
                    None
                }
            });
            #[cfg_attr(not(feature = "tui"), allow(unused_mut))]
            let mut chosen_transport = match transport {
                Some(raw) => Some(normalize_transport_setting(&raw)?),
                None if refresh => existing_settings
                    .as_ref()
                    .and_then(|ex| ex.transport.default.clone()),
                None => None,
            };
            #[cfg_attr(not(feature = "tui"), allow(unused_mut))]
            let mut effective_dry_run = dry_run;

            let auto_interactive = !yes
                && !refresh
                && harnesses.is_empty()
                && skills.is_empty()
                && chosen_transport.is_none()
                && io::stdin().is_terminal()
                && io::stdout().is_terminal();
            let used_interactive = interactive || auto_interactive;
            if used_interactive {
                let use_tty_wizard = io::stdin().is_terminal() && io::stderr().is_terminal();
                #[cfg(feature = "tui")]
                if use_tty_wizard {
                    let initial_lang = chosen_lang
                        .as_deref()
                        .map(orbit_tui::i18n::UiLang::from_code)
                        .unwrap_or_else(|| orbit_tui::i18n::UiLang::resolve(None));
                    let existing_default_transport = existing_settings
                        .as_ref()
                        .and_then(|ex| ex.transport.default.clone())
                        .unwrap_or_else(|| "auto".to_string());
                    let existing_snapshot = existing_settings.as_ref().map(|ex| {
                        orbit_tui::wizard::ExistingInstallSnapshot {
                            version: ex.orbit_version.clone(),
                            config_path: paths.settings_file.display().to_string(),
                            language: ex
                                .language
                                .as_deref()
                                .map(orbit_tui::i18n::UiLang::from_code)
                                .unwrap_or(initial_lang),
                            harnesses: ex.harnesses.clone(),
                            skills: migrate_saved_skills(&ex.skills),
                            enable_tui_popup: ex.enable_tui_popup,
                            enable_global_router: ex.enable_global_router,
                            enable_local_index: ex.enable_local_index,
                            default_transport: existing_default_transport.clone(),
                        }
                    });
                    let outcome = orbit_tui::wizard::run_guided_install_wizard(
                        &orbit_tui::wizard::GuidedInstallDefaults {
                            detected_harnesses: detected_harnesses.clone(),
                            default_harnesses: chosen_harnesses.clone(),
                            default_tui_popup: chosen_tui_popup,
                            default_local_index: chosen_local_index,
                            default_transport: chosen_transport
                                .clone()
                                .unwrap_or(existing_default_transport),
                            initial_lang,
                            ascii: false,
                            existing: existing_snapshot,
                        },
                    )?;
                    chosen_lang = Some(outcome.language.as_code().to_string());
                    chosen_harnesses = outcome.harnesses;
                    chosen_skills = outcome.skills;
                    chosen_tui_popup = outcome.enable_tui_popup;
                    chosen_global_router = outcome.enable_global_router;
                    chosen_local_index = outcome.enable_local_index;
                    chosen_save_acp_harnesses = outcome.save_acp_harnesses;
                    chosen_transport = Some(outcome.default_transport);
                    effective_dry_run = effective_dry_run || outcome.dry_run;
                } else {
                    let guided = prompt_guided_install(
                        &chosen_harnesses,
                        &chosen_skills,
                        chosen_tui_popup,
                        chosen_global_router,
                        chosen_local_index,
                    )?;
                    chosen_harnesses = guided.harnesses;
                    chosen_skills = guided.skills;
                    chosen_tui_popup = guided.enable_tui_popup;
                    chosen_global_router = guided.enable_global_router;
                    chosen_local_index = guided.enable_local_index;
                }
                #[cfg(not(feature = "tui"))]
                {
                    let _ = use_tty_wizard;
                    let guided = prompt_guided_install(
                        &chosen_harnesses,
                        &chosen_skills,
                        chosen_tui_popup,
                        chosen_global_router,
                        chosen_local_index,
                    )?;
                    chosen_harnesses = guided.harnesses;
                    chosen_skills = guided.skills;
                    chosen_tui_popup = guided.enable_tui_popup;
                    chosen_global_router = guided.enable_global_router;
                    chosen_local_index = guided.enable_local_index;
                }
            }

            let effective_format = format.unwrap_or_else(|| {
                if io::stdout().is_terminal() {
                    OutputFormat::Text
                } else {
                    OutputFormat::Json
                }
            });
            let is_zh_install = chosen_lang.as_deref() == Some("zh");
            let spinner = CliSpinner::start(
                effective_format == OutputFormat::Text,
                if is_zh_install {
                    "正在写入 Orbit 二进制、技能与配置..."
                } else {
                    "Installing Orbit binary, skills & configuration..."
                },
            );
            let binary_source = std::env::current_exe().ok();
            let report = install_global(InstallGlobalRequest {
                binary_source,
                bin_dir,
                harnesses: chosen_harnesses,
                skills: chosen_skills,
                enable_tui_popup: chosen_tui_popup,
                enable_global_router: chosen_global_router,
                enable_local_index: chosen_local_index,
                save_acp_harnesses: chosen_save_acp_harnesses,
                language: chosen_lang,
                default_transport: chosen_transport,
                orbit_version: env!("CARGO_PKG_VERSION").to_string(),
                dry_run: effective_dry_run,
            });
            spinner.clear();
            let report = report?;
            match effective_format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => print_install_text_report(&report),
            }
            Ok(0)
        }
        Commands::Init {
            harnesses,
            profile,
            vendor,
            force,
            dry_run,
            format,
        } => {
            let target_dir = match cli.root {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            let report = init_repo(InitRepoRequest {
                target_dir,
                harnesses,
                profile,
                vendor,
                force,
                dry_run,
                orbit_version: env!("CARGO_PKG_VERSION").to_string(),
            })?;
            let effective_format = format.unwrap_or_else(|| {
                if io::stdout().is_terminal() {
                    OutputFormat::Text
                } else {
                    OutputFormat::Json
                }
            });
            match effective_format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => {
                    let is_zh =
                        resolve_ui_language(Some(Path::new(&report.canonical_root))) == "zh";
                    print_init_text_report(&report, is_zh);
                }
            }
            Ok(0)
        }
        Commands::Update {
            dry_run,
            apply,
            yes,
            force,
            version,
            repo,
            source_dir,
            checksums,
            changelog,
            binary_name,
            target_version,
            bin_dir,
            format,
        } => {
            let effective_format = format.unwrap_or_else(|| {
                if io::stdout().is_terminal() {
                    OutputFormat::Text
                } else {
                    OutputFormat::Json
                }
            });
            let is_zh = resolve_ui_language(None) == "zh";
            let explicit_apply = (apply || yes) && !dry_run;
            let bin_name = binary_name.unwrap_or_else(|| {
                if cfg!(windows) {
                    "orbit.exe".to_string()
                } else {
                    "orbit".to_string()
                }
            });

            // Either use offline --source-dir or download & verify from GitHub Releases into a temp staging dir.
            let _online_guard: Option<OnlineUpdateStaging>;
            let (resolved_source_dir, resolved_checksums, resolved_changelog, resolved_target_ver) =
                if let Some(dir) = source_dir {
                    _online_guard = None;
                    let tv = target_version
                        .or(version)
                        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
                    (dir, checksums, changelog, tv)
                } else {
                    let repo_slug = repo
                        .or_else(|| std::env::var("ORBIT_RELEASE_REPO").ok())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "orbit-harness/orbit".to_string());
                    let requested = version.unwrap_or_else(|| "latest".to_string());
                    let spinner = CliSpinner::start(
                        effective_format == OutputFormat::Text,
                        if is_zh {
                            "正在检查 GitHub Releases 最新版本..."
                        } else {
                            "Checking latest Orbit release on GitHub..."
                        },
                    );
                    let resolved_tag = resolve_online_target_tag(&repo_slug, &requested);
                    spinner.clear();
                    let resolved_tag = resolved_tag?;
                    let ver = target_version
                        .unwrap_or_else(|| resolved_tag.trim_start_matches('v').to_string());

                    // Short-circuit before downloading the archive when already on the target version
                    // (applies to both interactive and --yes/--apply unless --force is specified).
                    let global_paths = OrbitGlobalPaths::resolve(bin_dir.as_deref());
                    let current_ver = load_global_settings()
                        .map(|s| s.orbit_version)
                        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
                    if !force
                        && !dry_run
                        && current_ver.trim_start_matches('v') == ver.trim_start_matches('v')
                    {
                        match effective_format {
                            OutputFormat::Text => {
                                if is_zh {
                                    println!("✓ Orbit 已是最新版本（v{ver}）");
                                } else {
                                    println!("✓ Orbit is already up to date (v{ver})");
                                }
                            }
                            OutputFormat::Json => {
                                let noop = orbit_core::install::UpdateGlobalReport {
                                    applied: false,
                                    previous_version: current_ver,
                                    target_version: ver,
                                    verified_sha256: String::new(),
                                    binary_path: global_paths
                                        .installed_binary_path()
                                        .display()
                                        .to_string(),
                                    refreshed_skills: load_global_settings()
                                        .map(|s| s.skills)
                                        .unwrap_or_default(),
                                    changelog_delta: String::new(),
                                };
                                print_json(&noop)?;
                            }
                        }
                        return Ok(0);
                    }

                    let dl_spinner = CliSpinner::start(
                        effective_format == OutputFormat::Text,
                        if is_zh {
                            "正在从 GitHub Releases 下载并校验版本..."
                        } else {
                            "Fetching and verifying Orbit release from GitHub..."
                        },
                    );
                    let staged = fetch_online_update_staging(&repo_slug, &resolved_tag, &bin_name);
                    dl_spinner.clear();
                    let staged = staged?;
                    let dir = staged.dir.clone();
                    _online_guard = Some(staged);
                    (dir, None, None, ver)
                };

            let mut do_apply = explicit_apply;
            // In online interactive mode with neither --dry-run nor --apply/--yes, preview first and prompt.
            let interactive_prompt = _online_guard.is_some()
                && !dry_run
                && !explicit_apply
                && io::stdin().is_terminal()
                && io::stdout().is_terminal()
                && effective_format == OutputFormat::Text;

            if interactive_prompt {
                let preview = update_global(UpdateGlobalRequest {
                    source_dir: resolved_source_dir.clone(),
                    checksums_path: resolved_checksums.clone(),
                    changelog_path: resolved_changelog.clone(),
                    bin_dir: bin_dir.clone(),
                    binary_name: bin_name.clone(),
                    target_version: resolved_target_ver.clone(),
                    apply: false,
                })?;
                print_update_text_report(&preview, is_zh);
                let stdin = io::stdin();
                let mut reader = io::BufReader::new(stdin.lock());
                let prompt = if is_zh {
                    "是否应用上述已校验的更新？"
                } else {
                    "Apply this verified update?"
                };
                if !prompt_yes_no(&mut reader, prompt, true)? {
                    if is_zh {
                        println!("已取消更新。");
                    } else {
                        println!("Update cancelled.");
                    }
                    return Ok(0);
                }
                do_apply = true;
            }

            let mut report = update_global(UpdateGlobalRequest {
                source_dir: resolved_source_dir,
                checksums_path: resolved_checksums,
                changelog_path: resolved_changelog,
                bin_dir: bin_dir.clone(),
                binary_name: bin_name,
                target_version: resolved_target_ver,
                apply: do_apply,
            })?;
            // Delegate post-upgrade skill & template refresh to the NEWLY installed binary so
            // newly added/renamed skills and sunset cleanups come from the target release, not
            // this older process's compile-time embedded bundle. Falls back gracefully if the
            // installed binary is a mock stub (e.g. offline tests).
            if report.applied {
                let mut refresh_cmd = std::process::Command::new(&report.binary_path);
                refresh_cmd.args(["install", "--global", "--refresh", "--format", "json"]);
                if let Some(ref custom_bin_dir) = bin_dir {
                    refresh_cmd.arg("--bin-dir").arg(custom_bin_dir);
                }
                if let Ok(out) = refresh_cmd.output()
                    && out.status.success()
                    && let Ok(parsed) = serde_json::from_slice::<Value>(&out.stdout)
                    && let Some(skills_arr) = parsed.get("skills").and_then(Value::as_array)
                {
                    let refreshed: Vec<String> = skills_arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    if !refreshed.is_empty() {
                        report.refreshed_skills = refreshed;
                    }
                }
            }
            match effective_format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => print_update_text_report(&report, is_zh),
            }
            Ok(0)
        }
        Commands::Uninstall {
            purge,
            repo,
            purge_tasks,
            dry_run,
            yes,
            bin_dir,
            format,
        } => {
            let effective_format = format.unwrap_or_else(|| {
                if io::stdout().is_terminal() {
                    OutputFormat::Text
                } else {
                    OutputFormat::Json
                }
            });
            let is_zh = resolve_ui_language(None) == "zh";

            if repo {
                let target_dir = match cli.root {
                    Some(p) => p,
                    None => std::env::current_dir()?,
                };
                let preview = uninstall_repo(UninstallRepoRequest {
                    target_dir: target_dir.clone(),
                    purge_tasks,
                    dry_run: true,
                })?;
                if !dry_run && !yes {
                    if io::stdin().is_terminal() && io::stderr().is_terminal() {
                        print_uninstall_repo_text_report(&preview, is_zh);
                        let stdin = io::stdin();
                        let mut reader = io::BufReader::new(stdin.lock());
                        let prompt = if is_zh {
                            "确认移除当前仓库的 Orbit 配置？"
                        } else {
                            "Proceed with removing Orbit scaffolding from this repository?"
                        };
                        if !prompt_yes_no(&mut reader, prompt, false)? {
                            return Err(OrbitError::invalid(if is_zh {
                                "用户已取消卸载"
                            } else {
                                "uninstall cancelled by user"
                            }));
                        }
                    } else {
                        return Err(OrbitError::invalid(
                            "non-interactive `orbit uninstall --repo` requires `--yes` (or pass `--dry-run` to preview)",
                        ));
                    }
                }
                #[cfg(feature = "daemon")]
                if !dry_run {
                    let _ = orbitd::stop_daemon(Path::new(&preview.canonical_root));
                }
                let report = if dry_run {
                    preview
                } else {
                    uninstall_repo(UninstallRepoRequest {
                        target_dir,
                        purge_tasks,
                        dry_run: false,
                    })?
                };
                match effective_format {
                    OutputFormat::Json => print_json(&report)?,
                    OutputFormat::Text => print_uninstall_repo_text_report(&report, is_zh),
                }
                return Ok(0);
            }

            // Global uninstall
            let preview = uninstall_global(UninstallGlobalRequest {
                bin_dir: bin_dir.clone(),
                purge,
                dry_run: true,
            })?;
            if !dry_run && !yes {
                if io::stdin().is_terminal() && io::stderr().is_terminal() {
                    print_uninstall_global_text_report(&preview, is_zh);
                    let stdin = io::stdin();
                    let mut reader = io::BufReader::new(stdin.lock());
                    let prompt = if is_zh {
                        "确认卸载 Orbit？"
                    } else {
                        "Proceed with uninstalling Orbit?"
                    };
                    if !prompt_yes_no(&mut reader, prompt, false)? {
                        return Err(OrbitError::invalid(if is_zh {
                            "用户已取消卸载"
                        } else {
                            "uninstall cancelled by user"
                        }));
                    }
                } else {
                    return Err(OrbitError::invalid(
                        "non-interactive `orbit uninstall` requires `--yes` (or pass `--dry-run` to preview)",
                    ));
                }
            }

            let spinner = CliSpinner::start(
                !dry_run && effective_format == OutputFormat::Text,
                if is_zh {
                    "正在停止守护进程并清理 Orbit 文件..."
                } else {
                    "Stopping daemons and removing Orbit files..."
                },
            );
            #[cfg(feature = "daemon")]
            if !dry_run {
                stop_registered_daemons();
            }
            let report = if dry_run {
                preview
            } else {
                uninstall_global(UninstallGlobalRequest {
                    bin_dir,
                    purge,
                    dry_run: false,
                })?
            };
            spinner.clear();
            match effective_format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => print_uninstall_global_text_report(&report, is_zh),
            }
            Ok(0)
        }
    }
}

struct GuidedInstallSelection {
    harnesses: Vec<String>,
    skills: Vec<String>,
    enable_tui_popup: bool,
    enable_global_router: bool,
    enable_local_index: bool,
}

fn prompt_line(reader: &mut dyn BufRead, prompt: &str) -> Result<String, OrbitError> {
    let mut err = io::stderr();
    write!(err, "{prompt}")?;
    err.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn prompt_yes_no(
    reader: &mut dyn BufRead,
    prompt: &str,
    default: bool,
) -> Result<bool, OrbitError> {
    let suffix = if default { "[Y/n]" } else { "[y/N]" };
    let raw = prompt_line(reader, &format!("{prompt} {suffix}: "))?;
    match raw.to_ascii_lowercase().as_str() {
        "" => Ok(default),
        "y" | "yes" | "1" | "true" => Ok(true),
        "n" | "no" | "0" | "false" => Ok(false),
        _ => Ok(default),
    }
}

fn prompt_guided_install(
    default_harnesses: &[String],
    default_skills: &[String],
    default_tui_popup: bool,
    default_global_router: bool,
    default_local_index: bool,
) -> Result<GuidedInstallSelection, OrbitError> {
    let stdin = io::stdin();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut err = io::stderr();
    writeln!(err, "=== Orbit Guided Global Setup ===")?;
    writeln!(
        err,
        "Supported harnesses: {}",
        SUPPORTED_HARNESSES.join(", ")
    )?;
    let h_raw = prompt_line(
        &mut reader,
        &format!("1) Harnesses [{}]: ", default_harnesses.join(",")),
    )?;
    let harnesses = if h_raw.is_empty() {
        default_harnesses.to_vec()
    } else {
        normalize_harnesses(&[h_raw])?
    };

    writeln!(err, "Available skills:")?;
    for sk in EMBEDDED_SKILLS {
        writeln!(err, "  - {:<18} [{}] {}", sk.name, sk.tier, sk.summary)?;
    }
    let s_raw = prompt_line(
        &mut reader,
        &format!("2) Skills [{}]: ", default_skills.join(",")),
    )?;
    let skills = if s_raw.is_empty() {
        default_skills.to_vec()
    } else {
        normalize_skills(&[s_raw])?
    };

    let enable_tui_popup = prompt_yes_no(
        &mut reader,
        "3) Save tmux popup shortcut snippet (`orbit tui --popup`)?",
        default_tui_popup,
    )?;
    let enable_global_router = prompt_yes_no(
        &mut reader,
        "4) Install ~28-word conditional global router (active only when ORBIT.md exists)?",
        default_global_router,
    )?;
    let enable_local_index = prompt_yes_no(
        &mut reader,
        "5) Enable disposable local SQLite search index (~/.cache/orbit/index.sqlite)?",
        default_local_index,
    )?;

    Ok(GuidedInstallSelection {
        harnesses,
        skills,
        enable_tui_popup,
        enable_global_router,
        enable_local_index,
    })
}

#[cfg(feature = "daemon")]
fn build_tokio_runtime() -> Result<tokio::runtime::Runtime, OrbitError> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))
}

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

fn resolve_harness_command(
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
fn acp_cwd_matches(session_cwd: Option<&str>, target: &std::path::Path) -> bool {
    let Some(raw) = session_cwd else {
        return true;
    };
    let p = PathBuf::from(raw);
    let canon = fs::canonicalize(&p).unwrap_or(p);
    let target_canon = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    canon == target_canon
}

fn canonical_path_string(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn resolve_bind_cwd(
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

fn resolve_bind_acp_session(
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
            let effective_cwd = chosen
                .cwd
                .clone()
                .unwrap_or_else(|| cwd.display().to_string());
            return Ok((Some(chosen.session_id.clone()), Some(effective_cwd)));
        }
        if new_session {
            let id = rt.block_on(orbitd::create_acp_session(&argv, cwd, timeout_secs))?;
            return Ok((Some(id), Some(cwd.display().to_string())));
        }
        Ok((None, Some(cwd.display().to_string())))
    }
    #[cfg(not(feature = "daemon"))]
    {
        let _ = (argv, cwd, spec, latest, new_session, timeout_secs);
        Err(OrbitError::invalid(
            "orbit-cli was compiled without the `daemon` feature; rebuild with `--features daemon`",
        ))
    }
}

#[cfg(feature = "daemon")]
fn handle_daemon_command(
    root: &std::path::Path,
    action: DaemonCommands,
    timeout: f64,
) -> Result<(), OrbitError> {
    match action {
        DaemonCommands::Tick { format } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))?;
            let cfg = orbitd::LaneConfig::new(root).with_timeout_secs(timeout);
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
            background,
            foreground,
            format,
        } => {
            if background && max_ticks.is_some() {
                return Err(OrbitError::invalid(
                    "--background cannot be combined with --max-ticks",
                ));
            }
            let run_background = background
                || (!foreground && max_ticks.is_none() && std::io::stdout().is_terminal());
            if run_background {
                let st = orbitd::daemon_status(root)?;
                if st.running {
                    let pid = st.pid_info.as_ref().map(|p| p.pid);
                    match format {
                        OutputFormat::Json => print_json(&json!({
                            "started": false,
                            "already_running": true,
                            "background": true,
                            "pid": pid,
                            "root": root.display().to_string(),
                        }))?,
                        OutputFormat::Text => {
                            println!(
                                "orbitd already running (pid={}, root={})",
                                pid.map(|p| p.to_string())
                                    .unwrap_or_else(|| "?".to_string()),
                                root.display()
                            );
                        }
                    }
                    return Ok(());
                }
                let daemon_dir = root.join(".orbit").join("daemon");
                fs::create_dir_all(&daemon_dir)?;
                let log_path = daemon_dir.join("daemon.log");
                let log_out = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&log_path)?;
                let log_err = log_out.try_clone()?;
                let exe = std::env::current_exe()?;
                let mut cmd = std::process::Command::new(exe);
                cmd.arg("--root")
                    .arg(root)
                    .arg("--timeout")
                    .arg(timeout.to_string())
                    .arg("daemon")
                    .arg("start")
                    .arg("--foreground")
                    .arg("--poll-ms")
                    .arg(poll_ms.to_string())
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::from(log_out))
                    .stderr(std::process::Stdio::from(log_err));
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    // 1. Clear HANDLE_FLAG_INHERIT on our own stdin/stdout/stderr pipe handles
                    //    before `CreateProcessW(..., bInheritHandles=TRUE)` so callers piping our
                    //    output (PowerShell `| Out-String`, `orbit tui` `Command::output()`) get
                    //    immediate EOF instead of hanging on handles leaked into `orbitd`.
                    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
                    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
                    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
                    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
                    #[link(name = "kernel32")]
                    unsafe extern "system" {
                        fn GetStdHandle(n_std_handle: u32) -> *mut std::ffi::c_void;
                        fn SetHandleInformation(
                            h_object: *mut std::ffi::c_void,
                            dw_mask: u32,
                            dw_flags: u32,
                        ) -> i32;
                    }
                    for std_id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                        // SAFETY: Clearing HANDLE_FLAG_INHERIT on our own standard handles does
                        // not close them and stops the detached daemon child from keeping pipes open.
                        let h = unsafe { GetStdHandle(std_id) };
                        if !h.is_null() && h as isize != -1 {
                            unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) };
                        }
                    }
                    // 2. CREATE_NO_WINDOW (0x0800_0000) | CREATE_NEW_PROCESS_GROUP (0x0000_0200)
                    //    detaches `orbitd` from the parent console so closing PowerShell or Ctrl-C won't kill it.
                    cmd.creation_flags(0x0800_0000 | 0x0000_0200);
                }
                let mut child = cmd.spawn()?;
                let child_pid = child.id();
                // Wait briefly until PID file is written and observed live, failing fast if
                // the background daemon child exits immediately.
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
                let mut observed_live = false;
                while std::time::Instant::now() < deadline {
                    if let Some(status) = child.try_wait()? {
                        return Err(OrbitError::invalid(format!(
                            "orbitd background process (pid={child_pid}) exited immediately with {status}; inspect {}",
                            log_path.display()
                        )));
                    }
                    if let Ok(cur) = orbitd::daemon_status(root)
                        && cur.running
                    {
                        observed_live = true;
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                match format {
                    OutputFormat::Json => print_json(&json!({
                        "started": true,
                        "already_running": false,
                        "background": true,
                        "pid": child_pid,
                        "live": observed_live,
                        "log_path": log_path.display().to_string(),
                        "root": root.display().to_string(),
                    }))?,
                    OutputFormat::Text => {
                        println!(
                            "orbitd started in background (pid={}, live={}, log={})",
                            child_pid,
                            observed_live,
                            log_path.display()
                        );
                    }
                }
                return Ok(());
            }

            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))?;
            let reports = rt.block_on(orbitd::run_daemon_loop(orbitd::DaemonLoopOptions {
                root: root.to_path_buf(),
                poll_ms,
                max_ticks,
                timeout_secs: timeout,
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
            let st = orbitd::daemon_status(root)?;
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
                    if !st.deferred_wakes.is_empty() {
                        let now_ms = orbitd::EffectRecord::now_epoch_ms();
                        for dw in &st.deferred_wakes {
                            let retry_txt = dw
                                .next_retry_at_ms
                                .map(|at| {
                                    let rem_ms = at.saturating_sub(now_ms);
                                    if rem_ms == 0 {
                                        "retry soon".to_string()
                                    } else {
                                        let secs = rem_ms.div_ceil(1000);
                                        format!("retry in {secs}s")
                                    }
                                })
                                .unwrap_or_else(|| "retry pending".to_string());
                            println!(
                                "  deferred: {}/{} [{}] ({}, {retry_txt})",
                                dw.task_id, dw.target_role, dw.transport, dw.reason
                            );
                        }
                    }
                }
            }
        }
        DaemonCommands::Stop { format } => {
            let res = orbitd::stop_daemon(root)?;
            match format {
                OutputFormat::Json => print_json(&res)?,
                OutputFormat::Text => {
                    let stopped = res
                        .get("stopped")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let pid = res.get("pid").and_then(|v| v.as_u64());
                    let reason = res.get("reason").and_then(|v| v.as_str());
                    if stopped {
                        println!(
                            "orbitd stopped (pid={})",
                            pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into())
                        );
                    } else if let Some(r) = reason {
                        println!("orbitd not running ({r})");
                    } else {
                        println!("orbitd stop failed");
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(not(feature = "daemon"))]
fn handle_daemon_command(
    _root: &std::path::Path,
    _action: DaemonCommands,
    _timeout: f64,
) -> Result<(), OrbitError> {
    Err(OrbitError::invalid(
        "orbit-cli was compiled without the `daemon` feature; rebuild with `--features daemon`",
    ))
}

#[cfg(feature = "daemon")]
fn run_pty_session(
    program: &str,
    args: &[String],
    root: &std::path::Path,
) -> Result<i32, OrbitError> {
    let mut pty = orbitd::PtySession::spawn(program, args, root)?;
    let code = pty.wait_exit()?;
    let out = pty.transcript();
    if !out.is_empty() {
        print!("{out}");
    }
    Ok(code)
}

#[cfg(not(feature = "daemon"))]
fn run_pty_session(
    _program: &str,
    _args: &[String],
    _root: &std::path::Path,
) -> Result<i32, OrbitError> {
    Err(OrbitError::invalid(
        "orbit_pty requires the `daemon` feature; rebuild with `--features daemon` or use another transport",
    ))
}

/// Resolve an Orbit workspace root for `orbit tui`, offering to run `orbit init`
/// when invoked interactively (`!readonly`, TTY stdin/stdout) in an uninitialized directory
/// (either a plain non-Git folder or a Git repo without `ORBIT.md` / `.orbit/`).
fn resolve_or_offer_init_for_tui(
    cli_root: Option<&Path>,
    readonly: bool,
) -> Result<Option<PathBuf>, OrbitError> {
    let is_initialized = |dir: &Path| dir.join("ORBIT.md").exists() || dir.join(".orbit").is_dir();
    let interactive = !readonly && io::stdin().is_terminal() && io::stdout().is_terminal();

    let candidate = match resolve_root(cli_root, None) {
        Ok(root) if is_initialized(&root) => return Ok(Some(root)),
        Ok(uninit_git_root) => {
            if !interactive {
                return Ok(Some(uninit_git_root));
            }
            uninit_git_root
        }
        Err(err) => {
            if !interactive {
                return Err(err);
            }
            match cli_root {
                Some(p) => p.to_path_buf(),
                None => std::env::current_dir()?,
            }
        }
    };

    let is_zh = resolve_ui_language(None) == "zh";
    if is_zh {
        eprintln!("当前目录尚未初始化 Orbit 工作区：{}", candidate.display());
        eprint!("是否立即运行 `orbit init` 并打开 TUI？[Y/n] ");
    } else {
        eprintln!("No Orbit workspace found in {}.", candidate.display());
        eprint!("Initialize Orbit here (`orbit init`) and open TUI? [Y/n] ");
    }
    let _ = io::stderr().flush();
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    let trimmed = answer.trim().to_ascii_lowercase();
    if trimmed.is_empty() || matches!(trimmed.as_str(), "y" | "yes") {
        let report = init_repo(InitRepoRequest {
            target_dir: candidate,
            harnesses: Vec::new(),
            profile: "core".to_string(),
            vendor: false,
            force: false,
            dry_run: false,
            orbit_version: env!("CARGO_PKG_VERSION").to_string(),
        })?;
        print_init_text_report(&report, is_zh);
        Ok(Some(PathBuf::from(report.canonical_root)))
    } else {
        if is_zh {
            eprintln!("已取消。准备好后可运行 `orbit init`。");
        } else {
            eprintln!("Cancelled. Run `orbit init` when ready.");
        }
        Ok(None)
    }
}

#[cfg(feature = "tui")]
fn handle_tui_command(
    root: PathBuf,
    task: Option<String>,
    readonly: bool,
    popup: bool,
    inline: bool,
    ascii: bool,
    theme: Option<String>,
) -> Result<(), OrbitError> {
    orbit_tui::run(orbit_tui::TuiOptions {
        root,
        task,
        readonly,
        popup,
        inline,
        ascii,
        theme,
    })
}

#[cfg(not(feature = "tui"))]
fn handle_tui_command(
    _root: PathBuf,
    _task: Option<String>,
    _readonly: bool,
    _popup: bool,
    _inline: bool,
    _ascii: bool,
    _theme: Option<String>,
) -> Result<(), OrbitError> {
    Err(OrbitError::invalid(
        "orbit-cli was compiled without the `tui` feature; rebuild with `--features tui`",
    ))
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

fn handle_watch_command(
    root: &Path,
    task: &str,
    role: &str,
    exec: bool,
    format: OutputFormat,
) -> Result<i32, OrbitError> {
    let role_norm = role.trim().to_ascii_lowercase();
    let seats = list_sessions(root, Some(task))?;
    let seat = seats
        .into_iter()
        .find(|s| s.role == role_norm)
        .ok_or_else(|| {
            OrbitError::invalid(format!(
                "role '{role_norm}' is not bound on task '{task}'; run `orbit seats --task {task}`"
            ))
        })?;

    #[cfg(feature = "daemon")]
    {
        let eff_transport = resolve_effective_transport_settings(Some(root));
        let cfg = orbitd::TransportConfig::from_effective(&eff_transport);
        let target = orbitd::resolve_watch_target(&seat, &cfg);
        let seat_model = orbitd::seat_model_for(seat.transport);

        if exec {
            match target {
                orbitd::WatchTarget::ExternalCommand { cmd, args, .. } => {
                    let status = std::process::Command::new(&cmd).args(&args).status()?;
                    return Ok(status.code().unwrap_or(1));
                }
                orbitd::WatchTarget::NativeProtocolEndpoint {
                    endpoint, term_id, ..
                } => {
                    return Err(OrbitError::invalid(format!(
                        "native protocol attach ({endpoint} / {term_id}) is not yet wired to --exec"
                    )));
                }
                orbitd::WatchTarget::NotSupported { reason } => {
                    return Err(OrbitError::invalid(reason));
                }
            }
        }

        match format {
            OutputFormat::Json => {
                print_json(&json!({
                    "task_id": seat.task_id,
                    "role": seat.role,
                    "session_id": seat.session_id,
                    "harness": seat.harness,
                    "transport": seat.transport.as_str(),
                    "seat_model": seat_model,
                    "seat_model_label": seat_model.display_label(),
                    "liveness": seat.liveness.as_str(),
                    "handle": seat.handle,
                    "watch_target": target,
                }))?;
            }
            OutputFormat::Text => {
                println!(
                    "Seat: {} {}={} [{}] ({} / {})",
                    seat.task_id,
                    seat.role,
                    seat.session_id,
                    seat.liveness.as_str(),
                    seat.transport.as_str(),
                    seat_model.display_label()
                );
                match target {
                    orbitd::WatchTarget::ExternalCommand { cmd, args, label } => {
                        let shell_quote = |tok: &str| -> String {
                            if tok.is_empty()
                                || tok.bytes().any(|b| {
                                    b.is_ascii_whitespace()
                                        || matches!(
                                            b,
                                            b'\''
                                                | b'"'
                                                | b'\\'
                                                | b'$'
                                                | b'`'
                                                | b';'
                                                | b'&'
                                                | b'|'
                                                | b'<'
                                                | b'>'
                                                | b'('
                                                | b')'
                                                | b'*'
                                                | b'?'
                                                | b'['
                                                | b']'
                                                | b'#'
                                                | b'~'
                                        )
                                })
                            {
                                format!("'{}'", tok.replace('\'', "'\\''"))
                            } else {
                                tok.to_string()
                            }
                        };
                        let full = std::iter::once(cmd)
                            .chain(args)
                            .map(|t| shell_quote(&t))
                            .collect::<Vec<_>>()
                            .join(" ");
                        println!("Watch: {label}");
                        println!("Command: {full}");
                    }
                    orbitd::WatchTarget::NativeProtocolEndpoint {
                        endpoint,
                        term_id,
                        role,
                    } => {
                        println!(
                            "Watch: native orbit-protocol ({endpoint}, term_id={term_id}, role={role:?})"
                        );
                    }
                    orbitd::WatchTarget::NotSupported { reason } => {
                        println!("Watch: not supported — {reason}");
                    }
                }
            }
        }
        Ok(0)
    }
    #[cfg(not(feature = "daemon"))]
    {
        let _ = (exec, format, seat);
        Err(OrbitError::invalid(
            "orbit watch requires the `daemon` feature enabled at compile time",
        ))
    }
}

fn handle_transport_command(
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
