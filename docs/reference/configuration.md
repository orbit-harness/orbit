# Configuration Files

Orbit separates **user-global preferences** (`~/.config/orbit/`), **per-repository state & overrides** (`<repo>/.orbit/`), and **disposable local caches** (`~/.cache/orbit/`). Settings files support **JSONC** (`//` and `/* */` comments plus trailing commas) while remaining 100% compatible with plain JSON. Run `orbit config template` (or `--write` to `~/.config/orbit/share/settings.example.jsonc`) for a richly commented, module-categorized reference template.

---

## Precedence order

When Orbit resolves a setting (theme, language, ACP harnesses/profiles, or `Live` tab display), higher-priority sources override lower ones:

1. **CLI flags** (e.g. `orbit tui --theme dark --ascii`, `orbit install --lang zh --transport rex_block`, `orbit bind --transport ... --model ... --thinking ...`)
2. **Environment variables** (`ORBIT_TRANSPORT`, `ORBIT_HERDR_BIN`, `ORBIT_REX_BIN`, `ORBIT_TMUX_BIN`, `ORBIT_TERMD_SOCKET`, `ORBIT_THEME`, `ORBIT_LANG`, `ORBIT_ASCII`, `ORBIT_LIVE_SHOW_THOUGHTS`, `ORBIT_LIVE_HISTORY_LINES`, `ORBIT_CONFIG_DIR`, `ORBIT_HOME`, `ORBIT_TARGET_ROOT`)
3. **Repository override** (`<repo>/.orbit/settings.json`, `<repo>/.orbit/acp-registry.json`)
4. **Global settings** (`~/.config/orbit/settings.json`, `~/.config/orbit/acp-registry.json`)
5. **Built-in defaults** (`transport.default: "auto"`, `transport.fallback_order: ["native_termd", "herdr_pane", "rex_block", "tmux_pane", "acp", "external_card"]`, `language: "en"`, `tui.theme: "obsidian"`, `tui.borders: "auto"`, `tui.terminal_prefix: "ctrl+]"`, `tui.narrow_auto_collapse_cols: 90`, `tui.board_click_enters_terminal: false`, `live_history_lines: 500`, `live_show_thoughts: true`)

---

## Global configuration (`~/.config/orbit/`)

Override the directory location with `ORBIT_CONFIG_DIR` (or `ORBIT_HOME` to relocate `~/.local/bin` and `~/.config/orbit` together).

| File | Managed by | Purpose |
|---|---|---|
| **`settings.json`** | `orbit install --global`, `orbit transport use\|config`, `orbit acp use\|config` | Primary global preferences: installed version, UI language, harnesses, skills, wake transport defaults/fallback order, global-only backend binary/socket overrides, ACP defaults, and Live display settings |
| **`repos.json`** | `orbit init` | Index of repositories initialized with Orbit on this machine |
| **`acp-registry.json`** *(optional)* | User-authored | Custom ACP v1 harness entries or command overrides merged over Orbit's built-in 14-harness catalog |
| **`tmux-popup.conf`** *(optional)* | `orbit install --global --tui-popup` | Optional `tmux` keybinding snippet for launching `orbit tui --popup` |
| **`share/`** | `orbit install --global` / `orbit update` | Extracted templates, `WORKFLOW.md`, `harnesses.json`, `skills/manifest.json`, and commented `settings.example.jsonc` |

### Example `~/.config/orbit/settings.json`

