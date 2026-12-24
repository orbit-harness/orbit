# RFC 0001: Modular `coord_lib` Refactor and Lightweight `blue-ui` Neovim Cockpit

- **Status:** Stage 1 Complete · Stage 2 Revised (`blue-ui` Neovim Cockpit) — Ready for Review
- **Base Release:** `v0.1.0` (`97db25c9aa1b69de22ca0b46cf1defce33ebebf3`)
- **Feature Branch:** `feat/v0.2-modular-coord-and-panel`
- **Created:** 2026-12-12 · **Revised:** 2026-12-13

---

## 1. Motivation & Stage 2 Pivot

Blueberry is built for **one developer orchestrating multiple model-tiered agents** (`Planner ↔ Executor (+ Reviewer)` or `Solo`) across **multiple parallel tasks and harnesses** (Pi, Antigravity, Codex CLI, Claude Code) with minimal always-on context (`<=110` words) and plain-Markdown state in `.coworkers/`.

Following the completion of **Stage 1** (`8d8d696`, splitting the `2,089`-line `coord.py` monolith into `coord_lib/`), we re-evaluated Stage 2 against real daily multi-agent workflows (SSH terminal + `tmux`, with `code-server` already used when browsing code in a browser) and made two pragmatic refinements:

1. **Replace the raw `curses` TUI with an isolated, lightweight Neovim `0.10+` cockpit (`blue-ui`):**
   Blueberry's primary terminal tasks are reading rendered Markdown (`state.md`, `stages/*.md`), auditing `git diff`, inspecting/making quick edits to code, and tailing `runs/` logs. Re-implementing text editing, wide-character wrapping, Markdown rendering, and split diff paging in `curses` (or Go/Rust/Textual) reinvents a fragile editor. Leveraging Neovim `0.10+` native Lua APIs delivers a full-featured, responsive cockpit in ~300–450 lines of Lua.
2. **Defer the standalone Next.js Web Panel to Stage 3:**
   In Stage 2 (single-project, stateless), a Next.js Web Panel largely duplicates `code-server` (code browsing, diffs, Markdown, logs). A dedicated WebUI becomes genuinely differentiated in Stage 3 when paired with an optional watcher daemon for multi-repo aggregation, PR/CI tracking, stall/gate push alerts, and iPhone Safari PWA triage.

---

## 2. Non-Negotiable Invariants & 4-Boundary Isolation

All work under this RFC preserves Blueberry's core guarantees:

1. **Zero-daemon Layer 0 Core:** `AGENTS.md` (`<=110` words), `.coworkers/*.md`, and stdlib Python 3.10+ `coord.py` remain 100% functional without any server, database, Neovim, or network access.
2. **Markdown + `coord.py` as Sole Source of Truth (SSOT):** Every UI surface is a stateless lens. All state mutations (`handoff`, `decide`, `close-task`, `claim`, `release`) go exclusively through `coord.py` with advisory `flock` and CAS `--expected`.
3. **Word budgets & test contracts intact:** All static footprint limits in [tests/test_assets.py](../../tests/test_assets.py) (`project.md <= 110`, `WORKFLOW.md <= 550`, `tools/README.md <= 400`, etc.) remain green.
4. **Root `package.json` untouched:** Root [package.json](../../package.json) stays dependency-free and script-free (exporting only `pi.skills`).
5. **Explicit human gates & clean-room design:** No silent push, auto-cleanup, auto-expiry, or destructive defaults. All designs and implementations are original clean-room work.

### 2.1 Four Isolation Boundaries for `blue-ui`

`blue-ui` is strictly isolated from running Blueberry agent sessions and adopting repositories:

1. **Process & lock isolation:** `blue-ui` is an on-demand, stateless cockpit (zero background daemon). Opening, closing, or killing it never interrupts running agents (`agy`, `pi`, `claude`, `codex`) or jobs, and it never holds persistent locks.
2. **Concurrency isolation (CAS + `flock` + read-only buffers):** `blue-ui` never writes `.coworkers/*.md` directly. A `BufReadPost`/`BufNewFile` autocmd sets `modifiable = false, readonly = true` on all 4 coord-managed files (`COWORKERS.md`, `.coworkers/shared/README.md`, `.coworkers/tasks/README.md`, `.coworkers/tasks/*/state.md`) plus `runs/**`, preventing accidental `:w` bypasses while keeping `stages/*.md`, `tasks/<id>/README.md`, and repo code editable. Mutations call `coord.py --expected <board_revision>` via `--msg-file -`; if a running agent updates `state.md` first, `coord.py` fails closed with **exit `3`** (`stale_board_revision`) and `blue-ui` warns + refreshes.
3. **Repository isolation:** Nothing from `bin/blue-ui` or `nvim/` is copied into adopting projects' `.coworkers/` directories. Adopting repos stay zero-config and zero-Node.
4. **Neovim & shell isolation (`NVIM_APPNAME=blue`):** Launched via `NVIM_APPNAME=blue nvim -u "$REPO/nvim/init.lua"` with `vim.opt.rtp:prepend(...)` and **without** overriding `$XDG_CONFIG_HOME`. Personal `~/.config/nvim/` and `~/.local/share/nvim/` are never touched, child CLIs (`git`, `gh`, `agy`, `pi`) keep their normal `$XDG_CONFIG_HOME`, and `~/.config/blue/local.lua` remains available for optional user overrides.

---

## 3. Stage 1 — Modular Refactor of `coord.py` → `coord_lib/` *(Completed at `8d8d696`)*

- Reduced `toolkit/general/tools/coord.py` from `2,089` lines to a thin `101`-line CLI entrypoint preserving `importlib.util.spec_from_file_location`, `coord.os`, `coord.fcntl`, and all CLI flags/JSON schemas/exit codes.
- Extracted 11 pure-stdlib modules under `toolkit/general/tools/coord_lib/`: `__init__.py`, `errors.py`, `validation.py`, `markdown.py`, `claims.py`, `templates.py`, `store.py`, `tasks.py`, `audit.py` (with `install_diff` auto-discovering `coord_lib/*.py`), `formatters.py`, and `cli.py`.
- Updated [INSTALL.md](../../INSTALL.md) and verified `78/78` unit tests passing.

---

## 4. Stage 2 — Lightweight Isolated Neovim Cockpit (`blue-ui`)

**Target Runtime:** Neovim `0.10+` (`NVIM_APPNAME=blue`), Python `3.10+` (`coord.py`), `git`, optional `tmux >= 3.2`.

### 4.1 Standardized `blue` Prefix (Backward-Compatible with `v0.1.0`)

| Surface | Name |
|---|---|
| Launcher CLI | `bin/blue-ui` (symlink to `~/.local/bin/blue-ui` or add `bin/` to `PATH`) |
| Neovim sandbox namespace | `NVIM_APPNAME=blue` (`~/.local/{share,state}/blue`, `~/.cache/blue`, optional `~/.config/blue/local.lua`) |
| Lua module namespace | `nvim/lua/blue/{init,coord,sidebar,watch,health}.lua` |
| Neovim commands | `:BlueOpen`, `:BlueClose`, `:BlueRefresh`, `:BlueSync`, `:checkhealth blue` |
| Environment flags | `BLUE_ASCII=1`, `BLUE_NO_PLUGINS=1`, `BLUE_COORD_ROOT` |
| Existing `v0.1.0` protocol | **Unchanged** (`.coworkers/`, `<!-- blueberry:router:start -->`, `<!-- blueberry:claims:start -->`) |

### 4.2 Repository Layout

