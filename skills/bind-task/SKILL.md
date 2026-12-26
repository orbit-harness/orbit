---
name: bind-task
description: "Usage: /bind-task [task_id] [role] — Guided adaptive single-choice flow to bind this session to an Orbit task, role, and transport without loading sibling boards. Accepts zero arguments or natural language."
disable-model-invocation: true
---

# Bind task

Run only when explicitly invoked. Bare `/bind-task` is **recommended**. With a native picker (`ask_question` / `AskUserQuestion`), ask **one question per turn**; in text-only chat (Pi/Codex), show remaining choices in **one numbered message** for a single reply (e.g. `1 2 1` or `defaults`). Include short descriptions, put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json` or prompt).

## Pre-flight (1 fast read-only turn)

1. Run **one** command: `orbit status --format text && orbit seats --format text && echo "TMUX=${TMUX_PANE:-}"` (fallback: `coord.py status --format text`), reading `~/.config/orbit/settings.json` (`acp_harnesses`, `language`, `transports`) in parallel.
2. **Check current session binding first:** Match **only** by `$TMUX_PANE` or Session ID (never probe PID trees). If **already bound** to `<old_task>/<old_role>`, ask: `Unbind <old_task>/<old_role> & rebind (Recommended)` vs. `Keep current binding (Cancel)`. Stop if kept.

## Guided flow (skip answered steps)

1. **Task (single-choice; never guess by recency):** Active tasks with `State` + short `Goal`/`Next` (or `/create-task` if none, or `Discussion only`).
2. **Role (single-choice):** Mark best open role `(Recommended)`; flag live seats (confirm before `--replace`):
   - `planner` — Scope, plans, core code & acceptance.
   - `executor` — Delegated slices, builds & tests.
   - `reviewer` — Independent diff/evidence audit.
   - `solo` — Single session end-to-end.
3. **Transport (single-choice):** Show **only** transports configured in `settings.json` or available now, marking best match `(Recommended)` (`default_transport` > `tmux_pane` in tmux > `acp` > `external_card`):
   - `tmux_pane` *(`$TMUX_PANE` set)* — Live same-session wake in this pane.
   - `acp` *(ACP-capable)* — Background JSON-RPC wake + `orbit tui` Live stream.
   - `external_card` *(always)* — Manual focus only; no daemon.

## Execute & load

1. If rebinding, run `orbit unbind --task <old_task> --role <old_role> --session <old_session>` first.
2. Auto-detect harness/`cwd`; run:
   ```bash
   orbit bind --task <task_id> --role <role> --session <role>/<short_id> --harness <harness> --transport acp --latest [--replace]
   ```
   *(Or `--transport tmux_pane --handle "$TMUX_PANE" --pid $$` / `--transport external_card`; never spawn processes to bind; leave via `orbit unbind --task <task_id> --role <role> --session <id>`.)*
3. Read **only** `ORBIT.md`, `.orbit/tasks/<task_id>/state.md`, and active `stages/NN_*.md`. Report `task_id`, `role`, `transport`, `Next`, claims.
