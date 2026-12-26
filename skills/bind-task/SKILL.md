---
name: bind-task
description: "Usage: /bind-task [task_id] [role] — Bind this session to an existing Orbit task and role (planner|executor|reviewer|solo) without loading sibling boards. Accepts zero args, partial args, or natural language."
disable-model-invocation: true
---

# Bind task

Run only when explicitly invoked to attach this session to an existing Orbit task (conversation focus + `.orbit/sessions.json` role seat). Accepts **zero arguments**, **partial args**, or **natural language** (EN/ZH, e.g. `/bind-task join orbit_opt as executor`) — never fail on missing or reordered parameters.

## Procedure

1. **Discover & confirm task/role (never guess by recency):**
   - Extract any `task_id` or `role` (`planner`, `executor`, `reviewer`, `solo`) from the message.
   - If `task_id` is missing/ambiguous, run `orbit status --format text` (fallback: `coord.py status --format text`), list active tasks with `State`/`Next`, and ask (or offer `/create-task` if none exist, or discussion-only).
   - If `role` is missing/ambiguous, check `orbit seats --task <task_id> --format text` and suggest the open role; never steal another live seat.
2. **Load only the target task:**
   - Run `orbit status --task <task_id> --role <role> --format text`.
   - Read **only** `ORBIT.md` (if needed), `.orbit/tasks/<task_id>/state.md`, and active `stages/NN_*.md`. Pull `runs/`, `README.md`, `history.md`, or `shared/` strictly on demand — never bulk-read sibling boards.
3. **Bind cleanly (ACP-first, zero flag memorization):**
   - Auto-detect harness (`antigravity`, `pi`, `codex`, `claude-code`) and `cwd`; never force users to type `--handle`/`--pid`/`--transport`.
   - If the seat is already bound to another session, stop and ask before passing `--replace`.
   - Run:
     ```bash
     orbit bind --task <task_id> --role <role> --session <role>/<short_id> \
       --harness <harness> --transport acp --latest [--replace]
     ```
     *(Use `--transport tmux_pane` only if preferred inside tmux; in `manual`/vendored repos, keep conversation-local focus without a global current-task file.)*
4. **Actor boundary & summary:**
   - Agents never spawn processes or start workloads merely to bind; leave via `orbit unbind --task <task_id> --role <role> --session <id>`.
   - Report bound `task_id`, `mode`/`role`, `transport`, `Next`, and active claims.
