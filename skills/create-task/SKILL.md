---
name: create-task
description: "Usage: /create-task [goal or task_id] [solo|cowork] — Guided one-question-per-turn single-choice flow to create a new Orbit task and optionally bind this session. Accepts zero arguments, partial args, or natural language."
disable-model-invocation: true
---

# Create task

Run only when explicitly invoked. Bare `/create-task` is **recommended**. Adapt to host capability: with a native picker tool (`ask_question` / `AskUserQuestion`), ask **one question per turn**; in text-only chat (Pi/Codex), show all remaining choices in **one numbered message** for a single reply (e.g. `fix bug; 1 1 1` or `defaults`). Include short descriptions, put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json` or prompt).

## Pre-flight (read-only)

1. Check `ORBIT.md`/`.orbit/` via `orbit status --format text` (fallback: `python3 .orbit/tools/coord.py status --format text`). If uninitialized, ask single-choice (`Initialize Orbit here (Recommended)` / `Cancel`) before running `orbit init`.
2. Read `~/.config/orbit/settings.json` (`acp_harnesses`, `language`, any `transports`/`default_transport`) and `$TMUX_PANE`.

## Guided flow (skip answered steps)

1. **Goal & task name:** Ask for the goal and optional `snake_case` `task_id` (<=64 chars; auto-derive a non-colliding `snake_case` ID if omitted).
2. **Work mode (single-choice):**
   - `cowork (Recommended)` — Planner + Executor (optional Reviewer) share one board.
   - `solo` — Single session owns end-to-end.
3. **Bind this session (single-choice; skipped in `solo`, which defaults to `solo`):**
   - `planner (Recommended)` — Scope, plans, core code & acceptance.
   - `executor` — Delegated slices, builds & tests.
   - `reviewer` — Independent diff/evidence audit.
   - `Skip binding` — Create board only; bind later via `/bind-task`.
4. **Transport (single-choice; only if binding):** Show **only** transports configured in `~/.config/orbit/settings.json` or available now, marking best match `(Recommended)` (`default_transport` > `tmux_pane` inside tmux > `acp` if configured > `external_card`):
   - `tmux_pane` *(when `$TMUX_PANE` set)* — Live same-session wake in this tmux pane.
   - `acp` *(when in `acp_harnesses`/ACP-capable)* — Background JSON-RPC wake + `orbit tui` Live stream.
   - `external_card` *(always)* — Manual focus only; no daemon/auto-wake.

## Execute

Run `orbit init-task --task <task_id> --goal "<goal>" --by <planner|solo> --mode <cowork|solo>`. If binding, run `orbit bind` with detected harness, `cwd`, and chosen transport (`--transport acp --latest`, `--transport tmux_pane --handle "$TMUX_PANE" --pid $$`, or `--transport external_card`). Report `.orbit/tasks/<task_id>/state.md`, seat, and `orbit tui` tip; never bulk-read sibling boards or start coding unconfirmed.
