# 唤醒机制与各终端行为说明

本文档详细说明 Orbit 常驻守护进程（`orbitd`）在各种交互式终端与无头（headless）传输后端下，**何时唤醒、何时延后（Deferred）、何时去重作废（Superseded）以及何时直接阻断（FailedClosed）**。

!!! info "核心心智模型"
    - **新建任务默认启用 `auto-wake`（`always_on`）模式**；而只要 `orbitd` 未启动或任务切换到 `manual`（`orbit mode --task <id> --execution manual`；兼容别名 `always-on` / `always_on`），**零守护进程 Layer 0 手动模式**依然开箱可用。
    - **已下线 `trust.json` 门禁**：启用 `auto-wake` 后即可直接执行。安全边界由「仅允许全局 `~/.config/orbit/settings.json` 配置 `backends.*.bin` / `backends.*.socket`」、仓库配置符号链接防护以及拒绝 Git 跟踪的 `.orbit/hooks/*` 共同保障（详见 [信任与安全](../reference/security.md)）。
    - **绝不自动拉起新 Agent**：`orbitd` 只会唤醒已在 `.orbit/sessions.json` 中由人类显式绑定的席位（seat）。席位未绑定、已退出或无法验证时，一律 fail-closed 并生成人工决策卡（Decision Card）。

---

## 1. 席位模型：交互式终端 vs. 无头 ACP

Orbit 在 `orbit transport doctor`、`orbit install` 与 `orbit watch` 中严格区分两种席位模型：

| 席位模型 | 传输后端 | 同会话实时观看（`orbit watch`） | 唤醒投递方式 |
| --- | --- | --- | --- |
| **交互式终端席位** | `native_termd` *（内置推荐）*、`herdr_pane`、`rex_block`、`tmux_pane` | **支持** — 直接内嵌在 `orbit tui`「智能体」标签页（`native_termd`），或跳转/附着到外部终端窗格 | 通过就绪门禁后，向 Agent 的实时终端输入框注入单行唤醒指令 |
| **无头 ACP / RPC 席位** | `acp`、`pi_rpc` | **不支持**（`WatchTarget::NotSupported`）— 在 `orbit tui` 的 `2 智能体` 标签页实时观察 | 通过 stdio JSON-RPC 调用 `session/resume`（或 `session/load`）+ `session/prompt`，无终端输入框 |
| **托管 / 兜底席位** | `orbit_pty`、`cold_resume`、`external_card` | **不支持** | 进程内 PTY、有界冷恢复或人工决策卡兜底 |

默认传输选择与回退顺序（`fallback_order`）：

```text
native_termd > herdr_pane > rex_block > tmux_pane > acp > external_card
```

---

## 2. 端到端唤醒生命周期

每次唤醒都会在 `orbit-actions` 与 `orbitd` 中按以下 5 个确定性阶段执行：

```text
orbit handoff / orbit wake
  │
  ▼  1. 策略校验与入队（.orbit/inbox/<role>.jsonl）
  │     • task.execution_mode == always_on
  │     • hop_count < max_hops（默认 50）且 !confirm_wake
  │     • 目标席位已绑定且存活（否则生成 Decision Card）
  │     • 记录 target_seat（席位/会话 ID）、origin_event_id 与 force 标志
  │
  ▼  2. 合并去重（Coalescing）与注入前 Superseded 守卫（orbitd）
  │     • 按 (task_id, target_role, target_seat) 分组与隔离执行通道
  │     • 同一席位堆积的旧工单 -> Superseded（0 Token 浪费）
  │     • 任务已终态或目标席位已推进看板 -> Superseded
  │
  ▼  3. 传输就绪预检（只读，位于写入 InFlight WAL 之前）
  │     • 硬阻断（FailedClosed）-> Decision Card（即使 --force 也不可跳过）
  │     • 软延后（Deferred）    -> 退避重试（400ms -> 1s -> 2s -> 4s -> 5s）
  │     • 就绪（Ready）         -> 进入投递
  │
  ▼  4. 原子抢占 InFlight（对 effects.jsonl 加 AdvisoryLock）
  │     • 再次校验并发 handoff 是否已将工单标记为 Superseded
  │     • 若已终态或已 InFlight -> 零字节注入，干净中止
  │
  ▼  5. 有界投递与「最多补发一次 Enter」校验
        • 单行有界提示（<= 280 字符）-> 等待稳定 -> 发送 Enter
        • 提交后复查：若仍滞留输入框，最多补发一次 Enter（绝不重复敲字）
```

