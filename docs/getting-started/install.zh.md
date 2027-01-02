# 安装指南

Orbit 以单一 Rust 二进制（`orbit`）交付，内置 CLI、原生 4 标签 `orbit tui`（含内嵌「智能体」终端）、内置 `orbit termd` PTY 服务端、可选 `orbitd` 守护进程以及全部模板与技能。

安装相关有三条命令，职责不同：

| 命令 | 范围 | 作用 |
|---|---|---|
| `scripts/install.sh` / `scripts/install.ps1` | 本机二进制 | 下载并校验 `SHA256SUMS` 的 `orbit` 二进制，然后可选运行配置 |
| `orbit install --global` | 本机全局配置 | 写入 / 刷新 `~/.config/orbit/settings.json`、全局技能、Hook 适配器与可选路由。可随时重跑 |
| `orbit init` | 单个仓库或文件夹 | 创建该工作区的 `ORBIT.md` 与 `.orbit/` |

## 1. 安装 `orbit` 二进制

所有官方渠道在写入前均自动校验 `SHA256SUMS`。

默认的 `install.sh` / `install.ps1` 解析最新**正式版** GitHub Release（`/releases/latest`）。撰写本文时为 `v0.3.6`。预发布版（如 `v0.3.7-rc.5`）需要 `ORBIT_VERSION=<tag>` 或 `orbit update --pre`。

=== "macOS / Linux (curl)"

    ```bash
    # 推荐 —— 下载最新正式版二进制；在交互终端上还会启动中英文引导安装向导：
    curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh

    # 如需指定版本（也支持 --no-setup / --yes / --force）：
    ORBIT_VERSION=v0.3.7-rc.5 curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
    ```

=== "Windows (PowerShell)"

    ```powershell
    # 自动获取最新正式版 orbit.exe（校验 SHA256SUMS）、将 %LOCALAPPDATA%\orbit\bin 写入用户 PATH 并启动引导向导：
    irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex

    # 如需指定版本或体验最新预发布版（通过 ORBIT_VERSION）：
    $env:ORBIT_VERSION="v0.3.7-rc.5"; irm https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.ps1 | iex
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

### 在已安装 Orbit 的机器上重新运行安装脚本

实测 `scripts/install.sh` 行为：

| 情况 | 实际行为 |
|---|---|
| 已安装相同版本，且存在 `~/.config/orbit/settings.json` | 跳过下载与向导。提示已是最新，并给出：用 `orbit install --global` 重新配置、之后用 `orbit update` 升级、或加 `--force` 重装。 |
| 已安装相同版本，但还没有 `settings.json` | 跳过下载。交互终端会启动 `orbit install --global`。非 TTY 且未传 `--yes` 时只打印下一步提示。`--yes` 会执行 `orbit install --global --yes`。 |
| 需要安装更新版本（或传了 `--force`），且已有 `settings.json` | 替换二进制后直接执行 `orbit install --global --refresh`，**即使在交互终端也不会进入向导**。 |
| 全新机器 + 交互终端（`curl … \| sh` 且 stdout 为 TTY） | 安装二进制后启动引导向导。 |
| 全新机器 + 完全非交互（无 TTY）且未传 `--yes` | 只安装二进制，并提示 `Next step: run '…/orbit install --global' …`。 |
| `--no-setup` | 只安装或刷新二进制。 |
| `--yes` | 二进制就绪后执行非交互 `orbit install --global --yes`。 |
| 交互终端上对已有配置传 `--force` | 重新下载后打开 **保留现有配置 / 重新配置 / 取消** 选择页。 |

之后若要改语言、技能、Harness、唤醒传输或 Hook，请运行：

```bash
orbit install --global
```

交互终端会显示 **保留现有配置并快速刷新** 或 **重新配置**（完整向导）。`--interactive` 可强制打开该选择页。非 TTY 下不带 `--yes` / `--refresh` 的 `orbit install --global` 会按检测到的默认值直接写入，**不会**打开向导。

---

## 2. 运行交互式全局安装向导

```bash
orbit install --global
```

在交互终端中，Orbit 会**优先检测本机是否已安装配置**，并自动识别**操作系统语言**（`LC_ALL` / `LC_MESSAGES` / `LANG` 与 Windows 系统区域设置：`zh*` 自动默认中文，否则英文）：

- 若 `~/.config/orbit/settings.json` 已存在，会先弹出 1 步选项：**保留现有配置并快速刷新**（推荐，按一次回车即可完成）或 **重新配置**。选择 **重新配置** 才会再次进入完整向导。
- 若是首次安装（或选择了 **重新配置**），Orbit 会先以检测到的语言呈现 **一键确认推荐配置（Recommended Setup）** 页面（包含 `core` 核心技能、已检出 Harness、`orbit tui`、`auto` 唤醒传输与默认 `auto-wake`）：
  - **`[1] 安装推荐配置`** *（直接按 `Enter` —— 一次确认即完成安装！）*
  - **`[2] 逐步自定义`** —— 进入完整 6 步 TTY 向导（支持 `--ascii` 与非 TTY 管道降级）微调以下选项：
    1. **语言（单选）：** `English` 或 `中文 (Chinese)` —— 后续提示与 `orbit tui` 界面 chrome 自动切换，并将 `language` 持久化至 `~/.config/orbit/settings.json`（`state.md` 协议键保持英文以兼容跨语言 Agent）。
    2. **安装档位（单选）：** `Full`（CLI + `orbit tui` + 全部技能）、`Core`（4 个核心生命周期技能）、`Minimal`（仅 CLI 与路由）或 `Custom`（多选技能清单）。
    3. **目标 Harness（多选）：** 自动检测本机已装工具（`antigravity`、`pi`、`codex`、`claude-code`、`opencode`），安装技能/提示词适配器，并将其保存为 `orbit acp doctor` 默认检测列表。
    4. **唤醒传输协议（单选）：** 默认推荐 **`Auto`** *（优先顺序：`native_termd > herdr_pane > rex_block > tmux_pane > acp > external_card`）*，并紧随其后将 **`Orbit 原生 termd (native_termd)`** 置顶推荐作为 `orbit tui` 零外部依赖的原生传输，同时支持外部终端复用器（`herdr_pane`、`rex_block`、`tmux_pane`）、`acp` 与 `external_card`。之后随时可用 `orbit transport use <backend>` 修改。
    5. **UI / TUI（单选）：** `原生 orbit tui` *（推荐）*、`原生 orbit tui + tmux 弹窗快捷键` 或 `仅 CLI`。
    6. **确认：** `安装`、`预演（Dry-run）`、`返回` 或 `取消`。
  - **`[3] 取消`**

非 TTY 的 `orbit install --global`（脚本、CI、完全管道化的 stdin/stdout）会跳过向导，并立即按检测到的默认值写入。

### 无人值守安装示例

```bash
# 全量中文安装：
orbit install --global --yes --profile full --lang zh

