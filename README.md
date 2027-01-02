<div align="center">

<img src="docs/assets/favicon.svg" alt="Orbit" width="56" height="56" />

# Orbit

**Keep agents in orbit around a single shared board.**

A lightweight, local-first multi-agent and human-in-the-loop workflow across **Antigravity, Pi, Codex CLI, Claude Code, and 10+ ACP v1 harnesses**.

[![Docs](https://img.shields.io/badge/Docs-orbit--harness.github.io-0ea5e9?style=flat-square&logo=materialformkdocs&logoColor=white)](https://orbit-harness.github.io/orbit/)
[![中文文档](https://img.shields.io/badge/%E4%B8%AD%E6%96%87%E6%96%87%E6%A1%A3-orbit--harness.github.io%2Fzh-0284c7?style=flat-square)](https://orbit-harness.github.io/orbit/zh/)
[![Release](https://img.shields.io/github/v/release/orbit-harness/orbit?style=flat-square&color=10b981)](https://github.com/orbit-harness/orbit/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/orbit-harness/orbit/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/orbit-harness/orbit/actions/workflows/ci.yml)
[![ACP v1](https://img.shields.io/badge/ACP-v1%20%C2%B7%2014%20Harnesses-6366f1?style=flat-square)](https://orbit-harness.github.io/orbit/guides/acp-always-on/)
[![License](https://img.shields.io/github/license/orbit-harness/orbit?style=flat-square)](LICENSE)

[English](README.md) · [简体中文](README.zh-CN.md) · [**Read the Docs**](https://orbit-harness.github.io/orbit/) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

</div>

![Orbit TUI Board annotated with Task, State, Role, and Next](docs/assets/tui-board-annotated.svg)

## Try Orbit in 3 steps

Works in any Git repository **or** plain empty folder. **`orbit tui` works both as an all-in-one native cockpit** (embedding your real Antigravity / Pi / Codex / Claude Code / OpenCode TUIs in Tab `2` `Agents` via built-in **`native_termd`** with zero external multiplexer) **and as a side-pane companion** in Rex / Herdr / tmux. Full walkthrough, TUI guide, CLI workflow guide, multi-role teams, wake transports, and config docs live at **[orbit-harness.github.io/orbit](https://orbit-harness.github.io/orbit/)**.

**1. Install `orbit`** *(verifies `SHA256SUMS`, detects your OS language, opens a 1-confirm Recommended Setup wizard, and installs non-destructive agent seat-status hooks for your selected harnesses; re-run anytime via `orbit install --global`)*:

```bash
# macOS / Linux (latest stable):
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh

# Latest pre-release (v0.3.7-rc.5 — unified seat status, non-destructive hooks & dogfooding fixes):
ORBIT_VERSION=v0.3.7-rc.5 curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
```

```powershell
# Windows PowerShell (latest stable — also adds %LOCALAPPDATA%\orbit\bin to your User PATH):
irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex

# Latest pre-release (v0.3.7-rc.5):
$env:ORBIT_VERSION="v0.3.7-rc.5"; irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
```

**2. Open any project with `orbit tui`** *(no manual `orbit init` or `orbit daemon start` needed)*:

```bash
cd /path/to/your-repo && orbit tui
```

`orbit tui` pops up a native **Workspace Init** dialog if the folder is not initialized yet (`Enter` runs `orbit init`), checks **`orbitd` & `termd`** health (`Enter` starts both in the background), and lets you press **`n`** on an empty board to create your first task — or press **`2`** (`Agents`) → **`n`** to spawn and bind a live interactive agent right inside `orbit tui`.

**3. Create a task & bind agents — right inside `orbit tui` (`native_termd`), or via legacy skills / CLI:**

- **Inside `orbit tui` (`native_termd`, Recommended — zero external multiplexer):**
  - Press **`n`** on an empty `1 Board` (or **`N`** in **`2 Agents`**, or **`Ctrl+P` → `New task`**) to create a task.
  - Press **`2`** (`Agents`) → **`n`** (`Spawn & Bind Agent`) to pick **Task**, **Role** (`planner`/`executor`/`reviewer`), and **Harness** (`agy`/`pi`/`codex`/`claude`/`opencode`) and launch it embedded inside `orbit tui`.
  - Key shortcuts in `2 Agents`: **`Enter`** / click to type (`TERMINAL` mode) · **`Ctrl+]` `Esc`** back to `NAV` · **`Ctrl+]` `b`** collapse sidebar · **`Ctrl+]` `[`** scrollback/copy · **`i`** seat details · **`1`–`4`** switch tabs.
- **External multiplexer / Legacy (if you don't use `native_termd`, e.g. Rex / Herdr / tmux / ACP / manual):**

```bash
# Inside your agent chat (Antigravity / Pi / Codex / Claude Code):
#   /create-task   (create a task & bind this session)
#   /bind-task     (attach another role seat to an existing task)

# Or from any interactive terminal (no flags to memorize — guided pickers):
orbit init-task    # guided goal -> task ID -> cowork/solo -> auto-wake -> optional bind
orbit bind         # auto-discovers live native_termd, Rex / Herdr / tmux panes, ACP, or manual seats
```

**Update or uninstall** *(`orbit update` refreshes the binary, global skills, and Orbit-managed hooks; existing `.orbit/tasks/` boards stay untouched. `orbit uninstall` prints every path first, then removes the binary, Orbit skills, and Orbit hooks while preserving `~/.config/orbit/` and repo task history unless you pass `--purge` or `--repo --purge-tasks`. Reconfigure later with `orbit install --global`. Details: [Update & Uninstall](docs/getting-started/update-uninstall.md).)*:

```bash
orbit update --dry-run && orbit update --apply   # latest stable; use --pre or --version <tag> for a pre-release
orbit uninstall --dry-run                        # preview paths, then: orbit uninstall
```

> **Wake transports & safety model:** Explicitly choosing `auto-wake` (default circuit breaker: `50` consecutive wakes) is your automation consent (`trust.json` has been sunset), while executable/socket path overrides stay global-only in `~/.config/orbit/settings.json` (never read from repo checkouts; Orbit is **not an OS kernel sandbox** — see [SECURITY.md](SECURITY.md)). Roles inside one task wake each other automatically via **Orbit's built-in `native_termd`** *(Recommended — zero external multiplexer, embedded inside `orbit tui` `Agents`)*, external multiplexers (**Rex `rex_block`, Herdr `herdr_pane`, tmux `tmux_pane`**), or headlessly via **ACP v1** *(observe ACP turns in `orbit tui` `Agents` and resume the agent CLI to chat directly)*.

## Positioning: Orbit vs. Native Subagents

**Vendors make agents smarter inside one stack. Orbit makes different agents and humans collaborate on one shared, auditable task board.**

### When to prefer Native Subagents vs. Orbit

| Situation | Prefer |
|---|---|
| One agent in one product; fast internal decomposition; no cross-vendor handoff needed | **Native subagents / goals / swarms** |
| Multiple agents, harnesses, or a human sharing one auditable task truth, explicit handoffs, human gates, and low-context role isolation | **Orbit** (`orbit` CLI + `.orbit/` shared board) |

## Features

- **One `task` as the working unit (Model-tiered Cowork & Solo):** Every task lives in `.orbit/tasks/<id>/` (`state.md`, `README.md`, `stages/`, `assets/`, `runs/`). Run one agent (`solo`) or pair a high-reasoning **Planner** with faster **Executors** (`cowork`) across harnesses with zero sibling-task leakage.
- **Native 4-tab Terminal Cockpit (`orbit tui`):** `1 Board` (card-based Role Seat Roster, Pending Decision Cards, Active Slices, Recent Coordination, `NEEDS YOU`/`ACTIVE` live rail), `2 Agents` (embedded `native_termd` interactive agent terminals with `Ctrl+]` Passthrough/Navigation/CopyScrollback + real-time ACP `Single`/`Merged` streams & inline `[PERM]` `a/y/n`), `3 Files` (folded Git tree + rendered Markdown + `[d]` diff jump), and `4 Diff` (Side-by-Side + 6 clickable scope pills + `[<base>...<head>]` Branch indicator), with `obsidian`/`slate`/`light`/`terminal` themes, mouse, `--ascii`, and EN/ZH UI.
- **Native `termd`, External Terminal & ACP Auto-Wake (`orbitd` + `orbit termd` + `orbit transport`):** New tasks default to `auto-wake` (default `max_hops=50`; switch anytime with `orbit mode --task <id> --execution manual|auto-wake` or click `auto-wake` in `orbit tui`). Wake bound sessions over Orbit's built-in **`native_termd`** (recommended, zero external multiplexer), external panes via **`herdr_pane`** / **`rex_block`** / **`tmux_pane`** (`orbit watch` / `orbit transport doctor`), or headless JSON-RPC across 14 **ACP v1** harnesses (`orbit acp models`, `supervised` / `workspace_auto`, `max_hops` circuit breakers).
- **Opt-in Explicit Skills:** `create-task`, `bind-task`, `fork-task`, `task-cleaner`, `learn-from-target`, `dream-reflect`, `report-issue`, and `pre-pr-review` — flexible natural-language inputs, never invoked implicitly.

## Modular architecture — pick only what you need

| Module | What's inside |
|---|---|
| **`orbit` CLI + `orbit/`** *(Core)* | `≤110`-word router (`AGENTS.md`), `WORKFLOW.md`, templates, Rust `orbit` + `orbitd`, optional vendored `coord.py`, and harness adapters ([orbit/PROTOCOL.md](orbit/PROTOCOL.md)) |
| **`skills/`** *(Opt-in plug-ins)* | 8 explicit skills (`create-task`, `bind-task`, `fork-task`, `task-cleaner`, `learn-from-target`, `dream-reflect`, `report-issue`, `pre-pr-review`) |
| **Native `orbit tui`** *(Cockpit)* | Bundled Ratatui 4-tab cockpit (zero Neovim/plugin dependencies, works alongside `agy`/`pi`/`codex`/`claude`) |

![Orbit architecture overview](assets/orbit-arch.jpg)

## Design philosophy

- **Low contextual aggressiveness:** Keep a tiny always-on router (`≤110` words) and load only `ORBIT.md`, `tasks/<id>/state.md`, and the active stage on entry; pull `runs/`, prior stages, `history.md`, or `shared/` strictly on demand.
- **Human-in-the-loop at real gates:** Ask on ambiguity, scope/risk changes, ownership conflicts, destructive cleanup, acceptance, and push—never before routine steps.
- **Explicit evolution:** Observed friction → proposed change → human approval → merge → validation.

## Low-cost context footprint & selective isolation

Verified mechanically in [experiments/context-footprint](experiments/context-footprint/README.md):

| Benchmark / Check | Verified Result | Why It Keeps Cost Low & Context Clean |
|---|---|---|
| **Always-on router (`AGENTS.md`)** | **`110` words** (cap `≤110`) | Near-zero per-turn overhead; preserves prompt-cache prefixes |
| **`general_no_task` & `task_isolation_alpha`** | **PASS (`0` leaks)** | General questions load zero boards; selecting Task A isolates sibling tasks |
| **`evidence_scoping` & `shared_and_record`** | **PASS (surgical read)** | Debugging pulls only the targeted `runs/` log or `shared/README.md` |
| **Behavioral guardrails (`pi-mock`)** | **PASS (`11/11` scenarios)** | Verifies ask-first, atomic writes, cleanup/update safety & reflection ledger |

<details>
<summary><strong>Agent-driven vendored / manual setup, update & uninstall prompts</strong> (click to expand)</summary>

### Setup

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Setup procedure.
Set up Orbit in the current project for the current agent harness (or specify pi / antigravity / codex / claude-code) and ask which install profile I want (Full, Core, Minimal, or Custom skills).
If the source, current project root, or target harness is missing or ambiguous, ask first; never guess or proceed.
Preserve existing instructions, boards, running work, reservations and evidence, including unrelated harness resources in AGENTS.md, CLAUDE.md, .agents/, .pi/ and .claude/.
Ask before editing a Git-tracked AGENTS.md, CLAUDE.md or .gitignore, resolving conflicts, creating tasks or migrating.
Use local copies (not symlinks). Do not change global settings, run workloads/cleanup, or commit/push without my approval.
Validate (orbit doctor or coord.py check --links --format text, install-diff --write-manifest, and git check-ignore -v), report created/preserved/skipped items, explain reload steps, and include a short quick-start card.
```

### Update an installation

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Update procedure for the current project and its installed harness(es).
If the source, project root, or harness is missing or ambiguous, or no installation exists, ask first.
First audit read-only with the upstream helper (check --links --format text and install-diff --source <orbit-checkout> --format text), including detecting legacy Blueberry (.coworkers/ + COWORKERS.md) layouts.
Propose additive merges preserving local edits and unrelated harness files; never force unchosen optional skills without approval.
If any layout or board schema mismatches, require my approval for a paused-writer window + backup before lossless migration; if declined, abort untouched.
After approved updates, write the updated manifest, confirm Check: OK and status --all --format json, check git worktree list, and never run workloads, cleanup, or commit/push.
```

### Uninstall

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Uninstall procedure to remove Orbit from the current project for the requested harness(es).
If the source, project root, or harness is missing or ambiguous, ask first; inventory installed pieces before deleting.
Remove only installed Orbit router blocks, skills, prompts, helper and workflow; revert only Orbit-added ignore rules for deleted assets while preserving ORBIT.md and .orbit/ history unless explicitly approved. Validate and report removed, preserved and leftover items.
```

</details>

## Orbit in action

![Guided multi-agent workspace in Rex showing orbit tui side pane, Pi Executor CLI, Antigravity Planner CLI, and orbitd auto-wake loop](assets/display-case01-guided.png)

*Guided live workspace in Rex: `orbit tui` (left) runs alongside your native Pi Executor (top-right) and Antigravity Planner (bottom-right) — `orbitd` automatically wakes Planner ↔ Executor on handoff over `rex_block` with real-time watching.*

## Repository links & local validation

- **Documentation:** [orbit-harness.github.io/orbit](https://orbit-harness.github.io/orbit/) · **Worked Examples:** [examples/README.md](examples/README.md) · **Roadmap:** [RFC 0005 (`TUI → ADE → Mobile`)](docs/rfcs/0005-orbit-v04-optimization-roadmap.md) ([RFC 0002](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md) · [RFC 0003](docs/rfcs/0003-orbit-app-gpui-document-review.md) · [RFC 0004](docs/rfcs/0004-native-transport-protocol.md)) · **Protocol:** [orbit/PROTOCOL.md](orbit/PROTOCOL.md)
- **Run tests locally:** `cargo test --workspace` and `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v` ([tests/README.md](tests/README.md)). The optional [package.json](package.json) exports only `skills/` for Pi.
