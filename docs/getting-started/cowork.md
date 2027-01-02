# Cowork (Multi-Agent)

**Cowork** pairs **two (or more) coding-agent sessions on the exact same task** — even across different models or harnesses (for example Antigravity as Planner + Pi or Codex CLI as Executor).

We recommend running Cowork in **`auto-wake`** mode (the default for new tasks; `always-on` accepted as alias, default budget `50` consecutive wakes) over **Orbit's built-in `native_termd` transport** (directly inside `orbit tui`'s `Agents` tab, zero external multiplexer required) — or over an external live terminal transport (**`herdr_pane`**, **`rex_block`**, or **`tmux_pane`**) if you prefer your own multiplexer splits.

---

## Why pair two roles on one task?

| Role | Recommended model tier | Responsibility |
|---|---|---|
| **Planner** | High-reasoning / high-thinking model | Scope, design, core/tricky code, acceptance tests, and **skeptical verification** of real diffs and raw test logs |
| **Executor** | Faster, lower-cost model | Bounded implementation slices, iterative build/test loops under `runs/`, and reporting raw evidence back |
| **Reviewer** *(optional)* | Independent second model | Extra audit on risky or security-sensitive diffs |
| **Tracker** *(optional)* | Fast / lightweight model | Monitor CI runs, PR checks, issues, and follow-up nudges (`orbit notify`) |
| **Custom `ROLE.md`** *(optional)* | Any matching model | Register repo/global/task roles via `orbit role register <id> --desc "..."` |

Any role can also hold **multiple concurrent seats** with `--slot <name>` (e.g. `executor:backend`, `executor:ui`, `reviewer:security`). Track module ownership via `orbit slice upsert --owner executor:backend --write-scope "crates/api/**"`, transfer `Next` with `orbit handoff --to <seat>`, send non-blocking alerts with `orbit notify --to <seat>`, and retire finished seats safely with `orbit seat retire`.

All roles share `.orbit/tasks/<id>/state.md` as their single source of truth — zero manual transcript copy-paste and zero sibling-task noise.

---

## Pick your wake transport

| Transport | How wakes work | Best when |
|---|---|---|
| **`native_termd`** *(Built-in `orbit termd` — Recommended)* | **Embedded interactive terminal inside `orbit tui`.** Spawn & switch between Planner, Executor, and Reviewer terminals right in Tab `2` (`Agents`); zero `tmux`/`Herdr`/`Rex` setup and persistent across `orbit tui` restarts. | You want one clean terminal window hosting `Board`, embedded `Agents`, `Files`, and `Diff` with zero external multiplexer dependencies. |
| **`herdr_pane`** *(Herdr)*<br>**`rex_block`** *(Rex)*<br>**`tmux_pane`** *(tmux)* | **Live same-session external pane wake.** `orbitd` injects the wake message straight into your open external multiplexer pane. | You already live in Herdr, Rex, or tmux and want each agent in its own external split alongside `orbit tui`. |
| **`acp`** *(ACP v1)* | **Headless JSON-RPC wake.** Runs in the background and streams to `orbit tui` Tab `2` (`Agents`); no terminal pane required. | Headless / background automation without keeping interactive terminals per role. |
| **`external_card`** *(or `--execution manual`)* | **Manual handoff only.** No daemon needed. | You prefer switching panes and prompting each role yourself. |

!!! warning "ACP does not hot-load into an open interactive agent session"
    An **`acp`** wake executes headlessly over JSON-RPC stdio — it **does not hot-load into an already-open interactive agent terminal**. Monitor ACP turns in `orbit tui` Tab `2` (`Agents`), and resume the agent's own session (`agy --resume <id>`, `pi --session <id>`, etc.) whenever you want to converse interactively afterwards. For live interactive terminals, choose **`native_termd`** (built-in) or **`herdr_pane`** / **`rex_block`** / **`tmux_pane`**.

---

## Option A (Recommended): All-in-one Cowork inside `orbit tui` (`native_termd`)

Zero external terminal multiplexer required — run everything inside **one `orbit tui` window**:

### Step 1 — Launch `orbit tui` and start `orbitd + termd`

```bash
cd /path/to/your-repo && orbit tui
```

