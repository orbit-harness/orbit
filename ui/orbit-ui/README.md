# `orbit-ui` — Isolated Neovim Terminal Cockpit *(Deprecated in v0.3)*

> **Deprecation notice (v0.3 → v0.4):** `ui/orbit-ui` is superseded by the native Rust **`orbit tui`** cockpit bundled with the `orbit` CLI (zero Neovim dependency, sub-2ms startup, native v5 Decision Cards, Active Slices, and live Role Seat Roster with identical keymaps). `ui/orbit-ui` remains functional and CI-tested through `v0.3.x`, and is scheduled for removal in `v0.4`.
>
> **1-command migration:**
> ```bash
> /path/to/orbit/ui/orbit-ui/bin/orbit-ui --uninstall && orbit install --global && orbit tui
> ```

An optional, zero-pollution Neovim `0.10+` terminal cockpit for Orbit (`ui/orbit-ui/`). Runs under `NVIM_APPNAME=orbit` (never touching `~/.config/nvim` or adopting repos' `.orbit/` directories), works in plain terminals and `tmux >= 3.2` popups, and routes every board mutation through `coord.py` with `flock` + CAS revision checks.

## Quick setup

```bash
# Prerequisites: Neovim >= 0.10, Python 3.10+, git (tmux >= 3.2 optional)
/path/to/orbit/ui/orbit-ui/bin/orbit-ui --install   # symlinks ~/.local/bin/orbit-ui (or --name orbit)
orbit-ui --sync                                     # one-time deterministic pinned plugin install
orbit-ui --init-config                              # optional ~/.config/orbit/config.toml
orbit-ui --checkhealth                              # verify nvim, python3, git, tmux, OSC 52
```

*(Works offline via `orbit-ui --no-plugins`, or ASCII-only via `orbit-ui --ascii`.)*

## Launch options

```bash
orbit-ui                          # Open cockpit for current project
orbit-ui --root /path/to/repo     # Target another Orbit-enabled repository
orbit-ui --task startup_latency   # Jump straight to a task
orbit-ui --popup                  # Open in a tmux >= 3.2 popup (auto-falls back outside tmux)
orbit-ui --readonly               # Read-only inspection (disables coord.py mutations & file edits)
```

Optional `~/.tmux.conf` binding:

```tmux
bind-key O display-popup -E -w 92% -h 90% -d "#{pane_current_path}" "~/.local/bin/orbit-ui"
```

## Keymaps (Viewer-First `[VIEW]` mode)

| Key | Action |
|---|---|
| `1` / `2` / `3` (or `<Space>1/2/3`) | Switch between **`[Board]`**, **`[Files]`**, and **`[Diff]`** from any pane |
| `<Ctrl-p>` | Fuzzy Command Palette (tasks, files, `coord.py` actions) |
| `<CR>` / `<Space>` (left rail) | Fold/unfold task dirs, `stages/`, folders, or Diffview folders; open files on right |
| `f` / `F` (left rail) | Fuzzy file finder (`mini.pick`) / Live grep |
| `e` / `<Ctrl-s>` / `<Esc>` | Enter `[EDIT]` on editable files; save & return to `[VIEW]`; back to rail |
| `l` / `d` / `g` / `H` | Toggle bottom `runs/*.log` auto-tail split; open smart `[Diff]` (`g` scope, `H` history) |
| `z` / `w` / `]c` / `[c` / `v` (Diffview) | Toggle hunks vs full file; synced wrap; next/prev hunk; single/side-by-side panes |
| `h` / `D` / `S` / `p` | Floating Markdown `handoff`, `decide`, `set-state`, or copy pickup prompt (OSC 52) |
| `c` / `C` / `?` / `q` | Toggle `Closed` tasks, `CLAIMS`, keymap help, or quit |

To remove the user-global symlink later: `/path/to/orbit/ui/orbit-ui/bin/orbit-ui --uninstall`. If upgrading from a legacy Blueberry terminal UI install, verify and remove any dangling legacy symlink in `~/.local/bin` before installing `orbit-ui`.
