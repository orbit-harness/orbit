---
name: pre-pr-review
description: "Usage: /pre-pr-review [base-ref] [focus]. Run a read-only 6-gate self-review before pushing or opening a PR (DCO/commit hygiene, diff scope, tests, docs parity, adversarial review, PR draft)."
disable-model-invocation: true
---

# Pre-PR self-review (read-only, 6 gates)

Run only when explicitly invoked before pushing or opening a PR. Accepts optional `[base-ref]` (default `origin/main`, fallback `main`) and `[focus]` area, plus natural language (EN/ZH). Batch missing choices into one picker/message.

## Procedure

1. **Snapshot (1 fast read-only turn):** Resolve base ref; collect `git status -sb`, `git diff --stat <base>...HEAD`, recent commit subjects + trailers, and read repo governance files when present (`CONTRIBUTING.md`, `.github/PULL_REQUEST_TEMPLATE.md`, `.pre-commit-config.yaml`, `mkdocs.yml`, `ORBIT.md`).
2. **Run the 6 gates:**
   - **Gate 1 — Git, DCO & Commit Hygiene:** `git diff --check`; if `scripts/check_commit_msg.py` exists run `--git-range <base>..HEAD` (verify `Signed-off-by:`, Conventional Commits, zero internal `Stage`/`Slice`/`Phase`/`1A` labels; separate your task's commits from inherited branch history with signed/unsigned counts); confirm no `.orbit/`, `ORBIT.md`, secrets, or personal `$HOME` paths in the diff.
   - **Gate 2 — Scope & Discipline:** every changed file must serve the PR goal; flag stray logs/debug edits, unrelated formatting churn, weakened tests/word budgets, or concurrent dirty workspace files as freeze-writer blockers before push.
   - **Gate 3 — Build, Lint & Test Evidence:** run repo checks (`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v`, `pre-commit run` when installed) and inspect raw outputs.
   - **Gate 4 — Docs & Asset Parity:** if CLI/skills/config/docs changed, run `python3 scripts/check_docs_site.py --source-only` (plus `mkdocs build --strict` when installed; note WARN if absent locally), verify EN+ZH parity, and check manifest/bundle/wizard/uninstall alignment.
   - **Gate 5 — Adversarial Diff & Security Audit:** read the actual `git diff` for edge cases, error paths, backward compatibility, preserve-first/human-gate invariants, untrusted-input boundaries, and negative test coverage.
   - **Gate 6 — Scorecard & PR Draft:** present a concise **PASS / WARN / BLOCK** table with `file:line` findings (save raw evidence under `.orbit/tasks/<id>/runs/<run>/00_scorecard.md` when in an Orbit task) plus a copy-ready PR description matching `.github/PULL_REQUEST_TEMPLATE.md`.
3. **Hard safety rail:** read-only by default — **never** run `git push`, `gh pr create`, or rewrite commits without explicit human approval.
