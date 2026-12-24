# Orbit

[English](README.md) | [简体中文](README.zh-CN.md) | [Quick Start](QUICKSTART.md) | [Install](INSTALL.md) | [Protocol](orbit/PROTOCOL.md) | [Examples](examples/README.md) | [Roadmap](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md) | [Changelog](CHANGELOG.md) | [Contributing](CONTRIBUTING.md) | [Security](SECURITY.md)

**Keep agents in orbit around a single shared board.**

A lightweight, low-cost multi-agent and human-in-the-loop workflow for coding tasks across
**Pi, Antigravity, Codex CLI, and Claude Code**. Built around **layered rules for layered
models**—pairing high-reasoning Planners with faster, lower-cost Executors over minimal,
on-demand Markdown context—Orbit ships as modular local assets and a zero-daemon stdlib
CLI rather than another agent runtime.

![Orbit architecture overview](assets/orbit-arch.jpg)

## Positioning: Orbit vs. Native Subagents

**Vendors make agents smarter inside one stack. Orbit makes different agents and humans collaborate on one shared, auditable task board.**

Coding agents already ship subagents, goals, and swarms—but those loops usually live inside a single product and a single opaque thread. Orbit is a thin, file-based coworker layer: a shared task board, user-bound role sessions, model-tiered skeptical verification, explicit handoffs, and human decision points that work across Pi, Codex, Antigravity, Claude Code, and the next tool you adopt. It does not try to be a smarter agent runtime or another IDE. It keeps collaboration legible, portable, and cheap on context when more than one agent—or a human—has to own the same work.

### When to prefer Native Subagents vs. Orbit

| Situation | Prefer |
|---|---|
| One agent in one product; fast internal decomposition; no cross-vendor handoff needed; "who decided what" matters less than shipping | **Native subagents / goals / swarms** |
| Multiple agents, harnesses, or a human must share one auditable task truth, explicit handoffs, human gates, and low-context role isolation | **Orbit** (workspace-local `.orbit/` board + `coord.py`) |

## Modular architecture — pick only what you need

Orbit is split into three decoupled components inside one repository, connected by a thin,
versioned contract ([orbit/PROTOCOL.md](orbit/PROTOCOL.md)):

| Module | Role | What's inside | Docs |
|---|---|---|---|
| **[`orbit/`](orbit/README.md)** *(Core)* | Required for shared-board workflows | `≤110`-word router (`AGENTS.md`), `WORKFLOW.md`, templates (`ORBIT.md` + `.orbit/`), stdlib `coord.py` + `coord_lib/`, and harness `adapters/` (`harnesses.json` + `/task`) | [orbit/README.md](orbit/README.md) · [orbit/INSTALL.md](orbit/INSTALL.md) |
| **[`skills/`](skills/README.md)** *(Opt-in plug-ins)* | Optional explicit skills | `manifest.json` + self-contained skills: **core-lifecycle** (`fork-task`, `task-cleaner`, `update-orbit`) and **standalone / enhanced** (`learn-from-target`, `dream-reflect`) | [skills/README.md](skills/README.md) |
| **[`ui/`](ui/README.md)** *(Stateless UI plug-ins)* | Optional human cockpit | Native Rust `orbit tui` bundled in `orbit`; legacy **[`ui/orbit-ui/`](ui/orbit-ui/README.md)** (Neovim `0.10+`, deprecated in v0.3 → removed in v0.4) stays tested through `v0.3.x` | [ui/README.md](ui/README.md) · [ui/orbit-ui/README.md](ui/orbit-ui/README.md) |

**Common install profiles:**
- **Core only:** `orbit/` + your harness adapter — smallest possible footprint, zero extra skills or UI.
- **Core + selected skills:** Add only the skills you want (`coord.py install-diff` tracks opted-in skills in `.orbit/install-manifest.json` and never nags about unchosen ones).
- **Standalone skills only:** Copy e.g. `skills/learn-from-target/` directly without even adopting `.orbit/`.
- **+ UI plug-in:** Install `ui/orbit-ui/` user-globally (`~/.local/bin/orbit-ui`) with zero changes to adopting repos.

## Features

