#!/usr/bin/env python3
"""Orbit commit message and PR title hygiene validator (stdlib only, Python 3.10+).

Modes:
  python3 scripts/check_commit_msg.py <commit_msg_file>
  python3 scripts/check_commit_msg.py --pr-title "<title>"
  python3 scripts/check_commit_msg.py --git-range <base>..<head>
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys

CC_TYPES = "feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert"
CC_RE = re.compile(rf"^(?:{CC_TYPES})(?:\([A-Za-z0-9_.,/-]+\))?!?: \S.+")
REVERT_RE = re.compile(r'^Revert ".+"')
DCO_RE = re.compile(
    r"^Signed-off-by:\s+\S.*\s+<[^<>\s@]+@[^<>\s@]+\.[^<>\s@]+>$"
)
LABEL_RES = (
    re.compile(r"\b(?:Stage|Slice|Phase)\s*[-_:]?\s*\d+[A-Za-z]?\b", re.IGNORECASE),
    re.compile(r"[\[(]\s*\d+[A-Ca-c]\s*[\])]"),
)
MERGE_PREFIXES = (
    "Merge pull request #",
    "Merge branch ",
    "Merge remote-tracking branch ",
)
SCISSOR_RE = re.compile(r"^#\s*-+\s*>8\s*-+\s*$")


def clean_commit_file_text(raw: str) -> str:
    """Drop git comment lines and everything below the scissor line."""
    lines = []
    for line in raw.splitlines():
        if SCISSOR_RE.match(line):
            break
        if line.lstrip().startswith("#"):
            continue
        lines.append(line.rstrip())
    return "\n".join(lines).strip()


def first_subject(message: str) -> str:
    for line in message.splitlines():
        if line.strip():
            return line.strip()
    return ""


def is_merge_subject(subject: str) -> bool:
    return subject.startswith(MERGE_PREFIXES)


def validate_text(
    message: str,
    *,
    require_cc: bool = True,
    require_dco: bool = True,
    check_labels: bool = True,
    source: str = "commit",
) -> list[str]:
    errors: list[str] = []
    subject = first_subject(message)
    if not subject:
        return [f"{source}: empty message"]

    if is_merge_subject(subject):
        return []

    if require_cc and not (CC_RE.match(subject) or REVERT_RE.match(subject)):
        errors.append(
            f"{source}: subject must follow Conventional Commits "
            f"(e.g. 'feat(ci): ...'): {subject!r}"
        )

    if check_labels:
        for rx in LABEL_RES:
            match = rx.search(message)
            if match:
                errors.append(
                    f"{source}: internal Orbit workflow label "
                    f"{match.group(0)!r} is not allowed in commit messages or PR titles"
                )
                break

    if require_dco:
        has_dco = any(
            DCO_RE.match(line.strip()) for line in message.splitlines()
        )
        if not has_dco:
            errors.append(
                f"{source}: missing DCO trailer 'Signed-off-by: Name <email>'; "
                f"add it with `git commit -s`"
            )

    return errors


def run_git(args: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", *args], capture_output=True, text=True
    )


def validate_git_range(rev_range: str) -> list[str]:
    listing = run_git(["rev-list", "--no-merges", rev_range])
    if listing.returncode != 0:
        return [
            f"git-range: failed to list commits in {rev_range!r}: "
            f"{listing.stderr.strip()}"
        ]
    errors: list[str] = []
    for sha in listing.stdout.split():
        shown = run_git(["log", "-n", "1", "--format=%B", sha])
        if shown.returncode != 0:
            errors.append(
                f"commit {sha[:12]}: failed to read message: {shown.stderr.strip()}"
            )
            continue
        message = shown.stdout.strip()
        errors.extend(
            validate_text(
                message,
                require_cc=True,
                require_dco=True,
                check_labels=True,
                source=f"commit {sha[:12]} ({first_subject(message)[:60]})",
            )
        )
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Validate Orbit commit messages and PR titles "
        "(Conventional Commits, DCO Signed-off-by, no internal Stage/Slice labels)."
    )
    parser.add_argument(
        "commit_msg_file",
        nargs="?",
        help="Path to COMMIT_EDITMSG (hook mode)",
    )
    parser.add_argument(
        "--pr-title",
        metavar="TITLE",
        help="Validate a PR title (format + labels, no DCO required)",
    )
    parser.add_argument(
        "--git-range",
        metavar="BASE..HEAD",
        help="Validate every non-merge commit in a git revision range",
    )
    args = parser.parse_args(argv)

    if args.pr_title is not None:
        if args.commit_msg_file or args.git_range:
            parser.error("--pr-title cannot be combined with other modes")
        errors = validate_text(
            args.pr_title,
            require_cc=True,
            require_dco=False,
            check_labels=True,
            source="pr-title",
        )
    elif args.git_range is not None:
        if args.commit_msg_file:
            parser.error("--git-range cannot be combined with a message file")
        errors = validate_git_range(args.git_range)
    elif args.commit_msg_file:
        try:
            with open(args.commit_msg_file, encoding="utf-8") as handle:
                raw = handle.read()
        except OSError as exc:
            print(f"error: cannot read {args.commit_msg_file}: {exc}", file=sys.stderr)
            return 2
        errors = validate_text(
            clean_commit_file_text(raw),
            require_cc=True,
            require_dco=True,
            check_labels=True,
            source="commit-msg",
        )
    else:
        parser.error("provide a commit message file, --pr-title, or --git-range")
        return 2  # pragma: no cover

    if errors:
        for error in errors:
            print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
