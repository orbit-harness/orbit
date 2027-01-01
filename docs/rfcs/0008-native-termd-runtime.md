# RFC 0008: Native Terminal Runtime (`orbit-termd`), `orbit-vt`, and `orbit-tui` Agents View

- **Status:** Proposed — Implementation Baseline (Ready for P1.0 Prototype Validation)
- **Tracking Issues:** [#17](https://github.com/orbit-harness/orbit/issues/17) (Umbrella Roadmap) · [#20](https://github.com/orbit-harness/orbit/issues/20) (Native Transport & `termd`) · [#45](https://github.com/orbit-harness/orbit/issues/45) (Unified Seat Status & Wake Handshake — Landed in [PR #46](https://github.com/orbit-harness/orbit/pull/46) & [PR #49](https://github.com/orbit-harness/orbit/pull/49))
- **Base Release:** `v0.3.7-rc.4` (`36b1e65`)
- **Created:** 2026-12-31
- **Related:** [RFC 0003](0003-orbit-app-gpui-document-review.md) (`Orbit-ADE` & Multi-Client Architecture, [#19](https://github.com/orbit-harness/orbit/issues/19)) · [RFC 0004](0004-native-transport-protocol.md) (Native Transport & Multi-Client Control Protocol, [#20](https://github.com/orbit-harness/orbit/issues/20)) · [RFC 0005](0005-orbit-v04-optimization-roadmap.md) (v0.4+ Optimization Roadmap, [#17](https://github.com/orbit-harness/orbit/issues/17)) · [RFC 0006](0006-crate-layout-refactor.md) (Crate Layout Refactor, [#37](https://github.com/orbit-harness/orbit/issues/37) — amended to 8 crates with `orbit-vt`) · [RFC 0007](0007-pluggable-role-registry-and-multi-seat.md) (Pluggable Role Registry & Multi-Seat Roster)

> [!NOTE]
> **Baseline Scope & Multi-Client Invariant**
>
> This RFC locks the implementation baseline for Orbit's **native interactive terminal runtime (`orbit-termd`)**, standalone VT abstraction (**`orbit-vt`**), and embedded **`Agents`** tab inside `orbit-tui`, freeing native agent execution and wake-up from third-party terminal multiplexers (`tmux`, `Herdr`, `Rex`) while preserving them as external peer adapters in `orbitd/src/transport/`.
>
> - **Layer 0 stays zero-daemon:** `termd` starts on demand only when a human creates or binds a native terminal seat.
> - **Built for TUI → Desktop (`orbit-ade`) → Mobile (`orbit-mobile`):** Multi-client channel keying, size-leader eligibility, ordered `RESYNC` barriers, span-encoded scrollback, and UI-agnostic client state are built into P1 so Desktop and Mobile attach cleanly without a protocol redesign.
> - **Empirical items stay open until measured:** Long-term screen sync (`Raw + Dual VT` vs. `Grid Delta`), multi-client Input Lease preemption, narrow mobile viewport UX, Windows ConPTY packaging, and standalone `orbit-client` crate extraction remain open pending P1.0–P1.1 measurements.

---

## 1. Confirmed Scope & Architectural Decisions

| Decision | Confirmed Baseline | Design Impact |
|---|---|---|
| **Native vs. Third-Party Terminals** | `native_termd` is Orbit's built-in interactive runtime; `herdr_pane`, `rex_block`, `tmux_pane` remain third-party peer backends in `crates/orbitd/src/transport/` | No reliance on external terminal communication for native seats; no throwaway `tmux` mux driver inside `orbit-tui` (honoring RFC 0004 §1.2 and RFC 0006 §4.2) |
| **ACP Scope** | Defer expanding ACP to P2; keep existing headless ACP support intact in `orbitd` and `orbit-tui` | Status arbitration uses `ACP > Hook > termd OSC > Screen Heuristic` |
| **`orbit-tui` View & Naming** | Replace the `Live` (`2`) tab in-place with **`Agents` (`智能体`)**; single selected seat in main area + collapsible `Task → Role → Seat` rail + 1-line status bar (v1 no split panes) | Unifies `native_termd` interactive seats, headless ACP transcripts, and external seat status cards under one tab; future split panes only change `orbit-tui` layout |
| **Three-Process Split** | `termd` = Orbit's headless PTY/VT server; `orbit-tui` = thin interactive client; `orbitd` = orchestration & wake scheduler; all three speak `orbit-protocol` only (no PTY between processes) | Closing `orbit-tui` never kills agents; wake scheduling stays strictly inside `orbitd`; `termd` stays 100% task-agnostic |
| **Default `orbit-vt` Backend** | Start P1.0 prototype & pure-Rust default on **`alacritty_terminal 0.26`** (pending full-session CJK/IME/Windows validation); keep `libghostty-vt` optional for P2/Desktop | Pure Rust with zero Zig toolchain (preserves RFC 0006 workspace hygiene); supports reflow, Kitty keyboard modes, DEC 2026 sync output, and DSR/DA query replies |
| **Client Roles & Sizing** | `orbit-tui` attaches as `Interactive` (`Observer` under `--readonly`); `orbitd` stays `Orchestrator`; default headless PTY size `160×48` (configurable) | Preserves existing `orbit-protocol` `ClientRole` enum; `size_leader_eligible: bool` prevents narrow/mobile clients from shrinking desktop PTYs |
| **Prefix Key** | Default `ctrl+]` (`settings.json`: `tui.terminal_prefix`); double-press sends literal `ctrl+]` to the agent | Avoids `ctrl+b` conflicts when nested inside `tmux` or `herdr` |
| **Product Boundary** | `termd` is ADE execution infrastructure, not a general-purpose terminal multiplexer | Core engineering focus stays on cross-harness orchestration, reliable handoff/wake recovery, context hygiene, and evidence-backed review |

---

## 2. System Topology & Decoupled `Terminal / Wake / Status` Planes

`termd` owns reliable terminal execution and multi-client I/O. `orbitd` owns task orchestration, wake scheduling, and crash recovery. Separating **Terminal Backend**, **Wake Backend**, and **Status Backend** lets native agent TUIs run interactively inside `termd` while allowing structured semantic wakes (such as a P1.5 Pi extension `sendUserMessage()` adapter) to bypass PTY keystroke fragility when available, falling back to `termd` PTY injection for all other harnesses (`Claude Code`, `Codex`, generic CLI agents).

```mermaid
flowchart TB
    subgraph Clients["Clients (Thin, Multi-Client)"]
        TUI["orbit-tui (Agents tab, Interactive)"]
        DESK["orbit-ade Desktop (Future, Interactive)"]
        MOB["orbit-mobile (Future, Observer / Scoped Interactive)"]
    end

    subgraph Runtime["Decoupled Local / Remote Daemons"]
        TERMD["termd (Terminal Backend)<br/>PTY, VtEngine, Scrollback, FACTS, Atomic Guard"]
        ORBITD["orbitd (Orchestrator)<br/>state.md, inbox, lanes, EffectJournal, Watchdog"]
    end

    subgraph Planes["Pluggable Wake & Status Planes"]
        WAKE["Wake Backend (orbitd/transport/)<br/>Native API / Pi Ext (P1.5) | termd PTY | External Mux"]
        STAT["Status Backend<br/>.orbit/seat-status/<task>/<seat>.json + OSC 7501/7577"]
    end

    AGENT["Agent Harness Process<br/>(Claude Code / Pi / Codex / OpenCode)"]

    TUI -->|"orbit-protocol (Interactive)"| TERMD
    DESK -.->|"orbit-protocol (Interactive)"| TERMD
    MOB -.->|"orbit-protocol (Observer / size_leader_eligible=false)"| TERMD

    TUI -->|"orbit-core RO / orbit-actions"| ORBITD
    DESK -.->|"orbit-actions / future orbitd.sock"| ORBITD
    MOB -.->|"future orbitd.sock / gateway"| ORBITD

    TERMD -->|"PTY I/O (Human Interactive)"| AGENT
    ORBITD --> WAKE
    WAKE -.->|"Native Extension IPC (P1.5 Pi)"| AGENT
    WAKE -->|"session.inject_wake (Orchestrator)"| TERMD
    AGENT -->|"Hooks / OSC 7501/7577"| STAT
    STAT --> ORBITD
```

| Process | Owns | Must NOT Own | Connection Role |
|---|---|---|---|
| **`termd`** | PTY lifecycle, per-seat `VtEngine`, scrollback + monotonic line indices, `TermModes`, OSC 7501/7577 bypass parser + capability reply, atomic injection guard, `op_id` result table, multi-client arbitration & credit backpressure | Tasks, `.orbit/` reads/writes, `state.md`, wake scheduling/retry policy, UI layout | Server (`termd.sock` / Named Pipe / `connect` stdio) |
| **`orbit-tui`** | `Agents` tab UI, collapsible seat rail, Navigation/Terminal/Copy modes, key/paste/mouse encoding, local `VtEngine` mirror + `ratatui::Buffer` rendering, client-side scrollback viewport | PTYs, external mux (`tmux`/`herdr`/`rex`) client drivers, wake scheduling | `interactive` (`observer` when `--readonly`) |
| **`orbitd`** | `state.md` / `state.next`, inbox, per-seat lanes & backoff, `EffectJournal`, [`watchdog.rs`](../../crates/orbitd/src/watchdog.rs) status arbitration, crash/stall detection, `WakeTransport` adapters | PTY ownership, VT screen state, client UI layout | `orchestrator` |

**Lifecycle:** On first native seat creation or bind, `orbit` CLI or `orbit-tui` checks the resolved `termd` endpoint and spawns `termd` detached on demand, waiting for readiness. Exiting `orbit-tui` only disconnects; agents keep running in `termd`. After all seats exit and remain idle past a grace window, `termd` may self-exit. In P1, `termd` owns PTYs directly; `orbit-pty-holder` (surviving `termd` restarts per RFC 0004 §4.3) is deferred to P2.

---

## 3. `termd` Internals: `SeatActor`, Non-Blocking `PtyWriter`, and `AutoInputTxn`

Each seat is owned by one `SeatActor` task that serializes all PTY state mutations (`HumanInput`, `Paste`, `AutoInput`, `Resize`, `PtyOutput`, `Attach`, `Detach`, `ChildExited`, `Terminate`). Blocking OS reads and writes execute on dedicated off-loop threads so a stuck agent never freezes `Ctrl+C`, output draining, or timers.

```rust
// crates/orbit-termd/src/seat.rs (design baseline)
pub struct ClientSlotKey {
    pub conn_id: u64,
    pub channel_id: u32,
}

pub struct SeatActor {
    term_id: TermId,
    generation: u64,                     // Incremented on process restart; enforced in P1
    labels: SeatLabels,                  // orbit_task_id, seat_key, session_id, harness
    master: Box<dyn MasterPty + Send>,   // portable-pty 0.9
    child: Box<dyn Child + Send + Sync>,
    child_pid: Option<u32>,
    vt: Box<dyn VtEngine>,
    arb: SessionArbitrator,              // Keyed by ClientSlotKey
    size: PtySize,
    modes: TermModes,
    auto_input: Option<AutoInputTxn>,
    op_results: OpResultTable,           // (generation, op_id) -> OpOutcome (bounded FIFO)
    pty_writer: PtyWriterHandle,         // Dedicated writer thread + cancelable bounded queue
}
```

### 3.1 PTY Creation & Hook Environment Isolation
1. Open PTY via `portable_pty::native_pty_system().openpty(size)` using requested `(cols, rows)` or headless default `160×48` (configurable), and spawn the agent directly as the PTY root process.
2. Inject environment variables:
   - `TERM=xterm-256color`, `COLORTERM=truecolor`
   - `ORBIT_SEAT_KEY`, `ORBIT_TASK_ID`, `ORBIT_SESSION_ID`
   - `ORBIT_TERMD_TERM_ID=<term_id>` and `ORBIT_TERMD_GENERATION=<generation>`
3. **Explicitly unset inherited external-mux variables:** `TMUX_PANE`, `TMUX`, `REX_BLOCK`, `HERDR_PANE_ID`, and **`HERDR_SESSION`**.
   - At `main@36b1e65`, [`crates/orbit-cli/src/commands/hook.rs`](../../crates/orbit-cli/src/commands/hook.rs) (`handles()`, lines 107–130), [`orbit/adapters/hooks/pi/orbit-seat-status.ts`](../../orbit/adapters/hooks/pi/orbit-seat-status.ts) (`detectPaneHandle()`, lines 14–22), and [`orbit/adapters/hooks/opencode/orbit-seat-status.js`](../../orbit/adapters/hooks/opencode/orbit-seat-status.js) (`detectPaneHandle()`, lines 12–20) read `TMUX_PANE`, `REX_BLOCK`, `HERDR_PANE_ID`, and `HERDR_SESSION`. All three must check `ORBIT_TERMD_TERM_ID` first (emitting `termd://<term_id>`) so launching `termd` from inside `tmux`, `Herdr`, or `Rex` never misroutes hooks to an outer pane.

### 3.2 Output Reader & Non-Blocking `PtyWriter` Semantics
- **Reader Thread:** One blocking reader thread per seat reads up to `64 KiB` per syscall and posts `SeatMsg::PtyOutput(Bytes)`. `SeatActor` feeds bytes to `VtEngine`, runs bypass OSC parsing (`facts.rs`) to update `FACTS` and emit any terminal/OSC 7501 replies, and fans out `DATA_OUT` per client credit (never blocking PTY reads for a slow client).
- **Dedicated Writer Thread (`crates/orbit-termd/src/writer.rs`):** `SeatActor` never calls blocking `Write::write_all` on its Tokio task. It submits tagged write jobs (`WriteJob { job_id, kind: Human | PriorityCtrlC | AutoText | AutoCr | QueryReply, bytes, deadline }`) to a bounded queue drained in bounded chunks (e.g. `4 KiB`), checking cancellation between chunks:
  - `Completed`: All bytes written before `deadline`.
  - `CanceledBeforeWrite`: Preempted while still queued (`0` bytes written). Does **not** poison `op_id` as prompt residue.
  - `TimedOutPartial { bytes_written }`: Some or unknown bytes entered the PTY kernel buffer before `deadline`. Actor marks `op_id` as **`Uncertain`**, retains it in `op_results`, and **forbids automatic retry**.
  - **Late-Completion Guard:** If a blocked OS `write()` unblocks *after* `SeatActor` already timed out `job_id`:
    1. The writer thread checks cancellation and **immediately discards remaining unwritten chunks** of that job.
    2. `SeatActor` ignores late completion notifications for any finalized `job_id` — a timed-out `AutoText` never transitions into `PendingEnter` and never emits a delayed `\r`.
- **Priority `Ctrl+C`:** `HumanInput` containing `0x03` cancels any queued/in-progress `AutoText`/`AutoCr`, jumps ahead of queued auto-input/query replies, and writes immediately. On Unix, if the PTY kernel buffer remains unwritable past a short threshold (e.g. `250 ms`), `termd` provides a `SIGINT` fallback to the foreground process group (`tcgetpgrp` / `killpg`).

### 3.3 `AutoInputTxn` State Machine (Pre-Write vs. Post-Write & Fixed `PendingEnter` Recheck)

```rust
pub enum AutoInputState {
    Reserved,              // Guard passed, op_id reserved, 0 bytes written
    WritingText,           // AutoText job submitted to PtyWriter
    PendingEnter,          // Text fully written; non-blocking settle timer (default 150 ms) active
    Written,               // Text (+ \r if submit_cr) fully written (wire: "delivered")
    CanceledBeforeWrite,   // Preempted before any byte hit PTY (wire: "canceled_before_write" / deferred)
    AbortedAfterTextWrite, // Human input / busy / modal arrived during PendingEnter; \r withheld; op_id retained (wire: "aborted")
    Uncertain,             // Partial write, write timeout, or ambiguous I/O; op_id retained; NO auto-retry (wire: "uncertain")
}
```

1. **Non-blocking `tokio::select!` loop:** During `WritingText` and `PendingEnter`, `SeatActor` continues handling `PtyOutput`, `Resize`, `Attach`/`Detach`, `HumanInput`, and `ChildExited` (never `sleep().await` inline).
2. **Human Priority (Split Pre-Write vs. Post-Write):**
   - If `HumanInput` or `Paste` arrives while `AutoText` has **`0` bytes written**, cancel the queued job (`CanceledBeforeWrite`), do not poison `op_id`, and write the human input immediately.
   - If `HumanInput` or `Paste` arrives **after text bytes were written** (`WritingText` with `bytes_written > 0` or `PendingEnter`), cancel pending `\r`, mark `op_id` as **`AbortedAfterTextWrite`** (`aborted`, retained in `op_results`, never auto-retried), notify attached clients so `orbit-tui` displays a brief toast (*"Auto-wake aborted; check prompt for partial text"*), and write the human input immediately.
3. **Fixed `PendingEnter` Expiry Re-Check:**
   - Because `termd` itself just wrote the unsubmitted wake prompt into the agent's input box, **do NOT run generic `screen_has_unsent_draft` or `OSC 7577 draft_non_empty` at `PendingEnter` expiry** (doing so would self-abort every `submit_cr: true` wake).
   - At `deadline` (150 ms default, configurable), re-check **only**:
     1. Liveness (`Live` and not `seat_agent_exited`),
     2. Generation unchanged,
     3. Not busy/blocked (`seat_status` and `OSC 7501`),
     4. No interactive confirmation/modal dialog (`has_interactive_modal_prompt`),
     5. Zero `HumanInput`/`Paste` arrived since `Reserved`.
   - If all pass → enqueue `AutoCr` (`\r`); upon `Completed` → `Written` (`delivered`). Otherwise → `AbortedAfterTextWrite` (`aborted`).
4. **Concurrent & Duplicate Requests:** A second `AutoInput` arriving while `auto_input.is_some()` returns `busy_deferred` without recording its `op_id`. Duplicate `op_id` returns `duplicate_op` with its recorded `OpOutcome`.

### 3.4 Resize Coalescing & Process Cleanup
- **Resize:** Serialized in `SeatActor` with `50 ms` coalescing; honored only from the current Size Leader. With no `size_leader_eligible` interactive client attached, retain the last leader size (or initial default `160×48`).
- **Exit & Terminate:** On `ChildExited`, record `exit_code`/`signal`, fail any in-flight `auto_input` with `exited`, broadcast `event.session_exited`, and retain final screen + scrollback until `session.terminate` or seat unbind/retire. `session.terminate` sends `SIGHUP`/`SIGTERM` → grace period → `SIGKILL` and cleans up the process tree.

---

## 4. `orbit-vt` & Rendering Pipeline

`crates/orbit-vt` is a standalone crate with **zero Orbit dependencies** exposing its own owned types (`VtEngine`, `ScreenSnapshot`, `Cell`, `StyledSpan`, `TermModes`) so callers never couple to underlying VT crate internals.

```rust
// crates/orbit-vt/src/lib.rs
pub trait VtEngine: Send {
    fn feed_bytes(&mut self, bytes: &[u8]);
    fn resize(&mut self, cols: u16, rows: u16);
    fn size(&self) -> (u16, u16);
    fn reset(&mut self);                                          // Required for RESYNC / reconnect
    fn snapshot_cells(&self, scroll_offset: usize) -> ScreenSnapshot;
    fn read_history_spans(&self, start_abs_line: u64, rows: u16) -> HistoryPage;
    fn plain_text_viewport(&self) -> Vec<String>;                 // Fast zero-style text for screen guards
    fn scrollback_len(&self) -> usize;
    fn history_end_line(&self) -> u64;                            // Monotonic absolute line counter
    fn cursor_pos(&self) -> (u16, u16, bool);                     // col, row, visible
    fn dirty_rows(&mut self) -> Vec<u16>;
    fn modes(&self) -> TermModes;
    fn render_ansi_snapshot(&self) -> Vec<u8>;                    // Visible viewport + SGR/cursor/alt-screen redraw
    fn take_responses(&mut self) -> Vec<u8>;                      // DSR / DA / OSC 10-11 replies (termd writes to PTY)
    fn stop_sync(&mut self);                                      // DEC 2026 sync-output timeout release
}
```

### 4.1 Key Engine & Rendering Rules
1. **Default Backend (`alacritty_terminal 0.26`):** Pure Rust, reflow on resize, Kitty keyboard tracking, DEC 2026 sync output (`stop_sync`), and DSR/DA query responses (`Event::PtyWrite`), with `2.15 ms` vs. `3.72 ms` (`vt100 0.18`) on initial `221 KB` capture tests. `vt100 0.18` lacks reflow, Kitty keyboard, DEC 2026, and query responses and is dropped as a primary candidate; `wezterm-term` remains a pure-Rust backup if `alacritty_terminal` hits a concrete CJK/IME/ConPTY blocker; `libghostty-vt` stays an optional P2/Desktop feature so the root workspace remains pure Rust.
2. **Grapheme-Safe `Cell`:** Store primary `char` + optional zero-width tail (or compact grapheme string) rather than a single `char` so ZWJ emojis, variation selectors (`⚠️`, `⚡`), and Nerd Font glyphs render cleanly without dropping combining marks or drifting columns in `ratatui::Buffer`.
3. **Wide CJK, Default Colors, Cursor, Clipping:** Skip continuation cell after writing column 1 of a wide CJK glyph (replace clipped half-cells at viewport edge with space); map default fg/bg to `ratatui::Color::Reset`; place host cursor at agent cursor only in `Terminal passthrough` mode with `scroll_offset == 0`; when the TUI viewport is smaller than the logical PTY size, clip top-left and display actual logical size in the status bar without shrinking the PTY unless this client is Size Leader and explicitly resizes.
4. **Headless Terminal Queries & OSC Forwarding:**
   - Only `termd` writes `vt.take_responses()` (DSR/DA/OSC 10-11) **and** [`OSC_7501_CAPABILITY_REPLY`](../../crates/orbit-protocol/src/osc.rs) (`OSC 7501 ; ? ST`) back to the PTY so headless agents start and emit structured status with zero attached clients.
   - `facts.rs` also extracts `OSC 52` (clipboard copy), `OSC 9`/`777` (notifications), and `OSC 8` (hyperlinks) into `FACTS`/events so cell-rendered clients (`orbit-tui`, Desktop, Mobile) preserve them.
   - `termd` runs a server-side DEC 2026 timeout timer calling `vt.stop_sync()`; `orbit-tui` keeps its independent 150 ms render hold.
5. **Scrollback Stitching, Span Encoding & `RESYNC` Barrier:**
   - `termd` tracks a monotonic `history_end_line: u64` for lines scrolled off the primary screen and returns it atomically with the `vt_render` snapshot on `session.attach`.
   - Scrolling up past local client scrollback fetches older rows on demand via `session.read_screen(term_id, start_abs_line, rows)`, returning **run-length `StyledSpan` rows** (`Vec<{ text, fg, bg, attrs }>`) rather than per-cell JSON (10–20× smaller for local IPC and Mobile cellular links), plus `earliest_available_line` and `truncated`.
   - On credit exhaustion resync, `termd` sends an ordered **`RESYNC` frame (`0x0B`)** carrying `{ history_end_line, cols, rows, modes, generation }` immediately before the fresh `DATA_OUT` snapshot. The client calls `local_vt.reset()`, resets its stitch boundary to `history_end_line`, and replays the snapshot.
6. **Render Throttling (`orbit-tui`):**
   - `termd_client` feeds `DATA_OUT` into the local `VtEngine` off the main UI reducer and raises a coalesced `TerminalDirty` tick at most every **16 ms** (~60 fps), switching to **immediate redraw** within **32 ms** after human keystrokes.
   - Non-selected seats do not attach to `DATA_OUT`; their rail indicators update from Channel-0 `event.facts_changed`.

---

## 5. `orbit-protocol` Wire Contract & Multi-Client Arbitration

Reuses [`crates/orbit-protocol`](../../crates/orbit-protocol/src/lib.rs) with capability-gated additive extensions (no v2 protocol fork).

### 5.1 Unified Endpoint Resolution (`crates/orbit-protocol/src/endpoint.rs`)
Pure, side-effect-free `resolve_termd_endpoint(platform, env: &EndpointEnv) -> Result<TermdEndpoint, EndpointError>` shared by `termd`, `orbitd`, `orbit-tui`, and `orbit-cli`:

| Priority | Source | Result |
|---|---|---|
| 1 | `ORBIT_TERMD_SOCKET` (non-empty) | Exact value (path on Unix, pipe name on Windows) |
| 2 | `transport.backends.native_termd.socket` (global settings only) | Configured endpoint (propagated on `termd` launch) |
| 3 | Platform default (RFC 0004 §3.1) | Linux: `$XDG_RUNTIME_DIR/orbit/termd.sock` (fallback `$ORBIT_HOME` / `$HOME` → `~/.cache/orbit/run/termd.sock`)<br>macOS: `~/Library/Application Support/orbit/termd.sock`<br>Windows: `\\.\pipe\orbit-termd-<user-sid>` (per-user DACL) |

- Replace [`native_termd.rs`](../../crates/orbitd/src/transport/native_termd.rs)'s local `$ORBIT_HOME/.local/state/orbit/termd.sock` path with `resolve_termd_endpoint`.
- Upgrade `NativeTermdTransport::probe()` from `sock.exists()` (fails on stale Unix sockets and Windows Named Pipes) to a short-timeout connect + `ping`/`hello` check.
- Update `NativeTermdTransport::watch_target()` to emit platform-correct endpoints (`unix://...` or `pipe://...`) and support `WatchClientRole::Interactive`.

### 5.2 Protocol & Arbitration Extensions
1. **New Frame Kind `0x0B` (`RESYNC`, S → C, `channel_id >= 1`):** JSON `{ history_end_line, cols, rows, modes, generation }` ordered immediately before a resync `DATA_OUT` snapshot.
2. **Multi-Client `SessionArbitrator` Fixes ([`arbitration.rs`](../../crates/orbit-protocol/src/arbitration.rs)):**
   - Key `clients` and Size Leader ownership by `(conn_id: u64, channel_id: u32)` instead of bare `channel_id: u32` (fixing multi-client `channel_id = 1` collisions across connections).
   - Add `#[serde(default = "default_true")] pub size_leader_eligible: bool` to `SessionAttachParams` and `AttachedClient` so narrow/mobile clients elevated to `Interactive` can send `DATA_IN` without ever becoming Size Leader or shrinking the PTY.
   - Split `evaluate_automatic_input` (which currently records `op_id` as `Delivered` before writing to PTY at `arbitration.rs:380-388`) into `reserve_automatic_input(...)` and `finalize_automatic_input(op_id, OpOutcome)` (`Written` / `Aborted` / `Uncertain` / `CanceledBeforeWrite`).
   - Add `AutoInputContext { screen_has_unsent_draft, screen_has_modal_prompt, seat_agent_exited, seat_status: Option<ExternalSeatStatus>, injection_in_progress, expected_generation: Option<u64> }`.
3. **Pure Screen Heuristics in `orbit-protocol` (`crates/orbit-protocol/src/screen_guard.rs`):**
   - Move pure string-based `has_unsent_draft_for_harness(&str, Option<&str>)` and `has_interactive_modal_prompt(&str)` out of [`crates/orbitd/src/transport/osc.rs`](../../crates/orbitd/src/transport/osc.rs) into `orbit-protocol` (with zero `orbit-core` dependency) and re-export them from `orbitd/src/transport/osc.rs`, preserving a single source of truth across `termd`, `tmux`, `herdr`, and `rex` without violating `scripts/check_crate_deps.py`.
4. **Control RPC Additions ([`rpc.rs`](../../crates/orbit-protocol/src/rpc.rs)):**
   - Define `SessionInjectWakeParams` (`term_id`, optional `expected_generation`, `AutomaticInputPayload` with optional `seat_status`).
   - Extend `InjectWakeStatus` with `SeatAgentExited`, `Uncertain`, `Aborted`, `CanceledBeforeWrite`, `GenerationMismatch`, plus optional `recorded_status` on `DuplicateOp`.
   - Register `session.read_screen` (`Interactive`, `Observer`) and `session.get_op_result` (`Orchestrator`) in `role_allows_method`.
   - Add capability flags: `seat_status_guard`, `scroll_view`, `term_modes`, `resync_barrier_v1`, plus reserved hooks `input_owner` and `grid_delta`.
   - Define wire `TermModes` DTO in `orbit-protocol` (converted at the boundary by `termd` and `orbit-tui` so `orbit-protocol` never depends on `orbit-vt`).
5. **`orbitd` `DeliveryStatus` & `EffectStatus` Mapping:**
   - `delivered` / `duplicate_op(written)` → `DeliveryStatus::Delivered` → `EffectStatus::Delivered`
   - `busy_deferred` / `draft_wait_deferred` / `canceled_before_write` → `DeliveryStatus::DraftWaitDeferred` → `EffectStatus::Deferred` (400 ms → 5 s backoff; immediate retry on idle event)
   - `uncertain` / `duplicate_op(uncertain)` → `DeliveryStatus::FailedClosed { reason: "termd_write_uncertain" }` → `EffectStatus::Unverifiable` + Human Gate Decision Card (**never auto-retry**)
   - `aborted` / `duplicate_op(aborted)` → terminal non-retried interruption (`FailedClosed { reason: "aborted_by_human" }` without opening a failure gate card)
   - `exited` / `seat_agent_exited` / `generation_mismatch` → `DeliveryStatus::FailedClosed` (crash/rebind recovery)

---

## 6. `orbit-tui` Integration (`Agents` Tab & Input Router)

### 6.1 Replacing `Live` with `Agents` (`智能体`)
- Rename the `Live` (`2`) tab label in [`crates/orbit-tui/src/i18n.rs`](../../crates/orbit-tui/src/i18n.rs) to **`Agents` / `智能体`** (preserving key `2` and existing navigation).
- Reuse the collapsible `Task → Role → Seat` sidebar tree in [`crates/orbit-tui/src/views/live.rs`](../../crates/orbit-tui/src/views/live.rs) and dispatch the main pane by selected seat transport:
  - `TransportKind::NativeTermd` → live embedded `terminal_view` attached to `termd` (`Interactive`, or `Observer` when `--readonly`).
  - `TransportKind::Acp` → existing structured ACP transcript + foldable tools + inline `[PERM]` approvals.
  - External (`tmux_pane`, `herdr_pane`, `rex_block`, `external_card`) → existing seat status, wake countdown, and `orbit watch` action.
- Disable interactive `Terminal passthrough` under `orbit tui --inline` with a clear status note (alt-screen agent TUIs cannot share an 18-row inline viewport).

### 6.2 Input Modes & Host Terminal Plumbing
| Mode | Key Routing | Enter / Exit |
|---|---|---|
| **Navigation** (default) | `orbit-tui` chrome: seat rail, tab switching (`Board` / `Agents` / `Files` / `Diff`), modals, collapse rail | Press `ctrl+]` (or `Enter` on a native seat) → `Terminal passthrough` |
| **Terminal passthrough** | Keys encoded per explicit `TermModes` → `DATA_IN`; host paste → `Paste` | `ctrl+]` then `Esc` → `Navigation`; double `ctrl+]` sends literal `ctrl+]` to agent |
| **Copy / Scrollback** | Client-local `scroll_offset`, search, text selection + OSC 52 copy; new output anchors reading position (`↓ N new`) | `ctrl+]` then `[` → `Copy`; `q` or `Esc` → jump to bottom & exit |

**Host terminal plumbing updates required at `main@36b1e65`:**
1. Wire `EnableBracketedPaste` / `DisableBracketedPaste` into [`crates/orbit-tui/src/terminal.rs`](../../crates/orbit-tui/src/terminal.rs) (`enter`, `suspend`, `resume`, `restore_terminal_state`, and panic hook).
2. Forward `Event::Paste(String)` in [`crates/orbit-tui/src/runtime.rs`](../../crates/orbit-tui/src/runtime.rs) as `AppEvent::Paste(String)` (currently dropped in `_ => {}`).
3. Encode keys strictly from `TermModes` (application cursor SS3, Kitty keyboard flags when enabled, xterm fallback); wrap paste with `ESC[200~ ... ESC[201~` only when `modes.bracketed_paste` is true.
4. **UI-Agnostic `termd_client.rs`:** Keep `orbit-tui/src/termd_client.rs` strictly free of `ratatui`, `crossterm`, and `AppState` imports so extracting `crates/orbit-client` for `ui/orbit-app` or mobile FFI is a clean move.

---

## 7. Hooks, Crash/Stall Detection & 3-Stage Wake Ack (Synced to `main@36b1e65`)

Issue #45 and PR #49 already landed [`crates/orbit-core/src/v5/seat_status.rs`](../../crates/orbit-core/src/v5/seat_status.rs) (task-scoped `.orbit/seat-status/<task>/<role>-<slot>.json`), [`crates/orbitd/src/watchdog.rs`](../../crates/orbitd/src/watchdog.rs), and Claude Code / Pi / Codex / OpenCode hook adapters. Remaining P1 updates:

1. **`termd` Hook Attribution:** Update `hook.rs`, `orbit-seat-status.ts`, and `orbit-seat-status.js` to prioritize `ORBIT_TERMD_TERM_ID` → `termd://<id>` and validate `ORBIT_TERMD_GENERATION` against the active seat instance.
2. **Harness-Specific Hook Normalization:** Preserve [`hook.rs`](../../crates/orbit-cli/src/commands/hook.rs)'s existing Claude `Notification` filtering (`permission_prompt` / `elicitation_dialog` → `Blocked`, `idle_prompt` → `Idle`, other informational types ignored) and narrow the `None` fallback per harness so non-permission notifications never false-block.
3. **`SeatStatusSource::Termd`:** Add `Termd` to `SeatStatusSource` between `Hook` and `Probe` (`Acp(4) > Hook(3) > Termd(2) > Probe(1) > Daemon(0)`).
4. **Crash & Stall Detection:** For `native_termd` seats, `termd`'s child exit event + root PID liveness are authoritative crash signals; stall detection continues via `watchdog.rs` (15–30 s debounce after idle/compact without handoff or decision card, surfacing `stalled` / `stalled after compact` for human intervention without infinite auto-retry).
5. **Explicit 3-Stage Wake Ack Visibility:** Keep the three wake stages distinct across `EffectJournal`, `SeatRuntimeStatus`, and UI badges:
   - **`Written`** (`termd` wrote prompt + `\r` to PTY; `EffectStatus::Delivered`)
   - **`Active`** (`watchdog.rs` observed hook/OSC `Working`/`Blocked` with `updated_at >= delivered_at` → `acked_ticket_id`)
   - **`Claimed / Progressed`** (task-level board event/handoff/state transition past `delivered_event_id`)
   - Unacked wakes after the 15–30 s grace window show `unacked` and never auto-re-inject.

---

## 8. Cross-Seat Communication, Atomic Wake & P1.5 Semantic Wake

### 8.1 Atomic Wake Guard Order Inside `SeatActor` (`session.inject_wake`)
1. **Role:** Caller must be `Orchestrator`.
2. **Liveness & Generation:** Return `exited` if child exited; `seat_agent_exited` on Unix bare-shell exit; `generation_mismatch` if `expected_generation` differs from `self.generation`.
3. **Idempotency:** If `(generation, op_id)` exists in `op_results`, return `duplicate_op` with its recorded `OpOutcome` (`written` / `uncertain` / `aborted`).
4. **Busy (prioritized over draft):** If `require_idle` and (`seat_status ∈ {Working, Blocked}` OR `OSC 7501 ∈ {working, blocked}` OR `auto_input.is_some()`), return `busy_deferred`.
5. **Draft & Modal:** If `require_empty_draft` and (`OSC 7577 draft_non_empty` OR `now - last_human_input_ms < quiet_window_ms` OR `screen_has_unsent_draft` OR `screen_has_modal_prompt`), return `draft_wait_deferred`.
6. **Reserve & Write Text:** Reserve `op_id` (`Reserved` → `WritingText`); write bytes verbatim (bracketed-paste wrapped iff `modes.bracketed_paste`; single-line compaction remains `orbitd`'s decision). Never modify `last_human_input_ms` or `FOCUS`.
7. **Settle & Submit `\r`:** If `submit_cr == true`, wait `150 ms` non-blocking (`PendingEnter`). Re-check liveness, generation, busy/blocked, modal prompt, and zero human input (**not** generic empty-draft). Pass → write `\r` → `Written` (`delivered`); fail → `AbortedAfterTextWrite` (`aborted`); write timeout/partial → `Uncertain` (`uncertain`, no auto-retry).

*`orbit wake --force` skips steps 4–5 only; it always enforces liveness, generation, and idempotency.*

### 8.2 P1.5 Decoupled Semantic Wake Spike (Pi Extension `sendUserMessage()`)
- After P1 `termd` PTY wake is proven across harnesses, validate an optional Pi extension wake backend (`pi.sendUserMessage()` via [`orbit-seat-status.ts`](../../orbit/adapters/hooks/pi/orbit-seat-status.ts)) for Pi seats hosted inside `termd`.
- Promotion requirements: respect Pi's live idle and editor draft state, preserve `op_id` idempotency, and fall back seamlessly to `termd` PTY injection if the extension channel is unavailable.

---

## 9. Multi-Client Roadmap Readiness (`orbit-ade` Desktop & `orbit-mobile`)

| Requirement | Desktop / Mobile Need | Built Into P1 Now (Low Cost) | Deferred to P2 / W3–W4 |
|---|---|---|---|
| **Remote Transport Agnosticism** | SSH/WSL Desktop & Tailscale/WSS Mobile cannot use local Unix sockets | Write `termd/src/server.rs` over generic `AsyncRead + AsyncWrite` (not hardcoded to `interprocess`) | `orbit-termd connect` stdio bridge; WSS/Tailscale remote gateway |
| **Multi-Client Attach & Sizing** | Desktop (`180×55`) + TUI (`120×38`) + Mobile (`45×30`) attached concurrently | `(conn_id, channel_id)` keying + `size_leader_eligible: bool` on `session.attach` | Input Owner / Input Lease preemption policy |
| **Cellular / Slow-Link Resync** | Mobile backgrounding & 60 fps spinners exhaust credit windows | Ordered `RESYNC` (`0x0B`) frame + span-encoded `session.read_screen` rows | Optional `grid_delta` or server-side `coalesce_ms` throttled observer |
| **`orbitd` Control Plane** | Mobile & remote Desktop have no local `.orbit/` filesystem | Keep `termd` task-agnostic; keep `orbit-protocol` framing reusable for `orbitd` | `orbitd.sock` Control RPC + scoped remote auth tokens (`board:read`, `decision_card:answer`, `termd:observe`) |
| **Shared Client SDK** | Avoid duplicating reconnect/credit/framing logic across clients | Keep `orbit-tui/src/termd_client.rs` 100% free of `ratatui`/`crossterm`/`AppState` | Extract `crates/orbit-client` when `ui/orbit-app` starts |

---

## 10. Windows ConPTY Engineering & Day-1 Test Matrix

- **IPC:** `interprocess` Named Pipe `\\.\pipe\orbit-termd-<user-sid>` with current-user-only DACL.
- **PTY (P1):** `portable-pty 0.9` system ConPTY backend; `master.resize` serialized inside `SeatActor`; best-effort process-tree cleanup on `terminate`.
- **PTY (P2 if needed):** Optional `windows-sys` `platform/windows.rs` for bundled `conpty.dll` and race-free `CREATE_SUSPENDED` + `KILL_ON_JOB_CLOSE` Job Object binding.
- **Crash Detection:** Strictly child exit event + root PID liveness — never treat `cmd.exe`/`pwsh.exe` tool subprocesses as bare-shell exit.
- **Day-1 Verification Matrix (Win 10 22H2 / Win 11 / Win Server 2022):** attach/detach/re-attach fidelity, agent survives `orbit-tui` exit, `inject_wake` + `op_id` dedup + `PendingEnter` abort, CJK IME + bracketed paste + modifier keys, resize coalescing, `terminate` process-tree cleanup, tool subprocess non-false-crash, Named Pipe cross-user ACL rejection.

---

## 11. Crate & Module Layout (Amends RFC 0006 to 8 Crates)

Adding standalone `crates/orbit-vt` alongside `crates/orbit-termd` expands the main workspace from 6 crates (`main@36b1e65`) to **8 crates** (amending RFC 0006's planned 7-crate total). `orbit-termd` depends only on `orbit-protocol` and `orbit-vt`; `orbit-tui` still never depends on `orbitd`.

```text
crates/
  orbit-core/
    src/v5/seat_status.rs         # Existing: add SeatStatusSource::Termd
  orbit-protocol/
    src/endpoint.rs               # New: pure resolve_termd_endpoint()
    src/screen_guard.rs           # New: pure draft/modal heuristics (moved from orbitd/osc.rs)
    src/arbitration.rs            # Updated: (conn_id, channel_id), size_leader_eligible, Reserve/Finalize
    src/frame.rs                  # Updated: RESYNC (0x0B), TermModes DTO, generation
    src/rpc.rs                    # Updated: SessionInjectWakeParams, read_screen, get_op_result
  orbit-vt/                       # New crate (zero Orbit deps)
    src/lib.rs                    # VtEngine trait, grapheme-safe Cell, StyledSpan, TermModes
    src/alacritty.rs              # Default pure-Rust backend (alacritty_terminal 0.26)
  orbit-termd/                    # New binary crate (deps: orbit-protocol, orbit-vt)
    src/main.rs                   # Startup, detached daemonize, endpoint bind, peer UID/DACL check
    src/server.rs                 # Generic AsyncRead+AsyncWrite connection loop, hello, channels
    src/seat.rs                   # SeatActor, AutoInputTxn, resize coalescing
    src/writer.rs                 # Dedicated non-blocking PtyWriter + cancelable queue + Ctrl+C lane
    src/facts.rs                  # OSC 7501/7577/52/9/777 bypass parser + 7501 capability reply
    src/platform/unix.rs          # SO_PEERCRED / LOCAL_PEERCRED, tcgetpgrp, process-group kill
    tests/fake_agent_tui.rs       # Deterministic Fake Agent TUI for fault & race injection
  orbit-tui/
    src/termd_client.rs           # New: UI-agnostic async orbit-protocol client (future orbit-client)
    src/terminal_view.rs          # New: local VtEngine mirror + direct ratatui::Buffer painting
    src/input_router.rs           # New: Navigation / Terminal / Copy modes + ctrl+] prefix
    src/terminal.rs               # Updated: EnableBracketedPaste / DisableBracketedPaste
    src/runtime.rs                # Updated: Event::Paste + coalesced TerminalDirty draw scheduling
    src/views/live.rs             # Updated: Agents tab main pane dispatch (termd | ACP | external)
  orbitd/
    src/transport/native_termd.rs # Updated: live Orchestrator client, ping probe, inject_wake mapping
    src/transport/osc.rs          # Updated: re-export pure screen heuristics from orbit-protocol
    src/watchdog.rs               # Existing: integrate termd liveness/OSC facts into seat status
  orbit-cli/
    src/commands/hook.rs          # Updated: read ORBIT_TERMD_TERM_ID & generation
```

When `crates/orbit-vt` and `crates/orbit-termd` are created, update [`scripts/check_crate_deps.py`](../../scripts/check_crate_deps.py) in the same PR:

```python
ALLOWED_NORMAL_ORBIT_DEPS = {
    ...
    "orbit-vt": set(),
    "orbit-termd": {"orbit-protocol", "orbit-vt"},
    "orbit-tui": {"orbit-core", "orbit-actions", "orbit-protocol", "orbit-vt"},
}

STRICT_ALL_KINDS_ORBIT_DEPS = {
    "orbit-protocol": set(),
    "orbit-vt": set(),
    "orbit-termd": {"orbit-protocol", "orbit-vt"},
}
```

---

## 12. Phased Implementation Plan & Acceptance Gates

### Phase P1.0 — Prototype Validation & Fake Agent TUI
- Create `crates/orbit-vt` with `alacritty_terminal 0.26` (`render_ansi_snapshot`, `take_responses`, `stop_sync`, grapheme-safe `Cell`).
- Build deterministic **Fake Agent TUI** binary simulating DSR/DA/OSC 7501 capability probes, slow/blocked stdin (full PTY buffer), mid-settle busy & confirmation modal flips, high-throughput output bursts, CJK/Emoji, and alt-screen redraws.
- Validate headless startup, full work sessions, CJK IME, wide chars, and resize reflow on Linux/macOS + Windows ConPTY with `Claude Code`, `Pi`, and `Codex`.
- **Gate:** Lock default `VtEngine` backend and `RESYNC` + `VtEngine` trait before wiring `orbit-tui`.

### Phase P1.1 — Minimal `termd` + `orbit-tui` `Agents` Tab
- Land `orbit-protocol` extensions (`endpoint.rs`, `screen_guard.rs`, `(conn_id, channel_id)` arbitration, `size_leader_eligible`, `RESYNC`, `Reserve`/`Finalize`, `read_screen`, `get_op_result`) + `scripts/check_crate_deps.py` update.
- Land hook isolation (`ORBIT_TERMD_TERM_ID` + stripping `HERDR_SESSION`) in `hook.rs`, Pi, and OpenCode adapters.
- Implement `crates/orbit-termd` (`server.rs`, `seat.rs`, `writer.rs`, `facts.rs`, Unix + Windows Named Pipe/ConPTY).
- Connect `orbitd/src/transport/native_termd.rs` (`Orchestrator` client, real `probe()`, `Uncertain`/`Aborted` mapping).
- Wire `orbit-tui` `Agents` tab (`termd_client.rs`, `terminal_view.rs`, `input_router.rs`, `EnableBracketedPaste`, `Event::Paste`, 16 ms / 32 ms render coalescing, scrollback with `↓ N new`).
- **Acceptance Gates (Fake Agent TUI + Real Harnesses):**
  1. Closing `orbit-tui` leaves agents alive; re-attach restores screen and scrollback stitch cleanly.
  2. Background seats retain full `160×48` size; `size_leader_eligible: false` interactive attach never shrinks PTY.
  3. Two simultaneous clients attach to the same `term_id` without `channel_id` collision; stalled slow observer triggers `RESYNC` without delaying fast interactive client.
  4. `PendingEnter` succeeds (no self-abort on own prompt), cancels cleanly pre-write, aborts without `\r` on post-write human input, and never auto-retries `Aborted` or `Uncertain`.
  5. Blocked PTY write times out to `Uncertain`, discards late-completing chunks, and still delivers priority `Ctrl+C`.
  6. Launching `termd` from inside `tmux`/`herdr`/`rex` attributes all hooks to `termd://<term_id>`, and stale `generation` wakes/hooks are rejected.

### Phase P1.5 — Decoupled Semantic Wake Spike
- Prototype Pi extension `sendUserMessage()` wake backend for Pi seats hosted in `termd`, benchmarking against PTY injection while preserving draft/busy safety and PTY fallback.

### Phase P2 — Multi-Client Hardening, Desktop & Mobile Foundations
- `orbit-termd connect` stdio bridge (SSH/WSL/Tailscale) and `orbit-pty-holder` restart continuity.
- Windows ConPTY hardening (`windows-sys` Job Object / bundled `conpty.dll` if needed).
- Optional `libghostty-vt` Cargo feature and `crates/orbit-client` extraction for `ui/orbit-app`.
- `orbitd.sock` Control RPC + scoped remote auth tokens + unified remote gateway for `orbit-mobile`.
- Optional `orbit-tui` split panes (client layout only) and full ACP convergence.

---

## 13. Open Empirical Verification Items

| Topic | Candidates | Measurement Criteria |
|---|---|---|
| **Long-Term Screen Sync** | Raw `DATA_OUT` + Dual VT (P1 baseline) vs. Single VT + `grid_delta` | CPU, memory, cellular bandwidth, and alt-screen/scroll-region fidelity across TUI / Desktop / Mobile |
| **Multi-Client Input Ownership** | Shared interactive (P1) vs. Input Owner / Input Lease with timeout | Ergonomics and recovery when Desktop + TUI + Mobile are simultaneously attached |
| **Mobile Narrow Viewport** | Fixed desktop PTY + pan vs. cursor-following viewport vs. structured triage cards | Readability and steering ergonomics on phone screens |
| **Windows ConPTY Packaging** | System ConPTY (P1) vs. bundled `conpty.dll` + `CREATE_SUSPENDED` Job Object (P2) | Win 10 22H2 / Win 11 / Server 2022 matrix pass rate |
| **Client SDK Extraction Timing** | UI-agnostic module in `orbit-tui` (P1) → `crates/orbit-client` | Extract once second client (`ui/orbit-app` or mobile FFI) begins |
