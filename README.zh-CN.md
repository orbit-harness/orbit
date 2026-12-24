# Orbit

[English](README.md) | [简体中文](README.zh-CN.md) | [快速上手](QUICKSTART.zh-CN.md) | [安装手册](INSTALL.md) | [扩展协议](orbit/PROTOCOL.md) | [实战示例](examples/README.md) | [演进路线图](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md) | [更新日志](CHANGELOG.md) | [贡献指南](CONTRIBUTING.md) | [安全说明](SECURITY.md)

**Keep agents in orbit around a single shared board — 让多个 Agent 围绕同一块共享任务板轻量协同。**

一套面向编码任务、轻量且低成本的多 Agent 与人机协同工作流，打通 **Pi、Antigravity、Codex CLI、Claude Code** 之间的跨 Harness 协作。围绕**面向分层模型的分层规则**设计——以极低上下文按需加载，让高推理 Planner 与低成本 Executor 围绕纯 Markdown 状态库安全接力；以模块化本地资产与零守护进程标准库 CLI 交付，而**不是**另一套重型 Agent 运行时。

![Orbit 架构概览](assets/orbit-arch.jpg)

## 定位：Orbit 与原生 Subagent 的边界

**厂商让单个技术栈里的 Agent 更聪明；Orbit 让不同 Agent 与人类围绕同一块可审计任务板协同。**

编码 Agent 已经自带 subagent、goal 与 swarm，但这些循环通常被困在单一产品与单一不透明线程里。Orbit 是一层轻量的文件式协作层：一块共享任务板、由人类绑定的角色会话、分档模型的怀疑式验证、显式交接与人类决策点，可跨越 Pi、Codex、Antigravity、Claude Code 以及你明天接入的任何工具。它不想成为更聪明的 Agent 运行时或另一个 IDE；当多个 Agent——或人类——必须共同负责同一份工作时，它让协作始终清晰、可移植，并保持低上下文成本。

### 何时选用原生 Subagent，何时选用 Orbit

| 场景 | 更适合的选择 |
|---|---|
| 只在一个编码 Agent 内做快速拆分，不需要跨厂商交接，也不太在意“谁在何时决定了什么” | **原生 Subagent / Goal / Swarm** |
| 不同 Agent、Harness 或人类需要共享同一份可审计任务真相、显式交接、人工关卡与低上下文角色隔离 | **Orbit**（工作区本地 `.orbit/` 任务板 + `coord.py`） |

## 模块化架构 — 按需选用，轻装上阵

Orbit 在单一仓库内解耦为三个独立模块，通过清晰、版本化的核心协议（[orbit/PROTOCOL.md](orbit/PROTOCOL.md)）衔接：

| 模块 | 定位 | 包含内容 | 文档入口 |
|---|---|---|---|
| **[`orbit/`](orbit/README.md)** *（核心）* | 共享任务板工作流内核 | `≤110` 词极简路由（`AGENTS.md`）、`WORKFLOW.md`、模板（`ORBIT.md` + `.orbit/`）、零依赖 `coord.py` + `coord_lib/`、Harness 适配器 `adapters/`（`harnesses.json` + `/task`） | [orbit/README.md](orbit/README.md) · [orbit/INSTALL.md](orbit/INSTALL.md) |
| **[`skills/`](skills/README.md)** *（按需插件）* | 可选显式技能集 | `manifest.json` + 独立技能：**核心生命周期**（`fork-task`、`task-cleaner`、`update-orbit`）与**独立/增强技能**（`learn-from-target`、`dream-reflect`） | [skills/README.md](skills/README.md) |
| **[`ui/`](ui/README.md)** *（无状态 UI 插件）* | 可选终端/可视化面板 | 内置 Rust 原生 `orbit tui`；旧版 **[`ui/orbit-ui/`](ui/orbit-ui/README.md)**（Neovim 驾驶舱，v0.3 标记弃用、v0.4 移除）在 `v0.3.x` 期间保持可用并受 CI 测试 | [ui/README.md](ui/README.md) · [ui/orbit-ui/README.md](ui/orbit-ui/README.md) |

