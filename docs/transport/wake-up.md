# Wake-Up Mechanics & Per-Terminal Behavior

This guide explains **exactly when, why, and how** Orbit's wake daemon (`orbitd`) delivers, defers, supersedes, or blocks wake-ups across every supported terminal and headless transport.

!!! info "Quick mental model"
    - **`auto-wake` (`always_on`) is the default for new tasks**, while **zero-daemon `manual` mode** stays intact whenever `orbitd` is stopped or a task switches to `manual` (`orbit mode --task <id> --execution manual`; `always-on` / `always_on` remain accepted as aliases).
    - **No `trust.json` gate:** Enabling `auto-wake` is immediately executable. Security is enforced by keeping `backends.*.bin` / `backends.*.socket` global-only (`~/.config/orbit/settings.json`), symlink-guarding repo settings, and refusing git-tracked `.orbit/hooks/*` (see [Trust & Security](../reference/security.md)).
    - **Never auto-spawns agents:** `orbitd` only wakes **human-bound seats** recorded in `.orbit/sessions.json`. Any missing, exited, or unverifiable seat fails closed to a Human Gate Decision Card.

---

## 1. Seat Models: Interactive Terminal vs. Headless

Orbit strictly separates two seat models (enforced by `orbit transport doctor`, `orbit install`, and `orbit watch`):

| Seat Model | Transports | Live Same-Session Window (`orbit watch`) | How Wakes Arrive |
| --- | --- | --- | --- |
| **Interactive Terminal** | `native_termd` *(built-in, recommended)*, `herdr_pane`, `rex_block`, `tmux_pane` | **Yes** — embedded directly inside `orbit tui` `Agents` (`native_termd`), or focuses/attaches your live external pane | Single-line wake prompt injected into the agent's live terminal input after readiness checks pass |
| **Headless ACP / RPC** | `acp`, `pi_rpc` | **No** (`WatchTarget::NotSupported`) — monitor in `orbit tui` Tab `2` (`Agents`) | JSON-RPC `session/resume` (or `session/load`) + `session/prompt` over stdio; no terminal input box |
| **Managed / Fallback** | `orbit_pty`, `cold_resume`, `external_card` | **No** | In-process PTY, bounded cold resume, or Decision Card fallback |

Default transport selection / fallback order:

```text
native_termd > herdr_pane > rex_block > tmux_pane > acp > external_card
```

---

## 2. End-to-End Wake Lifecycle

Every wake goes through five deterministic stages inside `orbit-actions` and `orbitd`:

```text
orbit handoff / orbit wake
  │
  ▼  1. Policy & Enqueue (.orbit/inbox/<role>.jsonl)
  │     • task.execution_mode == always_on
  │     • hop_count < max_hops (default 50) & !confirm_wake
  │     • target seat bound & live (else Decision Card)
  │     • records target_seat (seat / session ID) + origin_event_id + force flag
  │
  ▼  2. Coalescing & Pre-Injection Superseded Guards (orbitd)
  │     • grouped by (task_id, target_role, target_seat)
  │     • older pending tickets for the SAME seat -> Superseded (0 tokens spent)
  │     • closed task or target seat already advanced board -> Superseded
  │
  ▼  3. Transport Readiness Preflight (read-only, before InFlight WAL)
  │     • Hard Fail-Closed -> Decision Card (never bypassed, even by --force)
  │     • Soft Deferred    -> backoff retry (400ms -> 1s -> 2s -> 4s -> 5s)
  │     • Ready            -> proceed
  │
  ▼  4. Atomic InFlight Claim (AdvisoryLock on effects.jsonl)
  │     • re-checks that a concurrent handoff did not retire the ticket as Superseded
  │     • if already terminal/in_flight -> abort with 0 bytes injected
  │
  ▼  5. Bounded Delivery & Verify-Once Submit
        • single-line prompt (<= 280 chars) -> settle delay -> Enter
        • post-submit check: at most ONE retry Enter (never re-types prompt text)
```

### 2.1 When a Wake Is Enqueued Automatically

