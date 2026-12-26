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
