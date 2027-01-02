# 配置文件说明

Orbit 将配置清晰划分为三层：**用户全局配置**（`~/.config/orbit/`）、**仓库级状态与覆盖**（`<repo>/.orbit/`）以及**可丢弃本地缓存**（`~/.cache/orbit/`）。配置文件原生支持 **JSONC**（`//`、`/* */` 注释与尾逗号），同时 100% 兼容纯 JSON。运行 `orbit config template`（或加 `--write` 写入 `~/.config/orbit/share/settings.example.jsonc`）即可获取按模块分组的完整带注释模板。

---

## 配置优先级（从高到低）

当同一配置项在多处出现时，按以下顺序覆盖：

1. **CLI 命令行参数**（如 `orbit tui --theme dark --ascii`、`orbit install --lang zh --transport rex_block`、`orbit bind --transport ... --model ...`）
2. **环境变量**（`ORBIT_TRANSPORT`、`ORBIT_HERDR_BIN`、`ORBIT_REX_BIN`、`ORBIT_TMUX_BIN`、`ORBIT_TERMD_SOCKET`、`ORBIT_THEME`、`ORBIT_LANG`、`ORBIT_ASCII`、`ORBIT_LIVE_SHOW_THOUGHTS`、`ORBIT_LIVE_HISTORY_LINES`、`ORBIT_CONFIG_DIR`、`ORBIT_HOME`、`ORBIT_TARGET_ROOT`）
3. **仓库级覆盖**（`<repo>/.orbit/settings.json`、`<repo>/.orbit/acp-registry.json`）
4. **用户全局配置**（`~/.config/orbit/settings.json`、`~/.config/orbit/acp-registry.json`）
5. **内置默认值**（`transport.default: "auto"`、`transport.fallback_order: ["native_termd", "herdr_pane", "rex_block", "tmux_pane", "acp", "external_card"]`、`language: "en"`、`tui.theme: "obsidian"`、`tui.borders: "auto"`、`tui.terminal_prefix: "ctrl+]"`、`tui.narrow_auto_collapse_cols: 90`、`tui.board_click_enters_terminal: false`、`live_history_lines: 500`、`live_show_thoughts: true`）

---

## 用户全局配置（`~/.config/orbit/`）

可通过 `ORBIT_CONFIG_DIR` 自定义目录（或用 `ORBIT_HOME` 统一重定向 `~/.local/bin` 与 `~/.config/orbit`）。

| 文件 | 管理方式 | 用途 |
|---|---|---|
| **`settings.json`** | `orbit install --global`、`orbit transport use\|config`、`orbit acp use\|config` | 主全局配置：版本、界面语言、已装 Harness/技能、唤醒传输默认与回退顺序、仅限全局的后端二进制/Socket 路径覆盖、ACP 列表与模型档位、Live 面板设置 |
| **`repos.json`** | `orbit init` | 本机已初始化 Orbit 的仓库索引 |
| **`acp-registry.json`** *（可选）* | 手动编写 | 自定义或覆盖 14 个内置 ACP v1 适配器命令 |
| **`tmux-popup.conf`** *（可选）* | `orbit install --global --tui-popup` | `tmux` 弹窗快捷配置片段 |
| **`share/`** | `orbit install --global` / `orbit update` | 模板、`WORKFLOW.md`、`harnesses.json`、`skills/manifest.json` 与带注释参考模板 `settings.example.jsonc` |

### `~/.config/orbit/settings.json` 示例

```json
{
  "schema_version": 1,
  "orbit_version": "0.3.6",
  "language": "zh",
  "harnesses": ["antigravity", "pi"],
  "acp_harnesses": ["antigravity", "pi"],
  "acp_profiles": {
    "antigravity": { "model": "Gemini 3.1 Pro", "thinking": "high" },
    "pi": { "thinking": "medium" }
  },
  "transport": {
    "default": "auto",
    "fallback_order": [
      "native_termd",
      "herdr_pane",
      "rex_block",
      "tmux_pane",
      "acp",
      "external_card"
    ],
    "backends": {
      "rex_block": { "enabled": true },
      "herdr_pane": { "enabled": true }
    }
  },
  "live_history_lines": 500,
  "live_show_thoughts": true,
  "skills": [
    "create-task", "bind-task", "fork-task", "task-cleaner",
    "learn-from-target", "dream-reflect", "report-issue", "pre-pr-review"
  ],
  "enable_tui_popup": false,
  "enable_global_router": true,
  "enable_agent_hooks": true,
  "updated_at": "2026-12-25 22:00"
}
```

