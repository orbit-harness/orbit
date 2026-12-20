---
name: update-orbit
description: "Usage: /update-orbit [source_path_or_url]. Audit and update an existing Orbit (or legacy Blueberry) installation safely using the upstream update procedure."
disable-model-invocation: true
---

# Update Orbit

Use only when explicitly invoked to audit and update an existing Orbit (or legacy Blueberry)
install. This thin delegator always reads the **upstream** update procedure so older copies
never run stale migration rules.

## Procedure

1. **Confirm installation and source (ask first):**
   - Resolve `<target-repository>` (Git top-level or canonical root) and verify an
     existing install (`ORBIT.md`/`.orbit/` or legacy `COWORKERS.md`/`.coworkers/`). If
     absent, stop and ask whether the user wants Setup instead.
   - Resolve `<orbit-checkout>` from the argument, `ORBIT.md`/`COWORKERS.md` Setup
     provenance (`Source:`), or `install-manifest.json`. If source, root, or installed
     harness(es) is missing or ambiguous, stop and ask.
   - If `<orbit-checkout>` is a local Git repo, inspect `HEAD`, branch, and dirty
     status; **ask** before running `git pull` (never mutate silently).

2. **Read upstream procedure and audit read-only first:**
   - Read upstream `<orbit-checkout>/INSTALL.md` (`## Update procedure`) and follow its
     compatibility, merge, transfer, and `orbit-ui` rules verbatim.
   - Run read-only audits using the **upstream** helper before editing files:
     ```bash
     python3 <orbit-checkout>/orbit/tools/coord.py --root <canonical-root> check --links --format text
     python3 <orbit-checkout>/orbit/tools/coord.py --root <canonical-root> install-diff --source <orbit-checkout> --format text
     ```

3. **Apply approved updates with safety gates:**
   - Propose additive merges for `upstream_only`, `local_only`, `both_modified`, and
     `missing_local` assets (`coord_lib/`, installed skills, self-updating `update-orbit`),
     preserving unrelated instructions and harness configs. Never force unchosen
     `available_skills` without approval.
   - **No mixed-version state:** On incompatible layouts (incl. `.coworkers/` → `.orbit/`),
     board schema/order mismatches, or index/archive drift, require an approved
     **paused-writer window** (zero active claims/writers) + backup before lossless
     transfer (`coord.py migrate-layout --dry-run` → `--apply`); if declined or writers
     cannot pause, abort and leave existing assets untouched.
   - Ask before editing Git-tracked `AGENTS.md`, `CLAUDE.md`, or `.gitignore`, or running
     user-global `orbit-ui` commands (`--install`/`--sync`/`--init-config`/`--checkhealth`).
     Never run workloads, cleanup, or `git commit`/`git push`.

4. **Refresh manifest, recheck, and report:**
   - Run `coord.py install-diff --source <orbit-checkout> --write-manifest`, update
     `ORBIT.md` provenance, and run `coord.py check --links --format text` (`Check: OK`),
     `coord.py status --all --format json`, `git check-ignore -v`, and `git worktree list`
     (flagging linked worktrees needing router/skill refreshes).
   - Report applied, transferred, skipped, and conflicting items, `orbit-ui` status, and
     reload steps (advise a fresh session if router or skills changed).
