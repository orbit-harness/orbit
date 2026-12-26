---
name: create-task
description: "Usage: /create-task [goal or task_id] [solo|cowork] — Fast guided flow to create an Orbit task, configure wake mode, and optionally bind this session. Accepts zero arguments or natural language."
disable-model-invocation: true
---

# Create task

Run only when explicitly invoked. Bare `/create-task` or `/create-task <goal>` is **recommended**. With a native picker (`ask_question` / `AskUserQuestion`), batch choices into **one picker call**; in text-only chat (Pi/Codex), use **one numbered message** (`1 1 1 1` or `defaults`). Include short descriptions, put `(Recommended)` first, accept **zero arguments**, partial args, or **natural language** (EN/ZH), skip answered steps, and match user language (`settings.json` or prompt).

## Pre-flight (1 turn)

1. Run **one** command: `orbit status --format text && orbit seats --format text && echo "HERDR=${HERDR_PANE_ID:-} REX=${REX_BLOCK:-} TMUX=${TMUX_PANE:-}"` (fallback: `coord.py status --format text`), reading `~/.config/orbit/settings.json` and `~/.config/orbit/trust.json` in parallel. If uninitialized, confirm `orbit init` first.
2. Check if **already bound** via `$HERDR_PANE_ID` (`herdr://...`), `$REX_BLOCK` (`rex://...`), `$TMUX_PANE`, or Session ID (no PID trees). If bound to `<old_task>/<old_role>`, confirm unbinding first.

## Guided flow (skip answered steps)

1. **Goal & name** *(skip if given)*: Ask goal + optional `snake_case` `task_id` (<=64 chars; auto-derive non-colliding `snake_case` ID if omitted).
2. **Batch remaining choices (one picker call / one numbered message):**
   - **Mode:** `cowork (Recommended)` — Planner + Executor (optional Reviewer); `solo` — single session end-to-end.
   - **Wake** *(skip in `solo`)*: `always_on (Recommended)` — Auto-wake next role via `orbitd` (if untrusted in `trust.json`, note it will ask `orbit trust add`); `manual` — Human triggers each role.
   - **Bind role** *(defaults to `solo` in `solo`)*: `planner (Recommended)` — Scope, plans, core code & acceptance; `executor` — Delegated slices & tests; `reviewer` — Diff/evidence audit; `Skip binding` — Board only.
   - **Transport** *(if binding; order & `(Recommended)` via `settings.json` `transport.default`/`fallback_order`, else `herdr_pane`>`rex_block`>`tmux_pane`>`acp`>`external_card`)*:
     - List enabled terminal options (`herdr_pane`, `rex_block`, `tmux_pane`) separately even if sandbox hides env — Live same-session wake.
     - `acp` *(ACP-capable)* — Headless JSON-RPC wake + `orbit tui` Live.
     - `external_card` — Manual focus only; no daemon.

## Execute (1 step)

Run `orbit init-task --task <task_id> --goal "<goal>" --by <planner|solo> --mode <cowork|solo>` (defaults to `always_on`; pass `--execution manual` for `manual`). If `always_on` on an untrusted repo, confirm trusting first (never silently) and run `orbit trust add --root .` (`orbit mode` edits existing tasks). If binding (after confirmed `orbit unbind`), run `orbit bind` (no `--help`/multiplexer probes: `herdr_pane`/`rex_block`/`tmux_pane` auto-fill from env, else ask once for `--handle` e.g. `w1:p1`, `block:<uuid>`, `%N`; pass `--acp-session <id>` when known, or `--transport acp --latest` / `external_card`). Report `.orbit/tasks/<task_id>/state.md`, mode, seat, and `orbit tui` tip; never bulk-read sibling boards or code unconfirmed.
