# 典型用例

Orbit 随任务规模按需伸缩——从 30 秒单会话 Solo 起步，升级到基于 **Herdr / Rex / tmux** 的实时同会话 `auto-wake` 多 Agent 协同，再到多任务并行 worktree 与无头双 ACP 自动化。

---

## 1. 首次上手 Solo 任务 — 快速修 Bug 或聚焦需求（单会话）

**适用场景：** 单个 Agent 即可端到端完成设计、实现与测试，但你仍希望保留可审计决策、跨压缩断点续做和 TUI 可视化看板。

```text
# 在编码 Agent CLI 中直接触发（Antigravity / Claude Code 用 /create-task；Pi 用 /skill:create-task；Codex 用 $create-task）：
/create-task 将 HTTP 重试超时上限设为 3 秒并补回归测试
```

在单屏选择器中选 **`solo`**（也可以先在终端执行 `orbit init-task --task fix_retry_timeout --goal "将 HTTP 重试超时上限设为 3 秒" --by solo --mode solo`，再用 `/bind-task fix_retry_timeout solo` 绑定）。

- 在 `.orbit/tasks/fix_retry_timeout/state.md` 记录 `Mode: solo`，小任务无需编写 `stages/`。
- 中途需要引入 Executor 协助？随时切到 `cowork` 并在第二个终端运行 `/bind-task` 接入同一块任务板。

---

## 2. 推荐：实时同会话 `auto-wake` 协同 — Herdr / Rex / tmux

**适用场景：** 用高推理模型当 **Planner**（如 Antigravity / Claude Opus），搭配更快更省成本的 **Executor**（如 Pi / Codex / Sonnet），让双方在**你眼前打开的交互式终端窗格里**自动来回唤醒推进切片，同时你可以随时插话或授权。

| 角色 | 推荐模型档位 | 负责内容 |
|---|---|---|
| **Planner** | 高推理 / 高思考模型 | 范围界定、阶段计划、核心代码、验收测试，以及对真实 diff 与原始日志做**独立复核** |
| **Executor** | 更快、低成本模型 | 边界清晰的子切片、在 `runs/` 下迭代构建/测试循环与原始证据回报 |
| **Reviewer** *（可选）* | 独立第二模型 | 高风险或安全敏感改动的二次审计 |

### 3 步搭好实时协同

- **原生一体化模式（`native_termd`，推荐）：** 打开 `orbit tui` 并在启动弹窗按 **`Enter`** 启动 `orbitd + termd`，按 **`2`** 进入「智能体」，按 **`N`** 新建 `cowork` + `auto-wake` 任务，再连按两次 **`n`** 直接在 `orbit tui` 内拉起并绑定 `planner` 与 `executor`（`Enter` 输入，`Ctrl+]` `Esc` 返回导航）。
- **外部复用器伴随模式（Rex / Herdr / tmux）：**
  1. **窗格 A（Planner）：** 运行 `/create-task <目标>` → 确认 **`cowork`**、**`auto-wake`**、**`planner`** 以及当前终端传输协议（**`herdr_pane`**、**`rex_block`** 或 **`tmux_pane`**）。
  2. **窗格 B（Executor）：** 运行 `/bind-task` → 选定该任务、**`executor`** 及对应的终端传输协议（`herdr_pane` / `rex_block` / `tmux_pane`）。
  3. **窗格 C（驾驶舱）：** 直接打开 `orbit tui`，并在启动弹出的 `orbitd Health Check` 对话框按 **`Enter`** 后台启动 `orbitd`*（无需单独手动执行 `orbit daemon start`）*：
     ```bash
     orbit tui
     ```

### 实时体验亮点

- Planner 执行 `orbit handoff --state ready --next "Executor: ..."` 后，`orbitd` 直接把唤醒消息注入 **窗格 B** 的交互式会话。
- Executor 跑通测试执行 `orbit handoff --state review --next "Planner: ..."` 后，`orbitd` 自动唤醒 **窗格 A** 做真实 diff 与日志复核。
- 在 **`orbit tui`** 中，左侧任务栏会用动态旋转图标 `◐ working` 显示正在工作的任务；当 Agent 停下请求授权脚本或让你做选择时，会自动切为琥珀色 `→ review` 并移入 **`NEEDS YOU`**。

![Rex 多 Agent 协同引导图：orbit tui 伴随驾驶舱配合 Pi Executor、Antigravity Planner 与 orbitd 自动唤醒](../assets/display-case01-guided.png)