```json
{
  "schema_version": 1,
  "orbit_version": "0.3.6",
  "language": "en",
  "harnesses": ["antigravity", "pi"],
  "acp_harnesses": ["antigravity", "pi"],
  "acp_profiles": {
    "antigravity": { "model": "Gemini 3.1 Pro", "thinking": "high" },
    "pi": { "thinking": "medium" }
  },
  "transport": {
    "default": "auto",
    "fallback_order": [
      "native_termd",
      "herdr_pane",
      "rex_block",
      "tmux_pane",
      "acp",
      "external_card"
    ],
    "backends": {
      "rex_block": { "enabled": true },
      "herdr_pane": { "enabled": true }
    }
  },
  "live_history_lines": 500,
  "live_show_thoughts": true,
  "skills": [
    "create-task", "bind-task", "fork-task", "task-cleaner",
    "learn-from-target", "dream-reflect", "report-issue", "pre-pr-review"
  ],
  "enable_tui_popup": false,
  "enable_global_router": true,
  "enable_agent_hooks": true,
  "updated_at": "2026-12-25 22:00"
}
```

### Key fields explained

- **`language`**: `"en"` or `"zh"` — localizes `orbit install`, `orbit init`, bare `orbit`, and `orbit tui` chrome while keeping machine-parsed `state.md` protocol keys in English.
- **`acp_harnesses`**: Default harness allowlist probed by `orbit acp doctor` (configure with `orbit acp use antigravity pi`).
- **`acp_profiles`**: Per-harness default `model` and `thinking` applied automatically on ACP wakes (configure with `orbit acp config --harness ... --model ... --thinking ...`).
- **`transport`**: Wake transport configuration (`default`, `fallback_order`, and per-backend `backends.<name>.{enabled, bin, socket}`). Configure at install time (`orbit install --global --transport <backend>`) or anytime via `orbit transport use <backend>`, `orbit transport config --fallback ... --bin ...`, and inspect selection reasoning with `orbit transport doctor`. **`native_termd`** is Orbit's built-in zero-dependency native PTY transport (embedded directly inside `orbit tui` Tab `2` `Agents`); external multiplexer seats (`herdr_pane`, `rex_block`, `tmux_pane`) support live same-session watching via `orbit watch`; Headless ACP seats (`acp`) run over stdio JSON-RPC and are monitored in `orbit tui` `Agents`.
- **`tui`**: Nested under `"tui": { ... }` (`theme`, `borders`/`border_mode`, `terminal_prefix`, `narrow_auto_collapse_cols` default `90`, `board_click_enters_terminal` default `false`, `live_history_lines`, `live_show_thoughts`, and `keybindings`). Under `tui.keybindings`, override high-frequency keys (`terminal_prefix`, `toggle_sidebar`, `spawn_seat`, `new_task`, `focus_terminal`, `exit_terminal`, `cycle_theme`, `open_diff`, `open_help`, `toggle_logs`, `command_palette`, `tab_1..4`); invalid or conflicting bindings fall back to defaults with a startup warning toast and update bottom-bar hints and `?` Help dynamically.
- **`live_history_lines` / `live_show_thoughts`**: Memory cap (range `50..=10000`, default `500`) and `[THOUGHT]` visibility for `orbit tui` Tab `2` (`Agents` ACP stream) and `orbit acp logs`.
- **`enable_global_router`**: Installs a ~28-word conditional global router that activates **only** when `ORBIT.md` exists in the current workspace.
- **`enable_agent_hooks`**: Default `true` (`false` via `orbit install --global --no-hooks`, preserved across `orbit update` and `--refresh`). Installs non-destructive seat-status hook/extension adapters for the selected `harnesses` (`antigravity`, `pi`, `codex`, `claude-code`, `opencode`) without touching existing user/Herdr/Orca hooks or `~/.codex/config.toml`; removed cleanly by `orbit uninstall` and inspected read-only by `orbit doctor`.
- **Legacy `enable_local_index`**: Removed together with the SQLite query cache. Older `settings.json` files that still contain it load cleanly (the key is ignored) and the next save omits it.

### Runtime telemetry

