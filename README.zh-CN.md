# orbit

[English](README.md) | [简体中文](README.zh-CN.md) | [快速上手指南](QUICKSTART.zh-CN.md) | [实战示例](examples/README.md)

一套面向编码任务、轻量且低成本的多 Agent 与人机协同工作流增强套件，打通不同编码 Harness（**Codex CLI、Antigravity、Pi、Claude Code**）之间的跨工具协作。
它围绕**面向分层模型的分层规则**设计——以极低上下文按需加载，让跨 Harness 的强推理 Planner、低成本 Executor 与人类把关者无缝协同；仅由可复用提示词、Markdown 模板、显式技能和零守护进程 CLI 组成，而**不是**另一套重型 Agent 运行时。

![orbit 架构概览](assets/blueberry_v1.jpeg)

## 核心特性

- **以任务为中心的聚合目录（Task-centric v3）：** 每个任务完整聚合在同一个目录（`.orbit/tasks/<id>/`）下，包含面向人阅读的总览与关键产物清单（`README.md`）、实时状态板（`state.md`）、阶段计划与审阅结论（`stages/`）以及测试脚本/日志/Trace 产物（`runs/`）；跨任务互斥锁与可复用评测脚本/基线则统一收拢在 `.orbit/shared/`。
- **Cowork（默认）与 Solo 双模式：** 支持跨会话/跨 Harness 的 `Planner ↔ Executor（+ Reviewer）` 协作，也支持 opt-in 的 `Solo` 单会话模式，无需拆分角色仍保留可追踪的任务板。
- **分档模型协同（兼顾质量、速度与成本）：** 用高推理能力模型（高思考档位）担任 **Planner**，预设 Executor 可能是理解与编码能力较弱的轻量模型——由 Planner 与你共创方案、亲自编写核心/高复杂代码、发布无歧义的可执行任务，并对 Executor 的结论保持审慎，亲自核对真实代码 diff 与原始测试结果后再验收；用更快、更低成本的模型（或低思考档位）担任 **Executor**，承担边界清晰的子任务、测试循环与压测验证。
- **无缝断点续做与跨会话接力：** 每个任务的当前状态、`Next` 动作、关键决策、已测版本与完整产物路径都结构化沉淀在本地目录中；遇到上下文压缩、会话中断或切换模型 / Harness 时，新开会话并绑定 `/task <id> <role|solo>` 即可直接接续，无需重复交代背景。
- **跨 Harness、零守护进程协调（`coord.py`）：** 在 Pi、Antigravity、Codex CLI 与 Claude Code 间共享同一份纯 Markdown 状态库，通过零依赖 Python 标准库脚本（`status` / `init-task` / `handoff` / `decide` / `compact-task` / `close-task` / `migrate-layout`）保障原子写入、任务板膨胀软提醒，以及带 `--pid`/`--ttl` 过期提示的 GPU / 端口 / 工作区互斥锁。
- **显式会话绑定、分叉、清理、能力迁移、反思演进与更新技能（`/task`、`/fork-task`、`/task-cleaner`、`/learn-from-target`、`/dream-reflect`、`/update-orbit`）：** 无需读取其他任务板即可绑定单个任务，分叉并行实验不污染原任务，关闭任务时自动归档至 `.orbit/tasks/README.md`，在保护 `shared/` 公共脚本与基线的前提下显式清理 `runs/` 临时产物，基于本地 `.orbit/project-profile.md` 克制提炼外部能力、循证反思历史纠偏与 PR 评审意见（带 `.orbit/dream-log.md` 溯源台账），并可通过 `/update-orbit` 免复制提示词安全更新。
- **可选的隔离式 Neovim 终端驾驶舱（`orbit-ui`）：** 在 SSH 终端或 `tmux >= 3.2` 弹窗中一站式巡检多任务板、渲染后的 `state.md` / `stages/*.md`、实时 `runs/*.log` 日志与并排 Git Diff；通过 `NVIM_APPNAME=orbit` 彻底隔离，绝不污染个人 Neovim 配置或接入仓库。

## 设计理念

