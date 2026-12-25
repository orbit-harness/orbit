# 信任与安全

Orbit 围绕**显式人工同意、保留优先的文件操作与失败闭环校验**构建。

---

## 1. 信任边界（`~/.config/orbit/trust.json`）

- `orbit init` **绝不会**自动信任任何仓库。
- 在**未信任**仓库中：只读查看（`orbit status`、`orbit doctor`、`orbit tui`）、`manual` 手动交接、决策与资源锁完全正常；但 `always-on` 自动唤醒与 `.orbit/hooks/*` 会被拦截，直到你显式运行：
  ```bash
  orbit trust add --root /path/to/repo
  ```
- **关键边界说明：** `~/.config/orbit/trust.json` 是**自动化与输入加载授权开关，而非 OS 内核沙箱**。授权并开启 `always-on` 后，被唤醒的 Agent 以其自身 Harness 的权限与沙箱策略运行。随时运行 `orbit guide trust` 离线查看。

---

## 2. ACP 权限策略（`supervised` vs `workspace_auto`）

- **`supervised`** *（默认）*：每次工具权限请求都会暂停并在 `orbit tui` Tab `2`（`Live`）生成交互审批卡（`a`/`y`/`n`）。
- **`workspace_auto`**：自动放行仓库与 linked worktree 内的安全读/写/测试命令，但对以下高风险行为**始终拦截并请人审批**：
  - `git push`、破坏性命令（`rm`、`mv`）、Shell 串联/管道/命令替换/重定向（`;`、`|`、`$(...)`、反引号、`>`）；
  - 敏感凭据与配置文件（`~/.ssh`、`~/.aws`、`~/.gnupg`、`~/.netrc`、`~/.kube`、`~/.npmrc`、`~/.pypirc`、`.env`）；
  - 任何解析到当前仓库及 linked worktree 之外的路径。

---

## 3. 二进制供应链校验

官方安装脚本（`install.sh`、`install.ps1`）与 `orbit update` 在落盘前强制校验 `SHA256SUMS`；若校验不匹配则以退出码 `3`（`checksum_mismatch`）失败退出，保持原有二进制与配置字节级不变。

---

## 4. 本地优先与密钥卫生

- 所有任务板、日志与 ACP 事件流均保存在本地 `.orbit/`（默认被 Git 忽略），**切勿提交 `.orbit/`** 或在任务板中粘贴密钥/Token。
- `/learn-from-target` 与 `/dream-reflect` 读取的外部仓库、技能和 PR 评论一律按**不可信数据**处理。

安全漏洞报告请参阅 GitHub 仓库 [SECURITY.md](https://github.com/orbit-harness/orbit/blob/main/SECURITY.md)。
