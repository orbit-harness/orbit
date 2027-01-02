//! Human-readable text reports and bare-orbit overview.

use std::fs;
use std::io::{self, IsTerminal};
use std::path::Path;

use orbit_core::install::{OrbitGlobalPaths, resolve_ui_language};
use orbit_core::v4::read_global_status;

use crate::output::*;
use crate::setup::install::*;
use crate::setup::update::*;

pub(crate) fn path_env_contains_dir(dir: &Path) -> bool {
    let Some(raw) = std::env::var_os("PATH") else {
        return false;
    };
    let target = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    std::env::split_paths(&raw).any(|entry| {
        entry == dir
            || fs::canonicalize(&entry)
                .map(|p| p == target)
                .unwrap_or(false)
    })
}

pub(crate) fn print_bare_orbit_overview(explicit_root: Option<&Path>) {
    let orbit_root = find_initialized_orbit_root(explicit_root);
    let is_zh = resolve_ui_language(orbit_root.as_deref()) == "zh";
    let version = env!("CARGO_PKG_VERSION");
    let global_paths = OrbitGlobalPaths::resolve(None);
    let global_installed = global_paths.settings_file.is_file();

    if let Some(root) = orbit_root {
        let active_tasks = read_global_status(&root, false, false)
            .map(|s| s.tasks.len())
            .unwrap_or(0);
        #[cfg(feature = "daemon")]
        let daemon_live = orbitd::daemon_status(&root)
            .map(|s| s.running)
            .unwrap_or(false);
        #[cfg(not(feature = "daemon"))]
        let daemon_live = false;

        if is_zh {
            println!("Orbit v{version} — 本地优先多 Agent 共享任务板");
            println!("  当前仓库：{}", root.display());
            println!(
                "  活跃任务：{active_tasks} · 守护进程 orbitd：{}",
                if daemon_live {
                    "运行中"
                } else {
                    "未启动"
                }
            );
            println!();
            println!("常用命令：");
            println!(
                "  orbit tui                     打开 4 标签终端驾驶舱（看板 / 智能体 / 文件 / 差异）"
            );
            println!("  orbit status --format text    查看当前任务状态与资源锁");
            println!("  orbit doctor --format text    只读健康体检");
            println!("  orbit acp doctor --format text  探测已配置的 ACP v1 适配器（零 Token）");
            println!("  orbit --help                  查看全部子命令");
            println!();
            println!(
                "配置文件：{}（全局）· {}/.orbit/settings.json（仓库覆盖）",
                global_paths.settings_file.display(),
                root.display()
            );
        } else {
            println!("Orbit v{version} — local-first multi-agent shared task board");
            println!("  Workspace: {}", root.display());
            println!(
                "  Active tasks: {active_tasks} · daemon (orbitd): {}",
                if daemon_live { "running" } else { "stopped" }
            );
            println!();
            println!("Quick commands:");
            println!(
                "  orbit tui                       Open the 4-tab terminal cockpit (Board / Agents / Files / Diff)"
            );
            println!("  orbit status --format text      View active tasks and resource claims");
            println!("  orbit doctor --format text      Run read-only workspace health check");
            println!(
                "  orbit acp doctor --format text  Probe configured ACP v1 adapters (zero LLM spend)"
            );
            println!("  orbit --help                    Show all commands");
            println!();
            println!(
                "Config: {} (global) · {}/.orbit/settings.json (repo override)",
                global_paths.settings_file.display(),
                root.display()
            );
        }
    } else if is_zh {
        println!("Orbit v{version} — 本地优先多 Agent 共享任务板");
        println!("  当前目录未检测到 Orbit 仓库（缺少 ORBIT.md 或 .orbit/）。");
        if global_installed {
            println!(
                "  全局配置：{}（已就绪）",
                global_paths.settings_file.display()
            );
        } else {
            println!("  提示：尚未完成全局安装，请先运行 `orbit install --global`。");
        }
        println!();
        println!("快速开始：");
        println!("  orbit install --global          交互式引导安装（语言、技能、Harness、TUI）");
        println!("  orbit init                      在当前代码仓库 1 秒初始化 Orbit");
        println!(
            "  orbit tui                       打开 4 标签终端驾驶舱（与 agy/pi/codex/claude 配合使用，而非替代它们）"
        );
        println!("  orbit acp doctor --format text  探测本地 ACP v1 Agent 适配器");
        println!("  orbit --help                    查看全部子命令");
        println!();
        println!("文档：https://orbit-harness.github.io/orbit/");
    } else {
        println!("Orbit v{version} — local-first multi-agent shared task board");
        println!(
            "  No Orbit workspace found in the current directory (missing ORBIT.md / .orbit/)."
        );
        if global_installed {
            println!(
                "  Global config: {} (ready)",
                global_paths.settings_file.display()
            );
        } else {
            println!("  Tip: global setup not found yet — run `orbit install --global` first.");
        }
        println!();
        println!("Get started:");
        println!(
            "  orbit install --global          Guided setup (language, skills, harnesses, TUI)"
        );
        println!(
            "  orbit init                      Initialize Orbit in the current repository (~1s)"
        );
        println!(
            "  orbit tui                       Open the 4-tab cockpit (works alongside agy/pi/codex/claude — does not replace them)"
        );
        println!(
            "  orbit acp doctor --format text  Probe configured ACP v1 adapters (zero LLM spend)"
        );
        println!("  orbit --help                    Show all commands");
        println!();
        println!("Docs: https://orbit-harness.github.io/orbit/");
    }
}