- `orbit handoff` in `auto-wake` (`always_on`) mode auto-enqueues a wake when:
  - Target role differs from the caller's role (cross-role only — an agent never auto-wakes itself).
  - Task state is `ready` or `review` (or `running` when `--next` / `--next-role` is explicitly passed).
  - `--no-wake` was **not** passed (and `orbit tui` Save uses `NoWake`, so saving edits never fires a surprise wake).
- `orbit wake --task <T> --role <R> [--msg ...] [--force]` explicitly enqueues a wake through the exact same policy checks (rejecting closed tasks and blank messages).

### 2.2 Coalescing, Lane Isolation & Multi-Agent Safety (`target_seat`)

`orbitd` groups pending inbox tickets and spawns concurrent `EffectWorker` lanes by the 3-tuple:

```text
(task_id, target_role, target_seat)
```

- **Same seat, multiple wakes:** If multiple non-terminal wakes accumulate for the exact same `(task_id, target_role, target_seat)` (including tickets sleeping in defer backoff), `orbitd` retires all older tickets as `Superseded` and delivers **only the newest ticket**. If *any* ticket in the coalesced batch had `force: true`, the surviving ticket inherits `force: true` and bypasses defer backoff immediately.
- **Multiple agents in the same role & task:** Each `InboxMessage` carries `target_seat` (JSON aliases: `role_id`, `seat_id`, e.g. `executor/pi-1` vs. `executor/pi-2` or `executor:backend` vs. `executor:ui`). Tickets addressed to different seats in the same `(task_id, role)`:
  - **Never coalesce** into each other.
  - Execute in **independent parallel worker lanes** so a busy or deferred sibling never blocks another seat.
  - Resolve strictly to their matching `session_id` (and fail closed if that specific seat was unbound).
- **Backward compatibility:** Legacy inbox tickets with `target_seat: null` resolve against the single bound seat for `(task_id, role)` so in-flight upgrades coalesce cleanly without duplicate wakes.

### 2.3 Parallel-Race Protection (`EffectStatus::Superseded`)

If Agent B finishes and enqueues a wake while Agent A is still working, and Agent A notices Agent B's result and advances the board before ending its turn:

1. **Same-turn retirement:** When Agent A calls `orbit handoff` and either closes the task (`done` / `cancelled`) or hands ownership away from itself, `orbit-actions` immediately retires Agent A's pending non-forced wake tickets in `.orbit/daemon/effects.jsonl` as `Superseded` *before* Agent A goes idle. On open tasks, retirement is scoped to Agent A's own `target_seat`, never touching sibling seats or `in_flight` / `force: true` wakes.
2. **Pre-injection daemon guard:** Before probing the terminal, `orbitd` retires the ticket as `Superseded` if the task is terminal (`done`/`cancelled`), or if `!ticket.force` and `events.jsonl` shows that the target seat already recorded a newer `Handoff` after `ticket.origin_event_id` that moved `task.next` away from the target role.
3. **Atomic `InFlight` claim:** Immediately before writing bytes to the terminal, `orbitd` acquires `AdvisoryLock` on `effects.jsonl` via `try_transition_to_in_flight()`. If a concurrent `handoff` retired the ticket while async `check_readiness()` was running, delivery aborts with **zero bytes injected**.

### 2.4 Retry Cadence, Watchdog Sweep & Crash Recovery

- **Deferred retry schedule:**
  - **1st retry:** `400ms` (configurable via `ORBIT_DEFER_FIRST_RETRY_MS`, clamped `25..=2000ms`, capped by `ORBIT_DEFER_BACKOFF_BASE_MS`).
  - **2nd+ retries:** Exponential backoff `1s → 2s → 4s → 5s` (`ORBIT_DEFER_BACKOFF_BASE_MS`, default `1000ms`, max `5000ms`).
  - **Wake-on-idle backoff bypass:** If an authoritative `Hook` or `ACP` report updates the seat to `Idle` while a wake is sleeping in defer backoff, `orbitd` bypasses the remaining backoff timer and retries on the very next poll tick.
