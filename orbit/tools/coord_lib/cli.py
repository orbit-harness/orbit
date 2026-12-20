"""CLI argument parser and command dispatch for coord.py."""

import argparse
import json
import sys

from .errors import (
    CLI_DESCRIPTION,
    DECISION_KINDS,
    HANDOFF_WARN_LIMIT,
    MAX_BYTES,
    MODES,
    ROLES,
    STATES,
    TERMINAL_STATES,
    CoordinationError,
)
from .formatters import (
    format_check_text,
    format_install_diff_text,
    format_status_text,
    format_task_status_text,
)
from .validation import _read_text_flag, resolve_root


def main(argv=None, store_cls=None):
    if store_cls is None:
        from . import Store
        store_cls = Store

    parser = argparse.ArgumentParser(description=CLI_DESCRIPTION)
    parser.add_argument("--root", default=None, help="canonical coordination root (defaults to Git common repo root)")
    parser.add_argument("--timeout", type=float, default=2, help="lock timeout in seconds (0..30)")
    commands = parser.add_subparsers(dest="command", required=True)
    for command in ("snapshot", "update"):
        p = commands.add_parser(command)
        p.add_argument("target")
        if command == "update":
            p.add_argument("--expected", required=True, help="snapshot revision, or 'missing' for approved creation")
    for command in ("claim", "annotate", "release"):
        p = commands.add_parser(command)
        p.add_argument("--task", required=True)
        p.add_argument("--session", required=True)
        if command == "claim":
            p.add_argument("--resource", action="append", required=True)
            p.add_argument("--job", default="-")
            p.add_argument("--pid", type=int, default=None, help="optional local PID for advisory stale-claim checks")
            p.add_argument("--ttl", type=int, default=None, help="optional advisory TTL in minutes (1..43200)")
            p.add_argument("--maintenance", action="store_true", help="allow approved maintenance claim on a closed task")
        else:
            p.add_argument("--claim", required=True)
            if command == "annotate":
                p.add_argument("--job", default=None)
                p.add_argument("--pid", type=int, default=None, help="optional local PID for advisory stale-claim checks")
                p.add_argument("--ttl", type=int, default=None, help="optional advisory TTL in minutes (1..43200)")
    p_status = commands.add_parser("status")
    p_status.add_argument("--format", choices=("json", "text"), default="json")
    p_status.add_argument("--all", dest="include_closed", action="store_true",
                          help="include closed (done/cancelled) tasks in output")
    p_status.add_argument("--task", default=None, help="scoped single-task status (reads zero sibling boards)")
    p_status.add_argument("--role", choices=ROLES, default=None, help="role perspective for --task pickup guidance")
    p_status.add_argument("--attention", action="store_true",
                          help="filter global status to blocked/review/unassigned/stale/unreadable tasks")
    p_init = commands.add_parser("init-task")
    p_init.add_argument("--task", required=True)
    p_init.add_argument("--goal", required=True)
    p_init.add_argument("--mode", choices=MODES, default="cowork", help="cowork (default) or solo")
    p_init.add_argument("--planner", "--owner", dest="planner", default="(unassigned)", help="planner or solo owner label")
    p_init.add_argument("--workspace", default="(current workspace)")
    p_init.add_argument("--purpose", default=None)
    p_fork = commands.add_parser("fork-task")
    p_fork.add_argument("--from", dest="source", required=True, help="existing source task ID (read-only)")
    p_fork.add_argument("--task", required=True, help="new snake_case task ID")
    p_fork.add_argument("--goal", default=None, help="new goal (defaults to source goal)")
    p_fork.add_argument("--mode", choices=MODES, default=None, help="cowork or solo (defaults to source mode)")
    p_fork.add_argument("--planner", "--owner", dest="planner", default="(unassigned)", help="planner or solo owner label")
    p_fork.add_argument("--workspace", default=None, help="workspace override (defaults to source workspace)")
    p_fork.add_argument("--purpose", default=None)
    p_fork.add_argument("--context", default=None, help="distilled context brief carried from source task")
    p_fork.add_argument("--copy-decisions", action="store_true", help="copy source ## Decisions bullets")
    for command in ("handoff", "decide"):
        p = commands.add_parser(command)
        p.add_argument("--task", required=True)
        p.add_argument("--by", required=True, help="role/session label, e.g. planner/claude-1")
        p.add_argument("--msg", default=None, help="single-line entry summary")
        p.add_argument("--msg-file", default=None, help="read single-line entry summary from file or '-' for stdin")
        p.add_argument("--state", choices=STATES, default=None)
        p.add_argument("--stage", default=None)
        p.add_argument("--next", dest="next_action", default=None)
        p.add_argument("--blocker", default=None, help="set blocker text, or '' to clear")
        p.add_argument("--expected", default=None, help="optional board SHA-256 revision guard")
        p.add_argument("--op-id", default=None, help="optional idempotency token [A-Za-z0-9_.:-]{1,64}")
        p.add_argument("--maintenance", action="store_true", help="allow append-only note on a closed task")
        p.add_argument("--reopen", action="store_true", help="explicitly reopen a closed task with --state")
        if command == "handoff":
            p.add_argument("--planner", default=None, help="update Planner role (requires --expected if replacing)")
            p.add_argument("--owner", default=None, help="update solo Owner (requires --expected if replacing)")
            p.add_argument("--add-executor", default=None, help="add executor label to Executors")
            p.add_argument("--remove-executor", default=None, help="remove executor label from Executors")
            p.add_argument("--reviewer", default=None, help="update Reviewer label")
            p.add_argument("--decision", dest="decisions", action="append", default=None,
                           help="atomically append an approved decision to ## Decisions alongside this handoff (repeatable)")
            p.add_argument("--print-prompt", action="store_true", help="include 1-line pickup prompt")
        else:
            p.add_argument("--kind", dest="decision_kind", choices=DECISION_KINDS, default="decision",
                           help="decision kind: 'decision' (default) or 'correction' (prefixes [correction])")
    p_compact = commands.add_parser("compact-task")
    p_compact.add_argument("--task", required=True)
    p_compact.add_argument("--keep-handoffs", type=int, default=HANDOFF_WARN_LIMIT,
                           help=f"newest handoffs to retain on board (default {HANDOFF_WARN_LIMIT})")
    p_close = commands.add_parser("close-task")
    p_close.add_argument("--task", required=True)
    p_close.add_argument("--by", required=True, help="role/session label recording closure")
    p_close.add_argument("--verdict", default=None, help="acceptance verdict or cancellation summary")
    p_close.add_argument("--verdict-file", default=None, help="read verdict from file or '-' for stdin")
    p_close.add_argument("--outcome", choices=TERMINAL_STATES, default="done")
    p_close.add_argument("--disposition", default=None, help="keep/promote/delete/defer summary")
    p_close.add_argument("--record", default=None, help="durable README path when living in a linked worktree")
    p_migrate = commands.add_parser("migrate-layout")
    mode_grp = p_migrate.add_mutually_exclusive_group()
    mode_grp.add_argument("--dry-run", action="store_true", help="inspect migration actions without writing (default)")
    mode_grp.add_argument("--apply", action="store_true", help="apply paused-writer legacy (.coworkers/) -> v4 (.orbit/) layout migration")
    p_migrate.add_argument("--move-local-tests", action="store_true",
                           help="also move local_tests/<task>/<run> into .orbit/tasks/<task>/runs/<run>")
    p_check = commands.add_parser("check")
    p_check.add_argument("--task", default=None, help="check one task (default: all tasks)")
    p_check.add_argument("--links", action="store_true", help="also lint local Markdown links in README.md and stages/")
    p_check.add_argument("--format", choices=("json", "text"), default="json")
    p_idiff = commands.add_parser("install-diff")
    p_idiff.add_argument("--source", required=True, help="path to Orbit source checkout")
    p_idiff.add_argument("--manifest", default=None, help="optional base install manifest path (defaults to .orbit/install-manifest.json)")
    p_idiff.add_argument("--write-manifest", action="store_true",
                         help="atomically write/refresh install-manifest.json from installed managed files")
    p_idiff.add_argument("--format", choices=("json", "text"), default="json")
    args = parser.parse_args(argv)
    try:
        store = store_cls(resolve_root(args.root), args.timeout)
        if args.command == "snapshot":
            result = store.snapshot(args.target)
        elif args.command == "update":
            content = sys.stdin.buffer.read(MAX_BYTES + 1)
            if len(content) > MAX_BYTES:
                raise CoordinationError("board exceeds 2 MiB limit")
            result = store.update(args.target, args.expected, content.decode("utf-8"))
        elif args.command == "status":
            if args.task is not None:
                result = store.task_status(args.task, role=args.role)
                if args.format == "text":
                    print(format_task_status_text(result))
                    return 0
            else:
                if args.role is not None:
                    raise CoordinationError("--role requires --task")
                result = store.status(include_closed=args.include_closed, attention=args.attention)
                if args.format == "text":
                    print(format_status_text(result))
                    return 0
        elif args.command == "init-task":
            result = store.init_task(args.task, args.goal, args.planner, args.workspace, args.purpose, mode=args.mode)
        elif args.command == "fork-task":
            result = store.fork_task(
                args.source, args.task, goal=args.goal, planner=args.planner,
                workspace=args.workspace, purpose=args.purpose,
                context=args.context, copy_decisions=args.copy_decisions, mode=args.mode,
            )
        elif args.command == "compact-task":
            result = store.compact_task(args.task, keep_handoffs=args.keep_handoffs)
        elif args.command == "close-task":
            verdict_text = _read_text_flag(args.verdict, args.verdict_file, "--verdict")
            result = store.close_task(args.task, args.by, verdict_text, args.outcome, args.disposition, args.record)
        elif args.command == "migrate-layout":
            result = store.migrate_layout(apply=args.apply, move_local_tests=args.move_local_tests)
        elif args.command == "check":
            result = store.check(task=args.task, check_links=args.links)
            if args.format == "text":
                print(format_check_text(result))
            else:
                print(json.dumps(result, ensure_ascii=False))
            return 0 if result["ok"] else 2
        elif args.command == "install-diff":
            result = store.install_diff(args.source, manifest_rel=args.manifest, write_manifest=args.write_manifest)
            if args.format == "text":
                print(format_install_diff_text(result))
                return 0
        elif args.command in ("handoff", "decide"):
            msg_text = _read_text_flag(args.msg, args.msg_file, "--msg")
            result = store.record_entry(
                args.task, "handoff" if args.command == "handoff" else "decision",
                args.by, msg_text, state=args.state, next_action=args.next_action,
                stage=args.stage, blocker=args.blocker,
                print_prompt=getattr(args, "print_prompt", False),
                expected=args.expected, op_id=args.op_id,
                planner=getattr(args, "planner", None), owner=getattr(args, "owner", None),
                add_executor=getattr(args, "add_executor", None),
                remove_executor=getattr(args, "remove_executor", None),
                reviewer=getattr(args, "reviewer", None),
                maintenance=args.maintenance, reopen=args.reopen,
                decisions=getattr(args, "decisions", None),
                decision_kind=getattr(args, "decision_kind", None),
            )
        else:
            if args.command == "annotate" and args.job is None and args.pid is None and args.ttl is None:
                raise CoordinationError("annotate requires at least one of --job, --pid, or --ttl")
            result = store.change_claim(args.command, args.task, args.session,
                                        getattr(args, "resource", ()), getattr(args, "claim", None),
                                        getattr(args, "job", None) or "-",
                                        pid=getattr(args, "pid", None), ttl=getattr(args, "ttl", None),
                                        maintenance=getattr(args, "maintenance", False))
        print(json.dumps(result, ensure_ascii=False))
        return 0
    except (CoordinationError, OSError, ValueError, RuntimeError) as exc:
        code = exc.code if isinstance(exc, CoordinationError) else 2
        err_payload = {"error": str(exc), "exit_code": code}
        if isinstance(exc, CoordinationError) and exc.details:
            err_payload.update(exc.details)
        print(json.dumps(err_payload, ensure_ascii=False), file=sys.stderr)
        return code