### 2.1 何时自动入队唤醒

- 任务处于 `auto-wake`（`always_on`）模式且执行 `orbit handoff` 时，满足以下条件会自动入队：
  - 目标角色与发起者角色不同（仅跨角色触发，Agent 不会自动唤醒自己）。
  - 任务状态为 `ready` 或 `review`（若状态为 `running`，仅在显式传入 `--next` / `--next-role` 时触发）。
  - 未传入 `--no-wake`（`orbit tui` 的 Save 操作使用 `NoWake`，仅保存草稿不会误唤醒）。
- 也可通过 `orbit wake --task <T> --role <R> [--msg ...] [--force]` 显式发起唤醒，复用完全一致的策略与已关闭任务校验。

### 2.2 合并去重（Coalescing）与多 Agent 同角色隔离（`target_seat`）

`orbitd` 按三元组对未终态唤醒工单进行合并去重并分配并发 `EffectWorker` 通道：

```text
(task_id, target_role, target_seat)
```

- **同一席位多次唤醒：** 针对同一个 `(task_id, target_role, target_seat)` 堆积的多条未终态工单（含正在退避休眠的工单），旧工单会被立即标记为 `Superseded`，仅保留并投递**最新一条**。若批次中任意一条带有 `force: true`，保留下来的最新工单会继承 `force: true` 并立即跳过退避等待。
- **同任务同角色多 Agent（后续多席位支持）：** 每条 `InboxMessage` 均携带 `target_seat`（JSON 兼容别名 `role_id` / `seat_id`，例如 `executor/pi-1` 与 `executor/pi-2`，或 `executor:backend` 与 `executor:ui`）。发往同一 `(task_id, role)` 下不同席位的唤醒：
  - **绝不会互相合并覆盖**；
  - 运行在**彼此独立的并发 Worker 通道**中，互不阻塞；
  - 严格按 `session_id` 精确匹配目标席位（若指定席位已解绑则 fail-closed，绝不误发给兄弟 Agent）。
- **向后兼容：** 旧版本遗留的 `target_seat: null` 工单会自动解析到当前 `(task_id, role)` 的单席位 `session_id`，确保平滑升级时不会重复投递。

### 2.3 并行竞态防护（`EffectStatus::Superseded`）

当 Agent B 完工并触发唤醒时，若 Agent A 正在工作、期间已经看到并处理了 Agent B 的产出并推进了看板：

1. **同回合即时回收：** Agent A 执行 `orbit handoff` 关闭任务（`done`/`cancelled`）或将所有权移交他人时，`orbit-actions` 会在本回合结束前将 `.orbit/daemon/effects.jsonl` 中属于 Agent A 的非强制挂起唤醒工单立即标为 `Superseded`。任务未关闭时仅回收与自身 `target_seat` 匹配的工单，不会误伤兄弟席位、已处于 `in_flight` 的工单或显式 `force: true` 工单。
2. **注入前守卫：** `orbitd` 在探测终端前会检查任务是否已终态，以及当 `!ticket.force` 时，通过精确的 `origin_event_id` 检查 `events.jsonl` 中目标席位是否已在原事件之后提交了新的 `Handoff` 并将 `task.next` 移交给他人；命中则直接标为 `Superseded`。
3. **原子 `InFlight` 锁检查：** 在异步 `check_readiness()` 完成后、真正写入终端前，通过 `try_transition_to_in_flight()` 在 `AdvisoryLock` 下二次确认未被并发 `handoff` 标为 `Superseded`，确保零误注入。

### 2.4 重试退避、后台看门狗与崩溃恢复

- **Deferred 重试节奏：**
  - **首次重试：** `400ms`（可通过 `ORBIT_DEFER_FIRST_RETRY_MS` 调整，范围 `25..=2000ms`），短任务体感更快。
  - **第 2 次及以后：** 指数退避 `1s → 2s → 4s → 5s`（`ORBIT_DEFER_BACKOFF_BASE_MS`，默认 `1000ms`，封顶 `5000ms`）。
  - **空闲即刻唤醒（Wake-on-Idle）：** 若唤醒工单正在退避等待期间，权威 `Hook` 或 `ACP` 上报该席位转为 `Idle`，`orbitd` 会直接跳过剩余退避时间，在下一轮轮询立即投递。