**常见安装组合（Profiles）：**
- **极简核心（Core only）：** 仅装 `orbit/` + 对应 Harness 适配器，零额外技能与 UI 负担。
- **核心 + 自选技能：** 只安装需要的技能；`coord.py install-diff` 仅追踪已选技能（`.orbit/install-manifest.json`），绝不催装未选插件。
- **仅装独立技能：** 例如直接拷贝 `skills/learn-from-target/`，无需引入 `.orbit/`。
- **+ UI 插件：** 用户级安装 `ui/orbit-ui/`（`~/.local/bin/orbit-ui`），对接入项目零侵入。

## 核心特性

- **以任务为中心的聚合目录：** 每个任务收拢在 `.orbit/tasks/<id>/`（人类总览 `README.md`、实时状态板 `state.md`、可选 `stages/`、`assets/`、`runs/`），跨任务 GPU/端口/工作区互斥锁与可复用评测基线统一位于 `.orbit/shared/`。
- **分档模型协同（Cowork 默认）与 Solo 模式：** 用高推理 **Planner** 负责方案设计、核心代码与独立代码/原始结果复核，用更快、低成本 **Executor** 跑边界清晰的子任务与测试循环（可选 **Reviewer**）；小任务直接切 **Solo** 单会话端到端推进。
- **跨 Harness、零守护进程协调（`coord.py`）：** 在 Pi、Antigravity、Codex CLI、Claude Code 间共享同一份纯 Markdown 状态库，支持 `flock` 锁、CAS `--expected` 校验、`--pid`/`--ttl` 过期提示、无损压缩及 `v3 (.coworkers/) → v4 (.orbit/)` 平滑迁移。
- **无缝断点续做与跨工具接力：** 换窗口、换模型或换 Harness 时，执行 `/task <id> <role|solo>` 即可秒接当前状态，无需重复交代历史。

## 设计理念

- **低上下文侵入（Low contextual aggressiveness）：** 常驻路由严格控制在 `≤110` 词以内，进入任务时只读 `ORBIT.md`、当前任务 `state.md` 与当前阶段计划；`runs/` 日志、历史阶段与 `shared/` 严格按需点读。
- **只在关键节点请人把关：** 仅在目标/归属模糊、范围风险变更、破坏性清理、验收与推送前询问，不在常规步骤刷屏。
- **显式演进：** 暴露摩擦 → 提出方案 → 人工批准 → 合并验证，绝不静默改写规则。

## 低成本上下文开销与按需隔离实验结果

完整离线复现见 [experiments/context-footprint](experiments/context-footprint/README.md)：

| 基准检查项 | 实测结果 | 低成本与防上下文污染原理 |
|---|---|---|
| **常驻路由（`AGENTS.md`）** | **`110` 词**（硬上限 `≤110`；Pi `1.6.x` 增量 `+122`–`+150` 词） | 几乎零每轮额外 Token，稳定命中 Prompt Cache 前缀 |
| **`general_no_task`（Tier A）** | **PASS（`0` 泄漏）** | 普通编码问答加载零个任务板、手册或 `runs/` 日志 |
| **`task_isolation_alpha`（Tier A）** | **PASS（`0` 泄漏）** | 选中任务 A 仅加载 A 的 `state.md` 与当前阶段，绝不串读兄弟任务 |
| **`evidence_scoping` & `shared_and_record`（Tier A）** | **PASS（精准按需）** | 排障时仅读取目标 `runs/` 日志或 `shared/README.md` |
| **行为护栏（Tier B `pi-mock`）** | **PASS（`11/11` 场景）** | 验证模糊先问、`coord.py` 原子写入、清理/更新安全门、零改动克制与反思账本 |

## 支持的编码 Harness

