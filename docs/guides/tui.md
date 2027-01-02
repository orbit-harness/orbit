# Terminal Cockpit (`orbit tui`)

`orbit tui` is Orbit's bundled, pure-Rust **Ratatui** terminal cockpit. It requires zero Neovim or external plugins, works cleanly over SSH and inside `tmux`, and operates directly against your canonical `.orbit/` store with full CAS safety.

!!! info "All-in-one native cockpit (`Agents` tab) OR side-pane companion"
    `orbit tui` now works **both ways**:
    - **Native embedded mode (`native_termd`, Recommended):** Spawn and interact with your real coding-agent CLIs (**Antigravity (`agy`)**, **Pi (`pi`)**, **Codex CLI**, **Claude Code**, **OpenCode**) directly inside Tab **`2` (`Agents`)** with zero external terminal multiplexer (`tmux`/`Herdr`/`Rex`) required.
    - **Side-pane companion mode:** Prefer running agents in external **Rex**, **Herdr**, or **tmux** splits? Keep `orbit tui` in a side pane to monitor tasks, files, and diffs.

![Guided multi-agent workspace in Rex: orbit tui side pane alongside Pi Executor and Antigravity Planner with orbitd auto-wake](../assets/display-case01-guided.png)

---

## Launching `orbit tui`

```bash
cd /path/to/your-project && orbit tui   # works even before `orbit init` (offers native Workspace Init popup)
orbit tui --theme obsidian              # themes: obsidian (default) | slate | light | terminal (legacy aliases: dark, gray)
orbit tui --ascii                       # pure ASCII borders & symbols (also ORBIT_ASCII=1)
orbit tui --task orbit_opt              # jump straight to a specific task
orbit tui --readonly                    # browse boards, files & diffs with all mutations disabled
ORBIT_LANG=zh orbit tui                 # Chinese UI chrome (or set permanently via `orbit install --global`)
```

- **Native Workspace Init popup:** Running `orbit tui` inside an uninitialized Git repo or plain folder opens a clean **Workspace Init** modal — press **`Enter`** to run `orbit init` (then seamlessly checks `orbitd` health), or **`Esc`** to quit with zero files written. Never appears once `ORBIT.md` or `.orbit/` exists (or under `--readonly`).
- **Empty-board 1-key Create Task:** When a workspace has no active tasks, the Board shows **`Press n to create your first task`** (or open **`Ctrl-P` → New task** anytime) to create a task with goal, auto-slugged editable ID, `cowork`/`solo`, and `auto-wake`/`manual`.

### Environment & settings overrides

| Setting | CLI flag | Env var | Config (`settings.json`) |
|---|---|---|---|
| **Theme** | `--theme obsidian\|slate\|light\|terminal` | `ORBIT_THEME` | `"tui": { "theme": "obsidian" }` |
| **ASCII fallback** | `--ascii` | `ORBIT_ASCII=1` | auto-enabled on non-UTF-8 terminals |
| **UI language** | — *(set via `orbit install --lang`)* | `ORBIT_LANG=en\|zh` | `"language": "en" \| "zh"` |
| **Agents `[THOUGHT]` visibility** | `v` key inside Agents tab (ACP stream) | — | `orbit acp config --live-thoughts on\|off` |
| **Agents history cap** | — | `ORBIT_LIVE_HISTORY_LINES` | `orbit acp config --live-history 500` |
| **Terminal escape prefix** | — | — | `"tui": { "terminal_prefix": "ctrl+]" }` |
| **Narrow sidebar auto-collapse** | — | — | `"tui": { "narrow_auto_collapse_cols": 90 }` *(applies across all 4 tabs)* |
| **Board seat click → `TERMINAL`** | — | — | `"tui": { "board_click_enters_terminal": false }` |
| **Custom TUI keybindings** | — | — | `"tui": { "keybindings": { ... } }` *(see `orbit config template`)* |

See [Configuration Files](../reference/configuration.md) for all `~/.config/orbit/` and `.orbit/` config files and precedence rules.

