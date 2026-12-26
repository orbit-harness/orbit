# Skills Kit

Orbit ships **8 opt-in, explicit-invocation skills** (`disable-model-invocation: true`, `allow_implicit_invocation: false`). Models never trigger them behind your back — you invoke them deliberately when needed.

Every skill accepts **zero arguments, partial arguments, or natural language (EN/ZH)** — it inspects live context read-only first, infers defaults (harness, `cwd`, ACP), and confirms once before mutating.

---

## Overview & tiers

| Skill | Tier | Requires `.orbit/`? | Summary |
|---|---|---|---|
| **`create-task`** | `core-lifecycle` | Yes *(offers `orbit init`)* | Create a new task from natural language or zero args and optionally bind this session |
| **`bind-task`** | `core-lifecycle` | Yes | Bind this session to an existing task & role (ACP-first, selective loading) |
| **`fork-task`** | `core-lifecycle` | Yes | Branch a parallel track or detour from an existing task without touching origin |
| **`task-cleaner`** | `core-lifecycle` | Yes | Clean disposable `runs/` scratch and compact long `state.md` history |
| **`learn-from-target`** | `standalone` | No | Proposal-first, necessity-gated synthesis of external repos/skills |
| **`dream-reflect`** | `orbit-enhanced` | Optional | Evidence-based reflection over task `[correction]`s & optional PR reviews |
| **`report-issue`** | `standalone` | No | Log structured bugs/optimizations locally with optional GitHub issue filing |
| **`pre-pr-review`** | `standalone` | No | Read-only 6-gate self-review (DCO, scope, tests, docs, adversarial diff, PR draft) before pushing |

*(Need to upgrade Orbit? Run `orbit update` directly in your terminal — no LLM tokens needed.)*

## Cross-harness invocation syntax

| Harness | Command format | Example |
|---|---|---|
| **Antigravity** | `/<skill> [args]` | `/create-task fix cold start under 12s` |
| **Pi** | `/skill:<skill> [args]` | `/skill:bind-task orbit_opt executor` |
| **Codex CLI** | `$<skill> [args]` | `$create-task fix cold start under 12s` |
| **Claude Code** | `/<skill> [args]` | `/bind-task` *(interactive pick)* |

---

## Skill-by-skill guide

### 1. `create-task` — Create a new Orbit task *(guided step-by-step)*