```text
blueberry/
  bin/
    blue-ui                     # Launcher: resolves repo/root, handles --popup / direct launch, sets NVIM_APPNAME=blue
  nvim/
    init.lua                    # Prepends repo nvim/ to rtp, core options, mouse, OSC 52, offline-safe plugin loader
    lazy-lock.json              # Version-pinned plugin lockfile committed to repo
    lua/
      plugins.lua               # Minimal pinned plugin spec with strict lazy-loading
      blue/
        init.lua                # Commands (:BlueOpen, :BlueClose, :BlueRefresh, :BlueSync) & keymaps
        coord.lua               # Async coord.py JSON bridge + CAS action runner
        sidebar.lua             # Multi-task scratch buffer, extmarks, responsive resize
        watch.lua               # GPFS/NFS-safe mtime polling & runs/*.log auto-tailing
        health.lua              # :checkhealth blue environment diagnostics
```

### 4.3 Minimal Plugin Stack & Offline Graceful Degradation

Managed via `lazy.nvim` with explicit `lockfile = repo_nvim_dir .. "/lazy-lock.json"` and `change_detection = { enabled = false }` (because `-u` does not redirect `stdpath("config")`). `blue-ui --sync` runs `nvim --headless "+Lazy! restore" +qa` for deterministic pinned installs rather than upgrading to upstream HEAD. Every external plugin call inside `lua/blue/` is wrapped in `pcall(require, ...)`, and `init.lua` never hangs or crashes when offline or behind a proxy (`BLUE_NO_PLUGINS=1` forces pure-Lua core mode):

| Plugin | Lazy Trigger | Responsibility | Offline / Missing Fallback |
|---|---|---|---|
| **`nvim-treesitter`** | `BufReadPost` | Syntax highlighting for code & Markdown (minimal parser set: `markdown`, `markdown_inline`, `python`, `lua`, `json`, `bash`) | Built-in Vim syntax highlighting (no C compiler needed) |
| **`render-markdown.nvim`** | `ft = "markdown"` | Rich inline rendering of `state.md` / `stages/*.md` (headings, tables, checkboxes, callouts) | Plain Markdown text |
| **`diffview.nvim`** | `cmd = "DiffviewOpen"` | Side-by-side Git diff inspection scoped to main repo or task worktree | `:terminal git diff --color=always` |
| **`mini.pick`** | Keymap (`<leader>ff`, `<leader>fg`) | Pure-Lua fuzzy file finder & `git grep` search (`<10 ms` load, **zero `fzf`/`rg` binaries required**) | Native `vim.ui.select()` / `:vimgrep` (optional `fzf-lua` if `fzf` is on `PATH`) |
| **Custom `lua/blue/**`** | Startup | ~300–450 LOC pure-Lua task board, `coord.py` bridge, log watcher & health check | Core module (always present) |

### 4.4 Core Technical Mechanics (Native Neovim 0.10+ APIs)

1. **Async `coord.py` Bridge (`lua/blue/coord.lua`):**
   - **Non-blocking:** Uses `vim.system({"python3", script, "status", "--root", root, "--all", "--format", "json"}, { text = true }, cb)` + `vim.schedule()` so input never freezes.
   - **In-flight guard:** `is_fetching` lock prevents overlapping timer ticks from piling up Python subprocesses.
   - **Schema contract:** Validates `"schema_version": 1` emitted by `coord.py status --format json` and `status --task <id> --format json`, and consumes `"workspace"` and `"board_revision"` directly.
   - **CAS-safe mutations & exact exit-code handling:**
     - **Exit `0`:** Success → refresh sidebar and notify.
     - **Exit `3`:** Stale revision (`code: "stale_board_revision"`), closed-task guard, or claim conflict → warning notification + immediate board refresh (never blind retry).
     - **Exit `4`:** Busy advisory lock (`--timeout`) → transient "coordination lock busy; retry" notice.
     - **Exit `2`:** Invalid input / validation error → display structured error message from stderr JSON.
