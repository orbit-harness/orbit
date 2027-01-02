# 更新与卸载

Orbit 支持一次全局更新全部仓库（强制校验 `SHA256SUMS`），且默认执行**安全卸载**。除非显式传入 `--repo --purge-tasks`，各项目内已有的 `.orbit/tasks/` 任务板会保留。

`orbit update` 升级已安装二进制，并刷新全局技能 / 模板 / Orbit 管理的 Hook。它**不会**重新打开安装向导。更新后若要改语言、Harness、技能、唤醒传输或 Hook，请在交互终端运行 `orbit install --global` 并选择 **重新配置**。

---

## 1. 全局更新 Orbit

### 版本通道

| 命令 | 目标 |
|---|---|
| `orbit update` | 最新**正式版** GitHub Release（`/releases/latest`）。忽略预发布版。 |
| `orbit update --version <tag>` | 指定标签，包括 `v0.3.7-rc.6` 这类预发布版。 |
| `orbit update --pre` | 发布列表中的最新版本，包含预发布版。传入 `--version` 时忽略。 |

Orbit 在下载前按 SemVer 比较在线选中的版本和已安装版本。例如，`0.3.7-rc.3` 高于 `0.3.6`，此时即使运行 `orbit update --dry-run` 也会拒绝降级。用 `orbit update --pre` 纳入预发布版。如需主动降级，可用 `--version v0.3.6` 固定标签，或指定 `--force`。

### 应用更新后

运行 `orbit update --apply` 后，支持守护进程的构建会尝试用新二进制重启已登记仓库中正在运行的 `orbitd`，不会启动空闲仓库的守护进程。查看 JSON 的 `restarted_daemons` 列表。在仍使用旧版本的仓库中运行 `orbit daemon status --format text` 检查，用 `orbit daemon start --background` 重试。

启用钩子时，`hook_reload_hints` 会列出重载步骤。Pi 可运行 `/reload`，Antigravity 可运行 `/skills reload`，两者也可直接重启会话。Claude Code 和 OpenCode 需重启会话。重启 Codex CLI 后，如仍需确认信任，请运行 `/hooks`。

### 通过 `orbit update`（CLI）

```bash
# 交互式在线自更新（自动拉取 GitHub Releases、校验 SHA256SUMS 并展示 CHANGELOG 增量）：
orbit update

# 仅预演变更，不修改磁盘文件：
orbit update --dry-run

# 无人值守应用更新（跳过确认提示）：
orbit update --yes          # 等价于：orbit update --apply

# 固定到指定标签：
orbit update --version v0.3.7-rc.6 --dry-run
orbit update --version v0.3.7-rc.6 --yes

# 解析“最新”时包含预发布版：
orbit update --pre --dry-run

# 即使当前已是目标版本，仍强制重新下载并刷新技能 / Hook：
orbit update --yes --force
```

在交互终端上，不带 `--dry-run` / `--apply` / `--yes` 的 `orbit update` 会先打印已校验预览，并询问是否应用。若当前版本已等于解析出的目标版本，则打印已是最新并退出，除非传入 `--force`。

### `orbit update` 会更新什么、绝不会碰什么

**会更新 / 刷新**

- `~/.local/bin/orbit`（或 `--bin-dir`）中的二进制
- 已选 Harness 技能目录与 `~/.config/orbit/share/` 下的全局技能和模板
- `settings.json` 里已保存 Harness 的 Orbit 管理 Hook / 扩展适配器（除非 `enable_agent_hooks` 为 `false`）
- 刷新会重写的 `settings.json` 字段，主要是 `orbit_version` 与 `updated_at`。已保存的语言、Harness 列表、技能、传输协议和 `enable_agent_hooks` 会沿用

**绝不会改动**

- 各仓库已有的 `.orbit/tasks/<id>/` 任务状态（`state.md`、`state.json`、`events.jsonl`、记录文件）
- `ORBIT.md` 及其他仓库看板文件
- 用户自有、非 Orbit 的 Hook 与配置（例如 Herdr / Orca 条目、自定义技能、`~/.codex/config.toml`）
- 你自行写入的 `~/.config/orbit/settings.json` 内容，上述刷新字段除外

更新后可随时重新进入配置：

```bash
orbit install --global              # 交互终端：保留现有配置 / 重新配置 / 取消
orbit install --global --refresh    # 沿用已保存配置，不打开向导
```

### 跨版本 Hook 升级

Hook 适配器从 `v0.3.7-rc.3` 开始提供。从更早的二进制（例如 `v0.3.7-rc.2`）升级时：

1. 第一次 `orbit update --version v0.3.7-rc.3 --yes` 由**旧**二进制执行。该更新器会替换二进制，再让**新**二进制运行 `orbit install --global --refresh`。
2. 在真实的 rc.2 → rc.3 测试中，第一次更新**已经**为 `settings.json` 里已保存的 Harness 装上了 Hook，且 `.orbit/tasks/` 文件保持不变。
3. 用 `orbit doctor` 确认。若某个已选 Harness 仍显示 `missing`，再用新二进制执行 `orbit update --apply --force` 或 `orbit install --global`。
4. 重载已经打开的 Agent 会话，使新适配器生效（**Pi：** `/reload`；**Antigravity：** `/skills reload`；**Codex / Claude Code / OpenCode：** 新开一个会话）。

### 通过一行更新脚本

=== "macOS / Linux"

    ```bash
    # 更新二进制、校验 SHA256SUMS 并自动使用新版二进制刷新全局技能与模板：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh

    # 仅预演或无人值守执行：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh -s -- --dry-run
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh -s -- --yes
    ```

