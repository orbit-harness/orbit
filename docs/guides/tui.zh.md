# 终端驾驶舱（`orbit tui`）

`orbit tui` 是内置在 `orbit` 二进制中的纯 Rust **Ratatui** 终端驾驶舱——无需 Neovim 或任何外部插件，天然兼容 SSH 与 `tmux`，所有写操作均经由 CAS 安全校验。

!!! info "原生一体化驾驶舱（智能体标签）或侧边伴随面板，两种模式任选"
    `orbit tui` 同时支持两种形态：
    - **原生内嵌模式（`native_termd`，推荐）：** 直接在 `2 智能体（Agents）` 标签页拉起并操作真实的 **Antigravity (`agy`)**、**Pi (`pi`)**、**Codex CLI**、**Claude Code** 或 **OpenCode** 交互式终端，无需任何外部终端复用器（`tmux`/`Herdr`/`Rex`）。
    - **侧边伴随模式：** 若习惯在外部 **Rex**、**Herdr** 或 **tmux** 分屏里跑 Agent，也可将 `orbit tui` 放在一侧窗格实时监控任务板、文件与 Diff。

![Rex 多 Agent 协同引导图：左侧 orbit tui 伴随驾驶舱、右上 Pi Executor、右下 Antigravity Planner 与 orbitd 自动唤醒闭环](../assets/display-case01-guided.png)

---

## 启动命令与常用参数

```bash
cd /path/to/your-project && orbit tui   # 未初始化目录也可直接运行（自动弹出 Workspace Init）
orbit tui --theme obsidian              # 主题：obsidian（默认）| slate | light | terminal（兼容别名 dark、gray）
orbit tui --ascii                       # 纯 ASCII 边框与符号（也可用 ORBIT_ASCII=1）
orbit tui --task orbit_opt              # 启动后直接聚焦指定任务
orbit tui --readonly                    # 只读模式浏览任务板、文件与 Diff
ORBIT_LANG=zh orbit tui                 # 临时切换中文界面（或在 orbit install --global 永久设置）
```

- **内置 Workspace Init 弹窗：** 在尚未初始化的 Git 仓库或普通目录中运行 `orbit tui`，会弹出原生 **Workspace Init** 对话框——按 **`Enter`** 自动执行 `orbit init`（随后顺畅进入 `orbitd` 健康检查），按 **`Esc`** 零写入退出。一旦已存在 `ORBIT.md` 或 `.orbit/`（或启用 `--readonly`）则绝不打扰。
- **空看板单键建任务：** 当工作区尚无活跃任务时，看板会提示 **`按 n 创建第一个任务`**（随时也可 `Ctrl-P` → `New task`），直接弹窗填写目标、可编辑任务 ID、`cowork`/`solo` 与 `auto-wake`/`manual`。

### 配置与环境变量

| 配置项 | CLI 参数 | 环境变量 | 配置文件（`settings.json`） |
|---|---|---|---|
| **主题** | `--theme obsidian\|slate\|light\|terminal` | `ORBIT_THEME` | `"tui": { "theme": "obsidian" }` |
| **ASCII 降级** | `--ascii` | `ORBIT_ASCII=1` | 非 UTF-8 终端自动启用 |
| **界面语言** | `orbit install --lang en\|zh` | `ORBIT_LANG=en\|zh` | `"language": "en" \| "zh"` |
| **智能体 `[THOUGHT]` 显隐** | 智能体（ACP）内按 `v` | `ORBIT_LIVE_SHOW_THOUGHTS` | `orbit acp config --live-thoughts on\|off` |
| **智能体历史行数上限** | — | `ORBIT_LIVE_HISTORY_LINES` | `orbit acp config --live-history 500` |
| **终端转义前缀键** | — | — | `"tui": { "terminal_prefix": "ctrl+]" }` |
| **窄屏统一自动折叠阈值** | — | — | `"tui": { "narrow_auto_collapse_cols": 90 }` *（4 标签统一生效）* |
| **看板点席位直进 `TERMINAL`** | — | — | `"tui": { "board_click_enters_terminal": false }` |
| **自定义 TUI 快捷键** | — | — | `"tui": { "keybindings": { ... } }` *（详见 `orbit config template`）* |

完整配置文件结构与优先级见 [配置文件说明](../reference/configuration.md)。

---

## 4 个核心标签页

随时按 **`1` / `2` / `3` / `4`** 或用鼠标点击顶部标签栏切换：

### `1` 看板（Board）— 共享任务真相与控制面

![Orbit TUI 看板四要素标注：Task、State、Role、Next](../assets/tui-board-annotated.svg)

