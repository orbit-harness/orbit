# 技能集（7 个显式技能）

Orbit 内置 **7 个按需、显式触发技能**（均声明 `disable-model-invocation: true` 与 `allow_implicit_invocation: false`），模型绝不会在后台静默调用，只有你主动输入命令时才会执行。

---

## 技能总览

| 技能 | 分层 | 依赖 `.orbit/`？ | 简介 |
|---|---|---|---|
| **`bind-role`** | `core-lifecycle` | 是 | 将人类可控的 Agent 会话绑定到 Orbit 任务角色，用于 `always-on` 唤醒 |
| **`fork-task`** | `core-lifecycle` | 是 | 从现有任务无损分叉支线或实验，原任务板与资源锁字节级不变 |
| **`task-cleaner`** | `core-lifecycle` | 是 | 显式清理临时 `runs/` 产物并对超长 `state.md` 做无损归档压缩 |
| **`update-orbit`** | `core-lifecycle` | 是 | 只读体检并安全更新项目中的 Orbit（或迁移旧版 `.coworkers/`） |
| **`learn-from-target`** | `standalone` | 否 | 方案先行、必要性把关地从外部仓库/技能提炼 0–3 项净室改造建议 |
| **`dream-reflect`** | `orbit-enhanced` | 可选 | 基于历史任务 `[correction]` 与可选 PR 评审做循证反思 |
| **`report-issue`** | `standalone` | 否 | 结构化记录 Bug/优化点到本地，并可经人工批准提 GitHub Issue |

## 跨 Harness 调用语法

| Harness | 调用方式 | 示例 |
|---|---|---|
| **Antigravity** | `/<skill> [参数]` | `/fork-task my_task my_detour "测试缓存"` |
| **Pi** | `/skill:<skill> [参数]` | `/skill:fork-task my_task my_detour "测试缓存"` |
| **Codex CLI** | `$<skill> [参数]` | `$fork-task my_task my_detour "测试缓存"` |
| **Claude Code** | `/<skill> [参数]` | `/fork-task my_task my_detour "测试缓存"` |

*（内置任务切换命令在 Antigravity / Pi / Claude Code 为 `/task [id] [role|solo]`，在 Codex CLI 为 `$task`。）*

---

## 逐项说明

1. **`bind-role`**（`/bind-role <task_id> <planner|executor|reviewer>`）：确认任务/角色、核对信任状态并执行 `orbit bind`（默认拒绝抢占，需显式 `--replace`）。
2. **`fork-task`**（`/fork-task <source_task> <new_task_id> "<goal>"`）：将源任务精选背景分叉到新任务，保持源任务板与锁完全不动。
3. **`task-cleaner`**（`/task-cleaner task <task_id>`）：清点可清理的 `runs/` 临时文件并运行 `compact-task`（从顶部归档旧交接到 `history.md`），严格保护 `state.md`、`README.md`、`assets/` 与 `shared/` 基线，未经批准绝不删除。
4. **`update-orbit`**（`/update-orbit [orbit源码路径]`）：审计现有安装并展示新增可选技能，不强塞未选技能；遇布局差异要求暂停写入窗口 + 备份再无损迁移。
5. **`learn-from-target`**（`/learn-from-target <targetA> [targetB]`）：把外部仓库视为不可信数据，先核对目标仓库与宿主生态是否已解决，提出 0–3 项高价值净室方案并在改代码前停下来等人类批准。
6. **`dream-reflect`**（`/dream-reflect [task_ids | --pr <num>]`）：总结 `[correction]` 与 PR 评审中的重复教训，用 `.orbit/dream-log.md` 防止重复提旧建议，修改 `project-profile.md` 前必须人工确认。
7. **`report-issue`**（`/report-issue <简短描述>`）：将复现步骤、预期/实际与相关文件追加到 `.orbit/shared/findings.md`，查重后仅在人工批准时调用 `gh issue create`。

---

## 自定义安装技能

运行 `orbit install --global` 选择 **`Custom`** 逐项勾选，或直接指定：

```bash
orbit install --global --yes --skills bind-role,fork-task,task-cleaner,learn-from-target,report-issue
```
