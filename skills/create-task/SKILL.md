---
name: create-task
description: "Usage: /create-task [goal or task_id] [solo|cowork] — Guided flow to create an Orbit task, set wake mode, and optionally bind this session. Accepts zero arguments or natural language."
disable-model-invocation: true
---

# Create task

Run only when invoked. Bare `/create-task` or `/create-task <goal>` is **recommended**. Batch choices into **one picker call** (`ask_question`/`AskUserQuestion`) or **one numbered message** (`1 1 1 1`/`defaults`) in text-only chat (Pi/Codex). Put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json`/prompt).

## Pre-flight (1 turn)

1. Run **one** command: `orbit status --format text && orbit seats --current --format text && orbit seats --format text && orbit role list --format text` (fallback: `coord.py status --format text`), reading `~/.config/orbit/settings.json` in parallel. If uninitialized, confirm `orbit init` first.
2. Check if **already bound** via `orbit seats --current` (`$HERDR_PANE_ID`/`$REX_BLOCK`/`$TMUX_PANE` exact `handle=`; no prefix/PID match). If bound, confirm unbinding first.
3. If another active task occupies the checkout, offer `--worktree <path>` and `--write-scope`.

## Guided flow (skip answered steps)

1. **Goal & name** *(skip if given)*: Ask goal + optional `snake_case` `task_id` (<=64 chars; auto-derive if omitted).
2. **Batch remaining choices (one picker call / one numbered message):**
   - **Mode:** `cowork (Recommended)` — Planner + Executor (+ Reviewer/custom); `solo` — single session.
   - **Wake** *(skip in `solo`)*: `auto-wake (Recommended)` — Automatic role wake-up via `orbitd`; `manual` — Human triggers roles.
   - **Bind role** *(defaults to `solo` in `solo`)*: From `orbit role list` (built-ins + custom `ROLE.md`): `planner (Recommended)` — Scope/plans/core; `executor` — Slices/tests; `reviewer` — Audit; `tracker` — CI/issues; custom roles; `Skip binding`. Add `--slot <name>` for multi-seat `<role>:<slot>`.
   - **Transport** *(order & `(Recommended)` via `settings.json` `transport.default`/`fallback_order`, else `herdr_pane`>`rex_block`>`tmux_pane`>`acp`>`external_card`)*:
     - List enabled terminal backends (`herdr_pane`, `rex_block`, `tmux_pane`) even if sandbox hides env — Live wake.
     - `acp` *(ACP-capable)* — Headless wake + `orbit tui` Live.
     - `external_card` — Manual focus; no daemon.

## Execute (1 step)

Run `orbit init-task --task <task_id> --goal "<goal>" --by <planner|solo> --mode <cowork|solo>` (defaults to `auto-wake`; pass `--execution manual`, `--worktree <path>`, or `--write-scope`; `orbit mode` edits existing tasks). `orbit init-task` creates the board only; if binding (after confirmed `orbit unbind`), auto-generate `--session <seat>/<short_id>` from trailing UUID suffix (never UUIDv7 prefix; never ask user) and run `orbit bind` (`--slot <name>` for multi-seat; no `--help`/multiplexer probes; `herdr_pane`/`rex_block`/`tmux_pane` use unbound env directly, ask `--handle` only if empty/colliding; or `--acp-session <id>` / `--transport acp --latest` / `external_card`), retry `--replace` outside sandbox if `unverifiable`, verify exit 0 + `orbit seats --format text`, and report bind errors clearly. Report `.orbit/tasks/<task_id>/state.md`, mode, seat status, and `orbit tui` tip.