*Rex 真实开发示例：左侧 `orbit tui` 监控 4 个并行任务（`auto-wake` + `rex_block` 席位），右侧并行运行 Pi（上）与 Antigravity（下）。*

---

## 3. 多任务并行与多 Executor — Linked Worktree + 资源锁

**适用场景：** 同一仓库同时推进 2–4 个并行任务，或多个 Executor 共享同一台机器的 GPU / 端口。

1. **为每个并行任务创建一个 linked Git worktree + 分支**（由该任务的 Planner 与 Executor 共用，而不是只把 Executor 放进 worktree 而 Planner 留在 `main`；所有 linked worktree 自动共享同一份 `.orbit/` 根目录）：
   ```bash
   orbit worktree add ../myrepo-bugfix --branch fix/retry-timeout
   ```
2. **启动 GPU/端口任务前申请互斥锁**（`--ttl` 单位为秒，例如 `14400` = 4 小时）：
   ```bash
   orbit claim --task my_task --session executor/gpu-1 --resource gpu/0 --pid $$ --ttl 14400
   ```
3. **在 `orbit tui` 一屏监控所有并行任务：**
   - 顶部栏用高亮胶囊突出当前聚焦任务（`◐ orbit_bug_fix`），绝不与右侧 `看板  实时  文件  差异` 重叠。
   - 左侧任务栏将所有任务清晰分为 **`NEEDS YOU`** 与 **`ACTIVE`**，右侧对齐状态列一眼捕捉全局进度。
4. **完成后释放锁**（或在 `orbit tui` 中选中锁按 `x`）：
   ```bash
   orbit release --task my_task --session executor/gpu-1 --claim <claim_id>
   ```

---

## 4. 无头双 ACP `auto-wake` 协同 — 无需终端复用器

**适用场景：** 不想为每个角色常驻打开终端窗格，希望通过 JSON-RPC **ACP v1** 在后台自动互唤，并在 `orbit tui` 的 `2 实时` 标签统一监控与审批权限。

!!! warning "ACP 不支持热加载到已打开的交互式 Agent 会话"
    ACP 唤醒是在后台通过 JSON-RPC stdio 无头执行的，**不会热加载到你已打开的交互式 Agent 终端里**。请在 `orbit tui` 的 `2 实时` 标签查看流式进度并按 `a`/`y`/`n` 审批 `[PERM]` 权限；如需在唤醒完成后与该 Agent 直接对话，请重新进入/恢复其自身会话（如 `agy --resume <id>`、`pi --session <id>`）。如果希望在当前交互式终端里实时观看并直接对话，请优先使用**方案 2（`herdr_pane` / `rex_block` / `tmux_pane`）**。

```bash
# 1. 为每个任务创建一个 linked worktree + 分支（Planner 与 Executor 共用，自动共享同一套 .orbit/）
orbit worktree add ../myrepo-task-a --branch task/my-task

# 2. 配置并探测 ACP Harness（零 Token 消耗）
orbit acp use antigravity pi --format text
orbit acp doctor --format text

# 3. 通过 ACP v1 绑定两个席位
orbit bind --task my_task --role planner --session planner/agy-acp \
  --harness antigravity --transport acp --latest --cwd ../myrepo-task-a --replace
orbit bind --task my_task --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --cwd ../myrepo-task-a --replace

# 4. 配置权限策略与 10 跳熔断器
orbit mode --task my_task \
  --execution auto-wake --acp-permissions workspace_auto --max-hops 10

# 5. 打开 orbit tui（启动弹窗按 Enter 一键启动 orbitd），并在标签 2（实时）监控
orbit tui
```

---

## 5. 无损分叉支线调研（`/fork-task`）

想尝试高风险替代方案或排查支线问题，又不污染主任务板？

```text
/fork-task startup_latency alt_lazy_loader "测试按需懒加载而不改动主计划"
```

新建 `.orbit/tasks/alt_lazy_loader/` 并提炼上下文，同时保证原任务板与资源锁字节级不动。

---

## 6. 干净断点续做与跨 Harness 接力（`/bind-task`）

上下文快满、从 Antigravity 换到 Claude Code / Pi，或隔天继续推进：

1. 一行确认当前活跃任务：`orbit status --format text`
2. 在**任意**支持的 Harness 中新开会话运行：
   ```text
   /bind-task
   ```
   *（或直接带参数 `/bind-task my_task planner`。）*
3. Orbit 绑定新会话并**仅加载** `ORBIT.md`、`tasks/my_task/state.md` 与当前阶段计划，给你干净上下文窗口与完整决策/交接历史。
