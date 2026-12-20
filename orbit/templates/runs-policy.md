# Runs and shared-artifact lifecycle

`.orbit/tasks/<task_id>/runs/<run_id>/` holds per-run scripts, raw logs and scratch
outputs; durable summaries and verbatim deliverable paths live in `stages/NN_*.md` and
`.orbit/tasks/<task_id>/README.md`. Reusable cross-task eval harnesses and golden
datasets live in `.orbit/shared/{scripts,baselines}/` and are registered in
`.orbit/shared/README.md`. Do not move existing evidence solely for layout.

- **Register, promote or delete:** Keep a `runs/` item only with a registry entry and clear
  future use. Promote reusable task scripts/baselines to `.orbit/shared/{scripts,baselines}/`
  and register in `shared/README.md` while holding the workspace claim. Capture metrics,
  revision, config and verbatim deliverable paths before removing raw logs; mark removed items.
- **Aggressive closure cleanup (`/task-cleaner`):** Within `tasks/<task_id>/runs/`, explicit
  cleanup auto-deletes and reports: unregistered one-off probes, unregistered unsummarized
  failed/empty run dirs, empty dirs, and superseded raw outputs whose conclusions are already
  captured. Approval gates remain for registered retirement, accepted evidence,
  `.orbit/shared/` assets, cross-task consumers, >10 GB/unknown-size deletions and
  anything outside `tasks/<id>/runs/`. Retention limits never trigger deletion.
- **Safety & Git:** Task-scoped by default; project-wide only on separate explicit request.
  Never follow symlinks, cross mounts, kill jobs, or delete `state.md`, `README.md`, `stages/`,
  `assets/`, `history.md` or `.locks/`. Covered by `/.orbit/` in `.gitignore` or `info/exclude`;
  registries append at bottom and are never FIFO.
