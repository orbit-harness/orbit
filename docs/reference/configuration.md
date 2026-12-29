# Configuration Files

Orbit separates **user-global preferences** (`~/.config/orbit/`), **per-repository state & overrides** (`<repo>/.orbit/`), and **disposable local caches** (`~/.cache/orbit/`). All files are plain JSON or Markdown.

---

## Precedence order

When Orbit resolves a setting (theme, language, ACP harnesses/profiles, or `Live` tab display), higher-priority sources override lower ones:

1. **CLI flags** (e.g. `orbit tui --theme dark --ascii`, `orbit install --lang zh --transport rex_block`, `orbit bind --transport ... --model ... --thinking ...`)
2. **Environment variables** (`ORBIT_TRANSPORT`, `ORBIT_HERDR_BIN`, `ORBIT_REX_BIN`, `ORBIT_TMUX_BIN`, `ORBIT_TERMD_SOCKET`, `ORBIT_THEME`, `ORBIT_LANG`, `ORBIT_ASCII`, `ORBIT_LIVE_SHOW_THOUGHTS`, `ORBIT_LIVE_HISTORY_LINES`, `ORBIT_CONFIG_DIR`, `ORBIT_HOME`, `ORBIT_TARGET_ROOT`)
3. **Repository override** (`<repo>/.orbit/settings.json`, `<repo>/.orbit/acp-registry.json`)
4. **Global settings** (`~/.config/orbit/settings.json`, `~/.config/orbit/acp-registry.json`)
5. **Built-in defaults** (`transport.default: "auto"`, `transport.fallback_order: ["native_termd", "herdr_pane", "rex_block", "tmux_pane", "acp", "external_card"]`, `language: "en"`, `tui_theme: "terminal"`, `live_history_lines: 500`, `live_show_thoughts: true`)

---

## Global configuration (`~/.config/orbit/`)

Override the directory location with `ORBIT_CONFIG_DIR` (or `ORBIT_HOME` to relocate `~/.local/bin` and `~/.config/orbit` together).

| File | Managed by | Purpose |
|---|---|---|
| **`settings.json`** | `orbit install --global`, `orbit transport use\|config`, `orbit acp use\|config` | Primary global preferences: installed version, UI language, harnesses, skills, wake transport defaults/fallback order, global-only backend binary/socket overrides, ACP defaults, and Live display settings |
| **`repos.json`** | `orbit init` | Index of repositories initialized with Orbit on this machine |
| **`acp-registry.json`** *(optional)* | User-authored | Custom ACP v1 harness entries or command overrides merged over Orbit's built-in 14-harness catalog |
| **`tmux-popup.conf`** *(optional)* | `orbit install --global --tui-popup` | Optional `tmux` keybinding snippet for launching `orbit tui --popup` |
| **`share/`** | `orbit install --global` / `orbit update` | Extracted templates, `WORKFLOW.md`, `harnesses.json`, and `skills/manifest.json` |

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
  "updated_at": "2026-12-25 22:00"
}
```

### Key fields explained

- **`language`**: `"en"` or `"zh"` — localizes `orbit install`, `orbit init`, bare `orbit`, and `orbit tui` chrome while keeping machine-parsed `state.md` protocol keys in English.
- **`acp_harnesses`**: Default harness allowlist probed by `orbit acp doctor` (configure with `orbit acp use antigravity pi`).
- **`acp_profiles`**: Per-harness default `model` and `thinking` applied automatically on ACP wakes (configure with `orbit acp config --harness ... --model ... --thinking ...`).
- **`transport`**: Wake transport configuration (`default`, `fallback_order`, and per-backend `backends.<name>.{enabled, bin, socket}`). Configure at install time (`orbit install --global --transport <backend>`) or anytime via `orbit transport use <backend>`, `orbit transport config --fallback ... --bin ...`, and inspect selection reasoning with `orbit transport doctor`. Interactive Terminal seats (`native_termd`, `herdr_pane`, `rex_block`, `tmux_pane`) support live same-session watching via `orbit watch`; Headless ACP seats (`acp`) run over stdio JSON-RPC and are monitored in `orbit tui` `Live`.
- **`live_history_lines` / `live_show_thoughts`**: Memory cap (range `50..=10000`, default `500`) and `[THOUGHT]` visibility for `orbit tui` Tab `2` (`Live`) and `orbit acp logs`.
- **`enable_global_router`**: Installs a ~28-word conditional global router that activates **only** when `ORBIT.md` exists in the current workspace.
- **Legacy `enable_local_index`**: Removed together with the SQLite query cache. Older `settings.json` files that still contain it load cleanly (the key is ignored) and the next save omits it.

---

## Per-repository configuration & state (`<repo>/.orbit/`)

All `.orbit/` files are excluded from Git by default (`.gitignore` / `.git/info/exclude`) and shared automatically across linked Git worktrees via the canonical main repo root.

| Path | Purpose |
|---|---|
| **`.orbit/settings.json`** *(optional)* | Repo-local overrides for `skills` (delta syntax like `["-dream-reflect", "+fork-task"]`), `transport`, `acp_harnesses`, `acp_profiles`, `live_history_lines`, and `live_show_thoughts` (`--local` flags on `orbit transport use\|config` and `orbit acp use\|config`) |
| **`.orbit/acp-registry.json`** *(optional)* | Repo-local ACP adapter definitions or overrides |
| **`.orbit/sessions.json`** | Human-bound role seats (`planner`, `executor`, `reviewer`) with transport (`native_termd`, `herdr_pane`, `rex_block`, `tmux_pane`, `acp`, `pi_rpc`, `external_card`), `handle`, `acp_session_id`, `cwd`, and optional per-seat `model`/`thinking` overrides |
| **`.orbit/install-manifest.json`** | Schema v3 checksum manifest for vendored/repo installs |
| **`.orbit/project-profile.md`** *(optional)* | Repo profile and `<!-- orbit:learned:start/end -->` block used by `/learn-from-target` and `/dream-reflect` (preserved across updates) |
| **`.orbit/daemon/`** | `pid.json`, `daemon.log`, and `effects.jsonl` written while `orbitd` is running |
| **`.orbit/tasks/<id>/`** | Task workspace: `events.jsonl` + `state.json` (v5 source of truth), projected `state.md`, durable `README.md`, `stages/`, `assets/`, and `runs/` |
| **`.orbit/shared/`** | Cross-task `README.md` resource claims, shared scripts, baselines, and `findings.md` |

---

## Local cache (`~/.cache/orbit/`)

- **`~/.cache/orbit/index.sqlite`**: Legacy file from the removed SQLite search index. `orbit search` now scans `.orbit/` directly and never reads or writes this file; any leftover `~/.cache/orbit/index.sqlite` is safe to delete.
