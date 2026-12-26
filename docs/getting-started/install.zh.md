# 安装与初始化

Orbit 以单一 Rust 二进制（`orbit`）交付，内置 CLI、原生 4 标签 `orbit tui`、可选 `orbitd` 守护进程以及全部模板与技能。

## 1. 安装 `orbit` 二进制

所有官方渠道在写入前均自动校验 `SHA256SUMS`。

=== "macOS / Linux (curl)"

    ```bash
    # 推荐 —— 下载二进制并自动启动中英文引导安装向导：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.2

    # 或自动获取最新正式版（传 --no-setup 仅装二进制，传 --yes 无人值守安装）：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Homebrew"

    ```bash
    brew install orbit-harness/tap/orbit
    ```

=== "Windows (PowerShell)"

    ```powershell
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

=== "Cargo / 源码编译"

    ```bash
    # 通过 cargo-binstall 安装预编译包：
    cargo binstall orbit-cli

    # 极简无头 CLI 编译（不含 TUI 与 SQLite 索引）：
    cargo install --path crates/orbit-cli --no-default-features
    ```

验证安装成功：

```bash
orbit --version
```

---

## 2. 运行交互式全局安装向导

```bash
orbit install --global
```

在交互终端中，Orbit 会**优先检测本机是否已安装配置**：

- 若 `~/.config/orbit/settings.json` 已存在，会先弹出 1 步选项：**保留现有配置并快速刷新**（推荐，按一次回车即可完成）或 **重新配置（进入完整 5 步向导）**。同理，`install.sh` 检测到同版本已安装且已配置时会自动跳过重复下载与向导（传 `--force` 可强制重装，或运行 `orbit install --global --refresh` 静默刷新）。
- 若是首次安装，则直接进入**单选 / 多选向导**（支持 `--ascii` 与非 TTY 管道降级）：

1. **语言（单选）：** `English` 或 `中文 (Chinese)` —— 后续提示与 `orbit tui` 界面 chrome 自动切换，并将 `language` 持久化至 `~/.config/orbit/settings.json`（`state.md` 协议键保持英文以兼容跨语言 Agent）。
2. **安装档位（单选）：**
   - **`Full`** *（推荐）* —— CLI + 原生 `orbit tui` + 全部 7 个技能。
   - **`Core`** —— CLI + 4 个核心生命周期技能（`bind-role`、`fork-task`、`task-cleaner`、`update-orbit`）。
   - **`Minimal`** —— 仅 CLI 与路由。
   - **`Custom`** —— 进入**多选技能清单**，逐项展示简介供自由勾选。
3. **目标 Harness（多选）：** 自动检测本机已装工具（`antigravity`、`pi`、`codex`、`claude-code`），安装技能/提示词适配器，并将其保存为 `orbit acp doctor` 默认检测列表。
4. **UI / TUI（单选）：** `原生 orbit tui` *（推荐）*、`原生 orbit tui + tmux 弹窗快捷键` 或 `仅 CLI`。
5. **确认：** `安装`、`预演（Dry-run）`、`返回` 或 `取消`。

### 无人值守安装示例

```bash
# 全量中文安装：
orbit install --global --yes --profile full --lang zh

# 仅安装核心技能并指定 Antigravity 与 Pi：
orbit install --global --yes --profile core --lang zh --harnesses antigravity,pi

# 自定义技能 + 预演不落盘：
orbit install --global --dry-run --skills bind-role,fork-task,task-cleaner,report-issue
```

### `orbit install --global` 会写入哪些路径

- 二进制文件：`~/.local/bin/orbit`（可用 `--bin-dir` 覆盖）。
- 全局配置：`~/.config/orbit/{settings.json,repos.json,trust.json}` 与共享模板 `~/.config/orbit/share/`。
- 各 Harness 技能与 `/task` 入口：`~/.agents/skills/`、`~/.claude/skills/`、`~/.pi/agent/{skills,prompts}/`。
- 可选 ~28 词条件全局路由（仅在当前目录存在 `ORBIT.md` 时才激活）。

所有配置文件与优先级详见 [配置文件说明](../reference/configuration.md)。

---

## 3. 初始化工作区（`orbit init`）

`orbit init` 对**任意目录**生效——普通 Git 仓库、Git linked worktree、或**不含 `.git` 的普通文件夹**均可：

```bash
cd /path/to/your-repo
orbit init
```

*命令作用：*

- 1 秒内生成 `ORBIT.md`（项目索引）与 `.orbit/`（跨 linked worktree 共享的唯一状态根目录）。
- 在 Git 仓库中自动配置本地忽略规则，保证 `ORBIT.md` 与 `.orbit/` 保持未追踪状态。
- 传入 `--vendor` 可额外内置零依赖 Python `.orbit/tools/coord.py` + `coord_lib/`。
- 随时运行 `orbit doctor --format text` 执行严格只读的健康体检。

!!! warning "在普通非 Git 目录中请先执行 `orbit init`"
    若直接在一个未初始化的空目录（如 `~/orbit-test`）运行 `orbit init-task`，Orbit 会报错 `not inside an Orbit workspace or Git worktree; run 'orbit init' in this directory first`。先执行一次 `orbit init` 即可。

---

## 4. 信任授权（仅 `always-on` 与 hooks 需要）

`orbit init` **绝不会**自动信任仓库。只读命令、`orbit tui` 和 `manual` 手动交接开箱即用；仅当你要启用 `always-on` 自动唤醒或 `.orbit/hooks/*` 时才需显式授权：

```bash
orbit trust add --root /path/to/your-repo
```

详见 [信任与安全](../reference/security.md)。

---

## 5. 升级、卸载与旧版迁移

### 在线升级（一次更新全部仓库）

```bash
# 交互式在线自更新（自动拉取 GitHub Releases、校验 SHA256SUMS 并展示 CHANGELOG 增量）：
orbit update

# 仅预演或无人值守应用更新：
orbit update --dry-run
orbit update --apply        # 或：orbit update --yes

# 或通过一行更新脚本：
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh

# 离线目录更新（保留本地 --source-dir 支持）：
orbit update --source-dir /path/to/release --apply
```

### 安全卸载（默认保留配置与任务历史）

```bash
# 预演将移除与保留的文件（不修改磁盘）：
orbit uninstall --dry-run

# 全局卸载（移除二进制、Orbit 自有技能与路由标记块、缓存；
# 默认保留 ~/.config/orbit/{settings,repos,trust}.json 及所有项目的 .orbit/ 任务记录）：
orbit uninstall

# 同时彻底清理 ~/.config/orbit/：
orbit uninstall --purge

# 仅清理当前仓库的 Orbit 脚手架（保留 .orbit/tasks/ 与 ORBIT.md，需连带删除再加 --purge-tasks）：
orbit uninstall --repo

# 如 orbit 二进制已损坏或丢失，可直接用卸载脚本兜底：
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh
```

从旧版 Neovim `orbit-ui` 迁移：

```bash
/path/to/orbit/ui/orbit-ui/bin/orbit-ui --uninstall
orbit install --global
orbit tui
```

如需纯文件拷贝 / Agent 审阅式手动安装，请参阅 GitHub 仓库根目录 [INSTALL.md](https://github.com/orbit-harness/orbit/blob/main/INSTALL.md)。