| Setting | Default | Effect |
|---|---|---|
| `ORBIT_SEAT_STATUS_STALE_SECS` | 600 | Maximum age in seconds of ACP, hook and probe observations. Daemon crash and stall states persist until recovery. |
| `ORBIT_HOOK_HEARTBEAT_SECS` | 12 | Minimum interval in seconds between redundant working heartbeats in `orbit hook report`. State changes bypass the throttle. |
| `ORBIT_HOOK_DEBUG_LOG` | unset | Optional file for a copy of dropped hook diagnostics, including failures to resolve the workspace. |
| `PI_CODING_AGENT_DIR` | `~/.pi/agent` | Pi base directory for install, doctor and uninstall. Orbit expands a leading `~/` and uses `extensions/orbit-seat-status.ts`. |

Orbit records unmatched and ambiguous reports in `.orbit/daemon/hook-drops.log`. The file resets before a write would exceed 64 KiB. Check the reason, pane handles, agent session ID, PID and working directory when diagnosing routing. These fields may identify local sessions.

---

## Per-repository configuration & state (`<repo>/.orbit/`)

All `.orbit/` files are excluded from Git by default (`.gitignore` / `.git/info/exclude`) and shared automatically across linked Git worktrees via the canonical main repo root.

| Path | Purpose |
|---|---|
| **`.orbit/settings.json`** *(optional)* | Repo-local overrides for `skills` (delta syntax like `["-dream-reflect", "+fork-task"]`), `transport`, `acp_harnesses`, `acp_profiles`, `live_history_lines`, and `live_show_thoughts` (`--local` flags on `orbit transport use\|config` and `orbit acp use\|config`) |
| **`.orbit/acp-registry.json`** *(optional)* | Repo-local ACP adapter definitions or overrides |
| **`.orbit/roles/<id>/ROLE.md`** *(optional)* | Repo-level custom role definitions or overrides (single YAML-frontmatter Markdown file with `id`, `description`, optional `status: active\|retired`; layers: `builtin < ~/.config/orbit/roles/ < .orbit/roles/ < .orbit/tasks/<id>/roles/`, with `.orbit/reviewer.md` fallback for `reviewer`) |
| **`.orbit/sessions.json`** | Human-bound role seats (`<role>` or multi-seat `<role>:<slot>`, e.g. `planner`, `executor:backend`, `reviewer:security`, `tracker`, or custom roles) with transport (`native_termd`, `herdr_pane`, `rex_block`, `tmux_pane`, `acp`, `pi_rpc`, `external_card`), `handle`, `acp_session_id`, `cwd`, and optional per-seat `model`/`thinking` overrides |
| **`.orbit/install-manifest.json`** | Schema v3 checksum manifest for vendored/repo installs |
| **`.orbit/project-profile.md`** *(optional)* | Repo profile and `<!-- orbit:learned:start/end -->` block used by `/learn-from-target` and `/dream-reflect` (preserved across updates) |
| **`.orbit/daemon/`** | `pid.json`, `daemon.log`, and `effects.jsonl` written while `orbitd` is running |
| **`.orbit/seat-status/<task>/<seat>.json`** | Volatile per-seat runtime status snapshots (`working`, `blocked`, `idle`, `crashed`, `stalled`, wake acks, live deferrals) written atomically by `orbit hook report` and `orbitd` with zero `board_revision` churn |
| **`.orbit/tasks/<id>/`** | Task workspace: `events.jsonl` + `state.json` (v5 source of truth), projected `state.md` (with `## Team` table), local `roster-seen/<seat>.json` peer-awareness snapshots (non-revisioned), durable `records.md` / `README.md`, `stages/`, `assets/`, and `runs/` |
| **`.orbit/shared/`** | Cross-task `README.md` resource claims, shared scripts, baselines, and `findings.md` |

---

## Local cache (`~/.cache/orbit/`)

- **`~/.cache/orbit/index.sqlite`**: Legacy file from the removed SQLite search index. `orbit search` now scans `.orbit/` directly and never reads or writes this file; any leftover `~/.cache/orbit/index.sqlite` is safe to delete.