# 仅安装核心技能并指定 Antigravity 与 Pi：
orbit install --global --yes --profile core --lang zh --harnesses antigravity,pi

# 沿用已保存配置并静默刷新：
orbit install --global --refresh

# 跳过 Agent Hook / 扩展适配器：
orbit install --global --yes --no-hooks

# 自定义技能 + 预演不落盘：
orbit install --global --dry-run --skills create-task,bind-task,fork-task,task-cleaner,report-issue,pre-pr-review
```

### `orbit install --global` 会写入哪些路径

- 二进制文件：`~/.local/bin/orbit`（可用 `--bin-dir` 覆盖）。
- 全局配置：`~/.config/orbit/{settings.json,repos.json}` 与共享模板 `~/.config/orbit/share/`。
- 各 Harness 原生技能（`create-task`、`bind-task` 等）：`~/.agents/skills/`、`~/.claude/skills/`、`~/.pi/agent/skills/`；选中 OpenCode 时还会写入 `~/.config/opencode/skills/`。
- 非破坏性 Agent Hook / 扩展适配器（除非 `--no-hooks`）：
  - Antigravity：`~/.gemini/config/hooks.json` 中的 `orbit-seat-status` 键
  - Pi：受管文件 `~/.pi/agent/extensions/orbit-seat-status.ts`
  - Codex：`~/.codex/hooks.json` 中的 Orbit 条目（不改写 `config.toml`）
  - Claude Code：`~/.claude/settings.json` 中的 Orbit 条目
  - OpenCode：受管文件 `~/.config/opencode/plugins/orbit-seat-status.js`
- 可选 ~28 词条件全局路由（仅在当前目录存在 `ORBIT.md` 时才激活）。

其他工具（例如 Herdr、Orca）写入的用户 Hook 会保留。`--no-hooks` 会把 `settings.json` 中的 `enable_agent_hooks` 记为 `false`。

所有配置文件与优先级详见 [配置文件说明](../reference/configuration.md)。

---

## 3. 进入项目直接启动（`orbit tui` 或 `orbit init`）

安装完成后，直接 `cd` 到**任意目录**（普通 Git 仓库、Git linked worktree 或普通文件夹）并运行 **`orbit tui`** 即可开始：

```bash
cd /path/to/your-repo
orbit tui
```

- 若目录尚未初始化，`orbit tui` 会自动弹出原生 **Workspace Init** 弹窗——按 **`Enter`** 自动执行 `orbit init`（按 `Esc` 零写入退出）。
- 紧接着自动检查 **`orbitd` 与 `termd`** 健康状态（按 `Enter` 一键后台同时启动两者，或仅启动 `orbitd`），空看板上按 **`n`** 即可创建第一个任务（或在 `2 智能体` 标签按 **`n`** 直接拉起绑定 Agent）。

**纯 CLI 或无头环境**也可直接运行 `orbit init`：

```bash
cd /path/to/your-repo
orbit init
```

*命令作用：*

- 1 秒内生成 `ORBIT.md`（项目索引）与 `.orbit/`（跨 linked worktree 共享的唯一状态根目录）。
- 在 Git 仓库中自动配置本地忽略规则，保证 `ORBIT.md` 与 `.orbit/` 保持未追踪状态。
- 传入 `--vendor` 可额外内置零依赖 Python `.orbit/tools/coord.py` + `coord_lib/`。
- 随时运行 `orbit doctor` 执行严格只读体检，覆盖工作区**以及**全局 Harness Hook（交互终端自动输出易读文本，脚本可传 `--format json`）。唤醒传输后端是另一项检查：`orbit transport doctor`。

!!! warning "纯 CLI 场景在普通非 Git 目录中请先初始化"
    如果跳过 `orbit tui` 直接在未初始化的普通空目录（如 `~/orbit-test`）运行 `orbit init-task`，Orbit 会报错 `not inside an Orbit workspace or Git worktree; run 'orbit init' in this directory first`。直接运行 `orbit tui`（自动弹窗初始化）或先执行一次 `orbit init` 即可。

!!! tip "请新开 Agent 会话"
    安装或更新技能 / 路由 / Hook 后，请重载 Harness（**Pi：** `/reload` + `/trust`；**Antigravity：** `/skills reload`；**Codex / Claude Code / OpenCode：** 新开一个会话），再开始真正的项目工作。

---

## 4. `orbitd` 与 `termd` 守护进程与安全边界

只读命令、`orbit tui` 和 `manual` 手动交接开箱即用。如需启用 `auto-wake` 自动唤醒以及内嵌 `native_termd` Agent 会话，直接打开 **`orbit tui`** 即可——启动健康检测会自动发现未运行或失效的 `orbitd` / `orbit-termd`，按 **`Enter`** 一键后台启动。仅在无 TUI 的纯命令行场景才需手动运行：

```bash
orbit daemon start --background --root /path/to/your-repo
orbit termd serve   # 可选：运行 `orbit bind --transport native_termd --new-session` 或 `orbit tui` 时会自动按需启动
```

旧版 `trust.json` 门槛已下线——在任务上显式启用 `auto-wake`（兼容别名 `always-on`）即代表自动化授权，而可执行文件/Socket 路径覆盖严格限定在全局 `~/.config/orbit/settings.json` 中。详见 [信任与安全](../reference/security.md)。

---

## 5. 升级与卸载

完整的全局升级、安全卸载、`--purge`、`--repo` 与文件保留清单，请参阅独立的 **[更新与卸载](update-uninstall.md)** 页面。常用快捷命令：

```bash
# 先预览，再全局升级（默认正式版；校验 SHA256SUMS 并刷新技能与 Hook）：
orbit update --dry-run
orbit update
# 预发布通道：orbit update --pre
# 指定标签：  orbit update --version v0.3.7-rc.5

# 安全全局卸载（先打印路径；默认保留 ~/.config/orbit/ 与所有项目的 .orbit/ 任务板）：
orbit uninstall --dry-run
orbit uninstall
```

如需纯文件拷贝 / Agent 审阅式手动安装，请参阅 GitHub 仓库根目录 [INSTALL.md](https://github.com/orbit-harness/orbit/blob/main/INSTALL.md)。
