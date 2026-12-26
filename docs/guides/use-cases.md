# Use Cases & Recipes

Orbit adapts to how heavy the job is—start with a single Solo session, scale up to cross-harness Planner + Executor cowork, or automate multi-hop wake-ups over ACP.

---

## 1. Solo task — bug fix or focused feature (1 session)

**Best when:** One agent can own design, implementation, and tests end-to-end, but you still want auditable decisions, resumable state across compaction, and shared GPU/port claims.

```text
# Inside your coding agent CLI (Antigravity / Claude Code; use /skill:create-task in Pi, $create-task in Codex):
/create-task fix HTTP retry timeout to 3s and add a regression test solo
```

*(Or create it directly from any shell with `orbit init-task --task fix_retry_timeout --goal "Cap HTTP retries at 3s and add regression test" --by solo --mode solo`, then attach via `/bind-task fix_retry_timeout solo`.)*

- Records `Mode: solo` in `.orbit/tasks/fix_retry_timeout/state.md`.
- Skips unnecessary `stages/` ceremony for small tasks.
- If the task grows complex mid-way, switch seamlessly to `cowork` and bring in an Executor on the exact same board.

---

## 2. Model-tiered Cowork — expensive reasoning + fast execution (2 sessions)

**Best when:** You want frontier-model architecture & code review without paying frontier-model latency and token costs for every test loop, lint fix, or boilerplate edit.

| Role | Recommended model tier | Owns |
|---|---|---|
| **Planner** | High-reasoning / high-thinking (e.g. Antigravity, Claude Opus, Codex high) | Scope, stage plans, core/complex code, Planner-owned acceptance checks, **independent verification** of Executor diffs and raw logs |
| **Executor** | Faster, lower-cost / low-thinking (e.g. Pi, Sonnet/Flash, Codex low) | Bounded slices, iterative build/test/benchmark runs under `runs/`, raw evidence reporting |
| **Reviewer** *(optional)* | Independent second model | Audit of risky diffs, security-sensitive changes, or disputed evidence |

### Workflow loop

1. **Planner** writes `.orbit/tasks/<id>/stages/NN_<name>.md` with explicit scope, files, and acceptance test command, then runs `orbit handoff --task <id> --by planner --state ready --next "Executor: implement slice ..."`.
2. **Executor** binds via `/bind-task <id> executor`, runs the slice, captures raw outputs, and runs `orbit handoff --task <id> --by executor --state review --next "Planner: audit diff and raw test logs"`.
3. **Planner** treats Executor summaries with reservation—inspects the real `git diff` and raw test results in `orbit tui` Tab `4` (`Diff`), verifies acceptance, and either requests fixes or closes the stage.

---

## 3. Dual-ACP Always-On Cowork — zero `tmux`, automatic wake-ups

**Best when:** You want Planner (e.g. Antigravity) and Executor (e.g. Pi in a separate linked Git worktree) to bounce slices back and forth automatically while you watch from `orbit tui` Tab `2` (`Live`).

```bash
# 1. Create an isolated linked worktree for the Executor (shares canonical .orbit/)
orbit worktree add --path ../myrepo-exec --branch task/exec

# 2. Configure & verify your ACP harnesses
orbit acp use antigravity pi --format text
orbit acp doctor --format text

# 3. Trust the repo & bind both seats over ACP v1
orbit trust add --root .
orbit bind --task my_task --role planner --session planner/agy-acp \
  --harness antigravity --transport acp --latest --replace
orbit bind --task my_task --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --cwd ../myrepo-exec --replace

# 4. Enable always-on with workspace_auto permissions & 10-hop circuit breaker
orbit mode --task my_task --by planner/agy-acp \
  --execution always_on --acp-permissions workspace_auto --max-hops 10

# 5. Start the background daemon & open the cockpit
orbit daemon start --background --root .
orbit tui
```

- When the Planner hands off to the Executor, `orbitd` wakes `executor/pi-acp` over JSON-RPC ACP `session/load` / `session/resume`.
- Read/edit/test commands inside the repo or linked worktree auto-approve under `workspace_auto`; sensitive operations (`git push`, destructive shell ops, external paths) raise an interactive `[PERM]` prompt in `orbit tui` (`a`/`y`/`n`).
- When the Executor finishes and hands back to the Planner, `orbitd` wakes `planner/agy-acp` automatically.
- Human check-ins reset `hop_count` to `0`, while runaway agent loops stop cleanly at `max_hops` (default `10`).
- **Interactive follow-up:** To have a direct conversation with a role after an ACP wake completes, resume that agent's own session (e.g. `agy --resume <session_id>` or `pi --session <id>`).

---

## 4. Parallel multi-executor & shared GPU/port claims

**Best when:** Two Executors run simultaneously on different slices or experiments on the same machine/cluster.

1. Use **linked Git worktrees** (`orbit worktree add`) only when parallel edits touch overlapping files; all linked worktrees automatically share one canonical `.orbit/` root.
2. Acquire exclusive resources before running jobs (`--ttl` is in seconds, e.g. `14400` = 4h):
   ```bash
   orbit claim --task my_task --session executor/gpu-1 --resource gpu/0 --pid $$ --ttl 14400
   ```
3. Check live occupancy and `[STALE?]` dead-PID/expired-TTL hints:
   ```bash
   orbit status --format text
   ```
4. Release claims cleanly when finished (or press `x` on a claim in `orbit tui`):
   ```bash
   orbit release --task my_task --session executor/gpu-1 --claim <claim_id>
   ```

---

## 5. Forking a risky detour without polluting the main task

Need to test an alternative architecture or investigate a side bug without losing the main task's state?

```text
/fork-task startup_latency alt_lazy_loader "Benchmark lazy module loading without touching main plan"
```

- Creates `.orbit/tasks/alt_lazy_loader/` with distilled context from `startup_latency`.
- Leaves `startup_latency/state.md` and its claims byte-for-byte untouched.

---

## 6. Clean session resume & cross-harness handoff

Running low on context window, switching from Antigravity to Claude Code, or resuming the next morning?

1. Check active tasks in one line: `orbit status --format text`
2. Open a fresh session in **any** supported harness and run:
   ```text
   /bind-task my_task planner
   ```
3. Orbit loads only `ORBIT.md`, `tasks/my_task/state.md`, and the active stage—giving the new session clean context with full decision and handoff history.
