---
name: fork-task
description: "Usage: /fork-task [source_task] [new_task] [goal]. Fork context from an existing task into a new task while leaving the original task clean."
disable-model-invocation: true
---

# Fork task

Use only when explicitly invoked to branch a new task (such as a parallel planning track,
risky alternative, or follow-up bug) from an existing task without polluting the origin.
Accepts zero arguments, partial arguments, or natural language (EN/ZH) — never fail on
missing or reordered parameters.

## Procedure

1. **Confirm source and target:**
   - If `source_task` is missing, default to this session's confirmed task; if none is
     bound, run `orbit status --format text` (fallback: `python3 .orbit/tools/coord.py status --format text`) and ask. Never
     infer `source_task` from latest activity.
   - If `new_task` (`snake_case`, ≤64 chars) or the forked `goal` is missing or ambiguous,
     propose concrete values and ask for confirmation before creating files.
2. **Read only the source task:**
   - Read `.orbit/tasks/<source_task>/state.md` (and on demand its `README.md` or
     linked stage plan if needed). Do not bulk-read unrelated task boards.
3. **Distill reusable context:**
   - Summarize only verified baseline context (tested revision, constraints, key findings)
     into a concise single-line `--context` note. Pass `--copy-decisions` when binding
     source decisions should carry over.
4. **Fork atomically (origin stays untouched):**
   - Run:
     ```bash
     python3 .orbit/tools/coord.py fork-task \
       --from <source_task> --task <new_task> --goal '<goal>' \
       [--mode cowork|solo] [--workspace '<path>'] \
       --planner <role/session> --context '<distilled context>' [--copy-decisions]
     ```
   - Never modify `<source_task>/state.md`, its `README.md`, or transfer its active
     `.orbit/shared/README.md` claims. If the forked task touches conflicting files or
     shared hardware/ports, claim resources separately via `coord.py` (or create a linked
     worktree when edits collide).
5. **Confirm session binding:**
   - Report the created `state.md`/`README.md` paths and ask whether this session should
     switch to `<new_task>` or remain bound to `<source_task>`.