- **零膨胀实时延后：** 同一工单仅首次 `Deferred` 追加写入 `.orbit/daemon/effects.jsonl`，后续重试仅原地更新 `.orbit/seat-status/<task_id>/<seat_key>.json` 中的 `next_retry_at_ms`、`consecutive_defers` 与 `reason`，避免 WAL 无限膨胀。
- **实时可见性：** 延后状态（原因标签、`:slot` 席位键与距下次重试倒计时）会实时展示在 `orbit daemon status`、`orbit tui` **Board** 席位行（`[deferred (draft) · retry in 2s]`）以及 **Live** 顶栏的跨角色提示（`⏳ Wake deferred:`）。
- **周期性后台看门狗：** 即使**没有任何收件箱流量**，`orbitd` 也会按 `ORBIT_WATCHDOG_INTERVAL_MS`（默认 `2000ms`）定期巡检所有活跃非终态任务——推进 `unacked` 确认超时、检测 `stalled after compact`、识别崩溃或退回裸 Shell 的 Agent、在同窗格重开后自动恢复，并自动关闭已恢复席位的 `daemon:seat_crashed` 决策卡。
- **崩溃恢复：** 若 `orbitd` 在 `in_flight` 期间异常崩溃（如 `SIGKILL`），下次启动会自动将其收口为 `Unverifiable` 并生成 `stranded_effect` 决策卡，**绝不盲目重发**。

---

## 3. 各终端 / 传输后端唤醒条件对比矩阵

