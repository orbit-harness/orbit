# Orbit

**Keep agents in orbit around a single shared board — 让多个 Agent 围绕同一块共享任务板轻量协同。**

Orbit 是一套轻量、本地优先的多 Agent 协同层，**与你现有的编程 Agent CLI（Antigravity、Pi、Codex CLI、Claude Code、OpenCode）无缝配合**——让同一任务内的多个角色共享任务板、清晰交接并相互自动唤醒：既可以**通过原生 `native_termd` 直接内嵌在 `orbit tui` 的「智能体」标签页中运行（零外部终端复用器依赖）**，也可以作为侧边驾驶舱配合 **Herdr、Rex 或 tmux** 使用。

按下面 3 步打开 `orbit tui`、创建第一个任务并启用自动唤醒——无论在 Git 仓库**还是**普通空目录都可以运行。

---

## 3 步跑通 Orbit

### 1. 安装 `orbit` 并一键确认推荐配置

下载并校验 SHA-256 后安装单一 `orbit` 二进制（内置 CLI、伴随式 `orbit tui` 驾驶舱、`orbitd` 唤醒守护进程与技能集），自动检测系统语言与已装 Harness，并直接呈现 **一键确认推荐配置（Recommended Setup）** 页面（如需微调语言、技能或传输协议，选择 **逐步自定义** 即可）。

=== "macOS / Linux"

    ```bash
    # 最新正式版：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh

    # 最新预发布版（v0.3.7-rc.5 — 统一席位状态、非破坏性 Agent Hook 与稳定性修复）：
    ORBIT_VERSION=v0.3.7-rc.5 curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Windows（PowerShell）"

    ```powershell
    # 最新正式版：
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex

    # 最新预发布版（v0.3.7-rc.5）：
    $env:ORBIT_VERSION="v0.3.7-rc.5"; irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

    *提示：* 自动将 `orbit.exe` 安装到 `%LOCALAPPDATA%\orbit\bin` 并写入用户 `PATH`（若当前终端未识别 `orbit`，重开一个 PowerShell 窗口即可）。

*你应该看到：* `✓ Installed orbit (...)`，随后进入一键确认推荐向导并输出 `✓ Orbit 全局安装完成`。

*需要升级或卸载？* 直接查看 [更新与卸载](getting-started/update-uninstall.md)（`orbit update` / `orbit uninstall` 或 `scripts/update.sh` / `scripts/uninstall.sh`）。

### 2. 进入任意目录直接启动 `orbit tui`（自动初始化工作区并检测 `orbitd` + `termd`）

**为什么需要：** **`orbit tui`** 是纯 Rust 一体化驾驶舱（`看板`、`智能体`、`文件`、`差异`），既能监控任务与 Diff，也能通过内置 **`native_termd`** 直接承载交互式 Agent 终端（无需 `tmux`/`Herdr`/`Rex`），同时也支持放在外部复用器旁作为伴随面板。现在无需先手动运行 `orbit init`、`orbit daemon start` 或 `orbit termd serve`。
**运行后会发生什么：**
1. **内置工作区初始化弹窗（Workspace Init）：** 若目录尚无 `ORBIT.md` / `.orbit/`，`orbit tui` 会弹窗询问——按 **`Enter`** 自动执行 `orbit init`（支持 Git 仓库、linked worktree 或普通目录；按 `Esc` 零写入退出）。
2. **有界 `orbitd` 与 `termd` 健康检测：** 在 `auto-wake` 工作区中若 `orbitd` 未启动（且启用了 `auto`/`native_termd` 而 `orbit-termd` 未启动），直接弹出 **`orbitd & termd Health Check`**，按 **`Enter`** 一键后台同时启动 **`orbitd + termd`** *（干净的纯 `manual` 与 `--readonly` 仓库绝不打扰；无 TUI 的纯命令行场景仍可手动运行 `orbit init` 与 `orbit daemon start --background --root .`）*。
3. **单键建任务与拉起 Agent：** 空看板按 **`n`** 直接创建任务；切到 **`2 智能体（Agents）`** 按 **`N`**（新建任务）/ **`n`**（`Spawn & Bind Agent`）即可直接在 `orbit tui` 内启动并绑定交互式编程 Agent！

```bash
cd /path/to/your-repo && orbit tui
```

*你应该看到：* 首次进入依次确认 **Workspace Init** → **`orbitd & termd Health Check`**，随后进入 4 标签实时驾驶舱（`看板`、`智能体`、`文件`、`差异`），左下角常驻显示 **`● orbitd · ● termd · auto-wake 0/50`**（点击即可启动 `orbitd`/`termd` 或切换 `auto-wake` / `manual`）：

![Orbit TUI 看板四要素标注：Task、State、Role、Next](assets/tui-board-annotated.svg)

