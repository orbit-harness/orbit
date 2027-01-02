# 第一个任务

本页带你从零安装到用编程 Agent 跑完**第一个真实任务**——全程用 **`/create-task`** 与 **`/bind-task`** 引导式技能上手，并从第一天起准备好推荐的 **`auto-wake`** 自动唤醒工作流。更偏好纯命令行或不依赖技能的流程？请看 [CLI 工作流指南](../guides/cli-workflow.md)。

---

## 60 秒看懂 Orbit 核心术语

花一分钟扫一眼，所有术语都对应唯一具体概念：

| 术语 | 含义 |
|---|---|
| **`task`（任务）** | `.orbit/tasks/<id>/` 目录，是 Orbit 的基本工作单元，可由单个 Agent（`solo`）或多个 Agent（`cowork`）共同负责。 |
| **`role`（角色）** | `orbit role list` 中的注册角色：内置 `planner`（规划/核心代码/验收）、`executor`（子切片实现与测试）、`reviewer`（审计）、`tracker`（CI/Issue 跟踪）、`solo`（端到端单人），以及 4 层自定义 `ROLE.md` 角色。 |
| **`seat`（席位）** | 在 `.orbit/sessions.json` 中显式绑定到某个 `(task, seat_key)` 的人类可控 Agent 会话——支持默认 `<role>` 或多席位 `<role>:<slot>`（如 `executor:backend`、`reviewer:security`）。 |
| **`handoff`（交接）** | 通过 `orbit handoff` 将当前 `State`、摘要与明确的下一步（`Next`）原子写入 `.orbit/tasks/<id>/state.md`。 |
| **`stage` 与 `slice`** | 大任务的可选结构化拆分：`stages/NN_*.md` 存放阶段计划；`slice` 追踪可并行的子任务及其依赖。 |
| **`harness`（宿主）** | 你使用的编程 Agent CLI（如 Antigravity、Pi、Codex CLI、Claude Code 或任意 ACP v1 宿主）。 |
| **`transport`（传输协议）** | 交接时唤醒目标席位的方式：**内置原生终端**（`native_termd`，直接内嵌在 `orbit tui`「智能体」页）、**外部终端复用器**（`herdr_pane`、`rex_block`、`tmux_pane`）、**无头 ACP**（`acp`）或**纯手动**（`external_card`）。 |
| **`auto-wake` / `manual` 与 `orbitd`** | 任务执行模式（**默认 `auto-wake`**，兼容别名 `always-on`）：轻量级本地守护进程 `orbitd` 会在 `orbit handoff` 后自动唤醒下一角色；随时可通过 `orbit mode --task <id> --execution manual\|auto-wake` 或点击 `orbit tui` 左下角切换。 |
| **`worktree` 与 `claim`** | 并行协作工具：Git linked worktree 隔离并行分支且自动共享同一 `.orbit/`；`claim` 用于给 GPU、端口等共享资源加互斥锁。 |

---

## 核心心智模型：一个 `task` = 一个工作单元

使用 Orbit 时，你不需要把冗长聊天记录来回粘贴，而是把每件事收拢为一个 **`task`**（`.orbit/tasks/<id>/`）：

- **1 个任务 + 1 个 Agent（`solo`）：** 单会话包办目标、决策与验证。
- **1 个任务 + 多个 Agent（`cowork`，推荐）：** 高推理 **Planner** 与低成本 **Executor** 跨模型/跨工具共享同一块 `state.md` 任务板——各方**只读当前任务**，绝不污染上下文。
- **多任务并行：** 多个任务各自在独立 worktree 中并行推进，并在 `orbit tui` 一屏总览所有任务状态。

---

## 选择唤醒传输协议（`native_termd`、外部复用器对比 `acp`）

新建任务默认启用 **`auto-wake`**（默认连续 `50` 次唤醒熔断），启动 `orbitd`（打开 `orbit tui` 按 `Enter` 即可）后便会在交接时自动唤醒下一角色。按你的使用方式选择传输协议：

