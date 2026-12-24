---
description: Select a task and mode/role (planner|executor|reviewer|solo) for this conversation without loading other task plans
argument-hint: "[task_id] [role|solo]"
---

Requested task: ${1:-unspecified}
Requested mode/role: ${2:-unspecified}

When `<task_id>` is supplied, run `orbit status --task <task_id> [--role <role>] --format text`
(prints canonical absolute paths usable from linked worktrees and reads zero sibling boards);
if `orbit` is not installed (vendored repo), fall back to
`python3 .orbit/tools/coord.py status --task <task_id> [--role <role>] --format text`.
When omitted or ambiguous, run `orbit status --format text` (fallback:
`python3 .orbit/tools/coord.py status --format text`) to inspect active tasks, `Next`
owners and active claims without reading all task boards. Read `ORBIT.md` if project
context or canonical root pointers are needed. Bind
only this conversation to the requested task and a verified mode/role/session identity
(`cowork` roles `planner` / `executor` / `reviewer` are default; `solo` lets one session own
the task end-to-end on its board). On selection, read only the canonical `state.md` and
active stage plan (`stages/NN_*.md`) reported by status—read specific `runs/` outputs,
prior stages, `README.md`, `history.md` or `shared/` entries on demand when needed, never
bulk-loading all task boards or scratch trees. Do not create a global current-task file,
claim another owner's role, or start a workload merely to select it. If the task/role is
ambiguous, offer relevant existing tasks, a proposed snake_case new task (cowork default, or
solo), or discussion-only; ask before ambiguous creation/joining. Missing or legacy layout
requires approved setup/migration, not a silent reset. Report the selected task, mode/role,
`Next` action, relevant active claims and unresolved ownership; do not read all task boards.
