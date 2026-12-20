# Coordination helper (`coord.py`)

Python 3.10+ stdlib CLI for atomic board updates, task lifecycle, consistency checks, and
exclusive resource claims on local POSIX filesystems (no daemon, network-FS guarantee, or
process control). Copy to `.orbit/tools/`.

## Rules and limits

- `--root` defaults to the Git common repo root (works from linked worktrees); pass
  `--root` outside Git. No symlinks, hardlinks, or cross-device subtrees.
- Allowed state targets: `ORBIT.md`, `.orbit/shared/README.md`,
  `.orbit/tasks/README.md`, `.orbit/tasks/<task_id>/state.md` (≤2 MiB UTF-8).
- Short advisory locks only during writes (canonical order `board -> shared`; never locked
  while running jobs). Generic `update` on `shared/README.md` cannot edit claims.
- IDs: `task` snake_case ≤64 chars; `session` `<session>` or `<role>/<session>`
  (`[A-Za-z0-9_.:-]`); slash-separated resource namespaces; table cells ≤512 chars (no `|`);
  `handoff`/`decide` `--msg` (or `--msg-file <path|->`) single-line ≤1024 chars.

## Commands

```bash
# Scoped task pickup (reads zero sibling boards) or cross-task dashboard
python3 .orbit/tools/coord.py status --task <id> [--role planner|executor|reviewer|solo] --format text
python3 .orbit/tools/coord.py status --format text [--all] [--attention]

# Create or fork tasks (--mode cowork|solo; fork keeps origin untouched)
python3 .orbit/tools/coord.py init-task --task <id> --goal '<summary>' [--mode cowork|solo] --planner <role/session>
python3 .orbit/tools/coord.py fork-task --from <src> --task <new> [--goal '<summary>'] [--mode cowork|solo] --planner <role/session> [--context '<brief>'] [--copy-decisions]

# Atomic handoff/decision (optional --expected <sha256>, --op-id, --msg-file, --decision, role flags, --maintenance/--reopen)
python3 .orbit/tools/coord.py handoff --task <id> --by <role/session> [--expected <sha256>] --state running|review --next '<owner — action>' [--decision '<decision; rationale>'] --msg '<outcome>' --print-prompt
python3 .orbit/tools/coord.py decide  --task <id> --by <role/session> [--expected <sha256>] [--kind decision|correction] --msg '<decision; rationale; evidence>'

# Compact history, close task (required for done/cancelled), audit & 3-way install diff
python3 .orbit/tools/coord.py compact-task --task <id> [--keep-handoffs 15]
python3 .orbit/tools/coord.py close-task --task <id> --by <role/session> --verdict '<summary>' [--disposition '<keep/delete>']
python3 .orbit/tools/coord.py check [--task <id>] [--links] [--format text]
python3 .orbit/tools/coord.py install-diff --source <orbit-path> [--write-manifest] [--format text]

# Low-level snapshot, CAS update, migration, and exclusive claims (--maintenance for closed cleanup)
python3 .orbit/tools/coord.py snapshot .orbit/tasks/<id>/state.md
python3 .orbit/tools/coord.py update <target> --expected <sha256|missing> < proposed.md
python3 .orbit/tools/coord.py migrate-layout [--dry-run | --apply] [--move-local-tests]
python3 .orbit/tools/coord.py claim|annotate|release --task <id> --session <session> ...
```

## Exit codes and recovery

- **0** success (JSON stdout) · **2** invalid input/state/check failure · **3** stale
  revision, closed-task guard, ownership mismatch, active claims, or conflict · **4** busy
  lock (`--timeout 0..30`).
- On exit 3 or I/O failure: re-read fresh `state.md` (never replay stale transitions). Never
  unlink `.orbit/.locks/*.lock`; stale claim release needs owner/user approval.
