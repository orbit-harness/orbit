# Herdr Transport API Boundary & Protocol Reference (`herdr_pane`)

This document defines the exact integration boundary between Orbit (`orbitd` / `orbit-cli`) and the **Herdr** terminal workspace manager (`herdr.dev`), based on Herdr's machine-readable socket API schema (`herdr api schema --json`) and empirical verification against a live isolated local Herdr server.

> **Tracked Baseline (Update on Herdr Upgrades)**
> - **Verified Date:** `2026-12-26`
> - **Herdr CLI / Server:** `herdr 0.7.4` (`channel: stable`, `protocol: 16`, `schema_version: 1`)
> - **Seat Model:** `InteractiveTerminal` (`WatchTarget::ExternalCommand`)
> - **Transport Ownership:** Strictly inside `crates/orbitd/src/transport/` (never inside `orbit-tui` or `orbit-app`).

---

## 1. Architectural Boundary: CLI vs. Socket API

Herdr runs a per-session background server over a local Unix socket (`~/.config/herdr/herdr.sock` for the default session, or `~/.config/herdr/sessions/<name>/herdr.sock` for named sessions):

1. **Public CLI (`herdr [--session <name>] <subcommand> ...`) — Primary v1 Integration Surface for `orbitd`:**
   - **Read-only probes never auto-start a server:** Verified empirically that `herdr status --json` and `herdr session list --json` cleanly report `"running": false` without launching a server.
   - **JSON Envelope Contract:** Structural commands (`pane list`, `pane get`, `pane process-info`, `agent list`) wrap payloads in `{"id": "cli:...", "result": { ... }}`, while error replies print `{"error": {"code": "...", "message": "..."}, "id": "..."}` to stderr with non-zero exit code.
   - **Plain-Text Output Contract:** `herdr pane read <pane_id> ...` prints raw terminal text/ANSI directly to stdout (NOT JSON).
2. **Direct Socket RPC / `events.subscribe` — Phase 2 Optimization:**
   - Herdr protocol `16` exposes `events.subscribe` and `pane.wait_for_output` over its Unix socket; Orbit keeps `orbit-tui` and `orbit-app` decoupled via `crates/orbit-protocol` (`termd`) and typed `WatchTarget::ExternalCommand`.

---

## 2. Resource Identity & Handle Contract

| Concept | Herdr Identifier | Orbit Seat Mapping (`sessions.json`) |
|---|---|---|
| Session (default) | `default` (`HERDR_SESSION` unset) | `handle = "herdr://<pane_id>"` (e.g. `herdr://w1:p1`) |
| Session (named) | `<name>` (`$HERDR_SESSION`) | `handle = "herdr://<session>/<pane_id>"` (e.g. `herdr://demo/w1:p1`) |
| Pane ID | `w1:p1` (`$HERDR_PANE_ID`) | Required target for all `herdr pane ...` commands |
| Stable Terminal ID | `term_<hex>` (`pane.terminal_id`) | Metadata only — **NOT** accepted by `herdr pane get/read/send-text` |
| Foreground / Shell PID | `process_info.foreground_processes[0].pid` (fallback `shell_pid`) | `pid` |
| Working Directory | `pane.foreground_cwd` / `foreground_processes[0].cwd` / `pane.cwd` | `cwd` |

### Key Identity Rules (Empirically Verified)
- **Pane environment variables inside Herdr:** `HERDR_ENV=1`, `HERDR_PANE_ID=w1:p1`, `HERDR_TAB_ID=w1:t1`, `HERDR_WORKSPACE_ID=w1`, `HERDR_SOCKET_PATH=...`, plus `HERDR_SESSION=<name>` when running in a named session.
- **`pane_id` vs. `terminal_id`:** `herdr pane get`, `pane process-info`, `pane read`, `pane send-text`, and `pane send-keys` **require `pane_id`** (`w1:p1`); passing `terminal_id` (`term_...`) returns `pane_not_found`.
- **Session flag placement:** `--session <name>` MUST appear BEFORE the subcommand (`herdr --session demo pane get w1:p1`). Omit `--session` when targeting `"default"`.

---

