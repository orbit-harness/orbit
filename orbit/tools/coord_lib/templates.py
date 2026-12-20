"""Task board/index/README template renderers and board diagnostics."""

from datetime import datetime

from .errors import (
    BOARD_WARN_BYTES,
    DECISION_WARN_LIMIT,
    ENTRY_PREFIX_RE,
    HANDOFF_WARN_LIMIT,
    MODES,
    NUMBERED_STAGE,
    ROOT_INDEX,
    SHARED,
    STATE_DIR,
    CoordinationError,
)
from .markdown import _extract_section_bullets, _parse_task_fields
from .validation import task_record_rel


def _board_warnings(task, text, byte_len, root=None, kind=None, prev_stage=None, new_stage=None, prev_board_mtime=None):
    warnings = []
    handoffs = len(_extract_section_bullets(text, "## Handoffs"))
    decisions = len(_extract_section_bullets(text, "## Decisions"))
    if handoffs > HANDOFF_WARN_LIMIT:
        warnings.append(
            f"handoffs={handoffs} (>{HANDOFF_WARN_LIMIT}); consider 'coord.py compact-task --task {task}', '/fork-task', or 'close-task'"
        )
    if decisions > DECISION_WARN_LIMIT:
        warnings.append(
            f"decisions={decisions} (>{DECISION_WARN_LIMIT}); review with '/task-cleaner' (preserve binding constraints)"
        )
    if byte_len > BOARD_WARN_BYTES:
        warnings.append(
            f"board size {byte_len}B (>{BOARD_WARN_BYTES}B); consider compacting or closing/forking task '{task}'"
        )
    if root is not None and kind == "handoff":
        active_stage = (new_stage or _parse_task_fields(text).get("Stage", "")).strip("` ")
        if active_stage and active_stage.lower() != "single_stage":
            stages_dir = root / f"{STATE_DIR}/tasks/{task}/stages"
            if NUMBERED_STAGE.fullmatch(active_stage):
                exact_stage = stages_dir / f"{active_stage}.md"
                has_stage_md = exact_stage.exists() and not exact_stage.is_symlink() and exact_stage.is_file()
                if not has_stage_md:
                    warnings.append(
                        f"multi-stage task '{task}' (stage={active_stage}) is missing {STATE_DIR}/tasks/{task}/stages/{active_stage}.md; record stage plans/notes there"
                    )
            else:
                has_stage_md = (
                    stages_dir.exists() and not stages_dir.is_symlink() and stages_dir.is_dir()
                    and any(p.suffix == ".md" and not p.is_symlink() and p.is_file() for p in stages_dir.iterdir())
                )
                if not has_stage_md:
                    warnings.append(
                        f"multi-stage task '{task}' (stage={active_stage}) has no file in {STATE_DIR}/tasks/{task}/stages/; record stage plans/notes in stages/NN_<slug>.md"
                    )
        if new_stage and prev_stage and new_stage != prev_stage:
            readme_path = root / task_record_rel(task)
            if (
                readme_path.exists() and not readme_path.is_symlink() and readme_path.is_file()
                and prev_board_mtime is not None and readme_path.stat().st_mtime < prev_board_mtime
            ):
                warnings.append(
                    f"stage advanced ({prev_stage} -> {new_stage}) while {task_record_rel(task)} predates previous state.md; reconcile stage validation/deliverables in README.md"
                )
        handoff_bullets = _extract_section_bullets(text, "## Handoffs")
        if len(handoff_bullets) >= 4:
            actors = []
            for bullet in handoff_bullets[-4:]:
                m = ENTRY_PREFIX_RE.match(bullet)
                if m:
                    actors.append(m.group(1).strip())
            if (
                len(actors) == 4
                and actors[0] == actors[2]
                and actors[1] == actors[3]
                and actors[0] != actors[1]
                and not actors[0].startswith(("planner/", "solo/"))
                and not actors[1].startswith(("planner/", "solo/"))
            ):
                warnings.append(
                    f"handoff ping-pong detected (3 consecutive rounds between {actors[0]} and {actors[1]}); consider escalating to Planner/human"
                )
    return warnings


