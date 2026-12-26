---
name: report-issue
description: "Usage: /report-issue [bug|opt|ux|perf] [--github] [--repo <owner/repo>] [summary]. Capture a structured bug or optimization point into the local Orbit findings log, and optionally publish a human-approved GitHub issue."
disable-model-invocation: true
---

# Report issue or optimization point

Run only when explicitly invoked by the human to record a bug, friction point, or optimization idea with reproducible evidence. Accepts zero args, natural language (EN/ZH), or explicit flags — infer kind/severity from context and ask only for missing facts.

## Procedure

1. **Classify & gather minimal evidence:**
   - Determine kind (`bug`, `opt`, `ux`, or `perf`), severity (`P0`–`P2`), affected area/file, expected vs. actual behavior, and exact repro steps.
   - Collect compact environment facts on demand: `orbit --version`, `uname -sm`, `git rev-parse --short HEAD`, and `orbit doctor` (when inside an Orbit workspace). Never include secrets, tokens, or unrelated task boards.
2. **Record locally first (default, zero network):**
   - If this session is bound to an active task, append one concise row to `.orbit/tasks/<task_id>/README.md` under `## Findings` (or existing findings table), preserving existing entries.
   - Outside a task, append to `.orbit/shared/findings.md` (creating it on demand).
   - Check existing local rows before appending to avoid duplicates.
3. **Optional GitHub issue (`--github` / `--publish` only — human gate required):**
   - Search existing issues first (`gh issue list [--repo <owner/repo>] --search "<keywords>" --limit 5`) and report any likely duplicates.
   - Draft the issue title, labels (`bug` or `enhancement`, plus `dogfooding` when relevant), and structured body (Summary, Environment, Repro Steps, Expected vs. Actual, Evidence).
   - **Stop and ask the user for explicit approval** before running `gh issue create`. Never create or comment on remote issues silently.
   - Once created, record the returned issue URL back in the local findings row.
