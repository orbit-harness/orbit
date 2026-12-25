# <NN_stage_name>

Task: `<task_id>` · Status: planned/running/blocked/review/done
Progress: `0/N slices` (`<slice> ○`) · Rev: `<rev>` · Planner / Executors: `<sessions>`

## Execution plan

Write unambiguous steps (assume Executor may be a weaker/faster model):

1. Goal, non-goals, dependencies, starting revision.
2. Prerequisites, environment, required claims.
3. Ordered steps, commands, stopping points.
4. Allowed/prohibited changes and limits.
5. Planner-owned acceptance check (before `ready`): command, prerequisites, expected
   results, negative cases, baseline evidence/limit (or bounded experiment + evidence).
6. Run paths (`runs/<run_id>/`), metrics, stop/replan rules, cleanup.

## Key deliverables

- Verbatim paths for traces, summaries or patches cited to user (not only in `runs/`).

## Execution notes

Append timestamped notes at bottom (link raw `runs/` logs; record deviations).

## Findings and review

- Tested code/config/environment:
- Planner independent audit (verify code diff, checks & raw outputs—do not trust Executor summary alone) & verdict:
- Next owner & disposition (reconcile `README.md` on acceptance):
