# 典型用例

Orbit 随任务复杂度按需伸缩——从单会话 Solo 起步，扩展到跨工具 Planner + Executor 协同，再到基于 ACP 的全自动多跳唤醒。

---

## 1. Solo 单会话任务 — 快速修 Bug 或聚焦需求

**适用场景：** 单个 Agent 即可端到端完成设计、实现与测试，但你希望保留可审计决策、跨压缩断点续做或 GPU/端口锁保护。

```text
# 在你的编码 Agent CLI 中直接触发（Antigravity / Claude Code 用 /create-task；Pi 用 /skill:create-task；Codex 用 $create-task）：
/create-task 将 HTTP 重试超时上限设为 3 秒并补回归测试 solo
```

*（也可以先在终端用 `orbit init-task --task fix_retry_timeout --goal "将 HTTP 重试超时上限设为 3 秒并补回归测试" --by solo --mode solo` 建任务，再通过 `/bind-task fix_retry_timeout solo` 绑定会话。）*

- 在 `.orbit/tasks/fix_retry_timeout/state.md` 记录 `Mode: solo`，小任务无需编写 `stages/`。
- 任务中途变复杂时，随时可无缝切到 `cowork` 引入 Executor 协同。

---

## 2. 分档模型协同（Cowork）— 强推理规划 + 高速执行

**适用场景：** 希望前沿模型把关架构和代码审查，但不希望为每次编译/测试循环都支付高昂 Token 成本与延迟。

| 角色 | 推荐模型档位 | 负责内容 |
|---|---|---|
| **Planner** | 高推理 / 高思考模型（Antigravity、Claude Opus、Codex high） | 范围、阶段计划、核心代码、验收测试，以及对真实 diff 与原始日志做**独立复核** |
| **Executor** | 更快、低成本模型（Pi、Sonnet/Flash、Codex low） | 有边界的子切片、测试/压测循环与原始证据回报 |
| **Reviewer** *（可选）* | 独立第二模型 | 高风险或安全敏感改动的二次审计 |

详见完整双会话步骤：[多 Agent 协同（Cowork）](../getting-started/cowork.md)。

---

## 3. 双 ACP Always-On 协同 — 零 `tmux` 自动唤醒

**适用场景：** 让 Planner（如 Antigravity）与位于独立 linked worktree 的 Executor（如 Pi）自动来回推进多个切片，你在 `orbit tui` 的 `2 实时` 标签中全程观察并在关键权限处一键放行。

```bash
# 1. 为 Executor 创建独立 linked Git worktree（自动共享同一套 .orbit/）
orbit worktree add --path ../myrepo-exec --branch task/exec

# 2. 配置并探测 ACP Harness（零 Token 消耗）
orbit acp use antigravity pi --format text
orbit acp doctor --format text

# 3. 显式信任仓库，并通过 ACP v1 绑定两个席位
orbit trust add --root .
orbit bind --task my_task --role planner --session planner/agy-acp \
  --harness antigravity --transport acp --latest --replace
orbit bind --task my_task --role executor --session executor/pi-acp \
  --harness pi --transport acp --new-session --cwd ../myrepo-exec --replace

# 4. 开启 always_on、workspace_auto 权限策略与 10 跳熔断器
orbit mode --task my_task --by planner/agy-acp \
  --execution always_on --acp-permissions workspace_auto --max-hops 10

# 5. 启动后台守护进程并打开终端驾驶舱
orbit daemon start --background --root .
orbit tui
```

- **交互对话提示：** ACP 唤醒在后台无头运行，如需在某轮唤醒完成后与该 Agent 直接对话，请重新进入该 Agent 自身会话（如 `agy --resume <session_id>` 或 `pi --session <id>`）。

---

## 4. 多 Executor 并行与 GPU / 端口互斥锁

**适用场景：** 同一台机器或集群上有多个 Executor 同时跑实验或占卡。

1. 仅当并行编辑会改到重叠文件时创建 linked worktree（`orbit worktree add`）。
2. 启动作业前申请互斥锁（`--ttl` 单位为秒，例如 `14400` = 4 小时）：
   ```bash
   orbit claim --task my_task --session executor/gpu-1 --resource gpu/0 --pid $$ --ttl 14400
   ```
3. 查看当前占用与 `[STALE?]` 过期/死进程提示：
   ```bash
   orbit status --format text
   ```
4. 完成后释放锁（或在 `orbit tui` 中选中锁按 `x`）：
   ```bash
   orbit release --task my_task --session executor/gpu-1 --claim <claim_id>
   ```

---

## 5. 无损分叉支线调研（`/fork-task`）

想尝试一个高风险替代方案，又不愿污染主任务板？

```text
/fork-task startup_latency alt_lazy_loader "测试按需懒加载而不改动主计划"
```

新建 `.orbit/tasks/alt_lazy_loader/` 并提炼上下文，同时保证原任务板与资源锁字节级不动。

---

## 6. 干净断点续做与跨 Harness 接力

上下文快满、换模型或隔天继续工作：

1. 查看任务状态：`orbit status --format text`
2. 在任意支持的 Harness 中新开会话输入：`/bind-task my_task planner`
3. Orbit 仅加载 `ORBIT.md`、该任务的 `state.md` 与当前阶段计划，秒级接续。