所有 Harness 共享同一套 `ORBIT.md` + `.orbit/` 目录，详见 [INSTALL.md](INSTALL.md) 与 [orbit/adapters/](orbit/adapters/README.md)：

| Harness | 路由入口 | 技能目录 | 可选 `/task` | 适配说明 |
|---|---|---|---|---|
| **Pi（`1.6.x`）** | `AGENTS.md`（带标记合并） | `.agents/skills/<name>/` | `.pi/prompts/task.md`（`/task`） | [pi/README.md](orbit/adapters/pi/README.md) |
| **Antigravity（`1.5.x`）** | `AGENTS.md`（带标记合并） | `.agents/skills/<name>/` | `.agents/skills/task/`（`/task`） | [antigravity/README.md](orbit/adapters/antigravity/README.md) |
| **Codex CLI** | `AGENTS.md`（带标记合并） | `.agents/skills/<name>/`（含 `openai.yaml`） | `.agents/skills/task/`（`$task`） | [codex/README.md](orbit/adapters/codex/README.md) |
| **Claude Code（`v2.1.277+`）** | `AGENTS.md` 或 `.claude/rules/orbit.md` | `.claude/skills/<name>/` | `.claude/skills/task/SKILL.md`（`/task`） | [claude-code/README.md](orbit/adapters/claude-code/README.md) |

## 一行命令安装 Rust CLI 与交互式模块引导（v0.3）

安装单二进制 `orbit` CLI（内置 `orbit tui`、可选 `orbitd` 与全部嵌入资产；所有渠道均校验 `SHA256SUMS`）：

```bash
# macOS / Linux（带 SHA256SUMS 校验）：
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
# 或通过 Homebrew / cargo-binstall / 极简无头源码编译：
brew install orbit-harness/tap/orbit
cargo binstall orbit-cli                                 # 极简 CLI：cargo install --path crates/orbit-cli --no-default-features

# 交互式引导挑选模块（Harness、核心/可选 Skills、tmux 弹窗、全局路由、本地 SQLite 索引）：
orbit install --global                                   # 无人值守：orbit install --global --yes
orbit init                                               # 1 秒初始化任意仓库（加 --vendor 附带独立 coord.py）
orbit tui                                                # 原生 Ratatui 终端驾驶舱（从旧版迁移：orbit-ui --uninstall）
```

> **安全边界说明：** `orbit init` 默认绝不开启自动执行；`always-on` 唤醒与 `.orbit/hooks/*` 必须经 `~/.config/orbit/trust.json` 显式授权（`orbit trust add`）。该机制属于**输入加载与授权边界，而非 OS 内核沙箱**（详见 [SECURITY.md](SECURITY.md) 或运行 `orbit guide trust`）。

## 快速安装、更新与卸载（复制给 Agent）

Orbit 采用“保留优先、人工确认、本地拷贝”的部署契约，详见 [INSTALL.md](INSTALL.md)：

### 首次安装

```text
请全程使用简体中文回复（文件路径、CLI 命令和 Harness/技能标识保持原样）。
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（如果本地已克隆 Orbit 仓库，直接读取本地文件）并严格按 Setup procedure 在当前项目中安装 Orbit（针对当前使用的 Agent Harness，或指定 pi / antigravity / codex / claude-code），先询问我希望采用哪种安装组合（极简核心 core-only、核心 + 自选技能、或仅装独立技能）。
如果源仓库路径、当前项目根目录或目标 Harness 缺失或不明确，请先询问我，不要猜测或继续。
完整保留现有项目说明、任务板、运行中的任务、资源锁和历史产物，以及 AGENTS.md、CLAUDE.md、.agents/、.pi/、.claude/ 中与 Orbit 无关的配置。
在修改已被 Git 追踪的 AGENTS.md、CLAUDE.md 或 .gitignore、解决冲突、创建任务或迁移旧版任务板之前，必须先向我确认。
使用本地常规文件拷贝（包含完整的 .orbit/tools/{coord.py,coord_lib/}），不要使用软链接；未经我同意不要修改全局配置（或安装 ~/.local/bin/orbit-ui）、不要启动或清理任务、也不要执行 commit/push。
完成后请执行校验（coord.py snapshot、coord.py check --links --format text、coord.py install-diff --source <orbit-checkout> --write-manifest 以及 git check-ignore -v），汇报新增/保留/跳过项、重载步骤，并附一份简明快速上手卡片。
同时请询问我是否希望为当前用户安装可选的 ui/orbit-ui 终端驾驶舱（如同意，请再确认默认启动模式为普通终端或 tmux 弹窗及可选 --name 别名，然后执行 --install、--sync、--init-config 和 --checkhealth）。
```

