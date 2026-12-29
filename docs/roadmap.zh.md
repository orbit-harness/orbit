# Orbit 演进路线图

**核心优先级：`orbit-tui` 与终端生态优先 → `Orbit-ADE` 桌面工作台 → `orbit-mobile` 移动伴侣。**

Orbit `v0.3.6` 已交付纯 Rust 共享任务板（`orbit-core`）、统一同步动作层（`orbit-actions`）、二进制多客户端传输协议（`orbit-protocol`）、终端实时同会话唤醒（`rex_block`、`herdr_pane`、`tmux_pane` 及 14 个 ACP v1 Harness）与 4 标签伴随式 `orbit tui` 驾驶舱。

本页概览 **v0.4 → v0.6+ 优化演进路线**。完整技术规范请参阅 [RFC 0005（v0.4+ 优化路线图）](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0005-orbit-v04-optimization-roadmap.md)、[RFC 0003（Orbit-ADE 与多客户端架构）](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0003-orbit-app-gpui-document-review.md)、[RFC 0004（原生传输协议与 `termd`）](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0004-native-transport-protocol.md) 与 [RFC 0006（Crate 布局与代码结构重构）](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0006-crate-layout-refactor.md)（[#37](https://github.com/orbit-harness/orbit/issues/37)），总览追踪见 [#17](https://github.com/orbit-harness/orbit/issues/17)。

---

## 目标多客户端架构

三类客户端全部共享同一套纯 Rust 核心契约（`orbit-core`、`orbit-actions`、`orbit-protocol`），并连接至两个职责清晰解耦的本地/远端服务——**`orbitd`**（任务/席位调度、唤醒策略、状态持久化、人工闸门）与 **`termd`**（PTY 持有、会话持久化、实时终端流）：

![Orbit 未来终端架构图：Orbit TUI、Orbit 桌面端与移动端通过原生传输协议连接 Orbit Server (orbitd) 与 Orbit Terminal Server (termd)](assets/orbit-future-terminal-architecture.jpg)

| 客户端 | 阶段与优先级 | 协议角色与传输 | 核心定位 |
|---|---|---|---|
| **`orbit-tui`** | **Wave 1–2（`P0`/`P1`）** | `termd` `Observer` + 外部 `WatchTarget` 焦点跳转 | `<15ms` 零 GPU 终端驾驶舱，同时作为可嵌入插件运行于 Herdr、Rex、tmux 与 Zellij |
| **`orbit-ade`**（`ui/orbit-app`） | **Wave 3（`P2`）** | `termd` `Interactive`（GPUI + `libghostty-vt`） | 原生 **Agentic Development Environment**：多 Agent 实时终端分屏、富文档/SVG/PNG 审阅、双栏 Diff 与行内批注、多仓库/Worktree/SSH 编排 |
| **`orbit-mobile`** | **Wave 4（`P3`）** | `termd` `Observer` + 受限 `orbitd` 控制 RPC | 离桌审批与巡检伴侣：通过 Tailscale/SSH 直连（可选 E2EE 推送中继）处理 `[PERM]` / 决策卡审批、阅读 Diff/阶段报告与快捷交接 |

---

## 分阶段演进计划

### Wave 1（`P0` · `v0.3.5` / `v0.4.0-alpha`）— `orbit-tui` 优先、终端插件、跨终端唤醒与低侵入上下文

- **`orbit-tui` 插件化与跨终端唤醒协议：**
  - 将 `WatchTarget` 接入 `orbit-tui` 实现一键席位焦点跳转；新增 `--embed` / `--compact` / `--borderless` 窄侧栏模式（`<50` 列）与实时主题同步。
  - 发布面向 **Herdr**（`herdr-plugin.toml`）、**Rex**（`orbit.lua` + 基于 `rex do --all` 的事件驱动 `orbitd` 监听）、**tmux**（TPM）与 **Zellij**（`.kdl` + WASM 桥接）的官方插件。
  - 共享 5 层终端就绪保护框架（`terminal_common.rs`）与 `orbit-protocol` 的 OSC 7501/`WatchTarget` 解耦*（已通过 [RFC 0006](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0006-crate-layout-refactor.md) / [#37](https://github.com/orbit-harness/orbit/issues/37) 落地）*，为新增 **`wezterm_pane`**、**`kitty_window`** 唤醒传输（以及 **`zellij_pane`** 实证验证与 macOS **`iterm2_session`** 评估）铺平道路。
- **低侵入提示词优化与 Token 上限：**
  - 为常驻**技能目录描述**设定硬性预算，收紧 **Hot `state.md` 投影**上限（`events.jsonl` 仍 100% 无损），并补充自动化 **Prompt-Cache 前缀稳定性**回归测试。
- **数据驱动的主流 Agent 支持与跨 Harness 认证：**
  - 将 `orbit/adapters/harnesses.json` 升级为唯一可执行单一真相源（运行时目录辅助函数与 `cold_resume_cmd` 已通过 [RFC 0006](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0006-crate-layout-refactor.md) 落地；后续继续接入 `router_fallback` 与 Tier-1 升级）。
  - 将 **Gemini CLI（`gemini`）** 与 **OpenCode（`opencode`）** 提升至 Tier-1 一等支持，扩展 Tier-2 认证矩阵（`cursor`、`copilot`、`goose`、`cline`、`qwen-code`、`kimi-code`），并新增 CI 一致性套件与 `orbit harness-smoke`。

### Wave 2（`P1` · `v0.4.0`）— 多角色驾驶舱、`termd` 实时观察与 Worktree 编排

- **可扩展角色（`Tracker`）、多席位与项目级 `Reviewer` 规则：**
  - 突破固定 4 角色 / 单席位上限，升级为数据驱动的角色注册表与 `<role>:<slot>` 多席位绑定（如 `executor:ui`、`executor:backend`、`reviewer:security`）及动态每席位 `orbitd` 通道。
  - 引入内置只读代码权限的 **`Tracker`** 角色，持续跟踪 Issue / PR / CI 状态、依赖 DAG 与陈旧锁，与 Planner / Executor / Reviewer 协同工作。
  - 新增可选且受信任闸门保护的项目级 **`.orbit/reviewer.md`** 审查规则/工作流文件（仅 `reviewer` 席位与 `/pre-pr-review` 按需加载，对其他角色零 Token 侵入），并补齐 Reviewer 端到端测试套件。
  - 在 `/create-task`、并行 `slices[]` 与 `orbit-tui` 中提供一等 linked **Git Worktree** 隔离与生命周期体验。
- **`termd` 运行时与 `orbit-tui` 原生实时观察（[RFC 0004](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0004-native-transport-protocol.md) / [#20](https://github.com/orbit-harness/orbit/issues/20)）：**
  - 交付最小可用 `termd` + `orbit-pty-holder` + 真实 `NativeTermdTransport`（含断线丢 ACK 防重放门禁）、按 UID 校验的 `orbitd.sock` 以及 `orbit/PROTOCOL.md` v2，并**率先接入 `orbit-tui` `Live`（`Observer`）**。
- **多 Harness `Orbit-Bench`：**
  - 跨 Harness 采集真实 Provider Token（`input`、`cache_read`、`cache_write`、`output`）与成本指标，并在 `orbit-tui` 展示轻量任务/角色统计。

### Wave 3（`P2` · `v0.5.0`）— `Orbit-ADE` 桌面工作台（[RFC 0003](https://github.com/orbit-harness/orbit/blob/main/docs/rfcs/0003-orbit-app-gpui-document-review.md) / [#19](https://github.com/orbit-harness/orbit/issues/19)）

在独立隔离的 `ui/orbit-app` Cargo 工作区中构建（默认 CLI / TUI 构建保持零 GPUI / Zig 依赖），严格复用 Wave 1–2 验证过的核心能力：

1. **Slice 0：** 只读 GPUI 文档与本地图表审阅 PoC（Markdown + PNG/JPEG/静态 SVG 缩放、CJK 选区、严格本地路径安全边界）。
2. **Slice 1：** 复用 `orbit-actions` 写操作一致性、决策卡、`[PERM]` 审批与 Diff/文档摘录引用。
3. **Slice 2：** 嵌入 `termd` + `libghostty-vt 1.x` 实时交互式 Agent 分屏（`ClientRole::Interactive`）、Worker Peek 与 OSC 7501 状态环。
4. **Slice 3：** 多仓库、Worktree 与远端 SSH ADE 统一编排。

### Wave 4（`P3` · `v0.6.0+`）— `orbit-mobile` 移动伴侣

- 默认采用零云端依赖的 **Tailscale / WireGuard / SSH** 直连隧道；可选端到端加密（E2EE）推送中继（APNs / FCM / ntfy / Bark）及时送达 `NEEDS YOU` 与 `[PERM]` 提醒。
- 采用最小权限作用域令牌（默认仅开放 `Observer` 观察与决策卡/交接 RPC，未经宿主机显式授权不开放任意 Shell 输入）。

---

## Issue 追踪规范与参与贡献

所有路线图工作项统一挂载在总览 Issue [#17](https://github.com/orbit-harness/orbit/issues/17) 之下：

- **路线图总览：** `[Roadmap] [W0 · Umbrella]`（[#17](https://github.com/orbit-harness/orbit/issues/17)）
- **子方向提案：** `[RFC] [W1..W4 · <Domain>]`：
  - **Wave 1（`P0`）：** `TUI`（[#25](https://github.com/orbit-harness/orbit/issues/25)）· `Prompt`（[#26](https://github.com/orbit-harness/orbit/issues/26)）· `Agents`（[#27](https://github.com/orbit-harness/orbit/issues/27)）
  - **Wave 2（`P1`）：** `Transport`（[#20](https://github.com/orbit-harness/orbit/issues/20)）· `Roles`（[#28](https://github.com/orbit-harness/orbit/issues/28)）
  - **Wave 3（`P2`）：** `ADE`（[#19](https://github.com/orbit-harness/orbit/issues/19)）
  - **Wave 4（`P3`）：** `Mobile`（[#29](https://github.com/orbit-harness/orbit/issues/29)）

了解当前 `v0.3.6` 能力请参阅 [支持的 Harness](reference/harnesses.md)、[终端驾驶舱（`orbit tui`）](guides/tui.md) 与 [信任与安全](reference/security.md)。
