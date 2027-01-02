# ACP Always-On Wake-Ups

Orbit's **`auto-wake`** mode (`always-on` / `always_on` accepted as aliases) lets bound Planner and Executor sessions wake each other automatically on `orbit handoff`—**without requiring `tmux`**—using the **Agent Client Protocol (ACP v1)** over JSON-RPC stdio.

`orbitd` never auto-spawns unmanaged agent sessions. Every wake targets a **human-bound session seat** recorded in `.orbit/sessions.json`, enforces `auto-wake` (`always_on`) + `max_hops` circuit breakers, and streams live events to `orbit tui` Tab `2` (`Agents`).

!!! tip "Want live wakes inside an open interactive terminal instead?"
    ACP wakes execute headlessly over JSON-RPC stdio and **do not hot-load into an already-open interactive agent session**. If you prefer wakes delivered straight into your open terminal chat so you can watch and type live, use **`herdr_pane`**, **`rex_block`**, or **`tmux_pane`** — see [Cowork (Multi-Agent)](../getting-started/cowork.md).

---

## 1. Supported ACP v1 harnesses (14 built-in)

Inspect your local environment anytime with `orbit acp list --format text`:

| Tier | Harness | Transport / Command |
|---|---|---|
| **T1** | `antigravity` | Native: `agy acp --stdio` |
| **T1** | `claude-code` | Official adapter: `npx -y @agentclientprotocol/claude-agent-acp` |
| **T1** | `codex` | Official adapter: `npx -y @agentclientprotocol/codex-acp` |
| **T1** | `gemini` | Native: `gemini --acp` |
| **T2** | `copilot` | Native: `npx -y @github/copilot --acp` |
| **T2** | `cursor` | Native: `cursor-agent acp` |
| **T2** | `goose` | Native: `goose acp` |
| **T2** | `opencode` | Native: `opencode acp` |
| **T3** | `amp` | Community adapter: `amp-acp` |
| **T3** | `cline` | Native: `npx -y cline --acp` |
| **T3** | `grok-build` | Native: `npx -y @xai-official/grok agent stdio` |
| **T3** | `kimi-code` | Native: `npx -y @moonshot-ai/kimi-code acp` |
| **T3** | `pi` | Community adapter: `npx -y pi-acp` |
| **T3** | `qwen-code` | Native: `npx -y @qwen-code/qwen-code --acp` |

*Custom adapters can also be added or overridden via `~/.config/orbit/acp-registry.json` or `.orbit/acp-registry.json`.*

---

## 2. Configure & probe your harnesses (zero LLM spend)

Tell Orbit which harnesses you actually use so `orbit acp doctor` stays fast and focused:

```bash
# Save your preferred harnesses globally (~/.config/orbit/settings.json)
orbit acp use antigravity pi --format text

# Probe ACP v1 capabilities via JSON-RPC `initialize` (zero LLM tokens spent)
orbit acp doctor --format text
# Probe a specific harness or all 14:
orbit acp doctor --harness opencode --format text
orbit acp doctor --all --format text
```

`orbit acp doctor` reports `protocolVersion`, `agentInfo`, `loadSession`, `session/resume`, `session/list`, `session/fork`, and `authMethods`.

---

## 3. Discover & configure default models and thinking levels

```bash
# Live-discover models and reasoning/thinking levels exposed by an ACP adapter (zero LLM spend)
orbit acp models --harness antigravity --format text

# Save global (or --local repo) defaults for a harness
orbit acp config --harness antigravity --model "Gemini 3.1 Pro" --thinking high
orbit acp config --harness pi --thinking medium

# Configure Live tab defaults
orbit acp config --live-thoughts off --live-history 500
```

You can also override model/thinking per bound seat using `orbit bind --model ... --thinking ...`.

---

## 4. Bind role seats over ACP

### Option A: Bind an existing session (e.g. your current Antigravity chat)

```bash
# List discoverable sessions for the current workspace
orbit acp sessions --harness antigravity --format text

# Bind the most recent session for this repo
orbit bind --task my_task --role planner --session planner/agy-acp \
  --harness antigravity --transport acp --latest --replace
```

### Option B: Create a dedicated fresh ACP session (e.g. Executor in a linked worktree)

```bash
orbit bind --task my_task --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --cwd /path/to/repo-exec --replace
```

Verify live seats anytime:

```bash
orbit seats --task my_task --format text
```

---

## 5. Permission policy & circuit breakers

Choose an ACP permission policy and hop limit (`auto-wake` works directly without `trust.json`):

```bash
orbit mode --task my_task \
  --execution auto-wake \
  --acp-permissions workspace_auto \
  --max-hops 10
```

| Policy | Behavior when an ACP agent requests tool permission |
|---|---|
| **`supervised`** *(default)* | Every permission request pauses and creates a Decision Card you approve in `orbit tui` Tab `2` (`Live`) with `a` / `y` / `n` (or `orbit card answer`). |
| **`workspace_auto`** | Auto-approves safe workspace reads, edits inside the repo or its linked Git worktrees, and safe build/test/read-only commands; **still pauses for human approval** on `git push`, destructive ops (`rm`, `mv`), shell chaining/redirection, sensitive dotfiles (`~/.ssh`, `~/.aws`, `.env`), or paths outside the repo/worktree. |

### How `max_hops` works

- `max_hops` (default **`50`**) limits consecutive autonomous agent-to-agent wake hops in one continuous chain.
- Whenever a human answers a normal Decision Card (or runs `orbit mode --reset-hops`), `hop_count` resets to `0`.
- Answering mid-turn `acp_permission:` prompts preserves the current chain's `hop_count` so a runaway loop still stops cleanly at `max_hops`.

---

## 6. Start `orbitd` & monitor live

```bash
# Start background daemon (isolated per-role worker lanes; never blocks one role behind another)
orbit daemon start --background --root . --format text

# Inspect daemon liveness & pending inboxes
orbit daemon status --root . --format text

# Watch live ACP execution in the TUI (Tab 2: Live)
orbit tui

# Or stream coalesced logs in the CLI:
orbit acp logs --task my_task --format text
```

Stop the daemon cleanly anytime:

```bash
orbit daemon stop --root .
```

---

## Current constraint: conversing with an ACP-waked agent

!!! info "Monitor in `orbit tui` Live, converse directly in the agent's session"
    When `orbitd` wakes a bound role via ACP (`session/load` or `session/resume`), that turn executes headless in the background and streams progress to **`orbit tui` Tab `2` (`Live`)**, where you can monitor thoughts/tools and approve `[PERM]` gates (`a` / `y` / `n`).

    **`Live` is a monitoring and approval control plane, not an interactive chat prompt.** Whenever you want to hold a direct follow-up conversation with that agent after an ACP wake completes, **enter / resume the agent's own session** (for example `agy --resume <session_id>`, `pi --session <id>`, `claude --resume <id>`, or your harness UI). The ACP wake turn is persisted in that session's own history.

For all ACP and daemon config keys, see [Configuration Files](../reference/configuration.md).