### 更新已有安装

若已安装 `/update-orbit`，直接输入 `/update-orbit`（Pi: `/skill:update-orbit`，Codex: `$update-orbit`）。旧版 Orbit 或 Blueberry（`v0.1.x`）用户可复制以下提示词：

```text
请全程使用简体中文回复（文件路径、CLI 命令和 Harness/技能标识保持原样）。
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（如果本地已克隆 Orbit 仓库，直接读取本地文件）并按 Update procedure 更新当前项目中的 Orbit（或旧版 Blueberry）安装。
如果源仓库路径、项目根目录或目标 Harness 缺失或不明确，或尚未安装，请先询问我。
先使用新版源码中的 helper 做只读体检（orbit/tools/coord.py check --links --format text 与 install-diff --source <orbit-checkout> --format text），识别旧版 Blueberry（.coworkers/ + COWORKERS.md、toolkit/ 路径、update-blueberry、.pi/APPEND_SYSTEM.md 或 local-tests-cleaner）。
给出保留本地修改与无关 Harness 配置的增量合并方案；未经批准不要强行安装未选用的可选技能。
若存在版本/布局不兼容（含 v3 .coworkers/ -> v4 .orbit/ 迁移）或活跃任务板结构不一致，严禁留下混用状态：必须先征得我批准暂停写入窗口并备份，再无损迁移（coord.py migrate-layout --dry-run -> --apply，已关闭任务正文保持字节级不变）；若无法暂停或我拒绝迁移，请中止并保持原样。
批准更新后，执行 coord.py install-diff --source <orbit-checkout> --write-manifest、coord.py check --links --format text（须通过 Check: OK）、coord.py status --all --format json 并检查 git worktree list。执行任何用户级 orbit-ui 命令前必须先询问我；不要运行任务、清理或 commit/push。
```

### 卸载

```text
请全程使用简体中文回复（文件路径、CLI 命令和 Harness/技能标识保持原样）。
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（如果本地已克隆 Orbit 仓库，直接读取本地文件）并按 Uninstall procedure 从当前项目中卸载指定 Harness 的 Orbit 安装。
如果源仓库路径、项目根目录或目标 Harness 缺失或不明确，请先询问我；删除前先列出清点清单。
仅移除 Orbit 安装的路由块、技能、提示词、coord helper 和工作流指南；仅撤回已删文件的忽略规则（保留未删状态的排除项）。默认保留 ORBIT.md、.orbit/ 记录、状态、runs 与历史证据，除非我明确批准删除。校验并汇报已移除、保留与剩余项。
```

## 下一步与验证

- **5 分钟实战指南：** [QUICKSTART.zh-CN.md](QUICKSTART.zh-CN.md) · **完整双任务示例：** [examples/README.md](examples/README.md) · **演进路线图：** [RFC 0002](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md)
- **各模块指南：** [orbit/README.md](orbit/README.md) · [skills/README.md](skills/README.md) · [ui/orbit-ui/README.md](ui/orbit-ui/README.md)
- **运行隔离测试套件：**
  ```bash
  PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v
  ```
  完整测试矩阵见 [tests/README.md](tests/README.md)。可选 [package.json](package.json) 仅为 Pi 导出 `skills/`，不会初始化或修改 `.orbit/`。
