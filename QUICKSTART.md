# Orbit Quick Start

[English](QUICKSTART.md) | [简体中文](QUICKSTART.zh-CN.md) | [README](README.md) | [Install](INSTALL.md) | [TUI Guide](docs/guides/tui.md) | [ACP Always-On](docs/guides/acp-always-on.md) | [Worked Examples](examples/README.md)

A 5-minute walkthrough to go from zero to running **Orbit v0.3.3** — single-binary CLI, native 4-tab `orbit tui`, model-tiered Cowork, and optional ACP `always-on` wake-ups.

---

## Step 1 — Install & Initialize (1 minute)

```bash
# 1. Install the SHA256SUMS-verified single binary (macOS / Linux):
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.3
# Or: brew install orbit-harness/tap/orbit   |   cargo binstall orbit-cli

# 2. Run the guided EN/ZH interactive installer (Language -> Profile/Skills -> Harnesses -> UI):
orbit install --global
# Non-interactive shortcut: orbit install --global --yes --profile full

# 3. Initialize your project repository (~1 second, worktree-aware):
cd /path/to/your-repo
orbit init                           # add --vendor if you also want standalone Python coord.py
```

Reload rules/skills in your harness (**Pi:** `/reload` + `/trust`; **Antigravity:** `/skills reload`; **Codex CLI / Claude Code:** start a **fresh session**), then open a **fresh session** so setup chatter stays out of your working context.

---

## Step 2 — 60-Second Mental Model

Orbit keeps agent context small by storing state locally and loading **only the task you select**:

| Concept | What it is | Where it lives |
|---|---|---|
| **Task** | One folder holding overview, live board, stages, durable assets, and runs. | `.orbit/tasks/<id>/README.md` & `.orbit/tasks/<id>/state.md` |
| **Stage** | Optional plan/review file for multi-step tasks (skip for small/`solo` tasks). | `.orbit/tasks/<id>/stages/NN_*.md` |
| **Cowork (default) vs Solo** | **Cowork:** `Planner` + `Executor` (+ optional `Reviewer`).<br>**Solo (opt-in):** single session owns the task end-to-end. | `Mode: cowork` or `Mode: solo` in `state.md` |
| **Shared & Claims** | Atomic locks on GPUs/ports/scratch plus reusable eval scripts & baselines. | `.orbit/shared/README.md` (`orbit claim` / `coord.py`) |

---

## Step 3 — Everyday Workflows

### A. Solo task (1 session, zero role ceremony)

```text
Start a solo task `fix_retry_timeout` to cap HTTP retries at 3s and add a regression test.
```

*(Or create/rebind anytime with `/create-task` or `/bind-task fix_retry_timeout solo`.)* Sets `Mode: solo`, tracks concise decisions/milestones, still supports `orbit claim` for shared resources, and can escalate to `cowork` anytime.

### B. Model-tiered Cowork across 2 sessions (complex / GPU work)

> **Recommended model pairing:**
> - **Planner → high-reasoning / high-thinking model:** owns scope, architecture, core/tricky code, Planner-owned acceptance checks, and independently audits Executor diffs and raw outputs (never taking summaries at face value).
> - **Executor → faster, lower-cost / low-thinking model:** executes bounded slices, runs iterative test/benchmark loops under `runs/`, and reports raw evidence back.
> - **Reviewer (optional):** independent second model for risky diffs.

1. **Terminal A (Planner):** `"Start task startup_latency as Planner to cut cold-start load time below 12s."` → aligns plan, adds acceptance check, runs `orbit handoff`.
2. **Terminal B (Executor):** `/bind-task startup_latency executor` *(Codex: `$bind-task`)* → reads only `tasks/startup_latency/state.md` (+ active stage), acquires GPU/ports via `orbit claim`, runs tests, hands evidence back (`State: review`).
3. **Terminal A (Planner):** independently verifies diffs & raw logs, updates `tasks/startup_latency/README.md`, releases claims, and closes the task.

### C. Seamless session resume (or cross-harness handoff)

Context full or switching harnesses? Check status and rebind in two lines:

```bash
orbit status --format text
# (Vendored Python fallback: python3 .orbit/tools/coord.py status --format text)
```

```text
/bind-task startup_latency planner
```

---

## Step 4 — Launch the Native Terminal Cockpit (`orbit tui`)

Run `orbit tui` in any Orbit repo (pure Rust Ratatui — zero Neovim needed, SSH-friendly):

```bash
orbit tui                       # default theme matches your terminal (`--theme gray|dark|light`)
orbit tui --ascii               # pure ASCII borders & symbols for minimal/SSH terminals
ORBIT_LANG=zh orbit tui         # switch UI chrome to Chinese (or set during `orbit install --global`)
```