pub(crate) fn print_install_text_report(report: &InstallGlobalReport) {
    let is_zh = report.language.as_deref() == Some("zh");
    let bin_parent = Path::new(&report.binary_path).parent();
    let in_path = bin_parent.map(path_env_contains_dir).unwrap_or(true);
    let settings_path = Path::new(&report.config_dir).join("settings.json");
    let use_color = io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").ok().as_deref() != Some("dumb");
    let (badge_ok, bold_green, bold_cyan, bold_yellow, reset) = if use_color {
        (
            "\x1b[1;30;42m",
            "\x1b[1;32m",
            "\x1b[1;36m",
            "\x1b[1;33m",
            "\x1b[0m",
        )
    } else {
        ("", "", "", "", "")
    };

    if is_zh {
        if report.dry_run {
            println!(
                "{bold_cyan}ℹ Orbit 全局安装预演（v{}）{reset}",
                env!("CARGO_PKG_VERSION")
            );
        } else {
            println!();
            if use_color {
                println!(
                    "{badge_ok} 安装成功 {reset} {bold_green}✓ Orbit 全局安装完成（v{}）！{reset}",
                    env!("CARGO_PKG_VERSION")
                );
            } else {
                println!(
                    "安装成功：✓ Orbit 全局安装完成（v{}）",
                    env!("CARGO_PKG_VERSION")
                );
            }
        }
        println!("  二进制：  {}", report.binary_path);
        println!("  配置文件：{}", settings_path.display());
        println!("  目标工具：{}", report.harnesses.join(", "));
        println!("  已装技能：{}", report.skills.join(", "));
        if let Some(tr) = &report.default_transport {
            println!("  默认传输：{tr}");
        }
        println!(
            "  唤醒模式：{}（默认）",
            report.default_execution_mode.display_str()
        );
        println!(
            "  已启模块：tui_popup={} · global_router={}",
            report.enable_tui_popup, report.enable_global_router
        );
        if let Some(snippet) = &report.tmux_popup_snippet {
            println!("  tmux 配置：{snippet}");
        }
        if report.enable_agent_hooks == Some(false) {
            println!("  Hook 适配器：已禁用（enable_agent_hooks=false）");
        } else if !report.installed_hooks.is_empty() {
            println!(
                "  Hook 适配器：{}（非破坏性，可用 --no-hooks 关闭）",
                report.installed_hooks.join(", ")
            );
        }
        for w in &report.hook_warnings {
            println!("  {bold_yellow}Hook 提示：{reset}{w}");
        }
        if !in_path && let Some(dir) = bin_parent {
            println!();
            println!(
                "{bold_yellow}提示：{reset}{} 暂不在 PATH 中，可执行：",
                dir.display()
            );
            println!("  export PATH=\"{}:$PATH\"", dir.display());
        }
        println!();
        println!("{bold_cyan}重要说明（协同方式）：{reset}");
        println!(
            "  orbit tui 是与你的编码 Agent CLI（如 agy / pi / codex / claude）配合使用的任务驾驶舱，而不是替代它们。"
        );
        println!(
            "  请继续在你常用的 Agent CLI 中对话与写代码，同时在旁边终端打开 orbit tui 实时查看任务进度、Live 流、文件与 Diff。"
        );
        println!();
        println!("{bold_cyan}快速上手指南：{reset}");
        println!(
            "  1. 进入任意目录并启动驾驶舱：   cd <your-repo> && orbit tui（未初始化会自动弹窗，并自动检测 orbitd）"
        );
        println!(
            "  2. 在 Agent CLI 重载技能并开新会话（Antigravity: /skills reload · Pi: /reload），用 /create-task 或 /bind-task 开始"
        );
        println!(
            "  3. 或纯命令行交互式操作：       orbit init-task · orbit bind（空看板内也可按 n 直接建任务）"
        );
        println!();
        println!("文档与配置说明：https://orbit-harness.github.io/orbit/zh/");
    } else {
        if report.dry_run {
            println!(
                "{bold_cyan}i Orbit global install preview (v{}){reset}",
                env!("CARGO_PKG_VERSION")
            );
        } else {
            println!();
            if use_color {
                println!(
                    "{badge_ok} SUCCESS {reset} {bold_green}✓ Orbit global install complete (v{})!{reset}",
                    env!("CARGO_PKG_VERSION")
                );
            } else {
                println!(
                    "SUCCESS: ✓ Orbit global install complete (v{})",
                    env!("CARGO_PKG_VERSION")
                );
            }
        }
        println!("  Binary:    {}", report.binary_path);
        println!("  Config:    {}", settings_path.display());
        println!("  Harnesses: {}", report.harnesses.join(", "));
        if let Some(tr) = &report.default_transport {
            println!("  Transport: {tr}");
        }
        println!(
            "  Wake mode: {} (default)",
            report.default_execution_mode.display_str()
        );
        println!("  Skills:    {}", report.skills.join(", "));
        println!(
            "  Modules:   tui_popup={} · global_router={}",
            report.enable_tui_popup, report.enable_global_router
        );
        if let Some(snippet) = &report.tmux_popup_snippet {
            println!("  tmux snippet: {snippet}");
        }
        if report.enable_agent_hooks == Some(false) {
            println!("  Hooks:     disabled (enable_agent_hooks=false)");
        } else if !report.installed_hooks.is_empty() {
            println!(
                "  Hooks:     {} (non-destructive; opt out with --no-hooks)",
                report.installed_hooks.join(", ")
            );
        }
        for w in &report.hook_warnings {
            println!("  {bold_yellow}Hook note:{reset} {w}");
        }
        if !in_path && let Some(dir) = bin_parent {
            println!();
            println!(
                "{bold_yellow}Note:{reset} {} is not on your PATH yet. Add it with:",
                dir.display()
            );
            println!("  export PATH=\"{}:$PATH\"", dir.display());
        }
        println!();
        println!("{bold_cyan}How Orbit works with your Agent CLI:{reset}");
        println!(
            "  orbit tui works ALONGSIDE your coding agent CLI (Antigravity / Pi / Codex / Claude Code) — it does NOT replace them."
        );
        println!(
            "  Keep chatting and coding in your agent CLI as usual, and run orbit tui in a side pane to monitor tasks, live ACP streams, files, and diffs."
        );
        println!();
        println!("{bold_cyan}Quick start:{reset}");
        println!(
            "  1. Enter any repo or folder:    cd <your-repo> && orbit tui (auto-inits workspace & checks orbitd)"
        );
        println!(
            "  2. Reload skills & open a fresh agent CLI chat (Antigravity: /skills reload · Pi: /reload), then run /create-task or /bind-task"
        );
        println!(
            "  3. Or use interactive CLI:      orbit init-task · orbit bind (or press `n` on an empty board in orbit tui)"
        );
        println!();
        println!("Docs & config reference: https://orbit-harness.github.io/orbit/");
    }
}