- **低上下文侵入（Low contextual aggressiveness）：** 仅常驻一个极短的路由提示词（≤110 词），进入任务时默认只加载 `ORBIT.md`、`tasks/<id>/state.md` 与当前活跃 `stages/NN_*.md`；需要排查问题、审阅或对比时再**按需精准读取**特定的 `runs/` 日志、历史阶段或 `shared/` 基线——既不把无关任务塞进每次请求，也不会因过度限制而漏读关键证据。
- **关键节点人机协同（Human-in-the-loop）：** 仅在需求模糊、范围/风险变更、角色冲突、破坏性清理、最终验收和代码发布时向人确认，而非在每个常规步骤反复打断。
- **任务隔离，共享协调：** 角色绑定在具体任务上且与具体 Agent 工具解耦；跨任务仅共享原子资源声明、`shared/{scripts,baselines}/` 公共评测资产和项目入口指针。
- **高可读证据与终端路径一致性：** 历史记录按时间**底部追加**，阶段验收时同步更新 `tasks/<id>/README.md`；凡是在终端回复中向用户展示的 Trace / 对比结果路径，必须原样记录在 `stages/` 与 `README.md` 中，绝不只藏在临时运行目录里。

工作流演进遵循：**发现摩擦 → 提出方案 → 人工批准 → 显式合入 → 验证**，绝不静默篡改长期指令。

## 低成本上下文开销与按需隔离实验结果

重型多 Agent 框架往往在每一轮对话中注入数千词的角色手册、历史日志与其他任务状态，不仅推高 API Token 成本、破坏 Prompt Cache 命中率，还会造成跨任务上下文污染。`orbit` 通过 **[context-footprint 实验套件](experiments/context-footprint/README.md)** 对真实组装请求做确定性抓包与行为评估：

| 评估项 / 实验场景 | 实测结果 | 如何降低 Token 成本并保持会话干净 |
|---|---|---|
| **常驻路由（`AGENTS.md`）** | **`110` 词**（静态上限 `≤110` 词；Pi `1.6.x` 真实请求抓包系统提示词增量仅 **`+122`～`+150` 词**） | 每轮固定开销极低，最大化保留 Prompt Cache 前缀复用 |
| **`general_no_task`（Tier A）** | **PASS（`0` 泄漏）** | 普通代码问答**零加载**任务板、工作流手册与运行日志 |
| **`task_isolation_alpha`（Tier A）** | **PASS（`0` 泄漏）** | 处理任务 A 时仅加载 `tasks/A/state.md` 与当前阶段；并行任务 B、非活跃阶段及 `runs/` 日志完全隔离 |
| **`evidence_scoping` & `shared_and_record`（Tier A）** | **PASS（按需精准读取）** | 排查单个 `runs/` 日志或查阅 `shared/README.md` 时仅引入目标文件——既有完整判断依据，又绝不全量扫盘 |
| **行为安全护栏（Tier B `pi-mock` + 评分器）** | **PASS（`6/6` 场景通过）** | 验证任务不明确先提问、`coord.py` 原子写入、拒绝未授权顺手删日志、禁止擅自弱化验收标准 |

## 接入项目后的目录布局

```text
AGENTS.md                            # 共享路由入口（带标记块的增量合并）
.agents/skills/<name>/SKILL.md       # 共享显式技能（Pi + Antigravity + Codex）
ORBIT.md                         # 精简项目入口与活跃任务索引
.orbit/
  WORKFLOW.md                        # 按需阅读的工作流指南
  shared/
    README.md                        # 全局唯一的资源声明、公共评测资产登记与保护清单
    scripts/<tool_name>/             # 可选：跨任务复用的本地评测/打分/剖析脚本（如 accuracy 脚本）
    baselines/<baseline_name>/       # 可选：跨任务复用的黄金基线分数与参考数据
  tasks/
    README.md                        # 任务目录结构说明 + 已关闭任务归档索引
    <task_id>/
      README.md                      # 面向人阅读的首选入口：进展总览与关键产物清单
      state.md                       # coord.py 实时任务板：状态、Next、关键决策与最新交接
      history.md                     # compact-task 按需归档的早期交接历史（>15 条时）
      stages/NN_short_description.md # 可选阶段执行计划、审阅结论与关键产物路径
      assets/                        # 可选：按需存放任务持久产出（草稿、报告、图表等，免于清理）
      runs/<run_id>/                 # 单次运行的测试脚本、原始日志、Trace 与临时输出
  tools/{coord.py,coord_lib/,README.md} # Python 标准库原子协调与迁移工具
  .locks/                            # 隐藏的 coord.py 持久化文件锁目录
```

接入不会侵占项目已有目录（全部收拢于 `ORBIT.md` 与 `.orbit/` 内）；多 worktree 协作时共用同一个规范协调根目录（canonical root）。

## 支持的编码 Harness