| 传输协议 | 交互体验 | 适用场景 |
|---|---|---|
| **`native_termd`** *（内置 `orbit termd` — 推荐）* | **零外部依赖的内嵌交互终端。** 直接在 `orbit tui` 的 `2 智能体` 标签页拉起并与多个 Agent 交互——无需 `tmux`/`Herdr`/`Rex`，关闭重开 `orbit tui` 会话仍存活。 | 默认单终端一体化工作流与日常 `cowork`：一个 `orbit tui` 窗口同时搞定看板、内嵌 Agent、文件与 Diff。 |
| **`herdr_pane`** *（Herdr）*<br>**`rex_block`** *（Rex）*<br>**`tmux_pane`** *（tmux）* | **外部复用器实时同会话唤醒。** `orbitd` 直接把唤醒指令投递到你已经打开的外部终端窗格中。 | 更喜欢在自己的 Herdr / Rex / tmux 分屏中并排运行多个 Agent 并配合 `orbit tui`。 |
| **`acp`** *（ACP v1 JSON-RPC）* | **后台无头唤醒。** 无需终端窗格；在 `orbit tui` 的 `2 智能体` 标签查看进度并审批 `[PERM]` 权限。 | 无需交互终端的后台自动化或服务端执行场景。 |
| **`external_card`** *（或 `--execution manual`）* | **纯手动切换。** 无需守护进程，由你手动切换窗口并提示各角色。 | 零自动化体验，或受限环境。 |

!!! warning "当前 `acp` 限制：不支持热加载到已打开的交互式 Agent 会话"
    通过 **`acp`** 触发的唤醒是在后台通过 JSON-RPC stdio 无头执行的，**不会热加载到你当前已经打开的交互式 Agent 终端对话中**。你可以在 `orbit tui` 的 `2 智能体` 标签观察执行进度；如果唤醒完成后想与该 Agent 直接对话，需要手动重新进入/恢复它自己的会话（例如 `agy --resume <id>`、`pi --session <id>`、`claude --resume <id>`）。

    如果你希望实时观看并随时直接输入，请优先选用 **`native_termd`**（内置推荐）或 **`herdr_pane`** / **`rex_block`** / **`tmux_pane`**。

---

## 第 1 步 — 安装 Orbit 并重载 Harness 技能

执行一条安装命令——校验 `SHA256SUMS`、安装 `orbit`，并在交互终端自动启动中英文引导向导（随时可运行 `orbit install --global` 重新配置）：

=== "macOS / Linux"

    ```bash
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Windows（PowerShell）"

    ```powershell
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

    *提示：* 自动将 `orbit.exe` 安装到 `%LOCALAPPDATA%\orbit\bin` 并写入用户 `PATH`（若当前终端未识别 `orbit`，重开一个 PowerShell 窗口即可）。

*你应该看到：* `✓ Orbit 全局安装完成`（自动识别系统语言并通过一键确认推荐配置向导完成），并列出已配置的 Harness、传输协议与技能。

按你使用的 Harness 重载技能，使 **`/create-task`** 与 **`/bind-task`** 生效：

=== "Pi"

    执行 `/reload`（如提示工作区技能信任再执行 `/trust`），然后新开一个会话。

=== "Antigravity"

    执行 `/skills reload`（或在界面刷新 **Customizations**），然后新开一个会话。

=== "Codex CLI"

    **新开一个 Codex 会话**（可用 `/skills` 确认技能已加载）。

=== "Claude Code"

    **新开一个 Claude Code 会话**（可用 `/doctor prompt-audit` 确认）。

---

## 第 2 步 — 进入项目直接启动 `orbit tui`（或运行 `orbit init`）

安装完成后，直接进入任意 Git 仓库**或**普通空目录启动 **`orbit tui`** 即可：

```bash
cd /path/to/your-project
orbit tui
```

- 若目录尚未初始化，`orbit tui` 会自动弹出原生 **Workspace Init** 对话框——按 **`Enter`** 即可在 1 秒内生成 `ORBIT.md` 与 `.orbit/`（在 Git 仓库中会自动忽略，不污染 `git status`）。
- 紧接着自动检查 **`orbitd` 与 `termd`** 健康状态（按 `Enter` 一键后台同时启动），在空看板上按 **`n`** 即可直接创建第一个任务，或切到 **`2 智能体`** 按 **`n`** 直接拉起原生 Agent。