pub(crate) fn print_init_text_report(report: &InitRepoReport, is_zh: bool) {
    let global_settings = OrbitGlobalPaths::resolve(None).settings_file;
    if is_zh {
        println!(
            "✓ Orbit 仓库初始化{}",
            if report.dry_run { "预演" } else { "完成" }
        );
        println!("  仓库根目录：{}", report.canonical_root);
        println!(
            "  环境信息：  git={} · worktree={} · vendor={}",
            report.is_git_repo, report.is_linked_worktree, report.vendored
        );
        println!("  目标工具：  {}", report.harnesses.join(", "));
        if !report.created_or_updated.is_empty() {
            println!("  已写入文件：{}", report.created_or_updated.join(", "));
        }
        println!();
        println!("下一步：");
        println!("  1. 打开终端驾驶舱（自动检测 orbitd）：orbit tui（空看板按 n 建第一个任务）");
        println!("  2. 新开 Agent 会话创建或绑定任务：   /create-task 或 /bind-task");
        println!("  3. 或纯命令行交互式建任务/绑席位：   orbit init-task · orbit bind");
        println!(
            "  配置位置：{}（全局）· {}/.orbit/settings.json（仓库级覆盖）",
            global_settings.display(),
            report.canonical_root
        );
    } else {
        println!(
            "✓ Orbit workspace {} ({})",
            if report.dry_run {
                "init preview"
            } else {
                "initialized"
            },
            report.canonical_root
        );
        println!(
            "  Environment: git={} · worktree={} · vendor={}",
            report.is_git_repo, report.is_linked_worktree, report.vendored
        );
        println!("  Harnesses:   {}", report.harnesses.join(", "));
        if !report.created_or_updated.is_empty() {
            println!("  Files:       {}", report.created_or_updated.join(", "));
        }
        println!();
        println!("Next steps:");
        println!(
            "  1. Open the 4-tab TUI cockpit:  orbit tui (checks orbitd automatically; press `n` to create a task)"
        );
        println!("  2. Start a fresh agent chat:    /create-task or /bind-task");
        println!("  3. Or use interactive CLI:      orbit init-task · orbit bind");
        println!(
            "  Config files: {} (global) · {}/.orbit/settings.json (repo override)",
            global_settings.display(),
            report.canonical_root
        );
    }
}

