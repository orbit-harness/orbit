# Project profile (local customization)

Populated during Orbit setup and preserved untouched across `/update-orbit` updates.
Shared across all harnesses via `.orbit/` so generic skills adapt to this repository
without editing installed `SKILL.md` copies.

## Target repository (default Target B for `/learn-from-target`)

- Name & root: <repo-name> (`<canonical-root>`)
- Authoritative docs: <README.md, architecture/design docs>
- Native assets & leverage points: <core modules, workflows, skills, CLI/UI strengths>
- Hard constraints & non-goals: <prompt/perf budgets, safety invariants, what NOT to add>
- Verification commands: <test / lint / check commands>

## Reflection settings (for `/dream-reflect`)

- Always-on learned block target: `AGENTS.md` (`<!-- orbit:learned:start -->` ... `<!-- orbit:learned:end -->`, cap ≤100 words; or approved fallback rule file)
- On-demand lessons target: `ORBIT.md` (`Local constraints`) or `.orbit/LESSONS.md`
- PR review source (optional, read-only): `none` (`gh` | `glab` | `none`; ask before fetching; skip cleanly when offline)
- Domain focus & high-severity signals: <recurring regressions, missed negative tests, architecture invariants>
