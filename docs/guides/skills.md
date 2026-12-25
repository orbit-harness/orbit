# Skills Kit (7 Skills)

Orbit ships **7 opt-in, explicit-invocation skills** (`disable-model-invocation: true`, `allow_implicit_invocation: false`). Models never trigger them behind your back—you invoke them deliberately when needed.

---

## Overview & tiers

| Skill | Tier | Requires `.orbit/`? | Summary |
|---|---|---|---|
| **`bind-role`** | `core-lifecycle` | Yes | Bind a human-controlled session seat to an Orbit role for `always-on` wake |
| **`fork-task`** | `core-lifecycle` | Yes | Branch a parallel track or detour from an existing task without touching origin |
| **`task-cleaner`** | `core-lifecycle` | Yes | Clean disposable `runs/` scratch and compact long `state.md` history |
| **`update-orbit`** | `core-lifecycle` | Yes | Audit and safely update a repo's Orbit install (or migrate `.coworkers/`) |
| **`learn-from-target`** | `standalone` | No | Proposal-first, necessity-gated synthesis of external repos/skills |
| **`dream-reflect`** | `orbit-enhanced` | Optional | Evidence-based reflection over task `[correction]`s & optional PR reviews |
| **`report-issue`** | `standalone` | No | Log structured bugs/optimizations locally with optional GitHub issue filing |

## Cross-harness invocation syntax

| Harness | Command format | Example |
|---|---|---|
| **Antigravity** | `/<skill> [args]` | `/fork-task my_task my_detour "test caching"` |
| **Pi** | `/skill:<skill> [args]` | `/skill:fork-task my_task my_detour "test caching"` |
| **Codex CLI** | `$<skill> [args]` | `$fork-task my_task my_detour "test caching"` |
| **Claude Code** | `/<skill> [args]` | `/fork-task my_task my_detour "test caching"` |

*(The built-in task selector is `/task [id] [role|solo]` in Antigravity, Pi, and Claude Code, and `$task` in Codex CLI.)*

---

## Skill-by-skill guide

### 1. `bind-role` — Bind a session to a task role

- **When to use:** Connecting an existing or fresh agent session to `planner`, `executor`, or `reviewer` for `always-on` wake-ups.
- **Usage:** `/bind-role <task_id> <planner|executor|reviewer>`
- **What it does:** Confirms task/role without guessing by recency, verifies repo trust (`orbit trust add`), runs `orbit bind --task ...` (refusing hijack unless `--replace`), and explains how `orbit handoff --wake` and Decision Cards behave.

### 2. `fork-task` — Branch a parallel track safely

- **When to use:** You want to try a risky optimization, spike an alternative design, or split off a side investigation without cluttering or mutating the active task.
- **Usage:** `/fork-task <source_task> <new_task_id> "<new goal>"`
- **What it does:** Distills relevant context into `.orbit/tasks/<new_task_id>/` while leaving `<source_task>/state.md` and its claims byte-for-byte untouched.

### 3. `task-cleaner` — Clean `runs/` & compact long boards

- **When to use:** Disposable logs/checkpoints under `.orbit/tasks/<id>/runs/` have grown large, or `state.md` has exceeded `>15` handoffs / `>20` decisions.
- **Usage:** `/task-cleaner task <task_id>`
- **What it does:** Inventories disposable `runs/` artifacts, runs lossless `compact-task` (archiving oldest entries from the top into `history.md` while keeping bottom-latest order), and **strictly protects** `state.md`, `README.md`, `assets/`, and `.orbit/shared/` baselines. Never auto-deletes without explicit approval.

### 4. `update-orbit` — Audit & upgrade an Orbit install

- **When to use:** Updating a vendored/file-copied Orbit installation to a newer release or migrating a legacy Blueberry (`.coworkers/`) repo to `.orbit/`.
- **Usage:** `/update-orbit [path-to-orbit-checkout]`
- **What it does:** Audits read-only (`check --links`, `install-diff`), presents newly available skills without forcing them, requires a paused-writer window + backup before any schema migration, and validates clean `Check: OK` afterward.

### 5. `learn-from-target` — Clean-room learning from external repos or skills

- **When to use:** You spotted an impressive open-source repo, TUI, CLI, or skill (`Target A`) and want to extract only the genuinely valuable, non-duplicative ideas into your project (`Target B`) without bloating it.
- **Usage:** `/learn-from-target <targetA> [targetB]`
- **What it does:** Treats `Target A` as untrusted data, checks what `Target B` and its Host ecosystem already solve, applies a high necessity bar (proposing **0–3** clean-room adaptations—and happily recommending **0 changes** when nothing is needed), and **always stops for human approval** before modifying any code. Works completely standalone even outside `.orbit/`.

### 6. `dream-reflect` — Evidence-based retrospective over corrections & PRs

- **When to use:** After finishing a few tasks or PR reviews, you want to distill recurring mistakes into durable project conventions without noisy rule bloat.
- **Usage:** `/dream-reflect [task_ids | --pr <num>]`
- **What it does:** Reads `[correction]` entries in task boards and optional read-only PR comments, checks existing rules first, tracks consumed sources in `.orbit/dream-log.md` so rejected ideas aren't re-proposed without new evidence, and stops before mutating `<!-- orbit:learned:start/end -->` in `.orbit/project-profile.md`.

### 7. `report-issue` — Structured bug & optimization capture

- **When to use:** During dogfooding or daily work when you notice a bug, UX friction, or optimization idea and want to log it cleanly without derailing the current slice.
- **Usage:** `/report-issue <short description>`
- **What it does:** Appends a structured finding (repro, expected vs. actual, files/commits) to `.orbit/shared/findings.md` (if in an Orbit repo) and checks for duplicates via `gh issue list`, optionally filing a GitHub issue via `gh issue create` **only after your explicit approval**.

---

## Installing or customizing your skill set

- **Guided interactive picker:** Run `orbit install --global`, choose `Custom`, and toggle individual skills with descriptions.
- **CLI flag:**
  ```bash
  orbit install --global --yes --skills bind-role,fork-task,task-cleaner,learn-from-target,report-issue
  ```
- **Authoring your own skill:** See [skills/README.md](https://github.com/orbit-harness/orbit/blob/main/skills/README.md) and `skills/templates/SKILL.template.md`.
