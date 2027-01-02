# Orbit

**Keep agents in orbit around a single shared board.**

Orbit is a lightweight local-first coordination layer that runs **with** your coding-agent CLIs (**Antigravity, Pi, Codex CLI, Claude Code, OpenCode**) — letting multiple roles inside one task share state, hand off work cleanly, and automatically wake each other either **directly embedded inside `orbit tui`'s `Agents` tab (`native_termd`, zero external multiplexer required)** or alongside your panes in **Herdr, Rex, or tmux**.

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

### 2. Enter any folder and start `orbit tui` (auto-inits workspace & checks `orbitd` + `termd`)

**Why:** **`orbit tui`** is a pure-Rust mission-control cockpit (`Board`, `Agents`, `Files`, `Diff`) that both monitors tasks/diffs **and** hosts live embedded agent terminals via **`native_termd`** (zero `tmux`/`Herdr`/`Rex` required) — or runs cleanly in a side pane alongside your existing multiplexer. You no longer need to run `orbit init`, `orbit daemon start`, or `orbit termd serve` manually first.
**What happens:**
1. **Native Workspace Init popup:** If the directory does not have `ORBIT.md` / `.orbit/` yet, `orbit tui` asks to initialize it — press **`Enter`** to run `orbit init` (works in any Git repo, linked worktree, or plain folder; `Esc` exits with zero files written).
2. **Bounded `orbitd` & `termd` Health Check:** When `orbitd` is stopped on an `auto-wake` workspace (and `orbit-termd` is stopped with `auto`/`native_termd` enabled), `orbit tui` prompts to start **`orbitd + termd`** in the background with one **`Enter`** *(clean `manual` and `--readonly` repos are never nagged; headless/CLI-only setups can still run `orbit init` and `orbit daemon start --background --root .`)*.
3. **1-key task creation & native agent spawn:** On an empty board press **`n`** to create your first task, or switch to Tab **`2` (`Agents`)** and press **`N`** (new task) / **`n`** (`Spawn & Bind Agent`) to launch an interactive coding agent directly inside `orbit tui`!

```bash
cd /path/to/your-repo && orbit tui
```

*What you should see:* On first run, the **Workspace Init** popup → **`orbitd & termd Health Check`** → your live 4-tab cockpit (`Board`, `Agents`, `Files`, `Diff`) with a permanent bottom-left **`● orbitd · ● termd · auto-wake 0/50`** control bar (click any chip to start `orbitd`/`termd` or toggle `auto-wake` / `manual`):

![Orbit TUI Board annotated with Task, State, Role, and Next](assets/tui-board-annotated.svg)

Press `q` to quit `orbit tui` anytime.

### 3. Create & bind your first `task` (`orbit tui` `Agents`, or legacy skills / CLI)

**Why:** A **`task`** (`.orbit/tasks/<id>/`) is Orbit's working unit — one isolated folder holding the task's `state.md` board, decisions, and handoffs so one agent (`solo`) or multiple roles (`cowork`: Planner / Executor / Reviewer / custom `ROLE.md` roles) collaborate without polluting sibling tasks.
**What happens:** Creates `.orbit/tasks/<task_id>/state.md` (defaulting to **`auto-wake`** mode) and binds your agent session to a role **seat**.

=== "Inside `orbit tui` (`native_termd` — Recommended)"

    No external multiplexer (`tmux` / `Rex` / `Herdr`) or extra terminal windows needed:

    1. **Create a new task:** Press **`n`** on an empty `1 Board`, press **`N`** inside **`2 Agents`**, or press **`Ctrl+P` → `New task`** from any tab (choose `cowork` or `solo`, `auto-wake` or `manual`). Creating a task from `2 Agents` automatically opens the spawn dialog pre-selected to that task.
    2. **Spawn & bind agents in `2 Agents`:** Press **`2`** → **`n`** (`Spawn & Bind Agent`), pick **Task**, **Role** (`planner`, `executor`, `reviewer`, or custom slot like `executor:2`), and **Harness** (`agy`, `pi`, `codex`, `claude`, `opencode`), then press **`Enter`**. Repeat **`n`** to add a second role seat (e.g. `executor`).
    3. **Converse & switch seats with shortcuts:**

    | Shortcut | Where | Action |
    |---|---|---|
    | `1` / `2` / `3` / `4` | Navigation (`NAV`) | Switch between **Board**, **Agents**, **Files**, **Diff** |
    | `N` (or `Ctrl+P` → `New task`) | `2 Agents` (`NAV`) | Create a new task and jump straight into **Spawn & Bind** |
    | `n` | `2 Agents` (`NAV`) | Open **Spawn & Bind Agent** (`native_termd`) for the selected task |
    | `Enter` (or click terminal) | `2 Agents` (`NAV`) | Enter **`TERMINAL`** passthrough mode (keys go straight to the agent CLI) |
    | `Ctrl+]` then `Esc` | `2 Agents` (`TERMINAL`) | Exit back to **`NAV`** mode (left sidebar / tabs / `q` quit) |
    | `Ctrl+]` then `b` | `2 Agents` (`TERMINAL`) | Collapse / expand the left sidebar without leaving `TERMINAL` mode |
    | `Ctrl+]` then `[` (or mouse wheel) | `2 Agents` (`TERMINAL`) | Enter **`COPY`** scrollback mode (`j/k`, `PgUp/PgDn`, `y` copy, `q`/`Esc` return) |
    | `↑/↓` / `←/→` / `i` / `r` / `u` | `2 Agents` (`NAV`) | Pick task/role seat, fold/unfold tree, inspect seat details (`i`), or restart/unbind exited seat (`r`/`u`) |

