# Task workspaces

Each task directory `.orbit/tasks/<task_id>/` keeps its operational and durable files together:

- `README.md` — human overview, progressive stage validation, and verbatim key deliverable paths
- `state.md` — live `coord.py` board: current status, `Next` owner, binding decisions, and newest handoffs
- `stages/NN_<slug>.md` — optional stage plan, execution notes, review verdict, and stage deliverables
- `assets/` — optional durable task outputs (drafts, reports, figures, tables), created on demand and protected from `/task-cleaner`
- `runs/<run_id>/` — per-run scripts, configs, raw logs, traces, and scratch outputs (cleaned by `/task-cleaner`)
- `history.md` — archived older handoffs created on demand by `coord.py compact-task`

Active tasks are listed in `ORBIT.md`. Closed tasks are archived below by `coord.py close-task`.

## Closed task archive

| Closed | Task ID | Outcome | Lineage | Summary / verdict | Record |
|---|---|---|---|---|---|
