# orbit Quick Start

[English](QUICKSTART.md) | [简体中文](QUICKSTART.zh-CN.md) | [README](README.md) | [Worked Examples](examples/README.md)

A 5-minute practical guide to using `orbit` day-to-day—how to think about it, what to
type, and how to avoid the most common pitfalls.

---

## 1. 60-Second Mental Model

`orbit` keeps agent context small by storing project state in plain Markdown files and
loading **only the task you select**:

| Concept | What it is | Where it lives |
|---|---|---|
| **Task** | One co-located folder holding the human summary, live state, stages, and run outputs. | `.orbit/tasks/<id>/README.md` (durable overview & deliverables)<br>`.orbit/tasks/<id>/state.md` (live board) |
| **Stage** | Optional detailed plan, review & deliverables file for multi-step tasks. Skip it for small or `solo` tasks. | `.orbit/tasks/<id>/stages/NN_*.md` |
| **Cowork (default) vs Solo** | **Cowork:** `Planner` + `Executor` (+ optional `Reviewer`) across sessions/models.<br>**Solo (opt-in):** one session owns a task end-to-end on its own traceable board. | Recorded as `Mode: cowork` or `Mode: solo` in `state.md` |
| **Shared & Claims** | Exclusive, all-or-nothing locks on GPUs/ports/scratch plus reusable eval scripts and golden baselines. | `.orbit/shared/README.md` (`coord.py` claims) + `shared/{scripts,baselines}/` |

---

## 2. Install & Start a Fresh Session

