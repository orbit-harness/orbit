# 安装指南

Orbit 以单一 Rust 二进制（`orbit`）交付，内置 CLI、原生 4 标签 `orbit tui`、可选 `orbitd` 守护进程以及全部模板与技能。

## 1. 安装 `orbit` 二进制

所有官方渠道在写入前均自动校验 `SHA256SUMS`。

=== "macOS / Linux (curl)"

    ```bash
    # 推荐 —— 自动下载最新正式版二进制并启动中英文引导安装向导：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh

    # 如需指定版本或测试预发布版（也支持 --no-setup / --yes）：
    ORBIT_VERSION=v0.3.6 curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Homebrew"

    ```bash
    brew install orbit-harness/tap/orbit
    ```

=== "Windows (PowerShell)"

    ```powershell
    # 自动获取最新正式版 orbit.exe（校验 SHA256SUMS）、将 %LOCALAPPDATA%\orbit\bin 写入用户 PATH 并启动引导向导：
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex

    # 如需指定版本或测试预发布版（通过 ORBIT_VERSION）：
    # $env:ORBIT_VERSION="v0.3.7-rc.1"; irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
    ```

    若当前 PowerShell 会话尚未识别 `orbit`，新开一个终端窗口即可。

=== "Cargo / 源码编译"

    ```bash
    # 通过 cargo-binstall 安装预编译包：
    cargo binstall orbit-cli

    # 极简无头 CLI 编译（不含 TUI 与唤醒守护进程）：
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

- 若 `~/.config/orbit/settings.json` 已存在，会先弹出 1 步选项：**保留现有配置并快速刷新**（推荐，按一次回车即可完成）或 **重新配置（进入完整 6 步向导）**。同理，`install.sh` 检测到同版本已安装且已配置时会自动跳过重复下载与向导（传 `--force` 可强制重装，或运行 `orbit install --global --refresh` 静默刷新）。
- 若是首次安装，则直接进入**单选 / 多选向导**（支持 `--ascii` 与非 TTY 管道降级）：

1. **语言（单选）：** `English` 或 `中文 (Chinese)` —— 后续提示与 `orbit tui` 界面 chrome 自动切换，并将 `language` 持久化至 `~/.config/orbit/settings.json`（`state.md` 协议键保持英文以兼容跨语言 Agent）。
2. **安装档位（单选）：**
   - **`Full`** *（推荐）* —— CLI + 原生 `orbit tui` + 全部技能。
   - **`Core`** —— CLI + 4 个核心生命周期技能（`create-task`、`bind-task`、`fork-task`、`task-cleaner`）。
   - **`Minimal`** —— 仅 CLI 与路由。
   - **`Custom`** —— 进入**多选技能清单**，逐项展示简介供自由勾选。
3. **目标 Harness（多选）：** 自动检测本机已装工具（`antigravity`、`pi`、`codex`、`claude-code`），安装技能/提示词适配器，并将其保存为 `orbit acp doctor` 默认检测列表。
4. **唤醒传输协议（单选）：** 自动探测本机已装终端复用器（`herdr`、`rex`、`tmux`），可选 `Auto` *（推荐）*、`herdr_pane`、`rex_block`、`tmux_pane`（实时同会话唤醒）、`acp`（后台无头 JSON-RPC）或 `external_card`（手动）。之后随时可用 `orbit transport use <backend>` 修改。
5. **UI / TUI（单选）：** `原生 orbit tui` *（推荐）*、`原生 orbit tui + tmux 弹窗快捷键` 或 `仅 CLI`。
6. **确认：** `安装`、`预演（Dry-run）`、`返回` 或 `取消`。

### 无人值守安装示例

```bash
# 全量中文安装：
orbit install --global --yes --profile full --lang zh

# 仅安装核心技能并指定 Antigravity 与 Pi：
orbit install --global --yes --profile core --lang zh --harnesses antigravity,pi

# 自定义技能 + 预演不落盘：
orbit install --global --dry-run --skills create-task,bind-task,fork-task,task-cleaner,report-issue,pre-pr-review
```

### `orbit install --global` 会写入哪些路径

- 二进制文件：`~/.local/bin/orbit`（可用 `--bin-dir` 覆盖）。
- 全局配置：`~/.config/orbit/{settings.json,repos.json}` 与共享模板 `~/.config/orbit/share/`。
- 各 Harness 原生技能（`create-task`、`bind-task` 等）：`~/.agents/skills/`、`~/.claude/skills/`、`~/.pi/agent/skills/`。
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

## 4. `orbitd` 守护进程与安全边界

只读命令、`orbit tui` 和 `manual` 手动交接开箱即用。如需启用 `auto-wake` 自动唤醒，直接打开 **`orbit tui`** 即可——启动健康检测会自动发现未运行或失效的 `orbitd`，按 **`Enter`** 一键后台启动。仅在无 TUI 的纯命令行场景才需手动运行：

```bash
orbit daemon start --background --root /path/to/your-repo
```

旧版 `trust.json` 门槛已下线——在任务上显式启用 `auto-wake`（兼容别名 `always-on`）即代表自动化授权，而可执行文件/Socket 路径覆盖严格限定在全局 `~/.config/orbit/settings.json` 中。详见 [信任与安全](../reference/security.md)。

---

## 5. 升级与卸载

完整的全局升级、安全卸载、`--purge`、`--repo` 与文件保留清单，请参阅独立的 **[更新与卸载](update-uninstall.md)** 页面。常用快捷命令：

```bash
# 全局升级（自动校验 SHA256SUMS 并刷新技能）：
orbit update
# 或：curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh

# 安全全局卸载（默认保留 ~/.config/orbit/ 与所有项目的 .orbit/ 任务板）：
orbit uninstall --dry-run
orbit uninstall
# 或：curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh
```

如需纯文件拷贝 / Agent 审阅式手动安装，请参阅 GitHub 仓库根目录 [INSTALL.md](https://github.com/orbit-harness/orbit/blob/main/INSTALL.md)。
