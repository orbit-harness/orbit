# Orbit Skills Kit (`skills/`)

Opt-in, explicit-invocation skills (`disable-model-invocation: true`) that plug into Orbit (`orbit/`) or run standalone across **Antigravity, Pi, Codex CLI, and Claude Code**.

- **Full user guide with scenarios & examples:** [docs/guides/skills.md](../docs/guides/skills.md)
- **Machine-readable catalog:** [manifest.json](manifest.json)
- **Extension contract:** [orbit/PROTOCOL.md](../orbit/PROTOCOL.md#3-skills-plugin-contract-skills)

## Available skills (7)

| Skill | Tier | Requires `orbit/`? | When to use |
|---|---|---|---|
| [bind-role](bind-role/SKILL.md) | `core-lifecycle` | Yes | Bind a human-controlled agent session to an Orbit task role (`planner`, `executor`, `reviewer`) for `always-on` wake |
| [fork-task](fork-task/SKILL.md) | `core-lifecycle` | Yes | Branch a parallel track or risky detour from an existing task while leaving the origin board & claims byte-for-byte untouched |
| [task-cleaner](task-cleaner/SKILL.md) | `core-lifecycle` | Yes | Clean disposable `runs/` scratch and run lossless `compact-task` compaction while protecting `README.md`, `assets/`, and `shared/` baselines |
| [update-orbit](update-orbit/SKILL.md) | `core-lifecycle` | Yes | Audit and safely update a repo's Orbit installation (or migrate legacy Blueberry `.coworkers/` → `.orbit/`) |
| [learn-from-target](learn-from-target/SKILL.md) | `standalone` | No *(reads `.orbit/project-profile.md` if present)* | Proposal-first, necessity-gated synthesis of 0–3 clean-room adaptations from an external repo or skill into your target project |
| [dream-reflect](dream-reflect/SKILL.md) | `orbit-enhanced` | Optional *(reads `.orbit/` history & PRs)* | Evidence-based reflection over past task `[correction]` entries and optional PR reviews, tracked in `.orbit/dream-log.md` |
| [report-issue](report-issue/SKILL.md) | `standalone` | No *(logs into `.orbit/shared/findings.md` if present)* | Record a structured bug or optimization point locally, with optional human-approved GitHub issue filing via `gh` |

## Cross-harness invocation

All skills require explicit user invocation (models never fire them implicitly):

| Harness | Invocation syntax | Install directory |
|---|---|---|
| **Antigravity** | `/<skill-name> [args]` (e.g. `/fork-task`) | `.agents/skills/<name>/` (global: `~/.agents/skills/`) |
| **Pi** | `/skill:<skill-name> [args]` (e.g. `/skill:fork-task`) | `.agents/skills/<name>/` (global: `~/.pi/agent/skills/`) |
| **Codex CLI** | `$<skill-name> [args]` (e.g. `$fork-task`) | `.agents/skills/<name>/` (includes `agents/openai.yaml`) |
| **Claude Code** | `/<skill-name> [args]` (e.g. `/fork-task`) | `.claude/skills/<name>/` (global: `~/.claude/skills/`) |

## Installing skills

- **Recommended (`orbit` CLI):** Run `orbit install --global` and choose **`Full`** (all 7 skills), **`Core`** (4 core-lifecycle skills), or **`Custom`** (interactive multi-choice picker with per-skill descriptions). Non-interactive example:
  ```bash
  orbit install --global --yes --skills bind-role,fork-task,task-cleaner,report-issue
  ```
- **Manual / vendored:** Copy only the skill folders you want into your harness's skill directory (including `agents/openai.yaml`). `coord.py install-diff` tracks only opted-in skills in `.orbit/install-manifest.json` and never nags about unchosen ones.

## Authoring a new skill

1. Start from [templates/SKILL.template.md](templates/SKILL.template.md) and add `agents/openai.yaml` (`allow_implicit_invocation: false`).
2. Keep `SKILL.md` frontmatter harness-clean (`name`, `description`, `disable-model-invocation: true`).
3. Register the skill in [manifest.json](manifest.json) (no changes to `coord_lib/audit.py` required).
