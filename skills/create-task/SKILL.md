---
name: create-task
description: "Usage: /create-task [goal or task_id] [solo|cowork] — Fast guided flow to create an Orbit task and optionally bind this session. Accepts zero arguments or natural language."
disable-model-invocation: true
---

# Create task

Run only when explicitly invoked. Bare `/create-task` or `/create-task <goal>` is **recommended**. With a native picker (`ask_question` / `AskUserQuestion`), batch remaining choices into **one picker call**; in text-only chat (Pi/Codex), show them in **one numbered message** (`1 1 1` or `defaults`). Include short descriptions, put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json` or prompt).

## Pre-flight (1 turn)

1. Run **one** command: `orbit status --format text && orbit seats --format text && echo "TMUX=${TMUX_PANE:-}"` (fallback: `coord.py status --format text`), reading `~/.config/orbit/settings.json` in parallel. If uninitialized, confirm `orbit init` first.
2. Check if **already bound** via **only** `$TMUX_PANE` or known Session ID (no PID trees). If bound to `<old_task>/<old_role>`, confirm unbinding before rebinding.

## Guided flow (skip answered steps)

1. **Goal & name** *(skip if given)*: Ask goal + optional `snake_case` `task_id` (<=64 chars; auto-derive non-colliding `snake_case` ID if omitted).
2. **Batch remaining choices (one picker call / one numbered message):**
   - **Mode:** `cowork (Recommended)` — Planner + Executor (optional Reviewer); `solo` — single session end-to-end.
   - **Bind role** *(defaults to `solo` in `solo`)*: `planner (Recommended)` — Scope, plans, core code & acceptance; `executor` — Delegated slices & tests; `reviewer` — Diff/evidence audit; `Skip binding` — Board only.
   - **Transport** *(if binding; best `(Recommended)`: `default_transport` > `tmux_pane` if `$TMUX_PANE` set > `acp` > `external_card`)*:
     - `tmux_pane` *(always list; sandbox may hide `$TMUX_PANE`)* — Live same-session tmux wake.
     - `acp` *(if ACP-capable)* — Background JSON-RPC wake + `orbit tui` Live.
     - `external_card` — Manual focus only; no daemon.

## Execute (1 step)

Run `orbit init-task --task <task_id> --goal "<goal>" --by <planner|solo> --mode <cowork|solo>` and (if binding, after any confirmed `orbit unbind`) `orbit bind` in one step. Never run `--help` or `tmux display-message`: `orbit bind --transport tmux_pane` auto-fills pane/PID/cwd when `$TMUX_PANE` is set (if empty in sandbox, ask once for `--handle %N`). Pass `--acp-session <id>` when Conversation ID is known (even for `tmux_pane`), or `--transport acp --latest` / `--transport external_card`. Report `.orbit/tasks/<task_id>/state.md`, seat, and `orbit tui` tip; never bulk-read sibling boards or start coding unconfirmed.
