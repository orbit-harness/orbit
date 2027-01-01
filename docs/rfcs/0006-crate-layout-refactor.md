# RFC 0006: Crate Layout and Code Structure Refactor

- **Status:** Implemented (Pre-`v0.3.7` PR 1, Optional PR A, and PRs 2–5 Landed in [PR #39](https://github.com/orbit-harness/orbit/pull/39); PR 6 `orbit-termd` & Optional PR B JSONL Archiving Deferred Post-`v0.3.7`)
- **Tracking Issue:** [#37](https://github.com/orbit-harness/orbit/issues/37)
- **Base Release:** `v0.3.7-rc.1` (`774cb9d`; originally measured at `v0.3.6` `a9784ef`)
- **Created:** 2026-12-29
- **Related:** [RFC 0002](0002-orbit-v03-architecture-and-roadmap.md) (v0.3 Architecture) · [RFC 0003](0003-orbit-app-gpui-document-review.md) (`Orbit-ADE` and Multi-Client Architecture, #19) · [RFC 0004](0004-native-transport-protocol.md) (Native Transport Protocol, #20) · [RFC 0005](0005-orbit-v04-optimization-roadmap.md) (v0.4+ Optimization Roadmap, #17) · [RFC 0008](0008-native-termd-runtime.md) (Native `termd` Runtime & `orbit-vt`, amending PR 6 to 8 workspace crates) · #36 (CLI usability)

## 1. Summary

This RFC reorganizes Orbit's Rust workspace into clearer crate and module boundaries without changing user-visible behavior. The agreed refactor originally planned one post-`v0.3.7` crate (`crates/orbit-termd`), and organized everything else into folders within existing crates. Orbit stays a single repository containing both `orbitd` and `termd`.

The main workspace now has 6 crates after Optional PR A removed SQLite / `orbit-index`. As amended by [RFC 0008](0008-native-termd-runtime.md), adding standalone `crates/orbit-vt` alongside `crates/orbit-termd` post-`v0.3.7` (PR 6) brings the workspace to **8 crates** (previously 7). These counts exclude the independent desktop workspace and the planned mobile client.

Removing SQLite (`orbit-index` / `rusqlite`) **landed** as Optional PR A in [PR #39](https://github.com/orbit-harness/orbit/pull/39). Archiving growing JSONL files (Optional PR B) and creating `orbit-vt` + `orbit-termd` (PR 6, detailed in [RFC 0008](0008-native-termd-runtime.md)) remain **deferred** to post-`v0.3.7` work under [Open Decisions](#11-open-decisions). PR 2 also landed the low-risk fix that stopped silently swallowing oversized-inbox read errors.

## 2. Goals and Non-Goals

### 2.1 Goals

- Make `orbit-protocol` independent of `orbit-core`, and keep the future `termd` decoupled from task data (depending only on `orbit-protocol` and the zero-Orbit-dep `orbit-vt` crate per [RFC 0008](0008-native-termd-runtime.md)).
- Move installation, initialization, update, and uninstall code from `orbit-core` to `orbit-cli/src/setup/`. Keep settings reads and writes in `orbit-core`, because `orbit-tui` and `orbitd` also use them.
- Keep task data and code-enforced limits in `orbit-core`. Keep shared write operations for the CLI, TUI, and future desktop client in `orbit-actions`, which only queues wake requests. Keep scheduling, wake delivery, and recovery in `orbitd`.
- Keep transports as a folder in `orbitd`. tmux, Herdr, Rex, ACP, Pi RPC, and `native_termd` remain peer adapters behind `WakeTransport`.
- Keep selection menus, the installation wizard, and Chinese and English localization in `orbit-tui`, so #36 can reuse them directly.
- Split large CLI and TUI files, unify duplicate reading and writing of the wake journal, and merge duplicated checks.
- Enforce dependency rules in CI.

### 2.2 Non-Goals

- Changing CLI flags, JSON output, `.orbit/` file formats, or the content and location of Markdown rule files during the agreed refactor. PRs 1 through 4 are move-only changes.
- Creating additional crates to split the CLI or transports.
- Changing the default transport order. Making ACP the first choice is a separate change outside this refactor.
- Starting the desktop or mobile clients, which remain planned under RFC 0003 and RFC 0005.
- Changing trust, human approval, or zero-daemon behavior. The CLI and TUI must continue to work without `orbitd`.

## 3. Current State at v0.3.6

This section records the pre-refactor baseline at `v0.3.6`. The landed layout after [PR #39](https://github.com/orbit-harness/orbit/pull/39) is described in section 4. Line counts below are measured at `a9784ef`. Crate totals count Rust files under each crate's `src/`.

| Crate | Current responsibility | Measured size and observations |
|---|---|---|
| `orbit-core` | Task data storage, validation, and locking; settings; code-enforced limits; also installation | 11,841 lines. `install.rs` is 2,119 lines and mixes installation with settings. `bundle.rs` is 244 lines and `guide.rs` is 74 lines. `v5` still calls shared functions located in `v4`. |
| `orbit-actions` | Shared write operations | 1,158 lines. On handoff, it parses and writes `effects.jsonl` itself (lines 707–828) instead of reusing `orbitd`'s record types. |
| `orbit-protocol` | Client and `termd` messages | 1,598 lines. Depends on `orbit-core` only for `v5::wire::WireCapabilities` (`handshake.rs` line 7). No other crate currently depends on `orbit-protocol`. |
| `orbit-index` | Disposable SQLite query cache | 729 lines in `lib.rs`. |
| `orbit-cli` | Argument parsing, command dispatch, and output | 7,196 lines. `main.rs` is 6,077 lines. `run()` spans lines 1877–3923, which is 2,047 lines, and handles almost every command. The crate has only a binary target and no `lib.rs`. |
| `orbit-tui` | Board, Live view, input, dialogs, installation wizard, and localization | 22,386 lines. `app.rs` is 5,856 lines; its `AppState` implementation spans lines 529–5845. `v5_adapter.rs` is 2,124 lines and combines data reading, wake-record parsing, writes, and launching `orbit` subprocesses. `views/live.rs` is 2,998 lines. |
| `orbitd` | Scheduling, wakes, crash recovery, hooks, remote access, and transports | 11,401 lines, of which `transport/` (7,383) and `acp_client.rs` (1,623) together are 9,006. `effect_log.rs` is 348 lines. `native_termd.rs` is 169 lines and is a placeholder. |

Current directory layout:

```text
crates/
  orbit-core/src/
    lib.rs
    bundle.rs          embedded Markdown, skills, harnesses.json
    guide.rs           embedded documents for orbit guide
    install.rs         install, init, update, uninstall, and settings access
    error.rs  lock.rs  model.rs  root.rs
    storage/
    v4/                reader.rs  bridge.rs  watch.rs  workspace.rs
    v5/                schema, sessions, policy, wire.rs, acp_catalog.rs, ...
  orbit-actions/src/lib.rs
  orbit-protocol/src/  depends on orbit-core
  orbit-index/src/lib.rs
  orbit-cli/src/
    main.rs            6,077 lines
    format.rs  power.rs  v5_detect.rs
  orbit-tui/src/
    app.rs             5,856 lines
    v5_adapter.rs      2,124 lines
    wizard.rs  i18n.rs  views/  ...
  orbitd/src/
    lib.rs  lanes.rs  effect_log.rs  hooks.rs  remote.rs  acp_client.rs
    transport/         tmux, herdr, rex, acp, pi_rpc, orbit_pty,
                       cold_resume, external_card, native_termd, osc
```

There is no `ui/` directory yet; the desktop client has not been started.

Current CI checks whitespace, Rust formatting, clippy, Rust and Python tests, documentation, and commit hygiene. It does not check the direction of crate dependencies or build `orbit-cli` with default features disabled.

## 4. Target Architecture

### 4.1 Target Directory Layout

```text
crates/
  orbit-core/src/
    lib.rs
    bundle.rs          retained: needed by wizard and acp_catalog
    settings.rs        remaining settings code from install.rs; old path re-exported
    effects.rs         wake journal from orbitd/src/effect_log.rs
    common.rs          shared functions moved out of v4
    prompts/           prompts previously hardcoded in Rust, text unchanged
    error.rs  lock.rs  model.rs  root.rs
    storage/
    v4/                v4 compatibility reads and writes only
    v5/
  orbit-actions/src/lib.rs
  orbit-protocol/src/  no longer depends on orbit-core
  orbit-cli/src/
    main.rs            argument parsing and dispatch only
    cli.rs             argument definitions
    commands/          one file per command or related group
    search.rs          direct `.orbit/` scan; replaced the removed SQLite index
    commands/search.rs search command dispatch
    output.rs          text and JSON output
    setup/             install, init, update, uninstall, guide
    format.rs  power.rs  v5_detect.rs
  orbit-tui/src/
    app/               split from app.rs
    adapter/           split from v5_adapter.rs
    wizard.rs  i18n.rs  views/  ...
  orbitd/src/
    lib.rs  lanes.rs  hooks.rs  remote.rs  acp_client.rs
    effect_log.rs      re-export from orbit-core, plus pid.json handling
    transport/         adds terminal_common.rs
  orbit-vt/            new (amended by RFC 0008); zero Orbit dependencies
  orbit-termd/         new; depends only on orbit-protocol and orbit-vt
ui/
  orbit-app/           desktop client, independent Cargo workspace (planned)
```

### 4.2 Module Responsibilities

| Module | Responsible for | Not responsible for | Allowed dependencies |
|---|---|---|---|
| `orbit-core` | Task data storage, validation, locking, settings, and code-enforced limits | Installation flow, UI, async runtime, processes, and PTYs | No other Orbit module |
| `orbit-actions` | Write operations shared by CLI, TUI, and future desktop: `handoff`, `decide`, `claim`, `release`, `answer_card`, `toggle_mode`, `wake_role`, `bind_seat`, `unbind_seat`; deciding whether to queue a wake | UI, background loops, and directly sending wakes | `orbit-core` |
| `orbit-protocol` | Messages between clients and `termd`, frame encoding, handshake, version checks, capabilities, pure screen heuristics, and multi-client arbitration | Connections, PTYs, storage, and UI; it is not a process | No other Orbit module |
| `orbit-vt` (new, RFC 0008) | Pure `VtEngine` trait, owned `ScreenSnapshot` / `Cell` / `StyledSpan` / `TermModes` DTOs, and default `alacritty_terminal` backend | Tasks, sockets, PTYs, UI toolkits, and `orbit-protocol` wire framing | No other Orbit module |
| `orbitd` | Scheduling, wakes, crash recovery, hooks, remote handshake, and transport adapters | UI, and `termd`'s PTY and screen state | `orbit-core`; planned addition of `orbit-protocol`. Its existing dependency on `orbit-actions` is development-only. |
| `orbit-cli` | Argument parsing, command dispatch, output, installation, initialization, update, uninstall, and direct `orbit search` | Duplicating write operations | `orbit-core`, `orbit-actions`; optional `orbit-tui` and `orbitd` |
| `orbit-tui` | Board and Agents (`Live`) display, keyboard and mouse input, dialogs, installation wizard, selection menus, and localization | Depending on the `orbitd` crate; directly driving tmux, Herdr, Rex, or ACP to send wakes | `orbit-core`, `orbit-actions`; planned addition of `orbit-protocol` and `orbit-vt` |
| `orbit-index` (removed) | Disposable SQLite query cache at the `v0.3.6` baseline | Being a source of truth | Removed by Optional PR A in PR #39. `orbit search` now scans `.orbit/` directly. |
| `orbit-termd` (new) | Terminal sessions, PTYs, and multi-client connections | Tasks, `.orbit/` task data, and wake policy | Only `orbit-protocol` and `orbit-vt` (amended from `orbit-protocol` only by RFC 0008) |
| `ui/orbit-app` (planned) | Desktop client combining the `termd` terminal and Orbit task layers | Depending on the `orbitd` crate or running a second scheduler | `orbit-core`, `orbit-actions`, `orbit-protocol` (and optionally `orbit-vt`); independent Cargo workspace per RFC 0003 |

### 4.3 Compile-Time Dependencies

Arrows point from the user to the dependency. Solid arrows are landed dependencies after PR #39, and dashed arrows are planned dependencies. `orbit-index` is omitted because Optional PR A removed it.

```mermaid
flowchart TB
    CLI["orbit-cli (orbit binary)<br/>src/setup/: install, init, update, uninstall"]
    TUI["orbit-tui<br/>board, Agents, wizard, i18n"]
    ACT["orbit-actions<br/>shared writes; queues wakes"]
    D["orbitd<br/>scheduling, wakes, transport/"]
    CORE["orbit-core<br/>task data, locks, settings, wake journal"]
    PROTO["orbit-protocol<br/>messages and handshake"]
    VT["orbit-vt (planned, RFC 0008)<br/>VtEngine trait & backends"]
    TERM["orbit-termd (planned)<br/>no knowledge of tasks"]
    APP["ui/orbit-app (planned)<br/>independent workspace"]
    MOB["orbit-mobile (planned)<br/>remote via orbitd RPC and termd"]

    CLI --> TUI
    CLI --> ACT
    CLI --> D
    CLI --> CORE
    TUI --> ACT
    TUI --> CORE
    ACT --> CORE
    D --> CORE
    TUI -.->|planned| PROTO
    TUI -.->|planned| VT
    D -.->|planned| PROTO
    TERM -.->|planned| PROTO
    TERM -.->|planned| VT
    APP -.->|planned| ACT
    APP -.->|planned| CORE
    APP -.->|planned| PROTO
    MOB -.->|planned runtime protocol| PROTO
```

Compared with `v0.3.6`, the landed target removes two dependencies: `orbit-protocol` no longer depends on `orbit-core` for `WireCapabilities`, and `orbit-cli` no longer depends on `orbit-index`. `orbit-cli` still depends on `orbit-tui` and `orbitd` through optional features. `orbit-tui` does not depend on the `orbitd` crate; to start or stop `orbitd`, it launches the `orbit` executable. `orbit-cli/src/setup/` is a folder, not a separate crate.

### 4.4 Runtime Relationship

```mermaid
flowchart TB
    CLI["orbit CLI"]
    TUI["orbit tui"]
    APP["Desktop client (planned)"]
    MOB["Mobile client (planned)"]
    FS[(".orbit/ files<br/>state, events, sessions, inbox, effects, runs")]
    D["orbitd process (optional)<br/>reads inbox, schedules lanes,<br/>writes effects, recovers from crashes"]

    subgraph TR["orbitd/src/transport/: peer adapters behind WakeTransport"]
        EXT["tmux_pane, herdr_pane, rex_block"]
        RPC["acp, pi_rpc, orbit_pty"]
        FB["cold_resume, external_card"]
        NAT["native_termd (currently a placeholder)"]
    end

    TERM["termd process (planned)<br/>owns PTYs and sessions; no task data"]
    PTY["PTY and agent processes (planned)"]
    EXTP["External terminals: tmux, Herdr, Rex"]
    ACP["ACP / Pi RPC agent processes"]
    HUMAN["Decision cards and resume commands"]

    CLI <-->|direct reads and writes| FS
    TUI <-->|direct reads and writes| FS
    APP <-.->|planned| FS
    D -->|reads| FS
    D -->|writes| FS
    D --> TR
    EXT -->|type input, read screen| EXTP
    RPC --> ACP
    FB --> HUMAN
    NAT -.->|planned: inject wakes| TERM
    TERM -.->|planned| PTY
    TUI -.->|planned: Observer| TERM
    APP -.->|planned: Interactive| TERM
    MOB -.->|planned: SSH or Tailscale| TERM
    MOB -.->|planned: remote RPC| D
```

The CLI and TUI work without `orbitd` and read and write `.orbit/` files directly. Wakes are always sent by `orbitd` through a transport. `termd` is a separate process; `native_termd.rs` is only the adapter that connects `orbitd` to it. External adapters and the native adapter remain peers behind the frozen `WakeTransport` trait. Once `termd` exists, the TUI connects to it directly through `orbit-protocol` as an Observer to display the screen, and the desktop client connects as an Interactive client and can also send input. Agents that support ACP can run headless with sessions managed by `orbitd`; agents that need a terminal use a terminal transport.

In `v0.3.6`, the default transport fallback order in `orbit-core/src/install.rs` line 223 is `native_termd`, `herdr_pane`, `rex_block`, `tmux_pane`, `acp`, `external_card`. ACP therefore comes after the terminal transports, which differs from preferring ACP for agents that support it. Changing this runtime policy is handled separately, outside this refactor.

### 4.5 Dependency Rules and CI Checks

- `orbit-core`, `orbit-protocol`, and `orbit-vt` (planned, RFC 0008) do not depend on any other Orbit module (`orbit-protocol` and `orbit-vt` have zero Orbit dependencies in both `[dependencies]` and `[dev-dependencies]`).
- `orbit-termd` depends only on `orbit-protocol` and `orbit-vt` (amended from `orbit-protocol` only by [RFC 0008](0008-native-termd-runtime.md)), not on `orbit-core`, `orbit-actions`, or `orbitd`.
- `orbit-tui` and `ui/orbit-app` do not depend on the `orbitd` crate.
- `orbit-actions` depends only on `orbit-core`.
- `orbit-cli` may depend on `orbitd`, because the daemon, ACP, watch, and bind commands need it. These dependencies are controlled by features.
- Dependency checks distinguish `normal` vs. `dev` dependencies (`orbitd` keeps `orbit-actions` and `orbit-protocol` in `[dev-dependencies]` for regression/parity tests without violating normal runtime boundaries).
- After Optional PR A (SQLite removal) landed, CI also checks that the workspace no longer depends on `orbit-index` or `rusqlite`.

PR 1 adds `scripts/check_crate_deps.py` to the existing Rust CI job to read dependencies with `cargo metadata` and enforce these rules. It also builds `orbit-cli` with `--no-default-features` and with individual features enabled, confirming that setup code does not require the `tui` feature.

## 5. Settled Decisions

| Topic | Decision | Reason |
|---|---|---|
| `bundle.rs` | Remains in `orbit-core`. | Installation code continues to read embedded resources from `orbit-core`. Moving the whole bundle would create a cycle: `orbit-tui/src/wizard.rs` (line 10) reads `EMBEDDED_SKILLS`, `SUPPORTED_HARNESSES`, and `skills_for_profile`, and `orbit-cli` depends on `orbit-tui`. `orbit-core/src/v5/acp_catalog.rs` (line 16) also reads `HARNESSES_JSON` for `orbitd`. `orbit-cli` is binary-only, and `crates/orbit-cli/tests/slice4a_install_init_update.rs` (line 19) and `tests/test_skills_parity.py` (line 98) use the bundle in its current location. |
| Remaining `install.rs` | In PR 3, rename the remaining settings code to `settings.rs` and keep `orbit_core::install` as a re-export. | Only settings remain, so `install.rs` would be a misleading name. The re-export reduces changes for callers. |
| `pid.json` | Does not move to `orbit-core`; remains in `orbitd`. | `pid.json` is state of the `orbitd` process itself. The TUI reads it only for display. Only the definition and access functions for `effects.jsonl` move. |
| Hardcoded prompts | In PR 2, move them to separate files with the text unchanged. | This is done together with reorganizing `orbit-core`. |
| ACP-first default transport order | Handle separately, outside this refactor. | It changes wake behavior. |

Moving the bundle anyway would require the CLI to pass lists into the wizard, moving the `HARNESSES_JSON` inclusion into `acp_catalog.rs`, and adding a library target to `orbit-cli`. That alternative is not adopted.

### 5.1 Other Findings from Checking the Baseline

- **Splitting installation:** `install.rs` also contains settings. `orbit-tui` reads `resolve_live_display_config`, `DEFAULT_LIVE_HISTORY_LINES`, `resolve_ui_language`, `resolve_daemon_startup_policy`, and `resolve_default_execution_mode`, and (as of `v0.3.7-rc.1`) also writes settings via `save_global_daemon_auto_start` and `save_repo_daemon_prompt`; `orbitd` reads `resolve_effective_transport_settings` and `resolve_acp_profile`; `crates/orbit-cli/tests/slice4a_install_init_update.rs` calls `resolve_effective_skills`. Therefore, all settings reads, writes, and `resolve_effective_skills` stay in `orbit-core/src/settings.rs`, and only installation, initialization, update, uninstall, and detection functions move to `orbit-cli/src/setup/`. (`crates/orbit-tui/tests/stage03_slice_3a3a_unified_board.rs` updates its test fixture setup in PR 3 so it does not call `orbit_core::install::init_repo`.)
- **Embedded file paths:** `bundle.rs` and `guide.rs` use `../../../` to reach the repository root. In `orbit-cli/src/setup/`, `guide.rs` needs `../../../../`. The path in `bundle.rs` stays unchanged.
- **Feature limits:** `orbit-cli`'s `tui` and `daemon` features are optional. The `index` feature was removed with Optional PR A. The installation guide calls `orbit_tui::wizard` when `tui` is enabled and otherwise uses the text prompts in `setup/`. `setup/` must preserve these `cfg` conditions and must not reference `orbit_tui` unconditionally.

## 6. File-by-File Moves

Line numbers refer to `v0.3.6`. Paths without a prefix are under `crates/`. "Retain" means the file does not move.

| Current location | Content | Target | PR |
|---|---|---|---|
| `orbit-protocol/src/handshake.rs` line 7 | `use orbit_core::v5::wire::WireCapabilities` | Define a structurally identical `WireCapabilities` in `orbit-protocol`; keep the original definition in `orbit-core/src/v5/wire.rs` | 1 |
| `orbit-protocol/tests/golden_frames_and_handshake.rs` line 13 | Test refers to `orbit_core` | Use `orbit-protocol`'s own type | 1 |
| `orbit-core/src/v4/reader.rs` lines 25, 52, 61, 128, 134 | `is_valid_task_id`, `check_task`, `is_valid_session`, `sha256_hex`, `sanitize_line` | `orbit-core/src/common.rs`; `v4` re-exports them so caller paths can stay unchanged | 2 |
| `orbit-core/src/v4/workspace.rs` lines 68, 152 | `resolve_stage_file`, `resolve_workspace` | `orbit-core/src/common.rs`; re-exported by `v4` | 2 |
| `orbit-core/src/v4/watch.rs` line 24 | `compute_signature` | `orbit-core/src/common.rs`; re-exported by `v4` | 2 |
| `orbitd/src/effect_log.rs` lines 17–308, excluding the PID portion below | `EffectStatus`, `EffectRecord`, `infer_defer_reason`, and `EffectJournal` reads and writes | `orbit-core/src/effects.rs`; `orbitd` re-exports to preserve `orbitd::EffectJournal` | 2 |
| `orbitd/src/effect_log.rs` lines 145–151 and 310–347 | `DaemonPidInfo` and `pid.json` access | Remains in `orbitd` as daemon state | 2 |
| `orbit-actions/src/lib.rs` lines 707–828 | `retire_pending_wakes_as_superseded`, which scans and appends `effects.jsonl` itself | Call `orbit-core/src/effects.rs`; written records remain unchanged | 2 |
| `orbit-tui/src/v5_adapter.rs` lines 272–403 | `load_daemon_runtime_snapshot`, which parses `effects.jsonl` and `pid.json` itself | Read effects through a read-only function in `orbit-core/src/effects.rs` | 2 |
| `orbitd/src/transport/mod.rs` line 522 | Hardcoded wake text in `build_wake_prompt` | File under a `prompts/` directory in `orbit-core` or `orbitd`, loaded with `include_str!`, text unchanged | 2 |
| `orbit-core/src/v4/workspace.rs` line 210 | Hardcoded prompt in `build_pickup_prompt` | File under `orbit-core/src/prompts/`, text unchanged | 2 |
| `orbit-core/src/bundle.rs` line 43 | Hardcoded global rule `GLOBAL_ROUTER_SNIPPET` | Separate file, text unchanged; `bundle.rs` itself remains in `orbit-core` | 2 |
| `orbit-cli/src/main.rs` lines 65–1014 | `Cli`, `Commands`, and subcommand arguments | `orbit-cli/src/cli.rs` | 3 |
| `orbit-cli/src/main.rs` lines 1877–3923 | `run()`, 2,047 lines | Split by command into `orbit-cli/src/commands/` | 3 |
| `run()` starting at lines 1908, 1944, 2042, 2155, 2199, 2232, 2260, 2289, 2324, 2345, 2434 | `Status`, `InitTask`, `Handoff`, `Decide`, `SetState`, `Claim`, `Release`, `Migrate`, `Ready`, `Slice`, `Card` | `commands/task.rs`, `commands/slice.rs`, `commands/card.rs` | 3 |
| `run()` starting at lines 2681, 2944, 2964, 2988, 2997, 3098, 3138 | `Bind`, `Unbind`, `Seats`, `Watch`, `Mode`, `Trust`, `Wake` | `commands/seat.rs`, `commands/mode.rs`, `commands/trust.rs` | 3 |
| `run()` starting at lines 3344, 3560, 3598, 3792 | `Install`, `Init`, `Update`, `Uninstall` | `setup/` | 3 |
| `run()` starting at line 1893 | `Guide` | `setup/guide.rs` | 3 |
| `orbit-cli/src/main.rs` line 1095 and lines 1249–1850 | `print_json` and text reports for install, init, update, and uninstall | `output/` and `setup/` | 3 |
| `orbit-cli/src/main.rs` lines 1522–1729 | Online update downloads | `setup/update.rs` | 3 |
| `orbit-cli/src/main.rs` lines 3924–4020 | Text installation prompts used without the TUI feature | `setup/` | 3 |
| `orbit-cli/src/main.rs` lines 4029–5334 | ACP commands | `commands/acp.rs` | 3 |
| `orbit-cli/src/main.rs` lines 5335–5571 | Daemon commands and PTY sessions | `commands/daemon.rs` | 3 |
| `orbit-cli/src/main.rs` lines 5572–5796 | TUI, index, and watch commands | `commands/tui.rs`, `commands/search.rs`, and `commands/watch.rs`. Optional PR A replaced the SQLite index commands with direct search. | 3 |
| `orbit-cli/src/main.rs` lines 5797–6066 | Transport commands | `commands/transport.rs` | 3 |
| `orbit-core/src/install.rs` lines 90–186 | `detect_harnesses`, `normalize_harnesses`, `migrate_saved_skills`, `normalize_skills` | `orbit-cli/src/setup/install.rs` | 3 |
| `orbit-core/src/install.rs` (`install_global`, `init_repo`, `update_global`, `uninstall_global`, `uninstall_repo`, checksums, managed marker blocks, and their unit tests) | Installation, initialization, update, and uninstall flows (`resolve_effective_skills` stays in `settings.rs`) | `orbit-cli/src/setup/`; update `crates/orbit-tui/tests/stage03_slice_3a3a_unified_board.rs` test fixture setup so it does not import `init_repo` | 3 |
| `orbit-core/src/install.rs` (settings structs, `OrbitGlobalPaths`, language, ACP config, Live display, daemon startup policy, transport settings, `resolve_effective_skills`, and settings tests) | All settings read/write APIs used by CLI, TUI, and `orbitd` | `orbit-core/src/settings.rs`, with `orbit_core::install` retained as a re-export | 3 |
| `orbit-core/src/guide.rs` | Embedded documents for `orbit guide`, used only by the CLI | `orbit-cli/src/setup/guide.rs`; change `include_str!` paths from `../../../` to `../../../../` | 3 |
| `orbit-core/src/bundle.rs` | Embedded resources | Retained in `orbit-core` | No move |
| `tests/test_skills_parity.py` (repository root), line 98 | Hardcoded path `crates/orbit-core/src/bundle.rs` | No change, because `bundle.rs` remains | No move |
| `orbit-tui/src/app.rs` lines 37–528 | Constants, view enums, `TextComposer`, `ModalState`, `AppEvent`, `AppAction` | `app/state.rs`, `app/modal.rs` | 4 |
| `orbit-tui/src/app.rs` lines 1968–2203 | `reduce` | `app/reduce.rs` | 4 |
| `orbit-tui/src/app.rs` lines 2364–3334 | Mouse handling, scrollbars, and dialog clicks | `app/mouse.rs` | 4 |
| `orbit-tui/src/app.rs` lines 3335–4203 | `reduce_normal_key` | `app/keys.rs` | 4 |
| `orbit-tui/src/app.rs` lines 4513–5268 | `reduce_modal_key` | `app/modal_keys.rs` | 4 |
| `orbit-tui/src/app.rs` lines 5269–5431 | `orbitd` startup checks, mode switching, and wake and unbind confirmations | `app/daemon.rs` | 4 |
| Remaining methods in `orbit-tui/src/app.rs` | Board, rail, search, Live view, and file-list helpers | `app/board.rs`, `app/live.rs`, `app/files.rs` | 4 |
| `orbit-tui/src/v5_adapter.rs` lines 68–128 and 793–1057 | v5 detection, state reading, and stage progress | `adapter/read.rs` | 4 |
| `orbit-tui/src/v5_adapter.rs` lines 129–761 | Role activity, wake-journal snapshot, and Live state | `adapter/live.rs` | 4 |
| `orbit-tui/src/v5_adapter.rs` lines 1058–1711 | Session-record probing for each harness | `adapter/probe.rs` | 4 |
| `orbit-tui/src/v5_adapter.rs` lines 1775–2070 | `execute_handoff` and other writes calling `orbit-actions` | `adapter/mutate.rs` | 4 |
| `orbit-tui/src/v5_adapter.rs` lines 2071–2124 | `execute_start_daemon` and `execute_stop_daemon`, which launch `orbit` subprocesses | `adapter/daemon.rs` | 4 |
| `orbitd/src/transport/tmux.rs` lines 76–112 and 127–134 | `is_known_agent_harness`, `is_bare_shell_command`, `env_ms` | `transport/terminal_common.rs` | 5 |
| `orbitd/src/transport/` `tmux.rs`, `herdr/mod.rs`, `rex/mod.rs` | Duplicated readiness and delivery checks | `transport/terminal_common.rs`; each adapter keeps only its own command calls | 5 |
| `bundle.rs`, `install.rs`, `tmux.rs`, `v5_adapter.rs`, `wizard.rs`, `views/live.rs`, `transport/acp.rs`, `transport/osc.rs` | Hardcoded harness lists | Read `harnesses.json` through the `orbit-core` catalog | 5 |
| `orbitd/src/transport/osc.rs` (pure OSC 7501 rev 0.4 / 7577 wire parser & record types) and `orbitd/src/transport/mod.rs` (`WatchTarget`, `WatchClientRole`, `SeatModel`) | Protocol-level telemetry parser & pure watch descriptor types needed by future `orbit-termd` and `orbit-tui` (`#25`) | `orbit-protocol` (re-exported by `orbitd` so existing paths stay unchanged; harness TUI screen heuristics stay in `orbitd`) | 5 |
| `orbitd/src/transport/native_termd.rs` | Placeholder adapter | Implement as a client of `orbit-termd` (deferred post-`v0.3.7`, see [RFC 0008](0008-native-termd-runtime.md)) | 6 |
| None | VT engine abstraction (`VtEngine`, `Cell`, `StyledSpan`, `TermModes`) | `crates/orbit-vt` (added by [RFC 0008](0008-native-termd-runtime.md); zero Orbit dependencies) | 6 |
| None | `termd` process | `crates/orbit-termd` (deferred post-`v0.3.7`, depends only on `orbit-protocol` and `orbit-vt`) | 6 |

## 7. Duplicate Logic to Merge

### 7.1 Wake Journal (PR 2)

Three places handle `effects.jsonl` independently:

- `orbitd/src/effect_log.rs` uses typed `EffectRecord` values.
- `orbit-actions/src/lib.rs`, from line 742, writes its own path, takes the lock, repairs torn tails, and appends `superseded` records.
- `orbit-tui/src/v5_adapter.rs`, from line 291, reads JSON values itself and infers deferral reasons.

The CLI does not read this file directly; it calls `orbitd::daemon_status`. Unifying journal access in `orbit-core` is feasible. The three readers handle corrupt lines differently, and PR 2 must preserve each existing behavior when consolidating them.

### 7.2 Terminal Safety Checks (PR 5)

tmux, Herdr, and Rex have duplicated readiness checks in `check_readiness` for user drafts, popups, busy state, and two-sample screen stability, and duplicated send-and-verify-Enter logic in `deliver_verified`. These move into `orbitd/src/transport/terminal_common.rs`, preserving the five-layer safety contract in RFC 0005.

Some code is already shared. Screen analysis is mostly centralized in `osc.rs`, `herdr` and `rex` reuse `is_known_agent_harness` and `is_bare_shell_command` from `tmux.rs`, and `env_ms` is identical in all three. Merge only the duplicated flows.

### 7.3 Hardcoded Harness Lists (PR 5)

RFC 0005 listed six hardcoded harness locations at `v0.3.4`: `bundle.rs`, `install.rs`, `tmux.rs`, `v5_adapter.rs`, `wizard.rs`, and `test_assets.py`. At `v0.3.6`, hardcoded lists also exist in `views/live.rs` (line 2007), `transport/acp.rs` (line 1247), and `transport/osc.rs` (line 594), as well as `skills/manifest.json`. PR 5 switches runtime code to the catalog and covers all actual locations, not only the original six.

## 8. Data Growth and SQLite: Baseline State

Orbit's log files grow with communication between agents and with the size of tasks. Retaining archived records makes daily reads and writes smaller, but total disk usage still grows if all original records are kept.

| File under `.orbit/` | Scope | Behavior at `v0.3.6` |
|---|---|---|
| `tasks/<task>/events.jsonl` | One per task | Append-only; writers only repair a torn final line. Handoffs, decisions, state changes, slices, cards, and seat binding read the entire file first. |
| `inbox/<role>.jsonl` | One per role, shared across tasks | Append-only. `orbitd` reads each role's entire inbox on every poll, and appending an inbox message also reads the entire file. |
| `daemon/effects.jsonl` | One per project | Append-only. `orbitd` reads the entire file on every poll and appends wake-state changes. |
| `tasks/<task>/runs/<ticket>/acp_events.jsonl` and `acp.log` | One pair per run | Grow with agent output. Orbit processes do not clean them automatically. `orbit/templates/runs-policy.md` provides only explicit manual cleanup through `/task-cleaner` and states that retention limits never trigger deletion. |

The TUI also rereads the complete effects and inbox files whenever it synchronizes live state. To find the sender of the last handoff, it directly reads the complete `events.jsonl`. TUI Live and `orbit acp logs` read ACP logs incrementally using byte offsets.

- `compact_events` in `orbit-core/src/storage` only appends a `CompactionSummary` event and updates compacted counts in `state.json`. It never shrinks the file. Only tests call it.
- `MAX_JSONL_BYTES` is 32 MiB. It is enforced by the general `read_regular_bytes` function, so it applies to events, inbox, `state.json`, and claims. `effects.jsonl` is not subject to it, and the TUI does not check it when reading events and inbox directly.
- Reading a file larger than 32 MiB returns an error. Writes normally read the existing file first, so subsequent writes also fail. Writes do not check the resulting size before appending, so a single append can push a file over the limit.
- Both polling paths in `orbitd` (`orbitd/src/lanes.rs` lines 342 and 461) use `read_inbox(...).unwrap_or_default()`. If an inbox is oversized, that role's inbox is treated as empty and wakes stop without an error. Daemon status (`orbitd/src/lib.rs` line 121), retirement of old wakes in `orbit-actions` (`lib.rs` line 723), and the TUI (`v5_adapter.rs` line 378) ignore the same error.

At the `v0.3.6` / `v0.3.7-rc.1` baseline, SQLite was used only inside `orbit-index`. Its sole caller was `orbit-cli`, for `orbit index rebuild`, `orbit index status`, `orbit index search`, and `orbit search`, plus the index path reported by `doctor`. `doctor` also warned if an `index.sqlite` file was misplaced inside `.orbit/`. The TUI, `orbitd`, and task state did not use SQLite. The index was built on the first search and remained stale afterward until `orbit index rebuild`. It was also rebuilt if it recovered from a corrupted database. Optional PR A later removed that cache: `orbit search` now scans `.orbit/` directly, and `orbit index` remains only as a one-version deprecation shim.

## 9. Pull Request Sequence

The Windows and first-use fixes landed on `main` at `774cb9d` (`v0.3.7-rc.1`). PR 1, Optional PR A, and PRs 2–5 then landed on `main` in [PR #39](https://github.com/orbit-harness/orbit/pull/39). PR 6 (`orbit-vt` + `orbit-termd`, Wave 2 / `#20`, detailed in [RFC 0008](0008-native-termd-runtime.md)) and Optional PR B (JSONL archiving) remain deferred to post-`v0.3.7` work. PR 2 included the low-risk fix that stopped silently swallowing oversized-inbox `read_inbox` errors.

| Order | PR | Scope | Depends on | Acceptance checks | Risk |
|---|---|---|---|---|---|
| 1 | 1 | Remove `orbit-protocol`'s dependency on `orbit-core`; add CI dependency checks | `v0.3.7` merged | `cargo tree -p orbit-protocol` does not contain `orbit-core`; protocol golden tests pass; serialized output is unchanged | Low. Two definitions of `WireCapabilities` need a test to keep their fields consistent. |
| 2 | Optional A: remove SQLite (landed in PR #39) | Delete `orbit-index` and `rusqlite`; make `orbit search` scan files directly; deprecate `orbit index` for one version | `v0.3.7-rc.1` merged. Done early, before PR 3; between PR 1 and PR 2 | For the same data, search returns the same JSON as the original index; old settings files still load; search works with no optional features | Medium. Changes commands and installation options, so it is separate from the PR 3 split. |
| 3 | 2 | Move shared `v4` functions to `common.rs`; unify `effects.jsonl` definition and access in `orbit-core`; move hardcoded prompts to separate files without changing text | PR 1 | All existing tests pass; the same `effects.jsonl` content is preserved; prompt text is identical | Medium. Consolidating three readers that handle corrupt lines differently could change behavior. |
| 4 | Optional B: archive JSONL (open) | First add characterization tests for current storage, replay, and wake behavior. Then archive old events, inbox, and effects records while retaining originals; set size and age limits for ACP logs of closed tasks; show errors for oversized inboxes | PR 2, which puts wake-journal access in `orbit-core/src/effects.rs` | Tests are added and pass before changing storage behavior; every reader in section 11.2 is updated; crash tests show completed wakes are not resent; repeated `op_id` values do not create new events | High. Changes the `.orbit/` layout; older Orbit versions cannot fully read or safely write archived data. |
| 5 | 3 | Split `orbit-cli`'s `main.rs` by command; move installation code to `setup/`; keep settings in `orbit-core` as `settings.rs` and retain the `orbit_core::install` re-export | PR 2 | Compared with the version before PR 3, `orbit --help` and CLI test output are unchanged; install, update, and uninstall tests pass; builds without the `tui` feature | Medium. `main.rs` is large, and feature conditions are easy to miss while splitting. |
| 6 | #36 | Readable output, interactive task creation and binding, help, and guide | PR 3 | As specified in #36 | Feature change, not a move-only PR. |
| 7 | 4 | Split `orbit-tui`'s `app.rs` and `v5_adapter.rs` | PR 3; can alternate with #36 | TUI snapshots are unchanged | Medium. Most `AppState` fields are public and remain accessible in submodules. Submodules can access private items of their parent, so private methods do not need wider visibility. |
| 8 | 5 | Merge duplicated tmux, Herdr, and Rex safety checks; read harness lists from `harnesses.json` | PR 4 | End-to-end tests for all three transports pass; wake delays and rejection reasons are unchanged | Higher. Changes logic, so it is not combined with moving code. |
| 9 | 6 | Create `orbit-vt` and `orbit-termd`, sync `scripts/check_crate_deps.py`, and implement the `native_termd` adapter | PR 1 and a stable protocol | `orbit-vt` has zero Orbit deps; `termd` depends only on `orbit-protocol` and `orbit-vt` (no task code); `orbitd` can inject wakes through the adapter | New feature, following RFC 0004 and [RFC 0008](0008-native-termd-runtime.md). |

## 10. Relationship to Earlier RFCs

This RFC keeps the historical content of RFCs 0002–0005 readable and annotates the specific parts it amends going forward.

| Earlier RFC | Existing statement | Effect of this RFC |
|---|---|---|
| [RFC 0002](0002-orbit-v03-architecture-and-roadmap.md), sections 2.1 and 2.2, and Slice 2 | `orbit-core` owns the embedded `orbit guide`. The workspace includes optional `orbit-index` to isolate SQLite (`rusqlite`), described as a cache for `orbit-tui`, `orbit-cli`, `orbit-app`, and `orbitd`, including cross-repository search and ready-item queries. `events.jsonl` is described as an append-only tree. The layout summary says the desktop workspace shares `orbit-core` and `orbitd`. | Amends ownership of embedded guidance: `guide.rs` moves to `orbit-cli/src/setup/`, while `bundle.rs` stays in `orbit-core`. Also amends the desktop dependency statement to match RFC 0003: `ui/orbit-app` depends on `orbit-core`, `orbit-actions`, and `orbit-protocol`, not the `orbitd` crate. In `v0.3.6`, only `orbit-cli` used the SQLite index. Optional PR A removed `orbit-index` as a workspace member and replaced the disposable index with direct search. If optional PR B is accepted, normal writes remain append-only, but archiving may replace the active file with a smaller one; complete history remains the union of active and archived records. The single source of truth in `JsonlDir`, read-only viewer rules, and zero-daemon Layer 0 remain unchanged. |
| [RFC 0003](0003-orbit-app-gpui-document-review.md), sections 2 and 3.1 | Clients share `orbit-core`, `orbit-actions`, and `orbit-protocol`; `orbitd` and `termd` are separate servers; the desktop client is an isolated workspace; the root workspace and default builds remain pure Rust. | No change to client roles, process separation, or the order TUI → desktop → mobile. It makes the protocol boundary stricter than RFC 0003 states by removing `orbit-protocol`'s dependency on `orbit-core`. The new `crates/orbit-termd` joins the main workspace with a pure-Rust default; any `libghostty-vt` support remains an optional feature as in RFCs 0004 and 0005. |
| [RFC 0004](0004-native-transport-protocol.md), sections 1, 2, 3, 5, and 7 | `orbit-protocol` reuses `orbit_core::v5::wire`, including `WireCapabilities` and fail-closed handshake behavior. `termd` is a separate runtime, but its crate location is not fixed. Transports live in `orbitd/src/transport/`. The default `fallback_order` places ACP after terminal transports. | Amends the implementation of `WireCapabilities`: `orbit-protocol` defines its own copy, and `orbit-core` keeps its definition, with identical serialized fields and unchanged fail-closed negotiation. Specifies that `termd` lives in `crates/orbit-termd` in the same repository and depends only on `orbit-protocol`. Preserves transports inside `orbitd`, including `native_termd` as a peer of external adapters, and preserves the frozen `WakeTransport` trait and default order. Moves the storage definition of `EffectJournal` from `orbitd` to `orbit-core` without changing `orbitd`'s ownership of wake decisions. |
| [RFC 0005](0005-orbit-v04-optimization-roadmap.md), Pillars 1–3 | Extract terminal safety checks into `terminal_common.rs`; make harness support data-driven through `harnesses.json`; optimize prompts; preserve 100% lossless history in `events.jsonl` and `history.md`; honor the TUI → desktop → mobile priority. | Carries the terminal-check and harness-catalog work into PR 5 and extends the harness inventory to the locations present in `v0.3.6`. PR 2 only relocates prompt text; it does not implement RFC 0005's prompt optimizations. If optional PR B is accepted, lossless event history is preserved across the active file and its archive segments together, rather than entirely within a single `events.jsonl`. The roadmap priority remains unchanged. |

## 11. Open Decisions

Optional PR A (removing SQLite) landed in [PR #39](https://github.com/orbit-harness/orbit/pull/39). Optional PR B (archiving JSONL data) remains deferred and still needs a separate decision and a separate pull request.

### 11.1 Removing SQLite (Optional PR A) — Implemented

PR #39 deleted `crates/orbit-index` and `rusqlite`. The original proposal is retained below as the implementation record.

- Keep `orbit search` by scanning `state.json` and events of all tasks, including closed tasks, and reading archive segments if they exist. Search currently covers tasks, events, and the slices stored in `state.json`. Preserve the JSON fields `kind`, `task_id`, `item_id`, `snippet`, and `ts`, the order of tasks, slices, and events, and the result limits. Also preserve case-insensitive matching and the error for an empty query.
- Direct scans always return current data. This is an intentional behavior change; for the same data, JSON results must match the original index.
- `orbit index` prints a deprecation notice for one version and is removed in the following version. The proposal is to write the notice to standard error and let the transitional `orbit index search` still run a direct search, so existing scripts continue to work.
- Remove the SQLite installation question. Only the text prompts used without the TUI ask it (`orbit-cli/src/main.rs` lines 4006–4009). The TUI wizard does not ask; it only shows whether the SQLite index is enabled in its confirmation summary. Remove that summary item as well.
- Ignore the old `enable_local_index` setting when reading. The settings structure does not reject unknown fields, so after removing the field, old settings files still load, and the next save no longer writes it.
- Accept `orbit install --no-local-index` during the same transition version and print a deprecation notice, then remove it. Do not automatically delete an existing `~/.cache/orbit/index.sqlite` cache database; the uninstall script can still clean the cache directory.
- Update documentation, including doctor output if its index fields are removed.

Affected files, relative to the repository root:

| Files | Change |
|---|---|
| `Cargo.toml`, `Cargo.lock` | Remove the `orbit-index` member, `rusqlite`, and transitive dependencies that are no longer needed. |
| `crates/orbit-index/Cargo.toml`, `crates/orbit-index/src/lib.rs` | Delete the crate; move the search result type and matching rules into the new search code. |
| `crates/orbit-cli/Cargo.toml` | Remove the `orbit-index` dependency and the `index` feature, including from default features. |
| `crates/orbit-cli/src/main.rs` | Change index and search commands and help text; implement direct search; remove the text installation question; handle `--no-local-index`; remove `local_index` from install and update reports. |
| `crates/orbit-cli/src/power.rs` | Remove doctor's `index_cache_path` and `index_cache_exists` report; adjust or retain the warning about `.orbit/index.sqlite`. |
| `crates/orbit-core/src/install.rs` | Remove `enable_local_index` from global settings, install requests, and install reports, while keeping old settings readable. After PR 3, the settings portion is in `settings.rs`. |
| `crates/orbit-tui/src/wizard.rs` | Remove the SQLite index item from the Chinese and English summaries and the related fields passed through the wizard. |
| `crates/orbit-cli/tests/v5_cli_and_index.rs` | Keep search tests and switch them to direct search; remove SQLite rebuild, status, and corruption-recovery tests. |
| `crates/orbit-cli/tests/slice4a_install_init_update.rs`, `crates/orbit-cli/tests/transport_config_and_doctor_e2e.rs` | Update tests for installation guidance, settings, and compatibility with old settings. |
| `docs/getting-started/install.md`, `docs/getting-started/install.zh.md` | Update the minimal-build description. |
| `docs/getting-started/update-uninstall.md`, `docs/getting-started/update-uninstall.zh.md` | Describe the cache directory as potentially containing a cache left by older versions. |
| `docs/reference/cli.md`, `docs/reference/cli.zh.md` | Update `orbit index` and `orbit search`. |
| `docs/reference/configuration.md`, `docs/reference/configuration.zh.md` | Remove the `enable_local_index` setting and update the cache description. |
| `CHANGELOG.md` | Record the removal and deprecation; keep historical entries. |
| `crates/orbit-core/src/lib.rs`, `crates/orbit-core/src/v5/mod.rs` | Comments only mention `rusqlite`; optional cleanup. |

RFC 0002 and RFC 0004 keep their historical design text and now carry RFC 0006 backlinks plus superseded-layout notes. `scripts/uninstall.sh` and `tests/test_install_script.py` can continue to clean the entire cache directory. `project_orbit_index` in `orbit-core` and the corresponding references in `experiments/context-footprint/tier_b_scenarios.py` refer to the Markdown file `ORBIT.md`, which is unrelated to SQLite. Tests that only set `ORBIT_CACHE_DIR` to isolate their environment also need no change.

### 11.2 Archiving JSONL Data (Optional PR B)

Land characterization tests first, after PR 2, covering event IDs, `op_id` replay, branches, stale wakes, cold-resume limits, daemon status, and TUI views. Then add archiving.

When a file reaches a threshold well below 32 MiB, copy old records unchanged to an archive segment and sync it, then atomically replace the active file with a smaller one. Archive segments retain the original bytes. A crash between these steps can leave duplicate records in the archive and the active file; readers that combine history must deduplicate them by ID. Thresholds remain to be decided.

- **Separate checkpoint:** Keep the checkpoint in a separate file, such as `.orbit/tasks/<task>/archive/events.checkpoint.json`, and leave every line of `events.jsonl` as an ordinary event. The current parser, `scan_jsonl_typed`, treats the first line it cannot parse as an ordinary record as corruption: it ignores that line and everything after it, and the next write truncates the file there. Older versions would therefore destroy data if a checkpoint line were inserted into `events.jsonl`. The effects parser has similar torn-tail behavior.
- **Crash consistency across separate files:** Hold the relevant lock. Write and sync the archive segment first, then atomically write the separate checkpoint, then atomically replace the active file. The checkpoint records the archive segments and the last archived records. On open, reconcile any overlap between the checkpoint and the active records before generating new IDs or counts. Read-only opens perform the same reconciliation in memory without modifying files. A missing checkpoint means an unarchived file in the existing format; a checkpoint that refers to a missing archive is an error.
- **Events:** Under the task lock, archive earlier events. Keep recent events and store in the checkpoint the total event count and next sequence number, information needed for `op_id` deduplication, the last handoff, compacted counts, and the list of archive segments. A repeated `op_id` must return the original complete event. The checkpoint can map each `op_id` to an archive location and load that event only for a repeated request. Even a mapping grows with the number of operations; the alternative is to scan archives for every write that carries an `op_id`.
- **Inbox and effects:** Archive only settled wakes (`delivered`, `superseded`, `failed`, `unverifiable`) whose worker has finished. Keep pending wakes that have no effects record, as well as `deferred` and `in_flight` wakes. Acquire the inbox lock first and the effects lock second. While holding both, remove the records from the active inbox and sync it, then remove them from the active effects file. A crash in between leaves only extra effects records and cannot make a completed wake appear pending. `orbitd` reads effects before inbox, so this order is also safe for readers that do not take locks.
- **Non-wake inbox messages:** `handoff` messages have no effects status. Archive them after their task closes.
- **ACP logs:** Apply size and age limits only to closed tasks with no running processes. Compress or archive older logs. Files under `runs/` are currently protected paths, so Orbit itself must perform this operation. `orbit/templates/runs-policy.md` states: "Retention limits never trigger deletion." Whether exceeding a limit may permanently delete logs requires a separate decision and approval; deletion would change that policy.
- **Visible errors for oversized files:** Remove the error suppression described in section 8. Show the file path and size in `orbitd` logs, daemon status, `doctor`, and the TUI, and report the error when a handoff retires old wakes. Provide a recovery path: once an active file exceeds the limit, normal reads fail, so archiving must be able to read such a file in chunks to recover it.

Lock files live in `.orbit/.locks/` separately from data files, so atomically replacing a data file does not invalidate its lock. The inbox lock is currently acquired only inside `append_inbox_internal`; archiving needs an interface that holds the required locks together and uses a fixed lock order.

The following readers would fail or return incorrect results unless updated. Shared read interfaces should distinguish reading the active file from reading full history, so frequent operations read only the active file.

| Location | Failure if unchanged | Required change |
|---|---|---|
| `orbit-core/src/storage/mod.rs`: `next_event_id`; four ID-generation sites in `v5/sessions.rs` | Sequence numbers use `events.len() + 1` and would go backward. Wake IDs are derived from event IDs and could collide. | Compute sequence numbers as the cumulative count in the checkpoint plus the active count; make session code use the same storage interface. |
| `orbit-core/src/storage/mod.rs`: `find_op_id` | An archived `op_id` is not found, and retrying the request writes a duplicate. | If not found in the active file, consult the checkpoint and archives and return the original event. |
| `orbit-core/src/storage/jsonl_dir.rs`: `rollback_event_head`; `storage/mod.rs`: `filter_events` | Cannot roll back to an archived event; following `parent_id` from `branch_head` stops early. | Read archives when historical branches are needed. |
| `orbit-core/src/storage/jsonl_dir.rs`: `scan_jsonl_typed`; effects parsing | An unknown checkpoint line is treated as corruption and can cause truncation on the next write. | Keep checkpoints in separate files. Older versions still cannot see archived history or maintain correct sequence numbers, so upgrade all writers before archiving and document the downgrade limitation. |
| `orbit-core/src/storage/mod.rs`: `apply_compact_events` | Counts only active events, making counts and new summaries inaccurate after repeated archiving. | Preserve cumulative compacted counts. |
| `orbitd/src/lanes.rs`, from line 640: stale-wake check | If the wake's originating event is missing, the check is skipped and an outdated wake may be sent. | Read archives for this check, or do not archive an event while a pending wake refers to it. |
| `orbitd/src/effect_log.rs`: `cold_resume_attempts`; `lanes.rs` line 907 | Cold resumes are counted across all tickets for a task and role. Archiving settled wakes would reset the count and exceed the restart limit. | Store cumulative counts in the checkpoint. Keep attempt counts and deferred records for unsettled tickets in the active file. |
| `orbit-tui/src/v5_adapter.rs`: `last_handoff_actor_role` | Reads `events.jsonl` directly. If the last handoff is archived, the TUI cannot identify the sender and may show two roles as working. | Read the last handoff through `orbit-core`. PR 2 unifies effects reads but does not change this function. |
| `orbit-core/src/v5/projector.rs` | `state.md` shows the latest 20 decisions and the latest 15 handoffs or compaction summaries. These would be incomplete if recent events are of other types. | Keep these recent records in the checkpoint or fill them from archives. |
| `orbitd`, `orbit-actions`, `orbit-tui`: inbox and effects | If inbox records are removed before effects, wakes are not duplicated. Reversing the order would resend the same wake or show it as pending in the TUI. The effects count in daemon status would decrease. | Enforce the archive order. Decide whether daemon status counts only active records or also includes archived counts. |
| `orbit search` | Reading only active events misses matches in old events. | Search across archives as well. |
| `orbit-core/src/v5/acp_events.rs`: `discover_role_runs`; `orbit-cli` `acp logs`; TUI Live | Look only for fixed names `acp_events.jsonl` and `acp.log`. Moved files appear missing or cause a fallback to `acp.log`; offset-based views do not recognize archives. | Make readers recognize archives or clearly report that logs were archived. |
| `orbit-cli/src/power.rs`: `doctor` | Checks only the end of the active `events.jsonl` and would miss a damaged archive. | Check archive segments and checkpoints. |
| `orbit/tools/coord_lib/audit.py` lines 801–813 | Allows only fixed files and subdirectories in a task directory and would warn about new archive files or directories. | Add the archive location to the allowlist. |
| `orbit-core/src/storage/memory.rs` and older Orbit versions | The in-memory implementation must remain consistent with file storage; older versions read only active files. | Update storage conformance tests and document the format change in release notes. |

## 12. Compatibility

- **Move-only PRs 1–4:** CLI commands and flags, JSON output, help output, and all `.orbit/` file formats remain unchanged. Existing Rust paths are retained through re-exports: `v4` re-exports moved shared functions, `orbitd::EffectJournal` re-exports the moved journal, and `orbit_core::install` re-exports `settings.rs`. Prompt text remains byte-for-byte identical.
- **Legacy boards:** `v4` compatibility reads and writes remain in `orbit-core/src/v4/`. Existing v5 files continue to be read without migration.
- **Protocol:** Removing the protocol crate's dependency on core preserves serialized handshake and frame formats, including fail-closed behavior for remote connections.
- **Minimal builds:** Building `orbit-cli` without default features continues to work, and the text installation flow remains available without the TUI.
- **Local-first use:** The stdlib Python helper, manual mode, and CLI and TUI operation without a daemon remain available. Read-only views continue to avoid writes.
- **Human gates:** This RFC does not change trust checks, decision cards, or who may launch and bind agents. No files or task data are cleaned up by the agreed refactor.
- **SQLite removal:** `orbit index` is deprecated for one version. Doctor JSON lost `index_cache_path` and `index_cache_exists`, and install reports lost `enable_local_index`; these are documented exceptions. Existing settings files remain readable.
- **Optional archiving:** Files that have never been archived need no migration. Once a file is archived, older binaries do not see archived records and would compute incorrect event sequence numbers if they write. Stop and upgrade running daemons before enabling archiving. Rollback to an older version requires restoring the active files from their archives. Retained archives allow this restoration.

## 13. Risks

| Risk | Mitigation |
|---|---|
| Moving code changes CLI, JSON, or on-disk behavior unintentionally | Keep PRs 1–4 move-only, use re-exports, and compare outputs against the preceding version. |
| Two `WireCapabilities` definitions drift apart | Add a test comparing serialized values and keep protocol golden tests. |
| Unifying journal readers changes handling of corrupt or torn lines | Preserve existing behavior per caller in PR 2 and test each case. |
| Conditional compilation breaks when splitting the CLI | Build with no default features and with each feature separately. |
| Merging terminal checks weakens wake safety | Require end-to-end tests for tmux, Herdr, and Rex and unchanged delays and rejection reasons. |
| Concurrent `v0.3.7` changes cause conflicts | Merge `v0.3.7` before starting. |
| SQLite removal changes search results or breaks scripts using `orbit index` | Compare search output on identical data and keep a one-version deprecation period. |
| Archiving causes duplicate writes, duplicate wakes, or data loss | Add tests first, use separate checkpoint files and durable write ordering, hold locks in a fixed order, and test crashes between every step. |

## 14. Tests

Existing tests to run throughout the refactor:

- **Protocol:** `crates/orbit-protocol/tests/golden_frames_and_handshake.rs` and `arbitration_and_backpressure.rs`.
- **Storage and actions:** `crates/orbit-core/tests/storage_conformance.rs` and `crates/orbit-actions/tests/handoff_and_wake_regression.rs`.
- **CLI:** `crates/orbit-cli/tests/slice4a_install_init_update.rs`, `v5_cli_and_index.rs`, `v4_parity.rs`, `transport_config_and_doctor_e2e.rs`, and `slice3b_daemon_cli.rs`.
- **TUI:** `crates/orbit-tui/tests/tui_snapshots.rs`, `board_rail_multi_task_sync.rs`, and `stage05_live_tab.rs`.
- **Daemon and transports:** `crates/orbitd/tests/stage01_tmux_wake_e2e.rs`, `herdr_transport_e2e.rs`, `rex_transport_e2e.rs`, `stage04_acp_production.rs`, and `wake_hardening_03e.rs`.
- **Repository assets:** `tests/test_assets.py` and `tests/test_skills_parity.py`.

New checks:

1. The PR 1 dependency check passes on the workspace and fails on a forbidden dependency. Feature builds: `cargo check -p orbit-cli --no-default-features` and separate builds enabling each feature.
2. PR 2 compares prompt files byte for byte with the previous strings and verifies identical journal records before and after consolidation, including corrupt and torn lines.
3. PRs 3 and 4 verify that existing public Rust paths, CLI help, JSON output, and TUI snapshots are unchanged.
4. PR 6 verifies that `cargo tree -p orbit-vt` contains no other Orbit crates, `cargo tree -p orbit-termd` contains no Orbit crates other than `orbit-protocol` and `orbit-vt` (per [RFC 0008](0008-native-termd-runtime.md)), and `orbitd` can deliver a wake through `native_termd`.
5. Optional PR A tests search across closed tasks, slices, and archived events; compares JSON with fixtures from the previous index; loads old settings containing `enable_local_index`; and verifies the deprecation output does not alter JSON on standard output.
6. If optional PR B is accepted, add the characterization tests before archiving. Negative cases must cover repeated `op_id` values after archiving, stable event IDs, suppression of stale wakes whose origin was archived, preservation of cold-resume limits, crashes after each archive write, reads by a concurrent reader, missing archive segments, and oversized inboxes producing a visible error. Verify that active tasks and running writers are never cleaned up and that exceeding an ACP retention limit does not delete logs without approval.

Standard commands for every implementation PR:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v
git diff --check
```