*纯命令行不打开 `orbit tui`？* 也可以直接执行 `orbit init`：

```bash
cd /path/to/your-project && orbit init
```

!!! note "有无 Git 都可使用"
    不需要先 `git init` 就能体验 Orbit。在普通目录里，直接打开 `orbit tui`（会弹窗代为执行 `orbit init`）或在调用 `orbit init-task` 前运行一次 `orbit init` 即可。

---

## 第 3 步 — 创建第一个任务（在 `orbit tui` 内或用 `/create-task`）

任选最顺手的方式——**直接在 `orbit tui` 一站式完成**（内置 `native_termd`，零外部复用器）或在外部 Agent 对话里运行 **`/create-task`**：

=== "在 `orbit tui` 内一站式创建与拉起（`native_termd` — 推荐）"

    1. 空看板按 **`n`**（或按 **`2`** 进入「智能体」标签后按 **`N`**）打开 **Create Task**。
    2. 填写目标，确认自动生成的 `snake_case` ID、`cowork`（或 `solo`）与 `auto-wake`，按 **`Enter`** 创建。
    3. 在 **`2 智能体`** 标签按 **`n`**（**Spawn & Bind Agent**）直接用 `native_termd` 拉起并绑定你的 Harness（`antigravity`、`pi`、`codex`、`claude-code`、`opencode`）。
    4. 按 **`Enter`**（或点击右侧终端区域）进入终端输入透传；按 **`Ctrl+]` 再按 `Esc`** 回到驾驶舱导航，再按 **`Tab`** 在左侧任务树与右侧终端之间切换。

=== "引导式技能（`/create-task`）"

    在编程 Agent 中直接输入 `/create-task`（或把目标写在后面，例如 `/create-task 新增健康检查接口`）：

    - **Antigravity / Claude Code：** `/create-task`
    - **Pi：** `/skill:create-task`
    - **Codex CLI：** `$create-task`

    **一步引导流程：**

    1. **自动检测工作区：** 如果还没跑过 `orbit init`，会先征得你确认再初始化。
    2. **确定目标与 ID：** 询问目标 *（若已附带则自动跳过）* 并生成规范的 `snake_case` 任务 ID。
    3. **单屏批量选择** *（Antigravity/Claude Code 为原生选择器，Pi/Codex 为一条编号回复）*：
        - **协作模式：** `cowork（推荐）` 或 `solo`
        - **唤醒模式：** `auto-wake（推荐）` 或 `manual` *（无需 `trust.json` 即可直接启用）*
        - **绑定角色：** `planner（推荐）` / `executor` / `reviewer` / `tracker` / 自定义 `ROLE.md` / `跳过绑定` *（`solo` 模式自动绑定 `solo`；加 `--slot <name>` 可绑定多席位 `<role>:<slot>`）*
        - **传输协议：** 优先列出 `native_termd` 与已启用的外部终端传输（`herdr_pane`、`rex_block`、`tmux_pane`），其次为 `acp` 与 `external_card`
    4. **原子落盘：** 自动生成 `.orbit/tasks/<id>/state.md`，并为所选角色执行 `orbit bind`（并通过 `orbit seats` 确认绑定成功）。

=== "交互式 CLI（无需技能）"

    在交互终端直接运行不带参数的 `orbit init-task`，按引导选择目标 → 可编辑任务 ID → `cowork`/`solo` → `auto-wake`/`manual` → 可选立即绑定席位：

    ```bash
    orbit init-task
    ```

    脚本或非交互管道中可显式传入参数（也可用 `--new-session` 直接拉起 `native_termd` 席位）：

    ```bash
    orbit init-task --task hello --goal "完成一处小改动并验证" --by planner --mode solo
    orbit bind --task hello --role solo --transport native_termd --harness pi --new-session
    ```

*你应该看到：* `.orbit/tasks/<id>/state.md` 已创建（`State: ready`；如通过 `/create-task` 选择了角色，同时会显示已绑定的席位）。

---

## 第 4 步 — 用 `/bind-task` 绑定新会话或断点续做

