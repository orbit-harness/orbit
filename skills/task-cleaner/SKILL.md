---
name: task-cleaner
description: "Usage: /task-cleaner [task <task_id> | project-wide] — Explicit task-scoped runs cleanup with aggressive auto-delete of low-risk disposable classes and bottom-latest board compaction; approval gates for registered, shared, cross-task and large deletions."
disable-model-invocation: true
---

# Task runs and board cleaner

Run only when explicitly invoked (flexible args/prose). Default to this session's confirmed task; if ambiguous,
ask which task or whether project-wide cleanup is intended. Retention limits never trigger deletion.
Missing or legacy layout: stop and request setup/migration (`coord.py migrate-layout`); never run
over an unmigrated board workflow.

## Procedure

1. **Scope & inventory:** Read `ORBIT.md`, selected `.orbit/tasks/<task_id>/state.md`,
   task `README.md`, `.orbit/shared/README.md` protections, and a shallow candidate listing
   of `.orbit/tasks/<task_id>/runs/` (no deep tree walks or raw logs). Project-wide cleanup
   requires explicit scope plus `.orbit/tasks/README.md` and closed-task registries
   (unresolved consumers = keep). Missing `runs/`: if a migrated task cites legacy
   `local_tests/<task_id>/`, ask to confirm cleaning that scope; else compact board only. Skip
   missing summaries of other tasks—never reconstruct experiments.
2. **Classify & gate:** Within `.orbit/tasks/<task_id>/runs/`, auto-delete and report:
   unregistered one-off scripts/probes; this task's unregistered unsummarized failed/empty run
   dirs; empty dirs; duplicate/superseded raw outputs whose conclusions (metrics, config,
   revision, key deliverable paths) exist in `stages/` or `README.md`. Require explicit approval
   for: registered retirement, accepted evidence/shared baselines, `.orbit/shared/{scripts,baselines}/`
   items, cross-task consumers, anything outside `tasks/<id>/runs/`, and deletions >10 GB or of
   unknown size (measure candidates only as needed). Preserve active/uncertain ownership,
   Markdown stage/task records, and `history.md`. Code promotion is a proposal only.
3. **Claim, clean, record:** Acquire workspace scratch-scope and task-record write-scope
   claims atomically via `coord.py` (skip if busy/unclear). Refresh shared protections and
   ownership AFTER acquiring claims and after any approval wait; never hold OS locks while
   waiting/deleting. Delete only confirmed/approved items (scope changes need renewed
   approval). Mark intentionally removed artifacts in the durable task `README.md`. Snapshot
   `state.md` afresh, append one timestamped cleanup handoff at bottom, and compact oldest
   excess above **15 handoffs / 20 decisions** from the top (`coord.py compact-task` for
   handoffs; preserve binding constraints in plan/`README.md` first, else keep and report).
   Use revision-checked updates; release only your cleanup claim after work stops.

## Safety rails

- Bottom is latest (`YYYY-MM-DD HH:MM`); never re-sort or invent times.
  Registries are never FIFO (~15 useful rows via consolidation/approved retirement).
- Delete only inside the selected real `.orbit/tasks/<task_id>/runs/` scope (or user-confirmed
  legacy `local_tests/<task_id>/`); no symlinks or mount crossings.
- Never delete `state.md`, `README.md`, `stages/`, `assets/`, `history.md`, `.orbit/shared/`, other
  tasks, `.orbit/.locks/`, or stop others' jobs/steal claims. Project-wide board compaction
  needs owners' agreement.
- Report removed/retained counts, freed space only if measured, deferred items, and any
  post-deletion metadata conflicts (file deletion and board updates are not atomic).
