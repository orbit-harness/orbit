# CLI 命令参考

几乎所有 `orbit` 命令均支持 `--root <ROOT>`（默认依次读取 `ORBIT_TARGET_ROOT`、向上查找 `ORBIT.md`/`.orbit/` 或 Git common dir）、`--timeout <秒>` 与 `--format json | text`。

直接运行无参数的 `orbit` 可查看当前工作区摘要或快速上手卡片；运行 `orbit <子命令> --help` 查看完整参数。所有配置文件说明见 [配置文件说明](configuration.md)。

---

## 安装、初始化与体检

| 命令 | 作用说明 | 示例 |
|---|---|---|
| `orbit` *（无参数）* | 在 Orbit 仓库内输出当前摘要，在空目录输出精简快速上手卡片 | `orbit` |
| `orbit install --global` | 交互式中英文向导安装（`--yes`、`--profile full\|core\|minimal`、`--skills`、`--harnesses`、`--lang en\|zh`、`--dry-run`） | `orbit install --global` |
| `orbit init` | 在任意 Git 仓库、worktree 或普通文件夹初始化 `ORBIT.md` 与 `.orbit/`（`--vendor` 附带 `coord.py`） | `orbit init` |
| `orbit update` | 校验 `SHA256SUMS` 的在线（或 `--source-dir` 离线）自更新，附带 `CHANGELOG.md` 增量（`--dry-run` / `--apply` / `--yes`） | `orbit update` |
| `orbit uninstall` | 安全优先的全局或 `--repo` 卸载（默认保留 `~/.config/orbit/` 与项目 `.orbit/tasks/`，传 `--purge` / `--purge-tasks` 才彻底删除） | `orbit uninstall --dry-run` |
| `orbit doctor` | 严格只读健康体检（schema、断行 JSONL、死链、过期锁） | `orbit doctor --format text` |
| `orbit migrate` | 暂停写入 + 备份门禁的无损 `v4` Markdown → `v5` JsonlDir 迁移 | `orbit migrate --dry-run` |
| `orbit guide [topic]` | 打印编译期内置的离线指南（如 `trust`、`tools`） | `orbit guide trust` |

---

## 任务、交接、决策与切片

| 命令 | 作用说明 | 示例 |
|---|---|---|
| `orbit status` | 只读查看全局或单任务（`--task <id>`）状态与 `[STALE?]` 提示 | `orbit status --format text` |
| `orbit init-task` | 创建任务工作单元（`.orbit/tasks/<id>/`，支持 `cowork` / `solo`，默认 `--execution auto-wake`，传 `--execution manual` 切回手动；兼容别名 `always-on`） | `orbit init-task --task hello --goal "修复超时" --by planner --mode solo` |
| `orbit handoff` | CAS 原子提交交接，更新 `State` 与 `Next`（`--no-wake` / `--wake`） | `orbit handoff --task hello --by planner --state ready --next "Executor: 跑测试" --msg "已就绪"` |
| `orbit decide` | 原子记录决策（`--kind correction` 标记纠偏供反思复盘） | `orbit decide --task hello --by planner --msg "采用 JSONL 单一事实源"` |
| `orbit set-state` | 切换任务状态（`ready`、`running`、`blocked`、`review`、`done`、`cancelled`） | `orbit set-state --task hello --state done --by planner` |
| `orbit slice` | 管理并行切片（`upsert`、`list`、`ready`）与依赖 DAG | `orbit slice upsert --task hello --slice s1 --title "补测试" --by planner` |
| `orbit ready` | 列出无阻塞就绪任务或切片（遵循 `blocks` 依赖边） | `orbit ready --task hello --format text` |
| `orbit card` | 创建/列出/应答人工决策卡（`select`、`confirm`、`input`、`editor`） | `orbit card list --task hello` |
| `orbit exec` | 受控运行命令并落盘 `runs/<run_id>/{output.log,run.json}` | `orbit exec --task hello -- pytest` |

---

## 资源锁、Worktree 与本地检索

| 命令 | 作用说明 |
|---|---|
| `orbit claim` | 申请独占资源锁（`--task`、`--session`、`--resource`、`--pid`、`--ttl <秒>`） |
| `orbit release` | 释放活跃资源锁（`--task <id> --session <session> --claim <claim_id>`） |
| `orbit worktree` | 管理共享同一 `.orbit/` 根目录的 Git linked worktree |
| `orbit index` / `orbit search` | `orbit search` 直接扫描 `.orbit/`（始终最新，无 SQLite 缓存）；`orbit index {search,rebuild,status}` 仅保留一个过渡版本并废弃，stdout JSON 保持不变、弃用提示输出到 stderr |

---

## 唤醒传输协议、ACP Always-On、席位与守护进程

| 命令 | 作用说明 |
|---|---|
| `orbit transport doctor` | 诊断本机可用的唤醒传输协议（`herdr_pane`、`rex_block`、`tmux_pane`、`acp`、`external_card`）并解释当前选择 |
| `orbit transport use <backend>` | 保存首选默认唤醒传输（`auto`、`herdr_pane`、`rex_block`、`tmux_pane`、`acp`、`external_card`），支持全局或 `--local` |
| `orbit transport config` | 配置回退优先级（`--fallback`）或后端二进制/socket 路径（`--bin`、`--socket`） |
| `orbit watch --task <id> --role <r>` | 聚焦或附着到交互式终端席位（`herdr_pane`、`rex_block`、`tmux_pane`）实现同会话实时观察 |
| `orbit acp list` | 查看全部 14 个 ACP v1 Harness 及本机可用状态 |
| `orbit acp use <harnesses...>` | 保存默认探测的 ACP Harness（全局或 `--local` 仓库） |
| `orbit acp doctor` | 实时探测已配置（或 `--all` / `--harness`）的 ACP 适配器（零 Token） |
| `orbit acp sessions --harness <h>` | 列出可恢复的 ACP 会话（`initialize` + `session/list`） |
| `orbit acp models --harness <h>` | 实时发现适配器支持的模型与思考档位（零 Token） |
| `orbit acp config` | 查看/设置默认模型、思考档位及 Live 面板显示参数 |
| `orbit acp logs --task <id>` | 输出合并后的 ACP 实时日志（`acp_events.jsonl`） |
| `orbit bind` / `unbind` / `seats` | 绑定/解绑/查看人类控制的角色席位（`--transport herdr_pane\|rex_block\|tmux_pane\|acp\|external_card`、`--handle`、`--acp-session`、`--replace`） |
| `orbit mode` | 设置 `auto-wake`（默认；兼容别名 `always-on`）或 `manual`、`--acp-permissions`、`--max-hops`、`--reset-hops`（`--by` 可省略，默认 `human`） |
| `orbit wake` | 为已绑定角色显式入队唤醒（`--force` 可绕过草稿/忙碌软延迟，仍保留策略与席位检查） |
| `orbit daemon start\|status\|stop\|tick` | 管理后台唤醒守护进程 `orbitd` |
| `orbit run` | 托管运行会话（启动自动绑定、退出自动解绑） |

---

## 终端驾驶舱

| 命令 | 作用说明 |
|---|---|
| `orbit tui` | 启动原生 4 标签 Ratatui 终端驾驶舱（`--theme`、`--ascii`、`--task`、`--readonly`） |
