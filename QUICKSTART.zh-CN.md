# orbit 快速上手指南

[English](QUICKSTART.md) | [简体中文](QUICKSTART.zh-CN.md) | [中文 README](README.zh-CN.md) | [多任务实战示例](examples/README.md)

一份 5 分钟读完的日常使用指南——帮你快速建立核心概念、掌握常用指令与模型搭配策略，并避开最常见的坑。

---

## 1. 60 秒建立核心心智模型

`orbit` 把项目协作状态沉淀在纯 Markdown 文件中，每次会话**只加载你选中的单个任务**，保持极低上下文开销：

| 核心概念 | 含义 | 存放位置 |
|---|---|---|
| **Task（任务）** | 聚合在单个目录下的任务空间，含进展总览、实时状态、阶段文档与运行产物。 | `.orbit/tasks/<id>/README.md`（总览与关键产物）<br>`.orbit/tasks/<id>/state.md`（实时任务板） |
| **Stage（阶段）** | 多步骤任务的可选阶段计划、审阅结论与关键产物清单；小型或 `solo` 任务直接跳过即可。 | `.orbit/tasks/<id>/stages/NN_*.md` |
| **Cowork（默认）vs Solo** | **Cowork：** 跨会话/跨模型的 `Planner` + `Executor`（+ 可选 `Reviewer`）协同。<br>**Solo（按需）：** 单会话端到端负责，不拆分角色，仍保留可追踪的任务板。 | `state.md` 中的 `Mode: cowork` 或 `Mode: solo` |
| **Shared 与 Claims** | 跨并行会话对共享 GPU、TCP 端口或目录的互斥锁，以及跨任务复用的评测脚本与基线。 | `.orbit/shared/README.md`（由 `coord.py` 原子管理）及 `shared/{scripts,baselines}/` |

---

## 2. 安装并开启新会话