=== "Windows（PowerShell）"

    ```powershell
    # 推荐：直接使用内置校验更新命令：
    orbit update --yes

    # 或重新运行 PowerShell 安装脚本以拉取最新版并刷新技能：
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

### 离线 / 内网目录更新

```bash
orbit update --source-dir /path/to/release --apply
```

!!! tip "升级后请重载 Harness 技能"
    升级完成后，在当前打开的编程 Agent 会话中重载技能（**Antigravity：** `/skills reload` · **Pi：** `/reload` · **Codex / Claude Code / OpenCode：** 新开一个会话），使新版技能（`/create-task`、`/bind-task` 等）与 Hook 适配器立即生效。

---

## 2. 安全卸载 Orbit

### 卸载前会显示什么

`orbit uninstall --dry-run` 与默认的交互确认提示，都会在删除前打印同一份清单：

- `Removed (N):` / `已移除（N 项）：` 后列出每个路径（`~/.local/bin/orbit`、Orbit 自有技能目录、Pi / OpenCode 受管 Hook 文件、`~/.config/orbit/share`）
- `Cleaned Orbit markers` / `已清理 Orbit 标记块`：对共享 JSON / Markdown 只剥离 Orbit 条目（`hooks.json`、Claude `settings.json`、全局 `AGENTS.md`）
- `Preserved config` / `已保留配置`：列出 `settings.json`、`repos.json`、`trust.json`
- 注明各项目内的 `.orbit/` 任务记录未被修改

交互提示为 `Proceed with uninstalling Orbit? [y/N]`（中文环境为对应确认句）。回答 `n` 会取消且不改任何文件。非交互且未传 `--yes` 时以退出码 2 失败，不删除任何内容。当 `orbit` 仍可用时，`scripts/uninstall.sh` 会委托给同一套二进制预览。

`--repo` 会打印当前工作区的类似清单，并询问是否移除该仓库的 Orbit 脚手架。

### 全局卸载（二进制、技能、Hook 与缓存）

```bash
# 预演将移除与保留的所有路径（不修改任何文件）：
orbit uninstall --dry-run

# 安全全局卸载（移除二进制、Orbit 自有技能、Orbit Hook 适配器、
# 全局路由标记块与缓存；默认保留 ~/.config/orbit/{settings,repos,trust}.json
# 及所有项目的 .orbit/ 任务记录）：
orbit uninstall

# 无人值守安全卸载：
orbit uninstall --yes

# 同时彻底移除 ~/.config/orbit/（settings.json、repos.json）：
orbit uninstall --purge
```

### 单仓库卸载

```bash
# 移除当前仓库的 Orbit 脚手架（保留 .orbit/tasks/ 与 ORBIT.md）：
orbit uninstall --repo

# 连同当前仓库的 .orbit/ 任务历史与 ORBIT.md 一并删除（破坏性操作）：
orbit uninstall --repo --purge-tasks
```

### 一行兜底卸载脚本

当 `orbit` 二进制已损坏或丢失时，可直接通过脚本完成清理：

=== "macOS / Linux"

    ```bash
    # 安全默认（保留 ~/.config/orbit/ 及全部项目内的 .orbit/ 目录）：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh

    # 预演，或非交互彻底清除 ~/.config/orbit/：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh -s -- --dry-run
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh -s -- --yes --purge
    ```

=== "Windows（PowerShell）"

    ```powershell
    # 当 orbit.exe 正常时直接使用（默认保留 %USERPROFILE%\.config\orbit\ 及项目内 .orbit\）：
    orbit uninstall --dry-run
    orbit uninstall --yes
    ```

---

## 移除与保留清单对照

| 路径 | `orbit uninstall` | `orbit uninstall --purge` | `orbit uninstall --repo` | `orbit uninstall --repo --purge-tasks` |
|---|---|---|---|---|
| `~/.local/bin/orbit` | 移除 | 移除 | 保留 | 保留 |
| Orbit 自有全局技能（`~/.agents/skills/`、`~/.pi/agent/skills/`、`~/.claude/skills/`、`~/.config/opencode/skills/`） | 移除 | 移除 | 保留 | 保留 |
| Orbit 管理的 Agent Hook / 扩展（Antigravity、Pi、Codex、Claude Code、OpenCode 的 `orbit-seat-status` 条目或文件） | 移除 / 剥离 | 移除 / 剥离 | 保留 | 保留 |
| 用户或其他工具的 Hook（Herdr、Orca、自定义技能、`AGENTS.md` 中的非 Orbit 规则） | **保留** | **保留** | **保留** | **保留** |
| `~/.cache/orbit/`（历史缓存目录，旧版已移除的 SQLite 索引） | 移除 | 移除 | 保留 | 保留 |
| `~/.config/orbit/{settings,repos}.json` | **保留** | 移除 | 保留（清理当前仓库登记） | 保留（清理当前仓库登记） |
| 仓库内 `.orbit/WORKFLOW.md`、`.orbit/settings.json` 与 Orbit 路由标记块 | **保留** | **保留** | 移除 | 移除 |
| 仓库内 `.orbit/tasks/` 与 `ORBIT.md` | **保留** | **保留** | **保留** | 移除 |

如需重新安装或修改语言、Harness 与唤醒传输协议，请参阅 [安装指南](install.md)。若全局卸载时保留了 `settings.json`，之后的 `orbit install --global` 可以沿用该文件；`--purge` 会删除它，下一次安装将按全新配置处理。