- **Zero-bloat live deferrals:** Only the first `Deferred` transition for a ticket appends to `.orbit/daemon/effects.jsonl`. Subsequent retries update live retry metadata (`next_retry_at_ms`, `consecutive_defers`, `reason`) in `.orbit/seat-status/<task_id>/<seat_key>.json` so long deferrals never bloat the WAL.
- **Live visibility:** Active deferred wakes (reason tag, `:slot` seat key, and next retry countdown) appear in `orbit daemon status`, `orbit tui` **Board** seat roster (`[deferred (draft) · retry in 2s]`), and `orbit tui` **Live** header (with a cross-role `⏳ Wake deferred:` notice).
- **Periodic background watchdog:** On every daemon loop tick (throttled by `ORBIT_WATCHDOG_INTERVAL_MS`, default `2000ms`), `orbitd` sweeps active non-terminal tasks even when there is **zero inbox traffic** — advancing `unacked` wake grace timers, detecting `stalled after compact` owners, catching crashed/bare-shell agents, recovering reopened agents in place, and auto-dismissing resolved `daemon:seat_crashed` Decision Cards.
- **Crash recovery:** If `orbitd` crashes (`SIGKILL`) while a ticket is `in_flight`, startup recovery retires it to `Unverifiable` and opens a `stranded_effect` Decision Card. `orbitd` **never** blindly re-sends an `in_flight` prompt.

---

## 3. Terminal & Transport Behavior Matrix