### 核心字段含义

- **`language`**：`"en"` 或 `"zh"` —— 控制 `orbit install`、`orbit init`、无参数 `orbit` 与 `orbit tui` 的界面语言（`state.md` 内部机器解析字段始终保持英文）。
- **`acp_harnesses`**：`orbit acp doctor` 默认扫描的 Harness 列表（用 `orbit acp use antigravity pi` 配置）。
- **`acp_profiles`**：各 Harness 在 ACP 唤醒时自动应用的默认模型与思考档位。
- **`transport`**：唤醒传输协议配置（`default`、`fallback_order` 以及各后端 `backends.<name>.{enabled, bin, socket}`）。可在安装向导配置（`orbit install --global --transport <backend>`），或随时通过 `orbit transport use` / `orbit transport config` / `orbit transport doctor` 管理。**`native_termd`** 是 Orbit 内置零依赖的原生 PTY 传输（直接内嵌在 `orbit tui` `2 智能体` 标签页）；外部复用器席位（`herdr_pane`、`rex_block`、`tmux_pane`）支持 `orbit watch` 同会话实时观察；无头 ACP 席位（`acp`）通过 stdio JSON-RPC 运行并在 `orbit tui` `智能体` 标签监控。
- **`tui`**：位于 `"tui": { ... }` 嵌套对象下，支持 `theme`（`obsidian`/`slate`/`light`/`terminal`）、`borders`（`auto`/`box`/`none`）、`terminal_prefix`（默认 `"ctrl+]"`）、`narrow_auto_collapse_cols`（4 标签统一窄屏自动折叠阈值，默认 `90`）、`board_click_enters_terminal`（在看板点击 `native_termd` 席位是否直接进入 `TERMINAL` 模式，默认 `false`）、`live_history_lines`、`live_show_thoughts` 与 `keybindings`。在 `tui.keybindings` 中可自定义高频快捷键（`terminal_prefix`、`toggle_sidebar`、`spawn_seat`、`new_task`、`focus_terminal`、`exit_terminal`、`cycle_theme`、`open_diff`、`open_help`、`toggle_logs`、`command_palette`、`tab_1..4`）；无效或冲突键会自动回退并弹出提示，且底栏提示与 `?` 帮助弹窗同步动态展示。
- **`live_history_lines` / `live_show_thoughts`**：`orbit tui` 智能体（ACP）标签内存保留行数（`50..=10000`，默认 `500`）与默认是否展开 `[THOUGHT]`。
- **`enable_global_router`**：安装 ~28 词条件全局路由，仅在存在 `ORBIT.md` 的仓库中生效。
- **`enable_agent_hooks`**：默认 `true`（传 `orbit install --global --no-hooks` 设为 `false`，并在 `orbit update` 与 `--refresh` 间持久保留）。为所选 `harnesses`（`antigravity`、`pi`、`codex`、`claude-code`、`opencode`）非破坏性安装席位状态 Hook/扩展适配器，绝不触碰已有用户/Herdr/Orca Hook 或 `~/.codex/config.toml`；由 `orbit uninstall` 干净移除、`orbit doctor` 只读体检。
- **历史字段 `enable_local_index`**：已随 SQLite 查询缓存一并移除。仍包含该字段的旧 `settings.json` 可正常读取（该字段被忽略），下次保存时不再写入。

### 运行状态与钩子

