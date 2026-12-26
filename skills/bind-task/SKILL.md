---
name: bind-task
description: "Usage: /bind-task [task_id] [role] — Guided one-question-per-turn single-choice flow to bind this session to an existing Orbit task, role, and transport without loading sibling boards. Accepts zero arguments, partial args, or natural language."
disable-model-invocation: true
---

# Bind task

Run only when explicitly invoked. Bare `/bind-task` is **recommended**. Adapt to host capability: with a native picker tool (`ask_question` / `AskUserQuestion`), ask **one question per turn**; in text-only chat (Pi/Codex), show all remaining choices in **one numbered message** for a single reply (e.g. `1 2 1` or `defaults`). Include short descriptions, put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json` or prompt).

## Pre-flight (read-only)

1. Run `orbit status --format text` (fallback: `coord.py status --format text`) and `orbit seats --format text`.
2. Read `~/.config/orbit/settings.json` (`acp_harnesses`, `language`, any `transports`/`default_transport`) and `$TMUX_PANE`.

## Guided flow (skip answered steps)

1. **Select task (single-choice; never guess by recency):** List active tasks with `State` + short `Goal`/`Next`, plus `/create-task` if none exist or `Discussion only`.
2. **Select role (single-choice):** Show descriptions, mark the best open role `(Recommended)`, and flag live occupied seats (require confirmation before `--replace`):
   - `planner` — Scope, stage plans, core code & acceptance.
   - `executor` — Delegated slices, builds & tests.
   - `reviewer` — Independent diff/evidence audit.
   - `solo` — Single session owns end-to-end.
3. **Select transport (single-choice):** Show **only** transports configured in `~/.config/orbit/settings.json` or available now, marking best match `(Recommended)` (`default_transport` > `tmux_pane` inside tmux > `acp` if configured > `external_card`):
   - `tmux_pane` *(when `$TMUX_PANE` set)* — Live same-session wake in this tmux pane.
   - `acp` *(when in `acp_harnesses`/ACP-capable)* — Background JSON-RPC wake + `orbit tui` Live stream.
   - `external_card` *(always)* — Manual focus only; no daemon/auto-wake.

## Execute & selective load

1. Auto-detect harness and `cwd`; run:
   ```bash
   orbit bind --task <task_id> --role <role> --session <role>/<short_id> --harness <harness> --transport acp --latest [--replace]
   ```
   *(Or `--transport tmux_pane --handle "$TMUX_PANE" --pid $$` / `--transport external_card` per choice; never spawn processes just to bind, and leave via `orbit unbind --task <task_id> --role <role> --session <id>`.)*
2. Read **only** `ORBIT.md`, `.orbit/tasks/<task_id>/state.md`, and active `stages/NN_*.md` (never bulk-read sibling boards). Report bound `task_id`, `role`, `transport`, `Next`, and claims.
