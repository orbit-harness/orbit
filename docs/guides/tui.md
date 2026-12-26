# Terminal Cockpit (`orbit tui`)

`orbit tui` is Orbit's bundled, pure-Rust **Ratatui** terminal cockpit. It requires zero Neovim or external plugins, works cleanly over SSH and inside `tmux`, and operates directly against your canonical `.orbit/` store with full CAS safety.

!!! info "Works alongside your Agent CLI — does not replace it"
    `orbit tui` is a shared mission-control cockpit, **not** an LLM chat client. Keep chatting and coding in your agent CLI (**Antigravity (`agy`)**, **Pi (`pi`)**, **Codex CLI**, or **Claude Code**) as usual, and run `orbit tui` in a side terminal pane to monitor tasks, live ACP streams, files, and diffs.

---

## Launching `orbit tui`

```bash
orbit tui                        # default: matches your terminal colors (`--theme terminal`)
orbit tui --theme dark           # themes: terminal | gray | dark | light
orbit tui --ascii                # pure ASCII borders & symbols (also ORBIT_ASCII=1)
orbit tui --task orbit_opt       # jump straight to a specific task
orbit tui --readonly             # browse boards, files & diffs with all mutations disabled
ORBIT_LANG=zh orbit tui          # Chinese UI chrome (or set permanently via `orbit install --global`)
```

### Environment & settings overrides

| Setting | CLI flag | Env var | Config (`settings.json`) |
|---|---|---|---|
| **Theme** | `--theme terminal\|gray\|dark\|light` | `ORBIT_THEME` | `"tui_theme"` |
| **ASCII fallback** | `--ascii` | `ORBIT_ASCII=1` | auto-enabled on non-UTF-8 terminals |
| **UI language** | — *(set via `orbit install --lang`)* | `ORBIT_LANG=en\|zh` | `"language": "en" \| "zh"` |
| **Live `[THOUGHT]` visibility** | `v` key inside Live tab | — | `orbit acp config --live-thoughts on\|off` |
| **Live history cap** | — | `ORBIT_LIVE_HISTORY_LINES` | `orbit acp config --live-history 500` |

See [Configuration Files](../reference/configuration.md) for all `~/.config/orbit/` and `.orbit/` config files and precedence rules.

!!! note "Bilingual UI preserves protocol safety"
    When `language == "zh"` (or `ORBIT_LANG=zh`), tab labels (`看板` / `实时` / `文件` / `差异`), rail headers (`进行中` / `已关闭` / `资源占用`), stage badges (`已完成`), and roster headings localize cleanly, while machine-parsed keys in `state.md` remain English so mixed-language agents stay 100% interoperable.

---

## The 4 Tabs

Switch tabs anytime with **`1`**, **`2`**, **`3`**, **`4`** (or click the top tab bar with your mouse):

### `1` Board — Shared Task Truth & Control Plane

![Orbit TUI Board annotated with Task, State, Role, and Next](../assets/tui-board-annotated.svg)

- **Left Rail:**
  - `ACTIVE` and `CLOSED` (`c` to toggle) task trees plus `CLAIMS` (`C` to toggle).
  - Expand a task to browse `state.md`, `stages/` (with right-aligned live completion badges: `done` for finished stages, `k/n` for in-progress stages), `assets/`, and `README.md`.
- **Main Board Pane:**
  - Rendered Markdown with width-budgeted tables, syntax-highlighted code blocks, and exact wrapped-line scrollbars.
  - Highlighted `Current state` header (`State`, live `● running (<role>)` badge, `Next`, `Stage` progress pill, `Mode`, and `wakes N/M (limit)`).
  - **Role Seat Roster:** live seat status synced every ~200ms from `orbitd` effects **and** direct local harness transcript probes (Antigravity `transcript.jsonl`, Pi session `.jsonl`, Claude Code `.jsonl`) so interactive turns show `working` / `idle` accurately even outside `orbitd` wakes. Click any seat to jump straight to that role in Tab `2` (`Live`).
  - **Pending Decision Cards** (`a` to answer) and **Active Slices** table.
  - Press **`l`** to split a live auto-tailing `runs/*.log` viewer at the bottom.

### `2` Live — Real-Time ACP Execution Stream

![Orbit TUI Live tab preview](../assets/tui-live-preview.svg)

When any ACP role is running, a live dot indicator appears on the `Live` tab without stealing focus.

- **Left Sidebar (`Task → Role → Seat` tree):** navigate with `↑`/`↓` or click any seat; shows live `● running · 12s` vs `○ idle`.
- **Dual views (`m`):**
  - **`Single` (default):** focused stream for the selected seat.
  - **`Merged`:** chronological timeline across all roles in the task, color-coded by role with a left border bar (`R` cycles role filter).
