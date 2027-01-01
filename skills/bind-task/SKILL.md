---
name: bind-task
description: "Usage: /bind-task [task_id] [role] — Guided flow to bind this session to an Orbit task, role, and transport without loading sibling boards. Accepts zero arguments or natural language."
disable-model-invocation: true
---

# Bind task

Run only when invoked. Bare `/bind-task` is **recommended**. Batch choices into **one picker call** (`ask_question`/`AskUserQuestion`) or **one numbered message** (`1 2 1`/`defaults`) in text-only chat (Pi/Codex). Put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json`/prompt).

## Pre-flight (1 turn)

1. Run **one** command: `orbit status --format text && orbit seats --current --format text && orbit seats --format text && orbit role list --format text` (fallback: `coord.py status --format text`), reading `~/.config/orbit/settings.json` in parallel.
2. **Check current session binding first:** Use `orbit seats --current` (`$HERDR_PANE_ID`/`$REX_BLOCK`/`$TMUX_PANE` exact `handle=`; no prefix/PID match). If **already bound** (`<old_task>/<old_seat>`), ask `Unbind & rebind (Recommended)` / `Retire` / `Keep` (or `/bind-task retire|unbind`); retire via `orbit seat retire --task <old_task> --seat <old_seat>` (confirm `--next`/`--release-claims` if guarded) and stop.

## Guided flow (skip answered steps)

Batch unanswered choices (one picker call / one numbered message):
1. **Task** *(never guess by recency)*: Active tasks (`State`, short `Goal`/`Next`), `/create-task`, or `Discussion only`.
2. **Role:** Best open `(Recommended)` from `orbit role list` (built-ins `planner`/`executor`/`reviewer`/`tracker`/`solo` + custom `ROLE.md`); flag live seats (confirm `--replace`), or add `--slot <name>` for multi-seat `<role>:<slot>`.
3. **Transport** *(order & `(Recommended)` via `settings.json` `transport.default`/`fallback_order`, else `herdr_pane`>`rex_block`>`tmux_pane`>`acp`>`external_card`)*:
   - List enabled terminal backends (`herdr_pane`, `rex_block`, `tmux_pane`) separately even if sandbox hides env — Live wake.
   - `acp` *(ACP-capable)* — Headless JSON-RPC wake + `orbit tui` Live.
   - `external_card` — Manual focus; no daemon.

## Execute & load

1. If rebinding, run `orbit unbind --task <old_task> --role <old_role> [--slot <old_slot>] --session <old_session>` first.
2. Auto-detect harness/`cwd` (`Workspace:`) and `--session <seat>/<short_id>` from UUID suffix (not UUIDv7 prefix; never ask/probe `--help`/multiplexer CLI):
   ```bash
   orbit bind --task <task_id> --role <role> [--slot <name>] --session <seat>/<short_id> --harness <harness> --transport acp --latest [--replace]
   ```
   *(Or `--transport herdr_pane|rex_block|tmux_pane` — use unbound env directly, ask `--handle` only if empty/colliding — or `external_card`. Pass `--acp-session <id>` if known; retry `--replace` outside sandbox if `unverifiable`; never spawn.)*
3. Read **only** `ORBIT.md`, `.orbit/tasks/<task_id>/state.md`, active `stages/NN_*.md`, and this role's `ROLE.md` brief (`orbit status --task <task_id> --role <role>`). Report `task_id`, `seat`, `transport`, `Next`, claims.