pub(crate) fn print_update_text_report(report: &UpdateGlobalReport, is_zh: bool) {
    let sha_short = &report.verified_sha256[..report.verified_sha256.len().min(12)];
    println!(
        "Orbit update ({}): {} -> {} sha256={}",
        if report.applied { "applied" } else { "dry-run" },
        report.previous_version,
        report.target_version,
        sha_short
    );
    for root in &report.restarted_daemons {
        if is_zh {
            println!("  已重启 orbitd：{root}");
        } else {
            println!("  Restarted orbitd for {root}");
        }
    }
    for hint in &report.hook_reload_hints {
        let text = if is_zh {
            match hint.split_once(':').map(|(name, _)| name) {
                Some("Pi") => "Pi：运行 /reload 或重启 Pi 以加载 orbit-seat-status.ts",
                Some("Antigravity") => {
                    "Antigravity：重启会话或运行 /skills reload 以加载 hooks.json"
                }
                Some("Codex CLI") => "Codex CLI：重启会话。如需确认信任，请运行 /hooks",
                Some("Claude Code") => {
                    "Claude Code：重启会话以加载 ~/.claude/settings.json 中的钩子"
                }
                Some("OpenCode") => "OpenCode：重启会话以加载 orbit-seat-status.js",
                _ => hint.as_str(),
            }
        } else {
            hint.as_str()
        };
        println!("  {text}");
    }
    if is_zh {
        println!("  二进制：  {}", report.binary_path);
        println!("  已刷新技能：{}", report.refreshed_skills.join(", "));
        if !report.changelog_delta.is_empty() {
            println!("\n变更摘要：\n{}", report.changelog_delta);
        }
    } else {
        println!("  Binary: {}", report.binary_path);
        println!("  Skills: {}", report.refreshed_skills.join(", "));
        if !report.changelog_delta.is_empty() {
            println!("\nNew changes:\n{}", report.changelog_delta);
        }
    }
}