- **Task-centric workspaces:** Each task lives in `.orbit/tasks/<id>/` (`README.md` overview & deliverables, `state.md` live board, optional `stages/`, `assets/`, `runs/`), while exclusive GPU/port/workspace claims and reusable eval harnesses/baselines live in `.orbit/shared/`.
- **Model-tiered Cowork (default) & Solo modes:** Pair a high-reasoning **Planner** (scope, design, core code, independent diff & raw-output audit) with faster, lower-cost **Executors** (bounded slices, test/benchmark loops) + optional **Reviewer**—or use **Solo** mode for single-session end-to-end ownership.
- **Cross-harness, zero-daemon coordination (`coord.py`):** One plain-Markdown store shared across Pi, Antigravity, Codex CLI, and Claude Code with advisory `flock`, CAS `--expected` checks, `--pid`/`--ttl` stale-claim hints, lossless board compaction, and `v3 (.coworkers/) → v4 (.orbit/)` migration.
- **Seamless session resume:** Pick up any task in a fresh session—or a different model/harness—via `/task <id> <role|solo>` without re-explaining history.

## Design philosophy

- **Low contextual aggressiveness:** Keep a tiny always-on router (`≤110` words) and load only `ORBIT.md`, `tasks/<id>/state.md`, and the active stage on entry; pull `runs/`, prior stages, `history.md`, or `shared/` strictly on demand.
- **Human-in-the-loop at real gates:** Ask on ambiguity, scope/risk changes, ownership conflicts, destructive retirement, acceptance, and push—never before routine steps.
- **Explicit evolution:** Observed friction → proposed change → human approval → merge → validation. Never mutate rules silently.

## Low-cost context footprint & selective isolation

Verified mechanically in [experiments/context-footprint](experiments/context-footprint/README.md):

| Benchmark / Check | Verified Result | Why It Keeps Cost Low & Context Clean |
|---|---|---|
| **Always-on router (`AGENTS.md`)** | **`110` words** (cap `≤110`; `+122`–`+150` words delta in Pi `1.6.x`) | Near-zero per-turn overhead; preserves prompt-cache prefixes |
| **`general_no_task` (Tier A)** | **PASS (`0` leaks)** | General coding questions load zero task boards, manuals, or `runs/` logs |
| **`task_isolation_alpha` (Tier A)** | **PASS (`0` leaks)** | Selecting Task A loads only Task A's board + active stage; sibling tasks stay out |
| **`evidence_scoping` & `shared_and_record` (Tier A)** | **PASS (surgical read)** | Debugging pulls only the targeted `runs/` log or `shared/README.md` |
| **Behavioral guardrails (Tier B `pi-mock`)** | **PASS (`11/11` scenarios)** | Verifies ask-first, atomic `coord.py`, cleanup/update safety, no-op gates & reflection ledger |

## Supported harnesses

All harnesses share one `ORBIT.md` + `.orbit/` root. See [INSTALL.md](INSTALL.md) and [orbit/adapters/](orbit/adapters/README.md):

| Harness | Router entry point | Skills dir | Optional `/task` | Adapter |
|---|---|---|---|---|
| **Pi (`1.6.x`)** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` | `.pi/prompts/task.md` (`/task`) | [pi/README.md](orbit/adapters/pi/README.md) |
| **Antigravity (`1.5.x`)** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` | `.agents/skills/task/` (`/task`) | [antigravity/README.md](orbit/adapters/antigravity/README.md) |
| **Codex CLI** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` (`openai.yaml`) | `.agents/skills/task/` (`$task`) | [codex/README.md](orbit/adapters/codex/README.md) |
| **Claude Code (`v2.1.277+`)** | `AGENTS.md` or `.claude/rules/orbit.md` | `.claude/skills/<name>/` | `.claude/skills/task/SKILL.md` (`/task`) | [claude-code/README.md](orbit/adapters/claude-code/README.md) |

## One-command Rust CLI & guided setup (v0.3)

Install the single-binary `orbit` CLI (includes `orbit tui`, optional `orbitd`, and embedded assets; all channels verify `SHA256SUMS`):

```bash
# macOS / Linux (SHA256SUMS-verified):
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
# Or via Homebrew / cargo-binstall / minimal headless source build:
brew install orbit-harness/tap/orbit
cargo binstall orbit-cli                                 # or: cargo install --path crates/orbit-cli --no-default-features

