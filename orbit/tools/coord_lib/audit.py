"""Layout migration (v2/v3 -> v4 .orbit/), cross-file check, link lint, and component-aware 3-way install-diff."""

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from .claims import parse_claims
from .errors import (
    ACTIVE_STATES,
    DECISION_WARN_LIMIT,
    END,
    HANDOFF_WARN_LIMIT,
    LEGACY_END,
    LEGACY_MANIFEST,
    LEGACY_ROOT_INDEX,
    LEGACY_ROUTER_END,
    LEGACY_ROUTER_START,
    LEGACY_SHARED,
    LEGACY_START,
    LEGACY_STATE_DIR,
    LEGACY_V3_SHARED,
    MANIFEST_DEFAULT,
    MODES,
    NUMBERED_STAGE,
    ROOT_INDEX,
    ROUTER_END,
    ROUTER_START,
    SHARED,
    START,
    STATE_DIR,
    TASK,
    TASKS_INDEX,
    TERMINAL_STATES,
    CoordinationError,
)
from .markdown import (
    _extract_router_block,
    _extract_section_bullets,
    _parse_task_fields,
    _section_has_table_task,
    _strip_learned_block,
    _strip_markdown_code,
)
from .tasks import _resolve_stage_file
from .validation import check_task, task_board_rel


def _normalize_source_path(src_rel):
    """Map legacy Blueberry v0.1.x toolkit/ source paths to canonical Orbit modular paths."""
    if not src_rel or not isinstance(src_rel, str):
        return src_rel
    if src_rel == "toolkit/general/skills/update-blueberry/SKILL.md":
        return "skills/update-orbit/SKILL.md"
    if src_rel.startswith("toolkit/general/skills/update-blueberry/"):
        return "skills/update-orbit/" + src_rel[len("toolkit/general/skills/update-blueberry/") :]
    if src_rel.startswith("toolkit/general/skills/"):
        return "skills/" + src_rel[len("toolkit/general/skills/") :]
    if src_rel.startswith("toolkit/general/"):
        return "orbit/" + src_rel[len("toolkit/general/") :]
    if src_rel.startswith("toolkit/specific/agent-specific/"):
        return "orbit/adapters/" + src_rel[len("toolkit/specific/agent-specific/") :]
    return src_rel


def _normalize_marker(marker):
    if marker == "blueberry:router":
        return "orbit:router"
    return marker


def _rewrite_index_to_v4(text):
    out_lines = []
    in_active_index = False
    in_provenance = False
    for idx, line in enumerate(text.splitlines(keepends=True)):
        stripped = line.strip()
        if stripped.startswith("## "):
            in_active_index = stripped == "## Active task index"
            in_provenance = stripped == "## Setup provenance"
            out_lines.append(line)
            continue
        if idx == 0 and re.match(r"^# COWORKERS\b", line):
            out_lines.append(re.sub(r"^# COWORKERS\b", "# ORBIT", line, count=1))
            continue
        if stripped.startswith("- Local constraints:"):
            # Preserve user-authored local constraints verbatim (e.g. Git-tracked legacy records).
            out_lines.append(line)
            continue
        new_line = (
            line.replace("Layout: task-scoped v2.", "Layout: task-centric v4.")
            .replace("Layout: task-centric v3.", "Layout: task-centric v4.")
            .replace(".coworkers/state/shared.md", SHARED)
            .replace(".coworkers/state/tasks/<task_id>.md", f"{STATE_DIR}/tasks/<task_id>/state.md")
            .replace(".coworkers/state/tasks/<id>.md", f"{STATE_DIR}/tasks/<id>/state.md")
        )
        new_line = re.sub(
            r"\.coworkers/state/tasks/([a-z][a-z0-9]*(?:_[a-z0-9]+)*)\.md",
            rf"{STATE_DIR}/tasks/\1/state.md",
            new_line,
        )
        structural_index_line = (
            in_active_index
            or in_provenance
            or stripped.startswith(("- Workflow:", "- Helper:", "- Shared ", "- Task workspaces", "- Checks:", "Roles are harness-agnostic;", "Append on creation;"))
            or stripped.startswith(("Shared:", "Task state lives at"))
        )
        if structural_index_line:
            new_line = new_line.replace(f"{LEGACY_STATE_DIR}/", f"{STATE_DIR}/")
            new_line = new_line.replace(LEGACY_ROOT_INDEX, ROOT_INDEX)
        out_lines.append(new_line)
    return "".join(out_lines)


def _rewrite_shared_to_v4(text):
    return (
        text.replace(LEGACY_START, START)
        .replace(LEGACY_END, END)
        .replace(LEGACY_SHARED, SHARED)
        .replace(f"{LEGACY_STATE_DIR}/", f"{STATE_DIR}/")
        .replace(LEGACY_ROOT_INDEX, ROOT_INDEX)
    )


def _rewrite_active_board_to_v4(text):
    """Rewrite only structural path/pointer fields in active state.md; never mutate prose or append-only history."""
    out_lines = []
    cur_sec = None
    structural_prefixes = ("- Records:", "- Plan:", "- Dependencies:")
    for line in text.splitlines(keepends=True):
        stripped = line.strip()
        if stripped.startswith("## "):
            cur_sec = stripped
            out_lines.append(line)
            continue
        if cur_sec in (None, "## Current state", "## Scope and acceptance") and stripped.startswith(structural_prefixes):
            new_line = (
                line.replace(LEGACY_SHARED, SHARED)
                .replace("in `shared.md`", f"in `{SHARED}`")
                .replace("(`shared.md`)", f"(`{SHARED}`)")
            )
            new_line = re.sub(
                r"\.coworkers/state/tasks/([a-z][a-z0-9]*(?:_[a-z0-9]+)*)\.md",
                rf"{STATE_DIR}/tasks/\1/state.md",
                new_line,
            )
            new_line = new_line.replace(f"{LEGACY_STATE_DIR}/", f"{STATE_DIR}/").replace(LEGACY_ROOT_INDEX, ROOT_INDEX)
            out_lines.append(new_line)
        else:
            out_lines.append(line)
    return "".join(out_lines)


