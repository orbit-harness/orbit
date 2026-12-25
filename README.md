# Orbit

[English](README.md) | [简体中文](README.zh-CN.md) | [Docs](https://orbit-harness.github.io/orbit/) | [Quick Start](QUICKSTART.md) | [Install](INSTALL.md) | [TUI Guide](docs/guides/tui.md) | [ACP Always-On](docs/guides/acp-always-on.md) | [Skills](skills/README.md) | [Examples](examples/README.md) | [Changelog](CHANGELOG.md) | [Contributing](CONTRIBUTING.md) | [Security](SECURITY.md)

**Keep agents in orbit around a single shared board.**

A lightweight, local-first multi-agent and human-in-the-loop workflow for coding tasks across
**Antigravity, Pi, Codex CLI, Claude Code, and 10+ ACP v1 harnesses**. Built around **layered
rules for layered models**—pairing high-reasoning Planners with faster, lower-cost Executors
over minimal, on-demand Markdown context—Orbit ships as a single-binary Rust CLI (`orbit`,
with native 4-tab `orbit tui` and optional ACP-first `orbitd`) plus modular skills and an
optional zero-dependency Python fallback (`coord.py`).

![Orbit architecture overview](assets/orbit-arch.jpg)

## Positioning: Orbit vs. Native Subagents

**Vendors make agents smarter inside one stack. Orbit makes different agents and humans collaborate on one shared, auditable task board.**

Coding agents already ship subagents, goals, and swarms—but those loops usually live inside a single product and a single opaque thread. Orbit is a thin, file-based coworker layer: a shared task board, user-bound role sessions, model-tiered skeptical verification, explicit handoffs, and human decision points that work across Antigravity, Pi, Codex, Claude Code, and any ACP v1 tool you adopt. It keeps collaboration legible, portable, and cheap on context when more than one agent—or a human—has to own the same work.

### When to prefer Native Subagents vs. Orbit

| Situation | Prefer |
|---|---|
| One agent in one product; fast internal decomposition; no cross-vendor handoff needed; "who decided what" matters less than shipping | **Native subagents / goals / swarms** |
| Multiple agents, harnesses, or a human must share one auditable task truth, explicit handoffs, human gates, and low-context role isolation | **Orbit** (`orbit` CLI + `.orbit/` shared board) |

## Quick install (v0.3.1)

Install the single-binary `orbit` CLI (bundles native `orbit tui`, optional `orbitd`, embedded skills/templates, and `SHA256SUMS` verification):

```bash
# macOS / Linux (SHA256SUMS-verified; omit --version for auto-latest):
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.1
# Windows PowerShell: irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
# Homebrew / cargo-binstall / minimal headless build:
brew install orbit-harness/tap/orbit
cargo binstall orbit-cli                                 # or: cargo install --path crates/orbit-cli --no-default-features

# Interactive EN/ZH module picker (Language -> Profile/Skills -> Harnesses -> UI):
orbit install --global                                   # non-interactive: orbit install --global --yes --profile full
orbit init                                               # 1-second repo setup (add --vendor for standalone coord.py)
orbit tui                                                # native 4-tab cockpit (migrating from Neovim: orbit-ui --uninstall)
```

> **Trust boundary:** `orbit init` never enables auto-execution. `always-on` ACP wake and `.orbit/hooks/*` require explicit `~/.config/orbit/trust.json` opt-in (`orbit trust add`), which is an **input-loading consent gate, not an OS kernel sandbox** ([SECURITY.md](SECURITY.md) / `orbit guide trust`).

## Modular architecture — pick only what you need

Orbit is split into decoupled components connected by a thin, versioned contract ([orbit/PROTOCOL.md](orbit/PROTOCOL.md)):

| Module | Role | What's inside | Docs |
|---|---|---|---|
| **`orbit` CLI + [`orbit/`](orbit/README.md)** *(Core)* | Shared-board kernel & CLI | `≤110`-word router (`AGENTS.md`), `WORKFLOW.md`, templates, Rust `orbit` + `orbitd` (optional ACP wake), vendored stdlib `coord.py`, and harness `adapters/` | [orbit/README.md](orbit/README.md) · [orbit/INSTALL.md](orbit/INSTALL.md) |
| **[`skills/`](skills/README.md)** *(Opt-in plug-ins)* | 7 explicit skills | **Core lifecycle:** `bind-role`, `fork-task`, `task-cleaner`, `update-orbit`<br>**Standalone / enhanced:** `learn-from-target`, `dream-reflect`, `report-issue` | [skills/README.md](skills/README.md) · [Skills Guide](docs/guides/skills.md) |
| **Native `orbit tui` & [`ui/`](ui/README.md)** *(Cockpit)* | Human control plane | Bundled Ratatui TUI (`Board`, `Live` ACP stream, `Files`, 6-layer `Diff`, themes, mouse, `--ascii`, EN/ZH); legacy Neovim [`ui/orbit-ui/`](ui/orbit-ui/README.md) deprecated in v0.3 → removed in v0.4 | [ui/README.md](ui/README.md) · [TUI Guide](docs/guides/tui.md) |

**Common install profiles:** `Full` *(recommended — CLI + native `orbit tui` + all 7 skills)* · `Core` *(CLI + core lifecycle skills)* · `Minimal` *(CLI + router only)* · `Custom` *(multi-choice skill picker in `orbit install --global`)*.

## Features

- **Native 4-tab Terminal Cockpit (`orbit tui`):** `1 Board` (live task/stage/seat state + Decision Cards), `2 Live` (real-time ACP transcript, `Single`/`Merged` views, `v` thought rail, inline `[PERM]` `a/y/n`), `3 Files` (folded Git-badged tree + rendered Markdown), and `4 Diff` (Side-by-Side + 6-layer diff bar) with `terminal`/`gray`/`dark`/`light` themes, mouse, `--ascii`, and EN/ZH UI.
- **ACP-first Always-On Cowork (`orbit acp` + `orbitd`):** Bind human-controlled sessions across 14 ACP v1 harnesses (`antigravity`, `claude-code`, `codex`, `gemini`, `opencode`, `copilot`, `cursor`, `goose`, `kimi-code`, `pi`, etc.), discover models/thinking via `orbit acp models`, and run `workspace_auto` or `supervised` wake loops with `max_hops` circuit breakers.
- **Model-tiered Cowork (default) & Solo modes:** Pair a high-reasoning **Planner** (scope, design, core code, independent diff & raw-output audit) with faster **Executors** (bounded slices, test loops) + optional **Reviewer**—or use **Solo** mode for single-session tasks.
- **Task-centric, local-first storage:** Each task lives in `.orbit/tasks/<id>/` (`state.md`, `README.md`, `stages/`, `assets/`, `runs/`); exclusive GPU/port/workspace claims live in `.orbit/shared/` with advisory locks, CAS checks, and seamless cross-harness `/task <id> <role|solo>` resume.

## Design philosophy

- **Low contextual aggressiveness:** Keep a tiny always-on router (`≤110` words) and load only `ORBIT.md`, `tasks/<id>/state.md`, and the active stage on entry; pull `runs/`, prior stages, `history.md`, or `shared/` strictly on demand.
- **Human-in-the-loop at real gates:** Ask on ambiguity, scope/risk changes, ownership conflicts, destructive cleanup, acceptance, and push—never before routine steps.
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

All harnesses share one `ORBIT.md` + `.orbit/` root. See [INSTALL.md](INSTALL.md), [orbit/adapters/](orbit/adapters/README.md), and the [ACP Always-On Guide](docs/guides/acp-always-on.md):

| Harness | Router entry point | Skills dir | `/task` | ACP v1 wake |
|---|---|---|---|---|
| **Antigravity (`1.5.x+`)** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` | `/task` | Native (`agy acp --stdio`) |
| **Pi (`1.6.x`)** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` | `/task` | `npx -y pi-acp` (or Pi RPC) |
| **Codex CLI** | `AGENTS.md` (marked merge) | `.agents/skills/<name>/` | `$task` | `npx -y @agentclientprotocol/codex-acp` |
| **Claude Code (`v2.1.277+`)** | `AGENTS.md` or `.claude/rules/orbit.md` | `.claude/skills/<name>/` | `/task` | `npx -y @agentclientprotocol/claude-agent-acp` |
| **10 more ACP harnesses** | `AGENTS.md` | Harness skills dir | Optional | `orbit acp list` (`gemini`, `opencode`, `copilot`, `cursor`, `goose`, `kimi-code`, `cline`, `grok-build`, `qwen-code`, `amp`) |

## Agent-driven install, update & uninstall (vendored / manual)

Prefer agent-reviewed local file copies (or Python-only `coord.py`) instead of `orbit install --global`? Paste one of these prompts (full contracts in [INSTALL.md](INSTALL.md)):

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

With the Rust CLI, run `orbit update --dry-run && orbit update --apply`. For vendored repo installs, invoke `/update-orbit` (Pi: `/skill:update-orbit`, Codex: `$update-orbit`) or paste:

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

## Documentation & validation

- **User Handbook:** [Docs Site](https://orbit-harness.github.io/orbit/) · [Quick Start](QUICKSTART.md) · [Use Cases](docs/guides/use-cases.md) · [TUI Guide](docs/guides/tui.md) · [ACP Always-On](docs/guides/acp-always-on.md) · [Skills Guide](docs/guides/skills.md) · [Config Reference](docs/reference/configuration.md) · [Worked Examples](examples/README.md) · [Roadmap](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md)
- **Run tests locally:** `cargo test --workspace` and `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v` ([tests/README.md](tests/README.md)). The optional [package.json](package.json) exports only `skills/` for Pi.
