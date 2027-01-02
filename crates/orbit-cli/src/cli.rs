//! Clap CLI schema for `orbit` (byte-identical `--help` output after splitting).

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(
    name = "orbit",
    version,
    about = "Orbit — lightweight local-first multi-agent shared-board CLI",
    after_help = "Workflow quick-index:\n  Getting started:   install, init, tui\n  Everyday workflow: init-task, bind, status, handoff, notify, decide, set-state, mode\n  Automation:        daemon, seats, role, seat, wake, watch, transport, acp\n  Inspection:        doctor, ready, search, worktree, slice, card\n  Maintenance:       update, uninstall, migrate, guide\n\nTip: Commands print readable text on a terminal and JSON when piped.\n     Pass `--format json` anytime for guaranteed machine-readable output."
)]
pub(crate) struct Cli {
    /// Canonical coordination root (defaults to ORBIT_TARGET_ROOT, ancestor ORBIT.md/.orbit, or Git common dir)
    #[arg(long, global = true)]
    pub(crate) root: Option<PathBuf>,

    /// Lock or probe timeout in seconds (defaults to 2s for locks, 25s for ACP probes)
    #[arg(long, global = true)]
    pub(crate) timeout: Option<f64>,

    #[command(subcommand)]
    pub(crate) command: Option<Commands>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum OutputFormat {
    Json,
    Text,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    /// Receive native agent lifecycle events
    Hook {
        #[command(subcommand)]
        action: HookCommands,
    },
    /// Read-only global or single-task status (auto-detects v5 JsonlDir or v4 Markdown)
    #[command(display_order = 6)]
    Status {
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
    #[command(display_order = 30)]
    Guide {
        /// Topic name (omit to list available topics)
        topic: Option<String>,
    },
    /// Create a new v5 task (prompts interactively when --task / --goal are omitted on a TTY)
    #[command(display_order = 4)]
    InitTask {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        goal: Option<String>,
        #[arg(long)]
        by: Option<String>,
        #[arg(long)]
        mode: Option<String>,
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
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Record an atomic handoff (native v5 JsonlDir or v4 CoordBridge)
    #[command(display_order = 7)]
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
        /// Optional v5 inbox target role (any registered role slug or `human`)
        #[arg(long)]
        inbox_role: Option<String>,
        /// Evaluate always-on wake policy and enqueue inbox wake for bound target role (never spawns; auto-evaluated in always-on mode on ready/review cross-role handoffs unless `--no-wake` is set)
        #[arg(long, conflicts_with = "no_wake")]
        wake: bool,
        /// Suppress automatic always-on wake evaluation for this handoff
        #[arg(long = "no-wake", conflicts_with = "wake")]
        no_wake: bool,
        /// Explicit target role/seat for wake (`<role>` or `<role>:<slot>`; inferred from `--next` if omitted)
        #[arg(long, alias = "to")]
        next_role: Option<String>,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Record an atomic decision (native v5 JsonlDir or v4 CoordBridge)
    #[command(display_order = 8)]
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
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Transition workflow state on a v5 task
    #[command(display_order = 9)]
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
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Acquire a resource claim on a v5 repo
    #[command(display_order = 24)]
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
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Release an active resource claim (native v5 JsonlDir or v4 CoordBridge)
    #[command(display_order = 25)]
    Release {
        #[arg(long)]
        task: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        claim: String,
        #[arg(long)]
        force: bool,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Lossless paused-writer & backup-gated v4 -> v5 migration
    #[command(display_order = 29)]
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
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// List zero-blocker ready tasks or slices (respects `blocks` DAG edges)
    #[command(display_order = 19)]
    Ready {
        /// Optional task ID to list ready slices within that task
        #[arg(long)]
        task: Option<String>,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Manage parallel slices (`(slice_id, attempt_id)` authority & DAG)
    #[command(display_order = 22)]
    Slice {
        #[command(subcommand)]
        action: SliceCommands,
    },
    /// Manage 4-primitive HITL Decision Cards (`select`, `confirm`, `input`, `editor`)
    #[command(display_order = 23)]
    Card {
        #[command(subcommand)]
        action: CardCommands,
    },
    /// Run a bounded command capturing `runs/<run_id>/{output.log,run.json}`
    #[command(display_order = 26)]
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
    #[command(display_order = 21)]
    Worktree {
        #[command(subcommand)]
        action: WorktreeCommands,
    },
    /// Strictly read-only workspace health check (schema, torn JSONL, links, stale claims)
    #[command(display_order = 18)]
    Doctor {
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Inspect ACP (Agent Client Protocol v1) harnesses, probe adapters, and list sessions
    #[command(display_order = 17)]
    Acp {
        #[command(subcommand)]
        action: AcpCommands,
    },
    /// Inspect, diagnose, and configure wake transport backends (native_termd, herdr, rex, tmux, acp)
    #[command(display_order = 16)]
    Transport {
        #[command(subcommand)]
        action: TransportCommands,
    },
    /// Deprecated transitional commands (SQLite cache removed; `orbit search` scans `.orbit/` directly)
    #[command(display_order = 31)]
    Index {
        #[command(subcommand)]
        action: IndexCommands,
    },
    /// Search tasks, slices, and events by scanning `.orbit/` directly
    #[command(display_order = 20)]
    Search {
        query: String,
        #[arg(long, default_value_t = 25)]
        limit: usize,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Bind a session to a v5 task role (launches interactive seat picker when flags are omitted on a TTY)
    #[command(display_order = 5)]
    Bind {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        role: Option<String>,
        /// Optional multi-seat slot name (`<role>:<slot>`); omit for the default slot
        #[arg(long)]
        slot: Option<String>,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        harness: Option<String>,
        #[arg(long)]
        transport: Option<String>,
        #[arg(long)]
        handle: Option<String>,
        /// Bound ACP v1 `sessionId` for `session/load` or `session/resume` wake (never auto-spawns)
        #[arg(long, conflicts_with_all = ["latest", "new_session"])]
        acp_session: Option<String>,
        /// ACP only: probe `session/list` for task workspace cwd and bind most recent session
        #[arg(long, conflicts_with_all = ["acp_session", "new_session"])]
        latest: bool,
        /// Create a fresh session (`acp`: `initialize` + `session/new`; `native_termd`: spawn interactive harness in `termd`) and bind it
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
        /// Immediately send an `orbit notify` ping to a live `planner` seat after binding
        #[arg(long)]
        notify: bool,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Unbind a role seat from a v5 task (or safely retire it with `--retire`/`--next`/`--release-claims`)
    #[command(display_order = 13)]
    Unbind {
        #[arg(long)]
        task: String,
        #[arg(long, conflicts_with = "seat")]
        role: Option<String>,
        /// Optional multi-seat slot name (used with `--role`)
        #[arg(long)]
        slot: Option<String>,
        /// Explicit `<role>:<slot>` seat key (alternative to `--role`)
        #[arg(long, conflicts_with = "role")]
        seat: Option<String>,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        force: bool,
        /// New `Next` target to apply atomically when retiring a seat that owns `Next`
        #[arg(long)]
        next: Option<String>,
        /// Release active claims held by the retiring seat
        #[arg(long = "release-claims")]
        release_claims: bool,
        /// Safely retire the seat (stale-Next/claim guards, cancel queued wakes, emit `retired`)
        #[arg(long)]
        retire: bool,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Send a non-owning coalesced notify ping to a bound `<role>` or `<role>:<slot>` seat
    #[command(display_order = 14)]
    Notify {
        #[arg(long)]
        task: String,
        /// Target `<role>` or `<role>:<slot>` seat key
        #[arg(long = "to")]
        target: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        msg: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        op_id: Option<String>,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Manage pluggable 4-layer `ROLE.md` definitions (built-in < global < repo < task)
    #[command(display_order = 14)]
    Role {
        #[command(subcommand)]
        action: RoleCommands,
    },
    /// Safe seat retirement entrypoint (`orbit seat retire`)
    #[command(display_order = 14)]
    Seat {
        #[command(subcommand)]
        action: SeatCommands,
    },
    /// List bound role seats with freshly evaluated 3-valued liveness
    #[command(display_order = 12)]
    Seats {
        #[arg(long)]
        task: Option<String>,
        /// Filter to seats matching the current terminal pane ($HERDR_PANE_ID, $REX_BLOCK, $TMUX_PANE)
        #[arg(long)]
        current: bool,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Inspect or attach to a bound role seat's live session (typed WatchTarget)
    #[command(display_order = 15)]
    Watch {
        #[arg(long)]
        task: String,
        #[arg(long, required_unless_present = "seat", conflicts_with = "seat")]
        role: Option<String>,
        /// Explicit `<role>:<slot>` seat key (alternative to `--role`)
        #[arg(long, conflicts_with = "role")]
        seat: Option<String>,
        /// Execute the resolved external attach/focus command directly
        #[arg(long)]
        exec: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Configure task execution mode (`auto-wake` vs `manual`) and loop breakers
    #[command(display_order = 10)]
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
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Deprecated compatibility command (`trust.json` has been sunset; `always-on` works directly)
    #[command(hide = true)]
    Trust {
        #[command(subcommand)]
        action: TrustCommands,
    },
    /// Explicitly enqueue a wake for a bound role (supports `--force` to bypass soft draft/busy deferrals while preserving policy & seat liveness checks)
    #[command(display_order = 14)]
    Wake {
        #[arg(long)]
        task: String,
        #[arg(long, required_unless_present = "seat", conflicts_with = "seat")]
        role: Option<String>,
        /// Explicit `<role>:<slot>` seat key (alternative to `--role`)
        #[arg(long, conflicts_with = "role")]
        seat: Option<String>,
        #[arg(long, default_value = "solo/orbit-cli")]
        by: String,
        #[arg(long, default_value = "Explicit wake requested via orbit wake")]
        msg: String,
        /// Skip soft readiness deferrals (`draft`, `busy`, `modal`, `scroll`, `streaming`); still enforces policy, seat liveness, bare-shell, password prompt, and tmux copy-mode safety
        #[arg(long)]
        force: bool,
        /// Output format (defaults to readable text on a TTY, json when piped)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Optional auto-wake daemon (`orbitd`: isolated per-role EffectWorker lanes)
    #[command(display_order = 11)]
    Daemon {
        #[command(subcommand)]
        action: DaemonCommands,
    },
    /// Native headless terminal server (`orbit-termd`: PTY/VT runtime for interactive agent seats)
    #[command(display_order = 12)]
    Termd {
        #[command(subcommand)]
        action: TermdCommands,
    },
    /// Inspect or generate Orbit configuration templates (`settings.example.jsonc`)
    #[command(display_order = 13)]
    Config {
        #[command(subcommand)]
        action: ConfigCommands,
    },
    /// Run a wrapped persistent session (binds seat in `.orbit/sessions.json`, runs child, auto-unbinds on exit)
    #[command(display_order = 27)]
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
    #[command(display_order = 3)]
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
        /// Color theme (`obsidian` | `slate` | `light` | `terminal`; overrides `ORBIT_THEME` and settings)
        #[arg(long)]
        theme: Option<String>,
    },
    /// Install Orbit globally (`~/.local/bin/orbit`, `~/.config/orbit/`, harnesses & opt-in skills)
    #[command(display_order = 1)]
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
        /// Skip installing non-destructive agent hook/extension adapters into harness configs
        #[arg(long)]
        no_hooks: bool,
        /// Deprecated transitional flag (SQLite search index was removed; prints a warning)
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
    #[command(display_order = 2)]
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
    #[command(display_order = 28)]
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
        /// Include pre-release builds (e.g. v0.3.7-rc.4). Ignored for an explicit version tag.
        #[arg(long)]
        pre: bool,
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
    #[command(display_order = 29)]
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
pub(crate) struct SliceUpsertArgs {
    #[arg(long)]
    pub(crate) task: String,
    #[arg(long)]
    pub(crate) slice: String,
    #[arg(long)]
    pub(crate) by: String,
    #[arg(long)]
    pub(crate) title: Option<String>,
    #[arg(long)]
    pub(crate) owner: Option<String>,
    /// Module/path write scope owned by this slice (e.g. `crates/orbit-core/**`)
    #[arg(long = "write-scope")]
    pub(crate) write_scope: Option<String>,
    #[arg(long)]
    pub(crate) expected_attempt: Option<u64>,
    #[arg(long)]
    pub(crate) bump_attempt: bool,
    #[arg(long)]
    pub(crate) state: Option<String>,
    #[arg(long)]
    pub(crate) outcome: Option<String>,
    /// Dependency edge `<slice_id>` or `<slice_id>:<blocks|discovered-from|parent-child>`
    #[arg(long = "depends-on")]
    pub(crate) depends_on: Vec<String>,
    #[arg(long)]
    pub(crate) msg: Option<String>,
    #[arg(long)]
    pub(crate) op_id: Option<String>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum SliceCommands {
    /// Create or update a slice with optional `(slice_id, attempt_id)` fencing
    Upsert(Box<SliceUpsertArgs>),
    /// List slices on a v5 task
    List {
        #[arg(long)]
        task: String,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// List zero-blocker ready slices on a v5 task
    Ready {
        #[arg(long)]
        task: String,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum CardCommands {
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
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
pub(crate) enum WorktreeCommands {
    /// List linked Git worktrees
    List {
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
pub(crate) enum IndexCommands {
    /// Deprecated: report that the SQLite cache was removed and search is direct-scan
    Rebuild,
    /// Deprecated alias for `orbit search` (direct scan)
    Search {
        query: String,
        #[arg(long, default_value_t = 25)]
        limit: usize,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Deprecated: report that the SQLite cache was removed and search is direct-scan
    Status {
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum TrustCommands {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum RoleListFormat {
    Json,
    Text,
    Compact,
}

#[derive(Debug, Subcommand)]
pub(crate) enum SeatCommands {
    /// Safely retire a bound seat (refuses stale `Next` / active claims unless overridden; cancels queued wakes)
    Retire {
        #[arg(long)]
        task: String,
        #[arg(long)]
        seat: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        next: Option<String>,
        #[arg(long = "release-claims")]
        release_claims: bool,
        #[arg(long)]
        force: bool,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum RoleCommands {
    /// List roles from the 4-layer registry
    List {
        #[arg(long)]
        task: Option<String>,
        /// Include retired roles
        #[arg(long)]
        all: bool,
        #[arg(long, value_enum)]
        format: Option<RoleListFormat>,
    },
    /// Show a single role definition
    Show {
        id: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Register or update a role `ROLE.md` in the chosen writable scope (default repo)
    Register {
        id: String,
        #[arg(long = "desc", alias = "description")]
        desc: String,
        #[arg(long, conflicts_with = "brief_file")]
        brief: Option<String>,
        #[arg(long = "brief-file", conflicts_with = "brief")]
        brief_file: Option<String>,
        #[arg(long, default_value = "repo")]
        scope: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Soft-retire a role (`status: retired`) in the chosen writable scope
    Retire {
        id: String,
        #[arg(long, default_value = "repo")]
        scope: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Restore a retired role (`status: active`) in the chosen writable scope
    Restore {
        id: String,
        #[arg(long, default_value = "repo")]
        scope: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum DaemonCommands {
    /// Run a single deterministic orbitd wake & recovery cycle
    Tick {
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Inspect orbitd PID liveness, effect journal counts, and pending role inboxes (read-only)
    Status {
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Stop a locally running orbitd daemon process cleanly
    Stop {
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum TransportCommands {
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
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum AcpCommands {
    /// List all configured ACP harnesses from the merged catalog (embedded + overrides)
    List {
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Live-probe configured (or --all / --harness) ACP adapters via JSON-RPC `initialize` (zero LLM spend)
    Doctor {
        #[arg(long)]
        harness: Option<String>,
        /// Ignore configured `acp_harnesses` and probe every locally installed ACP binary on PATH
        #[arg(long)]
        all: bool,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// List discoverable ACP sessions via `initialize` + `session/list`
    #[command(visible_alias = "session")]
    Sessions {
        #[arg(long)]
        harness: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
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
pub(crate) struct AcpListEntry {
    pub(crate) id: String,
    pub(crate) harness: String,
    pub(crate) name: String,
    pub(crate) tier: u8,
    pub(crate) kind: String,
    pub(crate) official: bool,
    pub(crate) configured: bool,
    pub(crate) protocol_version: u32,
    pub(crate) bin: Option<String>,
    pub(crate) args: Vec<String>,
    pub(crate) npx_package: Option<String>,
    pub(crate) npx_args: Vec<String>,
    pub(crate) aliases: Vec<String>,
    pub(crate) argv: Vec<String>,
    pub(crate) resolved_command: Vec<String>,
    pub(crate) command: Vec<String>,
    pub(crate) source: String,
    pub(crate) available: bool,
    pub(crate) binary_available: bool,
    pub(crate) bin_available: bool,
    pub(crate) npx_available: bool,
    pub(crate) npx_fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

impl Cli {
    pub(crate) fn acp_timeout(&self) -> f64 {
        self.timeout.unwrap_or(25.0)
    }

    pub(crate) fn daemon_timeout(&self) -> f64 {
        self.timeout.unwrap_or(8.0)
    }

    pub(crate) fn lock_timeout(&self) -> f64 {
        self.timeout.unwrap_or(2.0)
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum TermdCommands {
    /// Serve the native `orbit-termd` PTY/VT server on the configured Unix socket or Named Pipe
    Serve {
        /// Override Unix socket path or Windows Named Pipe (`ORBIT_TERMD_SOCKET` / default if omitted)
        #[arg(long)]
        socket: Option<String>,
        /// Optional idle self-exit timeout in seconds when zero sessions and zero clients remain
        #[arg(long)]
        idle_exit_secs: Option<u64>,
    },
    /// Probe whether `orbit-termd` is reachable and report active session counts
    Status {
        #[arg(long)]
        socket: Option<String>,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// List live and recently exited sessions managed by `orbit-termd`
    Ls {
        #[arg(long)]
        socket: Option<String>,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
    /// Explicitly stop the running `orbit-termd` server (terminates its hosted PTY sessions)
    Stop {
        #[arg(long)]
        socket: Option<String>,
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum ConfigCommands {
    /// Print or write the richly commented global configuration template (JSONC)
    Template {
        /// Write template to `~/.config/orbit/share/settings.example.jsonc` (or `--path`) instead of only printing
        #[arg(long)]
        write: bool,
        /// Optional custom output path when `--write` is set (never overwrites `settings.json` unless `--force`)
        #[arg(long)]
        path: Option<PathBuf>,
        /// Allow overwriting an existing file at `--path` (e.g. initializing `settings.json`)
        #[arg(long)]
        force: bool,
        /// Output format (`text` prints raw JSONC template; `json` wraps `{ ok, path, written, template }`)
        #[arg(long, value_enum)]
        format: Option<OutputFormat>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum HookCommands {
    /// Update a bound seat from flags or a piped native JSON event
    Report(HookReport),
    /// Print verified bound-seat context for the current process (read-only)
    Context(HookContext),
}

#[derive(Debug, clap::Args)]
pub(crate) struct HookContext {
    #[arg(long,value_parser=["agy","antigravity","pi","codex","claude-code","opencode"])]
    pub harness: String,
    #[arg(long)]
    pub pid: Option<u32>,
    #[arg(long)]
    pub agent_session_id: Option<String>,
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    #[arg(long)]
    pub handle: Option<String>,
    #[arg(long)]
    pub generation: Option<u64>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct HookReport {
    #[arg(long,value_parser=["agy","antigravity","pi","codex","claude-code","opencode"])]
    pub harness: String,
    #[arg(long)]
    pub event: Option<String>,
    #[arg(long,value_parser=["working","blocked","idle","exited"])]
    pub state: Option<String>,
    #[arg(long)]
    pub last_event: Option<String>,
    #[arg(long)]
    pub detail: Option<String>,
    #[arg(long)]
    pub pid: Option<u32>,
    #[arg(long)]
    pub agent_session_id: Option<String>,
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    #[arg(long)]
    pub handle: Option<String>,
    #[arg(long)]
    pub generation: Option<u64>,
    #[arg(long)]
    pub no_stdin: bool,
}