1. **接入目标项目：** 在目标仓库中打开你的编码 Agent（`Pi`、`Antigravity`、`Codex CLI` 或 `Claude Code`），直接复制发送 [中文 README 中的安装提示词](README.zh-CN.md#直接复制给你的-agent安装)。
2. **按需重载技能与规则：**
   - **Pi：** 执行 `/reload`（如提示授权请按需 `/trust` 或 `--approve`）
   - **Antigravity：** 执行 `/skills reload`（CLI）或在 **Customizations** 中刷新（App/IDE）
   - **Codex CLI / Claude Code：** 新开一个会话即可自动生效
3. **强烈建议新开一个会话开始正式工作：** 这样上下文干净无安装过程噪音，同时确保新安装的路由规则与技能已完整加载。

---

## 3. 六种高频日常工作流

### 场景 A — Solo 单会话任务（零角色仪式感）

适合聚焦的 Bug 修复、中小型需求或快速实验：不需要拆出 Planner 与 Executor，但仍希望保留执行轨迹、关键决策与 `coord.py` 资源互斥保护。

**你只需输入：**

```text
新建一个 solo 任务 `fix_retry_timeout`，把 HTTP 重试超时上限设为 3s 并补一个回归测试。
```

*（如要接续已有 solo 任务，直接输入 `/task fix_retry_timeout solo`。）*

**会发生什么：**
- Agent 创建带 `Mode: solo` 与 `Owner: solo/<session>` 的精简任务板（无多余 `Executors` 拆分，也无需额外 stage 文件）。
- 按关键节点记录里程碑和自检结果；如使用共享 GPU/端口，依然通过 `coord.py claim` 互斥占锁。
- 如果任务后续变大，随时可升级为 `cowork` 模式或用 `/fork-task` 分叉。

---

### 场景 B — Cowork 双会话协同（复杂研发 / GPU 实验默认模式）

适合底层开发、性能优化或长耗时测试压测——把“高阶思考规划”与“高频执行验证”拆开，兼顾质量、速度与成本。

> **推荐模型分档搭配（发挥 orbit 最大优势）：**
> - **Planner → 高推理能力模型 + 高思考档位**（如高思考档位的 Gemini / Claude Opus / Codex 推理系列）：预设 Executor 理解与编码能力较弱——与你共创架构与计划、亲自编写核心/复杂代码、设定 Planner 验收测试、发布无歧义的可执行任务，并对 Executor 的结论保持审慎，亲自核查实际代码 diff 与原始测试/压测输出后再验收。
> - **Executor → 更快、更低成本的模型或低思考档位**（如 DeepSeek / GLM / Flash 或低思考模式）：承接边界清晰的子任务，低成本高速度跑迭代修复、测试与压测，并回传日志与指标。
> - **Reviewer（可选）→ 独立的第二模型**，用于交叉审阅高风险 diff 或核心代码。
>
> 角色完全与 Harness 解耦——例如在 Antigravity / Claude Code 里跑 Planner，同时在 Codex CLI / Pi 里跑 Executor，两边无缝共享同一份 `.orbit/` 状态。

**第 1 步 — 终端 A（Planner）：**

```text
作为 Planner 启动任务 `startup_latency`，目标是在不修改 checkpoint 格式的前提下将冷启动加载时间降到 12s 以内。
```

Planner 与你对齐方案、按需实现核心改动、补充并验证验收测试，然后通过 `coord.py handoff --print-prompt` 发布给 Executor。

**第 2 步 — 终端 B（Executor）：**

```text
/task startup_latency executor
```

*（Codex CLI 中使用 `$task`。）* Executor 默认**只读取** `tasks/startup_latency/state.md`（及当前活跃阶段），用 `coord.py claim` 原子申请 GPU/端口，在 `tasks/startup_latency/runs/` 下跑完测试压测后释放锁，并将指标与完整产物路径回交（`State: review`）。

**第 3 步 — 终端 A（Planner）：**
让 Planner 对 Executor 的结论保持审慎，亲自核对实际代码 diff、验收测试与原始输出（而非轻信交接摘要），确认无误后再验收通过（或打回返工），沉淀 `.orbit/tasks/startup_latency/README.md`，并执行 `coord.py close-task`。

---

### 场景 C — 无缝断点续做（跨会话 / 跨 Harness 接力）

上下文快满了、会话崩溃了，或者想换一个模型/工具继续做？

1. 新开一个会话，先用只读面板一眼看清全局状态：
   ```bash
   python3 .orbit/tools/coord.py status --format text
   ```
2. 将新会话绑定到目标任务：
   ```text
   /task startup_latency planner
   ```
   *（solo 任务则用 `/task fix_retry_timeout solo`。）*

由于任务板完整记录了当前 `State`、`Next` 下一步动作、关键 `Decisions`、已测代码版本和证据日志路径，新会话绑定后即可立刻续做，无需重新交代历史上下文。

---

### 场景 D — 干净地分叉任务（`/fork-task`）

做到一半发现独立的新 Bug、想试一条有风险的替代路线，或想让第二个 Planner 并行探索，同时不想弄脏正在收敛的原任务？

```text
/fork-task startup_latency startup_latency_async "原型验证异步预取方案，不改动主加载器任务"
```

- 底层调用 `coord.py fork-task`，继承工作区信息与提炼后的基线上下文（可选 `--copy-decisions` 带入约束）。
- **原任务板、原 `README.md` 及原任务的活跃资源声明保持字节级完全不变。**

---

### 场景 E — 安全收尾与显式清理

1. **关闭任务（长周期迭代注意定期整理）：** 在 `.orbit/tasks/<id>/README.md` 补全验收结论、复现命令与产物去留处置，确认释放所有资源声明后，由 Planner/Owner 执行 `coord.py close-task`。在跨多轮 Sprint 的长任务中，若 `handoff` 提示任务板过长，可运行 `coord.py compact-task --task <id>` 将较早的交接日志无损归档到 `history.md`；建议每 3–5 个阶段安排一次重构/整合阶段（或 `close-task` + `/fork-task`）保持架构与测试耗时健康。
2. **显式清理运行产物：** 需要释放 `tasks/<id>/runs/` 磁盘空间时，手动调用：
   ```text
   /task-cleaner task startup_latency
   ```
   仅清理低风险的过期/失败产物，始终保护 `shared/` 中登记的公共评测脚本、黄金基线与 `.orbit/tasks/<id>/README.md` 长期归档。

---

### 场景 F — 多任务可视化巡检与代码 Diff 审阅（`orbit-ui`）

在 SSH 终端里并行跑了多个任务或 Agent，想在一个界面里集中看任务板、追 `runs/*.log` 日志并审阅代码 Diff？

1. **首次安装（通过 `NVIM_APPNAME=orbit` 彻底隔离，不影响个人 Neovim）：**
   ```bash
   /path/to/orbit/ui/orbit-ui/bin/orbit-ui --install
   orbit-ui --sync
   # 可选：生成 ~/.config/orbit/config.toml 自定义默认配置
   orbit-ui --init-config
   ```
2. **在任意已接入 orbit 的项目根目录启动：**
   ```bash
   orbit-ui                 # 在 tmux >= 3.2 中也可使用 `orbit-ui --popup`
   ```
3. **阅读优先（Viewer-First）高效巡检：**
   - **左侧栏：** 优先查看 **Needs you**（`blocked` / `review`）待处理任务，按 `<CR>` 或 `<Space>` 折叠/展开任务目录与 `stages/`，按 `l` 在底部打开最新 `runs/*.log` 自动追踪。
   - **顶栏切换（任意面板按 `1` / `2` / `3` 或 `<Space>1/2/3`）：** 一键切换 **`[Board]`**（渲染后 Markdown）、**`[Files]`**（左侧全仓库文件树，附带 `M`/`?` Git 标记，`f` 模糊找文件、`F` 搜索）与 **`[Diff]`**（`diffview.nvim` 并排代码 Diff，默认折叠未改动上下文仅聚焦变更块——按 `z` 切换全文件、` ]c`/`[c` 跳转变更块）。
   - **快捷动作：** 按 `h` 弹出 Markdown 框提交 `handoff`，按 `p` 通过 OSC 52 一键复制接力提示词，按 `<Ctrl-p>` 呼出全局命令面板，按 `q` 随时干净退出。

---

## 4. 常用命令速查表

| 目的 | Pi | Antigravity | Codex CLI | Claude Code |
|---|---|---|---|---|
| 绑定任务与角色 / Solo | `/task [id] [role\|solo]` | `/task [id] [role\|solo]` | `$task` | `/task [id] [role\|solo]` |
| 干净分叉新任务 | `/skill:fork-task` | `/fork-task` | `$fork-task` | `/fork-task` |
| 显式清理运行产物与压缩日志 | `/skill:task-cleaner` | `/task-cleaner` | `$task-cleaner` | `/task-cleaner` |
| 学习外部技能/仓库并适配当前项目 | `/skill:learn-from-target` | `/learn-from-target` | `$learn-from-target` | `/learn-from-target` |
| 循证反思任务纠偏与 PR 评审 | `/skill:dream-reflect` | `/dream-reflect` | `$dream-reflect` | `/dream-reflect` |
| 安全审计并更新 Orbit | `/skill:update-orbit` | `/update-orbit` | `$update-orbit` | `/update-orbit` |
| 查看全局任务与资源锁面板（含 `[STALE?]` 过期提示） | `python3 .orbit/tools/coord.py status --format text` | 同左 | 同左 | 同左 |
| 无损归档较早的交接记录 | `python3 .orbit/tools/coord.py compact-task --task <id>` | 同左 | 同左 | 同左 |
| 启动隔离式 Neovim 终端驾驶舱（`orbit-ui`） | `orbit-ui`（`tmux >= 3.2` 中可用 `orbit-ui --popup`） | 同左 | 同左 | 同左 |

---

## 5. 五个常见避坑指南（Do / Don't）

| 不要这样（Don't） | 建议这样（Do） |
|---|---|
| 任务不明确时放任 Agent 猜测“最近改过的那个任务”。 | 明确说出任务名，或用 `/task` 从已有任务中选择（或明确进入仅讨论模式）。 |
| 手动编辑 `shared/README.md` 里的 Claims 表格，或删除 `.orbit/.locks/*.lock`。 | 始终用 `coord.py claim` / `annotate` / `release`（建议附带 `--pid` / `--ttl`，方便 `coord.py status` 标出 `[STALE?]`）；锁文件按设计应长期保留。 |
| 每开一个任务就默认新建 Git worktree。 | 单目标工作默认留在当前 checkout；仅当并行编辑冲突或明确需要时再建 worktree（注意 editable `.venv` 不会在 worktree 间隔离）。 |
| 把两个不相关目标或两个 Planner 塞进同一张任务板。 | 保持单任务单 Planner，并行规划或分叉实验请用 `/fork-task` 或新建任务。 |
| 以为在 `orbit` 仓库里 `git pull` 就会自动更新目标项目。 | 目标项目是独立本地拷贝，请运行 `/update-orbit`（老安装可使用 [更新提示词](README.zh-CN.md#更新已有安装)）做对比合并，保护本地改动与实时任务板。 |

---

## 下一步阅读

- 查看完整双任务实战样例（含真实填充的板子与日志）：[examples/README.md](examples/README.md)
- 查阅完整工作流规则手册：[orbit/WORKFLOW.md](orbit/WORKFLOW.md)
- 查看 `coord.py` 全量参数与退出码说明：[orbit/tools/README.md](orbit/tools/README.md)
