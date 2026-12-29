//! `orbit tui` command handler.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use orbit_core::install::resolve_ui_language;
use orbit_core::{OrbitError, resolve_root};

use crate::cli::*;
use crate::setup::install::*;
use crate::setup::reports::*;

/// Resolve an Orbit workspace root for `orbit tui`, offering to run `orbit init`
/// when invoked interactively (`!readonly`, TTY stdin/stdout) in an uninitialized directory
/// (either a plain non-Git folder or a Git repo without `ORBIT.md` / `.orbit/`).
pub(crate) fn resolve_or_offer_init_for_tui(
    cli_root: Option<&Path>,
    readonly: bool,
) -> Result<Option<PathBuf>, OrbitError> {
    let is_initialized = |dir: &Path| dir.join("ORBIT.md").exists() || dir.join(".orbit").is_dir();
    let interactive = !readonly && io::stdin().is_terminal() && io::stdout().is_terminal();

    let candidate = match resolve_root(cli_root, None) {
        Ok(root) if is_initialized(&root) => return Ok(Some(root)),
        Ok(uninit_git_root) => {
            if !interactive {
                return Ok(Some(uninit_git_root));
            }
            uninit_git_root
        }
        Err(err) => {
            if !interactive {
                return Err(err);
            }
            match cli_root {
                Some(p) => p.to_path_buf(),
                None => std::env::current_dir()?,
            }
        }
    };

    let is_zh = resolve_ui_language(None) == "zh";
    if is_zh {
        eprintln!("当前目录尚未初始化 Orbit 工作区：{}", candidate.display());
        eprint!("是否立即运行 `orbit init` 并打开 TUI？[Y/n] ");
    } else {
        eprintln!("No Orbit workspace found in {}.", candidate.display());
        eprint!("Initialize Orbit here (`orbit init`) and open TUI? [Y/n] ");
    }
    let _ = io::stderr().flush();
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    let trimmed = answer.trim().to_ascii_lowercase();
    if trimmed.is_empty() || matches!(trimmed.as_str(), "y" | "yes") {
        let report = init_repo(InitRepoRequest {
            target_dir: candidate,
            harnesses: Vec::new(),
            profile: "core".to_string(),
            vendor: false,
            force: false,
            dry_run: false,
            orbit_version: env!("CARGO_PKG_VERSION").to_string(),
        })?;
        print_init_text_report(&report, is_zh);
        Ok(Some(PathBuf::from(report.canonical_root)))
    } else {
        if is_zh {
            eprintln!("已取消。准备好后可运行 `orbit init`。");
        } else {
            eprintln!("Cancelled. Run `orbit init` when ready.");
        }
        Ok(None)
    }
}

#[cfg(feature = "tui")]
pub(crate) fn handle_tui_command(
    root: PathBuf,
    task: Option<String>,
    readonly: bool,
    popup: bool,
    inline: bool,
    ascii: bool,
    theme: Option<String>,
) -> Result<(), OrbitError> {
    orbit_tui::run(orbit_tui::TuiOptions {
        root,
        task,
        readonly,
        popup,
        inline,
        ascii,
        theme,
    })
}

#[cfg(not(feature = "tui"))]
fn handle_tui_command(
    _root: PathBuf,
    _task: Option<String>,
    _readonly: bool,
    _popup: bool,
    _inline: bool,
    _ascii: bool,
    _theme: Option<String>,
) -> Result<(), OrbitError> {
    Err(OrbitError::invalid(
        "orbit-cli was compiled without the `tui` feature; rebuild with `--features tui`",
    ))
}

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    match command {
        Commands::Tui {
            task,
            readonly,
            popup,
            inline,
            ascii,
            theme,
        } => {
            let Some(root) = resolve_or_offer_init_for_tui(cli.root.as_deref(), readonly)? else {
                return Ok(0);
            };
            handle_tui_command(root, task, readonly, popup, inline, ascii, theme)?;
            Ok(0)
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
