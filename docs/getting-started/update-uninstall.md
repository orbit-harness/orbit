# Update & Uninstall

Orbit updates globally once for all repositories (with fail-closed `SHA256SUMS` verification) and uninstalls safely by default. Existing repository `.orbit/tasks/` boards stay in place unless you explicitly pass `--repo --purge-tasks`.

`orbit update` upgrades the installed binary and refreshes global skills / templates / Orbit-managed hooks. It does **not** re-open the install wizard. To change language, harnesses, skills, wake transport, or hooks after an update, run `orbit install --global` on a TTY and choose **Reconfigure**.

---

## 1. Update Orbit globally

### Version channels

| Command | Target |
|---|---|
| `orbit update` | Latest **stable** GitHub Release (`/releases/latest`). Pre-releases are ignored. |
| `orbit update --version <tag>` | That exact tag, including a pre-release such as `v0.3.7-rc.5`. |
| `orbit update --pre` | Newest release on the releases list, including pre-releases. Ignored when `--version` is set. |

Orbit compares the selected online release with your installed version before downloading. For example, `0.3.7-rc.3` is newer than `0.3.6` under SemVer. In that case even `orbit update --dry-run` rejects the downgrade. Use `orbit update --pre` to include pre-releases. To install an older version deliberately, pin it with `--version v0.3.6` or use `--force`.

### After applying an update

After `orbit update --apply`, builds with daemon support try to restart running `orbitd` instances in registered repositories using the installed binary. Idle repositories stay idle. Check `restarted_daemons` in JSON and run `orbit daemon status --format text` in any repository that still shows the old version. Use `orbit daemon start --background` there to retry.

With hooks enabled, `hook_reload_hints` lists what to reload. Run `/reload` in Pi or `/skills reload` in Antigravity, or restart either session. Restart Claude Code and OpenCode sessions. Restart Codex CLI and use `/hooks` if trust is pending.

### Via `orbit update` (CLI)

```bash
# Interactive online self-update (fetches GitHub Releases, verifies SHA256SUMS, shows CHANGELOG delta):
orbit update

# Preview what will change without modifying any files:
orbit update --dry-run

# Apply non-interactively (no confirmation prompt):
orbit update --yes          # equivalent to: orbit update --apply

# Stay on / move to a specific tag:
orbit update --version v0.3.7-rc.5 --dry-run
orbit update --version v0.3.7-rc.5 --yes

# Include pre-releases when resolving "latest":
orbit update --pre --dry-run

# Force re-download and skill/hook refresh even if already on the target version:
orbit update --yes --force
```

On a TTY, `orbit update` without `--dry-run` / `--apply` / `--yes` prints the verified preview and asks `Apply this verified update?`. If the installed version already matches the resolved target, it prints `Orbit is already up to date` and exits unless `--force` is passed.

### What `orbit update` updates vs what it never touches

**Updates / refreshes**

- The `orbit` binary at `~/.local/bin/orbit` (or `--bin-dir`)
- Global skills and templates under the selected harness skill dirs and `~/.config/orbit/share/`
- Orbit-managed agent hook / extension adapters for harnesses already saved in `settings.json` (unless `enable_agent_hooks` is `false`)
- `settings.json` fields that the refresh rewrites, notably `orbit_version` and `updated_at`. Saved language, harness list, skills, transport, and `enable_agent_hooks` are reused

**Never touches**

- Existing repository `.orbit/tasks/<id>/` task state (`state.md`, `state.json`, `events.jsonl`, records)
- `ORBIT.md` and other per-repo board files
- User-owned, non-Orbit hooks and config (for example Herdr / Orca entries, custom skills, `~/.codex/config.toml`)
- `~/.config/orbit/settings.json` secrets you set yourself, beyond the refresh fields above

After updating, you can re-enter configuration at any time:

```bash
orbit install --global              # TTY: Keep existing / Reconfigure / Cancel
orbit install --global --refresh    # reuse saved settings, no wizard
```

### Cross-version hook upgrade

