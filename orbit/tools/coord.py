#!/usr/bin/env python3
"""Cooperative Markdown coordination on local POSIX filesystems; stdlib only."""

import os  # Re-exported for callers/tests patching coord.os.*
from pathlib import Path
import sys

try:
    import fcntl
except ImportError:
    fcntl = None

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)

from coord_lib import (  # noqa: E402
    ACTIVE_STATES,
    BOARD_WARN_BYTES,
    CLI_DESCRIPTION,
    COMPONENT,
    DECISION_WARN_LIMIT,
    END,
    ENTRY_PREFIX_RE,
    HANDOFF_WARN_LIMIT,
    HEADER,
    LEGACY_ROOT_INDEX,
    LEGACY_SHARED,
    LEGACY_STATE_DIR,
    LOCKS_DIR,
    MANIFEST_DEFAULT,
    MAX_BYTES,
    MODES,
    NUMBERED_STAGE,
    OP_ID,
    PID_PATTERN,
    ROLES,
    ROOT_INDEX,
    ROUTER_END,
    ROUTER_START,
    SEPARATOR,
    SESSION,
    SHARED,
    START,
    STATE_DIR,
    STATES,
    STATUS_SCHEMA_VERSION,
    TASK,
    TASKS_INDEX,
    TERMINAL_STATES,
    TTL_PATTERN,
    CoordinationError,
    Store as _BaseStore,
    _append_archive_row,
    _append_index_row,
    _append_section_line,
    _append_table_row,
    _board_warnings,
    _claim_stale_hints,
    _extract_router_block,
    _extract_section_bullets,
    _format_job,
    _parse_task_fields,
    _pid_alive_local,
    _read_text_flag,
    _remove_index_row,
    _render_task_board,
    _render_task_record,
    _render_tasks_index,
    _sanitize_line,
    _section_bounds,
    _section_has_table_task,
    _strip_markdown_code,
    _update_executors_value,
    _update_section_field,
    cell,
    check_session,
    check_task,
    entry_text,
    format_check_text,
    format_install_diff_text,
    format_status_text,
    format_task_status_text,
    main as _cli_main,
    overlaps,
    parse_claims,
    render_claims,
    resolve_root,
    resource,
    revision,
    task_board_rel,
    task_history_rel,
    task_record_rel,
)


class Store(_BaseStore):
    def _get_fcntl(self):
        return fcntl


def main(argv=None):
    return _cli_main(argv, store_cls=Store)


if __name__ == "__main__":
    sys.exit(main())
