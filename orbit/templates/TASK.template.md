# Task: <task_id>

## Current state

- Goal: (one sentence)
- Mode: cowork / solo (default cowork)
- State: ready / running / blocked / review / done / cancelled
- Stage: (stage ID or single_stage)
- Planner: (owner; or Owner in solo)
- Executors: (session ID + work item; omit in solo)
- Reviewer: (optional)
- Next: (owner — one actionable step)
- Workspace: (real path; branch; tested revision)
- Records: `.orbit/tasks/<task_id>/README.md`
- Plan: (`.orbit/tasks/<task_id>/stages/NN_slug.md`; do not copy plan here)
- Blocked by / Unblock: (only when blocked)

## Scope and acceptance

- Write scope & non-goals: (intended scope is not a claim)
- Acceptance: (checks, thresholds, exceptions)
- Planner-owned acceptance check (before `ready`): (plan/command, expected result, negative cases; WORKFLOW.md §2)
- Dependencies: (register shared tools/baselines in `.orbit/shared/README.md`)

## Open questions

- (question; raised by; date; owner — remove when resolved)

## Decisions

Append at bottom: `YYYY-MM-DD HH:MM role/session — decision; rationale; evidence`.

## Handoffs

Append at bottom: `YYYY-MM-DD HH:MM role/session — outcome; metric; next; evidence` (skip no-op).

## Retained artifacts

| Added | Path | Purpose / reproduction | Consumers / protection | Last used |
|---|---|---|---|---|

## Closure

- Acceptance / exceptions:
- Task README & cleanup disposition:
- Owned jobs stopped & claims released:
- Publication: local only unless authorized.

Explicit cleanup keeps newest 15 handoffs / 20 decisions, removing oldest excess from the top
after preserving binding constraints. Registries are never FIFO.