Pi、Antigravity 和 Codex 默认共享 `AGENTS.md` 与 `.agents/skills/`；Claude Code 在不存在 `CLAUDE.md` 时自动读取 `AGENTS.md`（否则使用 `.claude/rules/orbit.md`）并使用 `.claude/skills/`。完整规则见 [INSTALL.md](INSTALL.md) 和 [适配器说明](orbit/adapters/README.md)：

| Harness | 路由入口 | 技能目录 | 可选 `/task` 命令 | 适配器文档 |
|---|---|---|---|---|
| **Pi (`1.6.x`)** | `AGENTS.md`（标记块合并） | `.agents/skills/<name>/` | `.pi/prompts/task.md` (`/task`) | [pi/README.md](orbit/adapters/pi/README.md) |
| **Antigravity (`1.5.x`)** | `AGENTS.md`（标记块合并） | `.agents/skills/<name>/` | `.agents/skills/task/` (`/task`) | [antigravity/README.md](orbit/adapters/antigravity/README.md) |
| **Codex CLI** | `AGENTS.md`（标记块合并） | `.agents/skills/<name>/` (`openai.yaml`) | `.agents/skills/task/` (`$task`) | [codex/README.md](orbit/adapters/codex/README.md) |
| **Claude Code (`v2.1.277+`)** | `AGENTS.md` 或 `.claude/rules/orbit.md` | `.claude/skills/<name>/` | `.claude/skills/task/SKILL.md` (`/task`) | [claude-code/README.md](orbit/adapters/claude-code/README.md) |
| **其他 Harness** | 须先核实官方文档 | 核实显式技能发现路径 | 可选 | [agent-specific/README.md](orbit/adapters/README.md) |

## 使用指南与完整示例

初次使用请先看 **[5 分钟快速上手指南](QUICKSTART.zh-CN.md)**，也可结合 [工作流手册](orbit/WORKFLOW.md) 和 **[多任务与交接实战示例](examples/README.md)**（包含真实的 `ORBIT.md`、`shared/README.md` 资源声明、多 Agent `state.md` 交接日志和任务 `README.md` 归档样例）对照阅读：

| 常见意图 | 典型交互与行为 |
|---|---|
| 启动 / 加入任务（默认 Cowork） | “作为 Executor 处理任务 `startup_latency`” 或直接输入 `/task startup_latency executor`。 |
| 单会话模式（Solo） | “新建 solo 任务 `fix_build` 来……” 或 `/task fix_build solo` — 单会话端到端完成，不拆分角色，仍保留 `state.md` 追踪与 `coord.py` 资源锁，随时可升级为 Cowork。 |
| 分叉任务（Fork） | 使用 `/fork-task` 或 `coord.py fork-task` 将已有任务的上下文分叉为新任务（用于并行规划或尝试新方案），同时保持原任务板干净无污染。 |
| 任务不明确 | Agent 列出相关已有任务、建议的新 `snake_case` 任务 ID，或进入仅讨论模式（绝不猜测最近修改的任务）。 |
| 并行工作 | 默认留在当前 checkout；仅在并行编辑冲突或用户要求时创建独立 worktree，共享同一份 `coord.py` 状态。 |
| 恢复会话 | 保持当前会话绑定；上下文压缩或恢复不确定时重新确认任务并刷新 `state.md`。 |
| 规划与核心实现 | Planner 预设 Executor 能力弱于自己，负责范围、设计、核心/高复杂代码实现、无歧义可执行计划以及 `ready` 前的验收测试；审阅时对 Executor 结论保持保留，亲自核查代码 diff 与原始测试输出后再验收。 |
| 执行与验证 | Executor 负责委派子切片、测试/压测运行和日志证据，确保关键产物路径完整写入 `stages/` 与 `README.md`，不得未经批准弱化验收检查。 |
| 结束任务 | 补全任务 `README.md`、释放资源声明并调用 `coord.py close-task`（自动归档至 `tasks/README.md`）。 |
| 清理临时产物 | 显式调用 `/task-cleaner`（默认清理单个任务的 `runs/` 并压缩任务板；全局清理需单独授权）。 |
| 学习迁移能力 | 显式调用 `/learn-from-target <targetA> [targetB]`（基于 `.orbit/project-profile.md` 与必要性门槛做方案先行分析，不盲目增改）。 |
| 循证反思演进 | 显式调用 `/dream-reflect [tasks\|--pr <num>]`（基于任务 `[correction]` 记录与可选只读 PR 评论反思，维护 `.orbit/dream-log.md` 台账，人工批准后才更新规则）。 |
| 更新安装 | 显式调用 `/update-orbit [source]`（轻量委派技能，自动读取上游 `INSTALL.md` 与 `coord.py`），老安装也可使用下方提示词。 |
| 发布代码 | 保留本地实验历史，整理干净的待发布提交并验证，推送前征求人工确认。 |