!!! note "Bilingual UI preserves protocol safety"
    When `language == "zh"` (or `ORBIT_LANG=zh`), tab labels (`看板` / `智能体` / `文件` / `差异`), rail headers (`进行中` / `已关闭` / `资源占用`), stage badges (`已完成`), and roster headings localize cleanly, while machine-parsed keys in `state.md` remain English so mixed-language agents stay 100% interoperable.

---

## The 4 Tabs

Switch tabs anytime with **`1`**, **`2`**, **`3`**, **`4`** (or click the top tab bar with your mouse):

### `1` Board — Shared Task Truth & Control Plane

![Orbit TUI Board annotated with Task, State, Role, and Next](../assets/tui-board-annotated.svg)

- **Left Rail:**
  - `ACTIVE` and `CLOSED` (`c` to toggle) task trees plus `CLAIMS` (`C` to toggle).
  - Expand a task to browse `state.md`, `stages/` (with right-aligned live completion badges: `done` for finished stages, `k/n` for in-progress stages), `assets/`, and `README.md`.
- **Main Board Pane (Card Layout):**
  - **Pending Decision Cards** *(shown at top only when pending approvals exist; `a` to answer)*.
  - **Role Seat Roster card:** live seat status synced every ~200ms from `.orbit/sessions.json`, `.orbit/seat-status/`, `orbitd` effects, `.orbit/inbox/`, and local harness transcript probes, with clear transport badges (`● termd`, `○ rex`, `○ herdr`, `○ tmux`, `acp`). Click any seat to jump straight to that role in Tab `2` (`Agents`) — lands in `NAV` mode by default, or directly in `TERMINAL` passthrough when `tui.board_click_enters_terminal: true`.
  - **Active Slices card** (`z` toggles active-only vs. all slices).
  - **Recent Coordination card:** top summary lines from `.orbit/tasks/<tid>/effects.jsonl` followed by rendered `.orbit/tasks/<tid>/state.md` (with live `State:` / `Stage:` progress badges overlaid) or whichever task doc is selected. Press **`l`** to split a live auto-tailing `runs/*.log` viewer at the bottom.
- **Permanent Bottom Status Bar (`orbitd`, `termd`, & `auto-wake` mode):**
  - The bottom-left corner permanently displays **`● orbitd · ● termd · auto-wake 0/50`** (or `manual`, `○ orbitd off`, `⚠ orbitd stale`, `○ termd`) across **all 4 tabs** (`Board`, `Agents`, `Files`, `Diff`).
  - **Startup health check:** launching `orbit tui` runs a bounded read-only check; if `orbitd` (and `orbit-termd` in `auto`/`native_termd` workspaces) is stopped/stale, the **`orbitd & termd Health Check`** modal offers `[1] Start orbitd + termd (background)`, `[2] Start orbitd only`, `[3] Always start automatically`, or `[4] Don't ask again for this project` *(never nags in `--readonly` or clean `manual` repos)*.
  - Click the `orbitd` or `termd` chips anytime to start them (or use **`Ctrl-P`** to start/stop), and click **`auto-wake`** / **`manual`** (or press **`M`**) to toggle the focused task's wake mode.

### `2` Agents — Embedded Native Terminals (`native_termd`) & Live ACP Streams

![Orbit TUI Agents tab annotated with Task & Role Tree, TERMINAL/NAV Mode, Embedded Native PTY, and All Transports](../assets/tui-live-preview.svg)

When any role is running, a live dot indicator appears on the `Agents` tab without stealing focus.

- **Left Sidebar (`Task → Role → Seat` tree):**
  - Navigate with `↑`/`↓`, fold/unfold with `←`/`→` or `Enter`/`Space`, or click any seat. Shows live Braille spinners (`⠋`) for working seats, `● termd` vs `○ rex`/`○ herdr`/`○ tmux` transport tags, and amber `◔` for deferred wakes.
  - Press **`n`** to open **Spawn & Bind Agent** (creates a persistent `native_termd` session for any configured harness, with automatic next-free-slot suggestion like `executor:2`), or **`N`** (`Ctrl-N` inside the spawn modal) to create a new task and chain straight into spawning its first agent.
  - Press **`i`** to inspect **Seat Details** (`termd://...`, dimensions, generation, PID, cwd, harness, size leader), and **`r`** / **`u`** to restart or unbind an exited native session.
