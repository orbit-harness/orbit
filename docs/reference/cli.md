# CLI Reference

Every `orbit` command supports `--root <ROOT>` (auto-detected via `ORBIT_TARGET_ROOT`, ancestor `ORBIT.md`/`.orbit/`, or Git common dir) and `--timeout <SECS>`. Most commands support `--format json | text`.

Run `orbit <command> --help` for full option details.

---

## Installation, Setup & Health

| Command | Purpose |
|---|---|
| `orbit install --global` | Interactive EN/ZH guided installer (`--yes`, `--profile full\|core\|minimal`, `--skills`, `--harnesses`, `--lang en\|zh`, `--dry-run`) |
| `orbit init` | 1-second per-repo `.orbit/` & `ORBIT.md` initialization (worktree & non-Git aware; `--vendor` adds standalone `coord.py`) |
| `orbit update --dry-run` / `--apply` | SHA256SUMS-verified binary + skills self-update with `CHANGELOG.md` delta |
| `orbit doctor` | Strictly read-only workspace health check (schema, torn JSONL, links, stale claims) |
| `orbit migrate` | Lossless, paused-writer & backup-gated `v4` Markdown → `v5` JsonlDir migration |
| `orbit guide <topic>` | Print compile-time embedded offline guides (e.g. `orbit guide trust`, `orbit guide tools`) |

---

## Tasks, Handoffs, Decisions & Slices

| Command | Purpose |
|---|---|
| `orbit status` | Read-only global or single-task (`--task <id>`) status with `[STALE?]` hints |
| `orbit init-task` | Create a new task (`--task <id> --goal "..." --mode cowork\|solo`) |
| `orbit handoff` | Record an atomic CAS-checked handoff (`--task`, `--by`, `--state`, `--next`, `--msg`, optional `--no-wake` / `--wake`) |
| `orbit decide` | Record an atomic decision (`--task`, `--by`, `--msg`, optional `--kind correction`) |
| `orbit set-state` | Transition workflow state (`ready`, `running`, `blocked`, `review`, `done`, `cancelled`) |
| `orbit slice` | Manage parallel slices (`(slice_id, attempt_id)` authority & dependency DAG) |
| `orbit ready` | List zero-blocker ready tasks or slices respecting `blocks` edges |
| `orbit card` | Manage HITL Decision Cards (`select`, `confirm`, `input`, `editor`) and answer them |
| `orbit exec` | Run a bounded command capturing `runs/<run_id>/{output.log,run.json}` |

---

## Claims, Worktrees & Search

| Command | Purpose |
|---|---|
| `orbit claim` | Acquire an exclusive resource claim (`--task`, `--session`, `--resource`, `--pid`, `--ttl`) |
| `orbit release` | Release an active resource claim (`--claim <id> --by <session>`) |
| `orbit worktree` | Manage linked Git worktrees sharing one canonical `.orbit/` root |
| `orbit index` / `orbit search` | Rebuild and query the disposable local-SSD SQLite cache (`~/.cache/orbit/index.sqlite`) |

---

## ACP Always-On, Seats & Daemon

| Command | Purpose |
|---|---|
| `orbit acp list` | Show all 14 ACP v1 harnesses (availability, tier, command) |
| `orbit acp use <harnesses...>` | Persist your default ACP harnesses in global (or `--local`) `settings.json` |
| `orbit acp doctor` | Live-probe configured (or `--all` / `--harness`) ACP adapters via `initialize` (zero LLM spend) |
| `orbit acp sessions --harness <h>` | List discoverable ACP sessions (`initialize` + `session/list`) |
| `orbit acp models --harness <h>` | Live-discover available models and thinking levels (zero LLM spend) |
| `orbit acp config` | View/set default ACP model/thinking profiles and Live tab settings (`--live-thoughts`, `--live-history`) |
| `orbit acp logs --task <id>` | Print coalesced ACP live transcript blocks from `acp_events.jsonl` |
| `orbit bind` / `orbit unbind` / `orbit seats` | Bind/unbind human-controlled role seats (`--transport acp`, `--latest`, `--new-session`, `--cwd`, `--model`, `--thinking`, `--replace`) |
| `orbit mode` | Configure `manual` vs `always_on`, `--acp-permissions supervised\|workspace_auto`, `--max-hops`, `--reset-hops` |
| `orbit trust` | Manage explicit project trust allowlist (`~/.config/orbit/trust.json`) |
| `orbit daemon start\|status\|stop\|tick` | Manage the optional background `orbitd` wake daemon (`start --background`) |
| `orbit run` | Run a wrapped persistent session (binds seat on start, auto-unbinds on exit) |

---

## Terminal Cockpit

| Command | Purpose |
|---|---|
| `orbit tui` | Launch the 4-tab Ratatui cockpit (`--theme terminal\|gray\|dark\|light`, `--ascii`, `--task <id>`, `--readonly`) |
