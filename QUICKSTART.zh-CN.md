# Orbit 快速上手指南

[English](QUICKSTART.md) | [简体中文](QUICKSTART.zh-CN.md) | [README](README.zh-CN.md) | [安装手册](INSTALL.md) | [实战示例](examples/README.md)

5 分钟模块化上手路径——先用 **`orbit/` 核心**跑起来，再按需叠加 **`skills/`** 和 **`ui/orbit-ui/`**。

---

## 第 1 步 — 先装 `orbit/` 核心（3 分钟）

### 60 秒心智模型

Orbit 用纯 Markdown 持久化项目状态，每次只加载**你选中的那一个任务**：

| 核心概念 | 是什么 | 放在哪里 |
|---|---|---|
| **Task（任务）** | 聚合目录：总览、实时状态板、阶段计划、耐久产物与运行日志。 | `.orbit/tasks/<id>/README.md` 与 `.orbit/tasks/<id>/state.md` |
| **Stage（阶段）** | 多步骤任务的详细计划与审阅结论（小任务或 `solo` 可省略）。 | `.orbit/tasks/<id>/stages/NN_*.md` |
| **Cowork（默认）vs Solo** | **Cowork：** `Planner` + `Executor`（+ 可选 `Reviewer`）。<br>**Solo（按需）：** 单会话端到端负责整个任务。 | 记录在 `state.md` 的 `Mode: cowork` 或 `Mode: solo` |
| **Shared & Claims** | GPU / 端口 / 工作区原子互斥锁 + 可复用评测脚本与基线。 | `.orbit/shared/README.md`（`coord.py` 锁表） |

### 安装并开启新会话