Hook adapters landed in `v0.3.7-rc.3`. When upgrading from an older binary such as `v0.3.7-rc.2`:

1. The first `orbit update --version v0.3.7-rc.3 --yes` is executed by the **old** binary. That updater replaces the binary, then asks the **new** binary to run `orbit install --global --refresh`.
2. In a live rc.2 → rc.3 test, that first update **did** install hooks for harnesses already listed in `settings.json`, and left existing `.orbit/tasks/` files unchanged.
3. Confirm with `orbit doctor`. If a selected harness still shows `missing`, run `orbit update --apply --force` or `orbit install --global` with the new binary.
4. Reload already-open agent sessions so the new adapters load (**Pi:** `/reload`; **Antigravity:** `/skills reload`; **Codex / Claude Code / OpenCode:** start a new session).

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
    After upgrading Orbit, reload skills in your open coding agent session (**Antigravity:** `/skills reload` · **Pi:** `/reload` · **Codex / Claude Code / OpenCode:** start a new session) so newly updated skills (`/create-task`, `/bind-task`, etc.) and hook adapters take effect.

---

## 2. Uninstall Orbit (safe by default)

### What uninstall prints before deleting

`orbit uninstall --dry-run` and the default interactive TTY prompt print the same inventory **before** any deletion:

- `Removed (N):` followed by each path (`~/.local/bin/orbit`, Orbit-owned skill dirs, managed Pi / OpenCode hook files, `~/.config/orbit/share`)
- `Cleaned Orbit markers (your own rules preserved):` for shared JSON / Markdown files where only Orbit entries are stripped (`hooks.json`, Claude `settings.json`, global `AGENTS.md`)
- `Preserved config (pass --purge to delete):` listing `settings.json`, `repos.json`, and `trust.json`
- `Note: project-local .orbit/ task boards were not touched.`

The TTY prompt is `Proceed with uninstalling Orbit? [y/N]`. Answering `n` cancels with no changes. Non-interactive uninstall without `--yes` exits 2 and deletes nothing. `scripts/uninstall.sh` delegates to this same binary preview when `orbit` is present.

`--repo` prints a similar inventory for the current workspace and asks `Proceed with removing Orbit scaffolding from this repository? [y/N]`.

### Global uninstall (binary, skills, hooks, cache)

```bash
# Preview every path that will be removed or preserved (zero mutations):
orbit uninstall --dry-run

# Safe global uninstall (removes binary, Orbit-owned skills, Orbit hook adapters,
# router markers, and cache; preserves ~/.config/orbit/{settings,repos,trust}.json
# and all repo .orbit/ tasks):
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
| Orbit-owned global skills (`~/.agents/skills/`, `~/.pi/agent/skills/`, `~/.claude/skills/`, `~/.config/opencode/skills/`) | Removed | Removed | Preserved | Preserved |
| Orbit-managed agent hooks / extensions (`orbit-seat-status` entries or files for Antigravity, Pi, Codex, Claude Code, OpenCode) | Removed / stripped | Removed / stripped | Preserved | Preserved |
| User / other-tool hooks (Herdr, Orca, custom skills, custom `AGENTS.md` rules) | **Preserved** | **Preserved** | **Preserved** | **Preserved** |
| `~/.cache/orbit/` (legacy cache dir from the removed SQLite index) | Removed | Removed | Preserved | Preserved |
| `~/.config/orbit/{settings,repos}.json` | **Preserved** | Removed | Preserved (cleans repo entry) | Preserved (cleans repo entry) |
| Repo `.orbit/WORKFLOW.md`, `.orbit/settings.json`, Orbit router markers | **Preserved** | **Preserved** | Removed | Removed |
| Repo `.orbit/tasks/` & `ORBIT.md` | **Preserved** | **Preserved** | **Preserved** | Removed |

Need to reinstall or reconfigure harnesses, language, or wake transports? See [Install](install.md). After a global uninstall that preserved `settings.json`, `orbit install --global` can reuse that file; `--purge` removes it, so the next install is treated as a fresh setup.
