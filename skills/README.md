# Orbit Skills Kit (`skills/`)

Opt-in, explicit-invocation skills (`disable-model-invocation: true`) that plug into Orbit (`orbit/`) or run standalone across **Antigravity, Pi, Codex CLI, and Claude Code**. All skills accept zero args, partial args, or natural language (EN/ZH).

- **Full user guide with scenarios & examples:** [docs/guides/skills.md](../docs/guides/skills.md)
- **Machine-readable catalog:** [manifest.json](manifest.json)
- **Extension contract:** [orbit/PROTOCOL.md](../orbit/PROTOCOL.md#3-skills-plugin-contract-skills)

## Available skills (8)

| Skill | Tier | Requires `orbit/`? | When to use |
|---|---|---|---|
| [create-task](create-task/SKILL.md) | `core-lifecycle` | Yes *(offers `orbit init`)* | Fast guided flow (1-screen batched picker / 1-reply message) to create a task and optionally bind this session (also accepts natural language) |
| [bind-task](bind-task/SKILL.md) | `core-lifecycle` | Yes | Fast guided flow (1-screen batched picker / 1-reply message) to pick task, role, and transport (`herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`) with selective loading |
| [fork-task](fork-task/SKILL.md) | `core-lifecycle` | Yes | Branch a parallel track or risky detour from an existing task while leaving the origin board & claims byte-for-byte untouched |
| [task-cleaner](task-cleaner/SKILL.md) | `core-lifecycle` | Yes | Clean disposable `runs/` scratch and run lossless `compact-task` compaction while protecting `README.md`, `assets/`, and `shared/` baselines |
| [learn-from-target](learn-from-target/SKILL.md) | `standalone` | No *(reads `.orbit/project-profile.md` if present)* | Proposal-first, necessity-gated synthesis of 0–3 clean-room adaptations from an external repo or skill into your target project |
| [dream-reflect](dream-reflect/SKILL.md) | `orbit-enhanced` | Optional *(reads `.orbit/` history & PRs)* | Evidence-based reflection over past task `[correction]` entries and optional PR reviews, tracked in `.orbit/dream-log.md` |
| [report-issue](report-issue/SKILL.md) | `standalone` | No *(logs into `.orbit/shared/findings.md` if present)* | Record a structured bug or optimization point locally, with optional human-approved GitHub issue filing via `gh` |
| [pre-pr-review](pre-pr-review/SKILL.md) | `standalone` | No *(reads repo governance files if present)* | Read-only 6-gate self-review (DCO/commit hygiene, diff scope, tests, docs parity, adversarial review, PR draft) before pushing or opening a PR |

## Cross-harness invocation

All skills require explicit user invocation (models never fire them implicitly):

| Harness | Invocation syntax | Install directory |
|---|---|---|
| **Antigravity** | `/<skill-name> [args or prose]` (e.g. `/create-task`) | `.agents/skills/<name>/` (global: `~/.agents/skills/`) |
| **Pi** | `/skill:<skill-name> [args or prose]` (e.g. `/skill:bind-task`) | `.agents/skills/<name>/` (global: `~/.pi/agent/skills/`) |
| **Codex CLI** | `$<skill-name> [args or prose]` (e.g. `$create-task`) | `.agents/skills/<name>/` (includes `agents/openai.yaml`) |
| **Claude Code** | `/<skill-name> [args or prose]` (e.g. `/bind-task`) | `.claude/skills/<name>/` (global: `~/.claude/skills/`) |

## Installing skills

- **Recommended (`orbit` CLI):** Run `orbit install --global` and choose **`Full`** (all skills), **`Core`** (4 core-lifecycle skills), or **`Custom`** (interactive multi-choice picker with per-skill descriptions). Non-interactive example:
  ```bash
  orbit install --global --yes --skills create-task,bind-task,fork-task,task-cleaner,report-issue,pre-pr-review
  ```
- **Upgrading Orbit:** Use `orbit update` directly in your terminal (`update-orbit` was sunset in favor of native SHA256-verified self-updates).

## Authoring a new skill

1. Start from [templates/SKILL.template.md](templates/SKILL.template.md) and add `agents/openai.yaml` (`allow_implicit_invocation: false`).
2. Keep `SKILL.md` frontmatter harness-clean (`name`, `description`, `disable-model-invocation: true`).
3. Register the skill in [manifest.json](manifest.json) (no changes to `coord_lib/audit.py` required).
