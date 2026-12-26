# 技能集

Orbit 内置 **8 个按需、显式触发技能**（均声明 `disable-model-invocation: true` 与 `allow_implicit_invocation: false`），模型绝不会在后台静默调用，只有你主动输入命令时才会执行。

所有技能均支持 **零参数、部分参数或中英文自然语言** —— 先只读探测上下文、自动推断默认参数（Harness、`cwd`、ACP），一步确认后再写入，无需死记硬背固定参数格式。

---

## 技能总览

| 技能 | 分层 | 依赖 `.orbit/`？ | 简介 |
|---|---|---|---|
| **`create-task`** | `core-lifecycle` | 是 *（未初始化会提示 `orbit init`）* | 用自然语言或交互问答创建新任务，并可选立即绑定当前会话 |
| **`bind-task`** | `core-lifecycle` | 是 | 将当前会话绑定到已有任务与角色（ACP 优先、只读目标任务板） |
| **`fork-task`** | `core-lifecycle` | 是 | 从现有任务无损分叉支线或实验，原任务板与资源锁字节级不变 |
| **`task-cleaner`** | `core-lifecycle` | 是 | 显式清理临时 `runs/` 产物并对超长 `state.md` 做无损归档压缩 |
| **`learn-from-target`** | `standalone` | 否 | 方案先行、必要性把关地从外部仓库/技能提炼 0–3 项净室改造建议 |
| **`dream-reflect`** | `orbit-enhanced` | 可选 | 基于历史任务 `[correction]` 与可选 PR 评审做循证反思 |
| **`report-issue`** | `standalone` | 否 | 结构化记录 Bug/优化点到本地，并可经人工批准提 GitHub Issue |
| **`pre-pr-review`** | `standalone` | 否 | 推送或创建 PR 前执行只读 6 门禁自检（DCO、范围、测试、文档、对抗审查、PR 草稿） |

*（版本升级请直接在终端运行 `orbit update`，无需消耗 LLM Token。）*

## 跨 Harness 调用语法

| Harness | 调用方式 | 示例 |
|---|---|---|
| **Antigravity** | `/<skill> [自然语言或参数]` | `/create-task 把冷启动降到 12 秒以内` |
| **Pi** | `/skill:<skill> [自然语言或参数]` | `/skill:bind-task orbit_opt executor` |
| **Codex CLI** | `$<skill> [自然语言或参数]` | `$create-task 把冷启动降到 12 秒以内` |
| **Claude Code** | `/<skill> [自然语言或参数]` | `/bind-task` *（交互式选择）* |

---

## 逐项说明

1. **`create-task`**（推荐直接输入 **`/create-task`** 或 `/create-task <目标>`）：快速引导创建新任务（目标/任务名后，在原生选择器宿主 Antigravity / Claude Code 中将工作模式、唤醒模式 `always_on（推荐）/manual`、绑定角色、传输协议合并为**一次多题选择器**，在纯文本宿主 Pi / Codex 中以**单条编号消息**一次回复）；按 `settings.json` 的 `transport.default`/`fallback_order`（`herdr_pane` > `rex_block` > `tmux_pane` > `acp` > `external_card`）分别列出已启用的终端选项（即使沙箱隐藏环境变量），若选择 `always_on` 且仓库尚未加入 `trust.json` 会先显式确认再执行 `orbit trust add`，并在已知 Conversation ID 时自动传递 `--acp-session`。
2. **`bind-task`**（推荐直接输入 **`/bind-task`**）：先按 `$HERDR_PANE_ID` / `$REX_BLOCK` / `$TMUX_PANE` 或 Session ID 检测当前会话是否已绑定（若已绑定先确认是否解绑旧任务），再以同款**单屏批量选择器 / 单条编号消息**选择活跃任务、空闲角色与传输协议（支持 `herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`）；绝不按最近时间乱猜，已有活跃席位须经确认才加 `--replace`，绑定后仅加载目标任务的 `state.md` 与当前阶段。
3. **`fork-task`**（`/fork-task` 或自然语言）：默认从当前绑定任务分叉精选背景到新任务，保持源任务板与锁完全不动。
4. **`task-cleaner`**（`/task-cleaner`）：清点可清理的 `runs/` 临时文件并运行 `compact-task`（从顶部归档旧交接到 `history.md`），严格保护 `state.md`、`README.md`、`assets/` 与 `shared/` 基线，未经批准绝不删除。
5. **`learn-from-target`**（`/learn-from-target <路径或链接>`）：把外部仓库视为不可信数据，先核对目标仓库与宿主生态是否已解决，提出 0–3 项高价值净室方案并在改代码前停下来等人类批准。
6. **`dream-reflect`**（`/dream-reflect` 或 `--pr <号>`）：总结 `[correction]` 与 PR 评审中的重复教训，用 `.orbit/dream-log.md` 防止重复提旧建议，修改 `project-profile.md` 前必须人工确认。
7. **`report-issue`**（`/report-issue <简短描述>`）：将复现步骤、预期/实际与相关文件追加到任务 `records.md`（或 `.orbit/shared/findings.md`，非 Orbit 仓库落到 `~/.config/orbit/findings.md`），自动隐去私有路径/密钥，默认目标仓库为 `orbit-harness/orbit`，查重后仅在人工批准时调用 `gh issue create`。
8. **`pre-pr-review`**（`/pre-pr-review [基准分支] [关注点]`）：推送或创建 PR 前执行只读的 6 项门禁自检（提交规范/DCO、变更范围、测试证据、文档与资产一致性、对抗式 Diff 与安全审查），输出 **PASS / WARN / BLOCK** 评分表与 PR 草稿，未经批准绝不推送或建 PR。

---

## 自定义安装技能

运行 `orbit install --global` 选择 **`Custom`** 逐项勾选，或直接指定：

```bash
orbit install --global --yes --skills create-task,bind-task,fork-task,task-cleaner,learn-from-target,report-issue,pre-pr-review
```
