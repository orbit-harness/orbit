# Orbit UI Plugins (`ui/`)

Optional, stateless UI lenses built on top of **`orbit/`**'s `coord.py` JSON/CAS protocol. Every UI is completely optional and never modifies adopting repositories' `.orbit/` structure or requires a daemon inside `orbit/`.

See [orbit/PROTOCOL.md](../orbit/PROTOCOL.md#2-ui-plugin-contract-ui) for the full UI contract.

## Available UIs

| UI | Directory | Runtime | Description |
|---|---|---|---|
| **`orbit-ui`** | [ui/orbit-ui/](orbit-ui/README.md) | Neovim `>= 0.10` (`NVIM_APPNAME=orbit`), Python `3.10+`, `git`, optional `tmux >= 3.2` | Isolated SSH-friendly terminal cockpit for multi-task triage, rendered Markdown, `runs/*.log` tailing, and side-by-side Git diffs |

## Building a new UI plugin

Any new UI (for example `ui/orbit-web/`, an IDE extension, or another TUI) can drop into `ui/<name>/` by following three rules from [orbit/PROTOCOL.md](../orbit/PROTOCOL.md#2-ui-plugin-contract-ui):

1. **Discover `coord.py` dynamically:** `ORBIT_COORD_SCRIPT` → `<target_repo>/.orbit/tools/coord.py` → `<orbit_repo>/orbit/tools/coord.py`.
2. **Read via JSON & validate `schema_version`:** shell out to `coord.py status --all --format json` (and `status --task <id>` / `check`).
3. **Mutate exclusively via CAS-checked `coord.py`:** pass `--expected <board_revision>` and `--msg-file -`, handle exit codes `0` / `2` / `3` / `4`, and treat `.orbit/*/state.md`, `ORBIT.md`, `.orbit/shared/README.md`, and `.orbit/tasks/README.md` as read-only buffers.
