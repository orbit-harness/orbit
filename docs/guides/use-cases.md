# Use Cases & Recipes

Orbit scales smoothly with the size of the job — start with a 30-second Solo task, graduate to live same-session `auto-wake` Cowork inside **Herdr / Rex / tmux**, or run parallel worktrees and headless ACP loops.

---

## 1. First-time Solo task — quick bug fix or focused feature (1 session)

**Best when:** One agent can own design, implementation, and tests end-to-end, while you still want auditable decisions, clean resume across compaction, and TUI visibility.

```text
# Inside your coding-agent CLI (Antigravity / Claude Code; Pi: /skill:create-task; Codex: $create-task):
/create-task Cap HTTP retries at 3s and add a regression test
```

Pick **`solo`** in the 1-screen prompt (or create directly via `orbit init-task --task fix_retry_timeout --goal "Cap HTTP retries at 3s" --by solo --mode solo` and attach with `/bind-task fix_retry_timeout solo`).

- Records `Mode: solo` in `.orbit/tasks/fix_retry_timeout/state.md` and skips unnecessary `stages/` ceremony.
- Need a second pair of eyes or an Executor later? Switch seamlessly to `cowork` and run `/bind-task` in a second terminal on the exact same board.

---

## 2. Live same-session `auto-wake` Cowork — Herdr, Rex, or tmux (Recommended)

**Best when:** You want a frontier-model **Planner** (e.g. Antigravity / Claude Opus) and a faster, lower-cost **Executor** (e.g. Pi / Codex / Sonnet) to bounce slices back and forth automatically **inside your visible interactive terminal panes**, while you watch everything live and jump in anytime.

| Role | Recommended model tier | Owns |
|---|---|---|
| **Planner** | High-reasoning / high-thinking | Scope, stage plans, core code, Planner-owned acceptance checks, **independent verification** of real diffs & raw logs |
| **Executor** | Faster, lower-cost | Bounded slices, iterative build/test loops under `runs/`, raw evidence reporting |
| **Reviewer** *(optional)* | Independent second model | Extra audit of risky or security-sensitive diffs |

### Setup in 3 steps

- **Native all-in-one (`native_termd`, Recommended):** Launch `orbit tui`, press **`Enter`** on the startup prompt to start `orbitd + termd`, switch to **`2` (`Agents`)**, press **`N`** to create a `cowork` + `auto-wake` task, and press **`n`** twice to spawn & bind `planner` and `executor` directly inside `orbit tui` (`Enter` to type, `Ctrl+]` `Esc` back to navigation).
- **External multiplexer companion (Rex / Herdr / tmux):**
  1. **Pane A (Planner):** Run `/create-task <goal>` → confirm **`cowork`**, **`auto-wake`**, **`planner`**, and your terminal transport (**`herdr_pane`**, **`rex_block`**, or **`tmux_pane`**).
  2. **Pane B (Executor):** Run `/bind-task` → pick the task, **`executor`**, and the matching terminal transport (`herdr_pane` / `rex_block` / `tmux_pane`).
  3. **Pane C (Cockpit):** Open `orbit tui` and press **`Enter`** on the startup `orbitd Health Check` prompt to start `orbitd` in the background *(no separate `orbit daemon start` needed)*:
     ```bash
     orbit tui
     ```

### What you get live

- When Planner runs `orbit handoff --state ready --next "Executor: ..."`, `orbitd` injects the wake prompt directly into **Pane B**'s live session.
- When Executor finishes and runs `orbit handoff --state review --next "Planner: ..."`, `orbitd` wakes **Pane A** automatically for skeptical diff & log verification.
- In **`orbit tui`**, the Left Rail shows an animated `◐ working` spinner while a role runs, and **automatically flips to amber `→ review` under `NEEDS YOU`** whenever an agent pauses for command authorization (e.g. unsandboxed scripts) or a user choice.

![Guided multi-agent workspace in Rex with orbit tui, Pi Executor, Antigravity Planner, and orbitd auto-wake](../assets/display-case01-guided.png)

*Real-world example in Rex: `orbit tui` tracking 4 parallel tasks with `auto-wake` + `rex_block` seats alongside Pi (top-right) and Antigravity (bottom-right).*

