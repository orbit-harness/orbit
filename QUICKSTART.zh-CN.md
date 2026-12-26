# Orbit 快速上手指南

[English](QUICKSTART.md) | [简体中文](QUICKSTART.zh-CN.md) | [README](README.zh-CN.md) | [安装手册](INSTALL.md) | [TUI 指南](docs/guides/tui.md) | [ACP Always-On](docs/guides/acp-always-on.md) | [实战示例](examples/README.md)

5 分钟跑通 **Orbit v0.3.3**——单二进制 CLI、原生 4 标签 `orbit tui` 终端驾驶舱、分档模型协同，以及可选的 ACP `always-on` 自动唤醒。

---

## 第 1 步 — 安装并初始化仓库（1 分钟）

```bash
# 1. 安装单二进制 orbit CLI（macOS / Linux，自动校验 SHA256SUMS）：
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.3
# 或：brew install orbit-harness/tap/orbit   |   cargo binstall orbit-cli

# 2. 运行交互式中英文安装向导（语言选择 -> 档位/多选技能 -> 自动探测 Harness -> UI 模式）：
orbit install --global
# 无人值守快捷命令：orbit install --global --yes --profile full

# 3. 在目标仓库中 1 秒初始化（自动识别 Git worktree）：
cd /path/to/your-repo
orbit init                           # 如需纯 Python 兜底，可附加 --vendor
```

按 Harness 重载规则与技能（**Pi：** `/reload` + `/trust`；**Antigravity：** `/skills reload`；**Codex CLI / Claude Code：** 新开会话），然后**新开一个会话**开展正式开发，避免安装对话污染上下文。

---

## 第 2 步 — 60 秒心智模型

Orbit 用本地纯 Markdown / JSONL 持久化项目状态，每次只加载**你选中的那一个任务**：

| 核心概念 | 是什么 | 放在哪里 |
|---|---|---|
| **Task（任务）** | 聚合目录：总览、实时状态板、阶段计划、耐久产物与运行日志。 | `.orbit/tasks/<id>/README.md` 与 `.orbit/tasks/<id>/state.md` |
| **Stage（阶段）** | 多步骤任务的详细计划与审阅结论（小任务或 `solo` 可省略）。 | `.orbit/tasks/<id>/stages/NN_*.md` |
| **Cowork（默认）vs Solo** | **Cowork：** `Planner` + `Executor`（+ 可选 `Reviewer`）。<br>**Solo（按需）：** 单会话端到端负责整个任务。 | 记录在 `state.md` 的 `Mode: cowork` 或 `Mode: solo` |
| **Shared & Claims** | GPU / 端口 / 工作区原子互斥锁 + 可复用评测脚本与基线。 | `.orbit/shared/README.md`（`orbit claim` / `coord.py`） |

---

## 第 3 步 — 日常核心工作流

### A. Solo 单会话任务（零角色仪式感）

```text
开启一个 solo 任务 `fix_retry_timeout`，把 HTTP 重试超时上限设为 3 秒并补回归测试。
```

*（随时可用 `/create-task` 创建或 `/bind-task fix_retry_timeout solo` 直接接续。）* 自动写入 `Mode: solo`，照常记录里程碑与 `orbit claim` 资源锁，任务变复杂时随时可升级为 `cowork`。

### B. 双会话分档模型协同（Cowork，适合复杂改动 / GPU 实验）

> **推荐模型分档搭配（质量、速度与成本兼得）：**
> - **Planner → 高推理 / 高思考档位模型：** 负责范围、架构、核心/复杂代码、Planner 自有验收测试，并对 Executor 的结论保持审慎（亲自核对真实代码 diff 与原始日志）。
> - **Executor → 更快、低成本 / 低思考档位模型：** 执行边界清晰的子任务、在 `runs/` 下迭代测试/压测循环并回报原始证据。
> - **Reviewer（可选）：** 独立第二模型复核高风险 diff。

1. **终端 A（Planner）：** `以 Planner 身份创建任务 startup_latency，将冷启动耗时降到 12 秒以内。` → 对齐方案、补充验收测试并执行 `orbit handoff`。
2. **终端 B（Executor）：** `/bind-task startup_latency executor` *（Codex 用 `$bind-task`）* → 只读 `tasks/startup_latency/state.md`（及当前阶段），用 `orbit claim` 锁卡、跑实验并回报（`State: review`）。
3. **终端 A（Planner）：** 亲自核对代码 diff 与原始日志，整理 `tasks/startup_latency/README.md`，确认锁已释放后关闭任务。

### C. 无缝断点续做与跨 Harness 接力

上下文快满或切换模型/工具时，两行接续：

```bash
orbit status --format text
# （独立 Python 兜底：python3 .orbit/tools/coord.py status --format text）
```

```text
/bind-task startup_latency planner
```

---

## 第 4 步 — 启动原生终端驾驶舱（`orbit tui`）

在任意接入仓库运行 `orbit tui`（纯 Rust Ratatui 实现，无需 Neovim，天然兼容 SSH 与 tmux）：

```bash
orbit tui                       # 默认主题自适应终端（--theme gray|dark|light）
orbit tui --ascii               # 纯 ASCII 边框与符号（极简终端 / 兼容环境）
ORBIT_LANG=zh orbit tui         # 切换中文界面（或在 orbit install --global 首次向导中永久选择中文）
```

