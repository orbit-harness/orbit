"""Task lifecycle and query operations: status, init, fork, handoff/decide, compact, close."""

from datetime import datetime
import os
from pathlib import Path
import re
import stat

from .claims import _claim_stale_hints, parse_claims
from .errors import (
    ACTIVE_STATES,
    DECISION_KINDS,
    ENTRY_PREFIX_RE,
    HANDOFF_WARN_LIMIT,
    MODES,
    NUMBERED_STAGE,
    OP_ID,
    ROLES,
    ROOT_INDEX,
    SHARED,
    STATE_DIR,
    STATUS_SCHEMA_VERSION,
    TASK,
    TASKS_INDEX,
    TERMINAL_STATES,
    CoordinationError,
)
from .markdown import (
    _append_archive_row,
    _append_index_row,
    _append_section_line,
    _extract_section_bullets,
    _parse_task_fields,
    _remove_index_row,
    _section_bounds,
    _section_has_table_task,
    _update_executors_value,
    _update_section_field,
)
from .templates import (
    _board_warnings,
    _render_task_board,
    _render_task_record,
    _render_tasks_index,
)
from .validation import (
    _sanitize_line,
    cell,
    check_task,
    entry_text,
    revision,
    task_board_rel,
    task_history_rel,
    task_record_rel,
)


STAGE_PREFIX_RE = re.compile(r"^(?:stage[_-]?)?(\d+)(?:[_-](.*))?$")


def _parse_stage_key(name):
    clean = name.strip().lower()
    if clean.endswith(".md"):
        clean = clean[:-3]
    m = STAGE_PREFIX_RE.fullmatch(clean)
    if not m:
        return None
    num = int(m.group(1))
    slug = (m.group(2) or "").replace("-", "_").strip("_")
    return num, slug


def _resolve_stage_file(root, task, stage_val):
    """Resolve Stage field value to a stage file under .orbit/tasks/<task>/stages/.

    Supports exact stems (`02_foo`), paths (`stages/02_foo.md`), and common
    `stage_N_slug` / `stage_N` variants matching `0N_slug.md`.
    Returns `(stage_rel, stage_path, stage_exists)` or `(None, None, None)`.
    """
    raw = (stage_val or "").strip("` ").strip()
    if not raw or raw.lower() == "single_stage":
        return None, None, None
    norm = raw.replace("\\", "/")
    if "/" in norm:
        norm = norm.rsplit("/", 1)[-1]
    if not (NUMBERED_STAGE.fullmatch(norm) or re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,63}", norm)):
        return None, None, None
    fname = norm if norm.endswith(".md") else f"{norm}.md"
    direct_rel = f"{STATE_DIR}/tasks/{task}/stages/{fname}"
    direct_path = root / direct_rel
    if direct_path.exists() and not direct_path.is_symlink() and direct_path.is_file():
        return direct_rel, str(direct_path), True

    target_key = _parse_stage_key(norm)
    stages_dir = root / f"{STATE_DIR}/tasks/{task}/stages"
    if target_key is not None and stages_dir.is_dir() and not stages_dir.is_symlink():
        t_num, t_slug = target_key
        matches = []
        for entry in sorted(stages_dir.iterdir(), key=lambda p: p.name):
            if entry.name.startswith(".") or not entry.name.endswith(".md") or entry.is_symlink() or not entry.is_file():
                continue
            cand_key = _parse_stage_key(entry.name)
            if cand_key is None:
                continue
            c_num, c_slug = cand_key
            if c_num == t_num and (t_slug == "" or t_slug == c_slug):
                matches.append(entry)
        if len(matches) == 1:
            rel = f"{STATE_DIR}/tasks/{task}/stages/{matches[0].name}"
            return rel, str(matches[0]), True
    return direct_rel, str(direct_path), False


