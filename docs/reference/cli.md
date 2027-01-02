# CLI Reference

Every `orbit` command supports `--root <ROOT>` (auto-detected via `ORBIT_TARGET_ROOT`, ancestor `ORBIT.md`/`.orbit/`, or Git common dir) and `--timeout <SECS>`. Most commands support `--format json | text`.

Run `orbit` with no subcommand for a quick workspace overview / getting-started card, or `orbit <command> --help` for full option details. For a task-oriented walkthrough of everyday commands and scripting, see the [CLI Workflow Guide](../guides/cli-workflow.md). See [Configuration Files](configuration.md) for all `~/.config/orbit/` and `.orbit/` config files.

---

## Everyday Commands

Use these first. The tables below list every subcommand.

| Command | When to run | What it changes |
|---|---|---|
| `orbit install --global` | First global setup, or later to refresh / reconfigure language, skills, harnesses, transport, or hooks | Writes `~/.local/bin/orbit`, `~/.config/orbit/`, global skills, and (unless `--no-hooks`) agent hook adapters. Safe to re-run. |
| `orbit init` | Once per repository or folder | Creates that workspace's `ORBIT.md` and `.orbit/`. Does not install the global binary. |
| `orbit tui` | Daily cockpit | Opens the 4-tab terminal UI. Offers `orbit init` if the folder is not initialized yet. |
| `orbit status` | Check the board | Read-only task / seat summary. |
| `orbit doctor` | After install, update, or a suspicious board | Read-only workspace + global harness-hook health check. |
| `orbit update` | Upgrade the installed binary and refresh global skills/hooks | Updates the binary, global skills, templates, and Orbit-managed hooks. Leaves repo `.orbit/tasks/` untouched. |
| `orbit uninstall --dry-run` | Before removing Orbit | Prints the exact paths that would be removed, cleaned, or preserved. |

**Command boundaries**

- `scripts/install.sh` / `scripts/install.ps1` download a SHA256SUMS-verified binary, then optionally run setup. They are not the same as `orbit install --global`.
- `orbit install --global` is global machine setup (`settings.json`, skills, hooks, optional router). Re-run it anytime.
- `orbit init` initializes **one** repo or folder.
- `orbit doctor` checks the current workspace and global harness hooks. `orbit transport doctor` checks wake-transport backends only.
- `orbit update` defaults to the latest **stable** GitHub Release (`/releases/latest`). Pass `--version <tag>` for a specific tag, or `--pre` for the newest release including pre-releases.

---

## Installation, Setup & Health

| Command | What it does | Example |
|---|---|---|
| `orbit` *(bare)* | Print a workspace summary (inside an Orbit repo) or quick-start card (in an empty dir) | `orbit` |
| `orbit install --global` | Global setup and sync. On a TTY with no extra flags, opens the guided wizard (fresh install) or the **Keep existing / Reconfigure / Cancel** picker (already installed). `--yes` accepts defaults without prompting. `--refresh` reuses saved `settings.json`. `--no-hooks` skips agent hook adapters. Also: `--profile full\|core\|minimal`, `--skills`, `--harnesses`, `--lang en\|zh`, `--dry-run` | `orbit install --global` |
| `orbit init` | Initialize `ORBIT.md` and `.orbit/` in any Git repo, linked worktree, or plain folder (`--vendor` adds Python `coord.py`) | `orbit init` |
| `orbit update` | SHA256SUMS-verified self-update. Default target is the latest **stable** release. `--version <tag>` pins a tag. `--pre` includes pre-releases. `--dry-run` previews. `--apply` / `--yes` apply without a prompt. `--force` re-downloads even when already on the target version | `orbit update --dry-run` |
| `orbit uninstall` | Safe-by-default global or `--repo` uninstall. Prints every path it will remove, clean, or preserve, then asks for confirmation on a TTY. Preserves `~/.config/orbit/*.json` and repo `.orbit/tasks/` unless `--purge` / `--purge-tasks` | `orbit uninstall --dry-run` |
| `orbit doctor` | Read-only workspace health check (schema, torn JSONL, links, stale claims) **and** global harness hook status (`installed` / `missing` / `unmanaged` / `invalid`) plus `hook_warnings` | `orbit doctor --format text` |
| `orbit migrate` | **One-off migration.** Lossless, paused-writer and backup-gated `v4` Markdown → `v5` JsonlDir conversion. Not part of everyday install/update | `orbit migrate --dry-run` |
| `orbit guide [topic]` | Print compile-time embedded offline guides (`trust`, `tools`, etc.) | `orbit guide trust` |

