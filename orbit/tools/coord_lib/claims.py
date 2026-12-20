"""Exclusive resource claims parsing, rendering, stale hints, and mutations."""

from datetime import datetime
import os
import re
import uuid

from .errors import (
    END,
    HEADER,
    LEGACY_END,
    LEGACY_START,
    PID_PATTERN,
    SEPARATOR,
    SHARED,
    START,
    TERMINAL_STATES,
    TTL_PATTERN,
    CoordinationError,
)
from .markdown import _parse_task_fields
from .validation import cell, check_session, check_task, overlaps, resource, revision, task_board_rel


def _resolve_claim_markers(text, allow_legacy=False):
    has_cur = text.count(START) == 1 and text.count(END) == 1
    if has_cur:
        return START, END
    if allow_legacy and text.count(LEGACY_START) == 1 and text.count(LEGACY_END) == 1:
        return LEGACY_START, LEGACY_END
    raise CoordinationError("shared board needs exactly one claims block; no automatic migration")


def parse_claims(text, allow_legacy=False):
    start_tag, end_tag = _resolve_claim_markers(text, allow_legacy=allow_legacy)
    start, end = text.index(start_tag) + len(start_tag), text.index(end_tag)
    if end < start:
        raise CoordinationError("reversed claims markers")
    lines = text[start:end].strip().splitlines()
    if lines[:2] != [HEADER, SEPARATOR]:
        raise CoordinationError("invalid claims table header")
    claims, seen, occupied = [], set(), []
    for line in lines[2:]:
        if not line.startswith("|") or not line.endswith("|"):
            raise CoordinationError("invalid claims row")
        fields = [p.strip() for p in line[1:-1].split("|")]
        if len(fields) != 6:
            raise CoordinationError("claims rows need six cells")
        claim_id, task, session, resources, since, job = map(cell, fields)
        if not re.fullmatch(r"[0-9a-f]{32}", claim_id) or claim_id in seen:
            raise CoordinationError("invalid or duplicate claim ID")
        check_task(task)
        check_session(session)
        try:
            datetime.strptime(since, "%Y-%m-%d %H:%M")
        except ValueError as exc:
            raise CoordinationError("invalid claim timestamp") from exc
        items = [resource(item) for item in resources.split(", ")]
        for item in items:
            if any(overlaps(item, previous) for previous in occupied):
                raise CoordinationError("existing claims contain overlapping resources; resolve with owners")
            occupied.append(item)
        seen.add(claim_id)
        claims.append(dict(zip(("claim", "task", "session", "resources", "since", "job"),
                               (claim_id, task, session, items, since, job))))
    return claims


def render_claims(text, claims):
    rows = [HEADER, SEPARATOR]
    for claim in claims:
        rows.append("| " + " | ".join((claim["claim"], claim["task"], claim["session"],
                                       ", ".join(claim["resources"]), claim["since"], claim["job"])) + " |")
    before, remainder = text.split(START)
    _, after = remainder.split(END)
    return before + START + "\n" + "\n".join(rows) + "\n" + END + after


def _format_job(job, pid=None, ttl=None):
    parts = []
    if pid is not None:
        if not isinstance(pid, int) or isinstance(pid, bool) or pid < 1:
            raise CoordinationError("--pid must be a positive integer")
        parts.append(f"pid={pid}")
    if ttl is not None:
        if not isinstance(ttl, int) or isinstance(ttl, bool) or not 1 <= ttl <= 43200:
            raise CoordinationError("--ttl must be an integer between 1 and 43200 minutes")
        parts.append(f"ttl={ttl}m")
    text = (job or "").strip()
    if parts:
        if text and text != "-":
            parts.append(text)
        formatted = "; ".join(parts)
    else:
        formatted = text or "-"
    return cell(formatted)


def _pid_alive_local(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except OSError:
        return True


def _claim_stale_hints(claim, now=None):
    hints = []
    job = claim.get("job", "")
    pid_match = PID_PATTERN.search(job)
    if pid_match:
        pid = int(pid_match.group(1))
        if pid >= 1 and not _pid_alive_local(pid):
            hints.append(f"pid {pid} not running (local host)")
    ttl_match = TTL_PATTERN.search(job)
    if ttl_match:
        ttl_minutes = int(ttl_match.group(1))
        try:
            since_dt = datetime.strptime(claim.get("since", ""), "%Y-%m-%d %H:%M")
            ref_now = now if now is not None else datetime.now()
            age_minutes = int((ref_now - since_dt).total_seconds() // 60)
            if age_minutes > ttl_minutes:
                hints.append(f"age {age_minutes}m > ttl {ttl_minutes}m")
        except ValueError:
            pass
    return hints


class ClaimsMixin:
    def change_claim(self, action, task, session, resources=(), claim_id=None, job="-", pid=None, ttl=None, maintenance=False):
        check_task(task)
        check_session(session)
        formatted_job = _format_job(job, pid=pid, ttl=ttl) if action in ("claim", "annotate") else cell(job)
        items = [resource(item) for item in resources]
        if action == "claim":
            if not items:
                raise CoordinationError("at least one resource is required")
            board = task_board_rel(task)
            with self.lock(board):
                board_raw = self.read(board)
                if board_raw is None:
                    raise CoordinationError("task state board missing; obtain task selection/setup approval first")
                cur_state = _parse_task_fields(board_raw.decode()).get("State", "").strip().lower()
                if cur_state in TERMINAL_STATES and not maintenance:
                    raise CoordinationError(
                        f"cannot acquire ordinary claim on closed task '{task}' ({cur_state}); pass --maintenance only for approved cleanup",
                        3,
                        details={"code": "task_closed_claim", "task": task, "current_state": cur_state},
                    )
                with self.lock(SHARED):
                    return self._mutate_shared_claims(action, task, session, items, claim_id, formatted_job)
        with self.lock(SHARED):
            return self._mutate_shared_claims(action, task, session, items, claim_id, formatted_job)

    def _mutate_shared_claims(self, action, task, session, items, claim_id, formatted_job):
        previous = self.read(SHARED)
        if previous is None:
            raise CoordinationError("shared board missing; request setup, do not infer free resources")
        text = previous.decode()
        claims = parse_claims(text)
        if action == "claim":
            occupied = [item for claim in claims for item in claim["resources"]]
            for item in items:
                if any(overlaps(item, other) for other in occupied):
                    raise CoordinationError(f"conflicting resource: {item}", 3)
                occupied.append(item)
            claim_id = uuid.uuid4().hex
            claims.append({"claim": claim_id, "task": task, "session": session,
                           "resources": items, "since": datetime.now().strftime("%Y-%m-%d %H:%M"),
                           "job": formatted_job})
        else:
            found = next((c for c in claims if c["claim"] == claim_id), None)
            if found is None or found["task"] != task or found["session"] != session:
                raise CoordinationError("claim not found or ownership mismatch", 3)
            if action == "release":
                claims.remove(found)
            elif action == "annotate":
                found["job"] = formatted_job
            else:
                raise CoordinationError("invalid claim operation")
        new_text = render_claims(text, claims)
        parse_claims(new_text)
        self.replace(SHARED, new_text.encode())
        return {"claim": claim_id, "revision": revision(new_text.encode()), "action": action}
