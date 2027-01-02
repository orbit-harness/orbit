# First Task

This guide walks you from a clean install to running your **first real task** with Orbit — using **`/create-task`** and **`/bind-task`** inside your coding agent, with **`auto-wake`** ready from day one. Prefer the shell-first route or working without skills? Follow the [CLI Workflow Guide](../guides/cli-workflow.md).

---

## Orbit terms in 60 seconds

Read these once; every term in Orbit maps to one concrete concept:

| Term | What it means |
|---|---|
| **`task`** | One folder (`.orbit/tasks/<id>/`) — Orbit's working unit for a single agent (`solo`) or multiple collaborating agents (`cowork`). |
| **`role`** | A registered role from `orbit role list`: built-ins `planner` (design, core code, audit), `executor` (bounded slices & tests), `reviewer` (audit), `tracker` (CI/issues/follow-ups), `solo` (end-to-end), plus custom 4-layer `ROLE.md` roles. |
| **`seat`** | A human-controlled agent session bound to a `(task, seat_key)` in `.orbit/sessions.json` — default `<role>` or multi-seat `<role>:<slot>` (e.g. `executor:backend`, `reviewer:security`). |
| **`handoff`** | Recording the current `State`, summary, and exact `Next` step onto `.orbit/tasks/<id>/state.md` via `orbit handoff`. |
| **`stage` & `slice`** | Optional structured breakdown for larger tasks: `stages/NN_*.md` holds the phase plan; `slice` tracks parallel sub-work and dependencies. |
| **`harness`** | The coding-agent CLI you run (Antigravity, Pi, Codex CLI, Claude Code, or any ACP v1 host). |
| **`transport`** | How Orbit wakes a bound seat on handoff: **built-in native terminal** (`native_termd`, embedded in `orbit tui` `Agents`), **external multiplexer** (`herdr_pane`, `rex_block`, `tmux_pane`), **headless ACP** (`acp`), or **manual** (`external_card`). |
| **`auto-wake` / `manual` & `orbitd`** | Task execution mode (**`auto-wake` is default**; `always-on` accepted as alias): the lightweight local daemon (`orbitd`) wakes the next bound role on `orbit handoff`; switch any task anytime via `orbit mode --task <id> --execution manual\|auto-wake` or by clicking the bottom-left bar in `orbit tui`. |
| **`worktree` & `claim`** | Optional tools for parallel work: linked Git worktrees isolate parallel branches while sharing one `.orbit/`; `claim` locks shared resources like a GPU or port. |

---

## Core mental model: one `task` = one working unit

Instead of pasting giant chat histories across sessions, Orbit keeps every piece of work inside one **`task`** (`.orbit/tasks/<id>/`):

- **1 task + 1 agent (`solo`):** One session owns goal, decisions, and verification end-to-end.
- **1 task + multiple agents (`cowork`, Recommended):** A high-reasoning **Planner** and faster **Executor** share the exact same task board (`state.md`) across models or harnesses — reading **only** that task, never sibling tasks.
- **Multiple tasks in parallel:** Run separate tasks side by side in their own worktrees and monitor all of them live in `orbit tui`.

---

## Choosing a wake transport (`native_termd`, external multiplexers, vs `acp`)

New tasks default to **`auto-wake`** (circuit-breaker budget: `50` consecutive wakes) so role handoffs wake automatically once `orbitd` is running (open `orbit tui` and press `Enter` on startup). Pick the transport that matches how you work:

| Transport | Experience | Best for |
|---|---|---|
| **`native_termd`** *(Built-in `orbit termd` — Recommended)* | **Zero-dependency embedded interactive terminal.** Spawn and interact with your agents directly inside `orbit tui` Tab `2` (`Agents`) — no `tmux`, `Herdr`, or `Rex` needed; sessions survive closing `orbit tui`. | Default single-terminal workflow & everyday `cowork`: one `orbit tui` window gives you `Board`, embedded `Agents`, `Files`, and `Diff`. |
| **`herdr_pane`** *(Herdr)*<br>**`rex_block`** *(Rex)*<br>**`tmux_pane`** *(tmux)* | **Live same-session external pane wake.** `orbitd` sends the wake directly into your already-open external multiplexer pane. | Users who prefer keeping each agent in its own external Herdr / Rex / tmux split alongside `orbit tui`. |
| **`acp`** *(ACP v1 JSON-RPC)* | **Headless background wake.** No terminal pane needed; stream progress & approve `[PERM]` gates in `orbit tui` Tab `2` (`Agents`). | Background / server-side runs where you don't want interactive terminal sessions for each role. |
| **`external_card`** *(or `--execution manual`)* | **Manual focus only.** Zero daemon; you switch panes and prompt each role yourself. | Trying Orbit with zero automation or restricted environments. |

