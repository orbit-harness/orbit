# CLI Reference

Every `orbit` command supports `--root <ROOT>` (auto-detected via `ORBIT_TARGET_ROOT`, ancestor `ORBIT.md`/`.orbit/`, or Git common dir) and `--timeout <SECS>`. Most commands support `--format json | text`.

Run `orbit` with no subcommand for a quick workspace overview / getting-started card, or `orbit <command> --help` for full option details. See [Configuration Files](configuration.md) for all `~/.config/orbit/` and `.orbit/` config files.

---

## Installation, Setup & Health

| Command | What it does | Example |
|---|---|---|
| `orbit` *(bare)* | Print a workspace summary (inside an Orbit repo) or quick-start card (in an empty dir) | `orbit` |
| `orbit install --global` | Interactive EN/ZH guided installer (`--yes`, `--profile full\|core\|minimal`, `--skills`, `--harnesses`, `--lang en\|zh`, `--dry-run`) | `orbit install --global` |
| `orbit init` | Initialize `ORBIT.md` and `.orbit/` in any Git repo, linked worktree, or plain folder (`--vendor` adds Python `coord.py`) | `orbit init` |
| `orbit update` | SHA256SUMS-verified online (or `--source-dir`) self-update with `CHANGELOG.md` delta (`--dry-run` / `--apply` / `--yes`) | `orbit update` |
| `orbit uninstall` | Safe-by-default global or `--repo` uninstall (preserves `~/.config/orbit/` & repo `.orbit/tasks/` unless `--purge` / `--purge-tasks`) | `orbit uninstall --dry-run` |
| `orbit doctor` | Strictly read-only workspace health check (schema, torn JSONL, links, stale claims) | `orbit doctor --format text` |
| `orbit migrate` | Lossless, paused-writer & backup-gated `v4` Markdown → `v5` JsonlDir migration | `orbit migrate --dry-run` |
| `orbit guide [topic]` | Print compile-time embedded offline guides (`trust`, `tools`, etc.) | `orbit guide trust` |

---

## Tasks, Handoffs, Decisions & Slices

| Command | What it does | Example |
|---|---|---|
| `orbit status` | Read-only global or single-task (`--task <id>`) status with `[STALE?]` hints | `orbit status --format text` |
| `orbit init-task` | Create a new task folder (`.orbit/tasks/<id>/`) as a `cowork` or `solo` working unit (defaults to `--execution auto-wake`; pass `--execution manual` to opt out; `always-on` accepted as alias) | `orbit init-task --task hello --goal "fix bug" --by planner --mode solo` |
| `orbit handoff` | Record an atomic CAS-checked handoff updating `State` and `Next` | `orbit handoff --task hello --by planner --state ready --next "Executor: run tests" --msg "Ready"` |
| `orbit decide` | Record an atomic decision (`--kind correction` for retrospective lessons) | `orbit decide --task hello --by planner --msg "Use JSONL SSOT"` |
| `orbit set-state` | Transition workflow state (`ready`, `running`, `blocked`, `review`, `done`, `cancelled`) | `orbit set-state --task hello --state done --by planner` |
| `orbit slice` | Manage parallel slices (`upsert`, `list`, `ready`) with `(slice_id, attempt_id)` fencing & DAG edges | `orbit slice upsert --task hello --slice s1 --title "Add test" --by planner` |
| `orbit ready` | List zero-blocker ready tasks or slices respecting `blocks` edges | `orbit ready --task hello --format text` |
| `orbit card` | Open/list/answer HITL Decision Cards (`select`, `confirm`, `input`, `editor`) | `orbit card list --task hello` |
| `orbit exec` | Run a bounded command capturing `runs/<run_id>/{output.log,run.json}` | `orbit exec --task hello -- pytest` |

---

## Claims, Worktrees & Search

| Command | Purpose |
|---|---|
| `orbit claim` | Acquire an exclusive resource claim (`--task`, `--session`, `--resource`, `--pid`, `--ttl <secs>`) |
| `orbit release` | Release an active resource claim (`--task <id> --session <session> --claim <claim_id>`) |
| `orbit worktree` | Manage linked Git worktrees sharing one canonical `.orbit/` root |
| `orbit index` / `orbit search` | `orbit search` scans `.orbit/` directly (always fresh, no SQLite cache); `orbit index {search,rebuild,status}` is deprecated for one version and prints a warning to stderr while keeping stdout JSON valid |

---

## Wake Transports, ACP Always-On, Seats & Daemon

| Command | Purpose |
|---|---|
| `orbit transport doctor` | Inspect available wake transports (`herdr_pane`, `rex_block`, `tmux_pane`, `acp`, `external_card`) and explain active selection |
| `orbit transport use <backend>` | Persist your preferred default wake transport (`auto`, `herdr_pane`, `rex_block`, `tmux_pane`, `acp`, `external_card`) globally or `--local` |
| `orbit transport config` | Configure fallback priority (`--fallback`) or explicit backend binary/socket paths (`--bin`, `--socket`) |
| `orbit watch --task <id> --role <r>` | Focus or attach to a live interactive terminal seat (`herdr_pane`, `rex_block`, `tmux_pane`) for same-session watching |
| `orbit acp list` | Show all 14 ACP v1 harnesses (availability, tier, command) |
| `orbit acp use <harnesses...>` | Persist your default ACP harnesses in global (or `--local`) `settings.json` |
| `orbit acp doctor` | Live-probe configured (or `--all` / `--harness`) ACP adapters via `initialize` (zero LLM spend) |
| `orbit acp sessions --harness <h>` | List discoverable ACP sessions (`initialize` + `session/list`) |
| `orbit acp models --harness <h>` | Live-discover available models and thinking levels (zero LLM spend) |
| `orbit acp config` | View/set default ACP model/thinking profiles and Live tab settings (`--live-thoughts`, `--live-history`) |
| `orbit acp logs --task <id>` | Print coalesced ACP live transcript blocks from `acp_events.jsonl` |
| `orbit bind` / `orbit unbind` / `orbit seats` | Bind/unbind human-controlled role seats (`--transport herdr_pane\|rex_block\|tmux_pane\|acp\|external_card`, `--handle`, `--acp-session`, `--latest`, `--new-session`, `--cwd`, `--model`, `--thinking`, `--replace`) |
| `orbit mode` | Configure `auto-wake` (default; `always-on` accepted as alias) vs `manual`, `--acp-permissions supervised\|workspace_auto`, `--max-hops`, `--reset-hops` (`--by` optional, defaults to `human`) |
| `orbit wake` | Explicitly enqueue a wake for a bound role (`--force` bypasses soft draft/busy deferrals while keeping policy & seat checks) |
| `orbit daemon start\|status\|stop\|tick` | Manage the optional background `orbitd` wake daemon (`start --background`) |
| `orbit run` | Run a wrapped persistent session (binds seat on start, auto-unbinds on exit) |

---

## Terminal Cockpit

| Command | Purpose |
|---|---|
| `orbit tui` | Launch the 4-tab Ratatui cockpit (`--theme terminal\|gray\|dark\|light`, `--ascii`, `--task <id>`, `--readonly`) |