## 3. Exact API Boundary by `WakeTransport` Method

### 3.1 `probe(&self, cfg)` — Availability & Version Check
- **Commands:**
  1. `herdr status --json` → extracts `client.version`, `client.protocol`, `server.running`, `server.protocol`.
  2. `herdr session list --json` → enumerates all sessions (`default` + named) and counts running sessions (`running == true`).
- **Behavior:** Never starts a server. Reports `available: true` when at least one Herdr server session is running (or when inside `$HERDR_PANE_ID`), and `available: false` with the installed CLI version when Herdr is installed but no server is running.

### 3.2 `discover_seats(&self, cfg)` — Zero-Flag `orbit bind` Discovery
- Enumerate all `running: true` sessions from `herdr session list --json`.
- For each running session, call `herdr [--session <name>] pane list` → `result.panes[]`, and enrich each pane via `herdr [--session <name>] pane process-info --pane <pane_id>` for `pid` and `foreground_processes`.
- Mark `is_current = true` when `pane_id == $HERDR_PANE_ID` and the session matches `$HERDR_SESSION` (defaulting to `"default"`).

### 3.3 `check_readiness(&self, ctx)` — Multi-Layer Safety Gate

#### Layer 1 — Pane Metadata, Scrollback Guard & Bare-Shell Guard
- **Commands:**
  - `herdr [--session <name>] pane get <pane_id>` → `result.pane`
  - `herdr [--session <name>] pane process-info --pane <pane_id>` → `result.process_info`
- **Rules:**
  - Non-zero exit (`pane_not_found`) → `FailedClosed { reason: "herdr_pane_unreachable" }`.
  - Binary missing / timeout → `FailedClosed { reason: "herdr_unavailable" }`.
  - `pane.scroll.offset_from_bottom > 0` → `Deferred` (`herdr_scrolled_back=true`) — user is scrolled up viewing scrollback (Herdr equivalent of tmux copy-mode).
  - `process_info.foreground_processes.is_empty() && process_info.shell_pid.is_none()` → `FailedClosed { reason: "seat_offline" }`.
  - Seat declares a known agent harness (`pi`, `antigravity`, `claude-code`, `codex`, etc.) AND foreground process(es) are bare shells (`zsh`, `bash`, `sh`, `fish`, etc.) → `FailedClosed { reason: "seat_agent_exited" }`.

#### Layer 2 — Native Herdr Agent Status (`pane.agent_status`)
- Herdr tracks `agent_status ∈ {"idle", "working", "blocked", "done", "unknown"}` via its built-in agent integrations (`herdr pane report-agent`).
- If `agent_status ∈ {"working", "blocked"}` → `Deferred` (`herdr_agent_status_busy=true`, surfacing `agent` and `agent_status`).
- If `agent_status ∈ {"idle", "done"}` → marks `has_settled_agent_status = true` (skips Layer 4 stability sleep while still enforcing Layer 3 `draft_wait`).

#### Layer 3 — Screen Capture `draft_wait` & TUI Busy Heuristics
- **Command:** `herdr [--session <name>] pane read <pane_id> --source recent-unwrapped --lines 64 --format text`
- Run Orbit's shared `parse_osc_prompt_state()`, `has_unsent_draft()`, and `has_tui_busy_indicator()`.

#### Layer 4 — 2-Sample Screen Stability Check
- Verified empirically: `pane.revision` remained `0` during active shell output streaming, whereas 2-sample `pane read` diff detected streaming reliably (`STREAMING_DIFF_DETECTED=true`).
- When `!has_settled_agent_status && !osc.saw_ready_signal`, sleep `ORBIT_HERDR_STABILITY_MS` (default `250ms`, `0` disables), re-read, and defer (`pane_streaming=true`) if normalized lines changed.

### 3.4 `deliver_verified(&self, ctx, readiness)` — Wake Injection & Verification
1. Compact prompt via `truncate_single_line(&ctx.prompt_text, 280)`.
2. Send literal text (**WITHOUT `--`** — see §4 quirk):
   ```sh
   herdr [--session <name>] pane send-text <pane_id> "<safe_prompt>"
   ```
