# Quick Start

Go from zero to running **Orbit v0.3.1** in 5 minutes — from a single-session Solo task to model-tiered Cowork, the native 4-tab `orbit tui`, and optional ACP `always-on` wake-ups.

---

## 1. Install & initialize

```bash
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
orbit install --global
cd /path/to/your-repo && orbit init
```

Reload your harness rules/skills and open a **fresh session**.

---

## 2. 60-second mental model

Orbit keeps context small by persisting state in `.orbit/` and loading **only the selected task**:

| Concept | Purpose | Path |
|---|---|---|
| **Task** | Self-contained workspace: live board, durable overview, stages, assets, runs. | `.orbit/tasks/<id>/{state.md,README.md}` |
| **Stage** | Multi-step plan, acceptance checks, and review findings (optional for small/solo tasks). | `.orbit/tasks/<id>/stages/NN_*.md` |
| **Cowork vs. Solo** | **Cowork (default):** Planner + Executor (+ optional Reviewer).<br>**Solo (opt-in):** single session owns the task end-to-end. | `Mode: cowork` or `Mode: solo` in `state.md` |
| **Shared & Claims** | Atomic locks on GPUs, ports, or scratch dirs plus reusable eval scripts/baselines. | `.orbit/shared/README.md` |

---

## 3. Run your first task

=== "Solo task (1 session)"

    Ask your agent directly:

    ```text
    Start a solo task `fix_retry_timeout` to cap HTTP retries at 3s and add a regression test.
    ```

    Orbit sets `Mode: solo`, tracks decisions and handoffs concisely, still supports `orbit claim` for exclusive resources, and lets you escalate to `cowork` anytime.

=== "Model-tiered Cowork (2 sessions)"

    Pair a **high-reasoning Planner** (scope, design, core code, independent diff/log review) with a **faster, lower-cost Executor** (bounded slices and test loops):

    1. **Terminal A (Planner):**
       ```text
       Start task startup_latency as Planner to cut cold-start load time below 12s.
       ```
       The Planner aligns the plan, writes a Planner-owned acceptance check, and runs `orbit handoff`.
    2. **Terminal B (Executor):**
       ```text
       /task startup_latency executor
       ```
       *(Codex CLI: `$task startup_latency executor`.)* The Executor loads only `tasks/startup_latency/state.md` and the active stage, claims needed GPUs/ports via `orbit claim`, executes the slice, and hands raw evidence back (`State: review`).
    3. **Terminal A (Planner):**
       Independently audits the actual code diff and raw test logs, reconciles `README.md`, releases claims, and closes the task.

=== "Resume or switch harnesses"

    When context fills up or you switch tools (for example Antigravity → Pi or Claude Code → Codex):

    ```bash
    orbit status --format text
    ```

    Then in the new session:

    ```text
    /task startup_latency planner
    ```

---

## 4. Open the native TUI cockpit

```bash
orbit tui
```

- Press **`1` Board** to inspect active/closed tasks, `stages/` progress badges, live Role Seat Roster (`working`/`idle` synced in real time), and Pending Decision Cards (`a`).
- Press **`2` Live** to watch ACP agents stream thoughts (`v`), tool calls (`t`), and final prose in real time—and answer `[PERM]` permission prompts inline (`a`/`y`/`n`).
- Press **`3` Files** to browse the default-folded Git-badged tree and rendered Markdown (`r` toggles raw source, `V` then `h` quotes a line range into a handoff).
- Press **`4` Diff** to audit Side-by-Side Git diffs across 6 layers (`Unstaged`, `Staged`, `Local`, `Unpushed`, `Branch`, `History`).

See [Terminal Cockpit (`orbit tui`)](../guides/tui.md) for all shortcuts, themes, and mouse controls.

---

## 5. Enable optional ACP `always-on` wake-ups

```bash
orbit acp use antigravity pi --format text
orbit acp doctor --format text
orbit trust add --root .
orbit bind --task startup_latency --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --replace
orbit mode --task startup_latency --by planner --execution always_on --acp-permissions workspace_auto
orbit daemon start --background --root .
```

Now every `orbit handoff` automatically wakes the target role's bound ACP session and streams its progress live to `orbit tui` Tab `2` (`Live`).

---

## Five common pitfalls

| Don't | Do instead |
|---|---|
| Leave the task ambiguous and let an agent guess the newest board. | Name the task explicitly or run `/task` to select (or choose discussion-only). |
| Hand-edit claim rows in `shared/README.md` or delete `.orbit/.locks/*.lock`. | Use `orbit claim` / `orbit release` (with `--pid` / `--ttl`); leave `.locks/` intact. |
| Create a linked Git worktree for every task. | Stay in your current checkout for single-goal work; use `orbit worktree` only when parallel edits collide. |
| Mix two unrelated goals or two Planners on one board. | Keep one Planner per task and use `/fork-task` for parallel detours. |
| Expect `always-on` to work without trusting the repo. | Explicitly run `orbit trust add --root .` and verify with `orbit doctor`. |

---

## Next steps

- [Use Cases & Recipes](../guides/use-cases.md)
- [Terminal Cockpit (`orbit tui`)](../guides/tui.md)
- [ACP Always-On Wake-Ups](../guides/acp-always-on.md)
- [Skills Kit (7 Skills)](../guides/skills.md)