| Condition / Signal | `rex_block` (Rex `1.0.1`, API `>= 31`) | `herdr_pane` (Herdr `0.7.4`, proto `>= 16`) | `tmux_pane` | `native_termd` *(built-in `orbit termd`, recommended)* | `acp` (Headless JSON-RPC) |
| --- | --- | --- | --- | --- | --- |
| **Seat model** | Interactive Terminal | Interactive Terminal | Interactive Terminal | Interactive Terminal | Headless ACP |
| **Handle format** | `rex://block:<uuid>[@<server>]` | `herdr://[<session>/]<pane_id>` | `%<pane_id>` (e.g. `%42`) | `termd://<term_id>` | `acp_session_id` (+ optional `cmd:...`) |
| **Pane / process exited** | `FailedClosed` (`seat_offline`) via `process.last_exit != null` | `FailedClosed` (`seat_offline`) when no foreground proc & no `shell_pid` | `FailedClosed` (`seat_offline`) via `pane_dead=1` | `FailedClosed` (`seat_offline`) via PTY holder exit | `FailedClosed` if adapter / session missing |
| **Agent exited to bare shell** *(sh/bash/zsh/fish/pwsh/powershell)* | `FailedClosed` (`seat_agent_exited`) via `process.foreground` *(skipped if agent ancestor or fresh `Hook: Working`)* | `FailedClosed` (`seat_agent_exited`) via `pane process-info` *(runs before scroll; skipped if descendant agent PID or fresh `Hook: Working`)* | `FailedClosed` (`seat_agent_exited`) via `pane_current_command` *(runs before copy-mode; skipped if descendant agent PID or fresh `Hook: Working`)* | `FailedClosed` (`seat_agent_exited`) via PTY child inspection | N/A (direct adapter subprocess) |
| **User scrolled up / copy-mode** | **Wakes** *(Rex `1.0.1` scroll offset is client-side, not server-observable)* | **Deferred (`scroll`)** when `pane.scroll.offset_from_bottom > 0` | **Deferred (`copy_mode`)** when `pane_in_mode=1` | **Wakes non-disruptively** — `Observer` viewports never hijack scroll/focus | N/A (no terminal viewport) |
| **User typing in input box (`draft_wait`)** | **Deferred (`draft`)** via `OSC 7577` + `HarnessInputProfile` on `capture` tail (64 lines) | **Deferred (`draft`)** via `OSC 7577` + `HarnessInputProfile` on `pane read` (64 lines) | **Deferred (`draft`)** via `OSC 7577` + `HarnessInputProfile` on `capture-pane -p -e -J` | **Atomic `Deferred (`draft`)`** via `termd` input/OSC 7577 state | N/A (headless turn queue) |
| **Agent busy / working** | **Deferred (`busy`)** via authoritative `ACP`/`Hook` status first → `program_status` (OSC 7501 rev 0.4) → OSC → TUI spinners | **Deferred (`busy`)** via authoritative `ACP`/`Hook` status first → `pane.agent_status` → OSC → TUI spinners | **Deferred (`busy`)** via authoritative `ACP`/`Hook` status first → `OSC 7501 rev 0.4` → TUI spinners | **Deferred (`busy`)** via authoritative `ACP`/`Hook` → native `OSC 7501 rev 0.4` | Serialized per `(task_id, role, target_seat)` lane |
| **Streaming output (no settled OSC/native signal)** | **Deferred (`streaming`)** via 2-sample `capture` diff (`250ms`) | **Deferred (`streaming`)** via 2-sample `pane read` diff (`250ms`) | **Deferred (`streaming`)** via 2-sample `capture-pane` diff (`250ms`) | Native VT activity tracking | Streaming `session/update` tracked over JSON-RPC |
| **Interactive approval / picker modal** | **Deferred (`modal`)** (bottom-anchored dialog check) | **Deferred (`modal`)** (bottom-anchored dialog check) | **Deferred (`modal`)** (bottom-anchored dialog check) | **Deferred (`modal`)** / `OSC 7501 blocked` | Bridged to live Orbit Decision Card (`supervised` / `workspace_auto` / `fail_closed`) |
| **Password / no-echo prompt** | **`FailedClosed` (`seat_password_prompt`)** via `input_mode` (`echo=false && canonical=true`) → Decision Card | Not natively exposed (falls back to heuristics / stability) | Not natively exposed (falls back to heuristics / stability) | **`FailedClosed` (`seat_password_prompt`)** via PTY termios | N/A |
| **Under `orbit wake --force`** | Skips `draft`/`busy`/`modal`/`streaming`; **enforces** `seat_offline`, `seat_agent_exited`, `seat_password_prompt` | Skips `scroll`/`draft`/`busy`/`modal`/`streaming`; **enforces** `seat_offline`, `seat_agent_exited` | Skips `draft`/`busy`/`modal`/`streaming`; **enforces** `copy_mode`, `seat_offline`, `seat_agent_exited` | Skips soft deferrals; **enforces** fail-closed guards | Bypasses defer backoff; enforces policy & seat liveness |
| **Text injection & submit** | `rex send -s <B> -b <B> -- <prompt>` + `150ms` + `rex send-key ... enter` + `250ms` verify *(up to 3 Enter retries on Codex without retyping)* | `herdr pane send-text <P> <prompt>` *(no `--`)* + `250ms` + `pane send-keys <P> enter` + `250ms` verify *(up to 3 Enter retries on Codex without retyping)* | `tmux send-keys -t <P> -l <prompt>` + `150ms` + `send-keys Enter` + `250ms` verify *(up to 3 Enter retries on Codex without retyping)* | Native protocol `inject_wake` + ACK | JSON-RPC `session/prompt` |

---

## 4. Shared Readiness Layers (Interactive Terminals)

### 4.1 Hard Fail-Closed Order (Always Checked First)

Every interactive transport evaluates fail-closed guards **before** soft deferral checks so `orbit wake --force` can never inject a wake prompt into a dead pane, a bare shell, or a password prompt:

1. **Handle & server reachability:** Missing/invalid handle or unreachable server/pane → `FailedClosed` (`*_missing`, `*_unavailable`, `*_unreachable`).
2. **Process liveness:** Dead pane / exited child → `FailedClosed` (`seat_offline`).
3. **Bare-shell exit guard:** If the bound seat declares a known interactive agent harness (`pi`, `antigravity`/`agy`, `claude`/`claude-code`, `codex`, `gemini`, `opencode`, `cursor`, `goose`, `amp`, `cline`, `kimi-code`, `qwen-code`) and the foreground command has dropped back to a bare shell (`sh`, `bash`, `zsh`, `fish`, `dash`, `ksh`, `csh`, `tcsh`, `nu`, `pwsh`, `powershell`, with or without `.exe`) — **and** neither process ancestry/descendants (`rex` ancestors, Unix `tmux`/`herdr` child-agent lookup) nor a fresh authoritative `Hook`/`ACP` `Working` report indicates an active shell tool call — → `FailedClosed` (`seat_agent_exited`). Intentional shell seats (`harness: None`) are still allowed.
4. **No-echo password prompt (`rex_block`):** `echo == false && canonical == true` → immediate `FailedClosed` (`seat_password_prompt`) Decision Card so a hidden password prompt never silently defers forever.