| 场景 / 判定信号 | `rex_block`（Rex `1.0.1`, API `>= 31`） | `herdr_pane`（Herdr `0.7.4`, proto `>= 16`） | `tmux_pane` | `native_termd` *（内置 `orbit termd`，推荐）* | `acp`（无头 JSON-RPC） |
| --- | --- | --- | --- | --- | --- |
| **席位模型** | 交互式终端 | 交互式终端 | 交互式终端 | 交互式终端 | 无头 ACP |
| **Handle 格式** | `rex://block:<uuid>[@<server>]` | `herdr://[<session>/]<pane_id>` | `%<pane_id>`（如 `%42`） | `termd://<term_id>` | `acp_session_id`（+ 可选 `cmd:...`） |
| **窗格 / 进程已退出** | `FailedClosed`（`seat_offline`，`process.last_exit != null`） | `FailedClosed`（`seat_offline`，无前台进程且无 `shell_pid`） | `FailedClosed`（`seat_offline`，`pane_dead=1`） | `FailedClosed`（`seat_offline`，PTY holder 退出） | 适配器或会话不可达时 `FailedClosed` |
| **Agent 退回裸 Shell** *（sh/bash/zsh/fish/pwsh/powershell）* | `FailedClosed`（`seat_agent_exited`，基于 `process.foreground`；*存在 Agent 祖先或新鲜 `Hook: Working` 时豁免*） | `FailedClosed`（`seat_agent_exited`，优先于滚屏检测；*存在子 Agent PID 或新鲜 `Hook: Working` 时豁免*） | `FailedClosed`（`seat_agent_exited`，优先于 copy-mode；*存在子 Agent PID 或新鲜 `Hook: Working` 时豁免*） | `FailedClosed`（`seat_agent_exited`） | 不适用（直连适配器子进程） |
| **用户向上滚屏 / 进入 copy-mode** | **照常唤醒** *（Rex `1.0.1` 滚屏位置仅存于客户端，服务端不可观测）* | **延后（`scroll`）**（`pane.scroll.offset_from_bottom > 0`） | **延后（`copy_mode`）**（`pane_in_mode=1`） | **无打扰唤醒** — `Observer` 视口互不抢占滚屏与焦点 | 不适用（无终端视口） |
| **用户在输入框正在打字（`draft_wait`）** | **延后（`draft`）**（`OSC 7577` + `HarnessInputProfile` 检测 `capture` 尾部 64 行） | **延后（`draft`）**（`OSC 7577` + `HarnessInputProfile` 检测 `pane read` 64 行） | **延后（`draft`）**（`OSC 7577` + `HarnessInputProfile` 检测 `capture-pane -p -e -J`） | **原子 `Deferred (draft)`**（基于 `termd` 输入/OSC 7577 状态） | 不适用（无头回合队列） |
| **Agent 正在思考 / 执行工具** | **延后（`busy`）**（优先采信权威 `ACP`/`Hook` 状态 → 原生 `program_status` OSC 7501 → OSC → TUI 旋转指示器） | **延后（`busy`）**（优先采信权威 `ACP`/`Hook` 状态 → 原生 `pane.agent_status` → OSC → TUI 指示器） | **延后（`busy`）**（优先采信权威 `ACP`/`Hook` 状态 → `OSC 7501 rev 0.4` → TUI 指示器） | **延后（`busy`）**（权威 `ACP`/`Hook` → 原生 `OSC 7501 rev 0.4`） | 按 `(task_id, role, target_seat)` 通道串行调度 |
| **屏幕仍在持续流式输出** *（无明确空闲信号时）* | **延后（`streaming`）**（间隔 `250ms` 两次 `capture` 差异比对） | **延后（`streaming`）**（间隔 `250ms` 两次 `pane read` 差异比对） | **延后（`streaming`）**（间隔 `250ms` 两次 `capture-pane` 差异比对） | 原生 VT 活跃度追踪 | 通过 JSON-RPC `session/update` 流追踪 |
| **弹出交互式审批 / 选择弹窗** | **延后（`modal`）**（底部锚定弹窗检测） | **延后（`modal`）**（底部锚定弹窗检测） | **延后（`modal`）**（底部锚定弹窗检测） | **延后（`modal`）** / `OSC 7501 blocked` | 桥接为实时 Decision Card（`supervised` / `workspace_auto` / `fail_closed`） |
| **密码 / 无回显输入（no-echo）** | **直接 `FailedClosed`（`seat_password_prompt`）**（`input_mode`: `echo=false && canonical=true` → 决策卡） | 暂无原生信号（退化为启发式与稳定性检测） | 暂无原生信号（退化为启发式与稳定性检测） | **直接 `FailedClosed`（`seat_password_prompt`）**（PTY termios） | 不适用 |
| **执行 `orbit wake --force` 时** | 跳过 `draft`/`busy`/`modal`/`streaming`；**保留** `seat_offline`、`seat_agent_exited`、`seat_password_prompt` | 跳过 `scroll`/`draft`/`busy`/`modal`/`streaming`；**保留** `seat_offline`、`seat_agent_exited` | 跳过 `draft`/`busy`/`modal`/`streaming`；**保留** `copy_mode`、`seat_offline`、`seat_agent_exited` | 跳过软延后；保留硬安全守卫 | 跳过退避等待；保留策略与席位存活校验 |
| **文本注入与回车校验** | `rex send -s <B> -b <B> -- <prompt>` + `150ms` + `rex send-key enter` + `250ms` 复查 *（Codex 最多补发 3 次 Enter、绝不重复输入文本）* | `herdr pane send-text <P> <prompt>` *（不加 `--`）* + `250ms` + `pane send-keys enter` + `250ms` 复查 *（Codex 最多补发 3 次 Enter、绝不重复输入文本）* | `tmux send-keys -t <P> -l <prompt>` + `150ms` + `send-keys Enter` + `250ms` 复查 *（Codex 最多补发 3 次 Enter、绝不重复输入文本）* | 原生协议 `inject_wake` + ACK | JSON-RPC `session/prompt` |

---

## 4. 交互式终端共享就绪门禁详解

### 4.1 硬阻断顺序（永远优先于软延后）

所有交互式终端后端都会**先检查硬阻断，再检查软延后**，确保 `orbit wake --force` 绝不可能把唤醒文本注入已退出的窗格、裸 Shell 或密码输入框：

