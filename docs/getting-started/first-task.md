# First Task

This page walks you from a clean install to finishing your **first real task** with a coding agent — using one task, one session, and zero daemon or `always-on` setup.

---

## 8 terms in 60 seconds

Read these once; you won't need to jump to any other page to finish this guide:

- **`task`** — One folder (`.orbit/tasks/<id>/`) that serves as Orbit's working unit for a single agent (`solo`) or multiple agents (`cowork`).
- **`role`** — The responsibility a session holds on a task: `planner`, `executor` (or `solo` when one session owns everything).
- **`handoff`** — Writing the current status and exact `Next` step onto the task's shared board (`state.md`).
- **`seat`** — A specific human-controlled agent session bound to a role on a task.
- **`trust`** — Explicit per-repo opt-in (`trust.json`) allowing automatic wakes and hooks; it is an automation consent gate, **not** an OS sandbox.
- **`always-on`** — Background wake mode (`orbitd` + `tmux_pane` / ACP); **default for new tasks** (actual auto-wakes still fail closed until you run `orbit trust add`; opt out with `--execution manual`).
- **`harness`** — The coding agent host you run (such as Pi, Antigravity, Codex CLI, or Claude Code).
- **`claim`** — An atomic lock on a shared resource like a GPU or port (not needed for your first task).

---

## Core mental model: one `task` = one working unit

In Orbit, you never dump your whole repo's history into every chat. Instead, every piece of work lives inside a **`task`** (`.orbit/tasks/<id>/`):

- **1 task + 1 agent (`solo`):** Start fast with one session owning the goal, decisions, and tests.
- **1 task + multiple agents (`cowork`):** Split the same task between a Planner and one or more Executors across different models or harnesses — everyone reads only that task's `state.md`, never sibling tasks.

---

## Step 1 — Install Orbit and reload your harness

Run the one-command installer — it verifies `SHA256SUMS`, installs `~/.local/bin/orbit`, and automatically launches the guided EN/ZH setup wizard on interactive terminals (pass `--no-setup` to install binary-only, or re-run `orbit install --global` anytime):

```bash
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.3
```

*What you should see:* `✓ Orbit global install complete (v0.3.3)` with your installed harnesses and skills.

Now reload skills in your harness so `/create-task` and `/bind-task` are available:

=== "Pi"

    Run `/reload` (and `/trust` if prompted for workspace skills), then open a fresh session.

=== "Antigravity"

    Run `/skills reload` (or refresh **Customizations**), then open a fresh session.

=== "Codex CLI"

    Start a **new Codex session** (verify with `/skills`).

=== "Claude Code"

    Start a **new Claude Code session** (verify with `/doctor prompt-audit`).

---

## Step 2 — Initialize your workspace (`orbit init`)

Move into any Git repository **or** plain empty folder and run `orbit init`:

```bash
cd /path/to/your-project
orbit init
```

*What this command does:* Creates `ORBIT.md` (project index) and `.orbit/` (local task storage, excluded from Git automatically).

*What you should see:* `✓ Orbit workspace initialized (/path/to/your-project)`.

!!! note "`orbit init` works with or without Git"
    You do **not** need `git init` to try Orbit. However, you **must** run `orbit init` once in a plain folder before running `orbit init-task` — otherwise Orbit refuses to guess a workspace root and prints `not inside an Orbit workspace or Git worktree; run 'orbit init' in this directory first`.

---

## Step 3 — Cold-start your first task (`/create-task` or CLI)

Once your harness has reloaded skills, the fastest way to cold-start is running **`/create-task`** inside your coding-agent chat — zero flags to memorize:

=== "Guided skill (Recommended)"

    Type bare `/create-task` (or include your goal inline, e.g. `/create-task Make a small one-line improvement`):

    - **Antigravity / Claude Code:** `/create-task`
    - **Pi:** `/skill:create-task`
    - **Codex CLI:** `$create-task`

    **What happens step by step:**

    1. **Auto-checks workspace:** If `orbit init` hasn't been run yet, `/create-task` offers to initialize Orbit for you first.
    2. **Asks your goal** *(skipped if you passed it inline)* and derives a clean `snake_case` task ID automatically.
    3. **One compact choice screen** *(a native picker dialog in Antigravity/Claude Code, or one numbered message in Pi/Codex)* covering:
        - **Mode:** `cowork (Recommended)` or `solo`
        - **Wake:** `always_on (Recommended)` or `manual` *(asks explicit confirmation before `orbit trust add` on untrusted repos)*
        - **Bind role:** `planner (Recommended)` / `executor` / `reviewer` / `Skip binding` *(defaults to `solo` in `solo` mode)*
        - **Transport:** ordered from `settings.json` (`herdr_pane`, `rex_block`, `tmux_pane`, `acp`, or `external_card`)
    4. **Executes atomically:** Creates `.orbit/tasks/<id>/state.md` and binds your current session immediately — ready to start working!

=== "Direct CLI (deterministic)"

    Create the task directly from your shell (works even before reloading agent skills):

    ```bash
    orbit init-task --task hello --goal "Make a small one-line improvement and verify it" --by planner --mode solo
    ```

    *What each flag means:*

    - `--task hello` — `snake_case` task ID (creates `.orbit/tasks/hello/`).
    - `--goal "..."` — one-line objective shown on the Board.
    - `--by planner` — who created the task.
    - `--mode solo` — single-session ownership (you can upgrade to `cowork` anytime).

*What you should see:* Confirmation that `.orbit/tasks/<id>/state.md` was created with `State: ready` (and your bound seat if you used `/create-task`).

---

## Step 4 — Bind another session or resume later (`/bind-task`)

If you created the task from the CLI (or whenever you open a **fresh chat**, **second terminal**, or **different harness** later), bind that session with **`/bind-task`**:

=== "Guided skill (Recommended)"

    Type bare `/bind-task` (or pass args like `/bind-task hello solo`):

    - **Antigravity / Claude Code:** `/bind-task`
    - **Pi:** `/skill:bind-task`
    - **Codex CLI:** `$bind-task`

    **What happens step by step:**

    1. **Checks current session first:** Matches `$HERDR_PANE_ID`, `$REX_BLOCK`, `$TMUX_PANE`, or Session ID — if this window is already bound to another task, it asks whether to unbind before rebinding (never silently hijacks seats).
    2. **One compact choice screen:** Pick the **active task** (never guesses by recency), **open role** (`planner` / `executor` / `reviewer` / `solo`), and **transport** (`herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`).
    3. **Selective load:** Runs `orbit bind` and reads **only** `ORBIT.md`, `.orbit/tasks/<id>/state.md`, and the active stage — zero sibling board bloat.

=== "Direct args"

    ```text
    /bind-task hello solo
    ```

    *(Codex CLI: `$bind-task hello solo`; Pi: `/skill:bind-task hello solo`.)*

Now ask the agent to make your one-line edit and verify it. When the agent finishes, it records a handoff on `.orbit/tasks/<id>/state.md`.

---

## Step 5 — Check status in CLI or `orbit tui`

Inspect your task from any terminal:

```bash
# Compact human-readable status in the terminal
orbit status --format text
```

*What you should see:* Task `hello` listed with its current `State`, `Mode`, and `Next` line.

Or launch the visual terminal cockpit:

```bash
orbit tui
```

*What you should see:* `hello` selected in the left rail (`ACTIVE (1)`), with its live **State**, **Role**, and **Next** action on the right. Press `q` to quit.

---

## What's next?

- Want full details on install flags, `orbit update`, `orbit uninstall`, or vendored Python `coord.py`? Read [Install, Update & Uninstall](install.md).
- Ready to pair a high-reasoning **Planner** with a faster **Executor** on one task? Read [Cowork (Multi-Agent)](cowork.md).
