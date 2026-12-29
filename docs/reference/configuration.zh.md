# 配置文件说明

Orbit 将配置清晰划分为三层：**用户全局配置**（`~/.config/orbit/`）、**仓库级状态与覆盖**（`<repo>/.orbit/`）以及**可丢弃本地缓存**（`~/.cache/orbit/`），全部采用纯 JSON 或 Markdown 文件存储。

---

## 配置优先级（从高到低）

当同一配置项在多处出现时，按以下顺序覆盖：

1. **CLI 命令行参数**（如 `orbit tui --theme dark --ascii`、`orbit install --lang zh --transport rex_block`、`orbit bind --transport ... --model ...`）
2. **环境变量**（`ORBIT_TRANSPORT`、`ORBIT_HERDR_BIN`、`ORBIT_REX_BIN`、`ORBIT_TMUX_BIN`、`ORBIT_TERMD_SOCKET`、`ORBIT_THEME`、`ORBIT_LANG`、`ORBIT_ASCII`、`ORBIT_LIVE_SHOW_THOUGHTS`、`ORBIT_LIVE_HISTORY_LINES`、`ORBIT_CONFIG_DIR`、`ORBIT_HOME`、`ORBIT_TARGET_ROOT`）
3. **仓库级覆盖**（`<repo>/.orbit/settings.json`、`<repo>/.orbit/acp-registry.json`）
4. **用户全局配置**（`~/.config/orbit/settings.json`、`~/.config/orbit/acp-registry.json`）
5. **内置默认值**（`transport.default: "auto"`、`transport.fallback_order: ["native_termd", "herdr_pane", "rex_block", "tmux_pane", "acp", "external_card"]`、`language: "en"`、`tui_theme: "terminal"`、`live_history_lines: 500`、`live_show_thoughts: true`）

---

## 用户全局配置（`~/.config/orbit/`）

可通过 `ORBIT_CONFIG_DIR` 自定义目录（或用 `ORBIT_HOME` 统一重定向 `~/.local/bin` 与 `~/.config/orbit`）。

| 文件 | 管理方式 | 用途 |
|---|---|---|
| **`settings.json`** | `orbit install --global`、`orbit transport use\|config`、`orbit acp use\|config` | 主全局配置：版本、界面语言、已装 Harness/技能、唤醒传输默认与回退顺序、仅限全局的后端二进制/Socket 路径覆盖、ACP 列表与模型档位、Live 面板设置 |
| **`repos.json`** | `orbit init` | 本机已初始化 Orbit 的仓库索引 |
| **`acp-registry.json`** *（可选）* | 手动编写 | 自定义或覆盖 14 个内置 ACP v1 适配器命令 |
| **`tmux-popup.conf`** *（可选）* | `orbit install --global --tui-popup` | `tmux` 弹窗快捷配置片段 |
| **`share/`** | `orbit install --global` / `orbit update` | 模板、`WORKFLOW.md`、`harnesses.json` 与 `skills/manifest.json` |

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
  "updated_at": "2026-12-25 22:00"
}
```

### 核心字段含义

- **`language`**：`"en"` 或 `"zh"` —— 控制 `orbit install`、`orbit init`、无参数 `orbit` 与 `orbit tui` 的界面语言（`state.md` 内部机器解析字段始终保持英文）。
- **`acp_harnesses`**：`orbit acp doctor` 默认扫描的 Harness 列表（用 `orbit acp use antigravity pi` 配置）。
- **`acp_profiles`**：各 Harness 在 ACP 唤醒时自动应用的默认模型与思考档位。
- **`transport`**：唤醒传输协议配置（`default`、`fallback_order` 以及各后端 `backends.<name>.{enabled, bin, socket}`）。可在安装向导配置（`orbit install --global --transport <backend>`），或随时通过 `orbit transport use` / `orbit transport config` / `orbit transport doctor` 管理。交互式终端席位（`herdr_pane`、`rex_block`、`tmux_pane`）支持 `orbit watch` 同会话实时观察；无头 ACP 席位（`acp`）通过 stdio JSON-RPC 运行并在 `orbit tui` `Live` 监控。
- **`live_history_lines` / `live_show_thoughts`**：`orbit tui` Live 标签内存保留行数（`50..=10000`，默认 `500`）与默认是否展开 `[THOUGHT]`。
- **`enable_global_router`**：安装 ~28 词条件全局路由，仅在存在 `ORBIT.md` 的仓库中生效。
- **历史字段 `enable_local_index`**：已随 SQLite 查询缓存一并移除。仍包含该字段的旧 `settings.json` 可正常读取（该字段被忽略），下次保存时不再写入。

---

## 仓库级配置与状态（`<repo>/.orbit/`）

`.orbit/` 默认被 Git 忽略，并在同一仓库的所有 linked Git worktree 间共享同一套状态根目录：

| 路径 | 用途 |
|---|---|
| **`.orbit/settings.json`** *（可选）* | 仓库级覆盖：`skills` 增删差量（如 `["-dream-reflect", "+fork-task"]`）、`transport`、`acp_harnesses`、`acp_profiles`、`live_history_lines`、`live_show_thoughts`（`orbit transport` / `orbit acp` 加 `--local`） |
| **`.orbit/acp-registry.json`** *（可选）* | 仓库级自定义 ACP 适配器 |
| **`.orbit/sessions.json`** | 角色席位绑定表（`planner`/`executor`/`reviewer`、传输方式 `native_termd`/`herdr_pane`/`rex_block`/`tmux_pane`/`acp`/`external_card`、`handle`、`acp_session_id`、`cwd`、席位级模型/思考覆盖） |
| **`.orbit/install-manifest.json`** | Schema v3 仓库安装清单 |
| **`.orbit/project-profile.md`** *（可选）* | 仓库画像与 `<!-- orbit:learned:start/end -->` 块（升级时完整保留） |
| **`.orbit/daemon/`** | `orbitd` 运行时的 `pid.json`、`daemon.log`、`effects.jsonl` |
| **`.orbit/tasks/<id>/`** | 单个任务工作单元：`events.jsonl`、`state.json`、`state.md`、`README.md`、`stages/`、`assets/`、`runs/` |
| **`.orbit/shared/`** | 跨任务资源锁 `README.md`、共享脚本/基线与 `findings.md` |

---

## 本地缓存（`~/.cache/orbit/`）

- **`~/.cache/orbit/index.sqlite`**：已移除的 SQLite 检索缓存遗留文件。`orbit search` 现在直接扫描 `.orbit/`，不再读写该文件；遗留的 `~/.cache/orbit/index.sqlite` 可安全删除。