- **左侧栏：** `进行中（ACTIVE）`、`已关闭（CLOSED，按 c 切换）`、`资源占用（CLAIMS，按 C 切换）`；展开任务可浏览 `state.md`、`stages/`（右侧对齐显示实时进度 `done`/`已完成` 或 `k/n`）、`assets/` 与 `README.md`。
- **主面板（卡片式布局）：**
  - **待处理决策卡** *（仅当存在待审批卡片时展示；按 `a` 应答）*。
  - **角色席位卡片（Role Seat Roster）：** 每 ~200ms 综合 `.orbit/sessions.json`、`.orbit/seat-status/`、`orbitd` 效应日志、`.orbit/inbox/` 与本地会话探测实时同步，以 `● termd` / `○ rex` / `○ herdr` / `○ tmux` / `acp` 区分传输类型；点击任意席位直达 Tab `2`（`智能体`），默认停在 `NAV` 模式，开启 `tui.board_click_enters_terminal: true` 后点击原生 `termd` 席位将直接进入 `TERMINAL` 透传模式。
  - **活跃切片卡片**（按 `z` 切换仅活跃/全部切片）。
  - **近期协作（Recent Coordination）：** 顶部展示 `.orbit/tasks/<tid>/effects.jsonl` 最近记录，下方渲染 `.orbit/tasks/<tid>/state.md`（自动在 `State:` 与 `Stage:` 行叠加实时状态与切片进度）或选中的阶段/记录文档；按 **`l`** 打开底部 `runs/*.log` 实时分屏。
- **常驻底部状态栏（`orbitd`、`termd` 与 `auto-wake`）：**
  - 左下角在全部 4 个标签页（`看板`、`智能体`、`文件`、`差异`）中常驻展示：**`● orbitd · ● termd · auto-wake 0/50`**（或 **`manual`**、**`○ orbitd off`**、**`⚠ orbitd stale`**、**`○ termd`**）。
  - **启动健康检查：** 打开 `orbit tui` 时自动扫描 `orbitd` 与 `orbit-termd`；若在 `auto`/`native_termd` 工作区中两者均未启动，**`orbitd & termd Health Check`** 弹窗提供 `[1] Start orbitd + termd (background)`、`[2] Start orbitd only`、`[3] Always start automatically` 与 `[4] Don't ask again for this project` *（`--readonly` 或干净的纯 `manual` 仓库绝不打扰）*。
  - 随时点击左下角 `orbitd` / `termd` 状态块启动（或 `Ctrl-P` 启停），点击 `auto-wake` / `manual`（或按 `M`）即时切换当前任务唤醒模式。

### `2` 智能体（Agents）— 原生内嵌终端（`native_termd`）与 ACP 实时流

![Orbit TUI 智能体（Agents）标签四要素标注：任务与角色树、TERMINAL/NAV 切换、内嵌原生 PTY 与多传输协议](../assets/tui-live-preview.svg)

任意角色运行时，`智能体` 标签会亮起小圆点提示（不打断当前焦点）：

- **左侧 `Task → Role → Seat` 树：**
  - `↑`/`↓` 移动，`←`/`→` 或 `Enter`/`Space` 折叠/展开，或直接鼠标点击；工作中显示旋转动画 `⠋`，`● termd` 与外部 `○ rex`/`○ herdr`/`○ tmux` 一目了然，延后唤醒显示琥珀色 `◔`。
  - 按 **`n`** 打开 **Spawn & Bind Agent**（为任意已配置 Harness 拉起持久化 `native_termd` 席位，自动建议下一个空闲槽位如 `executor:2`）；按 **`N`**（或在弹窗内按 `Ctrl-N`）先建新任务再无缝进入拉起 Agent。
  - 按 **`i`** 查看 **席位详情**（`termd://...`、尺寸、generation、PID、cwd、harness、size_leader），已退出的原生席位按 **`r`** 重启或 **`u`** 解绑。
- **内嵌 `native_termd` 终端输入模式与焦点切换：**
  - **导航模式（`NAV · Enter`）：** 使用 `orbit-tui` 常规快捷键（`1..4`、`Tab`、`←`/`→`、`n`、`b`、`q`）。
  - **进入终端透传（`TERMINAL · ctrl+] Esc`）：** 在右侧终端聚焦时按 **`Enter`**、直接按 **`Ctrl+]`** 或 **点击终端画面**，即可直接向 Agent TUI 输入（支持 bracketed paste 与 Kitty `Shift+Enter`）；进入透传后左侧栏自动调暗（`DIM`）以明确键盘焦点。
  - **跳回左侧栏：** 先按 **`Ctrl+]` 再按 `Esc`** 退出透传回到导航模式，再按 **`Tab`** 或 **`←`** —— 或者直接**鼠标点击左侧栏任意位置**。
  - **全局快捷前缀：** 透传模式下按 **`Ctrl+] b`** 直接显隐左侧栏，**`Ctrl+] [`** 进入 **CopyScrollback** 滚屏复制模式（`j`/`k`/`PgUp`/`PgDn`/`y` 复制/`q` 退出），**`Ctrl+] 1..4`** 退出透传并直达对应顶部标签。
