---
name: report-issue
description: "Usage: /report-issue [bug|opt|ux|perf] [--github] [--repo <owner/repo>] [summary]. Capture a structured bug or optimization point locally, with optional human-approved GitHub issue filing."
disable-model-invocation: true
---

# Report issue or optimization point

Run only when explicitly invoked to record a bug or optimization idea with evidence. Accepts zero args, natural language (EN/ZH), or flags — infer kind/severity, batch missing choices into **one picker** (`ask_question` / `AskUserQuestion`) or **one numbered message**, match user language.

## Procedure

1. **Pre-flight & classify (read-only):**
   - Infer kind (`bug`, `opt`, `ux`, `perf`), severity (`P0`–`P2`), area/file, expected vs. actual, and repro steps.
   - Collect compact facts on demand: `orbit --version`, `uname -sm`, `python3 --version`, harness name/version, transport (`acp`/`tmux_pane`/`rex_block`/`external_card`), and `orbit doctor --format text` when `.orbit/` exists. Include `git rev-parse --short HEAD` only inside the target Orbit repo — never leak a private repo's name or SHA into an Orbit report.
   - **Redact** `$HOME`/username paths, tokens/secrets, private repo names/SHAs, and private `.orbit/` board contents before any public issue.
   - If destination or kind is unclear, ask: `Local findings only (Recommended)` vs. `Local + draft GitHub issue`.
2. **Record locally first (zero network, zero repo pollution):**
   - Bound to an active task: append one row under `## Findings` to `.orbit/tasks/<task_id>/records.md` when present (fallback `README.md`), preserving existing rows.
   - Outside a task: append to `.orbit/shared/findings.md` only when `.orbit/` exists; otherwise write to `~/.config/orbit/findings.md` so non-Orbit repos stay clean.
   - Check existing rows to avoid duplicates.
3. **Optional GitHub issue (`--github` / `--publish` — human gate required):**
   - Target repo defaults to `orbit-harness/orbit` when reporting an Orbit issue from an external repo — never silently target a private repo; use `--repo <owner/repo>` to confirm another target.
   - Run `gh auth status` read-only first. If `gh` is missing or unauthenticated, print a copy-ready Markdown body and prefilled `https://github.com/orbit-harness/orbit/issues/new?template=bug_report.md` URL instead of failing.
   - When `gh` is ready, search duplicates first: `gh issue list --repo <owner/repo> --search "<keywords>" --limit 5`.
   - Draft title, labels (`bug` or `enhancement`, plus `dogfooding`), and body matching `.github/ISSUE_TEMPLATE/bug_report.md`: Summary, Reproduction (`1.`/`2.`/`3.`), Environment (Orbit version, harness, transport, OS/Python, `orbit doctor`), Expected vs. Actual, Evidence plus checklists.
   - **Stop and ask for explicit approval** before running `gh issue create`. Never create or comment silently.
   - Once created, record the returned URL in the local row.
