# Orbit Optimization Roadmap

**Priority order: `orbit-tui` & live terminal ecosystem first → `Orbit-ADE` Desktop App → `orbit-mobile` Companion.**

Orbit `v0.3.6` ships the pure-Rust shared board (`orbit-core`), unified synchronous mutations (`orbit-actions`), binary multi-client transport protocol (`orbit-protocol`), live terminal wake-ups (`rex_block`, `herdr_pane`, `tmux_pane`, plus 14 ACP v1 harnesses), and the 4-tab `orbit tui` companion cockpit.

This page summarizes our **v0.4 → v0.6+ optimization roadmap**. Full technical specifications live in [RFC 0005 (v0.4+ Optimization Roadmap)](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0005-orbit-v04-optimization-roadmap.md), [RFC 0003 (Orbit-ADE & Multi-Client Architecture)](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0003-orbit-app-gpui-document-review.md), [RFC 0004 (Native Transport & `termd`)](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0004-native-transport-protocol.md), and [RFC 0006 (Crate Layout & Code Structure Refactor)](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0006-crate-layout-refactor.md) ([#37](https://github.com/orbit-harness/orbit/issues/37)), tracked under umbrella issue [#17](https://github.com/orbit-harness/orbit/issues/17).

---

## Target Multi-Client Architecture

All three Orbit clients share one pure-Rust foundation (`orbit-core`, `orbit-actions`, `orbit-protocol`) over two cleanly decoupled local/remote servers — **`orbitd`** (task/seat scheduling, wake policy, state persistence, Human Gates) and **`termd`** (PTY ownership, session persistence, real-time I/O):

![Orbit Future Terminal Architecture showing Orbit TUI, Orbit Desktop App, and Mobile Client over Native Transport (Orbit Protocol) connected to Orbit Server (orbitd) and Orbit Terminal Server (termd)](assets/orbit-future-terminal-architecture.jpg)

| Client | Wave & Priority | Role & Transport | Core Focus |
|---|---|---|---|
| **`orbit-tui`** | **Wave 1–2 (`P0`/`P1`)** | `termd` `Observer` + external `WatchTarget` focus-hop | `<15ms` zero-GPU terminal cockpit **and** embeddable plugin for Herdr, Rex, tmux & Zellij |
| **`orbit-ade`** (`ui/orbit-app`) | **Wave 3 (`P2`)** | `termd` `Interactive` (GPUI + `libghostty-vt`) | Native **Agentic Development Environment**: live agent terminal splits, rich Markdown/SVG/PNG review, side-by-side Diff with inline quotes, multi-repo/worktree/SSH orchestration |
| **`orbit-mobile`** | **Wave 4 (`P3`)** | `termd` `Observer` + scoped `orbitd` Control RPC | Away-from-desk triage, `[PERM]` & Decision-Card approvals, diff/report reading over Tailscale/SSH (with optional E2EE push relay) |

---

## Release Waves

### Wave 1 (`P0` · `v0.3.5` / `v0.4.0-alpha`) — `orbit-tui` First, Plugins, Transports & Lean Context

- **`orbit-tui` Plugins & Cross-Terminal Wake Transports:**
  - Wire `WatchTarget` directly into `orbit-tui` for 1-key seat focus-hop, add `--embed` / `--compact` / `--borderless` narrow sidebar mode (`<50 cols`), and support live theme sync.
  - Ship official terminal plugins for **Herdr** (`herdr-plugin.toml`), **Rex** (`orbit.lua` + event-driven `rex do --all` daemon listener), **tmux** (TPM), and **Zellij** (`.kdl` + WASM bridge).
  - Shared 5-layer terminal readiness harness (`terminal_common.rs`) and `orbit-protocol` OSC 7501/`WatchTarget` decoupling *(landed via [RFC 0006](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0006-crate-layout-refactor.md) / [#37](https://github.com/orbit-harness/orbit/issues/37))*, enabling **`wezterm_pane`** & **`kitty_window`** transports (plus a fail-closed **`zellij_pane`** spike and macOS **`iterm2_session`** evaluation).
- **Low-Invasion Prompt Optimization & Token Caps:**
  - Enforce a hard always-on **skill catalog description budget**, bound **Hot `state.md` projection** size while keeping `events.jsonl` lossless, and add automated **prompt-cache prefix-stability** tests.
- **Data-Driven Mainstream Agent Support & Certification:**
  - Make `orbit/adapters/harnesses.json` the single executable source of truth (runtime catalog helpers & `cold_resume_cmd` landed via [RFC 0006](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0006-crate-layout-refactor.md); remaining: `router_fallback` and full Tier-1 promotion).
  - Promote **Gemini CLI (`gemini`)** and **OpenCode (`opencode`)** to Tier-1 first-class support, expand Tier-2 ACP + terminal verification (`cursor`, `copilot`, `goose`, `cline`, `qwen-code`, `kimi-code`), and add a CI conformance suite + `orbit harness-smoke`.

### Wave 2 (`P1` · `v0.4.0`) — Multi-Role Cockpit, `termd` Live Observer & Worktrees

- **Extensible Roles (`Tracker`), Multi-Seat Roster & Project `Reviewer` Rules:**
  - Upgrade from fixed 4-role / 1-seat limits to a data-driven Role Registry with `<role>:<slot>` multi-seat bindings (e.g., `executor:ui`, `executor:backend`, `reviewer:security`) and dynamic per-seat `orbitd` lanes.
  - Introduce the built-in read-only **`Tracker`** role for continuous Issue/PR/CI/dependency tracing alongside Planner, Executor, and Reviewer.
  - Add optional, trust-gated project-specific **`.orbit/reviewer.md`** rules (loaded strictly by `reviewer` seats and `/pre-pr-review` — zero tokens for other roles) plus a full Reviewer E2E test suite.
  - Make linked **Git worktrees** first-class across `/create-task`, parallel `slices[]`, and `orbit-tui`.
- **`termd` Runtime & `orbit-tui` Live `Observer` ([RFC 0004](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0004-native-transport-protocol.md) / [#20](https://github.com/orbit-harness/orbit/issues/20)):**
  - Deliver minimal `termd` + `orbit-pty-holder` + live `NativeTermdTransport` (with lost-ACK reconnect deduplication), peer-UID-verified `orbitd.sock`, and `orbit/PROTOCOL.md` v2 — wired immediately into **`orbit-tui` `Live` (`Observer`)** first.
- **Multi-Harness `Orbit-Bench`:**
  - Track real provider tokens (`input`, `cache_read`, `cache_write`, `output`) and cost across harnesses, surfacing lightweight per-task/role telemetry in `orbit-tui`.

### Wave 3 (`P2` · `v0.5.0`) — `Orbit-ADE` Desktop Workbench ([RFC 0003](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0003-orbit-app-gpui-document-review.md) / [#19](https://github.com/orbit-harness/orbit/issues/19))

Built in an isolated `ui/orbit-app` Cargo workspace (zero GPUI/Zig dependencies in the default CLI/TUI build) strictly atop Wave 1–2's proven core:

1. **Slice 0:** Read-only GPUI Document & Local Asset Review PoC (Markdown + PNG/JPEG/static SVG zoom, CJK selection, strict local-path security).
2. **Slice 1:** Shared `orbit-actions` write parity, Decision Cards, `[PERM]` approvals, and diff/document quotes.
3. **Slice 2:** Embedded `termd` + `libghostty-vt 1.x` live interactive agent splits (`ClientRole::Interactive`), Worker Peek, and OSC 7501 status rings.
4. **Slice 3:** Multi-repo, worktree, and remote SSH ADE orchestration.

### Wave 4 (`P3` · `v0.6.0+`) — `orbit-mobile` Companion

- Zero-cloud **Tailscale / WireGuard / SSH** direct tunnel by default, plus an optional E2EE push-notification relay (APNs / FCM / ntfy / Bark) for `NEEDS YOU` and `[PERM]` gates.
- Scoped least-privilege capability tokens (`Observer` + Decision-Card / handoff RPC by default; no ambient shell execution without explicit host opt-in).

---

## Tracking Issues & Contributing

All roadmap workstreams follow a unified GitHub tracking convention under [#17](https://github.com/orbit-harness/orbit/issues/17):

- **Umbrella Roadmap:** `[Roadmap] [W0 · Umbrella]` ([#17](https://github.com/orbit-harness/orbit/issues/17))
- **Child Proposals:** `[RFC] [W1..W4 · <Domain>]`:
  - **Wave 1 (`P0`):** `TUI` ([#25](https://github.com/orbit-harness/orbit/issues/25)) · `Prompt` ([#26](https://github.com/orbit-harness/orbit/issues/26)) · `Agents` ([#27](https://github.com/orbit-harness/orbit/issues/27))
  - **Wave 2 (`P1`):** `Transport` ([#20](https://github.com/orbit-harness/orbit/issues/20)) · `Roles` ([#28](https://github.com/orbit-harness/orbit/issues/28))
  - **Wave 3 (`P2`):** `ADE` ([#19](https://github.com/orbit-harness/orbit/issues/19))
  - **Wave 4 (`P3`):** `Mobile` ([#29](https://github.com/orbit-harness/orbit/issues/29))

See [Supported Harnesses](reference/harnesses.md), [Terminal Cockpit (`orbit tui`)](guides/tui.md), and [Trust & Security](reference/security.md) for current `v0.3.6` capabilities.
