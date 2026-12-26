# Installing Orbit Core (`core-only` profile)

Minimal, zero-skill, zero-UI deployment of **`orbit/`** into an adopting repository.
For full multi-module installation (adding opt-in `skills/` or the native Rust `orbit tui`), updates,
uninstalls, or legacy Blueberry (`.coworkers/`) migration, see the root [INSTALL.md](../INSTALL.md).

## What `core-only` installs

1. **Coordination store (`ORBIT.md` + `.orbit/`):**
   - `ORBIT.md` from [templates/ORBIT.template.md](templates/ORBIT.template.md)
   - `.orbit/WORKFLOW.md` from [WORKFLOW.md](WORKFLOW.md)
   - `.orbit/shared/README.md` from [templates/SHARED.template.md](templates/SHARED.template.md)
   - `.orbit/tasks/README.md` from [templates/TASKS_INDEX.template.md](templates/TASKS_INDEX.template.md)
   - `.orbit/tools/{coord.py,coord_lib/,README.md}` from [tools/](tools/)
2. **Router (`AGENTS.md` or harness fallback):**
   - Wrap [system-prompts/project.md](system-prompts/project.md) inside
     `<!-- orbit:router:start -->` ... `<!-- orbit:router:end -->` in `AGENTS.md` (ask
     first if `AGENTS.md` is Git-tracked, or use the zero-tracked-diff fallback listed in
     [adapters/harnesses.json](adapters/harnesses.json)).
3. **Core task skills (recommended):**
   - Antigravity / Pi / Codex: [skills/create-task/](../skills/create-task/SKILL.md) + [skills/bind-task/](../skills/bind-task/SKILL.md) → `.agents/skills/{create-task,bind-task}/`
   - Claude Code: [skills/create-task/](../skills/create-task/SKILL.md) + [skills/bind-task/](../skills/bind-task/SKILL.md) → `.claude/skills/{create-task,bind-task}/`
4. **Git ignore rules:**
   - Exclude `/ORBIT.md` and `/.orbit/` via `# orbit:ignore:start` ... `# orbit:ignore:end`
     in `.gitignore` (ask first if tracked; else `.git/info/exclude`), and selectively exclude
     untracked local harness files in `.git/info/exclude` without blanket-ignoring
     `.agents/`, `.pi/`, or `.claude/`.

## Verify

```bash
python3 .orbit/tools/coord.py snapshot ORBIT.md
python3 .orbit/tools/coord.py snapshot .orbit/shared/README.md
python3 .orbit/tools/coord.py check --links --format text
python3 .orbit/tools/coord.py install-diff --source <orbit-checkout> --write-manifest --format text
git check-ignore -v ORBIT.md .orbit/shared/README.md
```

`install-diff --write-manifest` records `"components": ["orbit"]` and `"skills": []` in
`.orbit/install-manifest.json` (`schema_version: 2`), so unchosen skills in `skills/` are
never flagged as `missing_local`. You can add individual skills from [skills/README.md](../skills/README.md)
or launch the bundled native `orbit tui` cockpit anytime later.