!!! warning "Current `acp` limitation: no hot-loading into an open interactive session"
    When `orbitd` wakes a role over **`acp`**, the turn runs headlessly over JSON-RPC stdio and **does not hot-load into an already-open interactive agent terminal session**. You monitor it in `orbit tui` Tab `2` (`Agents`), and if you want to chat directly with that agent afterwards, you need to enter/resume that agent's own session (e.g. `agy --resume <id>`, `pi --session <id>`, `claude --resume <id>`).

    If you want live interactive terminals that you can watch and type into anytime, use **`native_termd`** (built-in) or **`herdr_pane`** / **`rex_block`** / **`tmux_pane`**.

---

## Step 1 — Install Orbit & reload your harness

Run the one-command installer — it verifies `SHA256SUMS`, installs `orbit`, and launches the interactive EN/ZH setup wizard (re-run `orbit install --global` anytime):

=== "macOS / Linux"

    ```bash
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Windows (PowerShell)"

    ```powershell
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

    *Note:* Installs `orbit.exe` to `%LOCALAPPDATA%\orbit\bin` and adds it to your User `PATH` automatically (open a new PowerShell window if `orbit` is not recognized yet).

*What you should see:* `✓ Orbit global install complete` (via the 1-confirm Recommended Setup wizard with auto-detected OS language) listing your configured harnesses, transports, and skills.

Now reload skills in your coding-agent harness so **`/create-task`** and **`/bind-task`** are available:

=== "Pi"

    Run `/reload` (and `/trust` if prompted for workspace skills), then open a fresh session.

=== "Antigravity"

    Run `/skills reload` (or refresh **Customizations**), then open a fresh session.

=== "Codex CLI"

    Start a **new Codex session** (verify with `/skills`).

=== "Claude Code"

    Start a **new Claude Code session** (verify with `/doctor prompt-audit`).

---

## Step 2 — Enter your project & launch `orbit tui` (or `orbit init`)

Right after installing, just `cd` into any Git repository **or** plain empty directory and start **`orbit tui`**:

```bash
cd /path/to/your-project
orbit tui
```

- If the folder is not initialized yet, `orbit tui` pops up a native **Workspace Init** dialog — press **`Enter`** to create `ORBIT.md` and `.orbit/` (automatically excluded from Git) in ~1 second.
- Next, `orbit tui` checks **`orbitd` & `termd`** health (1-key `Enter` to start both in the background), and on an empty board you can press **`n`** to create your first task directly — or press **`2`** (`Agents`) → **`n`** to spawn a native agent right inside `orbit tui`.

*Prefer CLI-only without opening `orbit tui` yet?* Run `orbit init` directly:

```bash
cd /path/to/your-project && orbit init
```

!!! note "Works with or without Git"
    You don't need `git init` to try Orbit. In a non-Git directory, either launch `orbit tui` (which offers to run `orbit init` for you) or run `orbit init` once before calling `orbit init-task`.

---

## Step 3 — Create your first task (inside `orbit tui` or via `/create-task`)

Choose whichever feels most natural — **all-in-one inside `orbit tui`** (`native_termd`, zero external multiplexer) or **inside an external agent pane** (`/create-task`):

=== "Inside `orbit tui` (`native_termd` — Recommended)"

    1. On an empty board press **`n`** (or press **`2`** → **`N`** in the `Agents` tab) to open **Create Task**.
    2. Enter your goal, confirm the auto-slugged `snake_case` ID, `cowork` (or `solo`), and `auto-wake`, then press **`Enter`**.
    3. In Tab **`2` (`Agents`)**, press **`n`** (**Spawn & Bind Agent**) to launch and bind your harness (`antigravity`, `pi`, `codex`, `claude-code`, `opencode`) directly inside `orbit tui` over `native_termd`.
    4. Press **`Enter`** (or click the terminal viewport) to type into the agent; press **`Ctrl+]` then `Esc`** to return to cockpit navigation, and **`Tab`** to switch between the left tree and the terminal.

=== "Guided skill (`/create-task`)"

    Invoke bare `/create-task` inside your coding agent (or pass your goal inline, e.g. `/create-task Add health check endpoint`):

    - **Antigravity / Claude Code:** `/create-task`
    - **Pi:** `/skill:create-task`
    - **Codex CLI:** `$create-task`

    **What happens in one guided pass:**

    1. **Workspace check:** If `orbit init` wasn't run yet, `/create-task` offers to initialize it first.
    2. **Goal & ID:** Asks for your goal *(skipped if given inline)* and derives a clean `snake_case` task ID.
    3. **One compact choice screen** *(native picker in Antigravity/Claude Code, or one numbered reply in Pi/Codex)*:
        - **Mode:** `cowork (Recommended)` or `solo`
        - **Wake:** `auto-wake (Recommended)` or `manual` *(works directly without `trust.json`)*
        - **Role:** `planner (Recommended)` / `executor` / `reviewer` / `tracker` / custom `ROLE.md` roles / `Skip binding` *(defaults to `solo` in `solo` mode; add `--slot <name>` for multi-seat `<role>:<slot>`)*
        - **Transport:** lists `native_termd` and your enabled terminal transports (`herdr_pane`, `rex_block`, `tmux_pane`) first, followed by `acp` and `external_card`
    4. **Atomic setup:** Creates `.orbit/tasks/<id>/state.md` and runs `orbit bind` for the role you chose (verifying the seat is bound via `orbit seats`).

