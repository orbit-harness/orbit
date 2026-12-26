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

## Try Orbit in 4 steps

Works in any Git repository **or** plain empty folder. Full walkthrough, TUI guide, ACP setup, skills, and config docs live at **[orbit-harness.github.io/orbit](https://orbit-harness.github.io/orbit/)**.

```bash
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.3
# ↑ installs binary + launches guided EN/ZH setup (re-run anytime via `orbit install --global`)
cd /path/to/your-repo && orbit init                         # 1-second init (Git repo, worktree, or plain folder)
orbit init-task --task hello --goal "one-line change" --by planner --mode solo
orbit tui                                                   # see `hello` live on Board (works alongside agy/pi/codex/claude)
```

> **Trust boundary:** `orbit init` never enables auto-execution. `always-on` ACP wake and `.orbit/hooks/*` require explicit `orbit trust add` (an **input-loading consent gate, not an OS kernel sandbox**; see [SECURITY.md](SECURITY.md)).

## Positioning: Orbit vs. Native Subagents

**Vendors make agents smarter inside one stack. Orbit makes different agents and humans collaborate on one shared, auditable task board.**

### When to prefer Native Subagents vs. Orbit

| Situation | Prefer |
|---|---|
| One agent in one product; fast internal decomposition; no cross-vendor handoff needed | **Native subagents / goals / swarms** |
| Multiple agents, harnesses, or a human sharing one auditable task truth, explicit handoffs, human gates, and low-context role isolation | **Orbit** (`orbit` CLI + `.orbit/` shared board) |

## Features

- **One `task` as the working unit (Model-tiered Cowork & Solo):** Every task lives in `.orbit/tasks/<id>/` (`state.md`, `README.md`, `stages/`, `assets/`, `runs/`). Run one agent (`solo`) or pair a high-reasoning **Planner** with faster **Executors** (`cowork`) across harnesses with zero sibling-task leakage.
- **Native 4-tab Terminal Cockpit (`orbit tui`):** `1 Board` (tasks, stage progress, live Role Seat Roster, Decision Cards), `2 Live` (real-time ACP transcript, `Single`/`Merged`, `v` thought rail, inline `[PERM]` `a/y/n`), `3 Files` (folded Git tree + rendered Markdown), and `4 Diff` (Side-by-Side + 6-layer bar), with `terminal`/`gray`/`dark`/`light` themes, mouse, `--ascii`, and EN/ZH UI.
- **ACP-first Always-On (`orbit acp` + `orbitd`):** Bind human-controlled sessions across 14 ACP v1 harnesses (no `tmux` required), discover models/thinking with `orbit acp models`, and choose `supervised` or `workspace_auto` permissions with `max_hops` circuit breakers.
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

## Repository links & local validation

- **Documentation:** [orbit-harness.github.io/orbit](https://orbit-harness.github.io/orbit/) · **Worked Examples:** [examples/README.md](examples/README.md) · **Roadmap:** [RFC 0002](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md) · **Protocol:** [orbit/PROTOCOL.md](orbit/PROTOCOL.md)
- **Run tests locally:** `cargo test --workspace` and `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v` ([tests/README.md](tests/README.md)). The optional [package.json](package.json) exports only `skills/` for Pi.
