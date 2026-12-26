---
name: create-task
description: "Usage: /create-task [goal or task_id] [solo|cowork] — Create a new Orbit task from natural language, partial args, or zero args, and optionally bind this session to it. Invoke only when explicitly requested."
disable-model-invocation: true
---

# Create task

Run only when explicitly invoked by the human to start a new Orbit task. Accepts **zero arguments**, **natural language** (English or Chinese, e.g. `/create-task fix cold start under 12s`), or **explicit parameters** — never fail just because arguments are missing or reordered.

## Procedure

1. **Ensure Orbit workspace is initialized:**
   - Check whether `ORBIT.md` and `.orbit/` exist at the canonical root (run `orbit status --format text`, or fall back to `python3 .orbit/tools/coord.py status --format text` in vendored repos).
   - If the directory is not initialized yet, **ask once** before running `orbit init` (never silently create or reset files).
2. **Gather or infer task details (zero rigid flags required):**
   - Extract any `goal`, `task_id`, or `mode` (`cowork` default, or `solo`) from the user's message.
   - If `goal` is missing, ask one concise question for the objective and whether this is `solo` (one agent) or `cowork` (Planner + Executor).
   - Derive a clean `snake_case` `task_id` (<=64 chars) if omitted, verify it does not collide with existing tasks from `orbit status`, and confirm `task_id`, `goal`, and `mode` in one step before writing.
3. **Create the task atomically:**
   - Run:
     ```bash
     orbit init-task --task <task_id> --goal "<goal>" --by <planner|solo> --mode <cowork|solo>
     ```
     *(Vendored fallback: `python3 .orbit/tools/coord.py init-task ...`.)*
4. **Optionally bind this session:**
   - Report the created `.orbit/tasks/<task_id>/state.md` path and ask whether to bind this session as `planner` (in `cowork`) or `solo`.
   - If confirmed, bind cleanly via `orbit bind` (preferring `--transport acp --latest` with the detected harness and `cwd`, or conversation-only focus in `manual` mode) without asking the user to type low-level transport flags.
   - Do not bulk-read sibling task boards or start implementation until the user confirms.
