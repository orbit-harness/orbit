# Supported Harnesses

All supported harnesses share one canonical `ORBIT.md` + `.orbit/` root—so you can run Planner in Antigravity, Executor in Pi, and Reviewer in Claude Code or Codex CLI on the exact same task board.

---

## Tier-1 Integrated Harnesses (Router + Skills + ACP)

| Harness | Router entry point | Zero-tracked-diff fallback | Skills directory | Core task skills | ACP v1 wake command |
|---|---|---|---|---|---|
| **Antigravity (`1.5.x+`)** | `AGENTS.md` *(marked merge)* | `.agents/rules/orbit.md` (`trigger: always_on`) | `.agents/skills/<name>/` | `/create-task`, `/bind-task` | `agy acp --stdio` *(native)* |
| **Pi (`1.6.x`)** | `AGENTS.md` *(marked merge)* | `.pi/APPEND_SYSTEM.md` | `.agents/skills/<name>/` | `/skill:create-task`, `/skill:bind-task` | `npx -y pi-acp` |
| **Codex CLI** | `AGENTS.md` *(marked merge)* | Warn on `AGENTS.override.md` | `.agents/skills/<name>/` (`openai.yaml`) | `$create-task`, `$bind-task` | `npx -y @agentclientprotocol/codex-acp` |
| **Claude Code (`v2.1.277+`)** | `AGENTS.md` *(if no `CLAUDE.md`)* | `.claude/rules/orbit.md` | `.claude/skills/<name>/` | `/create-task`, `/bind-task` | `npx -y @agentclientprotocol/claude-agent-acp` |

### Reloading after installing or updating

- **Antigravity:** Run `/skills reload` (CLI) or refresh **Customizations**.
- **Pi:** Run `/reload` (and `/trust` for workspace skills if prompted).
- **Codex CLI:** Start a fresh session; verify with `/status` and `/skills`.
- **Claude Code:** Start a fresh session; verify with `/doctor prompt-audit`.

---

## Per-Harness Hook Ability & Behavior Matrix

`orbit install --global` (enabled by default; opt out with `--no-hooks`, persisted as
`enable_agent_hooks: false` in `~/.config/orbit/settings.json`) installs embedded,
non-destructive seat-status adapters for five harnesses. All five route into the single Rust
SSOT subcommand `orbit hook report --harness <id> [--pid <pid>]` (stdin JSON payload).
`orbit uninstall` removes ONLY Orbit-tagged entries / managed files.