### 4.2 Input-Box Detection (`OSC 7577` + `HarnessInputProfile`)

Draft detection follows strict precedence to minimize false positives:

1. **Explicit `OSC 7577` signal wins** when it is the most recent OSC code:
   - `draft=1` / `draft=true` / `draft=dirty` → `Deferred (draft)`.
   - `draft=0` / `draft=false` / `draft=empty` (with `last_osc_code == Some(7577)`) → skips text heuristics (`has_explicit_empty_draft()`). Reset on `OSC 133;A`.
2. **Harness-specific `HarnessInputProfile` table** (keyed by `session.harness`):
   - `pi` checks both the bordered editor and the default divider-only box. It scans upward to the preceding divider even for tall drafts over 14 lines, recognizes overflow markers such as `↑ 6 more` and `↓ 10 more`, and ignores the model status row. An empty box is idle.
   - `antigravity` / `agy` treats dim hints and mode labels such as `> Plan mode: read-only planning (shift+tab to cycle)` as idle placeholders. Typed text such as `> please review this diff` defers delivery.
   - `claude-code`: unbordered `❯ `, `> `, `claude> ` *(ignores `$ ` shell snippets in prose)*.
   - `codex`: unbordered `› `, `❯ `, `> `, `codex> `.
   - `shell`: unbordered `$ `, `% `, `# `, `❯ `, `> `.
   - `generic`: fallback union when harness is unknown.

### 4.3 Interactive Approval / Choice Modal Guard

To avoid typing a wake line into a live permission or selection dialog:

- **Empty idle prompt short-circuit:** If the bottom of the pane renders a clean empty idle prompt (empty Pi bordered box or bare `>` / `❯` / `›` / `$` / `%` / `#` above footer chrome), modal detection immediately returns `false` so agent prose mentioning `"Allow once"` or `"[y/N]"` earlier in the scrollback can never wedge wakes.
- **Anchored bottom checks:** Otherwise, checks the bottom 2 non-chrome lines for `[y/N]`, `[Y/n]`, `(y/n)` and the bottom 8 lines for picker footers (`Enter to select`, `Use arrow keys`, `Space to toggle`, `↑/↓ to navigate`) or anchored permission options (`1. Allow once`, `❯ Allow always`, `Deny`, etc.) → `Deferred (modal)`.

### 4.4 Busy Indicators & 2-Sample Stability

- **Native status first:** `rex_block` checks server-side `program_status` (OSC 7501 rev 0.4, ignoring stale records whose `owner.pid` is no longer live); `herdr_pane` checks `pane.agent_status` (`working`/`blocked` → defer; `idle`/`done` → settled).
- **In-band OSC & TUI chrome:** `OSC 7501` `working`/`blocked`, explicit busy banners (`⚙ WORKING`, `Running command...`, `Esc to interrupt`, `Interrupt (Esc)`), and Braille spinners (`⠋..⣷`) on the 2 non-chrome lines directly above the input box.
- **2-sample stability check:** When no settled native or OSC signal is present, `orbitd` captures twice separated by `250ms`, normalizes ANSI/trailing whitespace, and defers (`streaming`) if output is still changing.

---

## 5. Per-Terminal Notes & Known Quirks

### 5.1 `rex_block` (Rex)
- Every `rex` invocation passes `--autostart=false` (so probes never auto-launch a Rex server) and `-s <block_id>` (required by Rex `1.0.1` whenever `orbitd` runs outside the target session).
- `rex send` uses `--` before the prompt so leading `-` characters are never parsed as flags.
- **Scrollback caveat:** Rex `1.0.1` tracks scroll position client-side inside the Rex GUI/terminal client rather than on the server block API, so `orbitd` cannot observe whether you are scrolled up in Rex today.
- **Password prompts:** Rex exposes `com.superlogical.terminal.input_mode` on Unix; when `echo=false && canonical=true`, Orbit escalates directly to a `seat_password_prompt` Decision Card.

