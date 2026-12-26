---
name: create-task
description: "Usage: /create-task [goal or task_id] [solo|cowork] — Guided adaptive single-choice flow to create a new Orbit task and optionally bind this session. Accepts zero arguments or natural language."
disable-model-invocation: true
---

# Create task

Run only when explicitly invoked. Bare `/create-task` is **recommended**. With a native picker (`ask_question` / `AskUserQuestion`), ask **one question per turn**; in text-only chat (Pi/Codex), show remaining choices in **one numbered message** for a single reply (e.g. `fix bug; 1 1 1` or `defaults`). Include short descriptions, put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json` or prompt).

## Pre-flight (1 fast read-only turn)

1. Run **one** command: `orbit status --format text && orbit seats --format text && echo "TMUX=${TMUX_PANE:-}"` (fallback: `coord.py status --format text`), reading `~/.config/orbit/settings.json` (`acp_harnesses`, `language`, `transports`/`default_transport`) in parallel. If uninitialized, ask (`Initialize Orbit here (Recommended)` / `Cancel`) before `orbit init`.

## Guided flow (skip answered steps)

1. **Goal & name:** Ask goal + optional `snake_case` `task_id` (<=64 chars; auto-derive non-colliding `snake_case` ID if omitted).
2. **Mode (single-choice):** `cowork (Recommended)` — Planner + Executor (optional Reviewer); `solo` — single session end-to-end.
3. **Bind session (single-choice; skipped in `solo`, defaults to `solo`):** Match `orbit seats` **only** by `$TMUX_PANE` or known Conversation/Session ID (never probe PID trees); if **already bound** to `<old_task>/<old_role>`, confirm unbinding `<old_task>` before rebinding:
   - `planner (Recommended)` — Scope, plans, core code & acceptance.
   - `executor` — Delegated slices, builds & tests.
   - `reviewer` — Independent diff/evidence audit.
   - `Skip binding` — Board only; keep existing seat.
4. **Transport (single-choice; only if binding):** Show **only** transports configured in `settings.json` or available now, marking best match `(Recommended)` (`default_transport` > `tmux_pane` in tmux > `acp` > `external_card`):
   - `tmux_pane` *(`$TMUX_PANE` set)* — Live same-session wake in this pane.
   - `acp` *(ACP-capable)* — Background JSON-RPC wake + `orbit tui` Live stream.
   - `external_card` *(always)* — Manual focus only; no daemon.

## Execute

Run `orbit init-task --task <task_id> --goal "<goal>" --by <planner|solo> --mode <cowork|solo>`. If binding (after `orbit unbind` on any confirmed old seat), run `orbit bind` with detected harness/`cwd` and chosen transport (`--transport acp --latest`, `--transport tmux_pane --handle "$TMUX_PANE" --pid $$`, or `--transport external_card`). Report `.orbit/tasks/<task_id>/state.md`, seat, and `orbit tui` tip; never bulk-read sibling boards or start coding unconfirmed.
