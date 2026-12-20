"""Human-readable text formatters for status, check, and install-diff."""

from .errors import MANIFEST_DEFAULT, TASKS_INDEX
from .validation import _sanitize_line


def format_status_text(data):
    lines = [f"Root: {data['root']}", "Tasks:"]
    if not data["tasks"] and not data.get("unreadable_tasks"):
        lines.append("  (none)")
    for t in data["tasks"]:
        mode_tag = " (solo)" if t.get("mode") == "solo" else ""
        extra = f" | blocked: {_sanitize_line(t['blocked'])}" if t["blocked"] else ""
        attn = f" | attention: {', '.join(t['attention_reasons'])}" if t.get("attention_reasons") else ""
        lines.append(
            f"  - {t['task']} [{_sanitize_line(t['state']) or '?'}]{mode_tag} "
            f"stage={_sanitize_line(t['stage']) or '?'} | next: {_sanitize_line(t['next']) or '?'}{extra}{attn}"
        )
    for bad in data.get("unreadable_tasks", ()):
        lines.append(f"  - {bad['task']} [UNREADABLE: {bad['error']}]")
    if data.get("closed_tasks", 0) and not data.get("include_closed"):
        lines.append(f"Closed tasks: {data['closed_tasks']} (pass --all or see {TASKS_INDEX})")
    lines.append("Claims:")
    if not data["claims"]:
        lines.append("  (none)")
    for c in data["claims"]:
        stale = f" [STALE? {'; '.join(c['stale_hints'])}]" if c.get("stale_hints") else ""
        lines.append(f"  - {c['claim'][:8]} {c['task']} ({c['session']}): {', '.join(c['resources'])} [{c['job']}]{stale}")
    return "\n".join(lines)


def format_task_status_text(data):
    mode_tag = "solo" if data.get("mode") == "solo" else "cowork"
    lines = [
        f"Root: {data['root']}",
        f"Task: {data['task']} [{_sanitize_line(data['state']) or '?'}] ({mode_tag}) stage={_sanitize_line(data['stage']) or '?'} rev={data['board_revision'][:12]}",
        f"Board: {data['board_path']}",
    ]
    if data.get("stage_path"):
        exists_note = "" if data.get("stage_exists") else " [MISSING]"
        lines.append(f"Stage plan: {data['stage_path']}{exists_note}")
    lines.append(f"Next: {_sanitize_line(data['next']) or '?'}")
    if data.get("mode") == "solo":
        lines.append(f"Owner: {_sanitize_line(data['owner']) or '(unassigned)'}")
    else:
        lines.append(
            f"Roles: Planner={_sanitize_line(data['planner']) or '(unassigned)'} | "
            f"Executors={_sanitize_line(data['executors']) or '(unassigned)'} | "
            f"Reviewer={_sanitize_line(data['reviewer']) or '(optional)'}"
        )
    if data.get("blocked"):
        lines.append(f"Blocked: {_sanitize_line(data['blocked'])}")
    for note in data.get("role_guidance", ()):
        lines.append(f"Role note: {note}")
    for warn in data.get("readiness_warnings", ()):
        lines.append(f"Warning: {warn}")
    lines.append("Claims:")
    if data.get("shared_status") != "ok":
        lines.append(f"  (shared registry {data.get('shared_status')}; verify occupancy separately)")
    elif not data["claims"]:
        other = data.get("other_claims_count", 0)
        suffix = f" ({other} claim(s) held by other tasks; verify before reserving)" if other else ""
        lines.append(f"  (none for this task){suffix}")
    else:
        for c in data["claims"]:
            stale = f" [STALE? {'; '.join(c['stale_hints'])}]" if c.get("stale_hints") else ""
            lines.append(f"  - {c['claim'][:8]} ({c['session']}): {', '.join(c['resources'])} [{c['job']}]{stale}")
    return "\n".join(lines)


def format_check_text(data):
    status_word = "OK" if data["ok"] else "FAILED"
    lines = [f"Check: {status_word} (root={data['root']}, checked_tasks={data['checked_tasks']})"]
    for issue in data["issues"]:
        lines.append(f"  ISSUE: {issue}")
    for warn in data["warnings"]:
        lines.append(f"  WARN: {warn}")
    return "\n".join(lines)


def format_install_diff_text(data):
    lines = [f"Install diff: root={data['root']} source={data['source']} manifest={'yes' if data['manifest_found'] else 'no'}"]
    if data.get("manifest_written"):
        lines.append(f"Manifest written: {data.get('manifest_path', MANIFEST_DEFAULT)}")
    for item in data["files"]:
        lines.append(f"  - {item['path']}: {item['status']}")
    if data.get("available_skills"):
        lines.append("Available skills (opt-in):")
        for sk in data["available_skills"]:
            lines.append(f"  - {sk['name']} ({sk['tier']}): {sk['path']}")
    if data["unignored_local_assets"]:
        lines.append("Unignored local assets:")
        for rel in data["unignored_local_assets"]:
            lines.append(f"  - {rel}")
    return "\n".join(lines)
