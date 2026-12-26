# Cowork (Multi-Agent)

Once you've completed a [First Task](first-task.md) in `solo` mode, **Cowork** lets **two (or more) agent sessions collaborate on the same task** — even across different models or harnesses (for example Antigravity as Planner + Pi or Codex as Executor).

This page uses **manual handoffs** (zero daemon, zero `trust.json`, zero `always-on` setup).

---

## Why pair two roles on one task?

| Role | Recommended model tier | Responsibility |
|---|---|---|
| **Planner** | High-reasoning / high-thinking model | Scope, design, core/tricky code, acceptance tests, and **skeptical verification** of real code diffs and raw logs |
| **Executor** | Faster, lower-cost model | Bounded implementation slices, iterative build/test loops under `runs/`, and reporting raw evidence back |
| **Reviewer** *(optional)* | Independent second model | Extra audit on risky or security-sensitive diffs |

Both sessions share the exact same task folder (`.orbit/tasks/<id>/state.md`) as their working unit — neither session needs to paste giant chat transcripts into the other.

---

## Step 1 — Cold-start a `cowork` task in Terminal A (`/create-task`)

Open **Terminal A** with your high-reasoning Planner agent and run:

=== "Guided skill (Recommended)"

    ```text
    /create-task Cut cold-start load time below 12s
    ```

    Pick **`cowork (Recommended)` → `planner (Recommended)` → your transport** (`herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`) in one choice screen. Orbit creates `.orbit/tasks/startup_latency/` and binds Terminal A as `planner` in a single step!

=== "Direct CLI"

    ```bash
    orbit init-task --task startup_latency --goal "Cut cold-start load time below 12s" --by planner --mode cowork
    ```

    Then bind Terminal A inside your Planner chat with `/bind-task startup_latency planner`.

*What this does:* Creates `.orbit/tasks/startup_latency/` with `Mode: cowork` so Planner and Executor roles are tracked explicitly on the board.

---

## Step 2 — Planner plans & hands off (Terminal A)

1. *(Skip if you already bound via `/create-task` above.)* Otherwise run `/bind-task startup_latency planner`.
2. Align on the plan and acceptance test command (for multi-step work, the Planner writes `.orbit/tasks/startup_latency/stages/01_<name>.md`).
3. Hand off the bounded slice to the Executor:
   ```bash
   orbit handoff --task startup_latency --by planner --state ready \
     --next "Executor: implement lazy config load and run pytest tests/test_startup.py" \
     --msg "Plan and acceptance check ready in stages/01_lazy_load.md"
   ```

*What `orbit handoff` does:* Atomically writes the new `State`, `Next` owner/action, and timestamped handoff log entry into `state.md`.

*What you should see:* `State: ready` and `Next: Executor: ...` on `orbit status --format text` (and live in `orbit tui`).

---

## Step 3 — Executor implements & hands back (Terminal B)

1. Open **Terminal B** with your faster Executor agent (same harness or a different one!) and bind to the Executor role using **`/bind-task`** (bare `/bind-task` opens the 1-screen picker, or pass arguments directly):
   ```text
   /bind-task startup_latency executor
   ```
   *(Pi: `/skill:bind-task startup_latency executor` · Codex CLI: `$bind-task startup_latency executor`.)*
2. The Executor reads **only** `ORBIT.md`, `.orbit/tasks/startup_latency/state.md`, and the active stage file — zero unrelated context.
3. After implementing the slice and running the acceptance tests, the Executor hands raw evidence back for review:
   ```bash
   orbit handoff --task startup_latency --by executor --state review \
     --next "Planner: audit git diff and pytest output" \
     --msg "Implemented lazy config load; pytest tests/test_startup.py passed (12/12, cold start 8.4s)"
   ```

*What you should see:* Task state flips to `review`, with `Next: Planner: ...`.

---

## Step 4 — Planner verifies independently & wraps up (Terminal A)

Back in **Terminal A** (or inside `orbit tui` Tab `4 Diff`):

1. Inspect the real `git diff` and raw test results — never accept a summary blindly.
2. Record key approved choices cleanly with `orbit decide`:
   ```bash
   orbit decide --task startup_latency --by planner --msg "Accepted lazy config load (8.4s cold start, 12/12 tests pass)"
   ```
3. Either hand back another slice (`--state ready`) or mark the task `done` (`orbit set-state --task startup_latency --state done --by planner`).

---

## Switching sessions or harnesses mid-task

Context window getting full? Close the chat, open a fresh session in **any** supported harness, and rebind:

```bash
orbit status --format text          # confirm task ID and current Next step
```

```text
/bind-task startup_latency planner       # picks up cleanly from state.md
```

---

## Optional next steps

- Want to review diffs, files, and board status visually? Open the [Terminal Cockpit (`orbit tui`)](../guides/tui.md).
- Want Planner ↔ Executor handoffs to wake each other automatically in the background without manual copy-paste? Explore [ACP Always-On Wake-Ups](../guides/acp-always-on.md).
- Juggling multiple parallel Executors on shared GPUs/ports or linked Git worktrees? See [Use Cases & Recipes](../guides/use-cases.md).
