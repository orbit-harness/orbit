# 多 Agent 协同（Cowork）

**Cowork** 让**两个（或更多）编程 Agent 会话围绕同一个任务协同工作**——哪怕它们使用完全不同的模型或 Harness（例如 Antigravity 做 Planner + Pi 或 Codex CLI 做 Executor）。

我们推荐以 **`auto-wake` 模式**（新建任务默认开启；兼容别名 `always-on`，默认连续 `50` 次唤醒熔断）搭配 **Orbit 内置原生 `native_termd` 传输**（直接在 `orbit tui` 的「智能体」标签页运行，零外部复用器依赖），或搭配外部终端传输（**`herdr_pane`**、**`rex_block`**、**`tmux_pane`**）运行 Cowork：Planner 与 Executor 在 `orbit handoff` 时会自动唤醒对方。

---

## 为什么要在一个任务上拆分角色？

| 角色 | 推荐模型档位 | 职责 |
|---|---|---|
| **Planner** | 高推理 / 高思考模型 | 范围界定、方案设计、核心代码、验收测试，以及对真实 `git diff` 与原始日志做**独立怀疑式复核** |
| **Executor** | 更快、低成本模型 | 边界清晰的子切片实现、在 `runs/` 下迭代编译/测试循环、回报原始证据 |
| **Reviewer** *（可选）* | 独立第二模型 | 对高风险或安全敏感改动做二次审计 |
| **Tracker** *（可选）* | 快速轻量模型 | 跟踪 CI 流水线、PR 检查、Issue 进展并发出提醒（`orbit notify`） |
| **自定义 `ROLE.md`** *（可选）* | 任意适配模型 | 通过 `orbit role register <id> --desc "..."` 注册全局/仓库/任务级角色 |

任意角色均可通过 `--slot <name>` 绑定**多个并发席位**（例如 `executor:backend`、`executor:ui`、`reviewer:security`）：用 `orbit slice upsert --owner executor:backend --write-scope "crates/api/**"` 锁定模块归属，用 `orbit handoff --to <seat>` 移交 `Next`，用 `orbit notify --to <seat>` 发送不改归属的提醒，用 `orbit seat retire` 安全退休席位。

所有角色共享 `.orbit/tasks/<id>/state.md` 作为唯一事实来源——零手动复制聊天记录，零无关任务噪音。

---

## 选择唤醒传输协议

| 传输协议 | 唤醒方式 | 适用场景 |
|---|---|---|
| **`native_termd`** *（内置 `orbit termd` — 推荐）* | **直接在 `orbit tui` 内嵌交互式终端。** 在 `2 智能体` 标签页拉起并一键切换 Planner / Executor / Reviewer；零 `tmux`/`Herdr`/`Rex` 依赖，重开 `orbit tui` 会话不断。 | 想在一个干净的终端窗口里同时搞定看板、内嵌多 Agent、文件与 Diff。 |
| **`herdr_pane`** *（Herdr）*<br>**`rex_block`** *（Rex）*<br>**`tmux_pane`** *（tmux）* | **外部复用器实时同会话唤醒。** `orbitd` 直接把唤醒提示词投递到已打开的外部终端窗格中。 | 你已在日常使用 Herdr / Rex / tmux，更喜欢每个 Agent 各自占一个外部窗格并配合 `orbit tui`。 |
| **`acp`** *（ACP v1）* | **后台无头 JSON-RPC 唤醒。** 后台运行并流式输出到 `orbit tui` 的 `2 智能体` 标签，无需终端窗格。 | 无需长期开启交互终端的后台/服务端执行。 |
| **`external_card`** *（或 `--execution manual`）* | **纯手动交接。** 不需要守护进程。 | 偏好完全手动切换窗口并提示各角色。 |

!!! warning "ACP 不支持热加载到已打开的交互式 Agent 会话"
    通过 **`acp`** 触发的唤醒是在后台通过 JSON-RPC stdio 无头执行的，**不会热加载到你已打开的交互式 Agent 终端对话里**。请在 `orbit tui` 的 `2 智能体` 标签中观察进度；若唤醒结束后想与该 Agent 直接对话，需手动进入/恢复其自身会话（如 `agy --resume <id>`、`pi --session <id>`）。若希望实时交互，请选用 **`native_termd`**（内置）或 **`herdr_pane`** / **`rex_block`** / **`tmux_pane`**。