每当你打开**第二个终端**（绑定 Executor）、上下文快满**新开对话**，或切换到**另一个 Harness** 时，只需运行 **`/bind-task`**：

=== "引导式技能（推荐）"

    - **Antigravity / Claude Code：** `/bind-task` *（或 `/bind-task hello executor`）*
    - **Pi：** `/skill:bind-task`
    - **Codex CLI：** `$bind-task`

    **执行流程：**

    1. **先检查当前窗格是否已绑定：** 自动匹配 `$HERDR_PANE_ID`、`$REX_BLOCK`、`$TMUX_PANE` 或 Session ID——若已绑定其他任务，会先确认是否解绑，绝不静默抢占。
    2. **单屏选择：** 选定活跃任务、角色（来自 `orbit role list` 的内置与自定义角色，可选 `--slot <name>` 绑定多席位）与传输协议（`herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`）。
    3. **按需轻加载：** 完成绑定并**只读取** `ORBIT.md`、`.orbit/tasks/<id>/state.md`、当前阶段文件与当前角色的 `ROLE.md` 简介。

=== "交互式 / 直接 CLI"

    ```bash
    # 交互选择器：自动发现本机 Rex / Herdr / tmux 实时窗格、ACP 适配器或手动席位：
    orbit bind

    # 显式参数写法（在 Herdr / Rex / tmux 内运行时句柄会自动从环境变量填充）：
    orbit bind --task hello --role solo --session solo/agent-1 --harness pi --transport rex_block
    ```

---

## 第 5 步 — 在 `orbit tui` 中监控、对话与审查代码

```bash
orbit tui
```

启动时 `orbit tui` 会执行有界只读的 **`orbitd` 与 `termd`** 健康探测：在 `auto-wake` 工作区中若 `orbitd` 未启动（且启用了 `auto`/`native_termd` 而 `orbit-termd` 未启动，或 `orbitd` 运行中但存在活跃的 `auto-wake` `native_termd` 席位），可在 **`orbitd & termd Health Check`** 对话框按 **`Enter`** 一键后台启动（随时也可点击左下角 `orbitd` / `termd` 状态块；干净的纯 `manual` 与 `--readonly` 仓库绝不打扰）。

*你应该看到：*

- **顶部栏：** 左侧面包屑显示当前聚焦任务（`◈ orbit / [● hello]`），右侧固定展示 `看板  智能体  文件  差异` 胶囊标签。
- **左侧任务栏（看板模式）：** 按 `NEEDS YOU`（阻塞、待审批或待审核）与 `ACTIVE`（运行中/就绪）分组，实时旋转动画展示工作状态；当 Agent 停下请求授权脚本或让你做选择时，自动切为 `review` 并上浮到 `NEEDS YOU`。
- **右侧主区：** 卡片化角色席位表（点击任意席位直达「智能体」终端）、活跃切片、近期协作动态（`state.md` + `effects.jsonl`）、`2 智能体` 内嵌交互终端、`3 文件` 浏览器，以及 `4 差异` 6 层 Git 审计（`Branch` 模式标题栏显示 `[<base>...<head>]`）。
- **左下角状态栏：** 跨 4 个标签页永久展示 **`● orbitd · ● termd · auto-wake 0/50`**（或 `manual` / `○ orbitd off` / `⚠ orbitd stale`）——点击即可启动 `orbitd`/`termd` 或切换 `auto-wake` / `manual`。随时按 `q` 退出（`native_termd` Agent 会话在后台持续存活！）。

*（仅用纯命令行不打开 `orbit tui`？可手动执行 `orbit daemon start --background --root .` 并用 `orbit status` 查看状态——交互终端默认输出易读文本，管道自动输出 JSON。）*

---

## 下一步

- 准备用内置 **`native_termd`**（或 Herdr / Rex / tmux）跑通 **Planner + Executor** 实时 `auto-wake` 自动协同？继续阅读 [多 Agent 协同（Cowork）](cowork.md)。
- 查看并行 worktree、GPU/端口锁与无头 ACP 的完整配方：[典型用例](../guides/use-cases.md)。
- 了解完整安装选项请参阅 [安装指南](install.md)；升级与安全卸载请参阅 [更新与卸载](update-uninstall.md)。
