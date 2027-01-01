# Orbit

**Keep agents in orbit around a single shared board.**

Orbit is a lightweight local-first coordination layer that runs **alongside** your existing coding-agent CLIs (**Antigravity, Pi, Codex CLI, Claude Code**) — letting multiple roles inside one task share state, hand off work cleanly, and automatically wake each other without replacing your agent's native TUI.

Run these 3 steps to launch `orbit tui`, create your first task, and enable automatic wake-ups — works in any Git repository **or** plain empty folder.

---

## Try Orbit in 3 steps

### 1. Install `orbit` & confirm 1-click recommended setup

Downloads the SHA-256 verified single `orbit` binary (bundling the CLI, the companion `orbit tui` cockpit, the `orbitd` wake daemon, and agent skills), auto-detects your system language and installed harnesses, and opens a **1-confirmation Recommended Setup** screen (choose **Customize step-by-step** if you want to tweak language, skills, or wake transport).

=== "macOS / Linux"

    ```bash
    # Latest stable:
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh

    # Latest pre-release (v0.3.7-rc.5 — unified seat status, non-destructive hooks & dogfooding fixes):
    ORBIT_VERSION=v0.3.7-rc.5 curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Windows (PowerShell)"

    ```powershell
    # Latest stable:
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex

    # Latest pre-release (v0.3.7-rc.5):
    $env:ORBIT_VERSION="v0.3.7-rc.5"; irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

    *Note:* Installs `orbit.exe` to `%LOCALAPPDATA%\orbit\bin` and adds it to your User `PATH` automatically (open a new PowerShell window if `orbit` is not recognized yet).

*What you should see:* `✓ Installed orbit (...)`, followed by the 1-confirm Recommended Setup wizard and `✓ Orbit global install complete`.

*Upgrading or removing Orbit later?* See [Update & Uninstall](getting-started/update-uninstall.md) (`orbit update` / `orbit uninstall` or `scripts/update.sh` / `scripts/uninstall.sh`).

### 2. Enter any folder and start `orbit tui` (auto-inits workspace & checks `orbitd`)

**Why:** **`orbit tui`** is a pure-Rust mission-control cockpit that runs in a side terminal pane **alongside** your coding-agent CLIs — it does **not** replace Antigravity, Pi, Codex, or Claude Code's own interactive TUI. You no longer need to run `orbit init` or `orbit daemon start` manually first.
**What happens:**
1. **Native Workspace Init popup:** If the directory does not have `ORBIT.md` / `.orbit/` yet, `orbit tui` asks to initialize it — press **`Enter`** to run `orbit init` (works in any Git repo, linked worktree, or plain folder; `Esc` exits with zero files written).
2. **Instant `orbitd` Health Check (`<1ms`):** If `orbitd` is stopped or stale, `orbit tui` prompts to start it in the background with one **`Enter`** *(headless/CLI-only setups can still run `orbit init` and `orbit daemon start --background --root .`)*.
3. **1-key task creation:** On an empty board, press **`n`** to open the native **Create Task** modal right inside `orbit tui`.

```bash
cd /path/to/your-repo && orbit tui
```

*What you should see:* On first run, the **Workspace Init** popup → **`orbitd Health Check`** → your live 4-tab cockpit (`Board`, `Live`, `Files`, `Diff`) with a permanent bottom-left **`● orbitd · auto-wake 0/10`** control bar (click either chip to start `orbitd` or toggle `auto-wake` / `manual`):

![Orbit TUI Board annotated with Task, State, Role, and Next](assets/tui-board-annotated.svg)

Press `q` to quit `orbit tui` anytime.

### 3. Create & bind your first `task` (Agent skills, TUI `n`, or interactive CLI)

**Why:** A **`task`** (`.orbit/tasks/<id>/`) is Orbit's working unit — one isolated folder holding the task's `state.md` board, decisions, and handoffs so one agent (`solo`) or multiple roles (`cowork`: Planner / Executor / Reviewer / custom `ROLE.md` roles) collaborate without polluting sibling tasks.
**What happens:** Creates `.orbit/tasks/<task_id>/state.md` (defaulting to **`auto-wake`** mode) and binds your agent session to a role **seat**.

=== "Agent skills (Recommended)"

    Open a fresh chat in your coding-agent CLI (**Antigravity, Pi, Codex CLI, or Claude Code** — reload skills first if already open: Antigravity `/skills reload`, Pi `/reload`) and run:

    ```text
    # Create a new task & bind this session interactively (mode, role, auto-wake, transport):
    /create-task

    # Attach another session (e.g. Executor or Reviewer) to an existing task:
    /bind-task
    ```

    *What you should see:* A guided 1-screen picker (or single-reply prompt on Pi/Codex) that creates `.orbit/tasks/<task_id>/state.md`, binds your role seat, and prints the board path.

=== "Interactive CLI (no skills needed)"

    ```bash
    # Guided TTY prompts (goal -> auto-slugged ID -> mode -> auto-wake -> optional bind):
    orbit init-task

    # Auto-discovers live Rex / Herdr / tmux panes, ACP adapters, or manual seats:
    orbit bind
    ```

    *What you should see:* Human-readable confirmation on a TTY (piped commands default to JSON, and explicit `--format json` always wins). See [CLI Workflow Guide](guides/cli-workflow.md) for scripted/non-TTY examples.

