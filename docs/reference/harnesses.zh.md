# 支持的 Harness

所有受支持的 Harness 共享同一套 `ORBIT.md` + `.orbit/` 根目录——你可以让 Antigravity 做 Planner、Pi 做 Executor、Claude Code 或 Codex 做 Reviewer，围绕同一块任务板无缝接力。

---

## 一级深度集成 Harness（路由 + 技能 + ACP）

| Harness | 路由入口 | 零追踪 Diff 备选 | 技能目录 | 核心任务技能 | ACP v1 唤醒命令 |
|---|---|---|---|---|---|
| **Antigravity（`1.5.x+`）** | `AGENTS.md` *（带标记合并）* | `.agents/rules/orbit.md` | `.agents/skills/<name>/` | `/create-task`、`/bind-task` | `agy acp --stdio` *（原生）* |
| **Pi（`1.6.x`）** | `AGENTS.md` *（带标记合并）* | `.pi/APPEND_SYSTEM.md` | `.agents/skills/<name>/` | `/skill:create-task`、`/skill:bind-task` | `npx -y pi-acp` |
| **Codex CLI** | `AGENTS.md` *（带标记合并）* | 注意 `AGENTS.override.md` 覆盖 | `.agents/skills/<name>/` | `$create-task`、`$bind-task` | `npx -y @agentclientprotocol/codex-acp` |
| **Claude Code（`v2.1.277+`）** | `AGENTS.md` *（若无 `CLAUDE.md`）* | `.claude/rules/orbit.md` | `.claude/skills/<name>/` | `/create-task`、`/bind-task` | `npx -y @agentclientprotocol/claude-agent-acp` |

### 安装/更新后如何重载

- **Antigravity：** 执行 `/skills reload` 或刷新 **Customizations**。
- **Pi：** 执行 `/reload`（如提示再执行 `/trust`）。
- **Codex CLI：** 新开会话并用 `/status`、`/skills` 确认。
- **Claude Code：** 新开会话并用 `/doctor prompt-audit` 确认。

---

## 其余 10 个内置 ACP v1 Harness

开箱支持 `orbit acp`、`orbit bind --transport acp`、`orbitd` 与 `orbit tui` 的 `2 实时` 标签：

- **T1：** `gemini`（`gemini --acp`）
- **T2：** `copilot`、`cursor`、`goose`、`opencode`
- **T3：** `amp`、`cline`、`grok-build`、`kimi-code`、`qwen-code`

运行 `orbit acp list --format text` 查看本机二进制与 `npx` 检测状态；运行 `orbit acp doctor --harness <name> --format text` 做零 Token 能力探测。

更多适配器细节见 GitHub [`orbit/adapters/`](https://github.com/orbit-harness/orbit/tree/main/orbit/adapters) 与 [`orbit/PROTOCOL.md`](https://github.com/orbit-harness/orbit/blob/main/orbit/PROTOCOL.md)。