- **Clean prose-first rendering:**
  - Bracketless `── seat · ts ──` turn headers.
  - Dimmed `│` thought rail — **strictly controlled by `v`** (global show/hide, no accidental per-block clicking).
  - Rendered Markdown prose (long blocks preview 6 lines with `Enter`/`Space` expand) and clean `file://` basename links.
  - Verb-peeled 1-line tool rows (`▸ ✓ Read ...`, `▸ ✓ $ ...`) with consecutive completed tool grouping (`▸ ✓ Ran 3 commands · Read 2 files`); press **`t`** to fold/unfold tool details or `Enter` on a single group.
  - Auto-scrolls by default; scrolling up pauses with a `↓ N new` badge; press **`End`** or **`f`** to jump back to live tail.
  - **Inline `[PERM]` approvals:** when an ACP agent hits a permission gate, an orange `⚠ Permission required` card renders right in the transcript—press **`a`** (choose option), **`y`** (allow once), or **`n`** (cancel).
  - **Interactive follow-up:** `Live` streams headless ACP turns for observation and `[PERM]` approval; to chat directly with the agent after an ACP wake, re-enter its session (e.g. `agy --resume <id>`, `pi --session <id>`).

### `3` Files — Workspace Explorer & Rendered Markdown

![Orbit TUI Files tab preview](../assets/tui-files-preview.svg)

- Default-folded, Git-status-badged workspace file tree on the left (keeps attention clean on large repos).
- Rendered Markdown preview with `syntect` syntax highlighting for code files; press **`r`** to toggle raw source vs. rendered Markdown.
- Press **`f`** for fuzzy file finder, **`F`** for live workspace grep, and **`V` → select lines → `h`** to quote exact line ranges directly into a handoff modal.

### `4` Diff — Side-by-Side 6-Layer Git Audit

![Orbit TUI Diff tab preview](../assets/tui-diff-preview.svg)

- Side-by-Side diff by default on wide terminals (`>=88` cols; press **`v`** to toggle unified vs. side-by-side).
- **Clickable 6-layer diff bar** at the top: `Unstaged` · `Staged` · `Local` · `Unpushed` · `Branch` · `History` (`g` cycles layers; `H` opens commit history picker).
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
| `1` / `2` / `3` / `4` | Switch **Board** / **Live** / **Files** / **Diff** tab |
| `Tab` / `Shift-Tab` | Cycle focus pane / cycle open task tabs |
| `j` / `k` / `↑` / `↓` | Move cursor or scroll focused pane |
| `PageUp` / `PageDown` / `Home` / `End` | Page or jump to top / bottom |
| `Enter` / `Space` | Select item / toggle fold |
| `b` | Toggle left sidebar visibility |
| `c` / `C` | Toggle `CLOSED` tasks / `CLAIMS` sections |
| `s` / `w` | Cycle task docs (`state.md`, stage, `README.md`) / toggle line wrap |
| `l` | Toggle bottom live `runs/*.log` tail split |
| `/` (`n` / `N`) | Search inside focused pane (next / previous match) |
| `T` | Cycle color theme (`terminal` → `gray` → `dark` → `light`) |
| `r` | Force refresh (Files: toggle rendered/raw Markdown; Live: reload stream) |
| `Ctrl-P` | Open Command Palette |
| `?` / `Esc` / `q` | Help overlay / close modal / quit cockpit |

### Coordination & Actions (CAS-Safe)

| Key | Action |
|---|---|
| `h` | Open floating **Handoff** modal |
| `D` | Open floating **Decide** modal |
| `S` | Open floating **Set-State** modal |
| `a` | Answer pending **Decision Card** (Live: choose `[PERM]` option) |
| `M` | Toggle `manual` ↔ `always-on` execution mode |
| `W` | Open **Confirm & Wake** modal for a bound role (never auto-spawns) |
| `U` | Unbind selected role seat |
| `x` | Confirm release of selected claim |
| `p` | Copy canonical pickup prompt to clipboard via OSC 52 |
| `e` | Open editable file in `$EDITOR` (protects `.orbit/*/state.md` & registries) |

### Tab-Specific Shortcuts

| Context | Key | Action |
|---|---|---|
| **Live (`2`)** | `m` | Toggle `Single` vs. `Merged` timeline |
| **Live (`2`)** | `v` | Toggle `[THOUGHT]` blocks across all roles |
| **Live (`2`)** | `t` | Fold / unfold all tool call details |
| **Live (`2`)** | `f` / `End` | Toggle auto-scroll / jump to bottom |
| **Live (`2`)** | `R` | Cycle role filter in `Merged` view |
| **Live (`2`)** | `a` / `y` / `n` | Answer inline `[PERM]` card (choose / allow once / cancel) |
| **Files (`3`)** | `f` / `F` | Fuzzy file finder / live workspace grep |
| **Files (`3`)** | `r` | Toggle rendered Markdown vs. raw source |
| **Diff (`4`)** | `v` / `z` | Toggle Side-by-Side vs. unified / toggle full file context |
| **Diff (`4`)** | `]c` / `[c` | Jump to next / previous diff hunk |
| **Files & Diff** | `V` then `h` | Visual line-range **Quote → Handoff** |