随时按 `q` 退出 `orbit tui`。

### 3. 创建并绑定第一个 `task`（`orbit tui`「智能体」页，或传统技能 / CLI）

**为什么需要：** **`task`**（`.orbit/tasks/<id>/`）是 Orbit 的基本工作单元——每个任务拥有独立的 `state.md` 任务板、决策和交接记录，既可由单 Agent 独立推进（`solo`），也可由多角色协同（`cowork`：Planner / Executor / Reviewer / 自定义 `ROLE.md` 角色），且绝不串读兄弟任务。
**运行后会发生什么：** 生成 `.orbit/tasks/<task_id>/state.md`（默认启用 **`auto-wake`** 自动唤醒模式），并将你的 Agent 会话绑定为一个角色**席位（seat）**。

=== "在 `orbit tui` 内一站式创建与绑定（`native_termd`，推荐）"

    无需 `tmux` / `Rex` / `Herdr` 或额外终端窗口：

    1. **创建新任务：** 空 `1 看板` 按 **`n`**，或在 **`2 智能体`** 按 **`N`**，或随时按 **`Ctrl+P` → `New task`**（选择 `cowork` 或 `solo`、`auto-wake` 或 `manual`）。在 `2 智能体` 中新建任务会自动弹出绑定窗口并预选该任务。
    2. **在 `2 智能体` 启动并绑定 Agent：** 按 **`2`** → **`n`**（`Spawn & Bind Agent`），选择 **Task**、**Role**（`planner`、`executor`、`reviewer` 或多席位如 `executor:2`）与 **Harness**（`agy`、`pi`、`codex`、`claude`、`opencode`），按 **`Enter`** 启动。再次按 **`n`** 即可再绑一个角色（如 `executor`）。
    3. **常用快捷键速查：**

    | 快捷键 | 所在模式 | 作用 |
    |---|---|---|
    | `1` / `2` / `3` / `4` | 导航模式（`NAV`） | 切换 **看板** / **智能体** / **文件** / **差异** |
    | `N`（或 `Ctrl+P` → `New task`） | `2 智能体`（`NAV`） | 新建任务并自动串联打开 **Spawn & Bind** 弹窗 |
    | `n` | `2 智能体`（`NAV`） | 为当前任务打开 **Spawn & Bind Agent**（`native_termd`） |
    | `Enter`（或点击终端区域） | `2 智能体`（`NAV`） | 进入 **`TERMINAL`** 透传模式（按键直达内嵌 Agent CLI） |
    | `Ctrl+]` 再按 `Esc` | `2 智能体`（`TERMINAL`） | 退回 **`NAV`** 导航模式（切换左侧栏 / 标签页 / 按 `q` 退出） |
    | `Ctrl+]` 再按 `b` | `2 智能体`（`TERMINAL`） | 不退出 `TERMINAL` 模式直接折叠 / 展开左侧栏 |
    | `Ctrl+]` 再按 `[`（或鼠标滚轮） | `2 智能体`（`TERMINAL`） | 进入 **`COPY`** 滚屏复制模式（`j/k`、`PgUp/PgDn`、`y` 复制、`q`/`Esc` 返回） |
    | `↑/↓` / `←/→` / `i` / `r` / `u` | `2 智能体`（`NAV`） | 切换任务/席位、折叠树、查看席位详情（`i`），或重启/解绑已退出席位（`r`/`u`） |

=== "通过 Agent 技能 — 外部复用器 / 传统方式（`/create-task` 与 `/bind-task`）"

    未选用 `native_termd`（例如继续使用自己的 **Rex、Herdr、tmux**、**ACP** 或普通独立终端）？打开一个新的编程 Agent CLI 对话（**Antigravity、Pi、Codex CLI 或 Claude Code**；如已打开先重载技能：Antigravity `/skills reload`、Pi `/reload`），运行：

    ```text
    # 交互式创建新任务并自动绑定当前会话（协作模式、角色、auto-wake 与传输协议）：
    /create-task

    # 将另一个会话（如 Executor 或 Reviewer）绑定到已有任务：
    /bind-task
    ```

    *你应该看到：* 单屏交互选择器（Pi/Codex 为单次回复清单），确认后自动生成 `.orbit/tasks/<task_id>/state.md`、绑定你的角色席位并输出任务板路径。

=== "交互式 CLI — 外部复用器 / 传统方式（`orbit init-task` 与 `orbit bind`）"

    ```bash
    # 交互式引导（目标 -> 自动生成 ID -> 协作模式 -> auto-wake -> 可选立即绑定）：
    orbit init-task

    # 自动发现本机 native_termd、Rex / Herdr / tmux 实时窗格、ACP 适配器或手动席位：
    orbit bind
    ```

    *你应该看到：* 交互终端默认输出简洁可读文本（管道输出自动切换为 JSON，显式 `--format json` 始终优先）。脚本化用法见 [CLI 工作流指南](guides/cli-workflow.md)。

