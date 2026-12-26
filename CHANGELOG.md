# Changelog

All notable changes to Orbit are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases adhere to Semantic Versioning. `orbit update` reads this file to display only the entries between your installed version and the target release.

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