- **`1 看板（Board）`** — 左侧任务/阶段导航（含实时阶段进度）、Markdown 渲染正文、实时角色席位状态（自动同步 `working`/`idle`）、待处理决策卡（`a` 应答）与 `l` 实时日志分屏。
- **`2 实时（Live）`** — 实时查看 ACP 执行流：支持 `Single` / `Merged`（`m`）、全局显隐 `[THOUGHT]`（`v`）、工具调用折叠（`t`）、自动滚底（`f` / `End`）及行内 `[PERM]` 权限审批（`a` / `y` / `n`）。
- **`3 文件（Files）`** — 默认折叠的 Git 状态文件树 + Markdown 渲染预览（`r` 切换源码、`f` 模糊搜、`F` 全文搜、`V` 后按 `h` 将选中代码行引用到交接中）。
- **`4 差异（Diff）`** — 并排 Diff（`v` 切换）+ 可点击 6 层视图栏（`Unstaged` / `Staged` / `Local` / `Unpushed` / `Branch` / `History`）与 hunk 跳转（`]c` / `[c`）。
- **全局快捷键：** `h` 交接 · `D` 记录决策 · `S` 改状态 · `p` 复制接力提示词（OSC 52）· `T` 切换主题 · `Ctrl-P` 命令面板 · `?` 帮助 · `q` 退出。

完整按键与用法见 [TUI 指南](docs/guides/tui.md)。

---

## 第 5 步 — 按需开启 ACP Always-On 自动唤醒

希望 Planner ↔ Executor 交接时自动唤醒对方会话（且不依赖 `tmux`）：

```bash
orbit acp list --format text                         # 查看 14 个支持的 ACP v1 Harness
orbit acp use antigravity pi --format text           # 保存你常用的默认 ACP Harness
orbit acp doctor --format text                       # 零 Token 探测本地 ACP 适配器能力
orbit trust add --root .                             # 显式信任当前仓库以启用 always-on
orbit bind --task startup_latency --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --replace
orbit mode --task startup_latency --by planner --execution always_on --acp-permissions workspace_auto
orbit daemon start --background --root .             # 后台守护进程：驱动唤醒并实时推流到 Live 标签
```

> **当前限制说明：** ACP 唤醒在后台无头执行，并将过程实时推送到 `orbit tui` 的 `2 实时` 标签供查看与 `[PERM]` 审批；当你需要与该 Agent 进行直接交互对话时，请重新进入该 Agent 自身会话（例如 `agy --resume <session_id>` 或 `pi --session <id>`）。

完整配置见 [ACP Always-On 指南](docs/guides/acp-always-on.md) 与 [配置文件说明](docs/reference/configuration.md)。

---

## 第 6 步 — 全部按需技能

通过 `orbit install --global` 选择需要的技能（完整说明见 [skills/README.md](skills/README.md) 与 [docs/guides/skills.md](docs/guides/skills.md)）：

| 技能 | Pi | Antigravity / Claude | Codex CLI | 用途 |
|---|---|---|---|---|
| `create-task` | `/skill:create-task` | `/create-task` | `$create-task` | 通过自然语言或交互问答快速创建新任务 |
| `bind-task` | `/skill:bind-task` | `/bind-task` | `$bind-task` | 将当前会话绑定到已有任务与角色（ACP 优先） |
| `fork-task` | `/skill:fork-task` | `/fork-task` | `$fork-task` | 无损分叉并行实验或备选思路，原任务板不变 |
| `task-cleaner` | `/skill:task-cleaner` | `/task-cleaner` | `$task-cleaner` | 显式清理临时 `runs/` 并执行 `compact-task` 压缩看板 |
| `learn-from-target` | `/skill:learn-from-target` | `/learn-from-target` | `$learn-from-target` | 方案先行地借鉴外部仓库/技能（可独立使用） |
| `dream-reflect` | `/skill:dream-reflect` | `/dream-reflect` | `$dream-reflect` | 基于历史 `[correction]` 与 PR 评审做循证反思 |
| `report-issue` | `/skill:report-issue` | `/report-issue` | `$report-issue` | 结构化记录 Bug/优化点到本地，并可经确认提 GitHub Issue |
| `pre-pr-review` | `/skill:pre-pr-review` | `/pre-pr-review` | `$pre-pr-review` | 推送或创建 PR 前执行只读 6 门禁自检 |

*跨任务状态总览（含 `[STALE?]` 锁提示）：`orbit status --format text` 或 `python3 .orbit/tools/coord.py status --format text`；归档超长交接日志：`python3 .orbit/tools/coord.py compact-task --task <id>`。*

---

## 五个常见避坑指南（Do / Don't）

| 不要这样（Don't） | 建议这样（Do） |
|---|---|
| 任务指代模糊，任由 Agent 猜最近改过的任务板。 | 明确点名任务 ID，或用 `/bind-task` 选择（也可纯讨论）。 |
| 手改 `shared/README.md` 锁表或删除 `.orbit/.locks/*.lock`。 | 一律使用 `orbit claim`/`release`（或 `coord.py`）加 `--pid`/`--ttl` 获取 `[STALE?]` 提示；锁文件需长期保留。 |
| 哪怕单个任务也默认新建 Git worktree。 | 单目标工作留在当前 checkout；仅当并行修改冲突时建 worktree（`orbit worktree`）。 |
| 把两个不相关目标或两个 Planner 塞进同一任务板。 | 每个任务保持单一 Planner，并行思路或分支调研用 `/fork-task`。 |
| 忘记授权 `trust.json` 就开启 `always-on`。 | 先显式执行 `orbit trust add --root .`，并在 `orbit tui` 的 `2 实时` 标签实时监控唤醒过程。 |

---

## 下一步阅读

- [典型用例](docs/guides/use-cases.md) · [TUI 指南](docs/guides/tui.md) · [ACP Always-On](docs/guides/acp-always-on.md) · [技能详解](docs/guides/skills.md)
- 完整双任务实战示例：[examples/README.md](examples/README.md) · 工作流手册：[orbit/WORKFLOW.md](orbit/WORKFLOW.md) · 扩展协议：[orbit/PROTOCOL.md](orbit/PROTOCOL.md)
