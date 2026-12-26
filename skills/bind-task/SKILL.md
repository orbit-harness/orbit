---
name: bind-task
description: "Usage: /bind-task [task_id] [role] — Fast guided flow to bind this session to an Orbit task, role, and transport without loading sibling boards. Accepts zero arguments or natural language."
disable-model-invocation: true
---

# Bind task

Run only when explicitly invoked. Bare `/bind-task` is **recommended**. With a native picker (`ask_question` / `AskUserQuestion`), batch remaining choices into **one picker call**; in text-only chat (Pi/Codex), show them in **one numbered message** (`1 2 1` or `defaults`). Include short descriptions, put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json` or prompt).

## Pre-flight (1 turn)

1. Run **one** command: `orbit status --format text && orbit seats --format text && echo "TMUX=${TMUX_PANE:-}"` (fallback: `coord.py status --format text`), reading `~/.config/orbit/settings.json` in parallel.
2. **Check current session binding first:** Match **only** by `$TMUX_PANE` or known Session ID (no PID trees). If **already bound** to `<old_task>/<old_role>`, ask: `Unbind <old_task>/<old_role> & rebind (Recommended)` vs. `Keep current`. Stop if kept.

## Guided flow (skip answered steps)

Batch unanswered choices (one picker call / one numbered message):
1. **Task** *(never guess by recency)*: Active tasks (`State`, short `Goal`/`Next`), `/create-task`, or `Discussion only`.
2. **Role:** Best open `(Recommended)`; flag live seats (confirm `--replace`):
   - `planner` — Scope, plans, core code & acceptance.
   - `executor` — Delegated slices & tests.
   - `reviewer` — Diff/evidence audit.
   - `solo` — Single session end-to-end.
3. **Transport** *(best `(Recommended)`: `default_transport` > `tmux_pane` if `$TMUX_PANE` set > `acp` > `external_card`)*:
   - `tmux_pane` *(always list; sandbox may hide `$TMUX_PANE`)* — Live same-session tmux wake.
   - `acp` *(if ACP-capable)* — Background JSON-RPC wake + `orbit tui` Live.
   - `external_card` — Manual focus only; no daemon.

## Execute & load

1. If rebinding, run `orbit unbind --task <old_task> --role <old_role> --session <old_session>` first.
2. Auto-detect harness/`cwd`; never probe `--help` or `tmux display-message`:
   ```bash
   orbit bind --task <task_id> --role <role> --session <role>/<short_id> --harness <harness> --transport acp --latest [--replace]
   ```
   *(Or `--transport tmux_pane` — auto-fills when `$TMUX_PANE` is set; if empty in sandbox, ask once for `--handle %N` — or `--transport external_card`. Pass `--acp-session <id>` when known, even for `tmux_pane`; never spawn processes; leave via `orbit unbind --task <task_id> --role <role> --session <id>`.)*
3. Read **only** `ORBIT.md`, `.orbit/tasks/<task_id>/state.md`, and active `stages/NN_*.md`. Report `task_id`, `role`, `transport`, `Next`, claims.
