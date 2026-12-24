---
name: bind-role
description: "Usage: /bind-role <task_id> <role> [--replace]. Explicitly bind this human-controlled agent session to an Orbit task role so always-on handoffs can wake it without spawning new agents."
disable-model-invocation: true
---

# Bind role

Use only when explicitly invoked by the human to bind the current session as a task's `planner`, `executor`, `reviewer`, or `solo` seat.

## Procedure

1. **Confirm task and role:**
   - Require explicit `<task_id>` (`snake_case`, <=64 chars) and `<role>` (`planner`, `executor`, `reviewer`, or `solo`). If either is missing or ambiguous, run `orbit status --format text` and ask—never infer by recency.
2. **Load only the target task:**
   - Read `.orbit/tasks/<task_id>/state.md` and the active `stages/NN_*.md` (if linked). Do not bulk-read unrelated tasks or logs.
3. **Bind explicitly (never steal silently):**
   - Run:
     ```bash
     orbit bind --task <task_id> --role <role> --session <role>/<session_id> \
       [--harness <pi|antigravity|codex|claude-code>] \
       [--transport <pi_rpc|acp|orbit_pty|tmux_pane|cold_resume|external_card>] \
       [--handle <handle>] [--pid <pid>] [--replace]
     ```
   - If the seat is already bound to another session, stop and ask the user before passing `--replace`.
4. **Respect the actor boundary:**
   - Agents never spawn new processes or agents. In `always-on` mode on a trusted project (`orbit trust add`), `orbit handoff --wake` only wakes an already human-bound live seat and raises a Decision Card otherwise.
   - Keep `/task` read-only for `manual` mode; use `orbit unbind --task <task_id> --role <role> --session <id>` when leaving the seat.