角色完全与 Harness/模型解耦——任何 Agent 或人都可以担任 Planner、Executor 或 Reviewer（也可单会话兼任，自检须如实标注）。详情见 [coord.py 使用说明](orbit/tools/README.md)。

## 终端驾驶舱（`orbit-ui`）

面向在 SSH 终端里同时驱动多个 Agent 的开发者，`orbit` 内置了一个可选的轻量级 Neovim `0.10+` 终端驾驶舱（[ui/orbit-ui/bin/orbit-ui](ui/orbit-ui/bin/orbit-ui)、[RFC 0001](docs/rfcs/0001-modular-coord-and-panel.md)）。它使用 `NVIM_APPNAME=orbit` 完全隔离（不触碰 `~/.config/nvim` 和项目内的 `.orbit/`），同时支持普通终端与 `tmux >= 3.2` 弹窗，所有状态变更都通过 `coord.py`（`flock` + CAS 版本校验）安全落盘。

### 快速安装

```bash
# 前置依赖：Neovim >= 0.10、Python 3.10+、git（tmux >= 3.2 可选）
/path/to/orbit/ui/orbit-ui/bin/orbit-ui --install   # 自动软链到 ~/.local/ui/orbit-ui/bin/orbit-ui

# 首次按锁版本安装插件（render-markdown、diffview、mini.pick、treesitter）
orbit-ui --sync

# 可选：生成全局配置文件 ~/.config/orbit/config.toml（自定义 popup、图标、Diff 折叠、按键）
orbit-ui --init-config

# 环境自检（nvim、python3、git、tmux 弹窗目标与 OSC 52）
orbit-ui --checkhealth
```

*（默认零配置开箱即用；无网络可用 `orbit-ui --no-plugins`，无特殊字体可用 `orbit-ui --ascii`。）*

### 启动方式

```bash
orbit-ui                          # 在任意已接入项目目录下直接启动
orbit-ui --root /path/to/repo     # 指定任意已接入 orbit 的仓库
orbit-ui --task startup_latency   # 启动后直接定位到指定任务
orbit-ui --popup                  # 在当前 tmux 客户端弹窗打开（无 tmux 自动回退直启）
orbit-ui --readonly               # 只读巡检模式（禁止 coord.py 写操作与文件编辑）
```

可选 `~/.tmux.conf` 一键弹窗绑定（直接调用 `display-popup`，确保始终在当前终端窗口弹出）：

```tmux
bind-key B display-popup -E -w 92% -h 90% -d "#{pane_current_path}" "~/.local/ui/orbit-ui/bin/orbit-ui"
```

### 阅读优先（Viewer-First）常用按键

`orbit-ui` 默认以 **`[VIEW]` 只读浏览模式**启动，日常只需记住极简核心键（`j/k`、`Enter`/`Space`、`1/2/3`、`e`、`q`，按 `?` 查看完整速查表）；如需自定义默认行为与快捷键，可在 `~/.config/orbit/config.toml` 配置：

| 按键 | 作用 |
|---|---|
| `1` / `2` / `3`（或 `<Space>1/2/3`） | 在任意面板切换 **`[Board]`**（任务板）、**`[Files]`**（项目文件树）、**`[Diff]`**（Git Diff） |
| `<Ctrl-p>` | 全局模糊命令面板（跳任务、找文件、执行 `coord.py` 动作） |
| `<CR>` / `<Space>`（左侧栏） | 折叠/展开任务目录、`stages/`、项目文件夹或 Diffview 目录；在右侧打开文件 |
| `f` / `F`（左侧栏） | 在当前任务工作区内模糊找文件（`mini.pick`）/ 全局搜索（Live grep） |
| `e` / `<Ctrl-s>` / `<Esc>` | 对可编辑文件（`stages/`、源码）进入 `[EDIT]`；保存并回到 `[VIEW]`；返回左侧栏 |
| `l` / `d` / `g` / `H` | 底部开关 `runs/*.log` 自动追踪分屏；打开智能 `[Diff]`（`g` 切范围、`H` 看历史） |
| `z` / `w` / `]c` / `[c` / `v`（Diff） | 切换仅看变更块/全文件；切换双栏同步自动换行；跳转上下变更块；切换单栏/双栏对比 |
| `h` / `D` / `S` / `p` | 浮动 Markdown 框提交 `handoff` / `decide` / 切状态，或一键 OSC 52 复制接力提示词 |
| `c` / `C` / `?` / `q` | 折叠/展开 `Closed` 已关闭任务、`CLAIMS` 资源锁、按键帮助或退出 |

