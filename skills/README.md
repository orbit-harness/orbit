# Orbit Skills Kit (`skills/`)

Opt-in, explicit-invocation skills that plug into Orbit (`orbit/`) or run standalone across **Pi, Antigravity, Codex CLI, and Claude Code**.

Machine-readable catalog: [manifest.json](manifest.json). Extension contract: [orbit/PROTOCOL.md](../orbit/PROTOCOL.md#3-skills-plugin-contract-skills).

## Available skills

| Skill | Tier | Requires `orbit/`? | Purpose |
|---|---|---|---|
| [bind-role](bind-role/SKILL.md) | `core-lifecycle` | Yes | Explicitly bind a human-controlled session to an Orbit task role for `always-on` wake |
| [fork-task](fork-task/SKILL.md) | `core-lifecycle` | Yes | Branch context from an existing task into a new task with origin untouched |
| [task-cleaner](task-cleaner/SKILL.md) | `core-lifecycle` | Yes | Explicit task-scoped `runs/` cleanup and bottom-latest board compaction |
| [update-orbit](update-orbit/SKILL.md) | `core-lifecycle` | Yes | Thin delegator auditing & updating an Orbit (or legacy Blueberry) installation safely |
| [learn-from-target](learn-from-target/SKILL.md) | `standalone` | No *(uses `.orbit/project-profile.md` if present)* | Proposal-first, necessity-gated synthesis of external skills/repos into your target repo |
| [dream-reflect](dream-reflect/SKILL.md) | `orbit-enhanced` | Optional *(reads `.orbit/` history & PRs)* | Evidence-based reflection over task `[correction]`s & optional PR reviews with a provenance ledger |
| [report-issue](report-issue/SKILL.md) | `standalone` | No *(logs into `.orbit/` if present)* | Capture structured bug/optimization points locally with optional human-approved GitHub issue filing |

## Selective installation

Copy only the skills you want into your harness's skill directory (`.agents/skills/<name>/` for Pi/Antigravity/Codex, including `agents/openai.yaml`; `.claude/skills/<name>/` for Claude Code). `coord.py install-diff` tracks only your installed skills in `.orbit/install-manifest.json` and never flags unchosen skills as missing.

## Authoring a new skill

1. Start from [templates/SKILL.template.md](templates/SKILL.template.md) and add `agents/openai.yaml` (`allow_implicit_invocation: false`).
2. Keep `SKILL.md` frontmatter harness-clean (`name`, `description`, `disable-model-invocation: true`).
3. Register the skill in [manifest.json](manifest.json) (no changes to `coord_lib/audit.py` required).