1. **Handle 与服务可达性：** 句柄缺失/非法，或终端服务/窗格不可达 → `FailedClosed`。
2. **进程存活检查：** 窗格已死 / 子进程已退出 → `FailedClosed`（`seat_offline`）。
3. **裸 Shell 退出守卫：** 当绑定席位声明了已知 Agent harness（`pi`、`antigravity`/`agy`、`claude`/`claude-code`、`codex`、`gemini`、`opencode`、`cursor`、`goose`、`amp`、`cline`、`kimi-code`、`qwen-code`）且当前前台进程退回裸 Shell（`sh`、`bash`、`zsh`、`fish`、`dash`、`ksh`、`csh`、`tcsh`、`nu`、`pwsh`、`powershell`，兼容 `.exe` 后缀），**且**进程血缘/子进程查找（Rex 祖先链、Unix 下 tmux/Herdr 窗格后代进程）与新鲜的权威 `Hook`/`ACP` `Working` 状态均未表明 Agent 正在执行 Shell 工具调用时 → `FailedClosed`（`seat_agent_exited`）。显式绑定为裸 Shell 的席位（`harness: None`）不受限制。
4. **无回显密码提示（`rex_block`）：** 检测到 `echo == false && canonical == true` → 立即 `FailedClosed`（`seat_password_prompt`）并弹出决策卡，避免无限期 `Deferred`。

### 4.2 输入框草稿检测（`OSC 7577` + `HarnessInputProfile`）

草稿检测严格按「协议信号优先、特征表兜底」执行以降低误判：

1. **优先读取 `OSC 7577`：** 当最后一条 OSC 码为 `7577` 时：
   - `draft=1` / `draft=true` / `draft=dirty` → `Deferred (draft)`；
   - `draft=0` / `draft=false` / `draft=empty` → 明确视为空输入框，跳过文本启发式（`OSC 133;A` 会重置该标志）。
2. **按 `session.harness` 查询 `HarnessInputProfile` 特征表：**
   - `pi` 同时检查带边框和默认仅有分隔线的输入框。即使草稿超过 14 行，也会向上扫描到前一条分隔线，识别 `↑ 6 more`、`↓ 10 more` 等滚动提示，忽略模型状态行。空输入框表示空闲。
   - `antigravity` / `agy` 将暗色提示和 `> Plan mode: read-only planning (shift+tab to cycle)` 等模式占位符视为空闲。用户输入 `> please review this diff` 等草稿时延后投递。
   - `claude-code`：无边框 `❯ `、`> `、`claude> ` *（不误判正文中的 `$ ` 命令示例）*。
   - `codex`：无边框 `› `、`❯ `、`> `、`codex> `。
   - `shell`：无边框 `$ `、`% `、`# `、`❯ `、`> `。
   - `generic`：未知 harness 时的通用集合。

### 4.3 交互式审批 / 选择弹窗守卫

为防止把唤醒指令误敲进权限确认或选择器弹窗：

- **底部空提示符短路：** 若窗格最底部呈现干净的空闲输入提示符（空 Pi 边框输入框，或页脚上方的孤立 `>` / `❯` / `›` / `$` / `%` / `#`），直接返回 `false`，避免上方对话正文中提到 `"Allow once"` 或 `"[y/N]"` 导致永久卡死。
- **底部锚定识别：** 否则检查底部 2 行非边框内容是否以 `[y/N]` / `[Y/n]` / `(y/n)` 结尾，以及底部 8 行是否出现选择器页脚（`Enter to select`、`Use arrow keys`、`Space to toggle`、`↑/↓ to navigate`）或锚定选项（`1. Allow once`、`❯ Allow always`、`Deny` 等），命中则返回 `Deferred (modal)`。

---

## 5. 各终端特有说明与注意事项

### 5.1 `rex_block`（Rex）
- 所有 `rex` 命令均强制携带 `--autostart=false`（防止只读探测悄悄拉起 Rex 服务）和 `-s <block_id>`（Rex `1.0.1` 在跨会话/守护进程环境下要求显式指定会话作用域）。
- 注入文本使用 `rex send -s <B> -b <B> -- <prompt>`，避免提示语以 `-` 开头被误解析为参数。
- **滚屏说明：** Rex `1.0.1` 的滚屏偏移仅由 Rex 客户端维护，服务端块 API 不可见，因此在 Rex 中上翻历史记录时仍会照常唤醒。
- **密码场景：** Unix 下借助 `com.superlogical.terminal.input_mode` 检测 `echo=false && canonical=true`，直接转人工决策卡。

### 5.2 `herdr_pane`（Herdr）
- `pane process-info` 严格排在 `scroll.offset_from_bottom > 0` 之前执行，保证 `--force` 可以跳过滚屏延后，但绝不会绕过 `seat_offline` / `seat_agent_exited`。
- `herdr pane send-text <pane_id> <prompt>` **不传 `--`**（Herdr `0.7.4` 会把 `--` 按字面键入），默认提交间隔 `250ms`（`ORBIT_HERDR_SUBMIT_DELAY_MS`）。
- 由于 Herdr `0.7.4` 中 `pane.revision` 在普通输出时不会递增，当 `agent_status` 未显式进入空闲态时，Orbit 采用两次 `pane read --source recent-unwrapped --lines 64 --format text` 差异比对来判断流式输出。