2. **Multi-Task Sidebar & Responsive Layout (`lua/blue/sidebar.lua`):**
   - Renders grouped task boards (**Attention** → **Active** → collapsible **Closed** → collapsible **Claims**) into a read-only scratch buffer (`buftype=nofile`) using `nvim_buf_set_extmark()` for status badges (`[BLK]`, `[RUN]`, `[REV]`, `[RDY]`, `[STALE?]`).
   - Collapsible `CLAIMS` section (`C` toggle) lists active resource locks with `[STALE?]` badges and a confirmation-gated `x` release action naming `task`, `session`, `resources`, and `job` (disabled under `--readonly`).
   - Buffer-local keymaps (`{ buffer = buf }`) keep standard Vim behavior completely intact in the right-hand pane; `p` copies the selected task's canonical pickup prompt directly into `"+` (OSC 52) and `""`.
   - **Floating Markdown composer (`h` / `D` / `S`):** Instead of a cramped single-line `vim.ui.input()`, opens a centered wrapped scratch float (`72x6`, `filetype=markdown`) with a live `chars/1024` counter, `<C-s>` to submit and `q`/`<Esc>` to cancel; normalizes draft lines into one single line matching `coord_lib/validation.py` (`<= 1024` chars, no embedded newlines) and pipes via `--msg-file -` (stdin).
   - `winfixwidth = true` + `VimResized` adapts sidebar width across breakpoints (`34` cols at `>=120`, `26` cols at `>=90`, `20` cols below) with clean ellipsis truncation.
   - `BLUE_ASCII=1` swaps Nerd Font glyphs for plain ASCII indicators (`[!]`, `[*]`, `[v]`).
3. **GPFS/NFS-Safe State & Log Tracking (`lua/blue/watch.lua`):**
   - `vim.uv.new_timer()` (2–3s interval) runs lightweight `vim.uv.fs_stat()` on **`.coworkers/tasks` (directory mtime)**, **`COWORKERS.md`**, **`.coworkers/shared/README.md`**, and **`.coworkers/tasks/*/state.md`**—catching newly created tasks, claim changes, and board edits without relying on `inotify` (which fails on GPFS/NFS) and spawning `coord.py` only when an `mtime` changes.
   - `FocusLost` / `FocusGained` pause polling when supported and refresh immediately on focus return.
   - Opening a `runs/<id>/*.log` file enables `autoread` + periodic `silent! checktime`, auto-scrolling when the cursor is at the last line (`tail -f` behavior).
4. **High-Leverage Blueberry Workflows:**
   - **Worktree-aware context switching:** Defensively resolves `- Workspace:` from `coord.py` JSON (handling `(current workspace)`, relative paths, and missing directories with fallback to `root`). Passes `-C=<resolved_dir>` explicitly to `:DiffviewOpen` (avoiding `:lcd` vs. new-tab scope mismatch), `git -C <resolved_dir> diff` in fallback mode, and `cwd = resolved_dir` to `mini.pick`.
   - **Visual-Line "Quote → Handoff":** Selecting lines in Visual Line mode (`V`) and pressing `<leader>h` formats `relative/path.py:L42-L58 — ` and pre-fills the floating handoff composer.
   - **One-key Copy Pickup Prompt (`p`):** Copies the canonical `Work on task <id>: ... (rev=...)` prompt into `"+` (OSC 52) and `""`.
   - **Native OSC 52 clipboard & mouse:** Built-in Neovim `0.10` OSC 52 yanks pickup prompts and code over SSH directly to macOS clipboard without X11/`xclip`; `vim.opt.mouse = "a"` enables smooth scrolling and clicking.

### 4.5 Terminal Robustness: No-`tmux` First + `tmux >= 3.2` Popup Support

`blue-ui` is designed to work cleanly **with or without `tmux`**:

- **Default (No-`tmux`):** `blue-ui` runs directly in the current terminal (plain SSH, macOS iTerm2/Ghostty/WezTerm/Terminal.app, `code-server` integrated terminal, `zellij`, `screen`, or a regular `tmux` pane). Zero dependency on `tmux`.
- **Optional `tmux` popup (`blue-ui --popup`):** Uses `tmux display-popup -E -w 92% -h 90% -d <root>` when `$TMUX` is set and `tmux >= 3.2` (adds `-T "Blue"` only when `tmux >= 3.3`). Outside `tmux` or on `tmux < 3.2`, `--popup` gracefully falls back to direct launch in the current terminal.
- **Explicit `--readonly` mode:** `blue-ui --readonly` enforces **both** (a) blocking all `coord.py` write actions in `lua/blue/`, and (b) launching Neovim with `-R` + `nomodifiable` on opened project buffers so no accidental `:w` can happen.
- **Color & capability degradation:** Degrades cleanly across truecolor, `256`-color (`screen-256color` / `tmux-256color`), and 16-color ANSI.
- **Built-in diagnostics (`:checkhealth blue`):** Verifies `nvim >= 0.10`, `python3` + `coord.py`, `git`, optional `gcc` (for Tree-sitter), and when inside `tmux`, reports `tmux` version, `focus-events`, `set-clipboard`, and (gated to `tmux >= 3.3`) `allow-passthrough` with actionable tips.

