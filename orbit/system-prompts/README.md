# Generic project prompt

[project.md](project.md) is a small, harness-neutral instruction fragment. It
points to the project-local `ORBIT.md` and selected task (`tasks/<id>/state.md`
plus active stage, expanding to specific `runs/` or `shared/` files on demand). It contains
no project profile, resource inventory, detailed role manual or task content. The current
static budget is <=110 whitespace-delimited words; this is not a token measurement.

The [setup procedure](../../INSTALL.md#setup-procedure) copies or
merges it into `AGENTS.md` (or the harness's documented fallback entry point) after checking
existing instructions and precedence. Read the relevant
[harness notes](../adapters/README.md) first.

Keep detailed project rules in their existing docs, shared coordination in
`.orbit/shared/`, and task state, records, stages and `runs/` co-located under
`.orbit/tasks/<task_id>/`. Read workflow/stage details on demand. Do not grow this
fragment into a second board, replace a harness's base prompt, or bulk-load tasks at startup.