| 设置 | 默认值 | 作用 |
|---|---|---|
| `ORBIT_SEAT_STATUS_STALE_SECS` | 600 | ACP、钩子和探测状态的有效秒数。守护进程标记的崩溃和停滞状态保留至恢复。 |
| `ORBIT_HOOK_HEARTBEAT_SECS` | 12 | `orbit hook report` 接收重复工作心跳的最短间隔，单位为秒。状态变化立即上报。 |
| `ORBIT_HOOK_DEBUG_LOG` | 未设置 | 可选的丢弃诊断副本文件，也记录找不到工作区的情况。 |
| `PI_CODING_AGENT_DIR` | `~/.pi/agent` | 安装、检查和卸载使用的 Pi 根目录。Orbit 展开开头的 `~/`，并使用其下的 `extensions/orbit-seat-status.ts`。 |

未匹配或匹配到多个席位时，Orbit 会将诊断写入 `.orbit/daemon/hook-drops.log`。下次写入将超过 64 KiB 时会先清空文件。排查路由可查看原因、窗格句柄、会话 ID、PID 和工作目录。这些字段可能包含本机会话信息。

---

## 仓库级配置与状态（`<repo>/.orbit/`）

`.orbit/` 默认被 Git 忽略，并在同一仓库的所有 linked Git worktree 间共享同一套状态根目录：

| 路径 | 用途 |
|---|---|
| **`.orbit/settings.json`** *（可选）* | 仓库级覆盖：`skills` 增删差量（如 `["-dream-reflect", "+fork-task"]`）、`transport`、`acp_harnesses`、`acp_profiles`、`live_history_lines`、`live_show_thoughts`（`orbit transport` / `orbit acp` 加 `--local`） |
| **`.orbit/acp-registry.json`** *（可选）* | 仓库级自定义 ACP 适配器 |
| **`.orbit/roles/<id>/ROLE.md`** *（可选）* | 仓库级自定义角色定义或覆盖（单文件 YAML Frontmatter Markdown：`id`、`description`、可选 `status: active\|retired`；4 层优先级 `builtin < ~/.config/orbit/roles/ < .orbit/roles/ < .orbit/tasks/<id>/roles/`，并兼容 `.orbit/reviewer.md` 作为 `reviewer` 回退） |
| **`.orbit/sessions.json`** | 角色席位绑定表（支持 `<role>` 与多席位 `<role>:<slot>`，如 `planner`、`executor:backend`、`reviewer:security`、`tracker` 或自定义角色；含传输方式 `native_termd`/`herdr_pane`/`rex_block`/`tmux_pane`/`acp`/`external_card`、`handle`、`acp_session_id`、`cwd` 与席位级模型/思考覆盖） |
| **`.orbit/install-manifest.json`** | Schema v3 仓库安装清单 |
| **`.orbit/project-profile.md`** *（可选）* | 仓库画像与 `<!-- orbit:learned:start/end -->` 块（升级时完整保留） |
| **`.orbit/daemon/`** | `orbitd` 运行时的 `pid.json`、`daemon.log`、`effects.jsonl` |
| **`.orbit/seat-status/<task>/<seat>.json`** | 易失性席位运行状态快照（`working`、`blocked`、`idle`、`crashed`、`stalled`、唤醒确认与实时延后倒计时），由 `orbit hook report` 与 `orbitd` 原子写入，零 `board_revision` 变动 |
| **`.orbit/tasks/<id>/`** | 单个任务工作单元：`events.jsonl`、`state.json`、自动投影的 `state.md`（含 `## Team` 表）、本地 `roster-seen/<seat>.json` 团队变更已读快照（不计入修订号）、`records.md` / `README.md`、`stages/`、`assets/`、`runs/` |
| **`.orbit/shared/`** | 跨任务资源锁 `README.md`、共享脚本/基线与 `findings.md` |

---

## 本地缓存（`~/.cache/orbit/`）

- **`~/.cache/orbit/index.sqlite`**：已移除的 SQLite 检索缓存遗留文件。`orbit search` 现在直接扫描 `.orbit/`，不再读写该文件；遗留的 `~/.cache/orbit/index.sqlite` 可安全删除。