=== "Agent skills — External mux / Legacy (`/create-task` & `/bind-task`)"

    Not using `native_termd` (e.g. running agents in your own **Rex, Herdr, tmux**, **ACP**, or manual terminal windows)? Open a fresh chat in your coding-agent CLI (**Antigravity, Pi, Codex CLI, or Claude Code** — reload skills first if already open: Antigravity `/skills reload`, Pi `/reload`) and run:

    ```text
    # Create a new task & bind this session interactively (mode, role, auto-wake, transport):
    /create-task

    # Attach another session (e.g. Executor or Reviewer) to an existing task:
    /bind-task
    ```

    *What you should see:* A guided 1-screen picker (or single-reply prompt on Pi/Codex) that creates `.orbit/tasks/<task_id>/state.md`, binds your role seat, and prints the board path.

=== "Interactive CLI — External mux / Legacy (`orbit init-task` & `orbit bind`)"

    ```bash
    # Guided TTY prompts (goal -> auto-slugged ID -> mode -> auto-wake -> optional bind):
    orbit init-task

    # Auto-discovers live native_termd, Rex / Herdr / tmux panes, ACP adapters, or manual seats:
    orbit bind
    ```

    *What you should see:* Human-readable confirmation on a TTY (piped commands default to JSON, and explicit `--format json` always wins). See [CLI Workflow Guide](guides/cli-workflow.md) for scripted/non-TTY examples.

**Next:** Follow [First Task](getting-started/first-task.md) for the 60-second Orbit glossary and wake transport guide, [Cowork (Multi-Agent)](getting-started/cowork.md) to pair a Planner and Executor, or [Multi-Role Teams & Role Registry](guides/multi-role.md) for custom roles and multi-seat teams.

---

## How `orbit tui` works with your Agent CLIs

**Use `orbit tui` either as an all-in-one native cockpit (`Agents` tab via `native_termd`) or as a side-pane companion alongside your external multiplexer.**

- **Native embedded mode (`native_termd`, Recommended):** Spawn and bind your real interactive **Antigravity, Pi, Codex CLI, Claude Code, or OpenCode** TUIs directly inside `orbit tui` Tab `2` (`Agents`) — zero `tmux`/`Herdr`/`Rex` required, persistent across TUI restarts, with instant **`Enter`/click** into Terminal Passthrough and **`Ctrl+]` `Esc`** back to cockpit navigation.
- **External multiplexer companion mode (`herdr_pane` / `rex_block` / `tmux_pane`):** Prefer keeping your agents in your own **Herdr**, **Rex**, or **tmux** splits? Put **`orbit tui`** in a side pane and bind your existing panes with `/bind-task` or `orbit bind`:

![Guided multi-agent workspace in Rex showing orbit tui side pane, Pi Executor CLI, Antigravity Planner CLI, and orbitd auto-wake loop](assets/display-case01-guided.png)

### Automatic role-to-role wake-ups (`orbitd`)

Inside a single task, roles (**Planner ↔ Executor ↔ Reviewer**) can **wake each other automatically on `orbit handoff`** (up to `50` consecutive agent-to-agent wakes by default before pausing for human review). Orbit supports five wake transports:

| Transport | How wake-ups work | Real-time watching? |
|---|---|---|
| **`native_termd`** *(Orbit Native — Recommended)* | Built-in `orbit termd` PTY runtime; embeds interactive agent TUIs right inside `orbit tui` Tab `2` (`Agents`) with zero external multiplexer and native OSC 7501/7577 guards. | **Yes — embedded interactive TUI** inside `orbit tui` (survives closing/reopening `orbit tui`). |
| **`herdr_pane`** (`herdr`)<br>**`rex_block`** (`rex`)<br>**`tmux_pane`** (`tmux`) | `orbitd` injects the wake prompt directly into your already-open external multiplexer pane (with streaming & unsent-draft guards). | **Yes — real-time watching** in your external Herdr / Rex / tmux pane, plus instant human takeover. |
| **`acp`** *(ACP v1 JSON-RPC)* | `orbitd` runs the woken turn headlessly in the background over JSON-RPC stdio (no terminal pane required). | **Transcript streaming** — monitor turns & approve `[PERM]` gates in `orbit tui` Tab `2` (`Agents`), and resume the agent's CLI session to converse directly. |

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
| Multi-agent `auto-wake` Cowork (`native_termd`, Herdr/Rex/tmux & ACP) | [Cowork (Multi-Agent)](getting-started/cowork.md) |
| Custom roles (`ROLE.md`), multi-seat `<role>:<slot>` & notify | [Multi-Role Teams & Role Registry](guides/multi-role.md) |
| Shell-first interactive CLI & scripting workflow | [CLI Workflow Guide](guides/cli-workflow.md) |
| Real-world workflows & recipes | [Use Cases & Recipes](guides/use-cases.md) |
| 4-tab terminal cockpit (`Board`, `Agents`, `Files`, `Diff`) | [Terminal Cockpit (`orbit tui`)](guides/tui.md) |
| Headless ACP v1 wake-ups (`orbitd`) | [ACP Always-On](guides/acp-always-on.md) |
| All explicit skills | [Skills Kit](guides/skills.md) |
| Config files & CLI reference | [Configuration Files](reference/configuration.md) · [CLI Reference](reference/cli.md) |
