# Orbit Core (`orbit/`)

The minimal, zero-daemon coordination kernel of **Orbit** (*keep agents in orbit around a single shared board*).

Start with [INSTALL.md](../INSTALL.md) for deployment or [PROTOCOL.md](PROTOCOL.md) for the UI, Skill, and Harness extension contracts.

## Asset map

| Source | Destination in an adopting project | Purpose |
|---|---|---|
| [system-prompts/project.md](system-prompts/project.md) | `AGENTS.md` (marked merge; see adapter fallbacks) | Tiny always-on selective task router (`<=110` words) |
| [WORKFLOW.md](WORKFLOW.md) | `.orbit/WORKFLOW.md` | On-demand workflow and user guide |
| [templates/ORBIT.template.md](templates/ORBIT.template.md) | `ORBIT.md` | Small project index; copy once |
| [templates/PROJECT_PROFILE.template.md](templates/PROJECT_PROFILE.template.md) | `.orbit/project-profile.md` | Local repo profile customizing optional skills; preserved on updates |
| [templates/SHARED.template.md](templates/SHARED.template.md) | `.orbit/shared/README.md` | Canonical claims, shared scripts/baselines & protections |
| [templates/TASKS_INDEX.template.md](templates/TASKS_INDEX.template.md) | `.orbit/tasks/README.md` | Task folder guide and closed-task archive |
| [templates/TASK.template.md](templates/TASK.template.md) | `.orbit/tasks/<task_id>/state.md` | Selected task's live mutable state |
| [templates/TASK_README.template.md](templates/TASK_README.template.md) | `.orbit/tasks/<task_id>/README.md` | Durable task overview and deliverable manifest |
| [templates/STAGE.template.md](templates/STAGE.template.md) | `.orbit/tasks/<task_id>/stages/NN_short_description.md` | Optional stage plan, findings, review & deliverables |
| [tools/](tools/) | `.orbit/tools/` | Stdlib Python 3.10+ coordination, claim, audit & migration helper |
| [templates/runs-policy.md](templates/runs-policy.md) | Adopt in project policy only if useful | Task `runs/` and `shared/` artifact lifecycle |
| [adapters/](adapters/) | Read relevant adapter; optional `/task` helper | Verified harness loading notes + `harnesses.json` |

Optional plug-in modules live separately in [skills/](../skills/README.md) and [ui/](../ui/README.md).
