"""Identity, path, cell, revision, and root resolution helpers."""

import hashlib
from pathlib import Path
import subprocess
import sys

from .errors import COMPONENT, MAX_BYTES, SESSION, STATE_DIR, TASK, CoordinationError


def check_task(value):
    if len(value) > 64 or not TASK.fullmatch(value):
        raise CoordinationError("task must be snake_case, start with a letter, and be <=64 characters")
    return value


def check_session(value):
    if not value or len(value) > 140 or not SESSION.fullmatch(value):
        raise CoordinationError(
            "invalid session identity; use <session> or <role>/<session> "
            "(roles: planner, executor, reviewer, solo; chars [A-Za-z0-9_.:-])"
        )
    return value


def task_board_rel(task):
    check_task(task)
    return f"{STATE_DIR}/tasks/{task}/state.md"


def task_record_rel(task):
    check_task(task)
    return f"{STATE_DIR}/tasks/{task}/README.md"


def task_history_rel(task):
    check_task(task)
    return f"{STATE_DIR}/tasks/{task}/history.md"


def cell(value):
    if not value or len(value) > 512 or value != value.strip():
        raise CoordinationError("empty, padded or oversized table cell")
    if "|" in value or any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise CoordinationError("table cells cannot contain pipes or control characters")
    return value


def entry_text(value, label="message", max_len=1024):
    if not value or value != value.strip():
        raise CoordinationError(f"{label} must be non-empty single-line text without leading/trailing whitespace")
    if len(value) > max_len:
        raise CoordinationError(f"{label} exceeds {max_len} characters (got {len(value)}); keep board entries concise and link stage docs for detail")
    if any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise CoordinationError(f"{label} cannot contain newlines or control characters")
    return value


def resource(value):
    cell(value)
    parts = value.split("/")
    if len(parts) < 2 or any(p in ("", ".", "..") or not COMPONENT.fullmatch(p) for p in parts):
        raise CoordinationError("resource must be a canonical slash-separated namespace, without dot segments")
    return value


def overlaps(left, right):
    return left == right or left.startswith(right + "/") or right.startswith(left + "/")


def revision(content):
    return "missing" if content is None else hashlib.sha256(content).hexdigest()


def resolve_root(explicit_root=None, cwd=None):
    """Return explicit canonical root or auto-detect main Git repo root via git-common-dir."""
    if explicit_root is not None:
        return Path(explicit_root)
    base = Path(cwd) if cwd is not None else Path.cwd()
    try:
        proc = subprocess.run(
            ["git", "-C", str(base), "rev-parse", "--path-format=absolute", "--git-common-dir"],
            capture_output=True, text=True, timeout=5,
        )
    except OSError as exc:
        raise CoordinationError("git unavailable; pass --root explicitly") from exc
    if proc.returncode != 0:
        raise CoordinationError("not inside a Git worktree; pass --root explicitly")
    common = Path(proc.stdout.strip())
    if common.name != ".git":
        raise CoordinationError("cannot infer workspace root from bare Git common dir; pass --root explicitly")
    return common.parent.resolve()


def _sanitize_line(value, max_len=240):
    if not value:
        return ""
    cleaned = "".join(
        " " if ch in "\r\n\t" else ch
        for ch in str(value)
        if not (ord(ch) < 32 or ord(ch) == 127 or (0x80 <= ord(ch) < 0xA0) or ch in ("\u2028", "\u2029"))
    )
    collapsed = " ".join(cleaned.split())
    if len(collapsed) > max_len:
        return collapsed[: max_len - 1] + "…"
    return collapsed


def _read_text_flag(value, file_path, label):
    if value is not None and file_path is not None:
        raise CoordinationError(f"pass either {label} or {label}-file, not both")
    if value is None and file_path is None:
        raise CoordinationError(f"{label} or {label}-file is required")
    if value is not None:
        return value
    if file_path == "-":
        raw = sys.stdin.buffer.read(MAX_BYTES + 1)
    else:
        p = Path(file_path)
        if p.is_symlink() or not p.is_file():
            raise CoordinationError(f"{label}-file must be an existing regular non-symlink file")
        raw = p.read_bytes()
    if len(raw) > MAX_BYTES:
        raise CoordinationError(f"{label}-file exceeds 2 MiB limit")
    text = raw.decode("utf-8")
    if text.endswith("\r\n"):
        text = text[:-2]
    elif text.endswith("\n"):
        text = text[:-1]
    return text
