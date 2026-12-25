# 配置文件说明

Orbit 将配置清晰划分为三层：**用户全局配置**（`~/.config/orbit/`）、**仓库级状态与覆盖**（`<repo>/.orbit/`）以及**可丢弃本地缓存**（`~/.cache/orbit/`），全部采用纯 JSON 或 Markdown 文件存储。

---

## 配置优先级（从高到低）

当同一配置项在多处出现时，按以下顺序覆盖：

1. **CLI 命令行参数**（如 `orbit tui --theme dark --ascii`、`orbit install --lang zh`、`orbit bind --model ...`）
2. **环境变量**（`ORBIT_THEME`、`ORBIT_LANG`、`ORBIT_ASCII`、`ORBIT_LIVE_SHOW_THOUGHTS`、`ORBIT_LIVE_HISTORY_LINES`、`ORBIT_CONFIG_DIR`、`ORBIT_HOME`、`ORBIT_TRUST_FILE`、`ORBIT_TARGET_ROOT`）
3. **仓库级覆盖**（`<repo>/.orbit/settings.json`、`<repo>/.orbit/acp-registry.json`）
4. **用户全局配置**（`~/.config/orbit/settings.json`、`~/.config/orbit/acp-registry.json`）
5. **内置默认值**（`language: "en"`、`tui_theme: "terminal"`、`live_history_lines: 500`、`live_show_thoughts: true`）

---

## 用户全局配置（`~/.config/orbit/`）

可通过 `ORBIT_CONFIG_DIR` 自定义目录（或用 `ORBIT_HOME` 统一重定向 `~/.local/bin` 与 `~/.config/orbit`）。

| 文件 | 管理方式 | 用途 |
|---|---|---|
| **`settings.json`** | `orbit install --global`、`orbit acp use`、`orbit acp config` | 主全局配置：版本、界面语言、已装 Harness/技能、默认 ACP 列表与模型档位、Live 面板设置 |
| **`trust.json`** | `orbit trust add\|remove\|list` | 显式信任的仓库白名单（仅白名单仓库可开启 `always-on` 唤醒与 `.orbit/hooks/*`） |
| **`repos.json`** | `orbit init` | 本机已初始化 Orbit 的仓库索引 |
| **`acp-registry.json`** *（可选）* | 手动编写 | 自定义或覆盖 14 个内置 ACP v1 适配器命令 |
| **`tmux-popup.conf`** *（可选）* | `orbit install --global --tui-popup` | `tmux` 弹窗快捷配置片段 |
| **`share/`** | `orbit install --global` / `orbit update` | 模板、`WORKFLOW.md`、`harnesses.json` 与 `skills/manifest.json` |

### `~/.config/orbit/settings.json` 示例

```json
{
  "schema_version": 1,
  "orbit_version": "0.3.1",
  "language": "zh",
  "harnesses": ["antigravity", "pi"],
  "acp_harnesses": ["antigravity", "pi"],
  "acp_profiles": {
    "antigravity": { "model": "Gemini 3.1 Pro", "thinking": "high" },
    "pi": { "thinking": "medium" }
  },
  "live_history_lines": 500,
  "live_show_thoughts": true,
  "skills": [
    "bind-role", "fork-task", "task-cleaner", "update-orbit",
    "learn-from-target", "dream-reflect", "report-issue"
  ],
  "enable_tui_popup": false,
  "enable_global_router": true,
  "enable_local_index": true,
  "updated_at": "2026-12-25 22:00"
}
```

### 核心字段含义

- **`language`**：`"en"` 或 `"zh"` —— 控制 `orbit install`、`orbit init`、无参数 `orbit` 与 `orbit tui` 的界面语言（`state.md` 内部机器解析字段始终保持英文）。
- **`acp_harnesses`**：`orbit acp doctor` 默认扫描的 Harness 列表（用 `orbit acp use antigravity pi` 配置）。
- **`acp_profiles`**：各 Harness 在 ACP 唤醒时自动应用的默认模型与思考档位。
- **`live_history_lines` / `live_show_thoughts`**：`orbit tui` Live 标签内存保留行数（`50..=10000`，默认 `500`）与默认是否展开 `[THOUGHT]`。
- **`enable_global_router`**：安装 ~28 词条件全局路由，仅在存在 `ORBIT.md` 的仓库中生效。

---

## 仓库级配置与状态（`<repo>/.orbit/`）

`.orbit/` 默认被 Git 忽略，并在同一仓库的所有 linked Git worktree 间共享同一套状态根目录：

| 路径 | 用途 |
|---|---|
| **`.orbit/settings.json`** *（可选）* | 仓库级覆盖：`skills` 增删差量（如 `["-dream-reflect", "+fork-task"]`）、`acp_harnesses`、`acp_profiles`、`live_history_lines`、`live_show_thoughts` |
| **`.orbit/acp-registry.json`** *（可选）* | 仓库级自定义 ACP 适配器 |
| **`.orbit/sessions.json`** | 角色席位绑定表（`planner`/`executor`/`reviewer`、传输方式、`acp_session_id`、`cwd`、席位级模型/思考覆盖） |
| **`.orbit/install-manifest.json`** | Schema v2 资产校验清单（供 `install-diff` 与 `/update-orbit` 使用） |
| **`.orbit/project-profile.md`** *（可选）* | 仓库画像与 `<!-- orbit:learned:start/end -->` 块（升级时完整保留） |
| **`.orbit/daemon/`** | `orbitd` 运行时的 `pid.json`、`daemon.log`、`effects.jsonl` |
| **`.orbit/tasks/<id>/`** | 单个任务工作单元：`events.jsonl`、`state.json`、`state.md`、`README.md`、`stages/`、`assets/`、`runs/` |
| **`.orbit/shared/`** | 跨任务资源锁 `README.md`、共享脚本/基线与 `findings.md` |

---

## 本地一次性缓存（`~/.cache/orbit/`）

- **`~/.cache/orbit/index.sqlite`**：支撑 `orbit search` 的本地 SQLite 检索缓存，随时可用 `orbit index rebuild` 重建，可安全删除。