def _render_tasks_index():
    return (
        "# Task workspaces\n\n"
        f"Each task directory `{STATE_DIR}/tasks/<task_id>/` keeps its operational and durable files together:\n\n"
        "- `README.md` — human overview, progressive stage validation, and verbatim key deliverable paths\n"
        "- `state.md` — live `coord.py` board: current status, `Next` owner, binding decisions, and newest handoffs\n"
        "- `stages/NN_<slug>.md` — optional stage plan, execution notes, review verdict, and stage deliverables\n"
        "- `assets/` — optional durable task outputs (drafts, reports, figures, tables), created on demand and protected from `/task-cleaner`\n"
        "- `runs/<run_id>/` — per-run scripts, configs, raw logs, traces, and scratch outputs (cleaned by `/task-cleaner`)\n"
        "- `history.md` — archived older handoffs created on demand by `coord.py compact-task`\n\n"
        f"Active tasks are listed in `{ROOT_INDEX}`. Closed tasks are archived below by `coord.py close-task`.\n\n"
        "## Closed task archive\n\n"
        "| Closed | Task ID | Outcome | Lineage | Summary / verdict | Record |\n"
        "|---|---|---|---|---|---|\n"
    )


def _render_task_board(task, goal, planner, workspace, mode="cowork", forked_from=None, context=None, copied_decisions=()):
    if mode not in MODES:
        raise CoordinationError(f"mode must be one of: {', '.join(MODES)}")
    fork_line = f"- Forked from: {forked_from}\n" if forked_from else ""
    deps_line = (
        f"- Dependencies: forked from `{forked_from}` (origin board unchanged; register cross-task uses in `{SHARED}`)\n\n"
        if forked_from
        else f"- Dependencies: (register cross-task uses in `{SHARED}`)\n\n"
    )
    decision_lines = list(copied_decisions)
    if forked_from and context:
        decision_lines.append(f"- {datetime.now().strftime('%Y-%m-%d %H:%M')} {planner} — forked from `{forked_from}`: {context}")
    decisions_body = ("\n".join(decision_lines) + "\n\n") if decision_lines else "\n"
    if mode == "solo":
        role_block = (
            f"- Owner: {planner}\n"
            f"- Next: {planner} — execute and log milestones\n"
        )
        check_line = "- Acceptance check: (plan/command, expected result, negative cases; label self-checks)\n"
    else:
        role_block = (
            f"- Planner: {planner}\n"
            "- Executors: (unassigned)\n"
            "- Reviewer: (optional)\n"
            f"- Next: {planner} — define plan and acceptance checks\n"
        )
        check_line = "- Planner-owned acceptance check (before `ready`): (plan/command, expected result, negative cases; WORKFLOW.md §2)\n"
    return (
        f"# Task: {task}\n\n"
        "## Current state\n\n"
        f"- Goal: {goal}\n"
        f"{fork_line}"
        f"- Mode: {mode}\n"
        "- State: ready\n"
        "- Stage: single_stage\n"
        f"{role_block}"
        f"- Workspace: {workspace}\n"
        f"- Records: {task_record_rel(task)}\n"
        f"- Plan: (inline or {STATE_DIR}/tasks/{task}/stages/NN_slug.md)\n\n"
        "## Scope and acceptance\n\n"
        "- Write scope & non-goals: (intended scope is not an active claim)\n"
        "- Acceptance: (observable checks, thresholds, exceptions)\n"
        f"{check_line}"
        f"{deps_line}"
        "## Open questions\n\n"
        "## Decisions\n\n"
        f"{decisions_body}"
        "## Handoffs\n\n"
        "## Retained artifacts\n\n"
        "| Added | Path | Purpose / reproduction | Consumers / protection | Last used |\n"
        "|---|---|---|---|---|\n\n"
        "## Closure\n\n"
        "- Acceptance / exceptions:\n"
        "- Task README & cleanup disposition:\n"
        "- Owned jobs stopped & claims released:\n"
        "- Publication: local only unless authorized.\n"
    )


def _render_task_record(task, goal, forked_from=None, context=None):
    lineage = f" · Forked from: `{forked_from}`" if forked_from else ""
    ctx = f"\n\nContext from `{forked_from}`: {context}" if (forked_from and context) else ""
    return (
        f"# {task}\n\n"
        f"Task ID: `{task}` · Outcome: in progress{lineage}\n\n"
        "## At a glance\n\n"
        f"{goal}{ctx}\n\n"
        "## Validation\n\n"
        "| Check | Code / config / environment | Baseline | Result | Acceptance / exception |\n"
        "|---|---|---|---|---|\n\n"
        "## Evidence manifest\n\n"
        "| Artifact / deliverable path | Retained or removed | Provenance / checksum | Purpose |\n"
        "|---|---|---|---|---|\n\n"
        "## Closure\n\n"
        "- Acceptance & exceptions:\n"
        "- Keep / promote / delete / defer disposition:\n"
        "- Owned jobs stopped / claims released:\n"
        "- Publication status: local only unless authorized\n"
    )