# Guided interactive module picker (choose harnesses, skills, tmux popup, global router, index):
orbit install --global                                   # non-interactive: orbit install --global --yes
orbit init                                               # 1-second repo setup (add --vendor for standalone coord.py)
orbit tui                                                # native Ratatui cockpit (migrating from Neovim: orbit-ui --uninstall)
```

> **Trust boundary:** `orbit init` never enables auto-execution. `always-on` wake and `.orbit/hooks/*` require explicit `~/.config/orbit/trust.json` opt-in (`orbit trust add`), which is an **input-loading consent gate, not an OS kernel sandbox** ([SECURITY.md](SECURITY.md) / `orbit guide trust`).

## Quick install, update & uninstall (agent prompts)

Orbit uses preserve-first, human-reviewed local copies—never a blind installer script. Paste one of these prompts into your coding agent (full procedures live in [INSTALL.md](INSTALL.md)):

### Setup

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Setup procedure.
Set up Orbit in the current project for the current agent harness (or specify pi / antigravity / codex / claude-code) and ask which install profile I want (core-only, core + selected skills, or standalone skills).
If the source, current project root, or target harness is missing or ambiguous, ask first; never guess or proceed.
Preserve existing instructions, boards, running work, reservations and evidence, including unrelated harness resources in AGENTS.md, CLAUDE.md, .agents/, .pi/ and .claude/.
Ask before editing a Git-tracked AGENTS.md, CLAUDE.md or .gitignore, resolving conflicts, creating tasks or migrating.
Use local copies (including full .orbit/tools/{coord.py,coord_lib/}), not symlinks. Do not change global settings (or install ~/.local/bin/orbit-ui without my approval), run workloads/cleanup, or commit/push.
Validate (coord.py snapshot, coord.py check --links --format text, coord.py install-diff --source <orbit-checkout> --write-manifest, and git check-ignore -v), report created/preserved/skipped items, explain reload requirements, and include a short quick-start card.
Also ask whether I want to install the optional ui/orbit-ui terminal cockpit for my current user (and if approved, ask plain terminal vs. tmux popup default and optional --name alias, then run --install, --sync, --init-config, and --checkhealth).
```

### Update an installation

If `/update-orbit` is installed, simply invoke `/update-orbit` (Pi: `/skill:update-orbit`, Codex: `$update-orbit`). For older Orbit or legacy Blueberry (`v0.1.x`) installs, paste:

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Update procedure for the current project and its installed harness(es).
If the source, project root, or harness is missing or ambiguous, or no installation exists, ask first.
First audit read-only with the upstream helper (orbit/tools/coord.py check --links --format text and install-diff --source <orbit-checkout> --format text), including detecting legacy Blueberry (.coworkers/ + COWORKERS.md, toolkit/ paths, update-blueberry, or .pi/APPEND_SYSTEM.md / local-tests-cleaner).
Propose additive merges preserving local edits and unrelated harness files; never force unchosen optional skills without approval.
If any layout or active board schema/order mismatches (including v3 .coworkers/ -> v4 .orbit/ migration), do NOT leave a mixed-version install: require my approval for a paused-writer window + backup before lossless transfer (coord.py migrate-layout --dry-run -> --apply, keeping closed task bodies byte-for-byte intact). If declined or writers cannot pause, abort untouched.
After approved updates, run coord.py install-diff --source <orbit-checkout> --write-manifest, coord.py check --links --format text (must pass Check: OK), coord.py status --all --format json, and check git worktree list. Ask before running any user-global orbit-ui commands; never run workloads, cleanup, or commit/push.
```

### Uninstall

```text
Read https://github.com/orbit-harness/orbit/blob/main/INSTALL.md (or a local orbit checkout if already cloned) and follow its Uninstall procedure to remove Orbit from the current project for the requested harness(es).
If the source, project root, or harness is missing or ambiguous, ask first; inventory installed pieces before deleting.
Remove only installed Orbit router blocks, skills, prompts, helper and workflow; revert only Orbit-added ignore rules for deleted assets (keeping preserved state excluded). Preserve ORBIT.md, .orbit/ records, state, runs and evidence by default unless explicitly approved. Validate and report removed, preserved and leftover items.
```

## Next steps & validation

- **5-minute walkthrough:** [QUICKSTART.md](QUICKSTART.md) · **Worked multi-task examples:** [examples/README.md](examples/README.md) · **Roadmap:** [RFC 0002](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md)
- **Module guides:** [orbit/README.md](orbit/README.md) · [skills/README.md](skills/README.md) · [ui/orbit-ui/README.md](ui/orbit-ui/README.md)
- **Run full isolated test suite:**
  ```bash
  PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v
  ```
  See [tests/README.md](tests/README.md) for the full validation matrix. The optional [package.json](package.json) exports only `skills/` for Pi and never mutates `.orbit/`.