1. 把 [README.zh-CN.md](README.zh-CN.md#首次安装) 中的安装提示词复制给你的 Agent（可选 `core-only` 或 `core + 自选技能`）。
2. 按 Harness 重载规则/技能（**Pi：** `/reload` + `/trust`；**Antigravity：** `/skills reload`；**Codex CLI / Claude Code：** 新开会话）。
3. **新开一个会话**开展正式开发，保证上下文干净且新路由/技能已生效。

### 日常核心用法

#### A. Solo 单会话任务（零角色仪式感）

```text
开启一个 solo 任务 `fix_retry_timeout`，把 HTTP 重试超时上限设为 3 秒并补回归测试。
```

*（后续可用 `/task fix_retry_timeout solo` 直接接续。）* 自动写入 `Mode: solo`，照常记录里程碑与 `coord.py claim` 锁，任务变复杂时随时可升级为 `cowork`。

#### B. 双会话分档模型协同（Cowork，适合复杂改动 / GPU 实验）

> **推荐模型分档搭配（质量、速度与成本兼得）：**
> - **Planner → 高推理 / 高思考档位模型：** 负责范围、架构、核心/复杂代码、Planner 自有验收测试，并对 Executor 的结论保持审慎（亲自核对真实代码 diff 与原始日志）。
> - **Executor → 更快、低成本 / 低思考档位模型：** 执行边界清晰的子任务、在 `runs/` 下迭代测试/压测循环并回报原始证据。
> - **Reviewer（可选）：** 独立第二模型复核高风险 diff。

1. **终端 A（Planner）：** `以 Planner 身份创建任务 startup_latency，将冷启动耗时降到 12 秒以内。` → 对齐方案、补充验收测试并执行 `coord.py handoff --print-prompt`。
2. **终端 B（Executor）：** `/task startup_latency executor` *（Codex 用 `$task`）* → 只读 `tasks/startup_latency/state.md`（及当前阶段），用 `coord.py claim` 锁卡、跑实验并回报（`State: review`）。
3. **终端 A（Planner）：** 亲自核对代码 diff 与原始日志，整理 `tasks/startup_latency/README.md`，确认锁已释放后执行 `coord.py close-task`。

#### C. 无缝断点续做与跨 Harness 接力

上下文快满或切换模型/工具时，两行接续：

```bash
python3 .orbit/tools/coord.py status --format text
```

```text
/task startup_latency planner
```

---

## 第 2 步 — 按需叠加技能插件（`skills/`，可选）

只拷贝你需要的技能（完整目录见 [skills/README.md](skills/README.md)，`coord.py install-diff` 仅追踪已选技能）：

- **核心生命周期（依赖 `orbit/`）：**
  - `/fork-task <src> <new> "<goal>"` — 分叉并行实验或备选思路，原任务板与锁保持字节级不变。
  - `/task-cleaner task <id>` — 显式清理低风险临时 `runs/` 产物并无损压缩超长交接日志（`coord.py compact-task`），保护 `shared/` 基线与 `README.md`/`assets/`。
  - `/update-orbit [source]` — 轻量代理技能，安全审计并更新 Orbit（或无损迁移旧版 Blueberry `.coworkers/` → `.orbit/`）。
- **独立 / 增强技能：**
  - `/learn-from-target <targetA> [targetB]` — 方案先行、必要性把关，结合 `.orbit/project-profile.md` 提炼外部项目/技能能力（也可脱离 `.orbit/` 独立使用）。
  - `/dream-reflect [task_ids|--pr <num>]` — 基于任务 `[correction]` 与可选 PR 评审意见进行循证反思，通过 `.orbit/dream-log.md` 防止重复骚扰。

### 跨 Harness 常用命令速查

| 场景 | Pi | Antigravity | Codex CLI | Claude Code |
|---|---|---|---|---|
| 绑定任务与角色/solo | `/task [id] [role\|solo]` | `/task [id] [role\|solo]` | `$task` | `/task [id] [role\|solo]` |
| 无损分叉新任务 | `/skill:fork-task` | `/fork-task` | `$fork-task` | `/fork-task` |
| 清理 `runs/` 与压缩看板 | `/skill:task-cleaner` | `/task-cleaner` | `$task-cleaner` | `/task-cleaner` |
| 借鉴外部技能/仓库 | `/skill:learn-from-target` | `/learn-from-target` | `$learn-from-target` | `/learn-from-target` |
| 反思历史纠偏与 PR 评审 | `/skill:dream-reflect` | `/dream-reflect` | `$dream-reflect` | `/dream-reflect` |
| 审计并更新 Orbit | `/skill:update-orbit` | `/update-orbit` | `$update-orbit` | `/update-orbit` |
| 跨任务状态总览（含 `[STALE?]` 提示） | `python3 .orbit/tools/coord.py status --format text` | 同左 | 同左 | 同左 |
| 无损归档超长交接日志 | `python3 .orbit/tools/coord.py compact-task --task <id>` | 同左 | 同左 | 同左 |
| 启动隔离终端面板（`orbit-ui`） | `orbit-ui`（或 `orbit-ui --popup`） | 同左 | 同左 | 同左 |

---

## 第 3 步 — 按需叠加终端驾驶舱（`ui/orbit-ui/`，可选）

SSH 下同时盯着多个并行 Agent？安装零污染 Neovim `0.10+` 终端面板（[ui/orbit-ui/README.md](ui/orbit-ui/README.md)，通过 `NVIM_APPNAME=orbit` 完全隔离）：

```bash
/path/to/orbit/ui/orbit-ui/bin/orbit-ui --install   # 可加 --name orbit 自定义短命令
orbit-ui --sync                                     # 一次性确定性安装锁定插件
orbit-ui --init-config                              # 可选生成 ~/.config/orbit/config.toml
```

在任意接入项目中运行 `orbit-ui`（或在 `tmux >= 3.2` 中运行 `orbit-ui --popup`）：
- 按 **`1` / `2` / `3`** 切换 **`[Board]`**（渲染看板）、**`[Files]`**（项目文件树，`f` 模糊搜、`F` 全文搜）、**`[Diff]`**（并排 diff，`z` 切换全文）。
- 按 **`l`** 实时追踪 `runs/*.log`，**`h`** 弹窗提交 CAS 安全 `handoff`，**`p`** 通过 OSC 52 复制接力提示词，**`<Ctrl-p>`** 打开命令面板，**`?`** 查看帮助，**`q`** 退出。

---

## 五个常见避坑指南（Do / Don't）

| 不要这样（Don't） | 建议这样（Do） |
|---|---|
| 任务指代模糊，任由 Agent 猜最近改过的任务板。 | 明确点名任务 ID，或用 `/task` 选择（也可纯讨论）。 |
| 手改 `shared/README.md` 锁表或删除 `.orbit/.locks/*.lock`。 | 一律使用 `coord.py claim`/`annotate`/`release`（附 `--pid`/`--ttl` 获取 `[STALE?]` 提示）；锁文件需长期保留。 |
| 哪怕单个任务也默认新建 Git worktree。 | 单目标工作留在当前 checkout；仅当并行修改冲突时建 worktree。 |
| 把两个不相关目标或两个 Planner 塞进同一任务板。 | 每个任务保持单一 Planner，并行思路或分支调研用 `/fork-task`。 |
| 以为在 `orbit` 克隆目录 `git pull` 就会自动更新接入项目。 | 运行 `/update-orbit`（或 [更新提示词](README.zh-CN.md#更新已有安装)）安全合并并保留本地定制。 |

---

## 下一步阅读

- 完整双任务实战示例：[examples/README.md](examples/README.md)
- 按需工作流手册：[orbit/WORKFLOW.md](orbit/WORKFLOW.md) · Helper CLI：[orbit/tools/README.md](orbit/tools/README.md) · 扩展协议：[orbit/PROTOCOL.md](orbit/PROTOCOL.md)
