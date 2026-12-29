# Update & Uninstall

Orbit updates globally once for all repositories (with fail-closed `SHA256SUMS` verification) and uninstalls safely by default — **never touching project-local `.orbit/` task boards** unless you explicitly request it.

---

## 1. Update Orbit globally

### Via `orbit update` (CLI)

```bash
# Interactive online self-update (fetches GitHub Releases, verifies SHA256SUMS, shows CHANGELOG delta):
orbit update

# Preview what will change without modifying any files:
orbit update --dry-run

# Apply non-interactively (no confirmation prompt):
orbit update --yes          # equivalent to: orbit update --apply

# Force re-download and skill refresh even if already on the latest version:
orbit update --yes --force
```

### Via the one-line update script

=== "macOS / Linux"

    ```bash
    # Updates binary, verifies SHA256SUMS, and refreshes global skills/templates:
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh

    # Preview or run unattended:
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh -s -- --dry-run
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh -s -- --yes
    ```

=== "Windows (PowerShell)"

    ```powershell
    # Recommended: use the built-in SHA256SUMS-verified updater:
    orbit update --yes

    # Or re-run the PowerShell installer to fetch the latest release and refresh skills:
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

### Offline / air-gapped update

```bash
orbit update --source-dir /path/to/release --apply
```

!!! tip "Reload harness skills after upgrading"
    After upgrading Orbit, reload skills in your open coding agent session (**Antigravity:** `/skills reload` · **Pi:** `/reload` · **Codex / Claude Code:** start a new session) so newly updated skills (`/create-task`, `/bind-task`, etc.) take effect.

---

## 2. Uninstall Orbit (safe by default)

### Global uninstall (binary, skills, cache)

```bash
# Preview every path that will be removed or preserved (zero mutations):
orbit uninstall --dry-run

# Safe global uninstall (removes binary, Orbit-owned skills, router markers, and cache;
# preserves ~/.config/orbit/{settings,repos,trust}.json and all repo .orbit/ tasks):
orbit uninstall

# Non-interactive safe uninstall:
orbit uninstall --yes

# Also remove ~/.config/orbit/ (settings.json, repos.json):
orbit uninstall --purge
```

### Per-repository uninstall

```bash
# Remove Orbit scaffolding from the current repository (preserves .orbit/tasks/ & ORBIT.md):
orbit uninstall --repo

# Also delete .orbit/ task history and ORBIT.md in the current repository (destructive):
orbit uninstall --repo --purge-tasks
```

### Fallback one-line uninstall script

Use this if the `orbit` binary is already missing or broken:

=== "macOS / Linux"

    ```bash
    # Safe default (preserves ~/.config/orbit/ and all project .orbit/ directories):
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh

    # Preview or purge ~/.config/orbit/ non-interactively:
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh -s -- --dry-run
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh -s -- --yes --purge
    ```

=== "Windows (PowerShell)"

    ```powershell
    # Recommended when orbit.exe is present (safe default preserves %USERPROFILE%\.config\orbit\ and repo .orbit\):
    orbit uninstall --dry-run
    orbit uninstall --yes
    ```

---

## What gets removed vs. preserved

| Path | `orbit uninstall` | `orbit uninstall --purge` | `orbit uninstall --repo` | `orbit uninstall --repo --purge-tasks` |
|---|---|---|---|---|
| `~/.local/bin/orbit` | Removed | Removed | Preserved | Preserved |
| Orbit-owned global skills (`~/.agents/skills/`, `~/.pi/agent/skills/`, `~/.claude/skills/`) | Removed | Removed | Preserved | Preserved |
| Non-Orbit user skills & custom `AGENTS.md` rules | **Preserved** | **Preserved** | **Preserved** | **Preserved** |
| `~/.cache/orbit/` (legacy cache dir from the removed SQLite index) | Removed | Removed | Preserved | Preserved |
| `~/.config/orbit/{settings,repos}.json` | **Preserved** | Removed | Preserved (cleans repo entry) | Preserved (cleans repo entry) |
| Repo `.orbit/WORKFLOW.md`, `.orbit/settings.json`, Orbit router markers | **Preserved** | **Preserved** | Removed | Removed |
| Repo `.orbit/tasks/` & `ORBIT.md` | **Preserved** | **Preserved** | **Preserved** | Removed |

Need to reinstall or reconfigure harnesses, language, or wake transports? See [Install](install.md).