### 日常使用场景：SSH 下审阅多 Agent 产出

1. 在项目根目录运行 `orbit-ui`（或在 `tmux` 中按 `prefix + B`）。
2. 在左侧栏 **Needs you** 中优先看到 `blocked` / `review` 状态的任务；点击任务或展开 `stages/` 阅读渲染后的 `state.md` 与当前阶段方案。
3. 按 `l` 在底部打开最新 `runs/<id>/*.log` 实时追踪分屏，对照上方计划检查测试输出。
4. 按 `3`（或 `d`）切入 **`[Diff]`**（`diffview.nvim` 自动识别工作区改动、未推送提交或分支 Diff）；在左侧文件列表按 `<CR>` 聚焦代码面板后用 `<Ctrl-u>`/`<Ctrl-d>` 翻页，按 `z` 切换仅看变更块/全文件，按 `v` 切换单栏/双栏对比。
5. 按 `h` 提交带 CAS 校验的 `handoff` 审阅意见（或按 `p` 通过 OSC 52 复制接力提示词直接粘贴给 Executor），最后按 `q` 返回终端。

## 直接复制给你的 Agent（安装）

在目标项目中打开你的编码 Agent，直接发送以下提示词即可完成接入：

```text
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（若本地已克隆 orbit 仓库也可直接读取本地文件）并严格按照其中的 Setup procedure 执行。
请在当前项目中为当前编码 Harness 接入 orbit（也可明确指定 pi / antigravity / codex / claude-code）。
如果 orbit 源码路径、当前项目根目录或目标 Harness 缺失或不明确，先询问我确认，绝不猜测或擅自继续。
请完整保留项目现有的说明文档、任务板、运行中的作业、资源声明和实验证据，包括 AGENTS.md、CLAUDE.md、.agents/、.pi/ 和 .claude/ 中与 orbit 无关的其他配置。
修改已被 Git 跟踪的 AGENTS.md、CLAUDE.md 或 .gitignore、处理冲突、新建任务或迁移旧任务板之前，必须先向我确认。
仅使用本地文件拷贝（完整拷贝 .orbit/tools/{coord.py,coord_lib/}），不要创建软链接（symlink）；未经明确批准不要修改全局配置（也不要擅自安装 ~/.local/ui/orbit-ui/bin/orbit-ui）、不要启动/停止作业、不要执行清理，也不要 commit/push。
完成后请做完整性校验（含 coord.py snapshot、coord.py check --links --format text、coord.py install-diff --source <orbit-checkout> --write-manifest 与 git check-ignore -v），报告新增/保留/跳过的条目、所需的重载步骤，并附上一份简短的快速上手指南（建议我新开一个会话开始正式工作）。
同时请询问我是否为当前用户安装可选的 orbit-ui 终端驾驶舱；若我同意，请再询问我偏好的默认启动模式（普通终端或 tmux 弹窗 popup）及可选命令别名（默认 orbit-ui，也可用 --name 如 blue），依次执行 --install、--sync、--init-config 与 --checkhealth，并告知全局配置文件 ~/.config/orbit/config.toml 的位置（说明可按需自定义，但默认配置对新用户已开箱即用）。
全程使用简体中文回复（包括确认问题、安装报告和快速上手指南；命令、路径与标识符保留原文）。
```

## 更新已有安装

