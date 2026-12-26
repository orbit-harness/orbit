# 第一个任务

本页带你从零安装到用编程 Agent 跑完**第一个真实任务**——单任务、单会话，完全不需要守护进程或 `always-on` 配置。

---

## 60 秒看懂 8 个核心词

先花一分钟读完这 8 句话，后面全程无需跳转其他页面：

- **`task`** — `.orbit/tasks/<id>/` 目录，是 Orbit 的基本工作单元，可由单个 Agent（`solo`）或多个 Agent（`cowork`）共同负责。
- **`role`** — 某个会话在任务中承担的角色：`planner`、`executor`（单人单会话时用 `solo`）。
- **`handoff`** — 把当前状态和明确的下一步（`Next`）原子写入该任务的共享任务板（`state.md`）。
- **`seat`** — 绑定到某个任务角色上的具体人类可控 Agent 会话。
- **`trust`** — 针对仓库的显式授权（`trust.json`），仅用于允许自动唤醒和钩子；它是授权开关，**不是** OS 内核沙箱。
- **`always-on`** — 后台自动唤醒模式（`orbitd` + `tmux_pane` / ACP），**新建任务默认开启**（未执行 `orbit trust add` 授权前仍默认拒绝自动唤醒，可用 `--execution manual` 切回手动模式）。
- **`harness`** — 你使用的编程 Agent 宿主工具（如 Pi、Antigravity、Codex CLI、Claude Code）。
- **`claim`** — GPU、端口等共享资源的原子互斥锁（第一个任务完全用不到）。

---

## 核心心智模型：一个 `task` = 一个工作单元

使用 Orbit 时，你不需要把整个仓库的历史塞进每次对话，而是把每一件事收拢为一个 **`task`**（`.orbit/tasks/<id>/`）：

- **1 个任务 + 1 个 Agent（`solo`）：** 单会话直接包办目标、决策与测试，轻快上手。
- **1 个任务 + 多个 Agent（`cowork`）：** 同一个任务交由 Planner 和一个或多个 Executor 跨模型/跨工具协同，各方只读该任务的 `state.md`，互不污染上下文。

---

## 第 1 步 — 安装 Orbit 并重载你的 Harness

执行一条安装命令——自动下载并校验 `SHA256SUMS`、安装 `~/.local/bin/orbit`，并在交互终端自动启动中英文引导安装向导（传入 `--no-setup` 可仅装二进制，之后随时可运行 `orbit install --global` 重新配置）：

```bash
curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh -s -- --version v0.3.3
```

*你应该看到：* `✓ Orbit 全局安装完成（v0.3.3）`，并列出已安装的 Harness 和技能。

按你使用的 Harness 重载技能，使 `/create-task` 与 `/bind-task` 生效：

=== "Pi"

    执行 `/reload`（如提示工作区技能信任再执行 `/trust`），然后新开一个会话。

=== "Antigravity"

    执行 `/skills reload`（或在界面刷新 **Customizations**），然后新开一个会话。

=== "Codex CLI"

    **新开一个 Codex 会话**（可用 `/skills` 确认技能已加载）。

=== "Claude Code"

    **新开一个 Claude Code 会话**（可用 `/doctor prompt-audit` 确认）。

---

## 第 2 步 — 初始化工作区（`orbit init`）

进入任意 Git 仓库**或**普通空目录，执行 `orbit init`：

```bash
cd /path/to/your-project
orbit init
```

*命令说明：* 在当前目录生成项目索引 `ORBIT.md` 与本地状态目录 `.orbit/`（在 Git 仓库中会自动加入本地忽略规则，不会污染 `git status`）。

*你应该看到：* `✓ Orbit 仓库初始化完成`。

!!! note "`orbit init` 不强制要求 Git"
    你完全可以在没有 `git init` 的普通目录（例如 `~/orbit-test`）里体验 Orbit。但**必须先运行一次 `orbit init`**，再运行 `orbit init-task`；否则 Orbit 无法定位工作区，会提示 `not inside an Orbit workspace or Git worktree; run 'orbit init' in this directory first`。

---

## 第 3 步 — 用 CLI 创建第一个任务

直接用 `orbit init-task` 创建任务（完全不依赖 Agent 是否已经重载技能）：

```bash
orbit init-task --task hello --goal "完成一处小改动并验证" --by planner --mode solo
```

*参数说明：*

- `--task hello` — 任务 ID（小写下划线，对应目录 `.orbit/tasks/hello/`）。
- `--goal "..."` — 一句话目标，会直接显示在看板上。
- `--by planner` — 创建者身份标识。
- `--mode solo` — 单会话模式（后续随时可升级为 `cowork`）。

*你应该看到：* 确认 `.orbit/tasks/hello/state.md` 与 `README.md` 已生成，状态为 `ready`。

---

## 第 4 步 — 在 Agent 中绑定到 `hello`

在新开的编程 Agent 会话里输入：

```text
/bind-task hello solo
```

*（Codex CLI 输入 `$bind-task hello solo`，Pi 输入 `/skill:bind-task hello solo`；也可以直接输入 `/bind-task` 不带参数交互式选择！）*

*这条命令的作用：* 让 Agent **只加载** `ORBIT.md` 和 `.orbit/tasks/hello/state.md`，不扫描其他无关任务或日志。

接着直接让 Agent 完成你的小改动并运行验证；完成后 Agent 会把交接记录写入 `.orbit/tasks/hello/state.md`。

---

## 第 5 步 — 查看状态与终端看板

在任意终端里快速查看任务状态：

```bash
orbit status --format text
```

*你应该看到：* 任务 `hello` 及其当前的 `State`、`Mode` 和 `Next` 动作。

或者启动原生终端驾驶舱：

```bash
orbit tui
```

*你应该看到：* 左侧任务栏列出 `hello`，右侧实时展示 **State**、**Role** 与 **Next**。按 `q` 随时退出。

---

## 下一步

- 想了解所有安装选项、`orbit update` 升级、`orbit uninstall` 卸载或独立 Python `coord.py`？请看 [安装、升级与卸载](install.md)。
- 准备用高推理 **Planner** + 低成本 **Executor** 两个会话协同完成同一任务？请看 [多 Agent 协同（Cowork）](cowork.md)。