1. **Install into your repository:** Open your coding agent (`Pi`, `Antigravity`,
   `Codex CLI`, or `Claude Code`) in the target project and paste the **Setup prompt**
   from [README.md](README.md#give-this-prompt-to-your-agent).
2. **Reload skills/rules if needed:**
   - **Pi:** `/reload` (and `/trust` or `--approve` if prompted)
   - **Antigravity:** `/skills reload` (CLI) or **Customizations** (App/IDE)
   - **Codex CLI / Claude Code:** start a fresh session
3. **Open a fresh session for real work:** Starting a new chat after setup gives your
   agent a clean context window (no installation chatter) and guarantees the newly
   installed router and skills are active.

---

## 3. Six Everyday Workflows

### Workflow A — Solo Task (1 session, zero role ceremony)

Best for focused bug fixes, small features, or quick experiments where you don't need to
split Planner and Executor—yet still want a traceable board and safe `coord.py` claims.

**What you type:**

```text
Start a solo task `fix_retry_timeout` to cap HTTP retries at 3s and add a regression test.
```

*(Or bind an existing solo task directly with `/task fix_retry_timeout solo`.)*

**What happens:**
- The agent creates the task board with `Mode: solo` and `Owner: solo/<session>` (no empty
  `Executors` split, no stage file needed).
- It logs concise milestones and self-checks on the board and still uses `coord.py claim`
  if touching shared GPUs/ports.
- If the task grows bigger later, you can escalate to `cowork` anytime or branch via
  `/fork-task`.

---

### Workflow B — Cowork Across 2 Sessions (Default for Complex / GPU Work)

Best for infrastructure changes, performance tuning, or long test/benchmark runs where
splitting thinking from execution saves time and cost.

> **Recommended model pairing (quality, speed & cost balance):**
> - **Planner → high-reasoning model in high-thinking mode** (e.g., high-thinking
>   Gemini / Claude Opus / Codex reasoning models): assumes Executor may have narrower
>   comprehension and coding ability—collaborates with you on scope and architecture,
>   writes tricky/core code directly, sets Planner-owned acceptance checks, publishes
>   unambiguous plans, and treats Executor conclusions with reservation (independently
>   auditing actual code diffs and raw test/benchmark outputs before accepting).
> - **Executor → faster, lower-cost model or low-thinking mode** (e.g., DeepSeek / GLM /
>   Flash / low-thinking tiers): executes bounded implementation slices, runs iterative
>   build/test/benchmark loops quickly and cheaply, and reports logs/metrics back.
> - **Reviewer (optional) → independent second model** to audit risky diffs or core code.
>
> Roles are completely harness-agnostic—for example, Planner in Antigravity or Claude Code
> and Executor in Codex CLI or Pi share the exact same `.orbit/` store.

**Step 1 — Terminal A (Planner):**

```text
Start task `startup_latency` as Planner to cut cold-start load time below 12s without changing checkpoint format.
```

Planner aligns the plan with you, implements core code (if appropriate), adds/verifies
the acceptance test, and hands off via `coord.py handoff --print-prompt`.

**Step 2 — Terminal B (Executor):**

```text
/task startup_latency executor
```

*(In Codex CLI, invoke `$task`.)* Executor reads **only** `tasks/startup_latency/state.md`
(and the active stage if linked), claims GPU/ports atomically via `coord.py claim`, runs
benchmarks/tests under `tasks/startup_latency/runs/`, releases claims when jobs exit, and
hands evidence back (`State: review`).

**Step 3 — Terminal A (Planner):**
Ask Planner to independently audit Executor's actual code diff, test checks, and raw
outputs (not just Executor's summary), accept (or request revisions), finalize
`.orbit/tasks/startup_latency/README.md`, and run `coord.py close-task`.

---

### Workflow C — Seamless Session Resume (or Cross-Harness Handoff)

Context window full? Session crashed? Switching from one harness/model to another?

1. Open a fresh session and check active work in one read-only shot:
   ```bash
   python3 .orbit/tools/coord.py status --format text
   ```
2. Bind the new session to the task:
   ```text
   /task startup_latency planner
   ```
   *(Or `/task fix_retry_timeout solo` for a solo task.)*

Because the board stores the current `State`, `Next` action, key `Decisions`, tested Git
revision, and evidence log paths, the new session picks up immediately—no re-explaining
history.

---

### Workflow D — Fork a Task Cleanly (`/fork-task`)

Discovered a separate bug, a risky alternative design, or want a second Planner track
without polluting a clean, converging task?

```text
/fork-task startup_latency startup_latency_async "Prototype async prefetch without touching main loader"
```

- Runs `coord.py fork-task`, carrying over workspace info and distilled context (plus
  `--copy-decisions` when useful).
- **The origin task board, origin `README.md`, and active claims stay byte-for-byte
  untouched.**

---

### Workflow E — Close & Clean Up Safely

1. **Close (or consolidate on long runs):** Record the acceptance verdict, reproduction
   steps, and artifact disposition in `.orbit/tasks/<id>/README.md`, release any
   active claims, and let Planner/Owner run `coord.py close-task`. During long
   multi-sprint runs, run `coord.py compact-task --task <id>` whenever `handoff` warns
   about board growth (losslessly archives older handoffs to `history.md`), and schedule
   periodic consolidation/refactor stages (or `close-task` + `/fork-task` every 3–5
   stages) to keep shared entrypoints and test suites lean.
2. **Clean runs (explicit only):** When ready to reclaim disk space, invoke:
   ```text
   /task-cleaner task startup_latency
   ```
   Low-risk superseded/failed `runs/` folders are cleaned while protected items in
   `shared/` and durable `.orbit/tasks/<id>/README.md` archives are always preserved.

---

### Workflow F — Visual Multi-Task Triage & Diff Audit (`orbit-ui`)

Running several tasks or agents in parallel over SSH and want one terminal screen to read
boards, tail `runs/*.log`, and audit Git diffs without leaving your terminal?

1. **One-time setup (isolated via `NVIM_APPNAME=orbit`):**
   ```bash
   /path/to/orbit/ui/orbit-ui/bin/orbit-ui --install
   orbit-ui --sync
   # Optional: generate ~/.config/orbit/config.toml to customize defaults
   orbit-ui --init-config
   ```
2. **Open the cockpit in any orbit project:**
   ```bash
   orbit-ui                 # or `orbit-ui --popup` inside tmux >= 3.2
   ```
3. **Inspect & act in Viewer-First mode:**
   - **Left rail:** Jump straight to **Needs you** (`blocked`/`review`) tasks, fold/unfold
     task folders and `stages/` with `<CR>` or `<Space>`, and press `l` to auto-tail `runs/*.log`.
   - **Top bar (`1` / `2` / `3` or `<Space>1/2/3` from any pane):** Switch between
     **`[Board]`** (rendered Markdown), **`[Files]`** (left Project File Tree of all
     workspace files with `M`/`?` git badges, `f` fuzzy find, `F` grep), and **`[Diff]`**
     (`diffview.nvim` side-by-side diff, folded to changed hunks by default—press `z` for
     full file, `]c`/`[c` for hunks).
   - **Actions:** Press `h` for a floating Markdown `handoff`, `p` to copy the task's pickup
     prompt over OSC 52, `<Ctrl-p>` for the command palette, and `q` to quit cleanly.

---

## 4. Command Cheat Sheet

| Action | Pi | Antigravity | Codex CLI | Claude Code |
|---|---|---|---|---|
| Bind task & role/solo | `/task [id] [role\|solo]` | `/task [id] [role\|solo]` | `$task` | `/task [id] [role\|solo]` |
| Fork task cleanly | `/skill:fork-task` | `/fork-task` | `$fork-task` | `/fork-task` |
| Clean runs & compact board | `/skill:task-cleaner` | `/task-cleaner` | `$task-cleaner` | `/task-cleaner` |
| Synthesize external skill/repo into repo | `/skill:learn-from-target` | `/learn-from-target` | `$learn-from-target` | `/learn-from-target` |
| Evidence-based reflection on tasks & PRs | `/skill:dream-reflect` | `/dream-reflect` | `$dream-reflect` | `/dream-reflect` |
| Audit & update Orbit | `/skill:update-orbit` | `/update-orbit` | `$update-orbit` | `/update-orbit` |
| Cross-task status dashboard (with advisory `[STALE?]` hints) | `python3 .orbit/tools/coord.py status --format text` | same | same | same |
| Archive excess handoffs losslessly | `python3 .orbit/tools/coord.py compact-task --task <id>` | same | same | same |
| Launch isolated Neovim cockpit (`orbit-ui`) | `orbit-ui` (or `orbit-ui --popup` in `tmux >= 3.2`) | same | same | same |

---

## 5. Five Common Pitfalls (Do / Don't)

| Don't | Do instead |
|---|---|
| Leave the task ambiguous and let the agent guess the most recently edited board. | Name the task explicitly or run `/task` to pick from active tasks (or choose discussion-only). |
| Hand-edit claim rows in `shared/README.md` or delete `.orbit/.locks/*.lock`. | Always use `coord.py claim` / `annotate` / `release` (pass `--pid` / `--ttl` so `coord.py status` flags dead/aged claims as `[STALE?]`); lock files are persistent by design. |
| Create a linked Git worktree for every task by default. | Stay in the current checkout for single-goal work; use a linked worktree only when parallel edits collide (note: editable `.venv` installs are not isolated across worktrees). |
| Cram two unrelated goals or two Planners onto one task board. | Keep one Planner per task and use `/fork-task` (or a second task) for parallel planning or detours. |
| Expect `git pull` in your `orbit` clone to update adopting projects. | Run `/update-orbit` (or the [Update prompt](README.md#update-an-installation) on older installs) so local customizations and live boards are preserved safely. |

---

## Next Steps

- Browse a complete two-task example with populated files: [examples/README.md](examples/README.md)
- Read the full on-demand workflow rules: [orbit/WORKFLOW.md](orbit/WORKFLOW.md)
- Check `coord.py` CLI flags and exit codes: [orbit/tools/README.md](orbit/tools/README.md)
