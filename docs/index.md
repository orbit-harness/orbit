# Orbit

**Keep agents in orbit around a single shared board.**

Orbit is a lightweight, local-first multi-agent and human-in-the-loop workflow for coding tasks across **Antigravity, Pi, Codex CLI, Claude Code, and 10+ ACP v1 harnesses**.

Instead of locking you inside one vendor's opaque subagent loop, Orbit gives different models, harnesses, and humans one shared, auditable task board (`.orbit/`), explicit role handoffs, a native 4-tab terminal cockpit (`orbit tui`), and optional ACP-first `always-on` wake-ups (`orbitd`).

![Orbit architecture overview](assets/orbit-arch.jpg)

---

## Why Orbit?

**Vendors make agents smarter inside one stack. Orbit makes different agents and humans collaborate on one shared, auditable task board.**

| Situation | Best fit |
|---|---|
| One agent inside one product; quick internal decomposition; no cross-vendor handoff needed | **Native subagents / goals / swarms** |
| Multiple agents, harnesses, or a human sharing one auditable task truth, explicit handoffs, human gates, and low-context role isolation | **Orbit** (`orbit` CLI + `.orbit/` shared board) |

### Core principles

- **Layered rules for layered models:** Pair a high-reasoning **Planner** (scope, architecture, core code, independent verification of diffs and raw logs) with faster, lower-cost **Executors** (bounded slices and test loops)—or run **Solo** in one session.
- **Low contextual aggressiveness:** The always-on router stays at `≤110` words. Entering a task loads only `ORBIT.md`, the selected task's `state.md`, and its active stage—never sibling boards or raw `runs/` logs unless requested.
- **Human-in-the-loop at real gates:** Orbit asks before ambiguous task selection, scope/risk changes, destructive cleanup, acceptance, and `git push`, and protects auto-execution behind an explicit trust allowlist (`~/.config/orbit/trust.json`).

---

## What ships in Orbit v0.3.1

| Capability | Summary | Start here |
|---|---|---|
| **Single-binary Rust CLI** | `orbit` bundles storage, CAS-safe handoffs/decisions/claims, embedded skills & templates, and SHA256SUMS-verified self-updates. | [Install & Setup](getting-started/install.md) |
| **Native 4-tab TUI (`orbit tui`)** | `1 Board` · `2 Live` (real-time ACP stream) · `3 Files` · `4 Diff` (6-layer Side-by-Side) with `terminal`/`gray`/`dark`/`light` themes, mouse, `--ascii`, and EN/ZH chrome. | [Terminal Cockpit](guides/tui.md) |
| **ACP-first Always-On (`orbitd`)** | Bind human-controlled sessions across 14 ACP v1 harnesses, discover models/thinking levels, and run `workspace_auto` or `supervised` wake loops with `max_hops` breakers. | [ACP Always-On](guides/acp-always-on.md) |
| **7 Opt-in Skills** | `bind-role`, `fork-task`, `task-cleaner`, `update-orbit`, `learn-from-target`, `dream-reflect`, and `report-issue`—explicit invocation only. | [Skills Kit](guides/skills.md) |

---

## 30-second start

```bash
# 1. Install the SHA256SUMS-verified binary (macOS / Linux)
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh

# 2. Run the bilingual EN/ZH guided installer
orbit install --global

# 3. Initialize any repository (~1 second) and open the TUI cockpit
cd /path/to/your-repo
orbit init
orbit tui
```

Next: read [Install & Setup](getting-started/install.md) or follow the 5-minute [Quick Start](getting-started/quickstart.md).
