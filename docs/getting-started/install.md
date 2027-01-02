# Install Orbit

Orbit installs as a single Rust binary (`orbit`) that bundles the CLI, native 4-tab `orbit tui` (with embedded `Agents` terminals), built-in `orbit termd` PTY server, optional `orbitd` wake daemon, and all embedded templates and skills.

Three commands cover setup. They are not interchangeable:

| Command | Scope | What it does |
|---|---|---|
| `scripts/install.sh` / `scripts/install.ps1` | Machine binary | Downloads a SHA256SUMS-verified `orbit` binary, then optionally runs setup |
| `orbit install --global` | Machine config | Writes / refreshes `~/.config/orbit/settings.json`, global skills, hook adapters, and the optional router. Safe to re-run anytime |
| `orbit init` | One repo or folder | Creates that workspace's `ORBIT.md` and `.orbit/` |

## 1. Install the `orbit` binary

All official channels verify `SHA256SUMS` before replacing the binary.

Default `install.sh` / `install.ps1` resolve the latest **stable** GitHub Release (`/releases/latest`). As of this writing that is `v0.3.6`. Pre-releases such as `v0.3.7-rc.6` require `ORBIT_VERSION=<tag>` or `orbit update --pre`.

=== "macOS / Linux (curl)"

    ```bash
    # Recommended — installs latest stable binary AND, on an interactive terminal,
    # launches the guided EN/ZH setup wizard:
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh

    # Pin a specific version (or pass --no-setup / --yes / --force):
    ORBIT_VERSION=v0.3.7-rc.6 curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Windows (PowerShell)"

    ```powershell
    # Downloads latest stable orbit.exe (SHA256SUMS-verified), adds %LOCALAPPDATA%\orbit\bin to your User PATH,
    # and launches the guided setup wizard automatically:
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex

    # Pin a specific tag or latest pre-release via ORBIT_VERSION:
    $env:ORBIT_VERSION="v0.3.7-rc.6"; irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

    Open a new PowerShell window if `orbit` is not recognized in your current session yet.

=== "Cargo / Source"

    ```bash
    # Prebuilt binary via cargo-binstall:
    cargo binstall orbit-cli

    # Minimal headless CLI-only build (no TUI or wake daemon):
    cargo install --path crates/orbit-cli --no-default-features
    ```

Verify the install:

```bash
orbit --version
```

### Re-running the installer on a machine that already has Orbit

Observed `scripts/install.sh` behavior:

| Situation | What happens |
|---|---|
| Same version already installed **and** `~/.config/orbit/settings.json` exists | Skips the download and the wizard. Prints that Orbit is up to date, then: reconfigure with `orbit install --global`, upgrade later with `orbit update`, or reinstall with `--force`. |
| Same version already installed, but no `settings.json` | Skips the download. On a TTY, launches `orbit install --global`. Non-TTY without `--yes` prints the next-step hint. `--yes` runs `orbit install --global --yes`. |
| Newer (or `--force`) binary, **and** `settings.json` already exists | Replaces the binary, then runs `orbit install --global --refresh` with **no wizard**, even on a TTY. |
| Fresh machine, interactive terminal (`curl … \| sh` with a TTY stdout) | Installs the binary, then launches the guided wizard. |
| Fresh machine, fully non-interactive (no TTY) and no `--yes` | Installs the binary only and prints `Next step: run '…/orbit install --global' …`. |
| `--no-setup` | Installs or refreshes the binary only. |
| `--yes` | After the binary step, runs non-interactive `orbit install --global --yes`. |
| `--force` on a TTY with existing settings | Re-downloads, then opens the **Keep existing / Reconfigure / Cancel** picker. |

To change language, skills, harnesses, wake transport, or hooks later, run:

```bash
orbit install --global
```

On a TTY this shows **Keep existing config & refresh** or **Reconfigure** (full wizard). `--interactive` forces that picker. Non-TTY `orbit install --global` without `--yes` / `--refresh` installs immediately with detected defaults and does **not** open the wizard.

---

## 2. Run the guided global installer

```bash
orbit install --global
```