| Harness | Config path | Subscribed events | Coverage (`working` / `blocked` / `idle` / `compact` / clean exit) | Subagent isolation | Fallback behavior | Known caveats |
|---|---|---|---|---|---|---|
| **Antigravity (`antigravity` / `agy`)** | `~/.gemini/config/hooks.json` (keyed upsert of top-level `"orbit-seat-status"` only) | `SessionStart`, `PreInvocation`, `PreToolUse`, `Stop` | `PreInvocation`→`working`; `Stop` / `SessionStart`→`idle`; clean exit via `SessionStart`/`Stop` (no native `SessionEnd` hook) | n/a (single root agent) | `probe.rs` transcript/screen heuristics; `WaitingUser` may upgrade `working`→`blocked` | `PermissionRequest` hook is unavailable and is supplemented by transcript probe; wrapper always prints `{}` on fallback; Herdr/Orca keys untouched |
| **Pi (`pi`)** | `~/.pi/agent/extensions/orbit-seat-status.ts` (managed `// managed by orbit` file) | `session_start`, `agent_start`, `message_start`, `turn_start`, `tool_execution_start`, `agent_end`, `session_compact`, `session_compact_failed`, `session_before_compact`, `session_shutdown` | When Pi starts a queued Orbit `steer` or `followUp` message, `message_start` sends `wake_ack` immediately. Pi serializes reports and sends a `heartbeat` every 180 seconds during active turns only. Tool and turn events refresh `working`. `agent_end` waits 250 ms before reporting idle and holds on retryable errors. Compaction preserves activity. Only `quit` signals exit. | UI and headless roots report. Parent-session metadata, UI history and `ORBIT_PI_ROOT_PID` filter subagents. | `probe.rs` + transcript fallback; async non-blocking spawn with 1.5s timeout, never fails Pi | Other extensions in `~/.pi/agent/extensions/` untouched; reload via `/reload` |
| **Codex CLI (`codex`)** | `~/.codex/hooks.json` (marker-scoped hook array merge, marker `orbit hook report --harness codex`) | `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `Interrupt`, `PreCompact`, `PostCompact`, `Stop`, `SessionEnd` | `PermissionRequest` blocks. `PostToolUse` resumes work immediately. `PostCompact` preserves active turns. `Stop` and `SessionEnd` signal idle. | Subagent events (`agent_id`, `SubagentStop`) ignored by `orbit hook report` | Screen probes supplement hook reports. | `~/.codex/config.toml` is inspected **read-only** (never rewritten): `hooks = false` and pending `/hooks` trust are flagged in install/upgrade/doctor hints |
| **Claude Code (`claude-code`)** | `~/.claude/settings.json` (marker-scoped `hooks.<Event>` array merge only) | `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `Notification`, `PreCompact`, `PostCompact`, `Stop`, `SessionEnd` | `PermissionRequest` blocks. `PostToolUse` resumes work immediately. `PostCompact` preserves active turns. `Stop` and `SessionEnd` signal idle. | Subagent events (`agent_id`, `SubagentStop`) ignored | Screen probes supplement hook reports. | Every other top-level key (`permissions`, `mcpServers`, `env`, `model`, …) and Herdr/Orca/user hooks preserved byte-semantically |
| **OpenCode (`opencode`)** | `~/.config/opencode/plugins/orbit-seat-status.js` (managed `// managed by orbit` file) | `chat.message`, `tool.execute.before`, `session.status`, `session.idle`, `session.compacted`, `permission.asked`/`replied`, `question.asked`/`replied`/`rejected` | `chat.message`/`session.status(busy)`→`working`; `permission.asked`/`question.asked`→`blocked`; `session.idle`/`session.status(idle)`→`idle`; `session.compacted` marks `compact`; replies resume `working` | Tracks `childSessions` via `info.parentID`; subagent `idle`/`status` never clobbers the root seat, while subagent permission/question still reports `blocked` | `probe.rs`/ACP fallback; async non-blocking spawn with 1.5s timeout, passes `--pid ${process.pid}` | Detected from `~/.config/opencode`; `opencode.json` and other plugins untouched |

Claude Code `Notification` reports `blocked` for `permission_prompt`, `elicitation_dialog` or an omitted type, and `idle` for `idle_prompt`. Informational messages such as `auth_success` leave the seat unchanged.

Set `PI_CODING_AGENT_DIR` to change the Pi base directory. Pi and OpenCode pass the pane handle when available. On Windows the shared JSON hooks quote the executable path and use `2>NUL` without POSIX `$PPID`. Antigravity falls back to `echo {}` and the other wrappers use `ver >NUL`.

---

## Additional ACP v1 Harnesses (10 built-in)

Any ACP v1-compatible agent works out of the box with `orbit acp`, `orbit bind --transport acp`, `orbitd`, and `orbit tui` Tab `2` (`Live`):

- **Tier 1:** `gemini` (`gemini --acp`)
- **Tier 2:** `copilot` (`npx -y @github/copilot --acp`), `cursor` (`cursor-agent acp`), `goose` (`goose acp`), `opencode` (`opencode acp`)
- **Tier 3:** `amp` (`amp-acp`), `cline` (`npx -y cline --acp`), `grok-build` (`npx -y @xai-official/grok agent stdio`), `kimi-code` (`npx -y @moonshot-ai/kimi-code acp`), `qwen-code` (`npx -y @qwen-code/qwen-code --acp`)

Run `orbit acp list --format text` to see detected binaries and `npx` availability on your machine, and `orbit acp doctor --harness <name> --format text` to probe live capabilities with zero LLM spend.

---

## Multi-harness coexistence rules

1. **One coordination store:** Share one `ORBIT.md` and `.orbit/` root (including across linked Git worktrees).
2. **One router load per harness:** Keep the marked `<!-- orbit:router:start/end -->` block in `AGENTS.md` once when active harnesses read it; never double-load both `AGENTS.md` and a fallback for the same harness.
3. **Never blanket-ignore `.agents/`, `.pi/`, or `.claude/`:** Teams often commit unrelated harness configs there; Orbit excludes only its own installed asset paths.

For detailed adapter notes, see [`orbit/adapters/`](https://github.com/orbit-harness/orbit/tree/main/orbit/adapters) and [`orbit/PROTOCOL.md`](https://github.com/orbit-harness/orbit/blob/main/orbit/PROTOCOL.md) on GitHub.