### 5.2 `herdr_pane` (Herdr)
- `pane process-info` runs **before** `scroll.offset_from_bottom > 0` so `--force` can override a scrollback defer without ever bypassing `seat_offline` or `seat_agent_exited`.
- `herdr pane send-text <pane_id> <prompt>` intentionally omits `--` (Herdr `0.7.4` types `--` literally into the pane) and uses a `250ms` default submit delay (`ORBIT_HERDR_SUBMIT_DELAY_MS`) before `pane send-keys <pane_id> enter`.
- `pane.revision` does not increment on regular shell output in Herdr `0.7.4`, so Orbit relies on 2-sample `pane read --source recent-unwrapped --lines 64 --format text` diffs when `agent_status` is not settled.

### 5.3 `tmux_pane` (tmux)
- Single-call `tmux display-message -p -t <pane>` inspects `pane_dead`, `pane_current_command`, and `pane_in_mode` in that exact order.
- **`pane_in_mode` (copy-mode / `prefix + [`):** Even `orbit wake --force` **will not** bypass tmux copy-mode, because `tmux send-keys` delivered while in copy-mode interacts with copy-mode keybindings rather than the agent's stdin. Exit copy-mode (`q` / `Esc`) and the deferred wake delivers on the next tick.

### 5.4 `acp` (Headless ACP v1)
- No terminal viewport, input box, or keystroke injection exists; `orbitd` attaches on demand via JSON-RPC 2.0 over stdio using `session/resume` (falling back to `session/load`) and never calls `session/new`.
- Tool permissions follow `acp_permission_policy` (`supervised`, `workspace_auto`, or `fail_closed`) — see [ACP Always-On Wake-Ups](../guides/acp-always-on.md).

---

## 6. "What Happens If I Am..." Quick Reference

| Your Current Situation | Result on Interactive Seat | Next Action |
| --- | --- | --- |
| **Typing a message in the agent's input box** | **Deferred (`draft`)** — retries `400ms → 1s → 2s → 4s → 5s` | Send or clear your draft; wake delivers automatically (or run `orbit wake --force`) |
| **Agent is actively running / streaming** | **Deferred (`busy` / `streaming`)** | Wait for turn completion; wake delivers automatically once idle |
| **Scrolling up to read history in `tmux` (`prefix + [`)** | **Deferred (`copy_mode`)** *(protected even under `--force`)* | Press `q`/`Esc` to return to live pane |
| **Scrolling up to read history in `herdr`** | **Deferred (`scroll`)** | Scroll back to bottom (or run `orbit wake --force`) |
| **Scrolling up to read history in `rex`** | **Wakes normally** *(scroll is client-side in Rex `1.0.1`)* | No action needed |
| **Answering a tool approval / picker prompt** | **Deferred (`modal`)** | Answer or cancel the dialog; wake delivers once the idle prompt returns |
| **At a `sudo` / password prompt in `rex`** | **Decision Card (`seat_password_prompt`)** | Complete or cancel the password prompt, resolve the card, then wake |
| **Agent crashed / exited back to `zsh`/`bash`** | **Decision Card (`seat_agent_exited`)** | Relaunch the agent and rebind (`/bind-task`) |
| **Planner already reviewed Executor's work before wake fired** | **Retired as `Superseded`** *(0 bytes injected, 0 tokens wasted)* | None — board already moved forward |

---

## 7. Diagnostics, Overrides & Environment Knobs

### Inspecting Live Wake State

```bash
# Check orbitd liveness, effect counts, and active deferred wakes + retry timers
orbit daemon status --format text

# Inspect transport availability, selection order, seat model & scrollback policy
orbit transport doctor --format text

# Force a wake past soft deferrals (still enforces fail-closed & tmux copy-mode safety)
orbit wake --task <task_id> --role <role> --msg "Resume now" --force --format text
```

### Tunable Environment Variables

