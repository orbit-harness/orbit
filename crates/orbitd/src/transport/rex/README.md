# Rex Transport API Boundary & Protocol Reference (`rex_block`)

This document defines the exact integration boundary between Orbit (`orbitd` / `orbit-cli`) and the **Rex** terminal multiplexer (`com.superlogical.rex`), based on official Rex documentation ([CLI Reference](https://www.superlogical.com/rex/docs/reference/cli), [Server API](https://www.superlogical.com/rex/docs/automate/server-api), [Events](https://www.superlogical.com/rex/docs/reference/events), [Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status)) and empirical verification against a live local Rex server.

> **Tracked Baseline (Update on Rex Upgrades)**
> - **Verified Date:** `2026-12-26`
> - **Rex CLI / Server:** `rex 1.0.1` (`commit fd6318a2a8b1`, `api_revision: 31`, supports `0..=31`)
> - **Rex Desktop App:** `Rex 1.0.2` (macOS, `kind: "app"`)
> - **Seat Model:** `InteractiveTerminal` (`WatchTarget::ExternalCommand`)
> - **Transport Ownership:** Strictly inside `crates/orbitd/src/transport/` (never inside `orbit-tui` or `orbit-app`).

---

## 1. Architectural Boundary: CLI vs. Control API vs. Data Stream

Rex runs a persistent background server over a per-user Unix socket (on macOS: `~/Library/Application Support/rex/server.sock`, peer UID verified) and exposes two layers:

1. **Public CLI (`rex ...`) — Primary v1 Integration Surface for `orbitd`:**
   - Stable, self-locating (discovers local socket or `-S <host>` remote server automatically), supports `--json`, `--timeout <duration>`, and **`--autostart=false`**.
   - **Critical Invariant:** Orbit probes (`probe`, `discover_seats`, `check_readiness`, `watch_target`) MUST pass `--autostart=false` so read-only checks never silently launch a background Rex server when Rex is installed but unused.
2. **Server Control API (`rex api call ...` / `rex block call ...`) — Structured Terminal Introspection:**
   - Dynamically documented by the connected server (`rex api list --json`, `rex api describe <method> --json`).
   - Provides rich structured JSON (`com.superlogical.terminal.process`, `program_status`, `modes`, `input_mode`, `format`, `write`) that avoids fragile screen scraping wherever possible.
3. **Raw Data Connection (`data.connect` / `rex.data.bytes.v1`) — Out of Scope for `orbitd`:**
   - Used by interactive terminal clients (Rex Mac/iOS) to stream live VT bytes. Orbit's UI clients (`orbit-tui`, `orbit-app`) remain decoupled via `crates/orbit-protocol` (`termd`) and typed `WatchTarget::ExternalCommand` — they never connect to Rex sockets directly.

---

## 2. Resource Identity & Handle Contract

| Concept | Rex Identifier | Orbit Seat Mapping (`sessions.json`) |
|---|---|---|
| Session (workspace) | `session:<uuid>` | Stored in handle or resolved via `rex block inspect` / `rex whoami --json` |
| Tab (window) | `window:<uuid>` | Queried on demand for `WatchTarget` (`session.select`) |
| Terminal Pane (block) | `block:<uuid>` (`$REX_BLOCK`) | `transport = "rex_block"`, `handle = "rex://<block_id>"` (or raw `block:<uuid>`, optional `@<server>` suffix for remote `-S`) |
| Foreground / Child PID | `process.foreground.pid` / `process.child.pid` | `pid = process.foreground.pid` (fallback `child.pid`) |
| Working Directory | `process.foreground.cwd` (fallback `child.cwd`) | `cwd` |

### Key Identity Rules (Empirically Verified)
- **`$REX_BLOCK`** identifies the current terminal pane inside a Rex terminal and can also be passed to **`-s <block_id>`** for session-scoped commands because Rex resolves a block's owning session from its full block ID.
- **Session Scoping is Mandatory for Multi-Session / Daemon Calls:** Real Rex `1.0.1` rejects bare `-b <block_id>` or positional `block inspect <block_id>` when `REX_BLOCK` is unset or points to a different session (`Error: block target "<block>" not found`). Orbit MUST pass **`-s <block_id>`** (or `-s <session_id>`) on every block-targeted command (`block inspect`, `block call`, `capture`, `send`, `send-key`, `focus`).
- **`rex block inspect -s <BLOCK> <BLOCK> --json`** takes `<BLOCK>` as a **positional argument** (NOT `-b`).
- **`rex block call`**, **`rex capture`**, **`rex send`**, and **`rex send-key`** take **`-s <BLOCK> -b <BLOCK>`**.
- Always use **full IDs** (`block:01a2...`, `session:01a2...`); short IDs and labels can collide across sessions.

---

## 3. Exact API Boundary by `WakeTransport` Method

### 3.1 `probe(&self, cfg)` — Availability & Version Check
- **Command:** `rex --autostart=false --timeout 2s whoami --json`
- **Success fields used:** `rex_version`, `api_revision`, `endpoint`, `pid`, `session_count`, optional `block_id` / `session_id` (when running inside Rex).
- **Fallback (binary installed, server stopped):** `rex version` confirms CLI presence (`available: false`, detail explains server is not running; never auto-starts server).
- **Minimum API Revision Gate:** Require `api_revision >= 31` for guaranteed `com.superlogical.terminal.program_status` and `process` schemas (degrade gracefully or warn if older).

### 3.2 `discover_seats(&self, cfg)` — Zero-Flag `orbit bind` Discovery
- **Current pane fast-path:** If `$REX_BLOCK` is set, inspect it with:
  1. `rex --autostart=false block inspect -s "$REX_BLOCK" "$REX_BLOCK" --json` (confirms `creator_name == "com.superlogical.terminal"` and retrieves `session_id` / `window_id` / `label`),
  2. `rex --autostart=false block call -s "$REX_BLOCK" -b "$REX_BLOCK" process` (extracts `foreground.pid`, `foreground.cwd`, `foreground.name`).
- **All-session discovery:**
  - `rex --autostart=false ls --json` → `sessions[].{session_id, label}`
  - For each session: `rex --autostart=false block ls -s <session_id> --json --short=false` → `blocks[]` filtered to `creator_name == "com.superlogical.terminal"` and `placement != "closed"`.
  - *(Verified quirk: `rex block ls -A --json` is rejected by Rex `1.0.1` with `Error: rex block ls --json requires one session. Pass -s SESSION`.)*

### 3.3 `check_readiness(&self, ctx)` — Multi-Layer Safety Gate

Rex exposes significantly richer structured state than `tmux`. Readiness MUST evaluate these layers in strict order:

#### Layer 1 — Process Liveness & Bare-Shell Guard (`com.superlogical.terminal.process`)
- **Command:** `rex --autostart=false --timeout <t> block call -b <block_id> process`
- **Verified Response Schema:**
  ```json
  {
    "last_exit": null,
    "child": { "pid": 32767, "name": "login", "path": "/usr/bin/login" },
    "foreground": { "pid": 33342, "name": "node", "argv0": "node", "cwd": "/path/to/repo" },
    "ancestors": [ { "pid": 32774, "name": "zsh", "argv0": "-zsh" } ],
    "home": "/Users/..."
  }
  ```
- **Rules:**
  - Command returns `not_found` / `session_not_found` → `FailedClosed { reason: "rex_block_unreachable" }`.
  - `last_exit != null` → `FailedClosed { reason: "seat_offline" }`.
  - Seat declares an agent harness (`pi`, `antigravity`, `claude-code`, `codex`, etc.) AND `foreground.name` (or `argv0`) is a bare shell (`zsh`, `bash`, `sh`, `fish`, `dash`, `nu`, `pwsh`) → `FailedClosed { reason: "seat_agent_exited" }` (never inject wake prompts into a bare shell!).
  - Intentional shell seats (`harness: None`) are permitted when `foreground` is a shell.

#### Layer 2 — Terminal Input & Screen Mode Guard (`input_mode`, `modes`)
- **`com.superlogical.terminal.input_mode` (Unix):** Returns `{"echo": bool, "canonical": bool, "signals": bool}` (returns `not_found` on Windows — treat as optional).
  - If `echo == false && canonical == true` (e.g., password / sudo / secret prompt) → `Deferred` (`rex_no_echo_prompt`) — never inject wake text into a hidden credential prompt!
- **`com.superlogical.terminal.modes`:** Returns `{"screen": "primary" | "alternate", "modes": [...]}` (does not wake an idle terminal). Useful for recognizing full-screen TUIs (`alternate`) and `bracketed_paste` (mode `2004`).

#### Layer 3 — Native OSC 7501 Program Status (`com.superlogical.terminal.program_status`)
- **Command:** `rex --autostart=false --timeout <t> block call -b <block_id> program_status`
- **Verified Response Schema:**
  ```json
  {
    "records": [
      {
        "id": "task/1",
        "state": "working",
        "progress": 42,
        "app": "orbit-spike",
        "effective_app": "orbit-spike",
        "kind": "permission",
        "msg": "Running tests",
        "updated_at": "2026-12-26T18:10:03.497389+08:00",
        "owner": { "pid": 33809, "name": "zsh" }
      }
    ]
  }
  ```
- **Rules:**
  - If any record has `state ∈ {"working", "blocked"}` → `Deferred` (`rex_program_status_busy`, surfacing `kind` and `msg`).
  - **Observed Caveat (Empirical Spike):** If a user shell does not emit `OSC 133;A` prompt markers, a `working` record owned by the shell PID can persist after a one-shot command exits. When `record.owner.pid` exists, cross-check against `process.foreground.pid` / `ancestors`: for real agent harnesses (`pi`, `claude`, `agy`), the agent updates its own record to `idle`/`done` or exits (which clears `working`/`blocked`). Treat any active `working`/`blocked` record whose `owner.pid` matches a live process in the pane as authoritative busy.
  - If `records` explicitly reports `state ∈ {"idle", "done", "error"}` with no `working`/`blocked` records, we still run Layer 4 `draft_wait` (OSC 7501 does not track unsent human draft text!), and may skip Layer 5's 2-sample streaming delay.

#### Layer 4 — Screen Capture `draft_wait` & TUI Busy Heuristics (`rex capture`)
- **Command:** `rex --autostart=false --timeout <t> capture -b <block_id> --trim --unwrap`
  - Always pass `--trim --unwrap` so soft-wrapped lines at 80 columns do not split prompts or wake markers across visual lines.
  - Note: `rex capture` prints the full scrollback (up to 64 MiB); read/slice only the trailing tail lines (e.g., last 64 lines) in `orbitd` to keep parsing O(1) and bounded.
  - Run Orbit's shared `has_unsent_draft()` (Pi bordered `│` input box, `agy`, Claude Code `❯`, Codex, shells) and `has_tui_busy_indicator()` (Braille spinners, `⚙ WORKING`, `Esc to interrupt`).

#### Layer 5 — 2-Sample Screen Stability Check
- When `program_status.records` is empty (agent does not emit OSC 7501), sample `rex capture -b <block_id> --trim --unwrap` a second time after `ORBIT_REX_STABILITY_MS` (default `250ms`, `0` disables).
- Compare normalized bottom screen lines: if changed → `Deferred` (`pane_streaming=true`). Verified empirically: Python streaming loop produced `STREAMING_DIFF_DETECTED=true` cleanly across a 350ms gap.

### 3.4 `deliver_verified(&self, ctx, readiness)` — Wake Injection & Verification
1. Compact prompt via `truncate_single_line(&ctx.prompt_text, 280)` (single-line, bounded).
2. Send literal text (never interprets key names or layout):
   ```sh
   rex --autostart=false --timeout <t> send -b <block_id> "<safe_prompt>"
   ```
   *(Prefer passing via `--` or stdin when text starts with `-` so CLI flag parsing cannot misinterpret it!)*
3. Sleep settle delay (`ORBIT_REX_SUBMIT_DELAY_MS`, default `150ms`), then press Enter:
   ```sh
   rex --autostart=false --timeout <t> send-key -b <block_id> enter
   ```
   *(Alternative: `block.event` with `{"type":"paste","payload":{"text":"..."}}` followed by `send-key enter` if bracketed paste is needed for multi-token TUIs; empirically `rex send` + `rex send-key enter` worked cleanly on first try.)*
4. Post-submit verification (`ORBIT_REX_VERIFY_DELAY_MS`, default `250ms`, `0` skips):
   - Run `rex capture -b <block_id> --trim --unwrap` (tail lines) and check `prompt_contains_unsent_text(tail, "[Orbit wake task=<id>")`.
   - If still sitting unsent in the input box, send **at most ONE** follow-up `rex send-key -b <block_id> enter` (never re-type prompt text).

### 3.5 `watch_target(&self, seat, cfg)` — Live Same-Session Watching
Rex has two complementary watch actions depending on whether a desktop Rex client app is connected:

1. **Connected GUI App (`rex --autostart=false client ls --json` finds `info.kind == "app"` & `connection_state == "connected"`):**
   - Note: each client entry exposes **`client_id`** (not `id`), e.g. `client:01a2ab61-...`.
   - Resolve `session_id` and `window_id` from `rex --autostart=false block inspect -s <block_id> <block_id> --json`.
   - Return:
     ```rust
     WatchTarget::ExternalCommand {
         cmd: rex_bin,
         args: vec![
             "-C", app_client_id, "do", "session.select",
             format!("session_id={session_id}"),
             format!("window_id={window_id}"),
         ],
         label: format!("Switch Rex app ({app_label}) to session {session_label} ({block_id})"),
     }
     ```
2. **Fallback (no GUI client connected, or headless CLI focus):**
   - Return `WatchTarget::ExternalCommand` invoking `rex focus -s <session_id> <block_id>` (or `rex focus -s <block_id> <block_id>` if `session_id` was not queried).

---

## 4. Known Gaps, Edge Cases & Invariants to Track

| Area | Behavior / Limitation in Rex `1.0.1` (`api_revision: 31`) | Orbit Mitigation |
|---|---|---|
| **Copy-mode detection** | `pane.copy_mode.*` is client-side in Rex Mac; the server does **not** expose a `pane_in_mode` flag like `tmux`. | Rely on `input_mode`, `program_status`, `draft_wait`, and 2-sample stability; revisit if a future Rex API revision exposes client copy-mode state. |
| **Scrollback size in `capture`** | `rex capture` dumps full scrollback (up to 64 MiB). | Prefer `com.superlogical.terminal.format` with bounded tail or slice trailing bytes/lines immediately; never buffer unbounded scrollback in memory. |
| **`--autostart` default** | `rex` CLI defaults `--autostart=true`. | Always pass `--autostart=false` in all Orbit probe/check/deliver commands. |
| **`block inspect` vs `block call` flags** | `block inspect <BLOCK>` is positional; `block call -b <BLOCK>` uses `-b`. | Keep CLI wrapper helpers strictly tested against mock and live Rex. |
| **Leading `-` in `rex send`** | `rex send` parses flags before positional `TEXT`. | Always pass `rex send -b <block_id> -- "<text>"` (or write to `stdin` with `TEXT` omitted). |
| **Unknown fields & events** | Rex explicitly documents forward-compatible addition of fields/events. | Use `#[serde(default)]` and never `deny_unknown_fields` on Rex JSON response structs. |
| **Remote Rex servers** | Supports `-S <host>` (SSH / Tailscale). | Preserve optional `@<server>` target in seat handle and enforce Orbit's fail-closed remote boundary (never silently downgrade `-S <host>` to local server). |
| **Session scoping on block commands** | Without `-s` or matching `REX_BLOCK`, Rex `1.0.1` returns `block target "<id>" not found` for blocks outside the ambient session. | Always pass `-s <block_id>` on every block-targeted call (`block inspect`, `block call`, `capture`, `send`, `send-key`, `focus`). |
| **`block ls -A --json` unsupported** | Rex `1.0.1` rejects `block ls -A --json` (`requires one session. Pass -s SESSION`). | Enumerate sessions with `rex ls --json` and query `rex block ls -s <sid> --json --short=false` per session. |
| **`client ls --json` ID field** | Real Rex `1.0.1` emits `clients[].client_id` (not `id`). | Deserialize `client_id` with `#[serde(default, alias = "id")]`. |
| **Events streaming (`rex do --all` / `rex events`)** | A single long-lived Lua adapter (`rex do --all -e ...`) can subscribe to `terminal.program_status_changed`, `terminal.process_changed`, `terminal.child_exited`, `block_closed` over one connection without polling (pattern proven in `rexume`). | Optional Phase 2 optimization for `orbitd` to eliminate polling latency on Rex seats. |
| **Atomic paste + key input (`block call input`)** | `rex block call -s <id> -b <id> input -` accepts `{"parts":[{"paste":"..."},{"key":"enter"}]}` (or `alt+enter` to queue in Pi while busy). | Keep `send -- <text>` + `send-key enter` + verify-once as default; evaluate atomic `input` + runtime queue paths in Phase 2. |

---

## 5. Protocol Drift & Revision Tracking Log

Update this table whenever Rex ships a new CLI/server `api_revision` or changes terminal method schemas (`rex api describe <method> --json`):

| Date | Rex CLI / Server | API Rev | Verified Methods / Findings |
|---|---|---|---|
| `2026-12-26` | `rex 1.0.1` / `Rex Mac 1.0.2` | `31` | Initial empirical verification: `whoami`, `ls`, `block ls -s <sid> --json --short=false`, `block inspect -s <bid> <bid> --json`, `block call -s <bid> -b <bid> process / modes / input_mode / program_status`, `capture -s <bid> -b <bid> --trim --unwrap`, `send -s <bid> -b <bid> --`, `send-key -s <bid> -b <bid> enter`, `client ls` (`clients[].client_id`), `client.perform` (`session.select`). Confirmed OSC 7501 rev 0.4 (`working`, `blocked:permission`, `done`, hierarchical `clear`), streaming diff detection, `-s <block_id>` cross-session scoping, and `--autostart=false` requirement. |