### 4.6 Startup, Usage & Visual Mockup

```bash
# Direct in any terminal (no tmux required)
blue-ui                       # auto-detects Git common repo root (works from linked worktrees)
blue-ui --root /path/to/proj  # explicit project root
blue-ui --task api_refactor   # jump straight to a task
blue-ui --popup               # tmux popup if inside tmux >= 3.2, else direct launch
blue-ui --readonly            # view-only mode (blocks coord.py writes + Neovim -R/nomodifiable)
blue-ui --sync                # deterministic pinned plugin restore (nvim --headless "+Lazy! restore" +qa)
BLUE_NO_PLUGINS=1 blue-ui     # offline pure-Lua core mode
```

Optional `~/.tmux.conf` one-key binding (uses `~/.local/bin/blue-ui` explicitly since `tmux run-shell` runs a non-login shell):

```tmux
bind-key B run-shell '~/.local/bin/blue-ui --popup --root "#{pane_current_path}"'
```

```text
┌──────────────────────────────┬────────────────────────────────────────────────────────┐
│ Blue  (3 active)             │  # Task: api_refactor                     [BLOCKED]    │
│ ──────────────────────────── │  Owner: executor/b  |  Worktree: ../wt-api-refactor    │
│ ▼ ATTENTION (1)              │                                                        │
│ ▸ [BLK] api_refactor         │  ## Blocked by / Unblock                               │
│         └─ schema mismatch   │  > ! Waiting for Planner decision on `user_id` type    │
│                              │  >   (UUID vs int64) in `src/models/user.py:L42`.      │
│ ▼ ACTIVE (2)                 │                                                        │
│   [RUN] blue_ui_cockpit      │  ## Stage checklist                                    │
│   [REV] auth_fix             │  [x] Extract `coord_lib/store.py`                      │
│                              │  [ ] Update migration schema                           │
│ ▶ CLOSED (12)   [c expand]   │  [ ] Update migration schema                           │
│ ▶ CLAIMS (1)    [C expand]   │                                                        │
│                              │  ## Recent Handoffs                                    │
│                              │  • 21:04 executor/b — Pushed draft, hit schema conflict│
│                              ├────────────────────────────────────────────────────────┤
│                              │  [runs/20261212-2104.log]  (auto-tailing *)            │
│                              │  21:04:11 INFO  Running pytest tests/test_api.py       │
│ ──────────────────────────── │  21:04:13 FAIL  AssertionError: expected str, got int  │
│ <CR> state.md   s stages/    │  21:04:13 INFO  Exited with code 1                     │
│ d    git diff   l runs/log   │                                                        │
│ h/D  handoff    p copy prompt│                                                        │
└──────────────────────────────┴────────────────────────────────────────────────────────┘
 NORMAL | api_refactor (rev: 7a3f) | CAS: OK | q: close                         14:1 / 48
```

### 4.7 Automated Verification (`tests/test_blue_ui.py`)

- Always runs launcher/CLI tests (`--help`, missing `nvim` exit `127`, `--popup` fallback outside `tmux`, Lua module inventory).
- Automatically runs live `nvim --headless` tests (`NVIM_APPNAME=blue BLUE_NO_PLUGINS=1`) when `nvim >= 0.10` is present on `PATH` (auto-skipped otherwise), verifying `blue.coord`, `blue.sidebar` extmarks & truncation, read-only buffer guards, `blue.watch` mtime detection, CAS exit `3` vs. `--msg-file -` handoff, `--readonly`, and `blue.health.check()`.

