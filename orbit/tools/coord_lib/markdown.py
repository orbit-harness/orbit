"""Markdown section, field, table, and code-stripping utilities."""

import re

from .errors import (
    LEARNED_END,
    LEARNED_START,
    LEGACY_LEARNED_END,
    LEGACY_LEARNED_START,
    LEGACY_ROUTER_END,
    LEGACY_ROUTER_START,
    ROOT_INDEX,
    ROUTER_END,
    ROUTER_START,
    CoordinationError,
)


def _section_bounds(lines, heading):
    start = next((i for i, line in enumerate(lines) if line.strip() == heading), None)
    if start is None:
        raise CoordinationError(f"missing required section: {heading}")
    end = next((i for i in range(start + 1, len(lines)) if lines[i].startswith("## ")), len(lines))
    return start, end


def _parse_task_fields(text):
    fields = {}
    for line in text.splitlines():
        if line.startswith("## ") and fields:
            break
        if not line.startswith("- ") or ":" not in line:
            continue
        raw_key, raw_val = line[2:].split(":", 1)
        key_s = raw_key.strip()
        val = raw_val.strip()
        if key_s.startswith("**") and not key_s.endswith("**") and val.startswith("**"):
            val = val[2:].lstrip()
        key = key_s.strip("*_` ")
        if not key:
            continue
        if key in ("State", "Status") and len(val) >= 2 and val.startswith("`") and val.endswith("`"):
            val = val[1:-1].strip()
        fields[key] = val
    if "State" not in fields and "Status" in fields:
        fields["State"] = fields["Status"]
    if "Goal" not in fields and "Purpose" in fields:
        fields["Goal"] = fields["Purpose"]
    return fields


def _update_section_field(lines, start, end, label, value):
    prefix = f"- {label}:"
    for idx in range(start + 1, end):
        if lines[idx].startswith(prefix):
            if value == "":
                del lines[idx]
                return end - 1
            lines[idx] = f"{prefix} {value}"
            return end
    if value == "":
        return end
    insert_at = end
    while insert_at > start + 1 and not lines[insert_at - 1].strip():
        insert_at -= 1
    lines.insert(insert_at, f"{prefix} {value}")
    return end + 1


def _append_section_line(lines, heading, entry):
    start, end = _section_bounds(lines, heading)
    insert_at = end
    while insert_at > start + 1 and not lines[insert_at - 1].strip():
        insert_at -= 1
    lines.insert(insert_at, entry)
    return lines


def _append_table_row(text, heading, row, missing_msg):
    lines = text.splitlines()
    start, end = _section_bounds(lines, heading)
    sep = next((i for i in range(start + 1, end) if lines[i].strip().startswith("|---")), None)
    if sep is None:
        raise CoordinationError(missing_msg)
    insert_at = sep + 1
    while insert_at < end and lines[insert_at].lstrip().startswith("|"):
        insert_at += 1
    lines.insert(insert_at, row)
    return "\n".join(lines) + ("\n" if text.endswith("\n") else "")


def _append_index_row(text, row):
    return _append_table_row(text, "## Active task index", row, f"missing Active task index table in {ROOT_INDEX}")


def _append_archive_row(text, row):
    return _append_table_row(text, "## Closed task archive", row, "missing Closed task archive table in tasks/README.md")


def _section_has_table_task(text, heading, task):
    lines = text.splitlines()
    try:
        start, end = _section_bounds(lines, heading)
    except CoordinationError:
        return False
    for idx in range(start + 1, end):
        stripped = lines[idx].strip()
        if not stripped.startswith("|"):
            continue
        parts = [p.strip() for p in stripped.strip("|").split("|")]
        if len(parts) >= 2 and parts[1] == task:
            return True
    return False


def _remove_index_row(text, task):
    lines = text.splitlines()
    start, end = _section_bounds(lines, "## Active task index")
    removed = False
    kept = []
    for idx, line in enumerate(lines):
        stripped = line.strip()
        if start < idx < end and stripped.startswith("|"):
            parts = [p.strip() for p in stripped.strip("|").split("|")]
            if len(parts) >= 2 and parts[1] == task:
                removed = True
                continue
        kept.append(line)
    return "\n".join(kept) + ("\n" if text.endswith("\n") else ""), removed


def _update_executors_value(existing, add_exec=None, remove_exec=None):
    raw = (existing or "").strip()
    if not raw or raw.lower() in ("(unassigned)", "(none)", "-"):
        items = []
    else:
        items = [part.strip() for part in raw.split(",") if part.strip()]
    if add_exec is not None:
        if add_exec not in items:
            items.append(add_exec)
    if remove_exec is not None:
        items = [item for item in items if item != remove_exec]
    return ", ".join(items) if items else "(unassigned)"


def _extract_router_block(text):
    for start_tag, end_tag in ((ROUTER_START, ROUTER_END), (LEGACY_ROUTER_START, LEGACY_ROUTER_END)):
        if start_tag in text and end_tag in text:
            s = text.index(start_tag) + len(start_tag)
            e = text.index(end_tag)
            if e >= s:
                return text[s:e].strip() + "\n"
    return None


def _strip_learned_block(text):
    out = text
    for start_tag, end_tag in ((LEARNED_START, LEARNED_END), (LEGACY_LEARNED_START, LEGACY_LEARNED_END)):
        if start_tag in out and end_tag in out:
            s = out.index(start_tag)
            e = out.index(end_tag)
            if e >= s:
                out = out[:s] + out[e + len(end_tag) :]
    return out


def _strip_markdown_code(text):
    out = []
    in_fence = False
    for line in text.splitlines():
        if line.lstrip().startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        out.append(re.sub(r"`[^`]*`", "", line))
    return "\n".join(out)


def _extract_section_bullets(text, heading):
    lines = text.splitlines()
    try:
        start, end = _section_bounds(lines, heading)
    except CoordinationError:
        return []
    return [line for line in lines[start + 1 : end] if line.startswith("- ")]