class TasksMixin:
    def status(self, include_closed=False, attention=False):
        """Read-only cross-task and claims summary; reads only tasks/*/state.md and shared/README.md."""
        shared = self.read(SHARED)
        claims = []
        if shared is not None:
            now = datetime.now()
            for item in parse_claims(shared.decode()):
                hints = _claim_stale_hints(item, now=now)
                enriched = dict(item)
                if hints:
                    enriched["stale_hints"] = hints
                claims.append(enriched)
        stale_by_task = {}
        for c in claims:
            if c.get("stale_hints"):
                stale_by_task.setdefault(c["task"], []).extend(c["stale_hints"])
        tasks = []
        unreadable_tasks = []
        closed_tasks = 0
        tasks_dir = self.root / f"{STATE_DIR}/tasks"
        if tasks_dir.exists() and not tasks_dir.is_symlink() and tasks_dir.is_dir():
            for entry in sorted(tasks_dir.iterdir()):
                if entry.is_symlink() or not entry.is_dir():
                    continue
                if not TASK.fullmatch(entry.name) or len(entry.name) > 64:
                    continue
                rel = task_board_rel(entry.name)
                try:
                    raw = self.read(rel)
                except (CoordinationError, UnicodeDecodeError, OSError) as exc:
                    unreadable_tasks.append({
                        "task": entry.name,
                        "state": "unreadable",
                        "error": _sanitize_line(str(exc)),
                    })
                    continue
                if raw is None:
                    record_path = entry / "README.md"
                    if record_path.is_file() and not record_path.is_symlink():
                        closed_tasks += 1
                        if include_closed and not attention:
                            tasks.append({
                                "task": entry.name,
                                "mode": "archived",
                                "state": "archived",
                                "stage": "",
                                "workspace": "(current workspace)",
                                "board_revision": "",
                                "next": "archived (README.md only)",
                                "owner": "",
                                "planner": "",
                                "executors": "",
                                "blocked": "",
                                "archived_only": True,
                            })
                    continue
                text = raw.decode()
                fields = _parse_task_fields(text)
                state_val = fields.get("State", "")
                state_low = state_val.strip().lower()
                is_closed = state_low in TERMINAL_STATES
                if is_closed:
                    closed_tasks += 1
                    if not include_closed:
                        continue
                mode_raw = fields.get("Mode", "cowork").strip("` ").lower()
                mode = mode_raw if mode_raw in MODES else "cowork"
                row = {
                    "task": entry.name,
                    "mode": mode,
                    "state": state_val,
                    "stage": fields.get("Stage", ""),
                    "workspace": fields.get("Workspace", ""),
                    "board_revision": revision(raw),
                    "next": fields.get("Next", ""),
                    "owner": fields.get("Owner", ""),
                    "planner": fields.get("Planner", ""),
                    "executors": fields.get("Executors", ""),
                    "blocked": fields.get("Blocked by / Unblock", ""),
                    "handoff_count": len(_extract_section_bullets(text, "## Handoffs")),
                    "decision_count": len(_extract_section_bullets(text, "## Decisions")),
                }
                if attention:
                    reasons = []
                    if state_low in ("blocked", "review"):
                        reasons.append(state_low)
                    holder = (row["owner"] if mode == "solo" else row["planner"]).strip()
                    if not holder or holder.lower() == "(unassigned)":
                        reasons.append("unassigned owner")
                    if entry.name in stale_by_task:
                        reasons.append("stale claim")
                    if not reasons:
                        continue
                    row["attention_reasons"] = reasons
                tasks.append(row)
        out = {
            "schema_version": STATUS_SCHEMA_VERSION,
            "root": str(self.root),
            "tasks": tasks,
            "closed_tasks": closed_tasks,
            "include_closed": bool(include_closed),
            "attention": bool(attention),
            "claims": claims,
        }
        if unreadable_tasks:
            out["unreadable_tasks"] = unreadable_tasks
        return out

    def task_status(self, task, role=None):
        """Read-only scoped summary for a single task; reads zero sibling task boards."""
        check_task(task)
        if role is not None and role not in ROLES:
            raise CoordinationError(f"role must be one of: {', '.join(ROLES)}")
        board = task_board_rel(task)
        raw = self.read(board)
        if raw is None:
            raise CoordinationError(f"task state board missing: {task}")
        text = raw.decode()
        fields = _parse_task_fields(text)
        mode_raw = fields.get("Mode", "cowork").strip("` ").lower()
        mode = mode_raw if mode_raw in MODES else "cowork"
        state_val = fields.get("State", "")
        state_low = state_val.strip().lower()
        stage_val = fields.get("Stage", "").strip("` ")
        stage_rel, stage_path, stage_exists = _resolve_stage_file(self.root, task, stage_val)

        shared_status = "ok"
        task_claims = []
        other_claims_count = 0
        try:
            shared = self.read(SHARED)
            if shared is None:
                shared_status = "missing"
            else:
                now = datetime.now()
                for item in parse_claims(shared.decode()):
                    if item["task"] == task:
                        hints = _claim_stale_hints(item, now=now)
                        enriched = dict(item)
                        if hints:
                            enriched["stale_hints"] = hints
                        task_claims.append(enriched)
                    else:
                        other_claims_count += 1
        except (CoordinationError, UnicodeDecodeError, OSError):
            shared_status = "unreadable"

        readiness_warnings = []
        if state_low == "ready" and "(plan/command, expected result, negative cases" in text:
            readiness_warnings.append("plan incomplete: acceptance check still contains template placeholder")
        if stage_rel is not None and not stage_exists:
            readiness_warnings.append(f"missing active stage plan: {stage_rel}")
        if shared_status == "missing":
            readiness_warnings.append(f"shared registry missing: {SHARED} (do not infer free resources)")
        elif shared_status == "unreadable":
            readiness_warnings.append(f"shared registry unreadable/malformed: {SHARED}")

        next_val = fields.get("Next", "")
        planner_val = fields.get("Planner", "")
        owner_val = fields.get("Owner", "")
        role_guidance = []
        if role == "executor":
            next_low = next_val.strip().lower()
            if next_low.startswith(("planner/", "reviewer/", "user ")):
                role_guidance.append(
                    "You are not the Next owner; report evidence via note-only handoff without advancing State/Next."
                )
        elif role == "planner":
            if mode == "solo":
                role_guidance.append("Task mode is solo, not cowork; confirm before taking Planner role.")
            elif planner_val and planner_val.strip().lower() not in ("(unassigned)", "(optional)"):
                role_guidance.append(
                    f"Verify whether your session owns Planner ({_sanitize_line(planner_val)}); confirm takeover before updating board ownership."
                )
        elif role == "solo":
            if mode != "solo":
                role_guidance.append("Task mode is cowork, not solo; confirm before taking solo ownership.")
            elif owner_val and owner_val.strip().lower() not in ("(unassigned)", "(optional)"):
                role_guidance.append(
                    f"Verify whether your session owns Owner ({_sanitize_line(owner_val)}); confirm takeover before updating board ownership."
                )

        return {
            "schema_version": STATUS_SCHEMA_VERSION,
            "root": str(self.root),
            "task": task,
            "mode": mode,
            "state": state_val,
            "stage": stage_val,
            "workspace": fields.get("Workspace", ""),
            "board_revision": revision(raw),
            "board_path": str(self.root / board),
            "stage_path": stage_path,
            "stage_exists": stage_exists,
            "record_path": str(self.root / task_record_rel(task)),
            "planner": planner_val,
            "owner": owner_val,
            "executors": fields.get("Executors", ""),
            "reviewer": fields.get("Reviewer", ""),
            "next": next_val,
            "blocked": fields.get("Blocked by / Unblock", ""),
            "handoff_count": len(_extract_section_bullets(text, "## Handoffs")),
            "decision_count": len(_extract_section_bullets(text, "## Decisions")),
            "shared_status": shared_status,
            "claims": task_claims,
            "other_claims_count": other_claims_count,
            "readiness_warnings": readiness_warnings,
            "role": role,
            "role_guidance": role_guidance,
        }

    def _ensure_task_dirs(self, task):
        for sub in ("stages", "runs"):
            rel = f"{STATE_DIR}/tasks/{task}/{sub}"
            path = self.root
            for part in Path(rel).parts:
                path = path / part
                if path.is_symlink():
                    raise CoordinationError("symlink destinations and parents are not supported")
                if not path.exists():
                    path.mkdir(mode=0o700, exist_ok=True)
                info = path.lstat()
                if info.st_dev != self.device:
                    raise CoordinationError("coordination paths cannot cross mounts")
                if not stat.S_ISDIR(info.st_mode):
                    raise CoordinationError("non-directory parent")

    def init_task(self, task, goal, planner="(unassigned)", workspace="(current workspace)", purpose=None, mode="cowork"):
        """Create task state.md, durable README.md (if absent), stages/, runs/, tasks/README.md, and ORBIT.md row."""
        check_task(task)
        if mode not in MODES:
            raise CoordinationError(f"mode must be one of: {', '.join(MODES)}")
        cell(goal)
        cell(planner)
        cell(workspace)
        summary = cell(purpose if purpose is not None else goal)
        if self.read(ROOT_INDEX) is None:
            raise CoordinationError(f"{ROOT_INDEX} missing; run approved setup first")
        self._ensure_tasks_index()
        board = task_board_rel(task)
        result = self.update(board, "missing", _render_task_board(task, goal, planner, workspace, mode=mode))
        self._ensure_task_dirs(task)
        record_rel = task_record_rel(task)
        record_path = self.safe_path(record_rel, create_parents=True)
        record_created = False
        if not record_path.exists():
            fd = os.open(record_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o644)
            with os.fdopen(fd, "wb") as stream:
                stream.write(_render_task_record(task, goal).encode("utf-8"))
                stream.flush()
                os.fsync(stream.fileno())
            record_created = True
        today = datetime.now().strftime("%Y-%m-%d")
        row = f"| {today} | {task} | {summary} | `{board}` |"
        with self.lock(ROOT_INDEX):
            raw = self.read(ROOT_INDEX)
            if raw is None:
                raise CoordinationError(f"{ROOT_INDEX} missing; run approved setup first")
            text = raw.decode()
            if not _section_has_table_task(text, "## Active task index", task):
                updated = _append_index_row(text, row)
                self.replace(ROOT_INDEX, updated.encode("utf-8"))
        return {"task": task, "mode": mode, "board": board, "record": record_rel,
                "record_created": record_created, "revision": result["revision"]}

    def fork_task(self, source, task, goal=None, planner="(unassigned)", workspace=None,
                  purpose=None, context=None, copy_decisions=False, mode=None):
        """Fork reusable baseline context from source into a new task; origin stays untouched."""
        check_task(source)
        check_task(task)
        if source == task:
            raise CoordinationError("fork target task must differ from source task")
        if self.read(ROOT_INDEX) is None:
            raise CoordinationError(f"{ROOT_INDEX} missing; run approved setup first")
        source_raw = self.read(task_board_rel(source))
        if source_raw is None:
            raise CoordinationError(f"source task state board missing: {source}")
        source_text = source_raw.decode()
        fields = _parse_task_fields(source_text)
        source_mode = fields.get("Mode", "cowork").strip("` ").lower()
        resolved_mode = mode if mode is not None else (source_mode if source_mode in MODES else "cowork")
        if resolved_mode not in MODES:
            raise CoordinationError(f"mode must be one of: {', '.join(MODES)}")
        resolved_goal = goal if goal is not None else (fields.get("Goal") or f"Fork of {source}")
        resolved_workspace = workspace if workspace is not None else (fields.get("Workspace") or "(current workspace)")
        cell(resolved_goal)
        cell(planner)
        cell(resolved_workspace)
        summary = cell(purpose if purpose is not None else resolved_goal)
        if context is not None:
            cell(context)
        copied = _extract_section_bullets(source_text, "## Decisions") if copy_decisions else []
        self._ensure_tasks_index()
        board = task_board_rel(task)
        rendered = _render_task_board(
            task, resolved_goal, planner, resolved_workspace, mode=resolved_mode,
            forked_from=source, context=context, copied_decisions=copied,
        )
        result = self.update(board, "missing", rendered)
        self._ensure_task_dirs(task)
        record_rel = task_record_rel(task)
        record_path = self.safe_path(record_rel, create_parents=True)
        record_created = False
        if not record_path.exists():
            fd = os.open(record_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o644)
            with os.fdopen(fd, "wb") as stream:
                stream.write(_render_task_record(task, resolved_goal, forked_from=source, context=context).encode("utf-8"))
                stream.flush()
                os.fsync(stream.fileno())
            record_created = True
        today = datetime.now().strftime("%Y-%m-%d")
        row = f"| {today} | {task} | {summary} | `{board}` |"
        with self.lock(ROOT_INDEX):
            raw = self.read(ROOT_INDEX)
            if raw is None:
                raise CoordinationError(f"{ROOT_INDEX} missing; run approved setup first")
            text = raw.decode()
            if not _section_has_table_task(text, "## Active task index", task):
                updated = _append_index_row(text, row)
                self.replace(ROOT_INDEX, updated.encode("utf-8"))
        return {"source": source, "task": task, "mode": resolved_mode, "board": board,
                "record": record_rel, "record_created": record_created,
                "decisions_copied": len(copied), "revision": result["revision"]}

    def record_entry(self, task, kind, actor, message, state=None, next_action=None,
                     stage=None, blocker=None, print_prompt=False, expected=None,
                     op_id=None, planner=None, owner=None, add_executor=None,
                     remove_executor=None, reviewer=None, maintenance=False, reopen=False,
                     decisions=None, decision_kind=None):
        """Atomically append a timestamped handoff or decision and optionally update state fields."""
        check_task(task)
        cell(actor)
        entry_text(message, label="--msg")
        if kind not in ("handoff", "decision"):
            raise CoordinationError("kind must be handoff or decision")
        if decision_kind is not None:
            if kind != "decision":
                raise CoordinationError("--kind is only supported with decide")
            if decision_kind not in DECISION_KINDS:
                raise CoordinationError(f"--kind must be one of: {', '.join(DECISION_KINDS)}")
            if decision_kind == "correction" and not message.lstrip().lower().startswith("[correction]"):
                message = f"[correction] {message}"
                entry_text(message, label="--msg")
        extra_decisions = []
        if decisions:
            if kind != "handoff":
                raise CoordinationError("--decision is only supported with handoff")
            for dec in decisions:
                entry_text(dec, label="--decision")
                extra_decisions.append(dec)
        if state is not None:
            if state in TERMINAL_STATES:
                raise CoordinationError(
                    f"cannot set terminal state '{state}' via {kind}; use 'coord.py close-task --task {task} --by {actor} --outcome {state} --verdict ...'",
                    2,
                    details={"code": "use_close_task", "state": state},
                )
            if state not in ACTIVE_STATES:
                raise CoordinationError(f"state must be one of: {', '.join(ACTIVE_STATES)}")
        if next_action is not None:
            cell(next_action)
        if stage is not None:
            cell(stage)
        if blocker is not None and blocker != "":
            cell(blocker)
        if op_id is not None and not OP_ID.fullmatch(op_id):
            raise CoordinationError("--op-id must be 1..64 characters matching [A-Za-z0-9_.:-]")
        for role_val in (planner, owner, add_executor, remove_executor, reviewer):
            if role_val is not None:
                cell(role_val)
        if maintenance and reopen:
            raise CoordinationError("--maintenance and --reopen are mutually exclusive")
        has_state_mutation = any(
            v is not None for v in (state, next_action, stage, blocker, planner, owner, add_executor, remove_executor, reviewer)
        )
        if maintenance and has_state_mutation:
            raise CoordinationError(
                "--maintenance allows append-only notes without changing state, stage, next, blocker, or roles"
            )
        board = task_board_rel(task)
        heading = "## Handoffs" if kind == "handoff" else "## Decisions"
        op_suffix = f" [op:{op_id}]" if op_id else ""
        now_stamp = datetime.now().strftime("%Y-%m-%d %H:%M")
        entry = f"- {now_stamp} {actor} — {message}{op_suffix}"
        decision_entries = [f"- {now_stamp} {actor} — {dec}{op_suffix}" for dec in extra_decisions]
        prev_stage = None
        prev_board_mtime = None
        reopened_goal = None
        with self.lock(board):
            previous = self.read(board)
            if previous is None:
                raise CoordinationError("task state board missing; create task first")
            board_path = self.safe_path(board)
            prev_board_mtime = board_path.stat().st_mtime
            text = previous.decode()
            cur_fields = _parse_task_fields(text)
            cur_state = cur_fields.get("State", "").strip().lower()
            prev_stage = cur_fields.get("Stage", "").strip("` ")

            if op_id is not None:
                for existing_bullet in _extract_section_bullets(text, heading):
                    if existing_bullet.endswith(op_suffix):
                        m = ENTRY_PREFIX_RE.match(existing_bullet[: -len(op_suffix)])
                        if m and m.group(1).strip() == actor and m.group(2) == message:
                            return {
                                "task": task, "kind": kind, "entry": existing_bullet,
                                "revision": revision(previous),
                                "state": cur_fields.get("State", ""), "next": cur_fields.get("Next", ""),
                                "idempotent_replay": True,
                            }
                        raise CoordinationError(
                            f"conflicting payload for existing --op-id '{op_id}'",
                            3,
                            details={"code": "op_id_conflict", "op_id": op_id},
                        )

            if expected is not None and revision(previous) != expected:
                handoffs = _extract_section_bullets(text, "## Handoffs")
                raise CoordinationError(
                    "stale board revision; re-read state.md before changing workflow state",
                    3,
                    details={
                        "code": "stale_board_revision",
                        "expected_revision": expected,
                        "current_revision": revision(previous),
                        "current_state": cur_fields.get("State", ""),
                        "current_stage": cur_fields.get("Stage", ""),
                        "current_next": cur_fields.get("Next", ""),
                        "last_handoff": handoffs[-1] if handoffs else "",
                        "hint": (
                            "Re-read state.md before transitioning state/stage/next; do not blindly replay. "
                            "To record evidence without advancing state, append a note-only handoff without "
                            "--state/--stage/--next/--blocker or role flags."
                        ),
                    },
                )

            if cur_state in TERMINAL_STATES:
                if maintenance:
                    pass
                elif reopen and state in ACTIVE_STATES:
                    reopened_goal = cur_fields.get("Goal") or task
                else:
                    raise CoordinationError(
                        f"task '{task}' is closed ({cur_state}); pass --maintenance for an append-only cleanup note "
                        "or --reopen with --state to reactivate",
                        3,
                        details={"code": "task_closed", "current_state": cur_state},
                    )

            mode_raw = cur_fields.get("Mode", "cowork").strip("` ").lower()
            mode = mode_raw if mode_raw in MODES else "cowork"
            new_owner_val = owner if mode == "solo" else (planner if planner is not None else owner)
            if new_owner_val is not None:
                owner_label = "Owner" if mode == "solo" else "Planner"
                existing_holder = cur_fields.get(owner_label, "").strip()
                if (
                    existing_holder
                    and existing_holder.lower() not in ("(unassigned)", "(optional)")
                    and existing_holder != new_owner_val
                    and expected is None
                ):
                    raise CoordinationError(
                        f"replacing existing {owner_label} '{existing_holder}' requires --expected <board_revision>",
                        2,
                        details={
                            "code": "expected_revision_required",
                            "current_revision": revision(previous),
                            "current_owner": existing_holder,
                        },
                    )

            lines = text.splitlines()
            if has_state_mutation:
                cs_start, cs_end = _section_bounds(lines, "## Current state")
                if state is not None:
                    cs_end = _update_section_field(lines, cs_start, cs_end, "State", state)
                if stage is not None:
                    cs_end = _update_section_field(lines, cs_start, cs_end, "Stage", stage)
                if new_owner_val is not None:
                    owner_label = "Owner" if mode == "solo" else "Planner"
                    cs_end = _update_section_field(lines, cs_start, cs_end, owner_label, new_owner_val)
                if add_executor is not None or remove_executor is not None:
                    updated_exec = _update_executors_value(
                        cur_fields.get("Executors", ""), add_exec=add_executor, remove_exec=remove_executor
                    )
                    cs_end = _update_section_field(lines, cs_start, cs_end, "Executors", updated_exec)
                if reviewer is not None:
                    cs_end = _update_section_field(lines, cs_start, cs_end, "Reviewer", reviewer)
                if next_action is not None:
                    cs_end = _update_section_field(lines, cs_start, cs_end, "Next", next_action)
                if blocker is not None:
                    _update_section_field(lines, cs_start, cs_end, "Blocked by / Unblock", blocker)
            for dec_entry in decision_entries:
                _append_section_line(lines, "## Decisions", dec_entry)
            _append_section_line(lines, heading, entry)
            new_text = "\n".join(lines) + "\n"
            encoded = new_text.encode("utf-8")
            self.replace(board, encoded)
            fields = _parse_task_fields(new_text)

        if reopened_goal is not None:
            today = datetime.now().strftime("%Y-%m-%d")
            summary = cell(reopened_goal[:512])
            row = f"| {today} | {task} | {summary} | `{board}` |"
            with self.lock(ROOT_INDEX):
                cw_raw = self.read(ROOT_INDEX)
                if cw_raw is not None:
                    cw_text = cw_raw.decode()
                    if not _section_has_table_task(cw_text, "## Active task index", task):
                        self.replace(ROOT_INDEX, _append_index_row(cw_text, row).encode("utf-8"))

        rev_hex = revision(encoded)
        out = {"task": task, "kind": kind, "entry": entry, "revision": rev_hex,
               "state": fields.get("State", ""), "next": fields.get("Next", "")}
        if decision_entries:
            out["decision_entries"] = decision_entries
        warnings = _board_warnings(
            task, new_text, len(encoded), root=self.root, kind=kind,
            prev_stage=prev_stage, new_stage=stage, prev_board_mtime=prev_board_mtime,
        )
        if warnings:
            out["warnings"] = warnings
        if print_prompt:
            nxt = fields.get("Next", "continue task")
            cur_stage = fields.get("Stage", "").strip("` ")
            stage_part = ""
            resolved_rel, _, resolved_exists = _resolve_stage_file(self.root, task, cur_stage)
            if resolved_rel and (resolved_exists or NUMBERED_STAGE.fullmatch(cur_stage)):
                stage_part = f" and {resolved_rel}"
            out["pickup_prompt"] = (
                f"Work on task {task}: read {ROOT_INDEX} and {board}{stage_part} (rev={rev_hex[:12]}), "
                f"then pick up Next ({nxt})."
            )
        return out

    def compact_task(self, task, keep_handoffs=HANDOFF_WARN_LIMIT):
        """Losslessly archive oldest excess ## Handoffs into .orbit/tasks/<task>/history.md."""
        check_task(task)
        if not isinstance(keep_handoffs, int) or isinstance(keep_handoffs, bool) or not 1 <= keep_handoffs <= 200:
            raise CoordinationError("--keep-handoffs must be an integer between 1 and 200")
        board = task_board_rel(task)
        history_rel = task_history_rel(task)
        with self.lock(board):
            previous = self.read(board)
            if previous is None:
                raise CoordinationError("task state board missing")
            lines = previous.decode().splitlines()
            start, end = _section_bounds(lines, "## Handoffs")
            bullet_indices = [i for i in range(start + 1, end) if lines[i].startswith("- ")]
            if len(bullet_indices) <= keep_handoffs:
                return {
                    "task": task, "archived": 0, "remaining_handoffs": len(bullet_indices),
                    "history": history_rel, "changed": False, "revision": revision(previous),
                }
            archive_indices = bullet_indices[:-keep_handoffs]
            archived_lines = [lines[i] for i in archive_indices]
            history_path = self.safe_path(history_rel, create_parents=True)
            is_new = (not history_path.exists()) or history_path.stat().st_size == 0
            fd = os.open(history_path, os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o644)
            with os.fdopen(fd, "wb") as stream:
                prefix = f"# Task history archive: {task}\n\n" if is_new else "\n"
                chunk = (
                    f"{prefix}## Archived handoffs ({datetime.now().strftime('%Y-%m-%d %H:%M')})\n\n"
                    + "\n".join(archived_lines) + "\n"
                )
                stream.write(chunk.encode("utf-8"))
                stream.flush()
                os.fsync(stream.fileno())
            remove_set = set(archive_indices)
            kept_lines = [line for idx, line in enumerate(lines) if idx not in remove_set]
            encoded = ("\n".join(kept_lines) + "\n").encode("utf-8")
            self.replace(board, encoded)
        return {
            "task": task, "archived": len(archived_lines), "remaining_handoffs": keep_handoffs,
            "history": history_rel, "changed": True, "revision": revision(encoded),
        }

    def close_task(self, task, actor, verdict, outcome="done", disposition=None, record=None):
        """Close a task atomically after verifying no active claims and durable README exists."""
        check_task(task)
        cell(actor)
        cell(verdict)
        if outcome not in TERMINAL_STATES:
            raise CoordinationError("outcome must be done or cancelled")
        if disposition is not None:
            cell(disposition)
        record_rel = task_record_rel(task)
        if record is None:
            record_path = self.safe_path(record_rel)
            if not record_path.is_file():
                raise CoordinationError(
                    f"durable task record {record_rel} missing; pass --record <worktree-path> or record outcome first"
                )
        else:
            record_path = Path(record).expanduser().absolute()
            if record_path.is_symlink() or not record_path.is_file() or not record_path.as_posix().endswith(f"/{record_rel}"):
                raise CoordinationError(f"--record must point to an existing regular {record_rel} file")
        board = task_board_rel(task)
        entry = f"- {datetime.now().strftime('%Y-%m-%d %H:%M')} {actor} — closed ({outcome}): {verdict}"
        lineage = "-"
        already_closed = False
        # Canonical nested lock order: board -> SHARED (matches change_claim).
        with self.lock(board):
            previous = self.read(board)
            if previous is None:
                raise CoordinationError("task state board missing")
            prev_text = previous.decode()
            fields_before = _parse_task_fields(prev_text)
            if fields_before.get("Forked from"):
                lineage = cell(f"fork of {fields_before['Forked from']}")
            prev_state = fields_before.get("State", "").strip().lower()
            with self.lock(SHARED):
                shared = self.read(SHARED)
                if shared is not None:
                    active = [c for c in parse_claims(shared.decode()) if c["task"] == task]
                    if active:
                        raise CoordinationError(
                            f"task {task} still holds {len(active)} active claim(s); stop jobs and release first", 3
                        )
                if prev_state in TERMINAL_STATES:
                    matching_entry = next(
                        (b for b in _extract_section_bullets(prev_text, "## Handoffs")
                         if f"closed ({outcome}): {verdict}" in b),
                        None,
                    )
                    if prev_state == outcome and matching_entry is not None:
                        encoded = previous
                        entry = matching_entry
                        already_closed = True
                    else:
                        raise CoordinationError(
                            f"task '{task}' is already closed ({prev_state})",
                            3,
                            details={"code": "already_closed", "current_state": prev_state},
                        )
                else:
                    lines = prev_text.splitlines()
                    cs_start, cs_end = _section_bounds(lines, "## Current state")
                    cs_end = _update_section_field(lines, cs_start, cs_end, "State", outcome)
                    cs_end = _update_section_field(lines, cs_start, cs_end, "Next", f"closed ({outcome})")
                    _update_section_field(lines, cs_start, cs_end, "Blocked by / Unblock", "")
                    if any(line.strip() == "## Closure" for line in lines):
                        cl_start, cl_end = _section_bounds(lines, "## Closure")
                        cl_end = _update_section_field(lines, cl_start, cl_end, "Acceptance / exceptions", verdict)
                        if disposition is not None:
                            cl_end = _update_section_field(
                                lines, cl_start, cl_end, "Task README & cleanup disposition", disposition
                            )
                        _update_section_field(
                            lines, cl_start, cl_end, "Owned jobs stopped & claims released", "verified none active"
                        )
                    _append_section_line(lines, "## Handoffs", entry)
                    encoded = ("\n".join(lines) + "\n").encode("utf-8")
                    self.replace(board, encoded)
        index_removed = False
        with self.lock(ROOT_INDEX):
            raw = self.read(ROOT_INDEX)
            if raw is not None:
                updated, index_removed = _remove_index_row(raw.decode(), task)
                if index_removed:
                    self.replace(ROOT_INDEX, updated.encode("utf-8"))
        archived = False
        today = datetime.now().strftime("%Y-%m-%d")
        archive_row = f"| {today} | {task} | {outcome} | {lineage} | {verdict} | `{record_rel}` |"
        with self.lock(TASKS_INDEX):
            idx_raw = self.read(TASKS_INDEX)
            idx_text = _render_tasks_index() if idx_raw is None else idx_raw.decode()
            if not _section_has_table_task(idx_text, "## Closed task archive", task) and "## Closed task archive" in idx_text:
                self.replace(TASKS_INDEX, _append_archive_row(idx_text, archive_row).encode("utf-8"))
                archived = True
            elif idx_raw is None:
                self.replace(TASKS_INDEX, idx_text.encode("utf-8"))
        out = {"task": task, "outcome": outcome, "revision": revision(encoded),
               "index_removed": index_removed, "archived": archived, "entry": entry}
        if already_closed:
            out["idempotent_retry"] = True
        return out