3. Sleep `ORBIT_HERDR_SUBMIT_DELAY_MS` (default `150ms`), then press Enter:
   ```sh
   herdr [--session <name>] pane send-keys <pane_id> enter
   ```
4. Post-submit verification (`ORBIT_HERDR_VERIFY_DELAY_MS`, default `250ms`, `0` skips):
   - Re-read `herdr [--session <name>] pane read <pane_id> --source recent-unwrapped --lines 64 --format text`.
   - If `prompt_contains_unsent_text(&after, "[Orbit wake task=<id>")`, send **at most ONE** follow-up `pane send-keys <pane_id> enter` (never re-type prompt text).

### 3.5 `watch_target(&self, seat, cfg)` — Live Same-Session Watching
- **Inside the same Herdr session (`$HERDR_ENV == "1"` and matching session):**
  - Query `pane get <pane_id>` for `tab_id` → return `WatchTarget::ExternalCommand` invoking `herdr [--session <name>] tab focus <tab_id>`.
- **Outside Herdr (or targeting a different Herdr session):**
  - Named session → `herdr session attach <session>`
  - Default session → `herdr` (attaches to the persistent default session)

---

## 4. Known Gaps, Edge Cases & Invariants to Track

| Area | Behavior / Limitation in Herdr `0.7.4` (`protocol: 16`) | Orbit Mitigation |
|---|---|---|
| **`pane send-text` rejects `--` separator** | Passing `--` before text types literal `-- ` into the pane; passing leading-dash text directly works. | Never pass `--` to `herdr pane send-text`; pass `<pane_id> <safe_prompt>` directly (and Orbit wake prompts always start with `[Orbit wake ...`). |
| **`pane_id` vs `terminal_id`** | `herdr pane ...` commands reject `term_...` IDs with `pane_not_found`. | Always store and pass `pane_id` (`w1:p1`) in seat handles (`herdr://[<session>/]<pane_id>`). |
| **`pane.revision` during streaming** | `pane.revision` stayed `0` while shell output streamed in live testing. | Do not rely on `pane.revision` for streaming detection; always use 2-sample `pane read` diff. |
| **Raw OSC 7501 vs. `report-agent`** | Herdr does not map raw OSC 7501 into `pane.agent_status`; it uses `herdr pane report-agent` / built-in integrations. | Check both `pane.agent_status` AND shared screen/OSC heuristics. |
| **`pane focus` is directional** | `herdr pane focus` accepts `--direction left\|right\|up\|down`, not a target `pane_id`. | Use `tab focus <tab_id>` inside the same Herdr session and `session attach <name>` / `herdr` outside. |
| **Ambient `HERDR_SOCKET_PATH` / `HC_TERMINAL_SOCKET` env vars** | Panes inside Herdr inherit `HERDR_SOCKET_PATH=~/.config/herdr/herdr.sock` and `HC_TERMINAL_SOCKET=...`, which override `HOME`. Isolated tests overriding only `HOME` would talk to (and `server stop`) the host's live Herdr server. | Any isolated Herdr test MUST clear and override `HERDR_SOCKET_PATH`, `HC_TERMINAL_SOCKET`, `XDG_CONFIG_HOME`, and `XDG_STATE_HOME` into its temp dir, and assert `status.server.socket` stays under that temp dir before calling `server stop`. |
| **Unknown fields forward-compat** | Future protocol revisions (`> 16`) may add fields to `PaneInfo` / `PaneProcessInfo`. | Use `#[serde(default)]` and never `deny_unknown_fields` on Herdr JSON structs. |

---

## 5. Protocol Drift & Revision Tracking Log

| Date | Herdr CLI / Server | Protocol | Verified Methods / Findings |
|---|---|---|---|
| `2026-12-26` | `herdr 0.7.4` | `16` | Initial empirical verification against isolated local server: `status --json`, `session list --json`, `pane list`, `pane get`, `pane process-info --pane`, `pane read --source recent-unwrapped --lines 64 --format text`, `pane send-text` (no `--`), `pane send-keys enter`, `pane report-agent`, `scroll.offset_from_bottom`, named `--session <name>` flag placement, and streaming diff detection. |