### 5.3 `tmux_pane`（tmux）
- 通过单次 `tmux display-message -p -t <pane>` 依次校验 `pane_dead` → 裸 Shell → `pane_in_mode`。
- **`pane_in_mode`（copy-mode / `prefix + [`）：** 即使使用 `orbit wake --force` 也**不会**强制绕过 copy-mode，因为处于 copy-mode 时 `tmux send-keys` 会触发翻页/搜索快捷键而非输入到 Agent。按 `q` 或 `Esc` 退出 copy-mode 后，挂起唤醒会在下一轮自动投递。

### 5.4 `acp`（无头 ACP v1）
- 无终端视口与输入框；`orbitd` 按需通过 stdio JSON-RPC 附着并调用 `session/resume`（降级 `session/load`），绝不私自 `session/new`。
- 工具权限受 `acp_permission_policy`（`supervised` / `workspace_auto` / `fail_closed`）约束，详见 [ACP Always-On 自动唤醒](../guides/acp-always-on.md)。

---

## 6. 常见人类操作速查表

| 你当前的操作状态 | 交互式终端席位的唤醒表现 | 建议动作 |
| --- | --- | --- |
| **正在 Agent 输入框打字（未回车）** | **延后（`draft`）**，按 `400ms → 1s → 2s → 4s → 5s` 重试 | 发完或清空草稿后自动唤醒（或运行 `orbit wake --force`） |
| **Agent 正在执行或流式输出** | **延后（`busy` / `streaming`）** | 等待当前回合结束后自动唤醒 |
| **在 `tmux` 中翻看历史（`prefix + [`）** | **延后（`copy_mode`）** *（`--force` 也会保护）* | 按 `q`/`Esc` 退出 copy-mode 即可投递 |
| **在 `herdr` 中向上翻看历史** | **延后（`scroll`）** | 滚回底部即可投递（或 `orbit wake --force`） |
| **在 `rex` 中向上翻看历史** | **正常唤醒** *（Rex `1.0.1` 滚屏为客户端状态）* | 无需操作 |
| **正在回答权限审批 / 选项弹窗** | **延后（`modal`）** | 完成或取消弹窗回到空闲提示符后自动投递 |
| **在 `rex` 中停在 `sudo` / 密码输入提示** | **立即转决策卡（`seat_password_prompt`）** | 处理密码提示并确认决策卡后再唤醒 |
| **Agent 崩溃退出回到 `zsh`/`bash`** | **立即转决策卡（`seat_agent_exited`）** | 重启 Agent 并通过 `/bind-task` 重新绑定 |
| **Planner 已在工作期间提前验收了 Executor 产出** | **自动标记 `Superseded`** *（0 字节注入、0 Token 浪费）* | 无需操作，看板已前进 |

---

## 7. 诊断命令与可调环境变量

### 实时诊断与强制唤醒

```bash
# 查看 orbitd 运行状态、effect 统计与当前被延后的唤醒及下次重试倒计时
orbit daemon status --format text

# 查看各传输后端可用性、回退顺序、席位模型边界与滚屏策略说明
orbit transport doctor --format text

# 跳过软延后（draft/busy/modal/scroll/streaming）强制唤醒；仍保留硬安全与 tmux copy-mode 保护
orbit wake --task <task_id> --role <role> --msg "Resume now" --force --format text
```

### 常用调优环境变量