- **When to use:** Starting a brand-new `solo` or `cowork` task from inside your coding agent CLI.
- **Recommended usage:** Run bare **`/create-task`** (or `/create-task <goal>`) — gathers goal/name and then batches Mode + Wake (`always_on (Recommended)` vs `manual`, with explicit `orbit trust add` confirmation if the repo isn't trusted yet) + Role + Transport into **one picker call** on native-picker hosts (Antigravity / Claude Code) or **one numbered message** on text-only hosts (Pi / Codex), with descriptions and `(Recommended)` defaults. Orders transports via `settings.json` `transport.default` / `fallback_order` (`herdr_pane` > `rex_block` > `tmux_pane` > `acp` > `external_card`), lists enabled terminal options even when sandbox hides env, and skips already-answered steps.
- **What it does:** Checks workspace readiness (offering `orbit init` if needed), creates the task atomically via `orbit init-task`, and optionally binds your current session via `orbit bind`.

### 2. `bind-task` — Bind this session to an existing task *(guided step-by-step)*

- **When to use:** Attaching a fresh or resumed agent session to an existing task (`planner`, `executor`, `reviewer`, or `solo`).
- **Recommended usage:** Run bare **`/bind-task`** — checks if this session is already bound first (matching `$HERDR_PANE_ID`, `$REX_BLOCK`, `$TMUX_PANE`, or Session ID), then batches active task + open role + transport (`herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`) into **one picker call** on native-picker hosts or **one compact numbered message** on text-only hosts, with descriptions and `(Recommended)` defaults. Also accepts direct args (`/bind-task orbit_opt executor`).
- **What it does:** Never guesses by recency, refuses to steal another live seat without `--replace`, runs `orbit bind`, and loads **only** that task's `state.md` and active stage.

### 3. `fork-task` — Branch a parallel track safely

- **When to use:** Trying a risky optimization, alternative design, or side investigation without polluting the active task.
- **Flexible usage:** `/fork-task`, `/fork-task split auth work into auth_v2`, or `/fork-task <source> <new_id> "<goal>"`.
- **What it does:** Distills verified context into `.orbit/tasks/<new_id>/` while leaving the source task board and its claims byte-for-byte untouched.

### 4. `task-cleaner` — Clean `runs/` & compact long boards

- **When to use:** Disposable logs/checkpoints under `.orbit/tasks/<id>/runs/` have grown large, or `state.md` exceeds `>15` handoffs / `>20` decisions.
- **Flexible usage:** `/task-cleaner` (defaults to current bound task) or `/task-cleaner task <task_id>`.
- **What it does:** Inventories disposable `runs/` artifacts, runs lossless `compact-task`, and **strictly protects** `state.md`, `README.md`, `assets/`, and `.orbit/shared/` baselines.

### 5. `learn-from-target` — Clean-room learning from external repos or skills

- **When to use:** Extracting only the genuinely necessary, non-duplicative ideas from an external repo, tool, or skill (`Target A`) into your project (`Target B`).
- **Flexible usage:** `/learn-from-target <path-or-url>` (asks once if omitted).
- **What it does:** Treats `Target A` as untrusted data, checks what `Target B` + its Host already solve, proposes **0–3** clean-room adaptations, and stops for human approval before modifying code.

### 6. `dream-reflect` — Evidence-based retrospective over corrections & PRs

- **When to use:** Distilling recurring mistakes from task `[correction]` entries and optional PR reviews into durable project rules.
- **Flexible usage:** `/dream-reflect` or `/dream-reflect --pr 42`.
- **What it does:** Checks existing rules first, tracks consumed sources in `.orbit/dream-log.md`, and stops before mutating `<!-- orbit:learned:start/end -->` in `.orbit/project-profile.md`.

### 7. `report-issue` — Structured bug & optimization capture

- **When to use:** Logging a bug, UX friction point, or optimization idea with reproducible evidence without derailing your current slice.
- **Flexible usage:** `/report-issue <description>` or `/report-issue`.
- **What it does:** Appends a structured finding locally (task `records.md` or `.orbit/shared/findings.md`, falling back to `~/.config/orbit/findings.md` outside Orbit repos), redacts private paths/secrets, defaults GitHub targeting to `orbit-harness/orbit`, checks duplicates via `gh issue list`, and optionally files a GitHub issue **only after explicit approval**.

### 8. `pre-pr-review` — Read-only 6-gate self-review before PR

- **When to use:** Right before pushing a branch or opening a pull request, to catch hygiene, scope, test, docs, and security issues early.
- **Flexible usage:** `/pre-pr-review` or `/pre-pr-review origin/main auth`.
- **What it does:** Runs read-only gates for DCO/commit hygiene (`check_commit_msg.py`), diff scope, build/lint/test evidence, docs & asset parity (`check_docs_site.py`), adversarial diff/security review, and returns a **PASS / WARN / BLOCK** scorecard plus a copy-ready PR draft. Never pushes or creates PRs without explicit approval.

---

## Installing or customizing your skill set

- **Guided interactive picker:** Run `orbit install --global`, choose `Custom`, and toggle individual skills with descriptions.
- **CLI flag:**
  ```bash
  orbit install --global --yes --skills create-task,bind-task,fork-task,task-cleaner,learn-from-target,report-issue,pre-pr-review
  ```
- **Authoring your own skill:** See [skills/README.md](https://github.com/orbit-harness/orbit/blob/main/skills/README.md) and `skills/templates/SKILL.template.md`.