On an interactive terminal, Orbit first **scans for an existing installation** and auto-detects your **OS locale** (`LC_ALL` / `LC_MESSAGES` / `LANG`, or Windows locale — `zh*` defaults to Chinese, otherwise English):

- If `~/.config/orbit/settings.json` already exists, you get a 1-step prompt to **Keep existing config & refresh** (fast, 1 keypress) or **Reconfigure**. Choose **Reconfigure** to walk the full wizard again.
- On a fresh machine (or when you pick **Reconfigure**), Orbit leads with a **1-confirmation Recommended Setup** screen in your detected language (`core` skills, detected harnesses, `orbit tui`, `auto` wake transport, and `auto-wake` default):
  - **`[1] Install recommended setup`** *(press `Enter` — 1 confirmation and you're done!)*
  - **`[2] Customize step-by-step`** — opens the full 6-step TTY wizard (`--ascii` & piped non-TTY fallback supported) to customize:
    1. **Language *(single-choice)*:** `English` or `中文 (Chinese)` — sets the language for the rest of the wizard and persists `language` in `~/.config/orbit/settings.json` so `orbit tui` displays English or Chinese UI chrome (while keeping machine-parsed `state.md` keys English for cross-language compatibility).
    2. **Profile *(single-choice)*:** `Full` (CLI + `orbit tui` + all skills), `Core` (4 core-lifecycle skills), `Minimal` (CLI + router only), or `Custom` (multi-choice skill picker).
    3. **Harnesses *(multi-choice)*:** auto-detects installed harnesses (`antigravity`, `pi`, `codex`, `claude-code`, `opencode`), installs their skill/prompt adapters, and saves selected harnesses as your default `orbit acp doctor` allowlist.
    4. **Wake Transport *(single-choice)*:** recommends **`Auto`** *(prefers `native_termd` first, then `herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`)* and places **`Orbit Native termd (native_termd)`** right below it as the recommended zero-dependency native transport for `orbit tui`, alongside external multiplexer transports (`herdr_pane`, `rex_block`, `tmux_pane`), `acp`, and `external_card`. Change anytime via `orbit transport use <backend>`.
    5. **UI / TUI *(single-choice)*:** `Native orbit tui` *(recommended)*, `Native orbit tui + tmux popup shortcut`, or `CLI only`.
    6. **Confirm:** `Install`, `Dry-run` preview, `Back`, or `Cancel`.
  - **`[3] Cancel`**

A non-TTY `orbit install --global` (scripts, CI, fully piped stdin/stdout) skips the wizard and writes the detected defaults immediately.

### Non-interactive install examples

```bash
# Accept defaults with Full profile (English):
orbit install --global --yes --profile full --lang en

# Chinese UI + Core profile for Antigravity & Pi:
orbit install --global --yes --profile core --lang zh --harnesses antigravity,pi

# Refresh saved settings without prompting:
orbit install --global --refresh

# Skip agent hook / extension adapters:
orbit install --global --yes --no-hooks

# Exact custom skill list + dry-run preview:
orbit install --global --dry-run --skills create-task,bind-task,fork-task,task-cleaner,report-issue,pre-pr-review
```

### What `orbit install --global` writes

- Binary copy at `~/.local/bin/orbit` (override with `--bin-dir`).
- Global settings at `~/.config/orbit/{settings.json,repos.json}` and shared templates under `~/.config/orbit/share/`.
- Harness-native skills (`create-task`, `bind-task`, etc.) under `~/.agents/skills/`, `~/.claude/skills/`, `~/.pi/agent/skills/`, and `~/.config/opencode/skills/` when those harnesses are selected.
- Non-destructive agent hook / extension adapters (unless `--no-hooks`):
  - Antigravity: `orbit-seat-status` key in `~/.gemini/config/hooks.json`
  - Pi: managed `~/.pi/agent/extensions/orbit-seat-status.ts`
  - Codex: Orbit entries in `~/.codex/hooks.json` (`config.toml` is left untouched)
  - Claude Code: Orbit entries in `~/.claude/settings.json`
  - OpenCode: managed `~/.config/opencode/plugins/orbit-seat-status.js`
- Optional ~28-word conditional global router that activates **only** in repos containing `ORBIT.md`.

Existing user hooks from other tools (for example Herdr or Orca) are preserved. `--no-hooks` persists `enable_agent_hooks: false` in `settings.json`.

For a complete breakdown of every global and per-repo config file (`settings.json`, `sessions.json`, `acp-registry.json`), see [Configuration Files](../reference/configuration.md).

---

## 3. Start right away in any project (`orbit tui` or `orbit init`)

Right after installing, just `cd` into **any** directory — a regular Git repository, a linked Git worktree, or a plain non-Git folder — and launch **`orbit tui`**:

```bash
cd /path/to/your-repo
orbit tui
```

- If the directory is not initialized yet, `orbit tui` shows a native **Workspace Init** popup — press **`Enter`** to run `orbit init` automatically (or `Esc` to exit with zero files written).
- Immediately after, `orbit tui` checks **`orbitd` & `termd`** health (1-key `Enter` to start both in the background — or start `orbitd` only), and on an empty board lets you press **`n`** to create your first task (or **`n`** in Tab `2` `Agents` to spawn a bound interactive agent).

**CLI-only or headless setups** can initialize directly with `orbit init`:

```bash
cd /path/to/your-repo
orbit init
```

*What `orbit init` does:*

- Creates `ORBIT.md` (project index) and `.orbit/` (canonical task storage shared across linked Git worktrees) in ~1 second.
- Adds local Git exclude rules when inside a Git repo so `.orbit/` and `ORBIT.md` stay untracked by default.
- Pass `--vendor` if you also want standalone Python `.orbit/tools/coord.py` + `coord_lib/` bundled inside the repo.
- Run `orbit doctor` anytime for a strictly read-only health check of the workspace **and** global harness hooks (prints readable text on a TTY; pass `--format json` for scripts). Wake-transport backends are a separate check: `orbit transport doctor`.

!!! warning "Using CLI commands directly in non-Git folders"
    If you skip `orbit tui` and run `orbit init-task` directly inside an uninitialized plain directory (like `~/orbit-test`), Orbit stops with `not inside an Orbit workspace or Git worktree; run 'orbit init' in this directory first`. Either open `orbit tui` (which offers to run `orbit init` for you) or run `orbit init` once first.

!!! tip "Open a fresh agent session"
    After installing or updating skills/routers/hooks, reload your harness (**Pi:** `/reload` + `/trust`; **Antigravity:** `/skills reload`; **Codex / Claude Code / OpenCode:** start a new session) and open a **fresh session** for real project work.

---

## 4. `orbitd` & `termd` daemons and safety boundary

Passive reads, `orbit tui`, and `manual` handoffs work immediately. For automatic `auto-wake` role wake-ups and embedded `native_termd` agent sessions, simply open **`orbit tui`** — its startup health scan detects if `orbitd` or `orbit-termd` is stopped/stale and lets you start them in the background with one keypress (`Enter`). For headless / CLI-only setups without `orbit tui`, run:

```bash
orbit daemon start --background --root /path/to/your-repo
orbit termd serve   # optional: started automatically on demand by `orbit bind --transport native_termd --new-session` or `orbit tui`
```

`trust.json` has been sunset — explicitly enabling `auto-wake` (`always-on` alias) on a task is your automation consent, while executable/socket path overrides remain global-only in `~/.config/orbit/settings.json`. See [Trust & Security](../reference/security.md) for the exact security boundary.

---

## 5. Updating & uninstalling

For full update, safe uninstall, `--purge`, `--repo`, and removal-vs-preservation details, see the dedicated **[Update & Uninstall](update-uninstall.md)** page. Quick commands:

```bash
# Preview, then update globally (stable by default; verifies SHA256SUMS & refreshes skills/hooks):
orbit update --dry-run
orbit update
# Pre-release channel: orbit update --pre
# Pin a tag:           orbit update --version v0.3.7-rc.6

# Safe global uninstall (prints paths first; preserves ~/.config/orbit/ and all repo .orbit/ tasks):
orbit uninstall --dry-run
orbit uninstall
```

### Vendored / manual agent-driven setup

For repositories that prefer agent-reviewed local file copies without installing the Rust binary, see [INSTALL.md](https://github.com/orbit-harness/orbit/blob/main/INSTALL.md) in the GitHub repository.
