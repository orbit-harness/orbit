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

## 各 Harness Hook 能力与行为矩阵

`orbit install --global` 默认（可用 `--no-hooks` 关闭，并在 `~/.config/orbit/settings.json`
持久化为 `enable_agent_hooks: false`）为 5 个 Harness 安装内嵌、非破坏性的席位状态适配器。
它们全部汇入单一 Rust SSOT 子命令 `orbit hook report --harness <id> [--pid <pid>]`（stdin JSON 负载）；
`orbit uninstall` 仅移除 Orbit 标记条目/受管文件。

| Harness | 配置路径 | 订阅事件 | 覆盖能力（`working` / `blocked` / `idle` / `compact` / 干净退出） | 子 Agent 隔离 | 兜底行为 | 已知注意事项 |
|---|---|---|---|---|---|---|
| **Antigravity（`antigravity` / `agy`）** | `~/.gemini/config/hooks.json`（仅定向 upsert 顶层 `"orbit-seat-status"` 键） | `SessionStart`、`PreInvocation`、`PreToolUse`、`Stop` | `PreInvocation`→`working`；`Stop` / `SessionStart`→`idle`；通过 `SessionStart`/`Stop` 覆盖干净退出 | 不适用（单一主 Agent） | `probe.rs` 转录/截屏启发式；`WaitingUser` 可将 `working` 升级为 `blocked` | 无 `PermissionRequest` Hook，由转录 probe 补充；回退时包装命令始终输出 `{}`；Herdr/Orca 键原样保留 |
| **Pi（`pi`）** | `~/.pi/agent/extensions/orbit-seat-status.ts`（`// managed by orbit` 受管文件） | `session_start`、`agent_start`、`message_start`、`turn_start`、`tool_execution_start`、`agent_end`、`session_compact`、`session_compact_failed`、`session_before_compact`、`session_shutdown` | 处理 `steer` 或 `followUp` 队列中的 Orbit 消息时，`message_start` 立即上报 `wake_ack`。仅在回合运行期间每 180 秒串行上报一次 `heartbeat`。工具和回合事件刷新 `working`。`agent_end` 延迟 250 毫秒上报空闲，遇到可重试错误则等待。压缩保留当前活动状态，仅 `quit` 上报退出。 | 交互和无头主会话均上报。通过父会话信息、UI 历史和 `ORBIT_PI_ROOT_PID` 过滤子代理。 | `probe.rs` + 转录兜底；异步非阻塞子进程带 1.5s 超时，绝不让 Pi 失败 | 不影响 `~/.pi/agent/extensions/` 其他扩展；`/reload` 生效 |
| **Codex CLI（`codex`）** | `~/.codex/hooks.json`（按标记 `orbit hook report --harness codex` 合并 hook 数组） | `SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PermissionRequest`、`Interrupt`、`PreCompact`、`PostCompact`、`Stop`、`SessionEnd` | `PermissionRequest` 标记阻塞，`PostToolUse` 立即恢复工作。`PostCompact` 保留活跃回合，`Stop` 和 `SessionEnd` 标记空闲。 | `orbit hook report` 忽略子 Agent 事件（`agent_id`、`SubagentStop`） | 屏幕探测补充钩子上报。 | `~/.codex/config.toml` **只读检查、绝不重写**：`hooks = false` 与待确认 `/hooks` 信任会在 install/update/doctor 提示 |
| **Claude Code（`claude-code`）** | `~/.claude/settings.json`（仅按标记合并 `hooks.<Event>` 数组） | `SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`PermissionRequest`、`Notification`、`PreCompact`、`PostCompact`、`Stop`、`SessionEnd` | `PermissionRequest` 标记阻塞，`PostToolUse` 立即恢复工作。`PostCompact` 保留活跃回合，`Stop` 和 `SessionEnd` 标记空闲。 | 忽略子 Agent 事件（`agent_id`、`SubagentStop`） | 屏幕探测补充钩子上报。 | 保留所有其他顶层键（`permissions`、`mcpServers`、`env`、`model` 等）及 Herdr/Orca/用户 Hook |
| **OpenCode（`opencode`）** | `~/.config/opencode/plugins/orbit-seat-status.js`（`// managed by orbit` 受管文件） | `chat.message`、`tool.execute.before`、`session.status`、`session.idle`、`session.compacted`、`permission.asked`/`replied`、`question.asked`/`replied`/`rejected` | `chat.message`/`session.status(busy)`→`working`；`permission.asked`/`question.asked`→`blocked`；`session.idle`/`session.status(idle)`→`idle`；`session.compacted` 标记 `compact`；回复后恢复 `working` | 通过 `info.parentID` 跟踪 `childSessions`：子 Agent 的 `idle`/`status` 不覆盖根席位，但子 Agent 权限/提问仍上报 `blocked` | `probe.rs`/ACP 兜底；异步非阻塞子进程带 1.5s 超时，传入 `--pid ${process.pid}` | 通过 `~/.config/opencode` 自动检测；不触碰 `opencode.json` 与其他插件 |

Claude Code 的 `Notification` 在类型为 `permission_prompt`、`elicitation_dialog` 或未提供类型时标记 `blocked`，在类型为 `idle_prompt` 时标记 `idle`。`auth_success` 等通知不改变席位状态。

可用 `PI_CODING_AGENT_DIR` 修改 Pi 根目录。Pi 和 OpenCode 会传递可用的窗格句柄。Windows 上的共享 JSON 钩子用双引号包裹可执行文件路径，使用 `2>NUL`，省略 POSIX 的 `$PPID`。Antigravity 失败时执行 `echo {}`，其他包装命令执行 `ver >NUL`。

---

## 其余 10 个内置 ACP v1 Harness

开箱支持 `orbit acp`、`orbit bind --transport acp`、`orbitd` 与 `orbit tui` 的 `2 实时` 标签：

- **T1：** `gemini`（`gemini --acp`）
- **T2：** `copilot`、`cursor`、`goose`、`opencode`
- **T3：** `amp`、`cline`、`grok-build`、`kimi-code`、`qwen-code`

运行 `orbit acp list --format text` 查看本机二进制与 `npx` 检测状态；运行 `orbit acp doctor --harness <name> --format text` 做零 Token 能力探测。

更多适配器细节见 GitHub [`orbit/adapters/`](https://github.com/orbit-harness/orbit/tree/main/orbit/adapters) 与 [`orbit/PROTOCOL.md`](https://github.com/orbit-harness/orbit/blob/main/orbit/PROTOCOL.md)。