---

## Tasks, Handoffs, Decisions & Slices

| Command | What it does | Example |
|---|---|---|
| `orbit status` | Read-only global or single-task (`--task <id>`) status with `[STALE?]` hints | `orbit status --format text` |
| `orbit init-task` | Create a new task folder (`.orbit/tasks/<id>/`) as a `cowork` or `solo` working unit (defaults to `--execution auto-wake`; pass `--execution manual` to opt out; `always-on` accepted as alias) | `orbit init-task --task hello --goal "fix bug" --by planner --mode solo` |
| `orbit handoff` | Record an atomic CAS-checked handoff updating `State` and `Next` (`--to <seat\|role>` sets `Next` if `--next` is omitted, or routes wake to `--to` while storing `--next` text; `--wake` / `--no-wake`) | `orbit handoff --task hello --by planner --state ready --to executor:backend --next "executor:backend — run tests" --msg "Ready"` |
| `orbit notify` | Wake a bound seat or role without transferring `Next` (coalesced when busy; recorded in `## Notices`) | `orbit notify --task hello --by planner --to reviewer:security --msg "Please audit auth diff"` |
| `orbit decide` | Record an atomic decision (`--kind correction` for retrospective lessons) | `orbit decide --task hello --by planner --msg "Use JSONL SSOT"` |
| `orbit set-state` | Transition workflow state (`ready`, `running`, `blocked`, `review`, `done`, `cancelled`) | `orbit set-state --task hello --state done --by planner` |
| `orbit slice` | Manage parallel slices (`upsert`, `list`, `ready`) with `(slice_id, attempt_id)` fencing, `--owner <seat>`, `--write-scope`, & DAG edges | `orbit slice upsert --task hello --slice api --owner executor:api --write-scope "src/api/**" --title "Add test" --by planner` |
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
| `orbit transport doctor` | Inspect available wake transports (`herdr_pane`, `rex_block`, `tmux_pane`, `acp`, `external_card`) and explain active selection. This is **not** the workspace/`harness_hooks` check — use `orbit doctor` for that |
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
| `orbit role list\|show\|register\|retire\|restore` | Inspect and manage the 4-layer `ROLE.md` registry (built-ins `planner`, `executor`, `reviewer`, `tracker`, `solo` + `--scope global\|repo\|task` custom roles, `--task <id>` for task scope) |
| `orbit bind` / `orbit unbind` / `orbit seats` | Bind/unbind human-controlled role seats (`--role`, `--slot <name>` for multi-seat `<role>:<slot>`, `--notify` to ping a live planner on join, `--transport native_termd\|herdr_pane\|rex_block\|tmux_pane\|acp\|external_card`, `--handle`, `--acp-session`, `--latest`, `--new-session`, `--cwd`, `--model`, `--thinking`, `--replace`). `orbit seats` is strictly read-only, supports `--current` to match the active terminal pane (`$ORBIT_TERMD_TERM_ID`, `$HERDR_PANE_ID`, `$REX_BLOCK`, `$TMUX_PANE`) deterministically, and merges `.orbit/seat-status/` runtime state (`ACP > hook > termd > probe`): JSON adds skip-if-none `runtime_state`, `runtime_source`, `last_event`, `unacked`, and `runtime_detail`; text includes `handle=` / `acp_session=` when present and concise badges such as `[live · working]`, `[live · stalled (compact)]`, `[crashed]`, `[unacked]` |
| `orbit hook report --harness <id>` | **Internal / hook-invoked.** Called by installed agent hook adapters, not by hand. Reads stdin JSON or `--event`/`--state`/`--detail`/`--pid`/`--agent-session-id`/`--cwd`/`--handle` for `antigravity`/`agy`, `pi`, `codex`, `claude-code`, `opencode`. Writes volatile `.orbit/seat-status/<task_id>/<seat>.json` with zero `board_revision` churn; antigravity always prints `{}` |
| `orbit seat retire` | Safely retire a seat (`--task`, `--seat <role\|role:slot>`): cancels queued wakes, blocks stale `Next` / active claims unless `--next` / `--release-claims` / `--force` |
| `orbit mode` | Configure `auto-wake` (default; `always-on` accepted as alias) vs `manual`, `--acp-permissions supervised\|workspace_auto`, `--max-hops` (default `50`), `--reset-hops` (`--by` optional, defaults to `human`) |
| `orbit wake` | Explicitly enqueue a wake for a bound role (`--force` bypasses soft draft/busy deferrals while keeping policy & seat checks) |
| `orbit daemon start\|status\|stop\|tick` | Manage the optional background `orbitd` wake daemon (`start --background`) |
| `orbit termd serve\|status\|ls\|stop` | Manage Orbit's built-in native PTY server (`orbit-termd`) backing `native_termd` seats and `orbit tui` `Agents` |
| `orbit config template [--write]` | Print (or write to `~/.config/orbit/share/settings.example.jsonc`) the commented, module-categorized global JSONC config template |
| `orbit run` | Run a wrapped persistent session (binds seat on start, auto-unbinds on exit) |

