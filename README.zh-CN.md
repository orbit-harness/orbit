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

## 4 步快速体验

支持任意 Git 仓库**或**普通空目录。完整上手指南、TUI 手册、ACP 自动唤醒、技能详解与配置文件说明请访问 **[orbit-harness.github.io/orbit/zh](https://orbit-harness.github.io/orbit/zh/)**。

```bash
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.3
# ↑ 自动下载二进制并启动交互式中英文向导（之后随时可用 `orbit install --global` 重配）
cd /path/to/your-repo && orbit init                         # 1 秒初始化（Git 仓库、worktree 或普通目录）
orbit init-task --task hello --goal "one-line change" --by planner --mode solo
orbit tui                                                   # 在看板立即看到 hello（与 agy/pi/codex/claude 配合使用）
```

> **安全边界说明：** `orbit init` 默认绝不开启自动执行；`always-on` ACP 唤醒与 `.orbit/hooks/*` 必须经 `orbit trust add` 显式授权（属于**输入加载与授权开关，而非 OS 内核沙箱**，详见 [SECURITY.md](SECURITY.md)）。

## 定位：Orbit 与原生 Subagent 的边界

**厂商让单个技术栈里的 Agent 更聪明；Orbit 让不同 Agent 与人类围绕同一块可审计任务板协同。**

### 何时选用原生 Subagent，何时选用 Orbit

| 场景 | 更适合的选择 |
|---|---|
| 只在一个编码 Agent 内快速拆分，不需要跨厂商交接 | **原生 Subagent / Goal / Swarm** |
| 不同 Agent、Harness 或人类共享可审计任务真相、显式交接、人工关卡与低上下文隔离 | **Orbit**（`orbit` CLI + `.orbit/` 共享任务板） |

## 核心特性

- **以单个 `task` 为工作单元（分档模型协同与 Solo）：** 每个任务收拢在 `.orbit/tasks/<id>/`（`state.md`、`README.md`、`stages/`、`assets/`、`runs/`）。单会话用 `solo`，复杂任务用 `cowork` 让高推理 **Planner** 与低成本 **Executor** 跨工具接力，绝不串读兄弟任务。
- **原生 4 标签终端驾驶舱（`orbit tui`）：** `1 看板`（任务、阶段进度、实时角色席位、决策卡）、`2 实时`（ACP 实时执行流、`Single`/`Merged`、`v` 思考过程开关、行内 `[PERM]` `a/y/n` 审批）、`3 文件`（折叠 Git 树 + Markdown 渲染）、`4 差异`（并排 + 6 层视图栏），支持多主题、鼠标、`--ascii` 与中英文界面。
- **ACP 优先的 Always-On 唤醒（`orbit acp` + `orbitd`）：** 覆盖 14 个 ACP v1 Harness（无需 `tmux`），支持 `orbit acp models` 发现模型/思考档位，以及 `supervised` / `workspace_auto` 权限桥接与 `max_hops` 熔断器。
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

## 仓库资源与本地验证

- **在线文档：** [orbit-harness.github.io/orbit/zh](https://orbit-harness.github.io/orbit/zh/) · **实战示例：** [examples/README.md](examples/README.md) · **演进路线图：** [RFC 0002](docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md) · **扩展协议：** [orbit/PROTOCOL.md](orbit/PROTOCOL.md)
- **本地运行测试：** `cargo test --workspace` 与 `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v`（详见 [tests/README.md](tests/README.md)）。可选 [package.json](package.json) 仅为 Pi 导出 `skills/`。
