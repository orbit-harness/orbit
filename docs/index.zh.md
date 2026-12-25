# Orbit

**Keep agents in orbit around a single shared board — 让多个 Agent 围绕同一块共享任务板轻量协同。**

按下面 5 步直接跑通你的第一个任务并在 `orbit tui` 中看到实时看板——无论在 Git 仓库**还是**普通空目录都可以运行。

---

## 5 步跑通 Orbit

### 1. 安装 `orbit` 单二进制 CLI

下载并校验 SHA-256 后，将 `orbit`（内置原生 `orbit tui`）安装到 `~/.local/bin/orbit`。

```bash
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.2
```

*你应该看到：* `Installed orbit (..., sha256=...) -> ~/.local/bin/orbit`

### 2. 运行一次全局引导安装

启动交互式向导（选择语言、技能档位、已安装的 Harness 与 UI 模式），写入 `~/.config/orbit/settings.json`。

```bash
orbit install --global
```

*你应该看到：* `✓ Orbit 全局安装完成（v0.3.2）` 以及简明快速上手提示。

### 3. 初始化当前工作区

在目标目录创建 `ORBIT.md` 和 `.orbit/`（普通 Git 仓库、Git worktree **或**普通非 Git 目录均可）。

```bash
cd /path/to/your-repo && orbit init
```

*你应该看到：* `✓ Orbit 仓库初始化完成`，同时生成 `ORBIT.md` 与 `.orbit/`。

### 4. 创建第一个任务

直接在 `.orbit/tasks/hello/` 下创建任务目录、实时任务板（`state.md`）与总览（`README.md`），暂不依赖 Agent 理解提示词。

```bash
orbit init-task --task hello --goal "one-line change" --by planner --mode solo
```

*你应该看到：* 确认任务 `hello` 已创建，状态为 `ready`。

### 5. 打开终端驾驶舱看板

启动内置的 Ratatui 终端驾驶舱，立即看到刚创建的 `hello` 任务。

```bash
orbit tui
```

*你应该看到：* 左侧 `ACTIVE (1)`（中文界面为 `进行中 (1)`）下显示 **`hello`**，右侧清晰展示 **State**、**Next** 与 **Role**：

![Orbit TUI 看板四要素标注：Task、State、Role、Next](assets/tui-board-annotated.svg)

随时按 `q` 退出 `orbit tui`。

**下一步：** 继续阅读 [第一个任务](getting-started/first-task.md)，将你的编程 Agent 绑定到 `hello`（`/task hello solo`）并跑完首个完整闭环。

---

## 已用过再看：深入了解 Orbit

### 核心工作单元：以一个 `task` 为中心（单 Agent 或多 Agent 协同）

Orbit 以 **`task`**（`.orbit/tasks/<id>/`）作为最小工作单元，一个任务既可以由单个 Agent 独立完成，也可以由多个 Agent 协同完成：

- **单 Agent 模式（`solo`）：** 单个会话端到端负责目标、代码修改与验证，随时可断点续做。
- **多 Agent 模式（`cowork`）：** 高推理 **Planner** 与低成本 **Executor**（及可选 **Reviewer**）跨 **Antigravity、Pi、Codex CLI、Claude Code 或任意 ACP v1 Harness** 围绕同一任务板接力，且绝不串读其他兄弟任务上下文。

### Orbit 与原生 Subagent 的边界

**厂商让单个技术栈里的 Agent 更聪明；Orbit 让不同 Agent 与人类围绕同一块可审计任务板协同。**

| 场景 | 更适合的选择 |
|---|---|
| 只在一个编码 Agent 内快速拆分，不需要跨厂商交接 | **原生 Subagent / Goal / Swarm** |
| 不同 Agent、Harness 或人类需要共享可审计任务真相、显式交接、人工关卡与低上下文隔离 | **Orbit**（`orbit` CLI + `.orbit/` 共享任务板） |

### 架构概览

![Orbit 架构概览](assets/orbit-arch.jpg)

| 主题 | 文档入口 |
|---|---|
| 首个任务完整步骤 + 8 个核心术语 | [第一个任务](getting-started/first-task.md) |
| 安装参数、交互向导、升级与 `orbit init` 细节 | [安装与初始化](getting-started/install.md) |
| 双会话 Planner + Executor 协同实战 | [多 Agent 协同（Cowork）](getting-started/cowork.md) |
| 4 标签终端驾驶舱（`看板` / `实时` / `文件` / `差异`） | [终端驾驶舱（`orbit tui`）](guides/tui.md) |
| 可选 ACP Always-On 自动唤醒（`orbitd`） | [ACP Always-On 自动唤醒](guides/acp-always-on.md) |
| 全部 7 个按需显式技能 | [技能集（7 个技能）](guides/skills.md) |
| 配置文件与 CLI 命令参考 | [配置文件说明](reference/configuration.md) · [CLI 命令参考](reference/cli.md) |
