# RFC 0004: Orbit Native Transport & Multi-Client Control Protocol

- **Status:** In Progress — Spec Merged (PR #21); Phases 1–3 Landed on `main@e435d65`; `termd` Runtime Phase Next under Umbrella Roadmap [#17](https://github.com/orbit-harness/orbit/issues/17)
- **Tracking Issue:** [#20](https://github.com/orbit-harness/orbit/issues/20)
- **Base Release:** `v0.3.3` (`c48bfb9`) · **Last Synced:** 2026-12-27 (`main@e435d65`, CI green)
- **Created:** 2026-12-26
- **Related:** [RFC 0005](0005-orbit-v04-optimization-roadmap.md) (v0.4+ Optimization Roadmap: `TUI → ADE → Mobile`, [#17](https://github.com/orbit-harness/orbit/issues/17)) · [RFC 0002](0002-orbit-v03-architecture-and-roadmap.md) (v0.3+ Unified Architecture) · [RFC 0003](0003-orbit-app-gpui-document-review.md) (`Orbit-ADE` & Multi-Client Architecture, [#19](https://github.com/orbit-harness/orbit/issues/19)) · [orbit/PROTOCOL.md](../../orbit/PROTOCOL.md) · [RFC 0006](0006-crate-layout-refactor.md) (Crate Layout and Code Structure Refactor) · [RFC 0008](0008-native-termd-runtime.md) (Native `termd` Runtime, `orbit-vt`, and `orbit-tui` `Agents` View — implementation baseline for Stage 04, adding `RESYNC` (`0x0B`), `(conn_id, channel_id)` arbitration, `size_leader_eligible`, and `orbit-tui` `Interactive` attachment). RFC 0006 updates this document's crate layout: `orbit-protocol` defines its own `WireCapabilities`, pure OSC 7501/7577 parsing and `WatchTarget`/`SeatModel` moved into `orbit-protocol`, and `crates/orbit-termd` (+ `crates/orbit-vt` per RFC 0008) remains next in Stage 04.

> [!NOTE]
> **Scope Discipline**
>
> This RFC locks the **wire protocol, ownership boundaries, multi-client arbitration rules, OSC 7501/7577 contract, and shared action boundary** that connect Orbit's clients (`orbit-tui`, `orbit-app`, `orbit-cli`, and `orbitd`) to Orbit's decoupled terminal runtime (`termd`).
>
> - **Mobile / Web clients are explicitly deferred** (no mobile UI or relay service is designed here). The wire framing stays transport-agnostic (`observer` mode, credit flow control, versioned capabilities) so a future relay can attach without protocol redesign.
> - **Layer 0 stays zero-daemon:** `orbit/` (Markdown SSOT + stdlib `coord.py`) and `manual` wake mode continue to work with zero running servers.

---

## 1. Context & Problem Statement

In `v0.3.3`, Orbit ships a working Rust workspace (`orbit-core`, `orbit-index`, `orbit-cli`, `orbit-tui`, `orbitd`) with v5 `JsonlDir` storage, human-bound role seats (`.orbit/sessions.json`), per-role `EffectWorker` lanes, and a 3-Tier `WakeTransport` ladder. That `v0.3.3` crate list is historical: [RFC 0006](0006-crate-layout-refactor.md) later removed `orbit-index`. Four structural gaps block the next stage outlined in [#17](https://github.com/orbit-harness/orbit/issues/17):

1. **No shared multi-client terminal transport:** [`crates/orbitd/src/transport/mod.rs`](../../crates/orbitd/src/transport/mod.rs) runs `OrbitPtyTransport` in-process via `portable-pty` without a separate PTY holder or multiplexed client protocol. Meanwhile, `orbit-tui` ([`crates/orbit-tui/src/adapter/mod.rs`](../../crates/orbit-tui/src/adapter/mod.rs)) polls `.orbit/daemon/effects.jsonl`, `acp_events.jsonl`, and local harness transcripts instead of attaching to live terminal streams and structured status events.
2. **Placeholder OSC 7501 parsing:** `parse_osc_prompt_state()` in [`crates/orbitd/src/transport/osc.rs`](../../crates/orbitd/src/transport/osc.rs) currently matches synthetic semicolon tokens (`7501;idle`, `7501;ready;draft=0`) rather than **OSC 7501 Program Status Protocol rev 0.4** (`key=value:key=value`, base64-encoded `msg`/`title`, and the mandatory `OSC 7501 ; ? ST` capability query reply required by Pi `1.1+` and Claude Code `2.1.295+`).
3. **Unclear client vs. server boundary for external transports:** External fallbacks (`PiRpcTransport`, `AcpTransport`, `TmuxPaneTransport`, `ColdResumeTransport`, `ExternalCardTransport`) live inside `orbitd` alongside crash-safe `EffectJournal` accounting. Putting external transport adapters directly inside `orbit-tui` or `orbit-app` would duplicate wake policy, break crash recovery, and split state across clients.
4. **Divergent client mutation logic:** Today `orbit-cli` evaluates always-on wake policy on cross-role handoffs while `orbit-tui`'s `execute_handoff` only records the handoff. Additionally, [`orbit/PROTOCOL.md`](../../orbit/PROTOCOL.md) only documents external `coord.py` UI plugins and does not yet formalize first-party Rust clients (`orbit-tui`, `orbit-app`).

### 1.1 Goals

- Define a single, zero-UI-dependency protocol crate (`crates/orbit-protocol`) shared by `termd`, `orbitd`, `orbit-cli`, `orbit-tui`, and `orbit-app`.
- Let `termd` run **standalone** as a persistent multi-client terminal runtime (surviving window closes, sleep, and `termd` restarts) AND let **`orbitd` attach to `termd` as a first-class orchestrator client**.
- Decouple Orbit wake-up and always-on orchestration from concrete terminal implementations via a modular `crates/orbitd/src/transport/` layer supporting native `termd`, external terminal multiplexers (`herdr`, `rex`, `tmux`), structured RPC peers (`acp`, `pi_rpc`), and safe fallbacks (`cold_resume`, `external_card`) — selectable during `orbit install` and reconfigurable via `~/.config/orbit/settings.json` (and `.orbit/settings.json`).
- Keep all external transport drivers (`PiRpc`, `Acp`, `Herdr`, `Rex`, `TmuxPane`, `ColdResume`, `ExternalCard`) strictly behind `orbitd`'s transport boundary — never inside UI clients and never flattened into raw PTY byte scraping.
- Reuse and extend [`crates/orbit-core/src/v5/wire.rs`](../../crates/orbit-core/src/v5/wire.rs) so remote SSH/WSL sessions enforce **fail-closed** version and capability negotiation (`fallback_allowed: false`).
- Unify CLI / TUI / Desktop task mutations behind a small synchronous `crates/orbit-actions` crate and clarify [`orbit/PROTOCOL.md`](../../orbit/PROTOCOL.md).

### 1.2 Explicit Non-Goals

| Non-Goal | Rationale |
|---|---|
| Mobile / Web client UI or push relay in v1 | Deferred until desktop + TUI native transport is proven; keep wire hooks compatible only |
| Flattening ACP JSON-RPC (`AcpTransport`) or `PiRpc` into PTY bytes | Structured RPC provides richer tool/permission events than byte streams; keep them peer transports inside `orbitd` |
| Attaching an interactive terminal window directly to a headless ACP seat | ACP seats execute headless over JSON-RPC stdio (monitored in `orbit tui` `Live` and resumed manually via harness CLI); `orbit install` and `orbit transport doctor` MUST use fixed wording distinguishing **Interactive Terminal seats** from **Headless ACP seats** |
| Embedding `tmux` / `herdr` / `rex` client drivers inside `orbit-tui` or `orbit-app` | UI clients stay decoupled via `crates/orbit-protocol` (`termd`), `crates/orbit-actions`, and typed `WatchTarget` descriptors |
| Letting agents autonomously spawn new agents via `termd` | Violates Orbit's core safety invariant: only humans create/bind role seats; `orchestrator` clients cannot call `session.create` without explicit human authorization |
| Exposed unauthenticated TCP listener | Local connections use `0600` Unix sockets / per-user Named Pipes; remote connections tunnel over SSH/WSL stdio |
| Requiring `termd` or `orbitd` for Layer 0 (`orbit/`) or `manual` mode | Zero-daemon Markdown/JSONL collaboration remains Orbit's default entry point |

---

## 2. System Topology & Ownership Boundaries

`orbitd` is **not** a parallel terminal server competing with `termd`. When both are running, **`orbitd` is an `orchestrator`-role client of `termd`** over Native Transport, just as `orbit-tui` and `orbit-app` are UI clients:

```mermaid
flowchart TB
    subgraph Clients["UI & CLI Clients (thin, multi-client capable)"]
        TUI["orbit-tui<br/>(Ratatui 0.30 — observer / board)"]
        App["orbit-app<br/>(GPUI + doc-review + terminal panes)"]
        CLI["orbit-cli<br/>(one-shot commands & bind/run)"]
    end

    subgraph Shared["Shared Pure-Rust Contracts (no GPU/Zig deps)"]
        Actions["crates/orbit-actions<br/>(unified handoff / decide / wake policy)"]
        Proto["crates/orbit-protocol<br/>(NDJSON + framed mux wire codec)"]
    end

    subgraph Runtime["Decoupled Local / Remote Runtime"]
        termd["termd + orbit-pty-holder<br/>(PTY ownership, libghostty-vt 1.x,<br/>OSC 7501/7577, multi-client mux)"]
        orbitd["orbitd (optional orchestration)<br/>(EffectJournal, per-role lanes,<br/>Human Gates, wake policy)"]
    end

    subgraph Fallbacks["Pluggable External Transports (owned strictly by orbitd/src/transport/)"]
        RPC["Tier 1: PiRpc / ACP JSON-RPC (Headless Structured)"]
        ExtTerm["Tier 2: Herdr / Rex / tmux (Interactive Terminal)"]
        Legacy["Tier 3: ColdResume / ExternalCard"]
    end

    Store[(".orbit/ SSOT<br/>(v5 JsonlDir + Hot Markdown)")]

    TUI --> Actions
    App --> Actions
    CLI --> Actions
    Actions --> Store

    TUI -->|Native Transport: observer| Proto
    App -->|Native Transport: interactive| Proto
    orbitd -->|Native Transport: orchestrator| Proto
    Proto -->|Unix socket / Named Pipe / SSH stdio| termd

    orbitd --> Store
    orbitd --> RPC
    orbitd --> ExtTerm
    orbitd --> Legacy
```

### 2.1 Component Ownership Matrix

| Component | Owns | Must NOT Own |
|---|---|---|
| **`crates/orbit-protocol`** | Wire structs, JSON-RPC 2.0 control schemas, 9-byte binary frame codec, OSC 7501 rev 0.4 parser/types, capability constants | PTY syscalls, VT rendering, storage I/O, UI toolkits, async runtime lock-in (codec is pure sync bytes; async adapters live in thin feature-gated wrappers) |
| **`termd` (+ `orbit-pty-holder`)** | Persistent PTY lifecycle, `orbit-pty-holder` crash isolation, `libghostty-vt 1.x` VT screen & scrollback state, OSC 7501/7577 capability reply & tracking, multi-client `SIZE_CONTROL`, `CREDIT` backpressure, atomic `draft_wait` check on `AUTOMATIC_INPUT` | Task boards, `.orbit/` schema writes, wake policy (`manual`/`always-on`), `max_hops`, Decision Cards, ACP/Pi RPC orchestration |
| **`orbitd` (`src/transport/`)** | Task/seat scheduling, trust gate, `EffectJournal` crash recovery, per-role `EffectWorker` lanes, Human Gate Decision Cards, `NativeTermdTransport` client, and external transports (`PiRpc`, `Acp`, `Herdr`, `Rex`, `TmuxPane`, `ColdResume`, `ExternalCard`) | Terminal emulator VT state, client window layout, UI rendering |
| **`crates/orbit-actions`** | Shared synchronous task mutations (`handoff`, `decide`, `claim`, `release`, `answer_card`, `toggle_mode`, `wake_role`, `bind`, `unbind`) + consistent always-on wake evaluation | Background loops, PTY sockets, UI state |
| **`orbit-tui` / `orbit-app`** | Rendering, read-only `.orbit/` inspection (`OpenMode::ReadOnly`), invoking `orbit-actions` (or `orbitd` control RPC), attaching to `termd` over `orbit-protocol`, handling typed `WatchTarget` descriptors | Direct external transport drivers (`herdr`, `rex`, `tmux`, `acp`, raw `portable-pty`) or duplicate wake-policy branches |

### 2.2 Call-Chain Separation (`orbitd` vs. `termd` vs. `orbit-protocol`)

Because `native_termd` both acts as a `WakeTransport` backend inside `orbitd` and speaks `orbit-protocol` over the wire, the four runtime call chains MUST stay strictly separated:

```mermaid
flowchart LR
    subgraph WakeNative["Path A: Orchestrated Native Wake"]
        A1["CLI / TUI / App"] --> A2["orbit-actions"] --> A3[".orbit/inbox"] --> A4["orbitd lane"] --> A5["transport/native_termd"] --> A6["orbit-protocol (orchestrator)"] --> A7["termd -> orbit-pty-holder"]
    end

    subgraph WatchNative["Path B: Direct Native Live Watch (No orbitd Hop)"]
        B1["orbit-tui (observer) / orbit-app (interactive)"] --> B2["orbit-protocol (framed mux)"] --> B3["termd -> libghostty-vt"]
    end

    subgraph ExtTermPath["Path C: External Terminal Wake & Companion Watch"]
        C1["orbitd lane"] --> C2["transport/{herdr,rex,tmux}"] --> C3["External server / CLI (same live pane)"]
        C2 -.->|"WatchTarget::ExternalCommand"| C4["orbit-tui / orbit-app"]
    end

    subgraph AcpPath["Path D: Headless Structured ACP"]
        D1["orbitd lane"] --> D2["transport/acp (JSON-RPC stdio)"] --> D3["acp_events.jsonl"] --> D4["orbit-tui Live / orbit-app"]
        D2 -.->|"WatchTarget::NotSupported"| D4
    end
```

- **`orbitd` owns scheduling and delivery** (Paths A, C, D) and NEVER proxies raw terminal rendering bytes for UI clients.
- **`termd` owns PTY state and multi-client streaming** (Paths A, B) and NEVER reads or writes `.orbit/tasks/` state or wake policy.
- **`orbit-tui` / `orbit-app` consume `orbit-protocol` directly for native live panes** (Path B) and typed `WatchTarget` descriptors for external backends (Paths C, D).

---

## 3. Wire Protocol Specification (`crates/orbit-protocol`)

### 3.1 Transport Bindings & Endpoint Security

1. **Local Unix (Linux / macOS):**
   - Path: `$XDG_RUNTIME_DIR/orbit/termd.sock` (fallback `~/.cache/orbit/run/termd.sock` on Linux; `~/Library/Application Support/orbit/termd.sock` on macOS). Override via `ORBIT_TERMD_SOCKET`.
   - Parent directory MUST be `0700`; socket permissions MUST be `0600`.
   - On `accept()`, `termd` verifies peer UID matches the daemon's own UID (`SO_PEERCRED` on Linux, `LOCAL_PEERCRED`/`getpeereid` on macOS) and immediately closes mismatched peers.
2. **Local Windows:**
   - Per-user Named Pipe `\\.\pipe\orbit-termd-<user-sid>` created with a restrictive DACL granting access exclusively to the current user SID.
3. **Remote SSH / WSL:**
   - Invoked via explicit stdio bridge: `ssh <host> orbit-termd connect` (or `wsl.exe -d <distro> -- orbit-termd connect`).
   - Runs the **exact same two-phase protocol** over `stdin`/`stdout`. `stderr` is reserved strictly for human diagnostics and never carries protocol bytes.
   - Reuses [`crates/orbit-core/src/v5/wire.rs`](../../crates/orbit-core/src/v5/wire.rs) fail-closed guarantees (`remote_authority_required: true`, `fallback_allowed: false`).

### 3.2 Phase 1 — NDJSON Bootstrap & Fail-Closed Handshake

Every new connection starts in **Phase 1**: UTF-8, newline-delimited JSON-RPC 2.0 (`\n`-terminated, max line `64 KiB`). This allows shell scripts, `orbit doctor`, and debugging tools (`socat`) to query `termd` without speaking binary frames.

The client MUST send `hello` as its first request before any other method:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "hello",
  "params": {
    "client_name": "orbit-tui/0.4.0",
    "client_role": "observer",
    "protocol_version": 2,
    "min_protocol_version": 2,
    "required_capabilities": ["native_termd", "framed_mux_v1", "osc_7501_v04"],
    "remote_authority_required": false,
    "framed": true
  }
}
```

`client_role` is one of:
- `"interactive"` — full terminal client (`orbit-app`, future interactive attach CLI); may send `DATA_IN` and hold Size Leader lease.
- `"observer"` — read-only live viewer (`orbit-tui` Live tab, monitoring scripts, future mobile viewer); receives `DATA_OUT` and `FACTS`, **cannot** send `DATA_IN` or become Size Leader.
- `"orchestrator"` — automation daemon (`orbitd`); receives `FACTS`, sends `AUTOMATIC_INPUT` / `session.inject_wake`, **cannot** send human `DATA_IN` or steal Size/Focus leadership.

Server response:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "accepted": true,
    "server_name": "orbit-termd/0.4.0",
    "server_instance_id": "trm_srv_01J...",
    "negotiated_version": 2,
    "framed": true,
    "capabilities": {
      "transports": ["native_termd", "pi_rpc", "acp", "orbit_pty", "tmux_pane", "cold_resume", "external_card"],
      "supports_decision_cards": true,
      "supports_remote_pty": true,
      "supports_draft_wait": true,
      "supports_hooks": true,
      "protocol_features": [
        "native_termd",
        "framed_mux_v1",
        "osc_7501_v04",
        "osc_7577",
        "observer_mode",
        "automatic_input",
        "credit_flow_control"
      ]
    }
  }
}
```

**Fail-closed rule (extending [`orbit_core::v5::wire::negotiate_handshake`](../../crates/orbit-core/src/v5/wire.rs)):**
- If version ranges do not overlap or any entry in `required_capabilities` is missing from the server's capabilities, the server returns a JSON-RPC error with `data.code` in `{"wire_version_mismatch", "wire_capability_missing"}` and `data.fallback_allowed = false`, then closes the connection.
- Clients MUST also re-verify the server's returned `negotiated_version` and `capabilities` locally (matching [`crates/orbitd/src/remote.rs`](../../crates/orbitd/src/remote.rs)) and NEVER silently downgrade a remote target to local execution.
- If `result.framed == true`, both sides switch atomically to **Phase 2 binary framing** immediately following the `\n` terminating the `hello` response. If `framed == false`, the connection stays in NDJSON control-only mode (suitable for `session.list`, `ping`, and diagnostics).

### 3.3 Phase 2 — Binary Multiplexed Frame Format

Once upgraded (`framed: true`), every message in both directions is a big-endian binary frame:

```text
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                        channel_id (u32)                       |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|   kind (u8)   |              payload_len (u32, byte 0..2)     |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
| payload_len   |              payload bytes ...                |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
```

- **Header length:** fixed `9` bytes (`channel_id: u32` big-endian, `kind: u8`, `payload_len: u32` big-endian).
- **Channel allocation:**
  - `channel_id == 0`: **Control Channel** (`CONTROL_JSON` only).
  - `channel_id >= 1`: **Attached Session Channels**, monotonically allocated per connection by `termd` in `session.attach` responses.
- **Hard frame limit:** `MAX_FRAME_PAYLOAD = 4_194_304` (`4 MiB`). Receiving `payload_len > MAX_FRAME_PAYLOAD` or an unknown `kind` terminates the connection with a protocol violation error.

#### Frame Kind Registry

| Code | Name | Direction | Channel | Payload Encoding & Semantics |
|---|---|---|---|---|
| `0x01` | `CONTROL_JSON` | Bi | `0` | UTF-8 JSON-RPC 2.0 request, response, or notification (no trailing newline required) |
| `0x02` | `DATA_OUT` | S → C | `≥ 1` | Raw PTY output bytes (or initial VT snapshot bytes on attach). Consumes client's `CREDIT` budget |
| `0x03` | `DATA_IN` | C → S | `≥ 1` | Interactive human keystrokes / bracketed paste bytes. Updates `last_human_input_ms` for `draft_wait`. Rejected (`E_OBSERVER_READONLY`) for `observer` and `orchestrator` roles |
| `0x04` | `AUTOMATIC_INPUT` | C → S | `≥ 1` | UTF-8 JSON `{ "ticket_id", "op_id", "text", "submit_cr": true, "require_idle": true, "require_empty_draft": true, "quiet_window_ms": 2500 }`. Allowed **only** for `orchestrator` role. NEVER steals focus and NEVER resets `last_human_input_ms` |
| `0x05` | `CREDIT` | Bi | `≥ 1` | `u32` big-endian additional byte credit granted to the sender for `DATA_OUT` (or `DATA_IN` backpressure). Default attach window: `262_144` (`256 KiB`); initial repaint burst cap: `4_194_304` (`4 MiB`) |
| `0x06` | `RESIZE` | C → S | `≥ 1` | `u16 cols`, `u16 rows`, `u16 pixel_w`, `u16 pixel_h` (8 bytes BE). Honored **only** from the current Size Leader; ignored with `SIZE_CONTROL` reminder for non-leaders |
| `0x07` | `FOCUS` | C → S | `≥ 1` | `u8` (`0` = unfocused, `1` = focused). Used for Size Leader tie-breaking, attention routing, and human-presence telemetry |
| `0x08` | `FACTS` | S → C | `≥ 1` | UTF-8 JSON delta/snapshot of structured session facts (OSC 7501 rev 0.4 record table, OSC 7577 draft state, `draft_wait` boolean, liveness/exit status, foreground title/cwd) |
| `0x09` | `SIZE_CONTROL` | Bi | `≥ 1` | UTF-8 JSON `{ "action": "grant" \| "revoke" \| "status", "leader_client_id", "cols", "rows" }` notifying clients of current Size/Focus leadership |
| `0x0A` | `CLOSE` | Bi | `≥ 1` | UTF-8 JSON `{ "code", "reason" }`. Detaches the channel cleanly without terminating the underlying PTY session |

### 3.4 Control Channel RPC Methods (Channel 0)

| Method | Allowed Roles | Summary |
|---|---|---|
| `hello` | All | Phase 1 version/capability negotiation + optional `framed: true` upgrade |
| `ping` | All | Returns `{ "server_time_ms", "server_instance_id" }` for liveness & RTT measurement |
| `session.list` | All | Lists active/exited `termd` sessions (`term_id`, `holder_pid`, `child_pid`, `cols`, `rows`, `liveness`, `osc_7501_summary`, `draft_non_empty`, `labels`, `attached_clients`) |
| `session.get` | All | Detailed metadata + current `FACTS` snapshot for one `term_id` |
| `session.create` | `interactive` (human-initiated CLI/App) | Spawns a persistent PTY via `orbit-pty-holder` (`cwd`, `argv`, `env`, `cols`, `rows`, optional `labels: { orbit_task_id, orbit_role, harness }`). Rejected for `observer` and `orchestrator` |
| `session.attach` | All | Attaches to `term_id` (`snapshot: "vt_render" \| "raw_tail" \| "none"`, `initial_credit_bytes`). Allocates `channel_id ≥ 1`, returns initial `FACTS` + `SIZE_CONTROL` state, then streams snapshot over `DATA_OUT` |
| `session.detach` | All | Detaches `channel_id` (equivalent to sending `CLOSE` on that channel) |
| `session.claim_size_leader` | `interactive` | Explicitly transfers Size Leader lease for `term_id` to caller and broadcasts `SIZE_CONTROL` to peers |
| `session.inject_wake` | `orchestrator` | Request/response RPC equivalent of `AUTOMATIC_INPUT` for one-shot wake delivery without keeping a channel attached. Returns `{ "status": "delivered" \| "draft_wait_deferred" \| "busy_deferred" \| "exited" \| "duplicate_op", "facts" }` |
| `session.terminate` | `interactive` | Explicit human termination of a session (`SIGTERM` → grace period → `SIGKILL`) |

**Server-pushed Control Notifications (Channel 0, no `id`):**
- `event.session_created` — new `term_id` registered
- `event.session_exited` — child exited with `{ term_id, exit_code, signal, exited_at_ms }`
- `event.facts_changed` — summary OSC 7501 / `draft_wait` transition broadcast (allows dashboards like `orbit-tui` Board view to update role badges without attaching to every PTY byte stream)
- `event.leader_changed` — Size/Focus leader changed for a `term_id`

---

## 4. Multi-Client Arbitration, Backpressure & OSC 7501 rev 0.4

### 4.1 Size Leader, Observer Mode & Credit Flow Control

- **Single Size Leader per `term_id`:** Only one `interactive` client controls `TIOCSWINSZ` at a time. When a second `interactive` client attaches, it renders at the leader's `(cols, rows)` until it explicitly focuses or calls `session.claim_size_leader`, preventing resize-ping-pong thrashing.
- **Observer Isolation:** `observer` clients (`orbit-tui` Live preview, diagnostic tools, future mobile/web companions) never affect PTY dimensions and cannot inject keystrokes.
- **Credit Flow Control (`256 KiB` / `4 MiB`):** Each attached channel maintains a remaining send-credit counter. `termd` never lets a stalled client block PTY reads from `orbit-pty-holder`: if a client's credit drops to `0`, `termd` coalesces subsequent screen updates inside its `libghostty-vt` state and delivers a clean VT redraw frame once the client replenishes `CREDIT` (or marks the stream resynced). High-throughput local clients remain unaffected by slow SSH links.

### 4.2 Real OSC 7501 rev 0.4 & OSC 7577 Telemetry

`termd` (and the Phase 0 parser upgrade in `crates/orbitd/src/transport/osc.rs`) MUST implement **Mitchell Hashimoto's OSC 7501 Program Status Protocol rev 0.4** rather than ad-hoc semicolon tokens:

1. **Capability Query Reply (Mandatory):**
   - Harnesses such as Pi `1.1+` and Claude Code `2.1.295+` probe terminal support with `ESC ] 7501 ; ? ST` (or `BEL`) before emitting status reports.
   - `termd` MUST answer `OSC 7501 ; ? ST` back to the PTY stdin with the protocol's supported-version reply (`ESC ] 7501 ; ok ST` / rev 0.4 acknowledgment) so compliant agents emit structured status automatically.
2. **Wire Grammar & Record Store:**
   - Format: `ESC ] 7501 ; <key>=<value>:<key>=<value>... (ST | BEL)`.
   - Standard keys:
     - `state`: `idle` | `working` | `done` | `blocked` | `error` | `clear`
     - `app`: producer identifier (e.g., `pi`, `claude`, `codex`, `agy`)
     - `id`: optional scoped record key (e.g., `task/subtask`); defaults to `app` or `"default"`
     - `kind`: optional subtype for `blocked` (`permission` | `question` | `auth`)
     - `msg`, `title`: UTF-8 strings encoded as standard Base64 (decoded safely with invalid-UTF-8/size rejection)
   - Bounds: drop sequences exceeding `4 KiB` (`4096` bytes); cap per-session record table at `256` active `id` entries (`state=clear` removes the entry).
3. **Atomic `draft_wait` Evaluation Order on `AUTOMATIC_INPUT` / `session.inject_wake`:**
   Before writing wake bytes to the PTY, `termd` checks in strict priority order:
   1. **Liveness:** If child exited → return `exited` (never write).
   2. **Idempotency:** If `op_id` was already delivered to this `term_id` within the daemon's dedup window → return `duplicate_op` (never double-inject).
   3. **OSC 7501 State (when `require_idle: true`):** If any active record for the session has `state ∈ {working, blocked}` → return `busy_deferred` (and surface `kind`/`msg` in `facts`).
   4. **Human Typing Guard (`require_empty_draft: true`):**
      - If OSC 7577 reports `draft_non_empty == true` → return `draft_wait_deferred`.
      - If `now_ms - last_human_input_ms < quiet_window_ms` (default `2500ms`) → return `draft_wait_deferred`.
      - If OSC 7577 is absent, inspect the visible prompt rows of the `libghostty-vt` screen buffer using the prompt/footer heuristic (matching `has_unsent_draft()` in [`crates/orbitd/src/transport/osc.rs`](../../crates/orbitd/src/transport/osc.rs)); if unsent text is detected → return `draft_wait_deferred`.
   5. Otherwise, write `text` (plus `\r` when `submit_cr == true`, using bracketed paste when supported and multiline-safe single-line compaction) to the PTY **without** updating `last_human_input_ms` or altering `FOCUS`.

### 4.3 `termd` Restart Continuity (`orbit-pty-holder` Seam)

While the internal process architecture of `termd` + `orbit-pty-holder` belongs to the `termd` implementation workstream under [#17](https://github.com/orbit-harness/orbit/issues/17), RFC 0004 guarantees protocol-level continuity across `termd` restarts:
- `term_id` is stable across `termd` restarts as long as the holder process survives.
- `hello` returns `server_instance_id`. When a client reconnects and observes a new `server_instance_id`, it calls `session.list` and re-attaches existing `term_id`s cleanly with `snapshot: "vt_render"`.

---

## 5. Modular `transport/` Architecture, Global Config & `orbit-actions`

### 5.1 Pluggable `crates/orbitd/src/transport/` Module & Frozen Trait Contract

Replace the monolithic `crates/orbitd/src/transport.rs` with a modular `crates/orbitd/src/transport/` directory (`mod.rs`, `osc.rs`, `native_termd.rs`, `acp.rs`, `pi_rpc.rs`, `herdr/{README.md,mod.rs}`, `rex/{README.md,mod.rs}`, `tmux.rs`, `orbit_pty.rs`, `cold_resume.rs`, `external_card.rs`) — **landed on `main`**.

1. **Standardized `WatchTarget` Enum & `SeatModel` (No Free-Form Strings):**
   Every transport backend exposes how a human can observe the bound seat via a strongly typed enum consumed by CLI (`orbit watch`), `orbit-tui`, and `orbit-app`:
   ```rust
   pub enum WatchTarget {
       NativeProtocolEndpoint {
           endpoint: String,       // Unix socket path, Named Pipe, or SSH URI
           term_id: String,
           role: WatchClientRole,  // observer | interactive
       },
       ExternalCommand {
           cmd: String,
           args: Vec<String>,
           label: String,          // e.g., "Attach in Rex" / "Attach in Herdr" / "Attach in tmux"
       },
       NotSupported {
           reason: String,         // e.g., "Headless ACP seat — monitor in `orbit tui` Live"
       },
   }
   ```
2. **Core `WakeTransport` Capability Surface (Frozen Prior to `crates/orbit-protocol`):**
   Core `WakeTransport` method signatures are frozen so protocol and `NativeTermdTransport` implementations do not churn the trait:
   - `kind(&self) -> TransportKind`
   - `probe(&self, cfg: &TransportConfig) -> BoxFuture<'_, BackendProbe>` (availability, version, `SeatModel`, diagnostic reason)
   - `discover_seats(&self, cfg: &TransportConfig) -> BoxFuture<'_, Vec<SeatCandidate>>` (env/server discovery for zero-flag `orbit bind` / `/bind-task`)
   - `check_readiness(&self, ctx: &WakeContext) -> BoxFuture<'_, ReadinessReport>` (liveness + bare-shell fail-closed `seat_agent_exited` guard + OSC 7501 rev 0.4 + `draft_wait` / busy state)
   - `deliver(&self, ctx: &WakeContext) -> BoxFuture<'_, DeliveryReceipt>` (safe, bounded wake injection with handle flag-injection guards)
   - `deliver_verified(&self, ctx: &WakeContext) -> BoxFuture<'_, DeliveryReceipt>` (default readiness-gated delivery wrapper)
   - `watch_target(&self, seat: &SessionRecord, cfg: &TransportConfig) -> WatchTarget`
3. **Seat-Model Boundary (Fixed UX Copy):**
   `orbit install`, `orbit watch`, and `orbit transport doctor` MUST clearly classify backends into two non-overlapping models so users never expect an ACP seat to attach a live terminal window:
   - **Interactive Terminal seat** (`native_termd`, `herdr_pane`, `rex_block`, `tmux_pane`): Agent runs inside a live persistent terminal pane/block; `orbitd` wakes that exact session while the user watches/interacts in another window (natively via `orbit-protocol` for `termd`, or via the multiplexer's own client for `herdr`/`rex`/`tmux`).
   - **Headless ACP seat** (`acp`): Agent executes headless over JSON-RPC stdio; monitored in `orbit tui` `Live` (structured thoughts, foldable tools, inline `[PERM]` cards) and resumed manually via the harness CLI for interactive chat (`WatchTarget::NotSupported`).
4. **Global & Repo Configuration (`settings.json`) + Default `fallback_order`:**
   An optional `transport` block in `~/.config/orbit/settings.json` (`GlobalSettingsV5`) and `<repo>/.orbit/settings.json` (`RepoSettingsV5`), selectable during `orbit install --transport` (and interactive TUI install wizard) and reconfigurable anytime via `orbit transport list | doctor | use <backend> | config`:
   ```json
   "transport": {
     "default": "auto",
     "fallback_order": [
       "native_termd",
       "herdr_pane",
       "rex_block",
       "tmux_pane",
       "acp",
       "external_card"
     ],
     "backends": {
       "native_termd": { "enabled": true, "socket": null },
       "herdr_pane": { "enabled": true, "bin": "herdr", "socket": null },
       "rex_block": { "enabled": true, "bin": "rex" },
       "tmux_pane": { "enabled": true, "bin": "tmux" }
     }
   }
   ```
   - Precedence matches Orbit's existing config hierarchy: CLI flags / per-seat `sessions.json` > env > `.orbit/settings.json` > `~/.config/orbit/settings.json` > built-in defaults. Short aliases (`herdr`, `rex`, `tmux`, `termd`) are accepted on input and canonicalized on save.
   - **Global-only executable/socket security boundary:** `trust.json` has been sunset (`always-on` is executable directly when selected); `backends.*.bin` and `backends.*.socket` overrides are honored **only** from global `~/.config/orbit/settings.json` (or explicit environment variables) — never from repo-local `.orbit/settings.json` — so untrusted checkouts cannot redirect executables or sockets. Malformed settings JSON fails closed without overwriting existing files.
   - Default `fallback_order` is strictly **`native_termd > herdr_pane > rex_block > tmux_pane > acp > external_card`**.
   - `orbit transport doctor` probes each backend in order, **explains why the selected backend won**, and prints unified scrollback/copy-mode policy (`tmux_pane` `pane_in_mode` and `herdr_pane` `scrolled_back` defer until returned to bottom; `rex_block` keeps scrollback client-side; `native_termd` keeps `observer` viewports non-disruptive).
   - **Wake reliability & visibility controls:** `orbitd` uses `400ms` first retry before exponential backoff (`1s → 2s → 4s → 5s`), retires superseded/coalesced wakes as `EffectStatus::Superseded` (zero tokens wasted), escalates no-echo password prompts directly to a `seat_password_prompt` Decision Card, defers interactive approval modals (`modal_prompt`), supports explicit `orbit wake --force` (preserving Policy + Seat Liveness + Bare-Shell + Password + `tmux` copy-mode safety), and surfaces live `deferred (<reason>) · retry in <N>s` status in `orbit tui` (Board & Live) and `orbit daemon status`.
5. **`NativeTermdTransport` Semantics (`TransportKind::NativeTermd`):**
   - Extend `TransportKind` in [`crates/orbit-core/src/v5/sessions.rs`](../../crates/orbit-core/src/v5/sessions.rs) with `NativeTermd` (`"native_termd"`, handles `termd://<term_id>` or `termd+ssh://<host>/<term_id>`), `HerdrPane` (`"herdr_pane"` / alias `"herdr"`), and `RexBlock` (`"rex_block"` / alias `"rex"`).
   - `NativeTermdTransport` connects to `termd` with `client_role: "orchestrator"` and maps `session.inject_wake` directly into `DeliveryStatus`:
     - `delivered` / `duplicate_op` → `DeliveryStatus::Delivered`
     - `draft_wait_deferred` / `busy_deferred` → `DeliveryStatus::DraftWaitDeferred` (retried safely by the per-role lane without opening a false error card until timeout)
     - `exited` / unreachable local `termd` → `DeliveryStatus::FailedClosed` (opens a Human Gate Decision Card)
     - Remote handshake / capability failure → `DeliveryStatus::FailedClosed` with `fallback_allowed = false` (NEVER falls back locally).
   - **Peer Relationship:** `PiRpcTransport`, `AcpTransport`, `HerdrPaneTransport`, `RexBlockTransport`, `TmuxPaneTransport`, `ColdResumeTransport`, and `ExternalCardTransport` remain peer modules inside `crates/orbitd/src/transport/`.

### 5.2 Shared Mutation Crate (`crates/orbit-actions`) & `orbit/PROTOCOL.md` Clarification

To eliminate the current CLI vs. TUI handoff/wake divergence and give `orbit-app` (RFC 0003 / [#19](https://github.com/orbit-harness/orbit/issues/19)) a clean future write boundary:

1. Extract a small, 100% synchronous crate `crates/orbit-actions` (depends only on `orbit-core`):
   - Exposes canonical operations: `handoff`, `decide`, `claim`, `release`, `answer_card`, `toggle_mode`, `wake_role`, `bind_seat`, `unbind_seat`.
   - Encapsulates CAS revision checks, trust-gate verification, and always-on wake-policy evaluation in one place so `orbit-cli`, `orbit-tui`, and `orbit-app` produce identical state transitions and inbox tickets.
   - When `orbitd` is running, clients may optionally route mutations through `orbitd` control RPC (or write via `orbit-actions` with file-lock CAS + notify `orbitd` immediately to avoid poll delay).
2. Clarify [`orbit/PROTOCOL.md`](../../orbit/PROTOCOL.md) §2 into two explicit client tiers (planned alongside Stage 0/1 implementation):
   - **Tier A — External / Zero-Rust UI Plugins** (e.g., `ui/orbit-ui` Neovim cockpit, scripts): stateless lens over `.orbit/` using `coord.py` or `orbit` CLI JSON.
   - **Tier B — First-Party Native Rust Clients** (`orbit-tui`, `orbit-app`): passive reads via `JsonlDirStorage::open(..., OpenMode::ReadOnly)`; mutations via `crates/orbit-actions`; live terminal streams/facts via `crates/orbit-protocol` (`termd`).

---

## 6. Verification & Acceptance Gates

Before locking `crates/orbit-protocol` v2 as stable, CI MUST enforce:

1. **Binary Frame Golden Tests *(Landed & Enforced in CI)*:** Round-trip tests for all 10 frame kinds (`0x01`–`0x0A`), big-endian header boundaries, fragmented TCP/pipe/socket reads, oversized frame (`> 4 MiB`) and bounded decoder cap (`MAX_DECODER_BUFFER_BYTES`) rejection, and unknown frame kind rejection.
2. **Fail-Closed Handshake Tests *(Landed & Enforced in CI)*:** Version range mismatch, sub-minimum negotiated version, framing mismatch, role-capability mismatch (`observer_mode` / `automatic_input`), missing required capability, and `remote_authority_required: true` (`remote_pty`) rejections MUST return `fallback_allowed: false` and close the transport without local execution.
3. **OSC 7501 rev 0.4 Conformance Tests *(Landed & Enforced in CI)*:** Real payload vectors from Pi `1.1+` and Claude Code `2.1.295+`, base64 UTF-8/CJK decoding, `state=clear`, capability query `OSC 7501 ; ? ST` reply, `4 KiB` sequence cap, and `256`-record cap (plus backward-compat recognition for legacy `v0.3.3` unit tests during transition).
4. **Multi-Client Arbitration & Backpressure Tests *(Landed in `orbit-protocol` unit/integration tests; live PTY E2E in Stage 04)*:**
   - `observer` sending `DATA_IN` or `session.claim_size_leader` is rejected; duplicate `channel_id` is rejected without evicting the active Size Leader; Size Leader ownership tracks `leader_channel_id` rather than `client_id` alone.
   - Non-leader `RESIZE` is ignored without mutating PTY size.
   - `AUTOMATIC_INPUT` defers (`draft_wait_deferred`) during active `DATA_IN` quiet window (including backward wall-clock fail-closed handling) or OSC 7577 dirty draft, bounds `op_id` dedup memory FIFO, and never alters `FOCUS` or `last_human_input_ms`.
   - A stalled `observer` with `0` remaining `CREDIT` does not delay `DATA_OUT` delivery to an active `interactive` leader, and `CREDIT(0)` does not trigger resync amplification.
5. **Action Parity & Idempotency Tests *(Landed & Enforced in CI)*:** `orbit-cli` and `orbit-tui` calling `crates/orbit-actions::handoff` produce identical `.orbit/tasks/<id>/events.jsonl` and `.orbit/inbox/<role>.jsonl` wake tickets under both `manual` and `always-on` modes, with `op_id` replay short-circuiting inline decisions, wake enqueueing, and `hop_count`.
6. **External Terminal Reliability & Wake-Up E2E Tests *(Landed & Enforced in CI + Live Rex/Herdr Verified)*:**
   - Empirical spikes and API boundary specs (`crates/orbitd/src/transport/rex/README.md`, `crates/orbitd/src/transport/herdr/README.md`) verified across **streaming output**, **idle prompt**, and **unsent human draft** states to validate `draft_wait` accuracy and prevent premature wakes.
   - Automated `tmux_pane`, `rex_block`, and `herdr_pane` wake-up E2E + CLI `bind`/`watch`/`transport` test suites verifying live pane wake delivery, `draft_wait` deferral on unsent drafts and busy TUI footers, OSC 7501 rev 0.4 busy deferral, bare-shell `seat_agent_exited`, handle flag-injection guards, and `seat_unverifiable` / `seat_offline` fail-closed guards.
7. **Reconnect & Lost-ACK Non-Duplication Gate *(Required in Stage 04)*:**
   - Negative fixture (incorporating [#17](https://github.com/orbit-harness/orbit/issues/17) community review): if `termd` accepts `session.inject_wake` / `AUTOMATIC_INPUT` for logical `op_id` bound to `(task, run, input_digest)` but the ACK is lost during reconnect or fallback, a timeout alone MUST NOT cause a second injection under a fresh transport/connection ID; `orbitd` reconciles against `EffectJournal` and `termd`'s `duplicate_op` response (or stops with an explicit Human Gate Decision Card) and handles late original ACKs safely.

---

## 7. Phased Rollout & Current Schedule Under Umbrella [#17](https://github.com/orbit-harness/orbit/issues/17)

| Stage | Status | Deliverable | Verification / Notes |
|---|---|---|---|
| **RFC 0004 Spec** | **Done** | Spec review & merge of `docs/rfcs/0004-native-transport-protocol.md` | Merged via PR #21 (`dc63107`); links & schedule synced (`e435d65`+) |
| **Stage 01** *(RFC Stage 0)* | **Done** | Upgrade `parse_osc_prompt_state()` to OSC 7501 rev 0.4 + introduce `crates/orbit-actions` to unify CLI/TUI handoff & wake evaluation + add `tmux_pane` wake-up E2E test coverage | Landed on `main`; zero new system deps |
| **Stage 02a** *(Pre-Adapter Reliability Spike & `tmux` Hardening)* | **Done** | Modular `crates/orbitd/src/transport/` split + empirical `tmux` / `rex` / `herdr` reliability spikes (streaming vs. idle vs. unsent draft) + bare-shell `seat_agent_exited` fail-closed guard + `DaemonRuntime` defer backoff + `orbit watch` | Landed on `main`; API boundary READMEs tracked in `transport/{rex,herdr}/README.md` |
| **Stage 02b** *(External Adapters, Trait Freeze & Config CLI)* | **Done** | **Frozen `WakeTransport` & `WatchTarget` signatures** + `rex_block` (`RexBlockTransport`) + `herdr_pane` (`HerdrPaneTransport`) + `NativeTermd` placeholder + global/repo `transport` config (`fallback_order`: `native_termd > herdr_pane > rex_block > tmux_pane > acp > external_card`, trust-gated repo `bin`/`socket`) + `orbit transport list \| doctor \| use \| config` + `orbit install --transport` & TUI wizard step | Landed on `main`; verified live E2E over both `rex_block` (7/7 autonomous wakes) and `herdr_pane` |
| **Stage 03** *(RFC Stage 1 — `crates/orbit-protocol` & Hardening)* | **Done** | Pure-Rust `crates/orbit-protocol` (Phase 1 NDJSON fail-closed handshake wrapper over `orbit_core::v5::wire`, Phase 2 9-byte BE binary mux `0x01`–`0x0A`, Channel-0 RPC schemas, `SessionArbitrator` + credit backpressure engine, golden & arbitration contract tests) + pre-push security/protocol/actions/orbitd hardening & regression suites | Landed on `main@e435d65`; GitHub Actions **CI** (`52043449441`) & **Docs** (`52043449519`) green |
| **Stage 04** *(RFC Stages 2–3 — `termd` Runtime & Native Client)* | **Next** | Minimal `termd` + `orbit-pty-holder` + pluggable `VtEngine` (`libghostty-vt 1.x` feature-gated + pure-Rust default) implementing RFC 0004 (incl. lost-ACK / reconnect dedup gate) + live `NativeTermdTransport` (`ClientRole::Orchestrator`) in `orbitd/src/transport/native_termd.rs` + `orbit/PROTOCOL.md` v2 Tier A/B update + wire `orbit-tui` Live (`ClientRole::Observer`) & converge with `orbit-app` ([#19](https://github.com/orbit-harness/orbit/issues/19)) | Next milestone; validates `libghostty-vt` cross-platform build cost |

---

## 8. Open Questions (To Resolve During Stage 1)

1. **Snapshot encoding on `session.attach`:** Should `vt_render` snapshots stream standard ANSI/SGR redraw bytes generated from `libghostty-vt` (works identically in `orbit-tui` and `orbit-app`) or also support a structured cell-grid frame for GPUI zero-reparse rendering? *(Default recommendation: start with ANSI redraw bytes in Stage 1–2 for universality; add an optional capability-gated cell-grid frame only if profiling shows reparse overhead in `orbit-app`.)*
2. **Control-plane unification (`orbitd` RPC):** Should `orbitd` expose its own socket (`orbitd.sock`) speaking the same Phase 1 JSON-RPC 2.0 envelope for board/gate events, or multiplex behind a single local router? *(Default recommendation: separate `termd.sock` and `orbitd.sock` so `termd` remains 100% standalone and crash-isolated from `orbitd`.)*