def _git_tracked_paths(root, rel_paths):
    """Return POSIX repo-relative paths tracked by Git under rel_paths (empty set outside Git)."""
    try:
        proc = subprocess.run(
            ["git", "-C", str(root), "ls-files", "-z", "--", *rel_paths],
            capture_output=True,
            timeout=5,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return set()
    if proc.returncode != 0 or not proc.stdout:
        return set()
    tracked = set()
    for raw in proc.stdout.split(b"\x00"):
        if raw:
            tracked.add(raw.decode("utf-8", errors="replace").replace("\\", "/"))
    return tracked


def _remove_untracked_tree(root, rel_dir, tracked_files):
    """Remove untracked files under root/rel_dir and prune empty dirs, preserving any Git-tracked files."""
    target = root / rel_dir
    if not target.exists() or target.is_symlink() or not target.is_dir():
        return
    for entry in sorted(target.iterdir()):
        rel_entry = entry.relative_to(root).as_posix()
        if entry.is_dir() and not entry.is_symlink():
            _remove_untracked_tree(root, rel_entry, tracked_files)
        elif not entry.is_symlink():
            if rel_entry not in tracked_files:
                entry.unlink()
    try:
        if not any(target.iterdir()):
            target.rmdir()
    except OSError:
        pass


def _is_tree_already_migrated_tracked(root, src_rel, dst_rel, tracked_files):
    """Return True if every file under src_rel is Git-tracked and already copied identically to dst_rel."""
    src_dir = root / src_rel
    dst_dir = root / dst_rel
    if not src_dir.is_dir() or not dst_dir.is_dir():
        return False
    saw_file = False
    for fp in sorted(src_dir.rglob("*")):
        if fp.is_symlink() or fp.is_dir():
            continue
        saw_file = True
        rel_from_root = fp.relative_to(root).as_posix()
        if rel_from_root not in tracked_files:
            return False
        dst_fp = dst_dir / fp.relative_to(src_dir)
        if not dst_fp.is_file() or dst_fp.read_bytes() != fp.read_bytes():
            return False
    return saw_file


def _rewrite_tasks_index_to_v4(text):
    return (
        text.replace(f"{LEGACY_STATE_DIR}/", f"{STATE_DIR}/")
        .replace(LEGACY_ROOT_INDEX, ROOT_INDEX)
    )


def _assert_no_symlinks(path):
    if path.is_symlink():
        raise CoordinationError(f"symlink not supported during migration: {path}")
    if path.is_dir():
        for entry in sorted(path.iterdir()):
            _assert_no_symlinks(entry)


def _copy_tree_safe(src_dir, dst_dir):
    _assert_no_symlinks(src_dir)
    dst_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
    for entry in sorted(src_dir.iterdir()):
        dst_entry = dst_dir / entry.name
        if entry.is_dir():
            _copy_tree_safe(entry, dst_entry)
        else:
            if dst_entry.exists():
                if dst_entry.read_bytes() != entry.read_bytes():
                    raise CoordinationError(f"destination already exists with differing content: {dst_entry}")
                continue
            shutil.copy2(entry, dst_entry)


def _prune_empty_dirs(root_dir):
    if not root_dir.exists() or root_dir.is_symlink() or not root_dir.is_dir():
        return
    for entry in sorted(root_dir.iterdir(), reverse=True):
        if entry.is_dir() and not entry.is_symlink():
            _prune_empty_dirs(entry)
    try:
        if not any(root_dir.iterdir()):
            root_dir.rmdir()
    except OSError:
        pass


def _load_source_catalog(src):
    """Load harness adapters and skill catalog from Orbit checkout (with safe fallbacks)."""
    harnesses = {}
    harnesses_path = src / "orbit/adapters/harnesses.json"
    if harnesses_path.is_file() and not harnesses_path.is_symlink():
        data = json.loads(harnesses_path.read_text(encoding="utf-8"))
        if isinstance(data.get("harnesses"), dict):
            harnesses = data["harnesses"]

    skills_catalog = []
    manifest_path = src / "skills/manifest.json"
    if manifest_path.is_file() and not manifest_path.is_symlink():
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
        if isinstance(data.get("skills"), list):
            for item in data["skills"]:
                if isinstance(item, dict) and isinstance(item.get("name"), str):
                    skills_catalog.append(item)
    if not skills_catalog:
        skills_dir = src / "skills"
        if skills_dir.is_dir() and not skills_dir.is_symlink():
            for sdir in sorted(skills_dir.iterdir()):
                if sdir.name == "templates" or not sdir.is_dir() or sdir.is_symlink():
                    continue
                sfile = sdir / "SKILL.md"
                if sfile.is_file() and not sfile.is_symlink():
                    skills_catalog.append({
                        "name": sdir.name,
                        "tier": "optional",
                        "requires": [],
                        "path": f"skills/{sdir.name}/SKILL.md",
                        "harnesses": ["pi", "antigravity", "codex", "claude-code"],
                    })
    return harnesses, skills_catalog


class AuditMixin:
    def migrate_layout(self, apply=False, move_local_tests=False):
        """Migrate legacy Blueberry v2 (.coworkers/state/*) or v3 (COWORKERS.md + .coworkers/*) to Orbit v4 (ORBIT.md + .orbit/*)."""
        has_v4_index = self.read(ROOT_INDEX) is not None
        legacy_index_path = self.root / LEGACY_ROOT_INDEX
        has_legacy_index = legacy_index_path.exists()
        legacy_dir = self.root / LEGACY_STATE_DIR
        has_legacy_dir = legacy_dir.exists()

        if not has_v4_index and not has_legacy_index:
            raise CoordinationError(f"{ROOT_INDEX} (or legacy {LEGACY_ROOT_INDEX}) missing; run approved setup first")
        if has_legacy_index and (legacy_index_path.is_symlink() or not legacy_index_path.is_file()):
            raise CoordinationError(f"unsafe legacy {LEGACY_ROOT_INDEX} path")
        if has_legacy_dir and (legacy_dir.is_symlink() or not legacy_dir.is_dir()):
            raise CoordinationError(f"unsafe legacy {LEGACY_STATE_DIR} directory")

        tracked_legacy = _git_tracked_paths(self.root, [LEGACY_ROOT_INDEX, LEGACY_STATE_DIR])

        # Fail closed if any legacy shared registry holds active claims (paused-writer gate).
        legacy_v2_shared = self.root / LEGACY_SHARED
        legacy_v3_shared = self.root / LEGACY_V3_SHARED
        source_shared_rel = None
        source_shared_path = None
        for cand_rel, cand_path in ((LEGACY_V3_SHARED, legacy_v3_shared), (LEGACY_SHARED, legacy_v2_shared)):
            if cand_path.exists():
                if cand_path.is_symlink() or not cand_path.is_file():
                    raise CoordinationError(f"unsafe legacy shared board: {cand_rel}")
                active_claims = parse_claims(cand_path.read_text(encoding="utf-8"), allow_legacy=True)
                if active_claims:
                    raise CoordinationError(
                        f"legacy {cand_rel} holds {len(active_claims)} active claim(s); pause writers and release first",
                        3,
                    )
                if source_shared_path is None:
                    source_shared_rel = cand_rel
                    source_shared_path = cand_path

        moved_shared = False
        shared_rewritten = None
        if source_shared_path is not None:
            shared_rewritten = _rewrite_shared_to_v4(source_shared_path.read_text(encoding="utf-8"))
            existing_v4_shared = self.read(SHARED)
            if existing_v4_shared is not None and existing_v4_shared.decode("utf-8") != shared_rewritten:
                raise CoordinationError(f"both {source_shared_rel} and {SHARED} exist with differing contents")
            moved_shared = True

        # Inspect legacy v2 boards (.coworkers/state/tasks/*.md)
        legacy_v2_tasks_dir = self.root / ".coworkers/state/tasks"
        moved_boards = []
        if legacy_v2_tasks_dir.exists():
            if legacy_v2_tasks_dir.is_symlink() or not legacy_v2_tasks_dir.is_dir():
                raise CoordinationError("unsafe legacy .coworkers/state/tasks path")
            for entry in sorted(legacy_v2_tasks_dir.iterdir()):
                if entry.is_symlink() or entry.suffix != ".md":
                    raise CoordinationError(f"unexpected entry in legacy tasks dir: {entry.name}")
                task = check_task(entry.stem)
                legacy_rel = f".coworkers/state/tasks/{entry.name}"
                dest_rel = task_board_rel(task)
                rewritten = _rewrite_active_board_to_v4(entry.read_text(encoding="utf-8"))
                existing_dest = self.read(dest_rel)
                if existing_dest is not None and existing_dest.decode("utf-8") != rewritten:
                    raise CoordinationError(f"both {legacy_rel} and {dest_rel} exist with differing contents")
                moved_boards.append({"task": task, "from": legacy_rel, "to": dest_rel})

        # Inspect legacy v3 task directories (.coworkers/tasks/<task>/)
        legacy_v3_tasks_dir = self.root / f"{LEGACY_STATE_DIR}/tasks"
        moved_task_dirs = []
        moved_tasks_index = False
        tasks_index_rewritten = None
        if legacy_v3_tasks_dir.exists():
            if legacy_v3_tasks_dir.is_symlink() or not legacy_v3_tasks_dir.is_dir():
                raise CoordinationError(f"unsafe legacy {LEGACY_STATE_DIR}/tasks directory")
            legacy_tidx = legacy_v3_tasks_dir / "README.md"
            if legacy_tidx.exists():
                if legacy_tidx.is_symlink() or not legacy_tidx.is_file():
                    raise CoordinationError(f"unsafe legacy {LEGACY_STATE_DIR}/tasks/README.md")
                tasks_index_rewritten = _rewrite_tasks_index_to_v4(legacy_tidx.read_text(encoding="utf-8"))
                existing_tidx = self.read(TASKS_INDEX)
                if existing_tidx is not None and existing_tidx.decode("utf-8") != tasks_index_rewritten:
                    raise CoordinationError(f"both {LEGACY_STATE_DIR}/tasks/README.md and {TASKS_INDEX} exist with differing contents")
                moved_tasks_index = True
            for entry in sorted(legacy_v3_tasks_dir.iterdir()):
                if entry.name == "README.md":
                    continue
                if entry.is_symlink() or not entry.is_dir():
                    continue
                if not TASK.fullmatch(entry.name) or len(entry.name) > 64:
                    continue
                _assert_no_symlinks(entry)
                tid = entry.name
                state_src = entry / "state.md"
                is_closed = False
                if state_src.is_file():
                    fields = _parse_task_fields(state_src.read_text(encoding="utf-8"))
                    is_closed = fields.get("State", "").strip().lower() in TERMINAL_STATES
                else:
                    is_closed = True
                dest_dir = self.root / f"{STATE_DIR}/tasks/{tid}"
                if dest_dir.exists() and (dest_dir.is_symlink() or not dest_dir.is_dir()):
                    raise CoordinationError(f"unsafe destination task dir: {STATE_DIR}/tasks/{tid}")
                src_rel = f"{LEGACY_STATE_DIR}/tasks/{tid}"
                dst_rel = f"{STATE_DIR}/tasks/{tid}"
                if _is_tree_already_migrated_tracked(self.root, src_rel, dst_rel, tracked_legacy):
                    continue
                moved_task_dirs.append({
                    "task": tid,
                    "from": src_rel,
                    "to": dst_rel,
                    "closed_verbatim": is_closed,
                })
                if state_src.is_file():
                    moved_boards.append({
                        "task": tid,
                        "from": f"{src_rel}/state.md",
                        "to": task_board_rel(tid),
                    })

        # Optional legacy root files under .coworkers/
        moved_files = []
        for fname in ("project-profile.md", "dream-log.md", "LESSONS.md", "install-manifest.json"):
            src_f = self.root / LEGACY_STATE_DIR / fname
            if src_f.exists():
                if src_f.is_symlink() or not src_f.is_file():
                    raise CoordinationError(f"unsafe legacy file: {LEGACY_STATE_DIR}/{fname}")
                dst_f = self.root / STATE_DIR / fname
                if dst_f.exists() and dst_f.read_bytes() != src_f.read_bytes():
                    raise CoordinationError(f"both {LEGACY_STATE_DIR}/{fname} and {STATE_DIR}/{fname} exist with differing contents")
                moved_files.append({"from": f"{LEGACY_STATE_DIR}/{fname}", "to": f"{STATE_DIR}/{fname}"})

        # Optional legacy shared/{scripts,baselines}
        moved_shared_subdirs = []
        for sub in ("scripts", "baselines"):
            src_sub = self.root / LEGACY_STATE_DIR / "shared" / sub
            if src_sub.exists():
                if src_sub.is_symlink() or not src_sub.is_dir():
                    raise CoordinationError(f"unsafe legacy shared subdir: {LEGACY_STATE_DIR}/shared/{sub}")
                _assert_no_symlinks(src_sub)
                moved_shared_subdirs.append({"from": f"{LEGACY_STATE_DIR}/shared/{sub}", "to": f"{STATE_DIR}/shared/{sub}"})

        # Optional local_tests/<task>/<run>
        moved_runs = []
        local_tests_dir = self.root / "local_tests"
        if move_local_tests and local_tests_dir.exists():
            if local_tests_dir.is_symlink() or not local_tests_dir.is_dir():
                raise CoordinationError("unsafe local_tests directory")
            for task_entry in sorted(local_tests_dir.iterdir()):
                if task_entry.is_symlink() or not task_entry.is_dir():
                    raise CoordinationError(f"non-task or symlink entry in local_tests/: {task_entry.name}; move manually")
                task = check_task(task_entry.name)
                for run_entry in sorted(task_entry.iterdir()):
                    if run_entry.is_symlink():
                        raise CoordinationError(f"symlink inside local_tests/{task}: {run_entry.name}")
                    dest_rel = f"{STATE_DIR}/tasks/{task}/runs/{run_entry.name}"
                    dest_path = self.safe_path(dest_rel, create_parents=apply) if apply else (self.root / dest_rel)
                    if dest_path.exists():
                        raise CoordinationError(f"destination already exists: {dest_rel}")
                    moved_runs.append({"task": task, "from": f"local_tests/{task}/{run_entry.name}", "to": dest_rel})

        # Index migration (COWORKERS.md -> ORBIT.md, or normalizing ORBIT.md)
        moved_index = False
        updated_index = False
        index_after = None
        if has_legacy_index:
            legacy_index_text = legacy_index_path.read_text(encoding="utf-8")
            index_after = _rewrite_index_to_v4(legacy_index_text)
            existing_v4_index = self.read(ROOT_INDEX)
            if existing_v4_index is not None and existing_v4_index.decode("utf-8") != index_after:
                raise CoordinationError(f"both {LEGACY_ROOT_INDEX} and {ROOT_INDEX} exist with differing contents")
            moved_index = True
            updated_index = True
        elif has_v4_index:
            index_before = self.read(ROOT_INDEX).decode("utf-8")
            index_after = _rewrite_index_to_v4(index_before)
            updated_index = index_after != index_before

        tasks_index_needed = (self.read(TASKS_INDEX) is None) and (not moved_tasks_index)

        if apply:
            if moved_shared:
                with self.lock(SHARED):
                    if self.read(SHARED) is None:
                        self.replace(SHARED, shared_rewritten.encode("utf-8"))
                if source_shared_rel not in tracked_legacy:
                    source_shared_path.unlink()
                if legacy_v2_shared.exists() and legacy_v2_shared != source_shared_path and LEGACY_SHARED not in tracked_legacy:
                    legacy_v2_shared.unlink()

            for sub_item in moved_shared_subdirs:
                src_sub = self.root / sub_item["from"]
                dst_sub = self.root / sub_item["to"]
                _copy_tree_safe(src_sub, dst_sub)
                _remove_untracked_tree(self.root, sub_item["from"], tracked_legacy)

            # Apply legacy v2 boards
            for item in moved_boards:
                if not item["from"].startswith(".coworkers/state/tasks/"):
                    continue
                src_path = self.root / item["from"]
                rewritten = _rewrite_active_board_to_v4(src_path.read_text(encoding="utf-8"))
                with self.lock(item["to"]):
                    if self.read(item["to"]) is None:
                        self.replace(item["to"], rewritten.encode("utf-8"))
                self._ensure_task_dirs(item["task"])
                if item["from"] not in tracked_legacy:
                    src_path.unlink()

            # Apply legacy v3 task directories (preserve any Git-tracked originals in place)
            for t_item in moved_task_dirs:
                src_tdir = self.root / t_item["from"]
                dst_tdir = self.root / t_item["to"]
                _copy_tree_safe(src_tdir, dst_tdir)
                if not t_item["closed_verbatim"]:
                    dst_board_rel = task_board_rel(t_item["task"])
                    dst_board = self.root / dst_board_rel
                    if dst_board.is_file():
                        rewritten = _rewrite_active_board_to_v4(dst_board.read_text(encoding="utf-8"))
                        with self.lock(dst_board_rel):
                            self.replace(dst_board_rel, rewritten.encode("utf-8"))
                    self._ensure_task_dirs(t_item["task"])
                _remove_untracked_tree(self.root, t_item["from"], tracked_legacy)

            if moved_tasks_index:
                with self.lock(TASKS_INDEX):
                    if self.read(TASKS_INDEX) is None:
                        self.replace(TASKS_INDEX, tasks_index_rewritten.encode("utf-8"))
                if f"{LEGACY_STATE_DIR}/tasks/README.md" not in tracked_legacy:
                    (legacy_v3_tasks_dir / "README.md").unlink()
            elif tasks_index_needed:
                self._ensure_tasks_index()

            for f_item in moved_files:
                src_f = self.root / f_item["from"]
                dst_f = self.root / f_item["to"]
                dst_f.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                if not dst_f.exists():
                    shutil.copy2(src_f, dst_f)
                if f_item["from"] not in tracked_legacy:
                    src_f.unlink()

            if moved_index or updated_index:
                with self.lock(ROOT_INDEX):
                    self.replace(ROOT_INDEX, index_after.encode("utf-8"))
                if moved_index and legacy_index_path.exists() and LEGACY_ROOT_INDEX not in tracked_legacy:
                    legacy_index_path.unlink()

            for item in moved_runs:
                src_run = self.root / item["from"]
                dst_run = self.root / item["to"]
                dst_run.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                shutil.move(str(src_run), str(dst_run))
            if move_local_tests and local_tests_dir.exists():
                _prune_empty_dirs(local_tests_dir)

            # Remove legacy lock files and prune empty legacy directories safely
            for lock_dir in (self.root / ".coworkers/.locks", self.root / ".coworkers/state/locks"):
                if lock_dir.exists() and not lock_dir.is_symlink() and lock_dir.is_dir():
                    for lk in list(lock_dir.glob("*.lock")):
                        if not lk.is_symlink():
                            lk.unlink()
            if legacy_dir.exists():
                _prune_empty_dirs(legacy_dir)

        has_unmigrated_v3 = bool(
            moved_index
            or moved_shared
            or moved_boards
            or moved_task_dirs
            or moved_files
            or moved_tasks_index
            or moved_shared_subdirs
        )
        from_version = "v4"
        if legacy_v2_shared.exists() or legacy_v2_tasks_dir.exists():
            from_version = "v2"
        elif has_unmigrated_v3:
            from_version = "v3"

        return {
            "applied": apply,
            "from_version": from_version,
            "to_version": "v4",
            "moved_index": moved_index,
            "moved_shared": moved_shared,
            "moved_boards": moved_boards,
            "moved_task_dirs": moved_task_dirs,
            "moved_files": moved_files,
            "moved_runs": moved_runs,
            "preserved_tracked_files": sorted(tracked_legacy),
            "tasks_index_created": tasks_index_needed or moved_tasks_index,
            "updated_index": updated_index,
            "updated_coworkers": updated_index,
        }

    def check(self, task=None, check_links=False):
        """Read-only cross-file consistency check for one task or the whole coordination root."""
        issues = []
        warnings = []
        if task is not None:
            check_task(task)

        index_text = None
        idx_root_raw = self.read(ROOT_INDEX)
        if idx_root_raw is None:
            warnings.append(f"{ROOT_INDEX} missing")
        else:
            index_text = idx_root_raw.decode()
            in_active_tbl = False
            legacy_index_ref = False
            for line in index_text.splitlines():
                stripped = line.strip()
                if stripped.startswith("## "):
                    in_active_tbl = stripped == "## Active task index"
                    continue
                if stripped.startswith("- Local constraints:"):
                    continue
                if ".coworkers/state/" in stripped:
                    legacy_index_ref = True
                    break
                if (
                    in_active_tbl
                    or stripped.startswith(("- Workflow:", "- Helper:", "- Shared ", "- Task workspaces", "Roles are harness-agnostic;", "Append on creation;"))
                ) and ".coworkers/" in stripped:
                    legacy_index_ref = True
                    break
            if legacy_index_ref:
                issues.append(f"{ROOT_INDEX} still references legacy .coworkers/ paths; migrate to v4 layout")

        if task is None:
            profile_path = self.root / STATE_DIR / "project-profile.md"
            if profile_path.is_file() and not profile_path.is_symlink():
                try:
                    profile_text = profile_path.read_text(encoding="utf-8")
                except (OSError, UnicodeDecodeError):
                    profile_text = ""
                stale_tokens = [
                    tok
                    for tok in (
                        "COWORKERS.md",
                        ".coworkers/tools/",
                        ".coworkers/LESSONS.md",
                        ".coworkers/shared/",
                        "blueberry:learned",
                        "blueberry:router",
                        "update-blueberry",
                    )
                    if tok in profile_text
                ]
                if stale_tokens:
                    warnings.append(
                        f"{STATE_DIR}/project-profile.md still references legacy Blueberry paths/markers "
                        f"({', '.join(stale_tokens)}); review and update for Orbit v4 (ORBIT.md, .orbit/, <!-- orbit:learned:start/end -->)"
                    )

        legacy_state_dir = self.root / ".coworkers/state"
        legacy_v3_dir = self.root / LEGACY_STATE_DIR
        legacy_v3_index = self.root / LEGACY_ROOT_INDEX
        if task is None:
            if legacy_state_dir.exists():
                issues.append(
                    "legacy v2 layout detected at .coworkers/state/; run approved 'coord.py migrate-layout --dry-run' and '--apply'"
                )
            elif legacy_v3_index.exists() or (legacy_v3_dir / "shared/README.md").exists():
                issues.append(
                    "legacy v3 Blueberry layout detected (COWORKERS.md / .coworkers/); run approved 'coord.py migrate-layout --dry-run' and '--apply'"
                )
        elif (
            (self.root / LEGACY_SHARED).exists()
            or (self.root / f".coworkers/state/tasks/{task}.md").exists()
            or (self.root / f".coworkers/tasks/{task}/state.md").exists()
        ):
            issues.append(
                f"{task}: legacy layout detected under .coworkers/; run approved 'coord.py migrate-layout --dry-run' and '--apply'"
            )

        archive_text = None
        idx_raw = self.read(TASKS_INDEX)
        if idx_raw is not None:
            archive_text = idx_raw.decode()

        claims = []
        try:
            shared_raw = self.read(SHARED)
            if shared_raw is None:
                warnings.append(f"{SHARED} missing")
            else:
                claims = parse_claims(shared_raw.decode())
        except (CoordinationError, UnicodeDecodeError, OSError) as exc:
            issues.append(f"malformed {SHARED}: {exc}")

        if task is not None:
            task_names = [task]
        else:
            task_names = []
            tasks_dir = self.root / f"{STATE_DIR}/tasks"
            if tasks_dir.exists() and not tasks_dir.is_symlink() and tasks_dir.is_dir():
                for entry in sorted(tasks_dir.iterdir()):
                    if entry.is_symlink() or not entry.is_dir():
                        continue
                    if TASK.fullmatch(entry.name) and len(entry.name) <= 64 and (entry / "state.md").exists():
                        task_names.append(entry.name)

        ts_prefix_re = re.compile(r"^- (\d{4}-\d{2}-\d{2} \d{2}:\d{2})\b")
        link_issues = []
        for tid in task_names:
            rel = task_board_rel(tid)
            try:
                raw = self.read(rel)
            except (CoordinationError, UnicodeDecodeError, OSError) as exc:
                issues.append(f"{tid}: unreadable state.md ({exc})")
                continue
            if raw is None:
                issues.append(f"{tid}: missing {rel}")
                continue
            text = raw.decode()
            lines = text.splitlines()
            fields = _parse_task_fields(text)
            state_low = fields.get("State", "").strip().lower()
            stage_val = fields.get("Stage", "").strip("` ")
            task_claims = [c for c in claims if c["task"] == tid]

            if state_low in TERMINAL_STATES:
                if index_text is not None and _section_has_table_task(index_text, "## Active task index", tid):
                    issues.append(f"{tid}: closed ({state_low}) but still listed in {ROOT_INDEX} Active task index")
                if archive_text is None or not _section_has_table_task(archive_text, "## Closed task archive", tid):
                    issues.append(f"{tid}: closed ({state_low}) but missing from {TASKS_INDEX} Closed task archive")
                if task_claims:
                    issues.append(f"{tid}: closed ({state_low}) but still holds {len(task_claims)} active claim(s)")
            else:
                if index_text is not None and not _section_has_table_task(index_text, "## Active task index", tid):
                    issues.append(f"{tid}: active ({state_low or '?'}) but missing from {ROOT_INDEX} Active task index")

                headings = {line.strip() for line in lines if line.startswith("## ")}
                for req_heading in ("## Current state", "## Decisions", "## Handoffs"):
                    if req_heading not in headings:
                        issues.append(f"{tid}: missing required section '{req_heading}' in {rel}")

                for req_field in ("Goal", "Mode", "State", "Stage", "Workspace", "Records"):
                    if not fields.get(req_field, "").strip():
                        issues.append(f"{tid}: missing required field '{req_field}' in {rel}")

                mode_low = fields.get("Mode", "").strip().lower()
                if mode_low and mode_low not in MODES:
                    issues.append(f"{tid}: invalid Mode '{fields.get('Mode', '')}' in {rel} (expected cowork or solo)")
                if state_low and state_low not in ACTIVE_STATES:
                    issues.append(
                        f"{tid}: invalid active State '{fields.get('State', '')}' in {rel} (expected {', '.join(ACTIVE_STATES)})"
                    )
                structural_lines = []
                cur_sec = None
                structural_prefixes = ("- Records:", "- Plan:", "- Dependencies:")
                for line in lines:
                    stripped = line.strip()
                    if stripped.startswith("## "):
                        cur_sec = stripped
                        continue
                    if cur_sec in (None, "## Current state", "## Scope and acceptance") and stripped.startswith(structural_prefixes):
                        structural_lines.append(stripped)
                if any(".coworkers/state/" in line or ".coworkers/" in line for line in structural_lines):
                    issues.append(f"{tid}: {rel} still references legacy .coworkers/ paths")

                for sec_heading in ("## Decisions", "## Handoffs"):
                    prev_ts = None
                    for bullet in _extract_section_bullets(text, sec_heading):
                        m_ts = ts_prefix_re.match(bullet)
                        if not m_ts:
                            continue
                        cur_ts = m_ts.group(1)
                        if prev_ts is not None and prev_ts > cur_ts:
                            issues.append(
                                f"{tid}: {sec_heading} is not in bottom-latest chronological order ({prev_ts} before {cur_ts}); reorder chronologically without dropping entries"
                            )
                            break
                        prev_ts = cur_ts

                readme_path = self.root / f"{STATE_DIR}/tasks/{tid}/README.md"
                if not (readme_path.exists() and not readme_path.is_symlink() and readme_path.is_file()):
                    warnings.append(f"{tid}: missing task overview {STATE_DIR}/tasks/{tid}/README.md")

                if stage_val and stage_val.lower() != "single_stage" and NUMBERED_STAGE.fullmatch(stage_val):
                    resolved_rel, _, resolved_exists = _resolve_stage_file(self.root, tid, stage_val)
                    if resolved_rel and not resolved_exists:
                        warnings.append(f"{tid}: missing active stage plan {resolved_rel}")

                handoffs = len(_extract_section_bullets(text, "## Handoffs"))
                decisions = len(_extract_section_bullets(text, "## Decisions"))
                if handoffs > HANDOFF_WARN_LIMIT:
                    warnings.append(
                        f"{tid}: {handoffs} handoffs (>{HANDOFF_WARN_LIMIT}); consider 'coord.py compact-task --task {tid}'"
                    )
                if decisions > DECISION_WARN_LIMIT:
                    warnings.append(
                        f"{tid}: {decisions} decisions (>{DECISION_WARN_LIMIT}); consider 'coord.py compact-task --task {tid}'"
                    )
                if stage_val and stage_val.lower() != "single_stage" and decisions == 0:
                    warnings.append(
                        f"{tid}: multi-stage task ({stage_val}) has 0 Decisions; consider 'coord.py decide' for durable design/scope choices"
                    )
                drift_warn = self._check_board_drift(tid, rel, fields.get("Workspace", ""))
                if drift_warn:
                    warnings.append(drift_warn)

                task_dir = self.root / f"{STATE_DIR}/tasks/{tid}"
                if task_dir.is_dir() and not task_dir.is_symlink():
                    extra_items = []
                    for entry in sorted(task_dir.iterdir(), key=lambda p: p.name):
                        name = entry.name
                        if name.startswith(".") or name == "__pycache__":
                            continue
                        if entry.is_dir() and not entry.is_symlink():
                            if name not in ("stages", "assets", "runs", "inbox"):
                                extra_items.append(f"{name}/")
                        elif entry.is_file() and not entry.is_symlink():
                            if name not in ("README.md", "state.md", "history.md", "state.json", "events.jsonl"):
                                extra_items.append(name)
                    if extra_items:
                        warnings.append(
                            f"{tid}: non-standard task-root items ({', '.join(extra_items)}); "
                            f"consider moving durable outputs into {STATE_DIR}/tasks/{tid}/assets/ and updating links"
                        )

            if check_links:
                link_issues.extend(self._check_task_links(tid))

        issues.extend(link_issues)
        return {
            "root": str(self.root),
            "task": task,
            "ok": not issues,
            "checked_tasks": len(task_names),
            "issues": issues,
            "warnings": warnings,
        }

    def _resolve_drift_workspace(self, raw_workspace):
        raw = (raw_workspace or "").strip().strip("`")
        raw = re.sub(r"\s+\([^)]*\)$", "", raw).strip()
        if not raw or raw in ("(current workspace)", "-"):
            return self.root
        cand = Path(raw).expanduser()
        if not cand.is_absolute():
            cand = (self.root / cand).resolve()
        else:
            cand = cand.resolve()
        if cand.is_dir() and (cand / ".git").exists():
            return cand
        return self.root

    def _check_board_drift(self, tid, board_rel, raw_workspace):
        """Advisory check: warn if tracked workspace code changed >2s after state.md mtime."""
        try:
            state_mtime = (self.root / board_rel).stat().st_mtime
        except OSError:
            return None
        ws = self._resolve_drift_workspace(raw_workspace)
        try:
            inside = subprocess.run(
                ["git", "-C", str(ws), "rev-parse", "--is-inside-work-tree"],
                capture_output=True, text=True, timeout=3,
            )
            if inside.returncode != 0 or inside.stdout.strip() != "true":
                return None

            drifted = False
            st = subprocess.run(
                ["git", "-C", str(ws), "status", "--porcelain"],
                capture_output=True, text=True, timeout=3,
            )
            if st.returncode == 0 and st.stdout:
                for line in st.stdout.splitlines():
                    if len(line) < 4:
                        continue
                    rel = line[3:].strip().strip('"')
                    if " -> " in rel:
                        rel = rel.split(" -> ", 1)[1].strip().strip('"')
                    if (
                        not rel
                        or rel in (ROOT_INDEX, LEGACY_ROOT_INDEX)
                        or rel.startswith((f"{STATE_DIR}/", f"{LEGACY_STATE_DIR}/"))
                    ):
                        continue
                    fpath = ws / rel
                    try:
                        if fpath.exists() and fpath.stat().st_mtime > state_mtime + 2.0:
                            drifted = True
                            break
                    except OSError:
                        continue

            if not drifted:
                lg = subprocess.run(
                    ["git", "-C", str(ws), "log", "-1", "--format=%ct"],
                    capture_output=True, text=True, timeout=3,
                )
                if lg.returncode == 0 and lg.stdout.strip().isdigit():
                    if float(lg.stdout.strip()) > state_mtime + 2.0:
                        drifted = True

            if drifted:
                return f"{tid}: workspace code changed after state.md was updated (board drift); consider 'coord.py handoff'"
        except (OSError, subprocess.SubprocessError):
            return None
        return None

    def _check_task_links(self, task):
        problems = []
        task_dir = self.root / f"{STATE_DIR}/tasks/{task}"
        readme_path = task_dir / "README.md"
        removed_paths = set()
        if readme_path.is_file() and not readme_path.is_symlink():
            for line in readme_path.read_text(encoding="utf-8", errors="replace").splitlines():
                if line.lstrip().startswith("|") and "removed" in line.lower():
                    for cell_val in line.split("|"):
                        cleaned = cell_val.strip().strip("` ")
                        if cleaned:
                            removed_paths.add(cleaned)
        doc_files = []
        if readme_path.is_file() and not readme_path.is_symlink():
            doc_files.append(readme_path)
        stages_dir = task_dir / "stages"
        if stages_dir.is_dir() and not stages_dir.is_symlink():
            for p in sorted(stages_dir.glob("*.md")):
                if p.is_file() and not p.is_symlink():
                    doc_files.append(p)
        for doc in doc_files:
            rel_doc = doc.relative_to(self.root).as_posix()
            stripped = _strip_markdown_code(doc.read_text(encoding="utf-8", errors="replace"))
            for match in re.finditer(r"\[[^\]\n]+\]\(([^)\n]+)\)", stripped):
                target = match.group(1).strip()
                if not target or target.startswith(("http://", "https://", "mailto:", "#")) or "<" in target:
                    continue
                target_no_anchor = target.split("#", 1)[0]
                if not target_no_anchor:
                    continue
                if target_no_anchor.startswith("file:///tmp/") or target_no_anchor.startswith("/tmp/"):
                    problems.append(f"{rel_doc}: ephemeral /tmp link '{target}'")
                    continue
                if target_no_anchor.startswith("file://"):
                    resolved = Path(target_no_anchor[len("file://"):])
                elif target_no_anchor.startswith("/"):
                    resolved = Path(target_no_anchor)
                else:
                    cand_rel = (doc.parent / target_no_anchor).resolve()
                    cand_root = (self.root / target_no_anchor).resolve()
                    resolved = cand_rel if cand_rel.exists() else cand_root
                if not resolved.exists():
                    try:
                        repo_rel = resolved.relative_to(self.root).as_posix()
                    except ValueError:
                        repo_rel = target_no_anchor
                    if target_no_anchor in removed_paths or repo_rel in removed_paths:
                        continue
                    problems.append(f"{rel_doc}: broken local link '{target}'")
        return problems

    def install_diff(self, source_root, manifest_rel=None, write_manifest=False):
        """Component-aware 3-way drift audit comparing installed assets, base manifest, and Orbit source.

        Reads orbit/adapters/harnesses.json and skills/manifest.json dynamically, resolves legacy
        Blueberry v0.1.x paths (toolkit/general/..., update-blueberry, blueberry:* markers) cleanly,
        tracks opted-in skills without marking unchosen skills as missing_local, and reports
        uninstalled catalog skills separately under available_skills.
        """
        src = Path(source_root).expanduser().resolve()
        if not src.is_dir():
            raise CoordinationError(f"source directory not found: {source_root}")

        read_manifest_rel = manifest_rel
        write_manifest_rel = manifest_rel or MANIFEST_DEFAULT
        if read_manifest_rel is None:
            if (self.root / MANIFEST_DEFAULT).exists():
                read_manifest_rel = MANIFEST_DEFAULT
            elif (self.root / LEGACY_MANIFEST).exists():
                read_manifest_rel = LEGACY_MANIFEST
            else:
                read_manifest_rel = MANIFEST_DEFAULT

        manifest_path = self.root / read_manifest_rel
        manifest = None
        if manifest_path.exists():
            if manifest_path.is_symlink() or not manifest_path.is_file():
                raise CoordinationError(f"unsafe manifest path: {read_manifest_rel}")
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

        harnesses, skills_catalog = _load_source_catalog(src)
        catalog_by_name = {s["name"]: s for s in skills_catalog}

        # Build canonical + legacy discovery pairs from harnesses.json & skills/manifest.json
        default_pairs = [
            ("AGENTS.md", "orbit/system-prompts/project.md", "orbit:router"),
            (".agents/rules/orbit.md", "orbit/system-prompts/project.md", "yaml_frontmatter"),
            (".agents/rules/blueberry.md", "orbit/system-prompts/project.md", "yaml_frontmatter"),
            (".pi/APPEND_SYSTEM.md", "orbit/system-prompts/project.md", "orbit:router"),
            (".claude/rules/orbit.md", "orbit/system-prompts/project.md", "orbit:router"),
            (".claude/rules/blueberry.md", "orbit/system-prompts/project.md", "orbit:router"),
            (f"{STATE_DIR}/WORKFLOW.md", "orbit/WORKFLOW.md", None),
            (f"{STATE_DIR}/tools/coord.py", "orbit/tools/coord.py", None),
            (f"{STATE_DIR}/tools/README.md", "orbit/tools/README.md", None),
            (f"{LEGACY_STATE_DIR}/WORKFLOW.md", "orbit/WORKFLOW.md", None),
            (f"{LEGACY_STATE_DIR}/tools/coord.py", "orbit/tools/coord.py", None),
            (f"{LEGACY_STATE_DIR}/tools/README.md", "orbit/tools/README.md", None),
        ]
        seen_defaults = {p[0] for p in default_pairs}
        skill_prefixes = []
        for h_cfg in harnesses.values():
            if not isinstance(h_cfg, dict):
                continue
            sdir = h_cfg.get("skills_dir")
            if sdir and sdir not in skill_prefixes:
                skill_prefixes.append(sdir)
            for r_key in ("router_default", "router_fallback"):
                rcfg = h_cfg.get(r_key)
                if isinstance(rcfg, dict) and rcfg.get("path") and rcfg["path"] not in seen_defaults:
                    default_pairs.append((rcfg["path"], "orbit/system-prompts/project.md", rcfg.get("marker_block")))
                    seen_defaults.add(rcfg["path"])
            helper = h_cfg.get("task_helper")
            if isinstance(helper, dict) and helper.get("destination") and helper.get("source"):
                if helper["destination"] not in seen_defaults:
                    default_pairs.append((helper["destination"], helper["source"], None))
                    seen_defaults.add(helper["destination"])
                if helper["destination"].endswith("/SKILL.md") and helper["source"].endswith("/SKILL.md"):
                    oyaml_dst = helper["destination"][: -len("/SKILL.md")] + "/agents/openai.yaml"
                    oyaml_src = helper["source"][: -len("/SKILL.md")] + "/agents/openai.yaml"
                    if oyaml_dst not in seen_defaults:
                        default_pairs.append((oyaml_dst, oyaml_src, None))
                        seen_defaults.add(oyaml_dst)
        if not skill_prefixes:
            skill_prefixes = [".agents/skills", ".claude/skills"]
        for fallback_helper in (
            (".agents/skills/task/SKILL.md", "orbit/adapters/antigravity/skills/task/SKILL.md", None),
            (".agents/skills/task/agents/openai.yaml", "orbit/adapters/antigravity/skills/task/agents/openai.yaml", None),
            (".pi/prompts/task.md", "orbit/adapters/pi/prompts/task.md", None),
            (".claude/skills/task/SKILL.md", "orbit/adapters/antigravity/skills/task/SKILL.md", None),
            (".claude/skills/task/agents/openai.yaml", "orbit/adapters/antigravity/skills/task/agents/openai.yaml", None),
        ):
            if fallback_helper[0] not in seen_defaults:
                default_pairs.append(fallback_helper)
                seen_defaults.add(fallback_helper[0])

        for prefix in skill_prefixes:
            for item in skills_catalog:
                sname = item["name"]
                spath = item.get("path") or f"skills/{sname}/SKILL.md"
                lrel = f"{prefix}/{sname}/SKILL.md"
                if lrel not in seen_defaults:
                    default_pairs.append((lrel, spath, None))
                    seen_defaults.add(lrel)
                oyaml_src = item.get("openai_yaml") or f"skills/{sname}/agents/openai.yaml"
                oyaml_rel = f"{prefix}/{sname}/agents/openai.yaml"
                if oyaml_rel not in seen_defaults:
                    default_pairs.append((oyaml_rel, oyaml_src, None))
                    seen_defaults.add(oyaml_rel)
            for legacy_rel, canonical_src in (
                (f"{prefix}/update-blueberry/SKILL.md", "skills/update-orbit/SKILL.md"),
                (f"{prefix}/update-blueberry/agents/openai.yaml", "skills/update-orbit/agents/openai.yaml"),
            ):
                if legacy_rel not in seen_defaults:
                    default_pairs.append((legacy_rel, canonical_src, None))
                    seen_defaults.add(legacy_rel)

        def _strip_yaml_frontmatter(text):
            if text.startswith("---\n"):
                end_idx = text.find("\n---", 4)
                if end_idx != -1:
                    rest = text[end_idx + 4 :]
                    if rest.startswith("\n"):
                        rest = rest[1:]
                    return rest.strip() + "\n"
            return text.strip() + "\n"

        def _hash_bytes(data):
            return hashlib.sha256(data).hexdigest()

        def _has_preexisting_router_context(text):
            for start_tag, end_tag in ((ROUTER_START, ROUTER_END), (LEGACY_ROUTER_START, LEGACY_ROUTER_END)):
                s_idx = text.find(start_tag)
                e_idx = text.find(end_tag)
                if s_idx != -1 and e_idx != -1 and e_idx > s_idx:
                    outside = (text[:s_idx] + text[e_idx + len(end_tag) :]).strip()
                    return bool(outside)
            return False

        def _compute_shas(local_rel, src_rel, marker):
            norm_src = _normalize_source_path(src_rel)
            norm_marker = _normalize_marker(marker)
            local_path = self.root / local_rel
            up_path = (src / norm_src) if norm_src else None
            up_sha = None
            if up_path is not None and up_path.is_file():
                up_bytes = up_path.read_bytes()
                if norm_marker in ("orbit:router", "yaml_frontmatter"):
                    up_bytes = (up_bytes.decode("utf-8").strip() + "\n").encode("utf-8")
                up_sha = _hash_bytes(up_bytes)
            if not local_path.exists():
                return None, up_sha, norm_src
            raw_local = local_path.read_bytes()
            if norm_marker == "orbit:router":
                decoded = raw_local.decode("utf-8")
                extracted = _extract_router_block(decoded)
                if extracted is not None:
                    local_sha = _hash_bytes(extracted.encode("utf-8"))
                elif local_rel in (".claude/rules/orbit.md", ".claude/rules/blueberry.md"):
                    local_sha = _hash_bytes((_strip_learned_block(decoded).strip() + "\n").encode("utf-8"))
                else:
                    local_sha = _hash_bytes(raw_local)
            elif norm_marker == "yaml_frontmatter":
                decoded = raw_local.decode("utf-8")
                stripped = _strip_yaml_frontmatter(decoded)
                extracted = _extract_router_block(stripped)
                cleaned = extracted if extracted is not None else (_strip_learned_block(stripped).strip() + "\n")
                local_sha = _hash_bytes(cleaned.encode("utf-8"))
            else:
                local_sha = _hash_bytes(raw_local)
            return local_sha, up_sha, norm_src

        coord_lib_src = src / "orbit/tools/coord_lib"
        if not coord_lib_src.is_dir():
            coord_lib_src = src / "toolkit/general/tools/coord_lib"
        coord_lib_mods = []
        if coord_lib_src.is_dir() and not coord_lib_src.is_symlink():
            for mod in sorted(coord_lib_src.glob("*.py")):
                if mod.is_file() and not mod.is_symlink():
                    coord_lib_mods.append(mod.name)

        def _coord_lib_pairs_for(prefix_dir):
            return [
                (f"{prefix_dir}/tools/coord_lib/{mname}", f"orbit/tools/coord_lib/{mname}", None)
                for mname in coord_lib_mods
            ]

        def _skill_name_from_local(local_rel):
            for prefix in skill_prefixes:
                p = f"{prefix}/"
                if local_rel.startswith(p) and local_rel.endswith("/SKILL.md"):
                    sname = local_rel[len(p) : -len("/SKILL.md")]
                    if sname == "update-blueberry":
                        return "update-orbit"
                    if sname in catalog_by_name:
                        return sname
            return None

        manifest_written = False
        if write_manifest:
            rel_parts = Path(write_manifest_rel).parts
            if (
                Path(write_manifest_rel).is_absolute()
                or not rel_parts
                or rel_parts[0] not in (STATE_DIR, LEGACY_STATE_DIR)
                or any(p in (".", "..") for p in rel_parts)
            ):
                raise CoordinationError(f"manifest path for --write-manifest must be a safe relative path under {STATE_DIR}/")
            dest_manifest = self.safe_path(write_manifest_rel, create_parents=True)
            prev_files = manifest.get("files", {}) if (manifest is not None and isinstance(manifest.get("files"), dict)) else {}

            discovered = {}
            all_scan_pairs = (
                *default_pairs,
                *_coord_lib_pairs_for(STATE_DIR),
                *_coord_lib_pairs_for(LEGACY_STATE_DIR),
            )
            for local_rel, src_rel, marker in all_scan_pairs:
                cand = self.root / local_rel
                if not cand.exists() or cand.is_symlink() or not cand.is_file():
                    continue
                if local_rel in ("AGENTS.md", ".pi/APPEND_SYSTEM.md"):
                    raw_txt = cand.read_text(encoding="utf-8", errors="replace")
                    if _extract_router_block(raw_txt) is None and "# Task-local collaboration" not in raw_txt:
                        continue
                discovered[local_rel] = (_normalize_source_path(src_rel), _normalize_marker(marker))
            for local_rel, meta in prev_files.items():
                if local_rel in discovered or not isinstance(meta, dict):
                    continue
                cand = self.root / local_rel
                if cand.exists() and not cand.is_symlink() and cand.is_file():
                    discovered[local_rel] = (
                        _normalize_source_path(meta.get("source")),
                        _normalize_marker(meta.get("marker_block")),
                    )

            new_files = {}
            installed_skills_set = set()
            has_core = False
            for local_rel in sorted(discovered):
                src_rel, marker = discovered[local_rel]
                local_sha, up_sha, norm_src = _compute_shas(local_rel, src_rel, marker)
                base_sha = up_sha if up_sha is not None else local_sha
                prev_meta = prev_files.get(local_rel) if isinstance(prev_files.get(local_rel), dict) else {}
                if "pre_existed" in prev_meta:
                    pre_existed = bool(prev_meta["pre_existed"])
                elif local_rel in ("AGENTS.md", ".pi/APPEND_SYSTEM.md"):
                    pre_existed = _has_preexisting_router_context((self.root / local_rel).read_text(encoding="utf-8", errors="replace"))
                else:
                    pre_existed = False
                entry_meta = {"source": norm_src, "sha256": base_sha, "pre_existed": pre_existed}
                if marker:
                    entry_meta["marker_block"] = marker
                new_files[local_rel] = entry_meta
                if norm_src and norm_src.startswith("orbit/"):
                    has_core = True
                sname = _skill_name_from_local(local_rel)
                if sname:
                    installed_skills_set.add(sname)

            src_rev = None
            if (src / ".git").exists():
                rev_proc = subprocess.run(
                    ["git", "-C", str(src), "rev-parse", "HEAD"],
                    capture_output=True, text=True, timeout=3, check=False,
                )
                if rev_proc.returncode == 0 and rev_proc.stdout.strip():
                    src_rev = rev_proc.stdout.strip()

            manifest = {
                "schema_version": 2,
                "components": ["orbit"] if has_core else [],
                "skills": sorted(installed_skills_set),
                "source_root": str(src),
                "source_revision": src_rev,
                "files": new_files,
            }
            payload = (json.dumps(manifest, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
            fd, tmp_name = tempfile.mkstemp(prefix=".manifest-", dir=dest_manifest.parent)
            try:
                with os.fdopen(fd, "wb") as stream:
                    os.fchmod(stream.fileno(), 0o600)
                    stream.write(payload)
                    stream.flush()
                    os.fsync(stream.fileno())
                os.replace(tmp_name, dest_manifest)
                dir_fd = os.open(dest_manifest.parent, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    os.fsync(dir_fd)
                finally:
                    os.close(dir_fd)
            finally:
                if os.path.exists(tmp_name):
                    os.unlink(tmp_name)
            manifest_written = True

        entries = []
        if manifest is not None and isinstance(manifest.get("files"), dict):
            manifest_files = manifest["files"]
            for local_rel, meta in sorted(manifest_files.items()):
                entries.append((
                    local_rel,
                    _normalize_source_path(meta.get("source")),
                    meta.get("sha256"),
                    _normalize_marker(meta.get("marker_block")),
                ))
            for state_prefix in (STATE_DIR, LEGACY_STATE_DIR):
                if f"{state_prefix}/tools/coord.py" in manifest_files:
                    for local_rel, src_rel, marker in _coord_lib_pairs_for(state_prefix):
                        if local_rel not in manifest_files:
                            entries.append((local_rel, src_rel, None, marker))
            for local_rel, meta in sorted(manifest_files.items()):
                if not local_rel.endswith("/SKILL.md") or not isinstance(meta, dict):
                    continue
                norm_skill_src = _normalize_source_path(meta.get("source"))
                if not norm_skill_src or not norm_skill_src.endswith("/SKILL.md"):
                    continue
                oyaml_local = local_rel[: -len("/SKILL.md")] + "/agents/openai.yaml"
                oyaml_src = norm_skill_src[: -len("/SKILL.md")] + "/agents/openai.yaml"
                if oyaml_local not in manifest_files and (self.root / oyaml_local).is_file():
                    entries.append((oyaml_local, oyaml_src, None, None))
        else:
            for local_rel, src_rel, marker in default_pairs:
                cand = self.root / local_rel
                if not cand.exists():
                    continue
                if local_rel in ("AGENTS.md", ".pi/APPEND_SYSTEM.md") and cand.is_file():
                    raw_txt = cand.read_text(encoding="utf-8", errors="replace")
                    if _extract_router_block(raw_txt) is None and "# Task-local collaboration" not in raw_txt:
                        continue
                entries.append((local_rel, _normalize_source_path(src_rel), None, _normalize_marker(marker)))
            for state_prefix in (STATE_DIR, LEGACY_STATE_DIR):
                if (self.root / f"{state_prefix}/tools/coord.py").exists():
                    for local_rel, src_rel, marker in _coord_lib_pairs_for(state_prefix):
                        entries.append((local_rel, src_rel, None, marker))

        results = []
        local_paths_for_ignore = []
        installed_skills_present = set()
        for local_rel, src_rel, base_sha, marker in entries:
            local_sha, up_sha, norm_src = _compute_shas(local_rel, src_rel, marker)
            if local_sha is None:
                results.append({
                    "path": local_rel,
                    "source": norm_src,
                    "status": "missing_local",
                    "base_sha256": base_sha,
                    "upstream_sha256": up_sha,
                })
                continue
            local_paths_for_ignore.append(local_rel)
            sname = _skill_name_from_local(local_rel)
            if sname:
                installed_skills_present.add(sname)

            if base_sha is None:
                status = "unchanged" if (up_sha is not None and local_sha == up_sha) else "unmanaged_no_base"
            elif up_sha is None:
                status = "missing_upstream"
            elif local_sha == base_sha and up_sha == base_sha:
                status = "unchanged"
            elif local_sha == base_sha and up_sha != base_sha:
                status = "upstream_only"
            elif local_sha != base_sha and up_sha == base_sha:
                status = "local_only"
            elif local_sha == up_sha:
                status = "unchanged"
            else:
                status = "both_modified"

            results.append({
                "path": local_rel,
                "source": norm_src,
                "status": status,
                "base_sha256": base_sha,
                "local_sha256": local_sha,
                "upstream_sha256": up_sha,
            })

        # Uninstalled catalog skills are reported separately as opt-in available_skills (never missing_local).
        available_skills = [
            {
                "name": item["name"],
                "tier": item.get("tier", "optional"),
                "requires": item.get("requires", []),
                "path": item.get("path") or f"skills/{item['name']}/SKILL.md",
            }
            for item in skills_catalog
            if item["name"] not in installed_skills_present
        ]

        unignored = []
        if (self.root / ".git").exists():
            for rel in local_paths_for_ignore:
                if rel == "AGENTS.md":
                    continue
                proc = subprocess.run(
                    ["git", "-C", str(self.root), "check-ignore", "-q", rel],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
                )
                if proc.returncode != 0:
                    unignored.append(rel)

        out = {
            "root": str(self.root),
            "source": str(src),
            "manifest_found": manifest is not None,
            "installed_skills": sorted(installed_skills_present),
            "available_skills": available_skills,
            "files": results,
            "unignored_local_assets": unignored,
        }
        if manifest_written:
            out["manifest_written"] = True
            out["manifest_path"] = write_manifest_rel
        return out
