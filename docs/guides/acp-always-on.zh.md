# ACP Always-On 自动唤醒

Orbit 的 **`auto-wake`** 模式（兼容别名 `always-on` / `always_on`）让已绑定的 Planner 与 Executor 会话在 `orbit handoff` 时自动互相唤醒——**无需依赖 `tmux`**——底层统一基于 **Agent Client Protocol（ACP v1）** JSON-RPC stdio 通信。

`orbitd` 绝不会擅自拉起未受控的 Agent 进程：每次唤醒只针对 `.orbit/sessions.json` 中由人类显式绑定的席位，受 `auto-wake`（`always_on`）与 `max_hops` 熔断器约束，并将执行过程实时流式推送到 `orbit tui` 的 `2 智能体（Agents）` 标签。

!!! tip "更希望在已打开的交互式终端里实时唤醒？"
    ACP 唤醒通过 JSON-RPC stdio 在后台无头执行，**不支持热加载到已打开的交互式 Agent 会话**。若希望唤醒直接出现在当前交互终端中、随时观看并对话，请优先使用 **`herdr_pane`**、**`rex_block`** 或 **`tmux_pane`**——详见 [多 Agent 协同（Cowork）](../getting-started/cowork.md)。

---

## 1. 内置支持的 14 个 ACP v1 Harness

随时运行 `orbit acp list --format text` 查看本机可用状态：

| 分级 | Harness | 启动命令 |
|---|---|---|
| **T1** | `antigravity` | 原生：`agy acp --stdio` |
| **T1** | `claude-code` | 官方适配器：`npx -y @agentclientprotocol/claude-agent-acp` |
| **T1** | `codex` | 官方适配器：`npx -y @agentclientprotocol/codex-acp` |
| **T1** | `gemini` | 原生：`gemini --acp` |
| **T2** | `copilot` | 原生：`npx -y @github/copilot --acp` |
| **T2** | `cursor` | 原生：`cursor-agent acp` |
| **T2** | `goose` | 原生：`goose acp` |
| **T2** | `opencode` | 原生：`opencode acp` |
| **T3** | `amp` | 社区适配器：`amp-acp` |
| **T3** | `cline` | 原生：`npx -y cline --acp` |
| **T3** | `grok-build` | 原生：`npx -y @xai-official/grok agent stdio` |
| **T3** | `kimi-code` | 原生：`npx -y @moonshot-ai/kimi-code acp` |
| **T3** | `pi` | 社区适配器：`npx -y pi-acp` |
| **T3** | `qwen-code` | 原生：`npx -y @qwen-code/qwen-code --acp` |

*也支持在 `~/.config/orbit/acp-registry.json` 或 `.orbit/acp-registry.json` 自定义/覆盖适配器。*

---

## 2. 配置并探测本机适配器（零 Token 消耗）

```bash
# 保存你常用的 ACP Harness（写入 ~/.config/orbit/settings.json）
orbit acp use antigravity pi --format text

# 通过 JSON-RPC `initialize` 探测协议与会话恢复能力（零 LLM 费用）
orbit acp doctor --format text
orbit acp doctor --harness opencode --format text
orbit acp doctor --all --format text
```

---

## 3. 发现并配置默认模型与思考档位

```bash
# 探测适配器暴露的可用模型与思考档位（零 LLM 费用）
orbit acp models --harness antigravity --format text

# 保存全局（或加 --local 仅当前仓库）默认配置
orbit acp config --harness antigravity --model "Gemini 3.1 Pro" --thinking high
orbit acp config --harness pi --thinking medium
orbit acp config --live-thoughts off --live-history 500
```

---

## 4. 通过 ACP 绑定角色席位

```bash
# 方式 A：绑定已有会话（例如当前 Antigravity 对话）
orbit acp sessions --harness antigravity --format text
orbit bind --task my_task --role planner --session planner/agy-acp \
  --harness antigravity --transport acp --latest --replace

# 方式 B：创建全新 ACP 会话（例如独立 worktree 中的 Executor）
orbit bind --task my_task --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --cwd /path/to/repo-exec --replace

# 查看实时席位状态
orbit seats --task my_task --format text
```

---

## 5. 权限策略与防循环熔断

`auto-wake` 无需 `trust.json` 即可直接启用，按需配置权限策略与跳数熔断上限：

```bash
orbit mode --task my_task \
  --execution auto-wake --acp-permissions workspace_auto --max-hops 10
```

| 策略 | ACP 工具权限请求处理方式 |
|---|---|
| **`supervised`** *（默认）* | 每次工具权限请求都会暂停并生成决策卡，在 `orbit tui` 的 `2 实时` 标签按 `a`/`y`/`n`（或 `orbit card answer`）审批。 |
| **`workspace_auto`** | 自动放行仓库与 linked worktree 内的安全读/改/测操作；遇到 `git push`、破坏性命令（`rm`/`mv`）、Shell 拼接/重定向、敏感文件（`~/.ssh`/`~/.aws`/`.env`）或越界路径时**依然暂停请人确认**。 |

`max_hops`（默认 `50`）限制连续自治唤醒跳数；人类应答普通决策卡或执行 `orbit mode --reset-hops` 后自动归零。

---

## 6. 启动 `orbitd` 并实时监控

```bash
orbit daemon start --background --root . --format text   # 后台启动（按角色隔离 lane，互不阻塞）
orbit daemon status --root . --format text               # 检查存活与待处理队列
orbit tui                                                # 在 Tab 2 (Live) 实时观察与审批
orbit acp logs --task my_task --format text              # 或在 CLI 打印合并后的执行日志
orbit daemon stop --root .                               # 干净停止守护进程
```

---

## 当前限制：唤醒后如何与 Agent 直接对话

!!! info "在 `orbit tui` 实时监控与审批，直接对话请回到该 Agent 会话"
    `orbitd` 通过 ACP（`session/load` 或 `session/resume`）唤醒席位时，该轮任务在后台无头执行，并把进度实时推送到 **`orbit tui` 的 `2 实时（Live）` 标签**供监控与 `[PERM]` 审批。

    **`Live` 标签是监控与权限审批面板，不是交互式聊天输入框。** 当某轮 ACP 唤醒完成后，如果你需要与该 Agent 进行来回对话，请**重新进入 / 恢复该 Agent 自身的会话**（例如 `agy --resume <session_id>`、`pi --session <id>`、`claude --resume <id>` 或其宿主界面），ACP 唤醒期间的上下文已经写入该会话历史中。

更多配置项说明见 [配置文件说明](../reference/configuration.md)。
