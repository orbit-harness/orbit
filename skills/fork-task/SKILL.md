---
name: fork-task
description: "Usage: /fork-task [source_task] [new_task] [goal]. Fork context from an existing task into a new task while leaving the original task clean."
disable-model-invocation: true
---

# Fork task

Use only when explicitly invoked to branch a new task (parallel planning track, risky
alternative, or follow-up bug) from an existing task without polluting the origin.
Accepts zero arguments, partial arguments, or natural language (EN/ZH) — never fail on
missing parameters. With a native picker (`ask_question` / `AskUserQuestion`), batch
unanswered choices into **one picker call**; in text-only chat (Pi/Codex), use **one
numbered message**. Match user language (`settings.json` or prompt).

## Procedure

1. **Confirm source and target (1 fast pre-flight):**
   - Run `orbit status --format text && orbit seats --current --format text` (fallback: `coord.py status --format text`) if source is missing. Default to this session's bound task via `orbit seats --current` (exact `handle=`; no `session_id` prefix match or recency guess).
   - If `source_task`, `new_task` (`snake_case`, ≤64 chars), `goal`, `mode` (`cowork (Recommended)` / `solo`), or `copy decisions` is missing, propose defaults and confirm in one picker call / one numbered message.
2. **Read only the source task:**
   - Read `.orbit/tasks/<source_task>/state.md` (and on demand its `README.md` or active stage plan). Never bulk-read unrelated boards.
3. **Distill reusable context:**
   - Summarize only verified baseline context (tested revision, constraints, key findings) into a concise single-line note.
4. **Fork atomically (origin stays untouched):**
   - On v5 repos (`orbit` CLI): run `orbit init-task --task <new_task> --goal '<goal>' --mode <cowork|solo> --by <role/session>` and record distilled context (plus any selected binding decisions) via `orbit decide --task <new_task> --by <role/session> --msg "Forked from <source_task>: <context>"`.
   - On v4/vendored repos without v5: run `python3 .orbit/tools/coord.py fork-task --from <source_task> --task <new_task> --goal '<goal>' --planner <role/session> --context '<context>' [--copy-decisions]`.
   - Never modify `<source_task>/state.md`, its `README.md`, or transfer its `.orbit/shared/README.md` claims. Claim conflicting resources separately via `orbit claim` (or create a linked worktree via `orbit worktree`).
5. **Confirm session binding:**
   - Report `.orbit/tasks/<new_task>/state.md` and ask in one picker/message whether to stay on `<source_task>` (Recommended) or switch this session (`orbit unbind` + `orbit bind`).
