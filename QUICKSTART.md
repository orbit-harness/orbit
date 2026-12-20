# Orbit Quick Start

[English](QUICKSTART.md) | [简体中文](QUICKSTART.zh-CN.md) | [README](README.md) | [Install](INSTALL.md) | [Worked Examples](examples/README.md)

A 5-minute modular walkthrough — start with **`orbit/` Core**, then opt into **`skills/`** and **`ui/orbit-ui/`** only when you need them.

---

## Step 1 — Start with `orbit/` Core (3 minutes)

### 60-second mental model

Orbit keeps agent context small by keeping all state in plain Markdown and loading **only the task you select**:

| Concept | What it is | Where it lives |
|---|---|---|
| **Task** | One folder holding overview, live board, stages, durable assets, and runs. | `.orbit/tasks/<id>/README.md` & `.orbit/tasks/<id>/state.md` |
| **Stage** | Optional plan/review file for multi-step tasks (skip for small/`solo` tasks). | `.orbit/tasks/<id>/stages/NN_*.md` |
| **Cowork (default) vs Solo** | **Cowork:** `Planner` + `Executor` (+ optional `Reviewer`).<br>**Solo (opt-in):** single session owns the task end-to-end. | `Mode: cowork` or `Mode: solo` in `state.md` |
| **Shared & Claims** | Atomic locks on GPUs/ports/scratch plus reusable eval scripts & baselines. | `.orbit/shared/README.md` (`coord.py` claims) |

### Install & open a fresh session