已拷贝到本地项目的文件不会随 `git pull` 自动变化，需通过显式 [更新流程](INSTALL.md#update-procedure) 对比合并。若项目已安装 `/update-orbit` 技能，直接调用 `/update-orbit`（Pi：`/skill:update-orbit`，Codex：`$update-orbit`）即可；尚未安装该技能的老项目可复制以下提示词：

```text
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（若本地已克隆 orbit 仓库也可直接读取本地文件）并按照其中的 Update procedure 更新当前项目及其已安装的 Harness。
如果源码路径、项目根目录或目标 Harness 缺失或不明确，或当前项目尚未安装 orbit，先询问我确认。
更新前先只读审计两类内容：本地已安装资产（coord.py install-diff，含 .orbit/tools/coord_lib/）以及所有已有任务资产（使用最新版 coord.py check --links --format text 检查）。
请逐项对比本地已安装文件与最新版源码，给出增量合并方案，完整保留本地定制修改、项目原有规则及其他 Harness 资源（如存在旧版 .pi/APPEND_SYSTEM.md、.pi/skills/ 或 local-tests-cleaner，须经批准后再平滑迁移）。
若发现任何旧版目录结构、活跃任务 state.md 字段/章节/时间顺序（底部最新）或索引/归档与新版不一致，切勿留下新旧混用状态：须先经我批准停写窗口并做好备份，再对不兼容的活跃任务资产执行无损迁移（coord.py migrate-layout + 仅增量补齐 v3 字段/章节与时间顺序，绝不删改或捏造时间戳、归属、决策、交接或证据路径；已关闭/归档任务的正文结论须逐字节保留，仅对齐索引与归档指针）。若 coord.py check 提示活跃任务根目录存在历史非标准文件或自定义子目录，请询问我是保持原位还是迁入 tasks/<id>/assets/ 并同步更新文档链接。若无法停写或我拒绝迁移，则中止不兼容更新并保持旧版不动。
完成更新与已批准的任务资产迁移后，请运行 coord.py install-diff --source <orbit-checkout> --write-manifest 刷新 .orbit/install-manifest.json，并必须执行自洽性复检：运行 coord.py check --links --format text（须通过 Check: OK，无结构/Schema/链接错误）与 coord.py status --all --format json，并检查 git worktree list 提示是否需要同步刷新活跃 linked worktree 内的本地路由/技能副本。不要运行作业、不要执行清理、未经批准不要安装全局 orbit-ui，也不要 commit/push。
请报告已更新、已迁移/对齐、已跳过和存在冲突的项目、所需的重载步骤，简要说明本次新增的命令/技能/工具；对于 orbit-ui：若已安装，请检查软链目标并询问是否执行 --sync 与 --checkhealth（提示 ~/.config/orbit/config.toml 的新增可选项，绝不覆盖我的自定义配置）；若尚未安装，请询问我是否为当前用户安装（若同意，询问普通终端或 tmux popup 默认模式及可选 --name 别名，执行 --install / --sync / --init-config / --checkhealth，并告知 ~/.config/orbit/config.toml 位置，说明默认配置对新用户已开箱即用）。
全程使用简体中文回复（命令、路径与标识符保留原文）。
```

## 卸载安装

遵循 [卸载流程](INSTALL.md#uninstall-procedure)，仅移除 orbit 自身的安装文件，默认完整保留项目任务历史和证据：

```text
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（若本地已克隆 orbit 仓库也可直接读取本地文件）并按照其中的 Uninstall procedure，从当前项目中卸载指定 Harness 的 orbit 安装文件。
如果源码路径、项目根目录或目标 Harness 缺失或不明确，先询问我确认；删除前先列出完整安装清单。
仅移除 orbit 安装的路由标记块、技能、提示词、协调脚本和工作流文档；在 info/exclude 中仅撤销已删除资产对应的 orbit 排除规则（保留仍存在的未跟踪状态文件的排除项）。遇到不明确内容先询问后再恢复。
默认完整保留 ORBIT.md、.orbit/ 下的任务记录、状态与 runs 产物、历史 local_tests 以及所有实验证据；如需删除这些内容必须另行获得明确批准。绝不停止运行中的作业或删除证据。
完成后请校验并报告已移除、已保留和遗留的条目。
全程使用简体中文回复（命令、路径与标识符保留原文）。
```

## 验证与兼容性

在 orbit 源码仓库中运行全套离线隔离测试（含模板字数预算、并发锁测试、Git worktree 测试、布局迁移测试和 Tier B 行为评估器自测）：

```bash
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v
```

详见 [测试与上下文开销评估指南](tests/README.md) 及 [Tier A / Tier B 实验说明](experiments/context-footprint/README.md)。Pi (`1.6.x`)、Antigravity (`1.5.x`)、Codex CLI 和 Claude Code (`v2.1.277+`) 均已基于官方文档完成适配；Pi Tier A 系统提示词增量（`122` 词）与 `pi-mock` Tier B 测试均已自动化验证，真实模型多轮行为评估可通过 `run_tier_b.py --confirm-spend` 按需触发。
