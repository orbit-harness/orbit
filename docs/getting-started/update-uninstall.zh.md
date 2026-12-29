# 更新与卸载

Orbit 支持一次全局更新全部仓库（强制校验 `SHA256SUMS`），且默认执行**安全卸载**——除非显式指定破坏性参数，**绝不删除各项目内的 `.orbit/` 任务板记录**。

---

## 1. 全局更新 Orbit

### 通过 `orbit update`（CLI）

```bash
# 交互式在线自更新（自动拉取 GitHub Releases、校验 SHA256SUMS 并展示 CHANGELOG 增量）：
orbit update

# 仅预演变更，不修改磁盘文件：
orbit update --dry-run

# 无人值守应用更新（跳过确认提示）：
orbit update --yes          # 等价于：orbit update --apply

# 即使当前已是最新版本，仍强制重新下载并刷新技能：
orbit update --yes --force
```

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
    升级完成后，在当前打开的编程 Agent 会话中重载技能（**Antigravity：** `/skills reload` · **Pi：** `/reload` · **Codex / Claude Code：** 新开一个会话），使新版技能（`/create-task`、`/bind-task` 等）立即生效。

---

## 2. 安全卸载 Orbit

### 全局卸载（二进制、技能与缓存）

```bash
# 预演将移除与保留的所有路径（不修改任何文件）：
orbit uninstall --dry-run

# 安全全局卸载（移除二进制、Orbit 自有技能、全局路由标记块与缓存；
# 默认保留 ~/.config/orbit/{settings,repos,trust}.json 及所有项目的 .orbit/ 任务记录）：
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
| Orbit 自有全局技能（`~/.agents/skills/`、`~/.pi/agent/skills/`、`~/.claude/skills/`） | 移除 | 移除 | 保留 | 保留 |
| 用户自定义技能与 `AGENTS.md` 中的非 Orbit 规则 | **保留** | **保留** | **保留** | **保留** |
| `~/.cache/orbit/`（历史缓存目录，旧版已移除的 SQLite 索引） | 移除 | 移除 | 保留 | 保留 |
| `~/.config/orbit/{settings,repos}.json` | **保留** | 移除 | 保留（清理当前仓库登记） | 保留（清理当前仓库登记） |
| 仓库内 `.orbit/WORKFLOW.md`、`.orbit/settings.json` 与 Orbit 路由标记块 | **保留** | **保留** | 移除 | 移除 |
| 仓库内 `.orbit/tasks/` 与 `ORBIT.md` | **保留** | **保留** | **保留** | 移除 |

如需重新安装或修改语言、Harness 与唤醒传输协议，请参阅 [安装指南](install.md)。