- **Embedded `native_termd` Terminal Modes & Focus Switching:**
  - **`Navigation` mode (`NAV · Enter`):** normal `orbit-tui` shortcuts (`1..4`, `Tab`, `←`/`→`, `n`, `b`, `q`).
  - **Enter `Passthrough` (`TERMINAL · ctrl+] Esc`):** press **`Enter`** (when the terminal pane is focused), press **`Ctrl+]`**, or **click inside the terminal viewport** to type directly into the agent TUI (supports bracketed paste and Kitty `Shift+Enter`). The left sidebar dims while in Passthrough so keyboard focus is unmistakable.
  - **Jump back to Left Sidebar:** press **`Ctrl+]` then `Esc`** (exits Passthrough to Navigation) followed by **`Tab`** or **`←`** — or simply **click anywhere in the left sidebar**.
  - **Universal sidebar toggle:** **`Ctrl+] b`** toggles the left sidebar even while in Passthrough; **`Ctrl+] [`** enters **CopyScrollback** (`j`/`k`/`PgUp`/`PgDn`/`y` copy/`q` exit); **`Ctrl+] 1..4`** exits Passthrough and switches tabs directly.
- **Headless ACP Transcript View (`Single` / `Merged`):**
  - For headless `acp` seats, `Agents` renders the structured real-time transcript (`m` toggles `Single` vs `Merged`, `R` filters role in `Merged`, `v` toggles `[THOUGHT]` rail, `t` folds/unfolds tools, `f`/`End` resumes live tail, `a`/`y`/`n` approves inline `[PERM]` cards).

### `3` Files — Workspace Explorer & Rendered Markdown

![Orbit TUI Files tab annotated with Folded Git Tree, Jump and Grep, Rendered Markdown, and Quote to Handoff](../assets/tui-files-preview.svg)

- Default-folded, Git-status-badged workspace file tree on the left (keeps attention clean on large repos).
- Rendered Markdown preview with `syntect` syntax highlighting for code files; press **`r`** to toggle raw source vs. rendered Markdown.
- Press **`f`** for fuzzy file finder, **`F`** for live workspace grep, and **`V` → select lines → `h`** to quote exact line ranges directly into a handoff modal.

### `4` Diff — Side-by-Side 6-Layer Git Audit

![Orbit TUI Diff tab annotated with 6-Layer Git Scope, Changed File List, Side-by-Side Diff, and Hunks](../assets/tui-diff-preview.svg)

- Side-by-Side diff by default on wide terminals (`>=88` cols; press **`v`** to toggle unified vs. side-by-side).
- **Clickable 6-layer diff pills** right inside the 1-line Diff header: `Unstaged` · `Staged` · `HEAD` · `Unpushed` · `Branch` · `History` (`g` cycles layers; `m` quick-toggles `Unstaged` ↔ `Branch`; `H` opens commit history picker). In **`Branch`** mode, the header displays the resolved **`[<base>...<head>]`** branch range (e.g. `[main...feat/foo]`, or short SHA on detached HEAD).
- Press **`d`** in `Files` (`3`) to jump directly to the current file's diff across scopes (`Unstaged → Staged → HEAD → Unpushed → Branch`).
- Jump cleanly between hunks with **`]c`** / **`[c`**, toggle full file context with **`z`**, and quote diff lines into a handoff with **`V`** then **`h`**.

---

## Mouse & Layout Controls

- **Click** top tabs, sidebar rows, Diff layer pills, or collapsible headers.
- **Scroll wheel** inside any focused or hovered pane (smooth exact-bound scrollbars).
- **Drag pane dividers** to resize the sidebar width interactively.
- Press **`m`** (outside Live tab) to temporarily toggle mouse capture off when you want native terminal text selection.

---

## Complete Keymap Reference