- **无头 ACP 席位转录视图（`Single` / `Merged`）：**
  - 选中无头 `acp` 席位时，实时渲染结构化转录流（`m` 切换 `Single`/`Merged`，`R` 在 `Merged` 过滤角色，`v` 全局显隐 `[THOUGHT]`，`t` 折叠/展开工具详情，`f`/`End` 恢复追底，`a`/`y`/`n` 行内审批 `[PERM]`）。

### `3` 文件（Files）— 项目文件树与 Markdown 预览

![Orbit TUI 文件（Files）标签四要素标注：折叠 Git 文件树、模糊找与全文搜、Markdown 渲染与行引用交接](../assets/tui-files-preview.svg)

- 默认折叠、带 Git 状态徽章的工作区文件树 + 渲染 Markdown / `syntect` 代码高亮预览（按 **`r`** 切换源码与渲染态）。
- 按 **`f`** 模糊找文件、**`F`** 全文搜索、**`V` 选行后按 `h`** 直接将代码行范围引用进交接弹窗。

### `4` 差异（Diff）— 6 层并排 Git 审计

![Orbit TUI 差异（Diff）标签四要素标注：6 层 Git 范围栏、改动文件清单、并排差异与 Hunk 导航](../assets/tui-diff-preview.svg)

- 宽终端（`>=88` 列）默认并排 Diff（按 **`v`** 切换统一/并排），主标题栏右侧直接提供可点击的 **6 层条件胶囊**（`Unstaged` / `Staged` / `HEAD` / `Unpushed` / `Branch` / `History`，`m` 快切 `Unstaged`↔`Branch`，`g` 轮换、`H` 选提交历史）。在 **`Branch`** 模式下，标题栏左侧清晰展示解析出的 **`[<base>...<head>]`** 分支范围（如 `[main...feat/foo]`，游离 HEAD 显示短 SHA）。在 `文件`（`3`）中按 **`d`** 可直达当前文件的 Diff。`]c` / `[c` 跳 hunk，`z` 切换全文上下文，`V` 后按 `h` 引用 diff 行到交接中。

---

## 快捷键速查（应用内按 `?` 随时查看）

| 按键 | 功能 |
|---|---|
| `1` / `2` / `3` / `4` | 切换 `看板` / `智能体` / `文件` / `差异` |
| `Tab` / `Shift-Tab` | 在左侧栏与主区之间切换焦点 / 切换打开的任务标签 |
| `j` / `k` / `↑` / `↓` / `Home` / `End` | 移动光标或滚动（支持鼠标滚轮与拖拽分隔线） |
| `b` / `Ctrl+] b` / `c` / `C` / `l` | 显隐侧栏（透传态亦可用 `Ctrl+] b`）/ `CLOSED` / `CLAIMS` / 底部日志 |
| `n` / `h` / `D` / `S` / `a` | 创建任务（智能体页为拉起 Agent）/ 交接 / 记录决策 / 改状态 / 应答决策卡 |
| `智能体: Enter / Ctrl+] / Ctrl+] Esc / Ctrl+] [` | 进入透传输入 / 退出透传回导航 / 进入滚屏复制模式 |
| `智能体: n / N / i / r / u` | 拉起并绑定 Agent / 建任务并拉起 / 席位详情 / 重启 / 解绑 |
| `智能体(ACP): m / v / t / f / R / a,y,n` | Single↔Merged / `[THOUGHT]` / 折叠工具 / 追底 / 过滤角色 / `[PERM]` 审批 |
| `文件/差异: f / F / d / r / m / v / ]c,[c / V+h` | 模糊搜 / 全文搜 / 文件跳 Diff / 源码切换 / Work↔Branch / 并排 / 跳 hunk / 引用行 |
| `T` / `p` / `e` / `Ctrl-P` / `?` / `q` | 切主题（obsidian/slate/light/terminal）/ 复制接力提示 / `$EDITOR` / 命令面板 / 帮助 / 退出 |