Press **`Enter`** on the startup **`orbitd & termd Health Check`** modal to start both `orbitd` and `orbit-termd` in the background (and `Enter` on **Workspace Init** if the repo isn't initialized yet).

### Step 2 — Create the task & spawn Planner + Executor (`n`)

1. Press **`n`** on `Board` (or press **`2`** to open `Agents` → **`N`**) to create `startup_latency` (`cowork`, `auto-wake`).
2. In Tab **`2` (`Agents`)**, press **`n`** (**Spawn & Bind Agent**) to launch **`planner`** (e.g. `antigravity` or `claude-code`).
3. Press **`Ctrl+]` then `Esc`** to return from Terminal Passthrough to Navigation, press **`n`** again, and spawn **`executor`** (e.g. `pi` or `codex`) — optionally spawn **`reviewer`** too!
4. Jump between roles in the left tree with **`↑`/`↓`** + **`Enter`** (or click any seat), press **`Enter`** / **`Ctrl+]`** / click the terminal to type, and **`Ctrl+]` `Esc`** → **`Tab`** to hop back to the left sidebar.

*What you should see:* Both `planner` and `executor` live inside `Agents` and listed on `Board` with `● termd`, and **`● orbitd · ● termd · auto-wake 0/50`** in the bottom-left status bar.

*(CLI equivalent for spawning native `termd` seats directly:)*

```bash
orbit init-task --task startup_latency --goal "Cut cold-start load time below 12s" --by planner --mode cowork
orbit bind --task startup_latency --role planner --transport native_termd --harness antigravity --new-session
orbit bind --task startup_latency --role executor --transport native_termd --harness pi --new-session
```

---

## Option B: External multiplexer Cowork (Herdr, Rex, or tmux)

Prefer keeping separate panes in **Herdr, Rex, or tmux**? Open **3 panes**:

- **Pane A:** Planner agent (e.g. Antigravity or Claude Code)
- **Pane B:** Executor agent (e.g. Pi or Codex CLI)
- **Pane C *(optional)*:** `orbit tui` side-pane cockpit

### Step 1 — Create & bind the Planner in Pane A (`/create-task`)

=== "Guided skill (Recommended)"

    In **Pane A**, run:

    ```text
    /create-task Cut cold-start load time below 12s
    ```

    *(Pi: `/skill:create-task` · Codex CLI: `$create-task`.)*

    In the 1-screen picker, confirm:

    - **Mode:** `cowork (Recommended)`
    - **Wake:** `auto-wake (Recommended)` *(works directly without `trust.json`)*
    - **Role:** `planner (Recommended)`
    - **Transport:** your active terminal transport (`herdr_pane`, `rex_block`, or `tmux_pane`)

    Orbit creates `.orbit/tasks/startup_latency/` and binds Pane A as `planner` in one step.

=== "Direct CLI"

    ```bash
    orbit init-task --task startup_latency --goal "Cut cold-start load time below 12s" --by planner --mode cowork
    orbit bind --task startup_latency --role planner --session planner/agy-live \
      --harness antigravity --transport rex_block
    ```

    *(Replace `rex_block` with `herdr_pane` or `tmux_pane`; Orbit auto-reads `$HERDR_PANE_ID`, `$REX_BLOCK`, or `$TMUX_PANE`.)*

### Step 2 — Bind the Executor in Pane B (`/bind-task`)

In **Pane B** (your faster Executor agent), run **`/bind-task`**:

=== "Guided skill (Recommended)"

    ```text
    /bind-task
    ```

    *(Pi: `/skill:bind-task` · Codex CLI: `$bind-task`.)*

    Select **`startup_latency` → `executor` → your terminal transport** (`herdr_pane` / `rex_block` / `tmux_pane`). Orbit checks whether Pane B is already bound to another task first and loads **only** `ORBIT.md`, `startup_latency/state.md`, and the active stage.

=== "Direct CLI"

    ```bash
    orbit bind --task startup_latency --role executor --session executor/pi-live \
      --harness pi --transport rex_block
    ```

### Step 3 — Open `orbit tui` in Pane C (checks & starts `orbitd`)

```bash
orbit tui
```

If `orbitd` isn't running yet, press **`Enter`** on the startup Health Check dialog to launch it in the background *(headless setups without `orbit tui` can run `orbit daemon start --background --root .`)*.

*What you should see:* `startup_latency` on the Board with **both** seats bound (`planner` + `executor`), and **`● orbitd · ● termd · auto-wake 0/50`** in the bottom-left status bar.

---

## Step 4 — Watch the automatic Planner ↔ Executor handoff loop

1. **Planner plans & hands off (Pane A):** After writing the plan and acceptance check (e.g. `stages/01_lazy_load.md`), Planner calls:
   ```bash
   orbit handoff --task startup_latency --by planner --state ready \
     --next "Executor: implement lazy config load and run pytest tests/test_startup.py" \
     --msg "Plan and acceptance check ready in stages/01_lazy_load.md"
   ```
   **What happens automatically:** `orbitd` sees `auto-wake` (`always_on`) + bound `executor` seat and injects the wake prompt straight into **Pane B**!
2. **Executor implements & hands back (Pane B):** Executor wakes up live in Pane B, implements the slice, runs the acceptance test, and hands raw evidence back:
   ```bash
   orbit handoff --task startup_latency --by executor --state review \
     --next "Planner: audit git diff and pytest output" \
     --msg "Implemented lazy config load; pytest tests/test_startup.py passed (12/12, cold start 8.4s)"
   ```
   **What happens automatically:** `orbitd` wakes **Pane A** (Planner) so it can inspect the real `git diff` and test logs immediately!
3. **Planner audits independently & wraps up (Pane A):** Planner reviews the actual diff (never trusting summaries blindly), logs approved decisions via `orbit decide`, and either dispatches the next slice or marks the task `done`.

!!! tip "Loop safety built in"
    Every `auto-wake` task enforces a `max_hops` circuit breaker (default `50` consecutive agent-to-agent wakes; customizable via `orbit mode --max-hops <1..100>`) so runaway loops stop cleanly for human review. Human check-ins reset `hop_count` to `0`.

---

## Prefer manual handoffs?

You can disable automatic waking on any task (no daemon needed):

- Pick **`manual`** in `/create-task`, pass `--execution manual` to `orbit init-task`, or press **`M`** (or click `auto-wake` in the bottom-left bar) inside `orbit tui` to toggle between `auto-wake` and `manual` anytime.

---

## Switching sessions or harnesses mid-task

Context window getting full? Close the chat, open a fresh session in **any** supported harness, and rebind with `/bind-task` (it prompts before unbinding if needed and restores clean task context from `state.md`).

---

## Next steps

- Learn all 4 cockpit views (`Board`, `Agents`, `Files`, `Diff`): [Terminal Cockpit (`orbit tui`)](../guides/tui.md)
- Explore parallel worktrees, GPU/port claims, and headless Dual-ACP: [Use Cases & Recipes](../guides/use-cases.md)
- Deep dive into ACP v1 adapters, models, and permission policies: [ACP Always-On Wake-Ups](../guides/acp-always-on.md)