=== "Interactive CLI (no skills needed)"

    Run bare `orbit init-task` in an interactive terminal to step through goal → editable task ID → `cowork`/`solo` → `auto-wake`/`manual` → optional immediate seat bind:

    ```bash
    orbit init-task
    ```

    For deterministic scripting or non-TTY pipelines, pass explicit flags (and spawn a native `termd` seat directly if desired):

    ```bash
    orbit init-task --task hello --goal "Make a small one-line improvement and verify it" --by planner --mode solo
    orbit bind --task hello --role solo --transport native_termd --harness pi --new-session
    ```

*What you should see:* Confirmation that `.orbit/tasks/<id>/state.md` was created with `State: ready` (plus your bound seat if you selected a role in `/create-task`).

---

## Step 4 — Bind another session or resume later with `/bind-task`

Whenever you open a **second terminal** (for an Executor), a **fresh chat** (after context fills up), or a **different harness**, attach it with **`/bind-task`**:

=== "Guided skill (Recommended)"

    - **Antigravity / Claude Code:** `/bind-task` *(or `/bind-task hello executor`)*
    - **Pi:** `/skill:bind-task`
    - **Codex CLI:** `$bind-task`

    **What happens:**

    1. **Checks if this pane is already bound** via `$HERDR_PANE_ID`, `$REX_BLOCK`, `$TMUX_PANE`, or Session ID — asks before unbinding so it never hijacks another task's seat.
    2. **One choice screen:** Pick the active task, role (built-ins + custom from `orbit role list`, optional `--slot <name>` for multi-seat), and transport (`herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`).
    3. **Selective load:** Binds the seat and reads **only** `ORBIT.md`, `.orbit/tasks/<id>/state.md`, the active stage file, and the bound role's `ROLE.md` brief.

=== "Interactive / Direct CLI"

    ```bash
    # Guided picker: auto-discovers live Rex / Herdr / tmux panes, ACP adapters, or manual seats:
    orbit bind

    # Deterministic explicit form (pane handle auto-fills from env inside Herdr / Rex / tmux):
    orbit bind --task hello --role solo --session solo/agent-1 --harness pi --transport rex_block
    ```

---

## Step 5 — Monitor, interact, and review inside `orbit tui`

```bash
orbit tui
```

On startup, `orbit tui` runs a bounded read-only **`orbitd` & `termd`** health probe. When `orbitd` is stopped on an `auto-wake` workspace (and `orbit-termd` is stopped with `auto`/`native_termd` enabled — or when `orbitd` is running with active `auto-wake` `native_termd` seats), press **`Enter`** on the **`orbitd & termd Health Check`** dialog to start them in the background (or click the bottom-left `orbitd` / `termd` chips anytime; clean `manual` and `--readonly` repos are never nagged).

*What you should see:*

- **Top Bar:** Your focused task breadcrumb (`◈ orbit / [● hello]`) on the left and `Board  Agents  Files  Diff` capsule tabs on the right.
- **Left Rail (`Board`):** Tasks grouped into `NEEDS YOU` (blocked, pending approval, or awaiting review) and `ACTIVE` (working/ready), with live working spinners and automatic `review` alerts when an agent pauses for command authorization or a choice.
- **Right Pane (`Board` / `Agents` / `Files` / `Diff`):** Card-based Role Seat Roster (click any seat to jump straight to its `Agents` terminal), Active Slices, Recent Coordination (`state.md` + `effects.jsonl`), embedded interactive agent TUIs in `2 Agents`, workspace `3 Files`, and 6-layer Git `4 Diff` (showing `[<base>...<head>]` in `Branch` mode).
- **Bottom-Left Status Bar:** Permanent **`● orbitd · ● termd · auto-wake 0/50`** (or `manual` / `○ orbitd off` / `⚠ orbitd stale`) control bar across all 4 tabs — click any chip to start `orbitd`/`termd` or toggle `auto-wake` / `manual`. Press `q` to quit anytime (`native_termd` agents keep running in the background!).

*(Prefer CLI-only without `orbit tui`? Start `orbit daemon start --background --root .` and check status with `orbit status` — prints readable text automatically on a TTY, or JSON when piped.)*

---

## What's next?

- Ready to pair a **Planner** + **Executor** with live `auto-wake` handoffs using **built-in `native_termd`** (or Herdr / Rex / tmux)? Continue to [Cowork (Multi-Agent)](cowork.md).
- Want real-world recipes for parallel worktrees, GPU/port claims, and headless ACP? Read [Use Cases & Recipes](../guides/use-cases.md).
- Need full installer options? See [Install](install.md); for `orbit update` or `orbit uninstall`, see [Update & Uninstall](update-uninstall.md).