---

## Terminal Cockpit

| Command | Purpose |
|---|---|
| `orbit tui` | Launch the 4-tab Ratatui cockpit (`--theme terminal\|gray\|dark\|light`, `--ascii`, `--task <id>`, `--readonly`) |

---

## Seat Status, Hooks & Tuning Environment Variables

### `orbit hook report` & unified seat status

- `orbit hook report` is **internal / hook-invoked**. Users do not run it during install, update, or daily work. Installed adapters call `orbit hook report --harness <antigravity\|pi\|codex\|claude-code\|opencode> ...`.
- It reads an optional native JSON payload from stdin and updates the bound seat's volatile runtime snapshot under `.orbit/seat-status/<task_id>/<seat_key>.json` (`state`, `source`, `last_event`, `unacked`, `deferred`) without touching `state.md` / `board_revision`.
- Consumers (`orbit tui`, `orbit seats`, `orbit daemon status`) arbitrate per seat with strict precedence **`ACP > hook > probe`**. Verified `idle` is preserved; `stalled` (`stalled after compact`), `crashed`, and `unacked` wake warnings are surfaced directly.
- `orbit doctor` reports `HOOK:` and `HOOK-WARN:` details without editing files. With hooks enabled, a configured adapter marked `missing`, `invalid` or `unmanaged`, or Codex `hooks = false`, returns exit 1 and JSON `ok: false`. Repair the configuration and run `orbit install --global --refresh`. Pending Codex trust is advisory. If you opted out with `orbit install --global --no-hooks`, hook findings remain visible and do not affect the exit code.
- `orbit update --pre` includes pre-releases. Online latest selection rejects a SemVer downgrade even in `--dry-run`. Use an explicit `--version` tag or `--force` for an intentional downgrade.
- `orbit daemon status --format text` shows deferred seats such as `executor:w4`, nonzero `unacked`, `crashed` and `stalled` counts, and a warning if daemon and CLI versions differ. Run `orbit daemon start --background` to replace a mismatched daemon. A matching daemon keeps its PID.
- Hook adapters are installed non-destructively by `orbit install --global` / `orbit update` (opt out with `--no-hooks`, persisted as `enable_agent_hooks: false` in `~/.config/orbit/settings.json`) and removed cleanly by `orbit uninstall`. User-owned hooks from other tools (for example Herdr or Orca) stay in place.

### Tuning environment variables

| Variable | Default | Purpose |
|---|---|---|
| `ORBIT_WAKE_ACK_GRACE_SECS` | `20` | Unacknowledged-wake (`unacked`) grace window after delivery |
| `ORBIT_STALL_DEBOUNCE_SECS` | `20` | Idle time after compaction before `stalled after compact` |
| `ORBIT_TMUX_MIN_WIDTH` | `40` | Minimum `tmux` pane width before `pane_too_small` deferral |
| `ORBIT_TMUX_MIN_HEIGHT` | `8` | Minimum `tmux` pane height before `pane_too_small` deferral |