**下一步：** 继续阅读 [第一个任务](getting-started/first-task.md)（60 秒核心术语与传输协议说明）、[多 Agent 协同（Cowork）](getting-started/cowork.md) 组合 Planner 与 Executor，或 [多角色团队与角色注册表](guides/multi-role.md) 了解自定义角色与多席位协同。

---

## `orbit tui` 如何与你的 Agent CLI 配合使用

**`orbit tui` 既可以作为原生一体化驾驶舱（通过 `native_termd` 在「智能体」标签页直接内嵌终端），也可以作为伴随面板与外部终端复用器并排运行。**

- **原生内嵌模式（`native_termd`，推荐）：** 在 `orbit tui` 的 `2 智能体` 标签页直接拉起并绑定真实的 **Antigravity、Pi、Codex CLI、Claude Code 或 OpenCode** 交互式终端——零 `tmux`/`Herdr`/`Rex` 依赖，关闭重开 `orbit tui` 会话不断；按 **`Enter`/点击终端** 进入输入透传，按 **`Ctrl+]` `Esc`** 回到驾驶舱导航。
- **外部终端复用器模式（`herdr_pane` / `rex_block` / `tmux_pane`）：** 更喜欢把 Agent 放在你原有的 **Rex**、**Herdr** 或 **tmux** 分屏里？把 **`orbit tui`** 放在一侧，用 `/bind-task` 或 `orbit bind` 绑定现有窗格即可：

![Rex 多 Agent 协同引导图：左侧 orbit tui 伴随驾驶舱、右上 Pi Executor、右下 Antigravity Planner 与 orbitd 自动唤醒闭环](assets/display-case01-guided.png)

### 任务内角色自动互唤醒（`orbitd`）

在同一个任务内，不同角色（**Planner ↔ Executor ↔ Reviewer**）可以在执行 `orbit handoff` 后**自动唤醒对方**（默认连续 `50` 跳熔断保护，避免死循环）。Orbit 支持五种唤醒传输协议：

| 传输协议 | 唤醒方式 | 是否支持实时观看？ |
|---|---|---|
| **`native_termd`** *（Orbit 原生 — 推荐）* | 内置 `orbit termd` PTY 运行时；直接在 `orbit tui` 的 `2 智能体` 标签内嵌交互式 Agent TUI，零外部复用器并内置 OSC 7501/7577 保护。 | **支持——内嵌交互式 TUI**（关闭重开 `orbit tui` 后会话持续存活）。 |
| **`herdr_pane`**（`herdr`）<br>**`rex_block`**（`rex`）<br>**`tmux_pane`**（`tmux`） | `orbitd` 直接向你已打开的外部复用器窗格投递唤醒提示（内置流式输出与未发送草稿保护）。 | **支持实时观看**——在外部 Herdr / Rex / tmux 窗格里实时查看并随时接管同一会话。 |
| **`acp`** *（ACP v1 JSON-RPC）* | `orbitd` 通过 JSON-RPC stdio 在后台无头执行被唤醒轮次（无需终端窗格）。 | **流式转录监控**——在 `orbit tui` 的 `2 智能体` 标签观察进度与审批 `[PERM]`，若要直接对话需通过 Agent CLI 恢复对应会话。 |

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
| 首个任务完整步骤、核心术语与传输协议 | [第一个任务](getting-started/first-task.md) |
| 安装方式、交互向导与 `orbit init` | [安装指南](getting-started/install.md) |
| 全局升级（`orbit update` / `update.sh`）与安全卸载（`orbit uninstall` / `uninstall.sh`） | [更新与卸载](getting-started/update-uninstall.md) |
| 多 Agent `auto-wake` 协同（`native_termd`、Herdr / Rex / tmux 与 ACP） | [多 Agent 协同（Cowork）](getting-started/cowork.md) |
| 自定义角色（`ROLE.md`）、多席位 `<role>:<slot>` 与静默提醒 | [多角色团队与角色注册表](guides/multi-role.md) |
| 命令行交互与脚本自动化流程 | [CLI 工作流指南](guides/cli-workflow.md) |
| 真实工作流与典型配方 | [典型用例](guides/use-cases.md) |
| 4 标签终端驾驶舱（`看板` / `智能体` / `文件` / `差异`） | [终端驾驶舱（`orbit tui`）](guides/tui.md) |
| 无头 ACP v1 自动唤醒（`orbitd`） | [ACP Always-On 自动唤醒](guides/acp-always-on.md) |
| 全部按需显式技能 | [技能集](guides/skills.md) |
| 配置文件与 CLI 命令参考 | [配置文件说明](reference/configuration.md) · [CLI 命令参考](reference/cli.md) |
