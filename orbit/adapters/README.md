# Agent harness adapters (`orbit/adapters/`)

Read these alongside the [setup procedure](../../INSTALL.md#setup-procedure) and
[harnesses.json](harnesses.json). They map generic Orbit assets (`orbit/` and `skills/`) to
a harness; they do not install anything or define another workflow.

- [pi/](pi/README.md): Pi 1.6.x `AGENTS.md` and `.agents/skills/` discovery,
  trust/precedence rules, optional `/task` prompt, and reload/verification steps.
- [antigravity/](antigravity/README.md): Antigravity 1.5.x (`agy` CLI, App, IDE)
  cumulative rules, `.agents/skills/` slash commands, precedence caveats, and reload steps.
- [codex/](codex/README.md): OpenAI Codex CLI `AGENTS.md` / `AGENTS.override.md`
  precedence, `.agents/skills/` with `agents/openai.yaml` explicit-invocation policy.
- [claude-code/](claude-code/README.md): Claude Code v2.1.277+ conditional `AGENTS.md`
  loading, `.claude/rules/orbit.md` cumulative fallback, and `.claude/skills/`.

For another harness, inspect its official documentation before deployment.
Document supported paths, instruction precedence, explicit skill invocation,
conflict handling, and reload behavior. Shared `SKILL.md` syntax does not imply
identical discovery paths or support for every frontmatter field.