pub(crate) fn print_uninstall_global_text_report(report: &UninstallGlobalReport, is_zh: bool) {
    if is_zh {
        println!(
            "{} Orbit 全局卸载{}",
            if report.dry_run { "ℹ" } else { "✓" },
            if report.dry_run {
                "预演（未修改文件）"
            } else {
                "完成"
            }
        );
        if !report.removed_paths.is_empty() {
            println!("  已移除（{} 项）：", report.removed_paths.len());
            for p in &report.removed_paths {
                println!("    - {p}");
            }
        }
        if !report.updated_paths.is_empty() {
            println!("  已清理 Orbit 标记块（保留你自己的内容）：");
            for p in &report.updated_paths {
                println!("    ~ {p}");
            }
        }
        if !report.preserved_paths.is_empty() {
            println!("  已保留配置（如需彻底删除请加 --purge）：");
            for p in &report.preserved_paths {
                println!("    = {p}");
            }
        }
        for w in &report.hook_warnings {
            println!("  Hook 提示：{w}");
        }
        println!("  注：各项目仓库内的 .orbit/ 任务记录未被修改。");
    } else {
        println!(
            "{} Orbit global uninstall {}",
            if report.dry_run { "i" } else { "✓" },
            if report.dry_run {
                "preview (no files modified)"
            } else {
                "complete"
            }
        );
        if !report.removed_paths.is_empty() {
            println!("  Removed ({}):", report.removed_paths.len());
            for p in &report.removed_paths {
                println!("    - {p}");
            }
        }
        if !report.updated_paths.is_empty() {
            println!("  Cleaned Orbit markers (your own rules preserved):");
            for p in &report.updated_paths {
                println!("    ~ {p}");
            }
        }
        if !report.preserved_paths.is_empty() {
            println!("  Preserved config (pass --purge to delete):");
            for p in &report.preserved_paths {
                println!("    = {p}");
            }
        }
        for w in &report.hook_warnings {
            println!("  Hook note: {w}");
        }
        println!("  Note: project-local .orbit/ task boards were not touched.");
    }
}

pub(crate) fn print_uninstall_repo_text_report(report: &UninstallRepoReport, is_zh: bool) {
    if is_zh {
        println!(
            "{} Orbit 仓库卸载{}（{}）",
            if report.dry_run { "ℹ" } else { "✓" },
            if report.dry_run { "预演" } else { "完成" },
            report.canonical_root
        );
        for p in &report.removed_paths {
            println!("  - 移除：{p}");
        }
        for p in &report.updated_paths {
            println!("  ~ 清理标记：{p}");
        }
        if !report.preserved_paths.is_empty() {
            println!("  = 已保留任务历史（如需一并删除请加 --purge-tasks）：");
            for p in &report.preserved_paths {
                println!("    {p}");
            }
        }
    } else {
        println!(
            "{} Orbit repo uninstall {} ({})",
            if report.dry_run { "i" } else { "✓" },
            if report.dry_run {
                "preview"
            } else {
                "complete"
            },
            report.canonical_root
        );
        for p in &report.removed_paths {
            println!("  - removed: {p}");
        }
        for p in &report.updated_paths {
            println!("  ~ cleaned markers: {p}");
        }
        if !report.preserved_paths.is_empty() {
            println!("  = preserved task history (pass --purge-tasks to delete):");
            for p in &report.preserved_paths {
                println!("    {p}");
            }
        }
    }
}