| 环境变量 | 默认值 | 允许范围 | 说明 |
| --- | --- | --- | --- |
| `ORBIT_DEFER_FIRST_RETRY_MS` | `400` *（若 `base_ms` 更小则取 `base_ms`）* | `25..=2000` | 首次 `Deferred` 后的第一次重试间隔 |
| `ORBIT_DEFER_BACKOFF_BASE_MS` | `1000` | `25..=5000` | 指数退避基数（`base * 2^(n-2)`，上限 `5000ms`） |
| `ORBIT_TMUX_STABILITY_MS` | `250` | `0..=2000` | `tmux_pane` 两次截屏稳定性间隔（`0` 禁用） |
| `ORBIT_REX_STABILITY_MS` | `250` | `0..=2000` | `rex_block` 两次截屏稳定性间隔（`0` 禁用） |
| `ORBIT_HERDR_STABILITY_MS` | `250` | `0..=2000` | `herdr_pane` 两次截屏稳定性间隔（`0` 禁用） |
| `ORBIT_TMUX_SUBMIT_DELAY_MS` | `150` | `0..=2000` | `tmux_pane` 键入文本后到发送 `Enter` 的等待时长 |
| `ORBIT_REX_SUBMIT_DELAY_MS` | `150` | `0..=2000` | `rex_block` `send` 与 `send-key enter` 之间的等待时长 |
| `ORBIT_HERDR_SUBMIT_DELAY_MS` | `250` | `0..=2000` | `herdr_pane` `send-text` 与 `send-keys enter` 之间的等待时长 |
| `ORBIT_{TMUX,REX,HERDR}_VERIFY_DELAY_MS` | `250` | `0..=2000` | 回车后复查延迟，未发出时最多补发一次 `Enter`（`0` 跳过） |
| `ORBIT_WAKE_ACK_GRACE_SECS` | `20` | `1..=3600` | 唤醒投递后未确认（`unacked`）的宽限切换窗口（秒） |
| `ORBIT_STALL_DEBOUNCE_SECS` | `20` | `1..=3600` | 压缩后空闲多久判定为 `stalled after compact`（秒） |
| `ORBIT_TMUX_MIN_WIDTH` | `40` | `10..=500` | `tmux` 窗格最小宽度，低于则延后并标记 `pane_too_small` |
| `ORBIT_TMUX_MIN_HEIGHT` | `8` | `3..=200` | `tmux` 窗格最小高度，低于则延后并标记 `pane_too_small` |

---

## 8. 统一席位状态、唤醒握手与故障检测

### 8.1 统一席位状态（单一只读快照）

Agent Hook 与唤醒传输协议位于**不同分层并协同工作**：

```text
Agent CLI（agy / pi / codex / claude / opencode）
   │  (1) 遥测层（正交的状态观测侧通道）
   ▼
Agent Hooks ──▶ `orbit hook report` ──▶ .orbit/seat-status/<task>/<seat>.json
                                              │
                     ┌────────────────────────┴────────────────────────┐
                     ▼                                                 ▼
           orbit tui / orbit seats                                  orbitd
           （纯只读展示：                                   （唤醒调度器与看门狗）
            ACP > hook > probe）                                       │
                                    (2) 传输层（消息投递）              ▼
                                                      rex_block / herdr_pane / tmux_pane / acp
```

传输层（`rex_block`、`herdr_pane`、`tmux_pane`、`acp`）负责**如何**投递唤醒提示；
Hook 层负责汇报窗格内 Agent **正在做什么**。即便通过 `--no-hooks` 关闭 Hook，
交互式传输仍可通过内置 OSC / 截屏启发式（`probe`）正常兜底工作。

每个席位的易失性运行状态会原子写入 `.orbit/seat-status/<task_id>/<seat_key>.json`
（`SeatRuntimeStatus`），写入方包括 Agent Hook（`orbit hook report --harness <id>`）、
`orbitd` 看门狗与 probe 兜底：

- **零 `board_revision` 变动：** 运行状态遥测绝不修改 `state.md` 与 `events.jsonl`，
  因此状态刷新不会让看板 CAS 版本号或待投递唤醒失效。
- **优先级 `ACP > hook > probe`：** `orbit-tui`、`orbit seats` 与 `orbit daemon status` 严格按
  `ACP`（无头 JSON-RPC 观测）> `Hook`（`orbit hook report`）> `Probe`（会话转录/截屏启发式）仲裁。
  只要最新观测来自 `ACP` 或 `Hook`，即便 harness 不在 probe 支持列表或同目录存在歧义席位也直接采用。
  `Daemon` 的 `crashed` / `stalled` 状态在比最近 Hook/ACP 更新时同样生效；经确认的 `Idle`
  不会因为 `state.md` 写着 `State: running` 而被误改为 `Working`。
- **状态枚举：** `working`、`blocked`、`idle`、`crashed`、`stalled`
  （含 `stalled after compact` 细节）。`session_id` 与当前绑定席位不一致的旧状态文件会被忽略。