| Variable | Default | Bounds | Purpose |
| --- | --- | --- | --- |
| `ORBIT_DEFER_FIRST_RETRY_MS` | `400` *(or `base_ms` if smaller)* | `25..=2000` | Delay before the 1st retry after a `Deferred` check |
| `ORBIT_DEFER_BACKOFF_BASE_MS` | `1000` | `25..=5000` | Base for exponential retries (`base * 2^(n-2)`, capped at `5000ms`) |
| `ORBIT_TMUX_STABILITY_MS` | `250` | `0..=2000` | 2-sample screen stability gap for `tmux_pane` (`0` disables) |
| `ORBIT_REX_STABILITY_MS` | `250` | `0..=2000` | 2-sample screen stability gap for `rex_block` (`0` disables) |
| `ORBIT_HERDR_STABILITY_MS` | `250` | `0..=2000` | 2-sample screen stability gap for `herdr_pane` (`0` disables) |
| `ORBIT_TMUX_SUBMIT_DELAY_MS` | `150` | `0..=2000` | Settle pause between literal text and `Enter` in `tmux_pane` |
| `ORBIT_REX_SUBMIT_DELAY_MS` | `150` | `0..=2000` | Settle pause between `rex send` and `rex send-key enter` |
| `ORBIT_HERDR_SUBMIT_DELAY_MS` | `250` | `0..=2000` | Settle pause between `pane send-text` and `pane send-keys enter` |
| `ORBIT_{TMUX,REX,HERDR}_VERIFY_DELAY_MS` | `250` | `0..=2000` | Post-Enter verification delay before at most ONE retry `Enter` (`0` skips) |
| `ORBIT_WAKE_ACK_GRACE_SECS` | `20` | `1..=3600` | Grace window after wake delivery before an unacknowledged wake is flagged `unacked` |
| `ORBIT_STALL_DEBOUNCE_SECS` | `20` | `1..=3600` | Idle duration after compaction before the owner is marked `stalled after compact` |
| `ORBIT_TMUX_MIN_WIDTH` | `40` | `10..=500` | Minimum `tmux` pane width before `pane_too_small` deferral |
| `ORBIT_TMUX_MIN_HEIGHT` | `8` | `3..=200` | Minimum `tmux` pane height before `pane_too_small` deferral |

---

## 8. Unified Seat Status, Wake Handshake & Failure Detection

### 8.1 Unified Seat Status (single read-only snapshot)

Agent hooks and wake transports sit on **separate, cooperating layers**:

```text
Agent CLI (agy / pi / codex / claude / opencode)
   │  (1) Telemetry layer (orthogonal state observation)
   ▼
Agent Hooks ──▶ `orbit hook report` ──▶ .orbit/seat-status/<task>/<seat>.json
                                              │
                     ┌────────────────────────┴────────────────────────┐
                     ▼                                                 ▼
           orbit tui / orbit seats                                  orbitd
           (read-only display:                            (wake scheduler & watchdog)
            ACP > hook > probe)                                        │
                                    (2) Transport layer (delivery)     ▼
                                                      rex_block / herdr_pane / tmux_pane / acp
```

Transports (`rex_block`, `herdr_pane`, `tmux_pane`, `acp`) own **how** a wake prompt is
delivered; hooks own **what** the agent inside that pane is doing. When hooks are disabled
(`--no-hooks`), interactive transports continue working via their built-in OSC / screen-scrape
(`probe`) fallback.

Per-seat volatile runtime state is written atomically to
`.orbit/seat-status/<task_id>/<seat_key>.json` (`SeatRuntimeStatus`) by agent hooks
(`orbit hook report --harness <id>`), the `orbitd` watchdog, and probe fallbacks:

- **Zero `board_revision` churn:** volatile runtime telemetry never mutates `state.md` or
  `events.jsonl`, so status updates never invalidate board CAS revisions or pending wakes.
- **Precedence `ACP > hook > probe`:** `orbit-tui`, `orbit seats`, and `orbit daemon status`
  arbitrate strictly `ACP` (headless JSON-RPC observations) over `Hook`
  (`orbit hook report`) over `Probe` (transcript/screen heuristics). `Daemon` `crashed` /
  `stalled` transitions are honored when fresher than the last hook/ACP update; verified
  `Idle` from any source is never overridden to `Working` just because `state.md` says
  `State: running`.
