# Orbit

[English](README.md) | [简体中文](README.zh-CN.md) | [文档站点](https://orbit-harness.github.io/orbit/) | [快速上手](QUICKSTART.zh-CN.md) | [安装手册](INSTALL.md) | [TUI 指南](docs/guides/tui.md) | [ACP Always-On](docs/guides/acp-always-on.md) | [技能集](skills/README.md) | [实战示例](examples/README.md) | [更新日志](CHANGELOG.md) | [贡献指南](CONTRIBUTING.md) | [安全说明](SECURITY.md)

**Keep agents in orbit around a single shared board — 让多个 Agent 围绕同一块共享任务板轻量协同。**

一套面向编码任务、本地优先的多 Agent 与人机协同工作流，打通 **Antigravity、Pi、Codex CLI、Claude Code 及 10+ ACP v1 Harness** 之间的跨工具协作。围绕**面向分层模型的分层规则**设计——以极低上下文按需加载，让高推理 Planner 与低成本 Executor 围绕纯 Markdown 状态库安全接力；以单二进制 Rust CLI（`orbit`，内置 4 标签原生 `orbit tui` 与可选 ACP 唤醒守护进程 `orbitd`）、模块化技能集及可选零依赖 Python 兜底（`coord.py`）交付。

![Orbit 架构概览](assets/orbit-arch.jpg)

## 定位：Orbit 与原生 Subagent 的边界

**厂商让单个技术栈里的 Agent 更聪明；Orbit 让不同 Agent 与人类围绕同一块可审计任务板协同。**

编码 Agent 已经自带 subagent、goal 与 swarm，但这些循环通常被困在单一产品与单一不透明线程里。Orbit 是一层轻量的文件式协作层：一块共享任务板、由人类绑定的角色会话、分档模型的怀疑式验证、显式交接与人类决策点，可跨越 Antigravity、Pi、Codex、Claude Code 以及任何支持 ACP v1 的工具。当多个 Agent——或人类——必须共同负责同一份工作时，它让协作始终清晰、可移植，并保持低上下文成本。

### 何时选用原生 Subagent，何时选用 Orbit

| 场景 | 更适合的选择 |
|---|---|
| 只在一个编码 Agent 内做快速拆分，不需要跨厂商交接，也不太在意“谁在何时决定了什么” | **原生 Subagent / Goal / Swarm** |
| 不同 Agent、Harness 或人类需要共享同一份可审计任务真相、显式交接、人工关卡与低上下文角色隔离 | **Orbit**（`orbit` CLI + `.orbit/` 共享任务板） |

## 快速安装（v0.3.1）

安装单二进制 `orbit` CLI（内置原生 `orbit tui`、可选 `orbitd`、全部嵌入技能与模板，所有渠道均校验 `SHA256SUMS`）：

```bash
# macOS / Linux（SHA256SUMS 校验；省略 --version 则自动获取最新版）：
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.1
# Windows PowerShell：irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
# Homebrew / cargo-binstall / 极简无头源码编译：
brew install orbit-harness/tap/orbit
cargo binstall orbit-cli                                 # 极简 CLI：cargo install --path crates/orbit-cli --no-default-features

# 交互式中英文向导（语言选择 -> 配置档/多选技能 -> Harness 自动探测 -> UI 模式）：
orbit install --global                                   # 无人值守：orbit install --global --yes --profile full
orbit init                                               # 1 秒初始化任意仓库（加 --vendor 附带独立 coord.py）
orbit tui                                                # 原生 4 标签终端驾驶舱（从旧版迁移：orbit-ui --uninstall）
```

> **安全边界说明：** `orbit init` 默认绝不开启自动执行；`always-on` ACP 唤醒与 `.orbit/hooks/*` 必须经 `~/.config/orbit/trust.json` 显式授权（`orbit trust add`）。该机制属于**输入加载与授权边界，而非 OS 内核沙箱**（详见 [SECURITY.md](SECURITY.md) 或运行 `orbit guide trust`）。

## 模块化架构 — 按需选用，轻装上阵

Orbit 在单一仓库内解耦为清晰模块，通过版本化协议（[orbit/PROTOCOL.md](orbit/PROTOCOL.md)）衔接：

| 模块 | 定位 | 包含内容 | 文档入口 |
|---|---|---|---|
| **`orbit` CLI + [`orbit/`](orbit/README.md)** *（核心）* | 共享任务板内核 | `≤110` 词极简路由（`AGENTS.md`）、`WORKFLOW.md`、模板、Rust `orbit` + `orbitd`（可选 ACP 唤醒）、独立 `coord.py` 兜底与 Harness 适配器 | [orbit/README.md](orbit/README.md) · [orbit/INSTALL.md](orbit/INSTALL.md) |
| **[`skills/`](skills/README.md)** *（按需插件）* | 7 个显式技能 | **核心生命周期：** `bind-role`、`fork-task`、`task-cleaner`、`update-orbit`<br>**独立 / 增强：** `learn-from-target`、`dream-reflect`、`report-issue` | [skills/README.md](skills/README.md) · [技能指南](docs/guides/skills.md) |
| **原生 `orbit tui` 与 [`ui/`](ui/README.md)** *（驾驶舱）* | 人类可视化控制面 | 内置 Ratatui TUI（`看板`、`实时` ACP 流体、`文件`、6 层 `差异`、多主题、鼠标、`--ascii`、中英文界面）；旧版 Neovim [`ui/orbit-ui/`](ui/orbit-ui/README.md) 已于 v0.3 弃用、v0.4 移除 | [ui/README.md](ui/README.md) · [TUI 指南](docs/guides/tui.md) |

**常见安装档位（Profiles）：** `Full` *（推荐：CLI + 原生 `orbit tui` + 全部 7 个技能）* · `Core` *（CLI + 核心生命周期技能）* · `Minimal` *（仅 CLI 与路由）* · `Custom` *（交互向导多选技能）*。

## 核心特性

- **原生 4 标签终端驾驶舱（`orbit tui`）：** `1 看板`（实时任务/阶段/角色席位与决策卡）、`2 实时`（ACP 实时执行流、`Single`/`Merged` 双视图、`v` 切换思考过程、行内 `[PERM]` `a/y/n` 审批）、`3 文件`（折叠 Git 文件树 + Markdown 渲染）、`4 差异`（并排 diff + 6 层视图切换），内置 `terminal`/`gray`/`dark`/`light` 主题、鼠标交互、`--ascii` 降级与中英文界面。
- **ACP 优先的 Always-On 自动唤醒（`orbit acp` + `orbitd`）：** 覆盖 14 个 ACP v1 Harness（`antigravity`、`claude-code`、`codex`、`gemini`、`opencode`、`copilot`、`cursor`、`goose`、`kimi-code`、`pi` 等），支持 `orbit acp models` 发现模型/思考档位，以及 `workspace_auto` / `supervised` 权限桥接与 `max_hops` 防循环熔断。
- **分档模型协同（Cowork 默认）与 Solo 模式：** 用高推理 **Planner** 负责方案设计、核心代码与独立代码/原始结果复核，用更快、低成本 **Executor** 跑边界清晰的子任务与测试循环（可选 **Reviewer**）；小任务直接切 **Solo** 单会话推进。
- **以任务为中心的本地存储：** 每个任务收拢在 `.orbit/tasks/<id>/`（`state.md`、`README.md`、`stages/`、`assets/`、`runs/`），GPU/端口/工作区互斥锁位于 `.orbit/shared/`，支持跨工具 `/task <id> <role|solo>` 秒级断点续做。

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

所有 Harness 共享同一套 `ORBIT.md` + `.orbit/` 目录，详见 [INSTALL.md](INSTALL.md)、[orbit/adapters/](orbit/adapters/README.md) 与 [ACP Always-On 指南](docs/guides/acp-always-on.md)：

| Harness | 路由入口 | 技能目录 | `/task` | ACP v1 唤醒 |
|---|---|---|---|---|
| **Antigravity（`1.5.x+`）** | `AGENTS.md`（带标记合并） | `.agents/skills/<name>/` | `/task` | 原生（`agy acp --stdio`） |
| **Pi（`1.6.x`）** | `AGENTS.md`（带标记合并） | `.agents/skills/<name>/` | `/task` | `npx -y pi-acp`（或 Pi RPC） |
| **Codex CLI** | `AGENTS.md`（带标记合并） | `.agents/skills/<name>/` | `$task` | `npx -y @agentclientprotocol/codex-acp` |
| **Claude Code（`v2.1.277+`）** | `AGENTS.md` 或 `.claude/rules/orbit.md` | `.claude/skills/<name>/` | `/task` | `npx -y @agentclientprotocol/claude-agent-acp` |
| **其余 10 个 ACP Harness** | `AGENTS.md` | 各工具技能目录 | 可选 | `orbit acp list`（`gemini`、`opencode`、`copilot`、`cursor`、`goose`、`kimi-code`、`cline`、`grok-build`、`qwen-code`、`amp`） |

## Agent 驱动安装、更新与卸载（纯文件拷贝 / 手动兜底）

如需由 Agent 逐项审阅并拷贝本地文件（或仅使用 Python `coord.py`），可复制以下提示词（完整契约见 [INSTALL.md](INSTALL.md)）：

### 首次安装

```text
请全程使用简体中文回复（文件路径、CLI 命令和 Harness/技能标识保持原样）。
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（如果本地已克隆 Orbit 仓库，直接读取本地文件）并严格按 Setup procedure 在当前项目中安装 Orbit（针对当前使用的 Agent Harness，或指定 pi / antigravity / codex / claude-code），先询问我希望采用哪种安装组合（Full、Core、Minimal 或 Custom 自选技能）。
如果源仓库路径、当前项目根目录或目标 Harness 缺失或不明确，请先询问我，不要猜测或继续。
完整保留现有项目说明、任务板、运行中的任务、资源锁和历史产物，以及 AGENTS.md、CLAUDE.md、.agents/、.pi/、.claude/ 中与 Orbit 无关的配置。
在修改已被 Git 追踪的 AGENTS.md、CLAUDE.md 或 .gitignore、解决冲突、创建任务或迁移旧版任务板之前，必须先向我确认。
使用本地常规文件拷贝（不要使用软链接）；未经我同意不要修改全局配置、不要启动或清理任务、也不要执行 commit/push。
完成后请执行校验（orbit doctor 或 coord.py check --links --format text、install-diff --write-manifest 以及 git check-ignore -v），汇报新增/保留/跳过项、重载步骤，并附一份简明快速上手卡片。
```

### 更新已有安装

Rust CLI 用户直接运行 `orbit update --dry-run && orbit update --apply`。仓库本地拷贝用户可直接输入 `/update-orbit`（Pi: `/skill:update-orbit`，Codex: `$update-orbit`），或复制：

```text
请全程使用简体中文回复（文件路径、CLI 命令和 Harness/技能标识保持原样）。
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（如果本地已克隆 Orbit 仓库，直接读取本地文件）并按 Update procedure 更新当前项目中的 Orbit（或旧版 Blueberry）安装。
如果源仓库路径、项目根目录或目标 Harness 缺失或不明确，或尚未安装，请先询问我。
先使用新版源码中的 helper 做只读体检（check --links --format text 与 install-diff --source <orbit-checkout> --format text），识别旧版 Blueberry（.coworkers/ + COWORKERS.md）布局。
给出保留本地修改与无关 Harness 配置的增量合并方案；未经批准不要强行安装未选用的可选技能。
若存在版本/布局不兼容，严禁留下混用状态：必须先征得我批准暂停写入窗口并备份再无损迁移；若拒绝请中止并保持原样。
批准更新后写入最新 manifest，验证 Check: OK 与 status --all --format json，检查 git worktree list；不要运行任务、清理或 commit/push。
```

### 卸载

```text
请全程使用简体中文回复（文件路径、CLI 命令和 Harness/技能标识保持原样）。
请阅读 https://github.com/orbit-harness/orbit/blob/main/INSTALL.md（如果本地已克隆 Orbit 仓库，直接读取本地文件）并按 Uninstall procedure 从当前项目中卸载指定 Harness 的 Orbit 安装。
如果源仓库路径、项目根目录或目标 Harness 缺失或不明确，请先询问我；删除前先列出清点清单。
仅移除 Orbit 安装的路由块、技能、提示词、helper 和工作流指南；仅撤回已删文件的忽略规则，默认保留 ORBIT.md 与 .orbit/ 历史证据除非明确批准删除。校验并汇报已移除、保留与剩余项。
```

## 文档与本地验证

- **用户手册：** [在线文档](https://orbit-harness.github.io/orbit/) · [5 分钟快速上手](QUICKSTART.zh-CN.md) · [典型用例](docs/guides/use-cases.md) · [TUI 指南](docs/guides/tui.md) · [ACP Always-On](docs/guides/acp-always-on.md) · [技能详解](docs/guides/skills.md) · [配置文件说明](docs/reference/configuration.md) · [实战示例](examples/README.md) · [演进路线图](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md)
- **本地运行测试：** `cargo test --workspace` 与 `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v`（详见 [tests/README.md](tests/README.md)）。可选 [package.json](package.json) 仅为 Pi 导出 `skills/`。