Press **`?`** inside `orbit tui` at any time to open the scrollable in-app keymap overlay.

### Navigation & Layout

| Key | Action |
|---|---|
| `1` / `2` / `3` / `4` | Switch **Board** / **Agents** / **Files** / **Diff** tab |
| `Tab` / `Shift-Tab` | Switch focus between left sidebar & main pane / cycle open task tabs |
| `j` / `k` / `↑` / `↓` | Move cursor or scroll focused pane |
| `PageUp` / `PageDown` / `Home` / `End` | Page or jump to top / bottom |
| `Enter` / `Space` | Select item / toggle fold (`Agents` terminal: enter `Passthrough`) |
| `b` / `Ctrl+] b` | Toggle left sidebar visibility (`Ctrl+] b` works inside `Passthrough` too) |
| `c` / `C` | Toggle `CLOSED` tasks / `CLAIMS` sections |
| `s` / `w` | Cycle task docs (`state.md`, stage, `README.md`) / toggle line wrap |
| `l` | Toggle bottom live `runs/*.log` tail split |
| `/` (`n` / `N`) | Search inside focused pane (next / previous match) |
| `T` | Cycle color theme (`obsidian` → `slate` → `light` → `terminal`) |
| `r` | Force refresh (`Files`: raw Markdown; `Agents`: reload ACP / restart exited `termd`) |
| `Ctrl-P` | Open Command Palette |
| `?` / `Esc` / `q` | Help overlay / close modal / quit cockpit |

### Coordination & Actions (CAS-Safe)

| Key | Action |
|---|---|
| `n` | Open floating **Create Task** modal (also on empty board & `Ctrl-P` → `New task`) |
| `h` | Open floating **Handoff** modal |
| `D` | Open floating **Decide** modal |
| `S` | Open floating **Set-State** modal |
| `a` | Answer pending **Decision Card** (Live: choose `[PERM]` option) |
| `M` | Toggle `manual` ↔ `auto-wake` execution mode |
| `W` | Open **Confirm & Wake** modal for a bound role (never auto-spawns) |
| `U` | Unbind selected role seat |
| `x` | Confirm release of selected claim |
| `p` | Copy canonical pickup prompt to clipboard via OSC 52 |
| `e` | Open editable file in `$EDITOR` (protects `.orbit/*/state.md` & registries) |

### Tab-Specific Shortcuts

| Context | Key | Action |
|---|---|---|
| **Agents (`2`)** | `n` / `N` | **Spawn & Bind Agent** (`native_termd`) / **New Task** → Spawn |
| **Agents (`2`)** | `Enter` / `Ctrl+]` | Enter **Terminal Passthrough** (type into embedded agent TUI) |
| **Agents (`2`)** | `Ctrl+]` then `Esc` | Exit Passthrough back to **Navigation** (then `Tab`/`←` to left sidebar) |
| **Agents (`2`)** | `Ctrl+]` then `[` / `b` / `1..4` | CopyScrollback mode / toggle sidebar / switch top tabs directly |
| **Agents (`2`)** | `i` / `r` / `u` | Seat Details modal / restart exited native seat / unbind seat |
| **Agents (`2`, ACP)** | `m` / `v` / `t` / `f` / `R` | `Single`↔`Merged` / `[THOUGHT]` / fold tools / follow / role filter |
| **Agents (`2`, ACP)** | `a` / `y` / `n` | Answer inline `[PERM]` card (choose / allow once / cancel) |
| **Files (`3`)** | `f` / `F` / `d` | Fuzzy file finder / live workspace grep / jump to file's Diff |
| **Files (`3`)** | `r` | Toggle rendered Markdown vs. raw source |
| **Diff (`4`)** | `m` / `g` / `H` | Toggle `Unstaged`↔`Branch` / cycle all 6 scopes / History picker |
| **Diff (`4`)** | `v` / `z` | Toggle Side-by-Side vs. unified / toggle full file context |
| **Diff (`4`)** | `]c` / `[c` | Jump to next / previous diff hunk |
| **Files & Diff** | `V` then `h` | Visual line-range **Quote → Handoff** |