- **只读消费方：** `orbit-tui` 对 `.orbit/seat-status/` 保持 100% 纯同步只读（零子进程、零写入）。

### 8.2 唤醒握手状态机

Orbit 按任务和席位合并待发送的唤醒。投递时记录 `pending_ack_ticket_id`、`delivered_at_ms` 和当前事件 ID。该席位在投递后的交接可确认唤醒。

若投递时原回合仍在运行（`queued_turn`），`ack_wait_for_idle` 保持为真。当前回合的心跳不能确认唤醒。首次进入 `idle` 后才开始计时，新的 `working` 或 `blocked` 状态转换可确认唤醒。空闲、停止和压缩事件本身不会确认唤醒。

Pi 开始处理通过 `steer` 或 `followUp` 排队的 `[Orbit wake …]` 或 `[Orbit notify …]` 用户消息时，`message_start` 立即发送 `wake_ack`，无需等待空闲。仅在回合运行期间，Pi 每 180 秒发送一次 `heartbeat` 保持状态有效。心跳不会确认唤醒。所有上报串行执行，确保结束事件排在先前的心跳之后。

超过 `ORBIT_WAKE_ACK_GRACE_SECS`（默认 20 秒）后，未确认的唤醒显示 `[unacked wake]`。Orbit 不重复发送，仍空闲的负责人可进入 `stalled`。

### 8.3 崩溃检测与裸 Shell 保护

调用工具可能暂时让 `bash`、`sh` 或 PowerShell 进入前台。Rex 检查祖先进程，Unix 上的 tmux 和 Herdr 检查窗格 Shell 下的代理进程。有效的 ACP 或钩子 `working` 状态也会保护当前回合。代理确实退出并返回裸 Shell 时，Orbit 以 `seat_agent_exited` 阻止投递。

原窗格重启后，钩子在 `.orbit/sessions.json` 中更新 PID 和工作目录，不改变任务修订号。看门狗先检查代理是否已重启，再判定崩溃。恢复后仅关闭该席位待处理的 `daemon:seat_crashed` 卡片。正常退出不会创建崩溃卡片。

### 8.4 压缩后卡死（stalled after compact）检测

工具和回合心跳默认每 12 秒刷新活跃席位。CLI、TUI 和守护进程统一在 600 秒后忽略过期的 ACP、钩子和探测状态。守护进程标记的崩溃和停滞状态保留至恢复。未匹配或匹配有歧义的报告可在 `.orbit/daemon/hook-drops.log` 排查。

`PostCompact` 和 `session.compacted` 保留正在运行的回合。Pi 用 `session_compact` 上报当前活动，失败时发送 `session_compact_failed`。后续心跳清除压缩标记。如果负责人压缩后停止工作，空闲超过 `ORBIT_STALL_DEBOUNCE_SECS`（默认 20 秒），看门狗可标记 `stalled after compact`，不会自动重试。手动席位和已延后的唤醒除外。

Pi 上报交互和无头主会话，过滤子代理。Codex 的 `SessionEnd` 表示正常退出。Codex 和 Claude Code 的 `PostToolUse` 立即清除权限阻塞。Claude 的 `Notification` 区分权限请求、交互询问、空闲提示和普通通知。

### 8.5 `pane_too_small` 与延后原因优先级

- `tmux_pane` 在输入框启发式检查之前先检查窗格尺寸：若
  `width < ORBIT_TMUX_MIN_WIDTH`（默认 `40`）或 `height < ORBIT_TMUX_MIN_HEIGHT`（默认 `8`），
  唤醒以 `pane_too_small` 原因延后（放大窗格或依赖 Agent Hook）；已确认的 `Hook: Idle`
  仅跳过尺寸限制，仍检查未发送的草稿、确认弹窗和屏幕稳定性。
- 软延后原因优先级固定为 **`busy > draft`**：Agent 仍在运行/流式输出时原因记为 `busy`；
  只有输入框中存在未发送的用户草稿且 Agent 空闲时才记为 `draft`。

延伸阅读：[CLI 命令参考](../reference/cli.md) · [配置文件说明](../reference/configuration.md) · [ACP Always-On 自动唤醒](../guides/acp-always-on.md) · [信任与安全](../reference/security.md)。
