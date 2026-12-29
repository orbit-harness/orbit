# Changelog

All notable changes to Orbit are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases adhere to Semantic Versioning. `orbit update` reads this file to display only the entries between your installed version and the target release.

## [0.3.7-rc.1] - 2026-12-29

Pre-release candidate for Windows Server 2022 / PowerShell 5.1 & first-run `orbit tui` verification (Issue #36 Part 1):

### Added
- **Windows `orbitd` Liveness, Graceful Stop & Console Detach (`orbit-core`, `orbitd`, `orbit-cli`):**
  - Implemented `#[cfg(windows)]` `evaluate_pid_liveness()` via zero-dependency `kernel32` FFI (`OpenProcess` + `GetExitCodeProcess == STILL_ACTIVE` + `CloseHandle`) and added `COMPUTERNAME` support in `local_hostname()`.
  - Implemented two-stage Windows `stop_daemon()` (graceful `.orbit/daemon/stop.<pid>` sentinel with bounded `TerminateProcess` fallback), added `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` detachment, and cleared `HANDLE_FLAG_INHERIT` on parent stdio pipes before spawning `orbitd` so piped callers (`| Out-String`, `orbit tui`) never hang waiting for EOF.
- **Background-by-Default `orbit daemon start` & `orbit daemon stop --format` (`orbit-cli`):**
  - `orbit daemon start` now runs in the background by default on an interactive TTY (adding `--foreground` / `--fg` to stay attached; preserving foreground when piped or `--max-ticks` is set).
  - Added `--format json|text` to `orbit daemon stop` (fixing `orbit tui` `Ctrl-P → Stop orbitd daemon`).
- **Global Wake Default & 3-Option New-Project `orbitd` Startup Prompt (`orbit-core`, `orbit-tui`, `orbit-cli`):**
  - Added `default_execution_mode` (`auto-wake` default, displayed in EN/ZH install summary) and `daemon_auto_start` to global `settings.json`, plus per-project `daemon_prompt` (`ask` / `always` / `never`) to `.orbit/settings.json`.
  - Upgraded `orbit tui` startup `orbitd Health Check` to prompt even in freshly initialized 0-task workspaces (when default mode is `auto-wake`) with 3 choices: Start now, Always start automatically (saves consent), or Don't ask again for this project (never starts without consent).
- **Uninitialized-Directory `orbit tui` Init Offer (`orbit-cli`):**
  - Running `orbit tui` interactively in an uninitialized folder or Git repo now offers a 1-key prompt to run `orbit init` and open the TUI immediately.
- **Classic Windows Console ASCII Fallback (`orbit-tui`):**
  - Automatically falls back to ASCII borders and glyphs on classic `conhost.exe` / non-UTF-8 Windows console codepages (`GetConsoleOutputCP() != 65001` or missing modern terminal markers like `WT_SESSION`/`TERM_PROGRAM`), while honoring explicit `--ascii` and `ORBIT_ASCII=0|1` overrides.

### Fixed
- **Windows PowerShell 5.1 `install.ps1` (`scripts/install.ps1`):**
  - Replaced `exit 0` with `return` (and guarded checksum errors under `iex`) so `irm ... | iex` never closes the user's PowerShell window, passed `-UseBasicParsing` on all `Invoke-WebRequest` calls, enforced TLS 1.2, fixed PS 5.1 `.Headers["Location"]` lookup, and added `ORBIT_VERSION` / `ORBIT_PREFIX` / `ORBIT_RELEASE_REPO` env var support.
  - Unpinned `--version` in EN/ZH macOS/Linux onboarding commands so both Unix and Windows default to latest stable, and expanded `windows-smoke` CI with real PowerShell 5.1 `iex` install/re-install and Windows `orbitd` start/status/stop tests.
- **Oversized Inbox Error Visibility (`orbitd`, `orbit-actions`, `orbit-tui`):**
  - Stopped silently swallowing `read_inbox` (>32 MiB / unreadable) errors via `unwrap_or_default()`; `orbitd` lanes log read errors without starving sibling roles, `DaemonStatusReport` surfaces optional `inbox_errors` (omitted from JSON when healthy), `orbit-actions` returns retirement read errors, and `orbit-tui` captures them in `DaemonRuntimeSnapshot`.

### Changed
- **Crate Layout, Protocol Decoupling & Modular Refactor (RFC 0006, Issue #37, PR #39):**
  - Decoupled `orbit-protocol` from `orbit-core` (zero Orbit crate dependencies), moved pure OSC 7501 rev 0.4 / 7577 parsing and `SeatModel`/`WatchClientRole`/`WatchTarget` into `orbit-protocol` (re-exported by `orbitd`), and added CI crate-dependency enforcement (`scripts/check_crate_deps.py`) plus `orbit-cli` feature-matrix `clippy` checks.
  - Unified `.orbit/daemon/effects.jsonl` handling in `orbit-core/src/effects.rs` (keeping `pid.json` in `orbitd`), extracted shared `v4` helpers into `orbit-core/src/common.rs` and hardcoded prompts into `include_str!` templates, split `orbit-core/src/install.rs` into `orbit-core/src/settings.rs` (re-exported as `orbit_core::install`) + `orbit-cli/src/setup/`, split `orbit-cli/src/main.rs` (`6,191` → `82` LOC) into `cli.rs`/`output.rs`/`commands/*`/`setup/*`, split `orbit-tui/src/app.rs` & `v5_adapter.rs` into `app/*` & UI-agnostic `adapter/*`, extracted shared 5-layer terminal readiness/delivery helpers into `orbitd/src/transport/terminal_common.rs`, and drove runtime harness IDs/aliases/skills dirs/cold-resume commands from `orbit/adapters/harnesses.json`.
  - Replaced SQLite-backed search with always-fresh pure-Rust direct scanning in `orbit search` (`crates/orbit-cli/src/search.rs`), preserving the exact 5-field `SearchHit` JSON schema and ordering while working with `--no-default-features`.

### Deprecated
- **`orbit index` & `orbit install --no-local-index`:** Retained for one transitional release printing deprecation notices to `stderr` (keeping `stdout` JSON valid on `orbit index search`) before removal in the next version. Legacy `enable_local_index` keys in `settings.json` remain readable and are dropped on the next save.

### Removed
- **SQLite Query Cache (`crates/orbit-index`, `rusqlite`):** Removed the disposable SQLite index crate and its bundled C dependency, shrinking release binaries (`~10M` → `~8.7M`) and making the entire default workspace 100% pure Rust (enforced in `scripts/check_crate_deps.py`). Also removed unreferenced pre-Orbit `.coworkers/tasks/` logs and superseded `display-case01.png` assets.

## [0.3.6] - 2026-12-29

Windows compatibility & CI hardening (PR #34), `trust.json` gate sunset, wake coalescing & superseding hardening, permanent `orbitd · auto-wake` TUI control bar with startup health check modal, TUI visual declutter, and simplified 4-step onboarding:

### Added
- **Permanent Bottom `orbitd · auto-wake` Status Bar & Startup Health Check Modal (`orbit-tui`):**
  - Pinned project-level daemon health (`● orbitd` / `⚠ orbitd off` / `⚠ orbitd stale`) and focused task wake mode (`auto-wake X/Y` / `manual`) permanently side-by-side in the bottom-left status bar across all 4 tabs (`Board`, `Live`, `Files`, `Diff`), both directly clickable (`Ctrl-P` also exposes `Start/Stop orbitd daemon`).
  - Added `<1ms` startup `orbitd` health scan on `orbit tui` launch that opens a 1-key **`orbitd Health Check`** modal (`[Enter]` Start background / `[Esc]` Keep stopped) when active `auto-wake` tasks, stale PIDs, or queued wakes exist (never nags in `--readonly` or pure `manual` repos).
  - Upgraded all TUI modals with a full-screen dimmed backdrop scrim, double-line bold borders, filled title badges, and elevated interior surface contrast (`theme.modal_surface_style()`).
- **`auto-wake` Primary Naming & Optional `orbit mode --by` (`orbit-core`, `orbit-cli`, `orbit-tui`, `skills`, `docs`):**
  - Adopted **`auto-wake`** as the user-facing name for automatic wake mode (keeping `always-on` / `always_on` as full backward-compatible CLI flags, serde aliases, and wire JSON values).
  - Made `orbit mode --by` optional (defaulting to `human`) so switching modes is simply `orbit mode --task <id> --execution auto-wake|manual`.
- **Wake Coalescing, Pre-Injection Superseding, `--force` Wake & Deferred Visibility (`orbit-actions`, `orbitd`, `orbit-cli`, `orbit-tui`, `docs`):**
  - Scoped wake coalescing and per-seat lanes by `(task_id, target_role, target_seat)` so stale queued wakes retire as `Superseded` with zero tokens spent, added `orbit wake --force` to bypass soft draft/busy deferrals while preserving fail-closed guards, surfaced deferred wake status on Board & Live, and added EN/ZH `Wake-Up Mechanics` docs (`docs/transport/wake-up.{md,zh.md}`).
- **Windows CI & Installer PATH Support (`.github/workflows/ci.yml`, `scripts/install.ps1`, `crates/orbit-cli/build.rs`):**
  - Added `windows-smoke` CI job (`windows-latest`), 8 MiB Windows MSVC main-thread stack (`build.rs`) preventing debug stack overflows, automatic `%LOCALAPPDATA%\orbit\bin` User `PATH` registration in `scripts/install.ps1`, and bind verification in `/create-task` & `/bind-task`.
- **Simplified 4-Step EN/ZH Onboarding (`README*`, `QUICKSTART*`, `docs/`):**
  - Streamlined quick-start guides to 4 steps (`orbit tui` startup check replaces manual `orbit daemon start`), synced all annotated TUI SVGs, and unified EN/ZH terminology across all onboarding and reference pages.

### Changed
- **Sunset `trust.json` Execution Gate (`orbit-core`, `orbit-cli`, `orbitd`, `orbit-tui`, `skills`, `docs`):**
  - Removed `~/.config/orbit/trust.json` as an automation blocker (`orbit trust` kept as a hidden deprecated no-op); explicitly running a task in `auto-wake` mode IS your automation consent, while executable/socket path overrides (`backends.*.bin`, `backends.*.socket`) remain strictly global-only in `~/.config/orbit/settings.json`.
- **Decluttered `orbit tui` Chrome & 2-Level `WORKTREES` Rail (`orbit-tui`):**
  - Simplified the Top Bar to only the high-contrast focused task pill (`[ ◐ task ]`, plus red `⚠ missing ws` if broken), removed redundant `Board · state · ✓ CAS OK` from the bottom bar (retaining non-OK badges like `READONLY`/`CAS STALE`), removed `M mode · W wake · U unbind` from the `Role Seat Roster` header, and trimmed `state.md` Board header clutter (`protected`/`Top`/`[main]`/`shared`/path).
  - Upgraded the `WORKTREES` rail section to a 2-level indented tree (branch + right-aligned count on Level 1, clickable per-task rows on Level 2) so long task IDs never truncate on a single line.

### Fixed
- **Windows Verbatim Canonical Root Normalization (`orbit-core` — PR #34):** Accepted equivalent Windows `\\?\` verbatim and standard root prefixes cleanly across storage, sessions, and `RUNNER~1` short-path temp dirs.
- **ACP Permission `working → review` Triage & Board Polish (`orbit-tui`):**
  - Pending `acp_permission` Decision Cards now flip paused ACP roles from `working`/`running` to amber **`review`** under `NEEDS YOU`, stay scoped cleanly inside Tab `2` (`Live`) with a compact `[PERM · 2 Live]` badge on the paused seat row, highlight seat transport protocols (`acp`, `rex_block`, `herdr_pane`, `tmux_pane`, `pi_rpc`), fix `Active Slices (active_count)` header counts, and display **both `## Decisions` and `## Handoffs` newest-first** in the TUI Board overview (keeping on-disk `state.md` append-only).

## [0.3.5] - 2026-12-27

Parallel task worktree isolation & collision safety (PR #24), self-update skill-refresh hardening, and revamped onboarding & roadmap documentation:

### Added
- **First-Class Task-Bound Worktrees & Collision Guards (`orbit-core`, `orbit-cli` — PR #24):**
  - Added task-bound worktree creation (`orbit worktree add --task <id>`), automatic router sync inside linked worktrees, and safe worktree remove guards preventing removal of active or dirty task checkouts.
  - Added `orbit bind` and `orbit init-task` collision warnings for shared checkouts, duplicate seat handles, and overlapping scopes.
- **`orbit doctor` Collision Diagnostics & Skill Guidance (`orbit-cli`, `skills` — PR #24):**
  - Extended `orbit doctor` to detect shared-checkout, duplicate-seat, and overlapping-scope collisions across active tasks.
  - Updated `orbit/WORKFLOW.md`, `/create-task`, and `/bind-task` with parallel worktree isolation guidance.
- **TUI Worktree Visibility (`orbit-tui` — PR #24):**
  - Displays active worktree branch and collision warnings on the Board and adds a read-only `WORKTREES` section in the Left Rail (with EN/ZH localization).
- **`orbit update --force` & Fast Up-to-Date Short-Circuit (`orbit-cli`, `scripts/update.sh`):**
  - Added `--force` to `orbit update` and `scripts/update.sh`, and short-circuited online up-to-date checks before downloading release archives in both interactive and `--yes`/`--apply` modes.
- **MkDocs Onboarding, Update/Uninstall Guide & Roadmap (`docs/`, `README*`):**
  - Added dedicated EN/ZH `Update & Uninstall` docs page, 5-step quick-start with `orbitd` startup & inline concept explanations, companion `orbit tui` workspace guide (`display-case01-guided.png`), annotated `Live` / `Files` / `Diff` SVG previews, and bilingual `Roadmap` (`docs/roadmap.{md,zh.md}`) backed by RFC 0003 & RFC 0005.

### Fixed
- **Parallel Task Isolation in `orbitd` & `orbit exec` (PR #24):** Isolated per-task daemon effect lanes, scoped `workspace_auto` permissions to the task's bound worktree path, and fixed `orbit exec` working directory and worktree path resolution.
- **Self-Update Skill Migration (`orbit-cli`, `orbit-core`, `scripts/update.sh`):** Delegated post-upgrade global skill & template refresh to the newly installed `orbit` binary (`install --global --refresh`) so upgrades migrate renamed/added skills and clean legacy skill directories immediately; added same-path guard in `copy_binary_atomic`.
- **MkDocs Header Language Toggle (`overrides/`, `docs/stylesheets/orbit.css`):** Removed conflicting Material `.md-header__button` class so the 1-click EN/中文 pill renders compact and vertically centered.

## [0.3.4] - 2026-12-27

Live same-session wake transports (`herdr_pane`, `rex_block`, `tmux_pane`), global `always-on` default, redesigned skills kit & Neovim sunset, TUI live `review`/approval sync & Top Bar polish, and revamped EN/ZH onboarding docs:

### Added
- **Decoupled Live Terminal Wake Transports (`orbitd/transport/` + `orbit transport` + `orbit watch`):** Added first-class **`herdr_pane`** (Herdr), **`rex_block`** (Rex), and hardened **`tmux_pane`** (tmux) transports with streaming stability checks, draft-preservation backoff, flag-injection handle guards, `orbit transport doctor|use|config`, `orbit watch`, OSC 7501 rev 0.4 support, and the new **Wake Transport** wizard step in `orbit install --global`.
- **Pure-Rust `orbit-protocol` Crate & Shared `orbit-actions` Layer:** Added binary mux frame codec, fail-closed handshake, and multi-client arbitration contracts (`crates/orbit-protocol/`) alongside unified transactional action helpers (`crates/orbit-actions/`) shared by CLI and TUI.
- **Global `always-on` Execution Default:** `ExecutionMode::default()`, `orbit init-task` (opt-out via `--execution manual`), and v4→v5 migration now default to `always_on` while preserving fail-closed `trust.json` gating (`orbitd` still never wakes untrusted repos).
- **Redesigned 8-Skill Kit & Neovim Sunset:** Replaced `/task` + `/bind-role` with guided, 1-screen picker / single-reply **`/create-task`** and **`/bind-task`** (supporting `herdr_pane`/`rex_block`/`tmux_pane`/`acp`/`external_card`, already-bound seat checks, and `always_on` + trust prompts), added **`/pre-pr-review`** (6-gate read-only self-review), hardened `/report-issue`, upgraded all remaining skills to native `orbit` CLI, enforced 5-way skill parity in CI, and sunset `/update-orbit` and legacy Neovim `ui/orbit-ui` (with automatic stale-skill cleanup).
- **TUI Live Approval Sync, Focused Top Bar Pill & Parallel Rail Polish (`orbit-tui`):**
  - Captures Antigravity user-authorization prompts (`BypassSandbox: true`, strict-mode `run_command`) and interactive choice tools (`ask_question`, `AskUserQuestion`, `ExitPlanMode`) as **`RoleActivity::Review`**, moving tasks into **`NEEDS YOU`** with amber `review` badges and flipping back to **`ACTIVE`** automatically upon approval.
  - Replaced multi-task Top Bar tabs with a high-contrast **focused task pill** (`◐ task  working · 1/4`) inside strictly disjoint left/right rects so mode tabs (`Board  Live  Files  Diff`) never overlap at any width (clicking the pill cycles open tasks).
  - Upgraded Left Rail with bold task hierarchy, right-aligned status column, 1-row sibling task spacers, 120ms orbital working spinner, `assets/` item counts, and cursor preservation across `NEEDS YOU ↔ ACTIVE` moves; removed the Rail Palette row while upgrading `Ctrl-P` with mode/wake/unbind/tab/theme actions.
- **Revamped EN/ZH MkDocs Onboarding, Live Showcase & CI Governance:** Rewrote Quick Start (`First Task` + 10-term Orbit glossary + transport comparison + explicit ACP non-hot-loading note, `Cowork`, `Use Cases`), refreshed `assets/orbit-arch.jpg` and `docs/assets/tui-board-annotated.svg`, added live Rex workspace showcase (`assets/display-case01.png`), and added strict MkDocs site verification (`scripts/check_docs_site.py`), DCO/commit hygiene validation (`scripts/check_commit_msg.py`), and release tag guardrails.

### Fixed
- **Unfocused Side-Pane Redraws & Multi-Seat Accuracy (`orbit-tui`):** Removed `FocusLost` early-return on `TickWatch` so Companion TUI panes in Rex/Herdr/tmux sync live while unfocused; added `(harness, cwd)` ambiguity bucketing to stop cross-task `working` bleed; probed local seats with explicit `acp_session_id` even when OS PID liveness is `Unverifiable` (e.g. sandboxed `rex_block` binds); eliminated `CANCELED`/`ERROR` and dead-PID ghost `working` states.
- **Cross-Role Always-On Wakes & Timeout Decoupling (`orbit-actions` / `orbitd`):** Fixed cross-role always-on handoffs in `running` state and decoupled `orbitd` wake timeouts (8s default) from 2s lock timeouts.

## [0.3.3] - 2026-12-26

Unified one-command install, online self-update, safe uninstall, existing-install scan, and Orbit-branded MkDocs identity:

### Added
- **Online `orbit update` & `scripts/update.sh`:** Running `orbit update` (without `--source-dir`) now resolves the latest GitHub Release (rate-limit-free redirect first), downloads the platform archive + `SHA256SUMS` + `CHANGELOG.md`, verifies SHA-256 fail-closed (exit 3) *before* extraction, shows only the new changelog delta, and prompts on TTY (or applies with `--apply`/`--yes`). Offline `--source-dir` updates remain fully supported.
- **Safe-by-Default `orbit uninstall` & `scripts/uninstall.sh`:** Stops registered `orbitd` daemons, removes `~/.local/bin/orbit`, Orbit-owned skills, local cache, and Orbit router markers (preserving user prose and custom skills), while keeping `~/.config/orbit/*.json` and repo `.orbit/tasks/` untouched unless `--purge` or `--repo --purge-tasks` is explicitly passed.
- **Smart Existing-Install Detection & `--refresh`:** `scripts/install.sh` and `scripts/install.ps1` now scan for an existing matching-version installation and skip redundant re-downloads/wizards unless `--force` is passed (auto-refreshing existing configs via `orbit install --global --refresh` on upgrades). Interactive `orbit install --global` also offers a 1-step `Keep existing config & refresh / Reconfigure / Cancel` menu when `~/.config/orbit/settings.json` already exists.
- **Unified Interactive Installer & Micro-Animation:** `scripts/install.sh` automatically launches `orbit install --global </dev/tty` on interactive terminals (with `[1/3]..[3/3]` download progress; `--no-setup` / `--yes` preserved), and `orbit install` / `update` / `uninstall` display a zero-delay TTY-only spinner (respecting `NO_COLOR`, `ORBIT_ASCII`, and `--format json`).
- **Highlighted Success Banner & Companion-CLI Guidance:** Post-install guides and docs now display a high-contrast `SUCCESS` / `安装成功` completion banner and explicitly clarify that `orbit tui` works alongside coding agent CLIs (`agy`, `pi`, `codex`, `claude`) rather than replacing them.
- **Orbit Branded MkDocs Theme, Logo & 1-Click `EN ↔ 中文` Toggle:** Added vector Orbit logo/favicon (`docs/assets/{logo,favicon}.svg`), custom `docs/stylesheets/orbit.css` (fast local system/monospace font stack with zero Google Fonts latency), and 1-click header language toggle (`overrides/partials/alternate.html`).

## [0.3.2] - 2026-12-26

First-run CLI onboarding polish, resilient installer resolution, and bilingual MkDocs documentation site:

### Added
- **Friendly Bare `orbit` Overview:** Running `orbit` with no subcommand prints a concise EN/ZH getting-started card outside Orbit workspaces and a live workspace summary (root, active tasks, `orbitd` status, config paths) inside initialized repos, instead of dumping Clap's full 29-command usage list (`orbit --help` remains unchanged).
- **Human-Readable TTY Default & Quick-Start Guides for `install` / `init`:** `orbit install --global` and `orbit init` now default to clean human-readable text output on interactive terminals (preserving JSON default when piped or `--format json`), printing a concise summary, config file paths, `$PATH` reminder if needed, and a bilingual EN/ZH next-steps card.
- **Bilingual MkDocs Handbook & CI Enforcement (`https://orbit-harness.github.io/orbit/`):** Published a `mkdocs-material` + `mkdocs-static-i18n` docs site (English default + top-bar `简体中文` switcher) featuring a 5-step completable onboarding path, annotated TUI SVGs (`Board`, `Live`, `Files`, `Diff`), 3-page Getting Started (`First Task → Install Details → Cowork`), configuration files reference (`docs/reference/configuration.md`), and strict `mkdocs build --strict` CI validation.

### Fixed
- **Clearer Uninitialized Workspace Error (`orbit-core`):** Running `orbit init-task` in an empty non-Git directory now explicitly advises `run 'orbit init' in this directory first or pass --root <path>`.
- **Rate-Limit-Free `scripts/install.sh` Latest Tag Resolution:** Resolves `VERSION=latest` via the GitHub `/releases/latest` HTTP redirect before falling back to the REST API, avoiding shared cloud-IP API rate limits, and prints a `$PATH` hint when `$PREFIX` is not on `PATH`.
- **Future-Proof Update Test Fixture (`orbit-cli`):** Replaced hardcoded `"0.3.1"`/`"0.3.2"` synthetic versions in `slice4a_install_init_update` (`scenario_05`) with `"99.0.1"`/`"99.0.2"` so future SemVer bumps never collide with `CARGO_PKG_VERSION`.

## [0.3.1] - 2026-12-25

Major TUI, ACP-first `always-on`, live transcript streaming, and guided-install release following `v0.3.0`:

### Added
- **Native `orbit tui` Panel Redesign & Multi-Layer Diff (Stage 03):** Centralized `Theme` (`terminal` default, `dark`, `gray`, `light`; zero hardcoded colors), `SymbolSet` (`--ascii` / `ORBIT_ASCII=1` / non-UTF-8 fallback), width-budgeted Markdown tables + `syntect` code blocks + clean `file://` links, full mouse interaction (clicks, hover-aware wheel scroll, draggable dividers, exact scrollbars), Diffview-grade side-by-side Diff with 6-layer clickable scope bar (`Unstaged`/`Staged`/`Local`/`Unpushed`/`Branch`/`History`), default-folded Files tree with rendered Markdown, live `Stage NN` progress badges in Board & Rail, and unified stage-only right-aligned Rail layout.
- **Production ACP-First `always-on` Wake Engine (Stage 04):** Data-driven 14-harness ACP registry with `npx` fallback (`orbit acp list`), parallel `orbit acp doctor` scoped via `orbit acp use`, `orbit acp sessions|models|config|logs`, `orbit bind --transport acp --latest|--new-session --cwd --model --thinking`, PID-less local ACP liveness, split timeouts + `session/resume`-first + non-blocking per-role daemon workers, live `supervised` Decision Card & hardened `workspace-auto` (sibling linked-worktree aware) permission policies, and continuous-chain `hop_count` auto-reset (`max_hops = 10`).
- **Real-Time `Live` (`2`) ACP Transcript Tab (Stage 05):** Reordered tabs to `Board (1) · Live (2) · Files (3) · Diff (4)` with multi-task collapsible `Task → Role → Seat` tree, `Single` / `Merged` (`m`) dual timeline + `R` role filter, bracketless prose-first visual grammar, dimmed `│` thought rail controlled strictly by `v` / `live_show_thoughts`, verb-peeled 1-line tool rows with `pi-acp` generic command extraction + consecutive completed tool grouping, inline `[PERM]` `a`/`y`/`n` approval, `↓ N new` unseen badge + `End`/`G` resume, configurable history cap (`live_history_lines`), and Board Roster click-to-Live jump.
- **Live Harness Session State Sync:** Tail-only (`<=32 KiB`) local harness transcript probe (Antigravity `transcript.jsonl`, Pi session `.jsonl`, Claude Code `.jsonl`) plus unfocused `TickLog` Board/Rail refresh so `working` / `idle` status stays accurately synced during interactive and ACP turns alike.
- **Bilingual (EN/ZH) Single/Multi-Choice Guided Installer & TUI Chrome:** Zero-dependency interactive TTY wizard for `orbit install --global` (Language first → `Full` recommended / `Core` / `Minimal` / `Custom` multi-choice skills with EN/ZH descriptions → detected Harnesses → UI/TUI choice → Confirm/Dry-run/Back/Cancel, with conditional global router & default ACP harness config always on and non-TTY fallback preserved), plus persistent `language` setting (`settings.json` / `ORBIT_LANG` / `--lang`) and EN/ZH `orbit-tui` labels.

### Fixed
- **Mid-Turn `hop_count` Preservation & Stale Card Cleanup:** Answering `acp_permission:` Decision Cards no longer resets `hop_count = 0`; timed-out supervised ACP permission cards auto-expire (`CardStatus::Expired`) instead of leaving duplicate dead cards.
- **Scrollbar & Pre-Wrapped Board Bounds:** Fixed all-mode scrollbar thumb range (`max_offset + 1`) and pre-wrapped Board Markdown documents so dragging scrollbars or pressing `Home`/`End` (including with `/` search open) reaches the exact bottom of long wrapped stage files.
- **Stale `in_flight` Ghosts & `workspace-auto` Hardening:** Cleared phantom `in_flight`/`running` badges when `orbitd` stops or tickets settle; blocked shell chaining (`;`, `|`, `$(`, backticks, `>`), destructive ops, and sensitive dotfiles (`~/.aws`, `~/.netrc`, `.env`, etc.) while validating every `&&` segment.
- **Release Cross-Build & Task Record Naming:** Hardened `x86_64-apple-darwin` SDK/deployment-target config in `.github/workflows/release.yml`; defaulted new tasks to `records.md` with backward-compatible `README.md` fallback.

## [0.3.0] - 2026-12-25

General Availability release of Orbit v0.3 (single Rust `orbit` CLI, unified v5 `JsonlDir` storage, native Ratatui `orbit tui`, opt-in `always-on` wake daemon `orbitd`, and verified global install/update). Includes all features from `v0.3.0-rc.2`–`rc.3` plus macOS and live multi-agent dogfooding fixes:

### Added
- **Opt-In `/report-issue` Skill (`skills/report-issue/`):** Explicit-only (`disable-model-invocation: true`) skill capturing structured bug/optimization points locally (`.orbit/tasks/<id>/README.md` or `.orbit/shared/findings.md`) with optional human-approved `gh issue create` deduplication and filing.
- **Background Daemon Mode (`orbit daemon start --background`):** Detaches `orbitd` cleanly with duplicate-daemon protection, live startup verification, bounded unbounded-loop tick retention, foreground startup banner, and unified log path (`.orbit/daemon/daemon.log`).
- **`always-on` Auto-Wake Default & Readiness Warnings:** Cross-role `ready`/`review` handoffs in `always-on` mode now auto-evaluate wake policy by default (`--no-wake` opt-out, with anti-self-wake and non-`running` guards); `orbit mode --execution always-on` reports readiness warnings when `orbitd` is stopped or bound seats are not auto-wakeable.
- **Native Antigravity (`agy`) ACP & Resume Support:** Wired `AcpTransport` and `orbit/adapters/harnesses.json` to detect native `agy acp` (falling back to `antigravity-acp`) and `agy --resume {session_id}`.

### Fixed (macOS & Live Dogfooding)
- **Cross-Unix PID Liveness & Hostname (`orbit-core`):** Added POSIX `kill(pid, 0)` and `gethostname(2)` fallbacks alongside Linux `/proc` so `always-on` seat liveness, `orbit daemon status`, stale-claim checks, and `cargo clippy -D warnings` work cleanly on macOS and BSDs.
- **Interactive `orbit run` TTY Passthrough & Worktree CWD:** Fixed `orbit run` hanging on interactive CLIs (`pi`, `agy`) by preserving native TTY stdio when interactive, honoring caller worktree working directory, and auto-selecting `tmux_pane` (`$TMUX_PANE`) inside `tmux`.
- **Non-Blocking `tmux_pane` Wake & Footer-Aware `draft_wait` (`orbitd`):** Bounded wake prompts to compact single-line pointers (`<=240` chars) to `state.md`, added `tokio::time::timeout` + `kill_on_drop(true)` around all `tmux` subprocesses, added an `80ms` settle pause before `Enter`, and upgraded `has_unsent_draft()` / busy detection to look above TUI status footers (`agy`/`pi`).
- **Role Inference Punctuation:** Fixed `infer_role_from_next()` to handle trailing colons and separators (`"Planner: ..."`, `"Executor: ..."`).
- **Global `orbit init` Guidance, Task README Scaffold, Doctor Links & Worktree Paths:** Updated `/task` adapters and init templates to prefer `orbit` CLI with vendored `coord.py` fallback (keeping router `<=110` words); `orbit init` now populates `ORBIT.md` `Root` and `Setup provenance` without overwriting existing files; `orbit init-task` scaffolds `README.md` race-free; `orbit doctor` checks active `record_path`/`plan_path` in `broken_links`; Hot `state.md` projects `- Plan:`; v5 `orbit status` emits canonical absolute `Board` / `Stage plan` paths for linked worktrees.
- **TUI Badge Priority & Launcher Test Isolation:** Rendered `[READONLY]`/`[PROTECTED]`/`[EDIT: e]` and role seat badges before trailing `| ws=...` in `orbit-tui` so long paths never clip them; isolated `PATH` in `tests/test_orbit_ui.py` when global `~/.local/bin/orbit` is present.

## [0.3.0-rc.3] - 2026-12-24

### Fixed (Dogfooding)
- **Static Linux Release Binaries (zero glibc requirement):** Switched Linux release targets (`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`) to fully static `musl` builds with stripped LTO release profile so `scripts/install.sh`, Homebrew, and `cargo binstall` work cleanly on older glibc distros (Ubuntu 22.04, RHEL, Debian, Alpine) with zero `GLIBC_2.39` warnings.
- **Compacted v4→v5 `handoffs_high` Accuracy:** `orbit migrate` and `compact_events` now track `compacted_handoff_count` / `compacted_decision_count` separately so archived `history.md` entries stay losslessly in `events.jsonl` without falsely triggering `attention: handoffs_high`.
- **v4/v5 Coexistence Audit Hygiene:** `coord.py check` now allowlists v5 task-root files (`state.json`, `events.jsonl`, `inbox/`).
- **Archived README-Only Task Parity:** v5 `orbit status --all` now surfaces legacy archived README-only task directories identically to v4.
- **Top-Level Search Alias:** Added `orbit search <query>` as a first-class alias for `orbit index search <query>`.

## [0.3.0-rc.2] - 2026-12-24

### Added
- **Single Rust CLI (`orbit`) & Pure-Rust Core (`orbit-core`):** Pure-Rust, sync, zero-C-dependency coordination engine with stdlib `File::lock()`, v4/v5 auto-detect coexistence, backup-gated `orbit migrate --apply`, and embedded `orbit guide <topic>` (`workflow`, `protocol`, `tools`, `router`, `runs`, `trust`).
- **Unified v5 Task Storage (`JsonlDir`):** Canonical `state.json`, `events.jsonl` (`id`/`parent_id` tree), 4-primitive Decision Cards (`Select`/`Confirm`/`Input`/`Editor`), Hot-Cold `state.md` projection, optional `slices[]` with `(slice_id, attempt_id)` attempt authority and DAG (`blocks`/`discovered-from`/`parent-child`), plus isolated disposable local SQLite search index (`crates/orbit-index`, `~/.cache/orbit/index.sqlite`).
- **Native Ratatui Terminal Cockpit (`orbit tui`):** Sub-2ms first-frame `[Board]`/`[Files]`/`[Diff]` cockpit with exact `ui/orbit-ui` keymap parity, lazy `syntect` highlighting, `V`+`h` quote-to-handoff, interactive 4-primitive Decision Card modals, Active Slices strip, and live Role Seat Roster (`M`/`W`/`U` mode/wake/unbind controls).
- **Opt-In `always-on` Wake & Daemon (`crates/orbitd`):** `/bind-role` skill, `.orbit/sessions.json` anti-hijack seat bindings, explicit `~/.config/orbit/trust.json` consent gate, isolated per-role `EffectWorker` lanes, 3-tier wake dispatch (Tier 1 native Pi RPC `agent_settled` & real ACP v1 JSON-RPC 2.0 `initialize -> session/load -> session/prompt` + fail-closed `session/request_permission` Decision Card; Tier 2 `tmux`/`orbit_pty` with `draft_wait`; Tier 3 cold resume), trust-gated hooks + notifications (`Bark`, `ntfy`, `Feishu`, `Telegram`), and `orbit run` persistent session wrapper.
- **One-Command Install, Guided Modular Setup & Verified Updates:** `scripts/install.sh` & `scripts/install.ps1` with fail-closed `SHA256SUMS` verification, `.github/workflows/release.yml` cross-platform release archives + Homebrew formula template, `cargo-binstall` metadata, granular `index`/`tui`/`daemon` Cargo features, guided interactive `orbit install --global`, 1-second canonical-worktree-aware `orbit init [--vendor]`, and `orbit update --dry-run/--apply`.

### Deprecated
- **`ui/orbit-ui` (Neovim terminal cockpit):** Superseded by native Rust `orbit tui` (`orbit install --global`). Remains functional and tested through `v0.3.x`; scheduled for removal in `v0.4`.

## [0.2.0] - 2026-12-21

### Added
- Orbit v4 workspace layout (`ORBIT.md` + `.orbit/`), modular `orbit/` core, opt-in `skills/` (`fork-task`, `task-cleaner`, `update-orbit`, `learn-from-target`, `dream-reflect`), multi-harness adapters (`pi`, `antigravity`, `codex`, `claude-code`), stdlib `coord.py` + `coord_lib/` CLI, isolated Neovim `ui/orbit-ui/`, and Tier A/B context-footprint verification suite.