1. Paste the **Setup prompt** from [README.md](README.md#setup) into your agent (choose `core-only` or `core + selected skills`).
2. Reload rules/skills if required (**Pi:** `/reload` + `/trust`; **Antigravity:** `/skills reload`; **Codex CLI / Claude Code:** fresh session).
3. **Open a fresh session** for real project work so setup chatter stays out of your working context.

### Everyday core workflows

#### A. Solo task (1 session, zero role ceremony)

```text
Start a solo task `fix_retry_timeout` to cap HTTP retries at 3s and add a regression test.
```

*(Or rebind later with `/task fix_retry_timeout solo`.)* Uses `Mode: solo`, logs concise milestones, still acquires `coord.py claim` for shared resources, and can escalate to `cowork` anytime.

#### B. Model-tiered Cowork across 2 sessions (complex / GPU work)

> **Recommended model pairing:**
> - **Planner → high-reasoning / high-thinking model:** owns scope, architecture, core/tricky code, Planner-owned acceptance checks, and independently audits Executor diffs and raw outputs (never taking summaries at face value).
> - **Executor → faster, lower-cost / low-thinking model:** executes bounded slices, runs iterative test/benchmark loops under `runs/`, and reports raw evidence back.
> - **Reviewer (optional):** independent second model for risky diffs.

1. **Terminal A (Planner):** `"Start task startup_latency as Planner to cut cold-start load time below 12s."` → aligns plan, adds acceptance check, runs `coord.py handoff --print-prompt`.
2. **Terminal B (Executor):** `/task startup_latency executor` *(Codex: `$task`)* → reads only `tasks/startup_latency/state.md` (+ active stage), claims GPU/ports via `coord.py claim`, runs tests, hands evidence back (`State: review`).
3. **Terminal A (Planner):** independently verifies actual diffs & raw logs, updates `tasks/startup_latency/README.md`, releases claims, and runs `coord.py close-task`.

#### C. Seamless session resume (or cross-harness handoff)

Context full or switching harnesses? Check status and rebind in two lines:

```bash
python3 .orbit/tools/coord.py status --format text
```

```text
/task startup_latency planner
```

---

## Step 2 — Add Opt-in Skills (`skills/`, optional)

Install only the skills you want from [skills/README.md](skills/README.md) (`coord.py install-diff` tracks only opted-in skills):

- **Core lifecycle (`requires: orbit`):**
  - `/fork-task <src> <new> "<goal>"` — branch a parallel track or risky detour while keeping the origin board & claims byte-for-byte untouched.
  - `/task-cleaner task <id>` — explicitly clean low-risk disposable `runs/` scratch and compact excess handoffs (`coord.py compact-task`) while protecting `shared/` baselines and durable `README.md`/`assets/`.
  - `/update-orbit [source]` — thin delegator auditing & updating Orbit (or migrating legacy Blueberry `.coworkers/` → `.orbit/`).
- **Standalone / enhanced:**
  - `/learn-from-target <targetA> [targetB]` — proposal-first, necessity-gated synthesis of external skills/repos tailored to `.orbit/project-profile.md` (also works standalone without `.orbit/`).
  - `/dream-reflect [task_ids|--pr <num>]` — evidence-based reflection over task `[correction]`s & optional PR reviews using `.orbit/dream-log.md`.

### Cross-harness command cheat sheet

| Action | Pi | Antigravity | Codex CLI | Claude Code |
|---|---|---|---|---|
| Bind task & role/solo | `/task [id] [role\|solo]` | `/task [id] [role\|solo]` | `$task` | `/task [id] [role\|solo]` |
| Fork task cleanly | `/skill:fork-task` | `/fork-task` | `$fork-task` | `/fork-task` |
| Clean runs & compact board | `/skill:task-cleaner` | `/task-cleaner` | `$task-cleaner` | `/task-cleaner` |
| Synthesize external skill/repo | `/skill:learn-from-target` | `/learn-from-target` | `$learn-from-target` | `/learn-from-target` |
| Reflect on tasks & PRs | `/skill:dream-reflect` | `/dream-reflect` | `$dream-reflect` | `/dream-reflect` |
| Audit & update Orbit | `/skill:update-orbit` | `/update-orbit` | `$update-orbit` | `/update-orbit` |
| Cross-task status (with `[STALE?]` hints) | `python3 .orbit/tools/coord.py status --format text` | same | same | same |
| Compact excess handoffs | `python3 .orbit/tools/coord.py compact-task --task <id>` | same | same | same |
| Launch isolated cockpit (`orbit-ui`) | `orbit-ui` (or `orbit-ui --popup`) | same | same | same |

---

## Step 3 — Add Optional Terminal Cockpit (`ui/orbit-ui/`, optional)

Juggling several parallel agents over SSH? Install the zero-pollution Neovim `0.10+` cockpit ([ui/orbit-ui/README.md](ui/orbit-ui/README.md), isolated under `NVIM_APPNAME=orbit`):

```bash
/path/to/orbit/ui/orbit-ui/bin/orbit-ui --install   # or add --name orbit
orbit-ui --sync                                     # one-time pinned plugin install
orbit-ui --init-config                              # optional ~/.config/orbit/config.toml
```

Launch `orbit-ui` (or `orbit-ui --popup` inside `tmux >= 3.2`) in any Orbit project:
- Press **`1` / `2` / `3`** to switch **`[Board]`** (rendered Markdown), **`[Files]`** (git-badged tree, `f` fuzzy find, `F` grep), and **`[Diff]`** (side-by-side hunks, `z` full file).
- Press **`l`** to auto-tail `runs/*.log`, **`h`** for a CAS-safe floating `handoff`, **`p`** to copy the pickup prompt (OSC 52), **`<Ctrl-p>`** for the command palette, **`?`** for help, and **`q`** to quit.

---

## Five common pitfalls (Do / Don't)

| Don't | Do instead |
|---|---|
| Leave the task ambiguous and let the agent guess the newest board. | Name the task explicitly or run `/task` to choose (or pick discussion-only). |
| Hand-edit claim rows in `shared/README.md` or delete `.orbit/.locks/*.lock`. | Always use `coord.py claim`/`annotate`/`release` (with `--pid`/`--ttl` for `[STALE?]` hints); locks are persistent by design. |
| Create a linked Git worktree for every single task. | Stay in the current checkout for single-goal work; add a worktree only when parallel edits collide. |
| Cram two unrelated goals or two Planners onto one task board. | Keep one Planner per task and use `/fork-task` for parallel tracks or detours. |
| Expect `git pull` in your `orbit` clone to update adopting repos. | Run `/update-orbit` (or the [Update prompt](README.md#update-an-installation)) so local edits and live boards upgrade safely. |

---

## Next steps

- Complete two-task worked example: [examples/README.md](examples/README.md)
- On-demand workflow rules: [orbit/WORKFLOW.md](orbit/WORKFLOW.md) · Helper CLI: [orbit/tools/README.md](orbit/tools/README.md) · Protocol: [orbit/PROTOCOL.md](orbit/PROTOCOL.md)
