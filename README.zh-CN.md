<div align="center">

<img src="docs/assets/favicon.svg" alt="Orbit" width="56" height="56" />

# Orbit

**Keep agents in orbit around a single shared board — 让多个 Agent 围绕同一块共享任务板轻量协同。**

面向编码任务的本地优先多 Agent 与人机协同工作流，打通 **Antigravity、Pi、Codex CLI、Claude Code 及 10+ ACP v1 Harness**。

[![在线文档](https://img.shields.io/badge/%E4%B8%AD%E6%96%87%E6%96%87%E6%A1%A3-orbit--harness.github.io%2Fzh-0ea5e9?style=flat-square&logo=materialformkdocs&logoColor=white)](https://orbit-harness.github.io/orbit/zh/)
[![English Docs](https://img.shields.io/badge/Docs-English-0284c7?style=flat-square)](https://orbit-harness.github.io/orbit/)
[![Release](https://img.shields.io/github/v/release/orbit-harness/orbit?style=flat-square&color=10b981)](https://github.com/orbit-harness/orbit/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/orbit-harness/orbit/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/orbit-harness/orbit/actions/workflows/ci.yml)
[![ACP v1](https://img.shields.io/badge/ACP-v1%20%C2%B7%2014%20Harnesses-6366f1?style=flat-square)](https://orbit-harness.github.io/orbit/zh/guides/acp-always-on/)
[![License](https://img.shields.io/github/license/orbit-harness/orbit?style=flat-square)](LICENSE)

[English](README.md) · [简体中文](README.zh-CN.md) · [**在线中文文档**](https://orbit-harness.github.io/orbit/zh/) · [更新日志](CHANGELOG.md) · [贡献指南](CONTRIBUTING.md) · [安全说明](SECURITY.md)

</div>

![Orbit TUI 看板四要素标注：Task、State、Role、Next](docs/assets/tui-board-annotated.svg)

## 3 步快速体验

支持任意 Git 仓库**或**普通空目录。**`orbit tui` 既可作为原生一体化驾驶舱**（通过内置 **`native_termd`** 在 `2 智能体` 标签页直接内嵌 Antigravity / Pi / Codex / Claude Code / OpenCode 真实终端，零外部复用器依赖），**也可作为侧边伴随面板**配合 Rex / Herdr / tmux 使用。完整上手指南、TUI 手册、CLI 工作流、多角色团队、唤醒协议与配置说明请访问 **[orbit-harness.github.io/orbit/zh](https://orbit-harness.github.io/orbit/zh/)**。

**1. 安装 `orbit`** *（校验 `SHA256SUMS`、自动检测系统语言、打开一键确认推荐向导，并为所选 Harness 非破坏性安装席位状态 Hook；随时可用 `orbit install --global` 重配）*：

```bash
# macOS / Linux（最新正式版）：
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh

# 最新预发布版（v0.3.7-rc.5 — 统一席位状态、非破坏性 Agent Hook 与稳定性修复）：
ORBIT_VERSION=v0.3.7-rc.5 curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
```

```powershell
# Windows PowerShell（最新正式版 — 自动将 %LOCALAPPDATA%\orbit\bin 写入用户 PATH）：
irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex

# 最新预发布版（v0.3.7-rc.5）：
$env:ORBIT_VERSION="v0.3.7-rc.5"; irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
```

**2. 直接进入任意项目启动 `orbit tui`** *（无需先手动执行 `orbit init` 或 `orbit daemon start`）*：

```bash
cd /path/to/your-repo && orbit tui
```

如果目录尚未初始化，`orbit tui` 会自动弹出原生 **Workspace Init** 对话框（按 `Enter` 自动执行 `orbit init`），随后检测 **`orbitd` 与 `termd`** 健康状态（按 `Enter` 一键后台同时启动），在空看板上按 **`n`** 创建第一个任务，或在 **`2 智能体`** 按 **`n`** 直接拉起并绑定交互式 Agent。

**3. 创建任务并绑定 Agent — 直接在 `orbit tui` 内（`native_termd`），或用传统技能 / CLI：**

- **在 `orbit tui` 内（`native_termd`，推荐 — 零外部复用器）：**
  - 在空 `1 看板` 按 **`n`**（或在 **`2 智能体`** 按 **`N`**，或随时 **`Ctrl+P` → `New task`**）创建任务。
  - 按 **`2`**（`智能体`）→ **`n`**（`Spawn & Bind Agent`）选择 **Task**、**Role**（`planner`/`executor`/`reviewer`）与 **Harness**（`agy`/`pi`/`codex`/`claude`/`opencode`）直接在 `orbit tui` 内拉起并绑定。
  - `2 智能体` 常用快捷键：**`Enter`** / 点击进入输入（`TERMINAL` 模式）· **`Ctrl+]` `Esc`** 退回 `NAV` · **`Ctrl+]` `b`** 折叠左侧栏 · **`Ctrl+]` `[`** 滚屏复制 · **`i`** 席位详情 · **`1`–`4`** 切换标签。
- **外部终端复用器 / 传统方式（未选用 `native_termd`，如 Rex / Herdr / tmux / ACP / 手动）：**

```bash
# 在你的 Agent 对话中（Antigravity / Pi / Codex / Claude Code）：
#   /create-task   （交互式创建任务并绑定当前会话）
#   /bind-task     （将另一个角色席位绑定到已有任务）

# 或在任意交互式终端直接运行（无需记忆参数，内置引导选择器）：
orbit init-task    # 依次引导 目标 -> 任务 ID -> cowork/solo -> auto-wake -> 可选立即绑定
orbit bind         # 自动发现本机 native_termd、Rex / Herdr / tmux 实时窗格、ACP 或手动席位
```

**更新或卸载** *（`orbit update` 会刷新二进制、全局技能与 Orbit 管理的 Hook；已有 `.orbit/tasks/` 任务板保持不变。`orbit uninstall` 会先打印全部路径，再移除二进制、Orbit 技能与 Orbit Hook，默认保留 `~/.config/orbit/` 与仓库任务历史，除非传入 `--purge` 或 `--repo --purge-tasks`。之后可用 `orbit install --global` 重新配置。详见 [更新与卸载](docs/getting-started/update-uninstall.zh.md)。）*：

```bash
orbit update --dry-run && orbit update --apply   # 默认最新正式版；预发布版用 --pre 或 --version <tag>
orbit uninstall --dry-run                        # 先预览路径，再执行：orbit uninstall
```

> **唤醒传输协议与安全边界：** 显式选择 `auto-wake` 模式（默认连续 `50` 跳熔断保护）即代表你的自动化授权（旧版 `trust.json` 门槛已下线），可执行文件/Socket 路径覆盖严格限定于全局 `~/.config/orbit/settings.json`（绝不从仓库读取；Orbit **并非** OS 内核沙箱，详见 [SECURITY.md](SECURITY.md)）。同一任务内的角色可通过 **Orbit 内置原生 `native_termd`** *（推荐，零外部复用器，直接内嵌于 `orbit tui`「智能体」页）*、外部终端复用器（**Rex `rex_block`、Herdr `herdr_pane`、tmux `tmux_pane`**）或无头 **ACP v1** 自动互唤*（ACP 可在 `orbit tui`「智能体」页观察进度，需对话时恢复对应 Agent 会话）*。

## 定位：Orbit 与原生 Subagent 的边界

**厂商让单个技术栈里的 Agent 更聪明；Orbit 让不同 Agent 与人类围绕同一块可审计任务板协同。**

### 何时选用原生 Subagent，何时选用 Orbit

| 场景 | 更适合的选择 |
|---|---|
| 只在一个编码 Agent 内快速拆分，不需要跨厂商交接 | **原生 Subagent / Goal / Swarm** |
| 不同 Agent、Harness 或人类共享可审计任务真相、显式交接、人工关卡与低上下文隔离 | **Orbit**（`orbit` CLI + `.orbit/` 共享任务板） |

## 核心特性

- **以单个 `task` 为工作单元（分档模型协同与 Solo）：** 每个任务收拢在 `.orbit/tasks/<id>/`（`state.md`、`README.md`、`stages/`、`assets/`、`runs/`）。单会话用 `solo`，复杂任务用 `cowork` 让高推理 **Planner** 与低成本 **Executor** 跨工具接力，绝不串读兄弟任务。
- **原生 4 标签终端驾驶舱（`orbit tui`）：** `1 看板`（卡片式角色席位、待处理决策卡、活跃切片、近期协作、`NEEDS YOU`/`ACTIVE` 实时栏）、`2 智能体`（内嵌 `native_termd` 交互式 Agent 终端，`Ctrl+]` 透传/导航/滚屏复制 + ACP `Single`/`Merged` 实时流与行内 `[PERM]` `a/y/n`）、`3 文件`（折叠 Git 树 + Markdown 渲染 + `[d]` 跳 Diff）、`4 差异`（并排 + 6 层条件胶囊 + `Branch` 模式 `[<base>...<head>]` 指示），支持 `obsidian`/`slate`/`light`/`terminal` 主题、鼠标、`--ascii` 与中英文界面。
- **原生 `termd`、外部终端与 ACP Auto-Wake 自动唤醒（`orbitd` + `orbit termd` + `orbit transport`）：** 新建任务默认启用 `auto-wake`（默认 `max_hops=50`，随时用 `orbit mode --task <id> --execution manual|auto-wake` 或点击 `orbit tui` 左下角切换）。推荐使用 Orbit 内置原生 **`native_termd`**（零外部复用器），亦支持外部窗格 **`herdr_pane`** / **`rex_block`** / **`tmux_pane`**（配合 `orbit watch` / `orbit transport doctor`）以及 14 个 **ACP v1** Harness 无头唤醒（`orbit acp models`、`supervised`/`workspace_auto` 与 `max_hops` 熔断器）。
- **显式按需技能：** `create-task`、`bind-task`、`fork-task`、`task-cleaner`、`learn-from-target`、`dream-reflect`、`report-issue`、`pre-pr-review`，支持自然语言灵活调用，绝不静默触发。

## 模块化架构 — 按需选用，轻装上阵

| 模块 | 包含内容 |
|---|---|
| **`orbit` CLI + `orbit/`** *（核心）* | `≤110` 词极简路由（`AGENTS.md`）、`WORKFLOW.md`、模板、Rust `orbit` + `orbitd`、可选独立 `coord.py` 与 Harness 适配器（[orbit/PROTOCOL.md](orbit/PROTOCOL.md)） |
| **`skills/`** *（按需插件）* | 8 个显式技能（`create-task`、`bind-task`、`fork-task`、`task-cleaner`、`learn-from-target`、`dream-reflect`、`report-issue`、`pre-pr-review`） |
| **原生 `orbit tui`** *（驾驶舱）* | 内置 Ratatui 4 标签驾驶舱（零 Neovim/插件依赖，与 `agy`/`pi`/`codex`/`claude` 配合使用） |

![Orbit 架构概览](assets/orbit-arch.jpg)

## 设计理念

- **低上下文侵入（Low contextual aggressiveness）：** 常驻路由严格控制在 `≤110` 词以内，进入任务时只读 `ORBIT.md`、当前任务 `state.md` 与当前阶段计划；`runs/` 日志、历史阶段与 `shared/` 严格按需点读。
- **只在关键节点请人把关：** 仅在目标/归属模糊、范围风险变更、破坏性清理、验收与推送前询问。
- **显式演进：** 暴露摩擦 → 提出方案 → 人工批准 → 合并验证。

## 低成本上下文开销与按需隔离实验结果

完整离线复现见 [experiments/context-footprint](experiments/context-footprint/README.md)：

| 基准检查项 | 实测结果 | 低成本与防上下文污染原理 |
|---|---|---|
| **常驻路由（`AGENTS.md`）** | **`110` 词**（硬上限 `≤110`） | 几乎零每轮额外 Token，稳定命中 Prompt Cache 前缀 |
| **`general_no_task` & `task_isolation_alpha`** | **PASS（`0` 泄漏）** | 普通问答零加载任务板；选中任务 A 彻底隔离兄弟任务 |
| **`evidence_scoping` & `shared_and_record`** | **PASS（精准按需）** | 排障时仅读取目标 `runs/` 日志或 `shared/README.md` |
| **行为护栏（`pi-mock`）** | **PASS（`11/11` 场景）** | 验证模糊先问、原子写入、清理/更新安全门与反思账本 |

<details>
<summary><strong>Agent 驱动纯文件拷贝安装、更新与卸载提示词</strong>（点击展开）</summary>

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

</details>

## 真实开发实拍

![Rex 多 Agent 协同引导图：左侧 orbit tui 伴随驾驶舱、右上 Pi Executor、右下 Antigravity Planner 与 orbitd 自动唤醒闭环](assets/display-case01-guided.png)

*真实开发环境引导图（Rex）：左侧 `orbit tui` 伴随驾驶舱配合右上 Pi Executor 与右下 Antigravity Planner，借助 `orbitd` + `rex_block` 在交接时实现角色自动互唤醒与实时观看。*

## 仓库资源与本地验证

- **在线文档：** [orbit-harness.github.io/orbit/zh](https://orbit-harness.github.io/orbit/zh/) · **实战示例：** [examples/README.md](examples/README.md) · **演进路线图：** [RFC 0005（`TUI → ADE → Mobile`）](docs/rfcs/0005-orbit-v04-optimization-roadmap.md)（[RFC 0002](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md) · [RFC 0003](docs/rfcs/0003-orbit-app-gpui-document-review.md) · [RFC 0004](docs/rfcs/0004-native-transport-protocol.md)） · **扩展协议：** [orbit/PROTOCOL.md](orbit/PROTOCOL.md)
- **本地运行测试：** `cargo test --workspace` 与 `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v`（详见 [tests/README.md](tests/README.md)）。可选 [package.json](package.json) 仅为 Pi 导出 `skills/`。
