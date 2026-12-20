# ORBIT — project entry point (Example)

An index, not a global current task.
- Coordination root: `/workspace/demo-serving-engine` (shared across worktrees)
- Workflow: `.orbit/WORKFLOW.md` (read on demand for create/close/claim/publish)
- Helper: `.orbit/tools/coord.py` (usage: `.orbit/tools/README.md`)
- Shared claims, scripts & baselines: `.orbit/shared/README.md`
- Task workspaces & closed archive: `.orbit/tasks/README.md`

## Project context

- Authoritative docs: `README.md`, `CONTRIBUTING.md`, `docs/architecture.md`
- Checks: `pytest -q tests/unit/` (CPU); `pytest -q tests/gpu/ --device 0` (GPU)
- Shared harnesses & namespaces: see `.orbit/shared/README.md` (`host/gpu_node_1/*`, `workspace/main/*`)
- Local constraints: stay in main checkout for single-goal work; no secrets in logs or Git.

## Roles

- **Planner** — owns scope, design, core code (assume Executor may be a weaker/faster model), explicit plans, and acceptance checks before handoff; treat Executor conclusions with reservation and independently verify actual code diffs and raw test results before accepting.
- **Executor** — bounded delegated slices, test/benchmark runs and raw evidence in scope; owns its jobs and `runs/`.
- **Reviewer (optional)** — independent audit of risky diffs, core code or disputed evidence.

Roles are harness-agnostic and attach to tasks; one session may fill several. Each task
co-locates its files under `.orbit/tasks/<task_id>/{README.md,state.md,stages/,runs/}`.

## Active task index

| Added | Task ID | Purpose | State board |
|---|---|---|---|
| 2026-11-28 | startup_latency | Cut cold-start model load latency below 12s | `.orbit/tasks/startup_latency/state.md` |
| 2026-11-28 | kv_cache_leak | Reproduce and isolate 30m soak memory growth | `.orbit/tasks/kv_cache_leak/state.md` |

Append on creation; remove closed tasks only after durable records are linked and closure
is agreed. Live status and participants belong only in the task board.

## Setup provenance

- Source checkout/revision, installed harness(es), installed asset paths: `orbit @ 70e53b0`; harnesses: `antigravity`, `codex`, `claude-code`, `pi`; assets: `AGENTS.md`, `ORBIT.md`, `.orbit/{WORKFLOW.md,shared/README.md,tasks/README.md,tools/}`, `.agents/skills/{task-cleaner,fork-task,task}/`, `.claude/{rules/orbit.md,skills/}`, `.pi/prompts/task.md`.
- Existing installations: preserve first; migration requires a paused-writer window.