---

## 方案 A（推荐）：在 `orbit tui` 内一站式 Cowork（`native_termd`）

无需任何外部终端复用器——**单个 `orbit tui` 窗口**即可跑通完整多 Agent 协同：

### 第 1 步 — 打开 `orbit tui` 并启动 `orbitd + termd`

```bash
cd /path/to/your-repo && orbit tui
```

在启动弹出的 **`orbitd & termd Health Check`** 弹窗按 **`Enter`** 一键后台同时启动 `orbitd` 与 `orbit-termd`（若尚未初始化，先按 `Enter` 确认 **Workspace Init**）。

### 第 2 步 — 创建任务并拉起 Planner + Executor（`n`）

1. 在 `看板` 按 **`n`**（或按 **`2`** 进入 `智能体` 后按 **`N`**）创建 `startup_latency`（`cowork`、`auto-wake`）。
2. 在 **`2 智能体`** 标签按 **`n`**（**Spawn & Bind Agent**）拉起 **`planner`**（如 `antigravity` 或 `claude-code`）。
3. 按 **`Ctrl+]` 再按 `Esc`** 从终端透传退回导航模式，再按 **`n`** 拉起 **`executor`**（如 `pi` 或 `codex`）——也可按需再拉起 **`reviewer`**！
4. 在左侧树用 **`↑`/`↓` + `Enter`**（或鼠标点击）切换角色，按 **`Enter`** / **`Ctrl+]`** / 点击右侧终端直接输入，按 **`Ctrl+]` `Esc`** → **`Tab`** 跳回左侧栏。

*你应该看到：* `planner` 与 `executor` 均在 `智能体` 中运行并在 `看板` 显示 `● termd`，左下角状态栏显示 **`● orbitd · ● termd · auto-wake 0/50`**。

*（等价的纯 CLI 写法：）*

```bash
orbit init-task --task startup_latency --goal "将冷启动耗时降到 12 秒以内" --by planner --mode cowork
orbit bind --task startup_latency --role planner --transport native_termd --harness antigravity --new-session
orbit bind --task startup_latency --role executor --transport native_termd --harness pi --new-session
```

---

## 方案 B：外部终端复用器 Cowork（Herdr、Rex 或 tmux）

如果你习惯在 **Herdr、Rex 或 tmux** 中分屏，打开 **3 个窗格**：

- **窗格 A：** Planner Agent（例如 Antigravity 或 Claude Code）
- **窗格 B：** Executor Agent（例如 Pi 或 Codex CLI）
- **窗格 C *（可选）*：** `orbit tui` 侧边伴随驾驶舱

### 第 1 步 — 在窗格 A 用 `/create-task` 创建并绑定 Planner

=== "引导式技能（推荐）"

    在**窗格 A** 直接输入：

    ```text
    /create-task 将冷启动耗时降到 12 秒以内
    ```

    *（Pi：`/skill:create-task` · Codex CLI：`$create-task`。）*

    在单屏选择中确认：

    - **协作模式：** `cowork（推荐）`
    - **唤醒模式：** `auto-wake（推荐）` *（无需 `trust.json` 即可直接启用）*
    - **绑定角色：** `planner（推荐）`
    - **传输协议：** 选择当前终端传输（`herdr_pane`、`rex_block` 或 `tmux_pane`）

    一步完成创建 `.orbit/tasks/startup_latency/` 与绑定窗格 A。

=== "直接用 CLI"

    ```bash
    orbit init-task --task startup_latency --goal "将冷启动耗时降到 12 秒以内" --by planner --mode cowork
    orbit bind --task startup_latency --role planner --session planner/agy-live \
      --harness antigravity --transport rex_block
    ```

    *（可按需将 `rex_block` 替换为 `herdr_pane` 或 `tmux_pane`；Orbit 会自动读取 `$HERDR_PANE_ID`、`$REX_BLOCK` 或 `$TMUX_PANE`。）*

