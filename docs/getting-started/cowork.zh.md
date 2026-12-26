# 多 Agent 协同（Cowork）

在完成单会话的 [第一个任务](first-task.md) 后，**Cowork** 让**两个（或更多）Agent 会话围绕同一个任务协同工作**——哪怕它们使用完全不同的模型或 Harness（例如 Antigravity 做 Planner + Pi 或 Codex 做 Executor）。

本页仅使用**手动交接（manual）**，不需要守护进程、`trust.json` 或 `always-on` 配置。

---

## 为什么要在一个任务上拆分角色？

| 角色 | 推荐模型档位 | 职责 |
|---|---|---|
| **Planner** | 高推理 / 高思考模型 | 范围界定、方案设计、核心代码、验收测试，以及对真实代码 diff 与原始日志做**独立怀疑式复核** |
| **Executor** | 更快、低成本模型 | 边界清晰的子切片实现、在 `runs/` 下迭代编译与测试循环、回报原始证据 |
| **Reviewer** *（可选）* | 独立第二模型 | 对高风险或安全敏感改动做额外审计 |

所有角色共享同一个任务目录（`.orbit/tasks/<id>/state.md`）作为工作单元，无需把冗长聊天记录来回复制粘贴。

---

## 第 1 步 — 在终端 A 用 `/create-task` 冷启动 `cowork` 任务

在**终端 A** 打开高推理 Planner Agent，直接运行：

=== "引导式技能（推荐）"

    ```text
    /create-task 将冷启动耗时降到 12 秒以内
    ```

    在单屏选择中确认 **`cowork（推荐）` → `planner（推荐）` → 传输协议**（`herdr_pane` / `rex_block` / `tmux_pane` / `acp` / `external_card`），一步完成创建 `.orbit/tasks/startup_latency/` 并绑定终端 A 为 `planner`。

=== "直接用 CLI"

    ```bash
    orbit init-task --task startup_latency --goal "将冷启动耗时降到 12 秒以内" --by planner --mode cowork
    ```

    然后在终端 A 的 Planner 对话中运行 `/bind-task startup_latency planner`。

*命令说明：* 创建 `.orbit/tasks/startup_latency/` 并设置 `Mode: cowork`，任务板会自动区分 Planner 与 Executor 角色。

---

## 第 2 步 — Planner 制定计划并交接（终端 A）

1. *（若第 1 步已通过 `/create-task` 绑定，可直接跳过。）* 否则运行 `/bind-task startup_latency planner`。
2. 明确实现方案与验收测试命令（多步骤任务可写入 `.orbit/tasks/startup_latency/stages/01_<name>.md`）。
3. 执行 `orbit handoff` 把清晰边界的切片交给 Executor：
   ```bash
   orbit handoff --task startup_latency --by planner --state ready \
     --next "Executor: 实现延迟配置加载并运行 pytest tests/test_startup.py" \
     --msg "方案与验收标准已写入 stages/01_lazy_load.md"
   ```

*命令说明：* `orbit handoff` 以 CAS 原子方式更新 `state.md` 中的 `State`、`Next` 责任人与交接历史。

*你应该看到：* `orbit status --format text`（及 `orbit tui`）立即显示 `State: ready` 与 `Next: Executor: ...`。

---

## 第 3 步 — Executor 执行并回传证据（终端 B）

1. 在**终端 B** 打开更快的 Executor Agent（同工具或跨工具皆可），用 **`/bind-task`** 绑定为 Executor（直接输入 `/bind-task` 即可单屏选择，或附带参数）：
   ```text
   /bind-task startup_latency executor
   ```
   *（Pi：`/skill:bind-task startup_latency executor` · Codex CLI：`$bind-task startup_latency executor`。）*
2. Executor **只读取** `ORBIT.md`、`.orbit/tasks/startup_latency/state.md` 与当前阶段计划，保持极低上下文成本。
3. 完成修改并跑通测试后，把原始验证证据交回 Planner 复核：
   ```bash
   orbit handoff --task startup_latency --by executor --state review \
     --next "Planner: 复核 git diff 与 pytest 原始输出" \
     --msg "已完成延迟加载；pytest tests/test_startup.py 12/12 通过，冷启动 8.4s"
   ```

*你应该看到：* 任务状态变为 `review`，`Next` 指向 `Planner`。

---

## 第 4 步 — Planner 独立复核并收尾（终端 A）

回到**终端 A**（或在 `orbit tui` 的 `4 差异` 标签中）：

1. 亲自检查真实 `git diff` 与原始测试日志——绝不轻信口头总结。
2. 用 `orbit decide` 记录经确认的关键决策：
   ```bash
   orbit decide --task startup_latency --by planner --msg "验收通过延迟配置加载（冷启动 8.4s，12/12 测试通过）"
   ```
3. 继续派发下一阶段（`--state ready`），或将任务标记完成：`orbit set-state --task startup_latency --state done --by planner`。

---

## 中途换窗口或切换 Harness

上下文快满或需要换工具？随时新开会话并两行接续：

```bash
orbit status --format text          # 确认任务 ID 与当前 Next 动作
```

```text
/bind-task startup_latency planner       # 直接从 state.md 无损接力
```

---

## 可选进阶

- 在终端里可视化审查任务板、文件与 6 层 Diff：[终端驾驶舱（`orbit tui`）](../guides/tui.md)
- 让 Planner ↔ Executor 在交接时自动唤醒对方：[ACP Always-On 自动唤醒](../guides/acp-always-on.md)
- 多 Executor 并行与 GPU/端口资源锁：[典型用例](../guides/use-cases.md)