---

## 5. Stage 3 — Deferred Roadmap

> [!NOTE]
> Superseded and expanded in **[RFC 0002: Orbit v0.3+ Positioning, Storage, Global CLI, Rust TUI & Mutual Wake Roadmap](0002-orbit-v03-architecture-and-roadmap.md)** (which adds typed `state.json`/`events.jsonl` storage + auto-rendered Markdown, global install/update CLI, the Rust `orbit-core` + `Ratatui` TUI replacement for Neovim, mutual Planner ↔ Executor wake-up via `orbit-watch`, and future `libghostty-vt` GUI support).

- **Stage 3A (CLI Power Tools in `coord_lib/`):** `coord.py worktree`, `coord.py exec` (structured `runs/<id>/run.json` + failure taxonomy + git revision pin), `Blocked by task:` DAG, `coord.py doctor`, Quick Action prompt macros.
- **Stage 3B (Attention Push & Async Watchers):** Transition hooks (`.coworkers/hooks/on_transition.*`) with templates for Bark (iOS push), ntfy, Feishu, Telegram, macOS + one-shot `watch-job --pid` / `watch-pr`.
- **Stage 3C (Standalone WebUI + Optional Watcher Daemon):** Deferred until cross-repo aggregation (`~/.blueberry/repos.json`), GitHub/GitLab PR/CI status, background stall alerts, and mobile iPhone Safari PWA triage justify a persistent web surface beyond `code-server`.

---

## 6. Explicit Anti-Bloat Guardrails ("Do NOT Build")

- No PostgreSQL, Redis, Docker Compose, Helm, or Yjs collab servers.
- No native Expo/Xcode iOS app (avoids 7-day free Apple ID re-signing) or Electron desktop wrapper.
- No 31-CLI headless subprocess driver matrix or ACP/MCP config rewriting treadmill.
- No multi-tenant RBAC, workspaces/orgs, guest permissions, billing, or telemetry.
- No squad-leader "delegate and stop" (preserve Blueberry's hands-on Planner core-code + skeptical audit model).
- No hidden Git refs or hook-bypassing auto-commits; no silent claim auto-expiry or auto-cleanup; no `AGENTS.md` growth past `110` words.

---

## 7. Implementation Status Tracker

| Milestone | Scope | Status |
|---|---|---|
| `v0.1.0` Release | Annotated tag at `97db25c9aa1b` on `main` + GitHub Release (`77/77` tests green) | Published |
| **Stage 1** | Refactor `coord.py` (`2,089` → `101` lines) + 11 `coord_lib/*.py` modules + `install-diff` & tests (`8d8d696`) | Published in `v0.1.1` (dogfooding release; `v0.2.0` after stabilization) |
| **Stage 2 Prep** | Emit `"schema_version": 1`, `"workspace"`, and `"board_revision"` in `coord.py status` JSON + tests (`ac433ef`) | Published in `v0.1.1` (dogfooding release; `v0.2.0` after stabilization) |
| **Stage 2A** | `bin/blue-ui` + `nvim/` pure-Lua core (`init`, `chrome`, `coord`, `sidebar`, `watch`, `health`) — no-`tmux` & `tmux >= 3.2`, offline-safe + headless tests | Published in `v0.1.1` (dogfooding release; `v0.2.0` after stabilization) |
| **Stage 2B** | Pinned minimal plugin layer (`lazy-lock.json`: `render-markdown.nvim`, `diffview.nvim`, `mini.pick`, `nvim-treesitter`) + Cockpit v2 & Diffview polish | Published in `v0.1.1` (dogfooding release; `v0.2.0` after stabilization) |
| **Stage 3** | CLI power tools (`worktree`/`exec`/`doctor`), push hooks, standalone WebUI + watcher daemon | Superseded by [RFC 0002](0002-orbit-v03-architecture-and-roadmap.md) |