- **`1 Board`** — Active/closed task rail (`stages/` progress badges), rendered `state.md`/stage Markdown, live Role Seat Roster (syncs active `working`/`idle` status in real time), Pending Decision Cards (`a`), and `l` live log tail.
- **`2 Live`** — Real-time ACP transcript viewer: `Single` / `Merged` (`m`), show/hide `[THOUGHT]` rail (`v`), fold/unfold tool calls (`t`), auto-scroll (`f` / `End`), and inline `[PERM]` approvals (`a` / `y` / `n`).
- **`3 Files`** — Default-folded Git-badged workspace tree + rendered Markdown preview (`r` raw toggle, `f` fuzzy find, `F` grep, `V` then `h` quote line range into handoff).
- **`4 Diff`** — Side-by-Side Git diff (`v` toggle) with a clickable 6-layer diff bar (`Unstaged`, `Staged`, `Local`, `Unpushed`, `Branch`, `History`) and hunk navigation (`]c` / `[c`).
- **Actions anywhere:** `h` Handoff · `D` Decide · `S` Set-State · `p` copy pickup prompt (OSC 52) · `T` cycle theme · `Ctrl-P` Command Palette · `?` Help · `q` Quit.

See the full [TUI Cockpit Guide](docs/guides/tui.md).

---

## Step 5 — Optional ACP Always-On Wake-Ups

Want Planner ↔ Executor handoffs to wake bound sessions automatically without `tmux`?

```bash
orbit acp list --format text                         # inspect 14 supported ACP v1 harnesses
orbit acp use antigravity pi --format text           # save your preferred harnesses globally
orbit acp doctor --format text                       # probe ACP capabilities (zero LLM spend)
orbit trust add --root .                             # explicit trust opt-in for always-on
orbit bind --task startup_latency --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --replace
orbit mode --task startup_latency --by planner --execution always_on --acp-permissions workspace_auto
orbit daemon start --background --root .             # watch handoffs & stream to `orbit tui` Live tab
```

> **Current constraint:** ACP wakes run headless in the background and stream to `orbit tui` Tab `2` (`Live`) for monitoring and `[PERM]` approvals. When you want a direct interactive conversation with that agent after an ACP wake completes, re-enter its own session (e.g. `agy --resume <session_id>` or `pi --session <id>`).

See the full [ACP Always-On Guide](docs/guides/acp-always-on.md) and [Configuration Files](docs/reference/configuration.md).

---

## Step 6 — All Opt-in Skills

Install the skills you need via `orbit install --global` (full guide in [skills/README.md](skills/README.md) and [docs/guides/skills.md](docs/guides/skills.md)):

| Skill | Pi | Antigravity / Claude | Codex CLI | Purpose |
|---|---|---|---|---|
| `create-task` | `/skill:create-task` | `/create-task` | `$create-task` | Create a new task from natural language or zero args |
| `bind-task` | `/skill:bind-task` | `/bind-task` | `$bind-task` | Bind this session to an existing task & role (ACP-first) |
| `fork-task` | `/skill:fork-task` | `/fork-task` | `$fork-task` | Branch a parallel track while leaving origin untouched |
| `task-cleaner` | `/skill:task-cleaner` | `/task-cleaner` | `$task-cleaner` | Clean disposable `runs/` & run `compact-task` on long boards |
| `learn-from-target` | `/skill:learn-from-target` | `/learn-from-target` | `$learn-from-target` | Proposal-first synthesis from external repos/skills (standalone) |
| `dream-reflect` | `/skill:dream-reflect` | `/dream-reflect` | `$dream-reflect` | Evidence-based reflection over `[correction]`s & PR reviews |
| `report-issue` | `/skill:report-issue` | `/report-issue` | `$report-issue` | Log structured bugs/optimizations locally + optional GitHub issue |
| `pre-pr-review` | `/skill:pre-pr-review` | `/pre-pr-review` | `$pre-pr-review` | Read-only 6-gate self-review before pushing or opening a PR |

*Cross-task CLI checks (including `[STALE?]` claim hints): `orbit status --format text` or `python3 .orbit/tools/coord.py status --format text`; compact long handoffs with `python3 .orbit/tools/coord.py compact-task --task <id>`.*

---

## Five Common Pitfalls (Do / Don't)

| Don't | Do instead |
|---|---|
| Leave the task ambiguous and let the agent guess the newest board. | Name the task explicitly or run `/bind-task` to choose (or pick discussion-only). |
| Hand-edit claim rows in `shared/README.md` or delete `.orbit/.locks/*.lock`. | Always use `orbit claim`/`release` (or `coord.py`) with `--pid`/`--ttl` for `[STALE?]` hints; keep `.locks/` intact. |
| Create a linked Git worktree for every single task. | Stay in the current checkout for single-goal work; add a worktree (`orbit worktree`) only when parallel edits collide. |
| Cram two unrelated goals or two Planners onto one task board. | Keep one Planner per task and use `/fork-task` for parallel tracks or detours. |
| Forget to verify `trust.json` before enabling `always-on`. | Run `orbit trust add --root .` explicitly and monitor live runs in `orbit tui` Tab `2` (`Live`). |

---

## Next Steps

- [Use Cases & Recipes](docs/guides/use-cases.md) · [TUI Cockpit Guide](docs/guides/tui.md) · [ACP Always-On Guide](docs/guides/acp-always-on.md) · [Skills Guide](docs/guides/skills.md)
- Complete two-task worked example: [examples/README.md](examples/README.md) · Workflow rules: [orbit/WORKFLOW.md](orbit/WORKFLOW.md) · Protocol: [orbit/PROTOCOL.md](orbit/PROTOCOL.md)
