# Changelog

All notable changes to Orbit are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases adhere to Semantic Versioning. `orbit update` reads this file to display only the entries between your installed version and the target release.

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