- **States:** `working`, `blocked`, `idle`, `crashed`, `stalled` (including
  `stalled after compact`). Stale status files whose `session_id` no longer matches the bound
  seat are ignored.
- **Read-only consumers:** `orbit-tui` stays 100% pure synchronous read-only on
  `.orbit/seat-status/` (zero subprocesses, zero writes).

### 8.2 Wake Handshake State Machine

Orbit coalesces pending wakes per task and seat. On delivery it records `pending_ack_ticket_id`, `delivered_at_ms` and the current event ID. A later handoff by that seat can acknowledge delivery.

When a wake arrives during an active turn (`queued_turn`), `ack_wait_for_idle` stays true. The current turn’s heartbeats cannot acknowledge it. The first `idle` starts the grace period. A new `working` or `blocked` transition acknowledges the wake. Idle, stop and compact reports alone never acknowledge it.

When Pi starts a `[Orbit wake …]` or `[Orbit notify …]` user message queued via `steer` or `followUp`, `message_start` sends `wake_ack` without waiting for idle. During active turns only, a `heartbeat` every 180 seconds refreshes liveness without acknowledging a wake. Pi serializes reports so earlier heartbeats finish before end events.

After `ORBIT_WAKE_ACK_GRACE_SECS` (default 20 seconds), an outstanding wake shows `[unacked wake]`. Orbit does not send another copy. An idle owner can still become `stalled`.

### 8.3 Crash Detection & Bare-Shell Guard

A shell tool can temporarily put `bash`, `sh` or PowerShell in the foreground. Rex checks process ancestors. On Unix, tmux and Herdr check for a matching agent below the pane shell. A fresh ACP or hook `working` observation also protects an active turn. A genuine return to a bare shell fails closed with `seat_agent_exited`.

After an in-place restart, hooks refresh the live PID and working directory in `.orbit/sessions.json` without changing the task revision. The watchdog checks for a reopened agent before declaring a crash. Recovery dismisses pending `daemon:seat_crashed` cards for that seat only. Clean exits do not open crash cards.

### 8.4 Post-Compaction & Stalled-Owner Detection

Tool and turn heartbeats refresh active seats at a default interval of 12 seconds. ACP, hook and probe observations expire after 600 seconds across the CLI, TUI and daemon. Daemon crash and stall states persist until recovery. Check `.orbit/daemon/hook-drops.log` for ambiguous or unmatched reports.

`PostCompact` and `session.compacted` preserve a running turn. Pi reports `session_compact` with its current activity and uses `session_compact_failed` on failure. A later heartbeat clears the compact marker. If the owner stops after compaction and stays idle past `ORBIT_STALL_DEBOUNCE_SECS` (20 seconds by default), the watchdog can report `stalled after compact` without retrying. Manual seats and deferred wakes are excluded.

Pi reports UI and headless roots and filters child agents. Codex `SessionEnd` signals clean exit. Codex and Claude Code `PostToolUse` immediately clear permission blocks. Claude `Notification` distinguishes permission and elicitation prompts from idle and informational messages.

### 8.5 `pane_too_small` & Defer Reason Priority

- `tmux_pane` checks pane dimensions before input heuristics: if
  `width < ORBIT_TMUX_MIN_WIDTH` (default `40`) or `height < ORBIT_TMUX_MIN_HEIGHT`
  (default `8`), the wake defers with reason `pane_too_small` (enlarge/zoom the pane or rely
  on agent hooks). A verified `Hook: Idle` skips only the size limit. Orbit still checks for drafts, confirmation dialogs and screen stability.
- Soft deferral reason priority is deterministic: **`busy > draft`** — while an agent is still
  running/streaming the reason is `busy`; `draft` is only reported when the input box contains
  an unsent user draft and the agent is otherwise idle.

See also: [CLI Reference](../reference/cli.md) · [Configuration Files](../reference/configuration.md) · [ACP Always-On Wake-Ups](../guides/acp-always-on.md) · [Trust & Security](../reference/security.md).