### 第 2 步 — 在窗格 B 用 `/bind-task` 绑定 Executor

在**窗格 B**（更快的 Executor Agent）运行 **`/bind-task`**：

=== "引导式技能（推荐）"

    ```text
    /bind-task
    ```

    *（Pi：`/skill:bind-task` · Codex CLI：`$bind-task`。）*

    选择 **`startup_latency` → `executor` → 对应终端传输协议**（`herdr_pane` / `rex_block` / `tmux_pane`）。Orbit 会先检查窗格 B 是否已绑定其他任务，绑定后**仅加载** `ORBIT.md`、`startup_latency/state.md` 与当前阶段计划。

=== "直接用 CLI"

    ```bash
    orbit bind --task startup_latency --role executor --session executor/pi-live \
      --harness pi --transport rex_block
    ```

### 第 3 步 — 在窗格 C 打开 `orbit tui`（自动检测并启动 `orbitd`）

```bash
orbit tui
```

若 `orbitd` 尚未运行，在启动弹出的健康检测对话框直接按 **`Enter`** 即可后台启动*（无 TUI 场景可手动运行 `orbit daemon start --background --root .`）*。

*你应该看到：* `startup_latency` 的看板同时列出已绑定的 `planner` 与 `executor`，以及左下角状态栏中的 **`● orbitd · ● termd · auto-wake 0/50`**。

---

## 第 4 步 — 体验 Planner ↔ Executor 自动唤醒闭环

1. **Planner 制定计划并交接（窗格 A）：** 写好阶段方案与验收命令（例如 `stages/01_lazy_load.md`）后运行：
   ```bash
   orbit handoff --task startup_latency --by planner --state ready \
     --next "Executor: 实现延迟配置加载并运行 pytest tests/test_startup.py" \
     --msg "方案与验收标准已写入 stages/01_lazy_load.md"
   ```
   **自动发生的事：** `orbitd` 检测到 `auto-wake`（`always_on`）与已绑定 `executor` 席位，直接把唤醒提示注入**窗格 B**！
2. **Executor 实现并回传证据（窗格 B）：** Executor 在窗格 B 实时苏醒，完成修改、跑通测试后交回：
   ```bash
   orbit handoff --task startup_latency --by executor --state review \
     --next "Planner: 复核 git diff 与 pytest 原始输出" \
     --msg "已完成延迟加载；pytest tests/test_startup.py 12/12 通过，冷启动 8.4s"
   ```
   **自动发生的事：** `orbitd` 自动唤醒**窗格 A**（Planner），立刻审查真实代码差异与原始测试输出！
3. **Planner 独立复核并收尾（窗格 A）：** Planner 亲自审查真实 diff（绝不轻信总结），通过 `orbit decide` 记录确认结论，然后派发下一片或标记 `done`。

!!! tip "内置循环熔断保护"
    每个 `auto-wake` 任务都默认启用 `max_hops` 熔断器（默认连续 `50` 次 Agent 互唤自动停机等待人工介入，可通过 `orbit mode --max-hops <1..100>` 调整）；每次人工确认后自动重置 `hop_count` 为 `0`。

---

## 更喜欢纯手动交接？

随时可关闭任意任务的自动唤醒（无需守护进程）：

- 在 `/create-task` 中选 **`manual`**，或执行 `orbit init-task --execution manual`，也可以在 `orbit tui` 中按 **`M`** 键（或点击左下角 `auto-wake` 状态块）随时在 `auto-wake` 与 `manual` 之间切换。

---

## 中途换窗口或切换 Harness

上下文快满？关掉当前对话，在**任意**支持的 Harness 中新开会话运行 `/bind-task`，即可从 `state.md` 无损接力。

---

## 下一步

- 掌握 4 个驾驶舱标签页（看板 / 智能体 / 文件 / 差异）：[终端驾驶舱（`orbit tui`）](../guides/tui.md)
- 查看并行 worktree、GPU/端口锁与无头双 ACP 配方：[典型用例](../guides/use-cases.md)
- 深入了解 ACP v1 适配器、模型配置与权限策略：[ACP Always-On 自动唤醒](../guides/acp-always-on.md)
