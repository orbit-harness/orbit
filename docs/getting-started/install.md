# Install & Setup

Orbit installs as a single Rust binary (`orbit`) that bundles the CLI, native 4-tab `orbit tui`, optional `orbitd` daemon, and all embedded templates and skills.

## 1. Install the `orbit` binary

All official channels verify `SHA256SUMS` before replacing the binary.

=== "macOS / Linux (curl)"

    ```bash
    # Recommended — installs binary AND launches guided EN/ZH setup wizard automatically:
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.3

    # Auto-resolve latest release (pass --no-setup to install binary only, or --yes for unattended):
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Homebrew"

    ```bash
    brew install orbit-harness/tap/orbit
    ```

=== "Windows (PowerShell)"

    ```powershell
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

=== "Cargo / Source"

    ```bash
    # Prebuilt binary via cargo-binstall:
    cargo binstall orbit-cli

    # Minimal headless CLI-only build (no TUI or SQLite index):
    cargo install --path crates/orbit-cli --no-default-features
    ```

Verify the install:

```bash
orbit --version
```

---

## 2. Run the guided global installer

```bash
orbit install --global
```

On an interactive terminal, Orbit first **scans for an existing installation**:

- If `~/.config/orbit/settings.json` already exists, you get a 1-step prompt to **Keep existing config & refresh** (fast, 1 keypress) or **Reconfigure** via the full 5-step wizard. Likewise, `install.sh` automatically skips redundant re-downloads if the exact release version is already installed (pass `--force` to reinstall, or `orbit install --global --refresh` to refresh skills non-interactively).
- On a fresh machine, Orbit launches the **single-choice / multi-choice TTY wizard** (supports `--ascii` and piped non-TTY fallback):

1. **Language *(single-choice)*:** `English` or `中文 (Chinese)` — sets the language for the rest of the wizard and persists `language` in `~/.config/orbit/settings.json` so `orbit tui` displays English or Chinese UI chrome (while keeping machine-parsed `state.md` keys English for cross-language compatibility).
2. **Profile *(single-choice)*:**
   - **`Full`** *(recommended)* — CLI + native `orbit tui` + all 7 skills.
   - **`Core`** — CLI + 4 core-lifecycle skills (`bind-role`, `fork-task`, `task-cleaner`, `update-orbit`).
   - **`Minimal`** — CLI + router only.
   - **`Custom`** — opens a **multi-choice skill picker** showing a concise description of every skill.
3. **Harnesses *(multi-choice)*:** auto-detects installed harnesses (`antigravity`, `pi`, `codex`, `claude-code`), installs their skill/prompt adapters, and saves selected harnesses as your default `orbit acp doctor` allowlist.
4. **UI / TUI *(single-choice)*:** `Native orbit tui` *(recommended)*, `Native orbit tui + tmux popup shortcut`, or `CLI only`.
5. **Confirm:** `Install`, `Dry-run` preview, `Back`, or `Cancel`.

### Non-interactive install examples

```bash
# Accept defaults with Full profile (English):
orbit install --global --yes --profile full --lang en

# Chinese UI + Core profile for Antigravity & Pi:
orbit install --global --yes --profile core --lang zh --harnesses antigravity,pi

# Exact custom skill list + dry-run preview:
orbit install --global --dry-run --skills bind-role,fork-task,task-cleaner,report-issue
```

### What `orbit install --global` writes

- Binary copy at `~/.local/bin/orbit` (override with `--bin-dir`).
- Global settings at `~/.config/orbit/{settings.json,repos.json,trust.json}` and shared templates under `~/.config/orbit/share/`.
- Harness-native skills & `/task` prompts under `~/.agents/skills/`, `~/.claude/skills/`, `~/.pi/agent/{skills,prompts}/`.
- Optional ~28-word conditional global router that activates **only** in repos containing `ORBIT.md`.

For a complete breakdown of every global and per-repo config file (`settings.json`, `trust.json`, `sessions.json`, `acp-registry.json`), see [Configuration Files](../reference/configuration.md).

---

## 3. Initialize a repository (`orbit init`)

`orbit init` works in **any** directory — a regular Git repository, a linked Git worktree, or a plain non-Git folder:

```bash
cd /path/to/your-repo
orbit init
```

*What `orbit init` does:*

- Creates `ORBIT.md` (project index) and `.orbit/` (canonical task storage shared across linked Git worktrees) in ~1 second.
- Adds local Git exclude rules when inside a Git repo so `.orbit/` and `ORBIT.md` stay untracked by default.
- Pass `--vendor` if you also want standalone Python `.orbit/tools/coord.py` + `coord_lib/` bundled inside the repo.
- Run `orbit doctor --format text` anytime for a strictly read-only health check.

!!! warning "Run `orbit init` before `orbit init-task` in non-Git folders"
    If you run `orbit init-task` inside a plain empty directory (like `~/orbit-test`) before running `orbit init`, Orbit will stop with `not inside an Orbit workspace or Git worktree; run 'orbit init' in this directory first`. Run `orbit init` once in that folder and retry.

!!! tip "Open a fresh agent session"
    After installing or updating skills/routers, reload your harness (**Pi:** `/reload` + `/trust`; **Antigravity:** `/skills reload`; **Codex / Claude Code:** start a new session) and open a **fresh session** for real project work.

---

## 4. Trust opt-in (only needed for `always-on` & hooks)

`orbit init` **never** enables auto-execution. Passive reads, `orbit tui`, and `manual` handoffs work immediately. To enable `always-on` ACP wake-ups or `.orbit/hooks/*`:

```bash
orbit trust add --root /path/to/your-repo
```

See [Trust & Security](../reference/security.md) for the exact trust boundary.

---

## 5. Updating & uninstalling

### Update globally (all repos at once)

```bash
# Interactive online self-update (fetches GitHub Releases, verifies SHA256SUMS, shows CHANGELOG delta):
orbit update

# Preview or apply non-interactively:
orbit update --dry-run
orbit update --apply        # or: orbit update --yes

# Or via the one-line update script:
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh

# Offline / air-gapped update from a local staging directory:
orbit update --source-dir /path/to/release --apply
```

### Uninstall cleanly (safe by default)

```bash
# Preview every file that will be removed or preserved:
orbit uninstall --dry-run

# Global uninstall (removes binary, Orbit-owned skills & router markers, cache;
# preserves ~/.config/orbit/{settings,repos,trust}.json and all repo .orbit/ tasks):
orbit uninstall

# Also delete ~/.config/orbit/ (settings, repos, trust):
orbit uninstall --purge

# Remove Orbit scaffolding from the current repository (preserves .orbit/tasks/ & ORBIT.md):
orbit uninstall --repo

# Fallback script if the orbit binary is already missing or broken:
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh
```

### Migrating from legacy Neovim `orbit-ui`

```bash
/path/to/orbit/ui/orbit-ui/bin/orbit-ui --uninstall
orbit install --global
orbit tui
```

### Vendored / manual agent-driven setup

For repositories that prefer agent-reviewed local file copies without installing the Rust binary, see [INSTALL.md](https://github.com/orbit-harness/orbit/blob/main/INSTALL.md) in the GitHub repository.
