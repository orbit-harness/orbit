# ORBIT — project entry point

An index, not a global current task.
- Root: <canonical-root>
- Workflow: `.orbit/WORKFLOW.md` (read on create/close/claim/publish)
- Helper: `orbit` CLI when installed (vendored fallback: `python3 .orbit/tools/coord.py`; usage: `.orbit/tools/README.md`)
- Shared claims, scripts & baselines: `.orbit/shared/README.md`
- Task workspaces & closed archive: `.orbit/tasks/README.md`

## Project context

- Authoritative docs: (verified paths; rules stay in owning docs)
- Checks: (verified commands; listing does not mean passing)
- Shared harnesses & namespaces: (see `.orbit/shared/README.md`)
- Local constraints: (exceptions or pointers; no secrets)

## Roles

- **Planner** — owns scope, design, core code (assume Executor may be a weaker/faster model), explicit plans, and acceptance checks before handoff; treat Executor conclusions with reservation and independently verify actual code diffs and raw test results before accepting.
- **Executor** — bounded delegated slices, test/benchmark runs and raw evidence; owns its jobs and `runs/`.
- **Reviewer (optional)** — independent audit of risky diffs, core code or disputed evidence.
- **Solo (opt-in)** — single session owns a task end-to-end (cowork is default).

Roles are harness-agnostic; each task lives under `.orbit/tasks/<task_id>/{README.md,state.md,stages/,assets/,runs/}`.

## Active task index

| Added | Task ID | Purpose | State board |
|---|---|---|---|

Append on creation; `close-task` archives to `.orbit/tasks/README.md`.
Live status and participants belong only in `state.md`.

## Setup provenance

- Source revision, harness(es), installed asset paths: <setup-provenance>
- Existing installs: preserve first; migration needs a paused-writer window.