=== "Inside `orbit tui`"

    Press **`n`** on an empty board (or `Ctrl-P` → **New task** anytime) to create a task with goal, auto-slugged ID, `cowork`/`solo`, and `auto-wake`/`manual` directly inside the cockpit.

**Next:** Follow [First Task](getting-started/first-task.md) for the 60-second Orbit glossary and wake transport guide, [Cowork (Multi-Agent)](getting-started/cowork.md) to pair a Planner and Executor, or [Multi-Role Teams & Role Registry](guides/multi-role.md) for custom roles and multi-seat teams.

---

## How `orbit tui` works alongside your Agent CLIs

**`orbit tui` is a companion cockpit, not a replacement for your agent's TUI.**

- **What your Agent CLI keeps owning:** Your normal interactive chat, prompt box, model/thinking controls, and coding experience inside **Antigravity, Pi, Codex CLI, or Claude Code**.
- **What Orbit provides:** Shared per-task truth (`.orbit/tasks/<id>/`), role-seat binding, automatic cross-role wake-ups (`orbitd`), live `working` / `review` triage (including automatic alerts when an agent pauses for command authorization), workspace `Files`, 6-layer Git `Diff`, and HITL Decision Cards.
- **How to run them together:** Open a terminal multiplexer (**Rex**, **Herdr**, or **tmux**) — place **`orbit tui`** in one side pane and your **Planner** / **Executor** agent CLIs in the other panes:

![Guided multi-agent workspace in Rex showing orbit tui side pane, Pi Executor CLI, Antigravity Planner CLI, and orbitd auto-wake loop](assets/display-case01-guided.png)

### Automatic role-to-role wake-ups (`orbitd`)

Inside a single task, roles (**Planner ↔ Executor ↔ Reviewer**) can **wake each other automatically on `orbit handoff`** — no manual copy-pasting between terminals. Orbit supports four wake transports:

| Transport | How wake-ups work | Real-time watching? |
|---|---|---|
| **`rex`** (`rex_block`)<br>**`herdr`** (`herdr_pane`)<br>**`tmux`** (`tmux_pane`) *(Recommended)* | `orbitd` injects the wake prompt directly into your already-open interactive agent pane (with streaming & unsent-draft guards). | **Yes — real-time watching** inside your native agent TUI, plus instant human takeover in the exact same chat. |
| **`acp`** *(ACP v1 JSON-RPC)* | `orbitd` runs the woken turn headlessly in the background over JSON-RPC stdio (no multiplexer required). | **No live terminal pane watching yet** — monitor turns & approve `[PERM]` gates in `orbit tui` Tab `2` (`Live`), and resume the agent's CLI session to converse directly. |

---

## Already tried it? Dive deeper

### How Orbit works: one `task` as the working unit

Orbit organizes all work around a **`task`** (`.orbit/tasks/<id>/`). One task is a self-contained working unit that can be owned by:

- **One agent (`solo` mode):** a single session owns planning, edits, and tests end-to-end with resumable history.
- **Multiple agents (`cowork` mode):** a high-reasoning **Planner** and faster **Executor** (plus optional **Reviewer**) collaborate on the same task across **Antigravity, Pi, Codex CLI, Claude Code, or any ACP v1 harness** without leaking sibling tasks into context.

### Orbit vs. native subagents

**Vendors make agents smarter inside one stack. Orbit makes different agents and humans collaborate on one shared, auditable task board.**

| Situation | Best fit |
|---|---|
| One agent inside one product; quick internal decomposition; no cross-vendor handoff needed | **Native subagents / goals / swarms** |
| Multiple agents, harnesses, or a human sharing one auditable task truth, explicit handoffs, human gates, and low-context role isolation | **Orbit** (`orbit` CLI + `.orbit/` shared board) |

### Architecture overview

![Orbit architecture overview](assets/orbit-arch.jpg)

| Area | Guide |
|---|---|
| Step-by-step first task, Orbit terms & wake transports | [First Task](getting-started/first-task.md) |
| Install channels, interactive wizard & `orbit init` | [Install](getting-started/install.md) |
| Upgrade globally (`orbit update` / `update.sh`) & safe uninstall (`orbit uninstall` / `uninstall.sh`) | [Update & Uninstall](getting-started/update-uninstall.md) |
| Multi-agent `auto-wake` Cowork (Herdr / Rex / tmux & ACP) | [Cowork (Multi-Agent)](getting-started/cowork.md) |
| Custom roles (`ROLE.md`), multi-seat `<role>:<slot>` & notify | [Multi-Role Teams & Role Registry](guides/multi-role.md) |
| Shell-first interactive CLI & scripting workflow | [CLI Workflow Guide](guides/cli-workflow.md) |
| Real-world workflows & recipes | [Use Cases & Recipes](guides/use-cases.md) |
| 4-tab terminal cockpit (`Board`, `Live`, `Files`, `Diff`) | [Terminal Cockpit (`orbit tui`)](guides/tui.md) |
| Headless ACP v1 wake-ups (`orbitd`) | [ACP Always-On](guides/acp-always-on.md) |
| All explicit skills | [Skills Kit](guides/skills.md) |
| Config files & CLI reference | [Configuration Files](reference/configuration.md) · [CLI Reference](reference/cli.md) |