---

## 3. Parallel multi-task & multi-executor with linked worktrees + claims

**Best when:** You run 2–4 tasks in parallel on the same repository, or multiple Executors share GPUs/ports on one machine.

1. **Give each parallel task one linked Git worktree + branch** (shared by that task's Planner and Executor—not a separate worktree for the Executor while the Planner stays on `main`; all linked worktrees automatically share one canonical `.orbit/` root):
   ```bash
   orbit worktree add ../myrepo-bugfix --branch fix/retry-timeout
   ```
2. **Acquire exclusive resource claims** before running GPU/port workloads (`--ttl` is in seconds, e.g. `14400` = 4h):
   ```bash
   orbit claim --task my_task --session executor/gpu-1 --resource gpu/0 --pid $$ --ttl 14400
   ```
3. **Monitor all parallel tasks at once in `orbit tui`:**
   - The Top Bar highlights your currently focused task pill (`◐ orbit_bug_fix`) without colliding with `Board  Live  Files  Diff`.
   - The Left Rail groups all tasks into **`NEEDS YOU`** vs **`ACTIVE`** with aligned right-hand status columns (`working`, `review`, `ready`).
4. **Release claims cleanly** when done (or press `x` on a claim in `orbit tui`):
   ```bash
   orbit release --task my_task --session executor/gpu-1 --claim <claim_id>
   ```

---

## 4. Headless Dual-ACP `auto-wake` — zero multiplexer needed

**Best when:** You want background Planner ↔ Executor handoffs over JSON-RPC **ACP v1** without opening terminal panes for each role, monitored and approved from `orbit tui` Tab `2` (`Live`).

!!! warning "ACP does not hot-load into an open interactive agent session"
    ACP wakes execute headlessly over JSON-RPC stdio — they **do not hot-load into an already-open interactive agent terminal**. Watch progress and answer `[PERM]` gates (`a`/`y`/`n`) in `orbit tui` Tab `2` (`Live`); whenever you want a direct interactive chat afterwards, enter/resume that agent's session (`agy --resume <id>`, `pi --session <id>`, etc.). If you prefer live wakes inside an open terminal chat, use **Recipe 2 (`herdr_pane` / `rex_block` / `tmux_pane`)** instead.

```bash
# 1. Create one linked worktree + branch per task (shared by Planner and Executor; shares canonical .orbit/)
orbit worktree add ../myrepo-task-a --branch task/my-task

# 2. Configure & verify ACP harnesses (zero LLM spend)
orbit acp use antigravity pi --format text
orbit acp doctor --format text

# 3. Bind both seats over ACP v1
orbit bind --task my_task --role planner --session planner/agy-acp \
  --harness antigravity --transport acp --latest --cwd ../myrepo-task-a --replace
orbit bind --task my_task --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --cwd ../myrepo-task-a --replace

# 4. Configure permission policy & 10-hop circuit breaker
orbit mode --task my_task \
  --execution auto-wake --acp-permissions workspace_auto --max-hops 10

# 5. Open orbit tui (press Enter on the startup prompt to start orbitd) & monitor in Tab 2 (Live)
orbit tui
```

---

## 5. Forking a risky detour without polluting the main task (`/fork-task`)

Need to test an alternative architecture or investigate a side bug without touching the active task board?

```text
/fork-task startup_latency alt_lazy_loader "Benchmark lazy module loading without touching main plan"
```

- Creates `.orbit/tasks/alt_lazy_loader/` with distilled context from `startup_latency`.
- Leaves `startup_latency/state.md` and its claims byte-for-byte untouched.

---

## 6. Clean session resume & cross-harness handoff (`/bind-task`)

Running low on context window, switching from Antigravity to Claude Code or Pi, or picking up the next morning?

1. Check active tasks in one line: `orbit status --format text`
2. Open a fresh session in **any** supported harness and run:
   ```text
   /bind-task
   ```
   *(Or jump directly with `/bind-task my_task planner`.)*
3. Orbit binds the fresh seat and loads **only** `ORBIT.md`, `tasks/my_task/state.md`, and the active stage — giving you a clean context window with full decision and handoff history.
