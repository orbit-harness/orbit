# Orbit UI (`orbit tui` & `ui/`)

Orbit ships a **bundled native Rust terminal cockpit (`orbit tui`)** directly inside the `orbit` binary — zero Neovim or runtime dependencies, SSH-friendly, and backed by the same `.orbit/` storage and CAS safety guarantees.

- **Complete TUI handbook (tabs, themes, mouse, keybindings):** [docs/guides/tui.md](../docs/guides/tui.md)
- **UI extension contract:** [orbit/PROTOCOL.md](../orbit/PROTOCOL.md#2-ui-plugin-contract-ui)

## Available UIs

| UI | Status | Runtime | Description |
|---|---|---|---|
| **`orbit tui`** *(Recommended)* | **Primary (v0.3+)** | Built into `orbit` (`crates/orbit-tui/`, Rust Ratatui) | 4-tab terminal cockpit: **`1 Board`** (tasks, stage progress, live role roster, Decision Cards), **`2 Live`** (real-time ACP transcript, `Single`/`Merged`, `v` thought rail, inline `[PERM]` `a/y/n`), **`3 Files`** (folded Git tree + rendered Markdown), **`4 Diff`** (Side-by-Side + 6-layer diff bar). Supports `terminal`/`gray`/`dark`/`light` themes, mouse/scrollbars/dividers, `--ascii`, and EN/ZH UI. |
| **`orbit-ui`** ([ui/orbit-ui/](orbit-ui/README.md)) | **Deprecated in v0.3 → removed in v0.4** | Neovim `>= 0.10` (`NVIM_APPNAME=orbit`), Python `3.10+`, `git` | Legacy isolated Neovim cockpit; kept tested through `v0.3.x`. Migrate with `orbit-ui --uninstall && orbit install --global && orbit tui`. |

## Quick launch (`orbit tui`)

```bash
orbit tui                     # auto-detects terminal colors & saved language
orbit tui --theme dark        # themes: terminal (default) | gray | dark | light
orbit tui --ascii             # pure ASCII borders & symbols (or ORBIT_ASCII=1)
ORBIT_LANG=zh orbit tui       # Chinese UI chrome (keep state.md keys English)
orbit tui --readonly          # inspect boards/diffs without allowing mutations
```

Core shortcuts: `1`/`2`/`3`/`4` switch tabs · `Tab` cycle focus · `h`/`D`/`S` handoff/decide/set-state · `a` answer Decision Card · `m`/`v`/`t` Live view/thoughts/tools · `T` cycle theme · `Ctrl-P` palette · `?` help · `q` quit.

## Building a custom UI plugin

Any custom UI (for example a web UI, desktop app, or IDE extension) can integrate with Orbit by following three rules from [orbit/PROTOCOL.md](../orbit/PROTOCOL.md#2-ui-plugin-contract-ui):

1. **Discover `orbit` (or `coord.py`) dynamically:** prefer `orbit` CLI JSON/CAS commands; for legacy v4 fallback, resolve `ORBIT_COORD_SCRIPT` → `<target_repo>/.orbit/tools/coord.py` → `<orbit_repo>/orbit/tools/coord.py`.
2. **Read via JSON & validate `schema_version`:** shell out to `orbit status --format json` / `coord.py status --all --format json`.
3. **Mutate exclusively via CAS-checked commands:** pass `--expected <board_revision>` and treat `.orbit/*/state.md`, `ORBIT.md`, `.orbit/shared/README.md`, and `.orbit/tasks/README.md` as read-only buffers.
