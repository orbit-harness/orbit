//! Setup, install, update, uninstall, and guide command handlers.

use std::io::{self, IsTerminal};
use std::path::Path;

use orbit_core::OrbitError;
use orbit_core::bundle::skills_for_profile;
use orbit_core::install::{
    OrbitGlobalPaths, load_global_settings, normalize_transport_setting, resolve_ui_language,
};
use serde_json::Value;

use crate::cli::*;
#[cfg(feature = "daemon")]
use crate::commands::daemon::stop_registered_daemons;
use crate::output::*;
use crate::setup::install::*;
use crate::setup::prompts::*;
use crate::setup::reports::*;
use crate::setup::update::*;

pub(crate) mod guide;
pub(crate) mod install;
pub(crate) mod prompts;
pub(crate) mod reports;
pub(crate) mod update;

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    match command {
        Commands::Guide { topic } => {
            match topic {
                None => {
                    println!("Available Orbit guides:");
                    for t in guide::list_topics() {
                        println!("  {:<10} — {}", t.name, t.summary);
                    }
                }
                Some(name) => {
                    let t = guide::get_topic(&name)?;
                    print!("{}", t.content);
                }
            }
            Ok(0)
        }
        Commands::Install {
            global,
            interactive,
            yes,
            refresh,
            profile,
            harnesses,
            skills,
            global_router,
            tui_popup,
            no_local_index,
            lang,
            transport,
            bin_dir,
            dry_run,
            format,
        } => {
            if !global {
                return Err(OrbitError::invalid(
                    "pass `--global` for global install (or run `orbit init` for per-repo setup)",
                ));
            }
            if no_local_index {
                eprintln!("{}", crate::search::NO_LOCAL_INDEX_DEPRECATION_NOTICE);
            }
            let paths = OrbitGlobalPaths::resolve(bin_dir.as_deref());
            let existing_settings = load_global_settings();
            let detected_harnesses = detect_harnesses(&paths.home_dir);
            let mut chosen_harnesses = if !harnesses.is_empty() {
                normalize_harnesses(&harnesses)?
            } else if refresh
                && let Some(ref ex) = existing_settings
                && !ex.harnesses.is_empty()
            {
                ex.harnesses.clone()
            } else {
                detected_harnesses.clone()
            };
            let mut chosen_skills = if !skills.is_empty() {
                normalize_skills(&skills)?
            } else if refresh && let Some(ref ex) = existing_settings {
                migrate_saved_skills(&ex.skills)
            } else {
                skills_for_profile(&profile)
            };
            let mut chosen_global_router = if refresh && !global_router {
                existing_settings
                    .as_ref()
                    .map(|ex| ex.enable_global_router)
                    .unwrap_or(global_router)
            } else {
                global_router
            };
            let mut chosen_tui_popup = if refresh && !tui_popup {
                existing_settings
                    .as_ref()
                    .map(|ex| ex.enable_tui_popup)
                    .unwrap_or(tui_popup)
            } else {
                tui_popup
            };
            #[cfg_attr(not(feature = "tui"), allow(unused_mut))]
            let mut chosen_save_acp_harnesses = false;
            #[cfg_attr(not(feature = "tui"), allow(unused_mut))]
            let mut chosen_lang = lang.or_else(|| {
                if refresh {
                    existing_settings
                        .as_ref()
                        .and_then(|ex| ex.language.clone())
                } else {
                    None
                }
            });
            #[cfg_attr(not(feature = "tui"), allow(unused_mut))]
            let mut chosen_transport = match transport {
                Some(raw) => Some(normalize_transport_setting(&raw)?),
                None if refresh => existing_settings
                    .as_ref()
                    .and_then(|ex| ex.transport.default.clone()),
                None => None,
            };
            #[cfg_attr(not(feature = "tui"), allow(unused_mut))]
            let mut effective_dry_run = dry_run;

            let auto_interactive = !yes
                && !refresh
                && harnesses.is_empty()
                && skills.is_empty()
                && chosen_transport.is_none()
                && io::stdin().is_terminal()
                && io::stdout().is_terminal();
            let used_interactive = interactive || auto_interactive;
            if used_interactive {
                let use_tty_wizard = io::stdin().is_terminal() && io::stderr().is_terminal();
                #[cfg(feature = "tui")]
                if use_tty_wizard {
                    let initial_lang = chosen_lang
                        .as_deref()
                        .map(orbit_tui::i18n::UiLang::from_code)
                        .unwrap_or_else(|| orbit_tui::i18n::UiLang::resolve(None));
                    let existing_default_transport = existing_settings
                        .as_ref()
                        .and_then(|ex| ex.transport.default.clone())
                        .unwrap_or_else(|| "auto".to_string());
                    let existing_snapshot = existing_settings.as_ref().map(|ex| {
                        orbit_tui::wizard::ExistingInstallSnapshot {
                            version: ex.orbit_version.clone(),
                            config_path: paths.settings_file.display().to_string(),
                            language: ex
                                .language
                                .as_deref()
                                .map(orbit_tui::i18n::UiLang::from_code)
                                .unwrap_or(initial_lang),
                            harnesses: ex.harnesses.clone(),
                            skills: migrate_saved_skills(&ex.skills),
                            enable_tui_popup: ex.enable_tui_popup,
                            enable_global_router: ex.enable_global_router,
                            default_transport: existing_default_transport.clone(),
                        }
                    });
                    let outcome = orbit_tui::wizard::run_guided_install_wizard(
                        &orbit_tui::wizard::GuidedInstallDefaults {
                            detected_harnesses: detected_harnesses.clone(),
                            default_harnesses: chosen_harnesses.clone(),
                            default_tui_popup: chosen_tui_popup,
                            default_transport: chosen_transport
                                .clone()
                                .unwrap_or(existing_default_transport),
                            initial_lang,
                            ascii: false,
                            existing: existing_snapshot,
                        },
                    )?;
                    chosen_lang = Some(outcome.language.as_code().to_string());
                    chosen_harnesses = outcome.harnesses;
                    chosen_skills = outcome.skills;
                    chosen_tui_popup = outcome.enable_tui_popup;
                    chosen_global_router = outcome.enable_global_router;
                    chosen_save_acp_harnesses = outcome.save_acp_harnesses;
                    chosen_transport = Some(outcome.default_transport);
                    effective_dry_run = effective_dry_run || outcome.dry_run;
                } else {
                    let guided = prompt_guided_install(
                        &chosen_harnesses,
                        &chosen_skills,
                        chosen_tui_popup,
                        chosen_global_router,
                    )?;
                    chosen_harnesses = guided.harnesses;
                    chosen_skills = guided.skills;
                    chosen_tui_popup = guided.enable_tui_popup;
                    chosen_global_router = guided.enable_global_router;
                }
                #[cfg(not(feature = "tui"))]
                {
                    let _ = use_tty_wizard;
                    let guided = prompt_guided_install(
                        &chosen_harnesses,
                        &chosen_skills,
                        chosen_tui_popup,
                        chosen_global_router,
                    )?;
                    chosen_harnesses = guided.harnesses;
                    chosen_skills = guided.skills;
                    chosen_tui_popup = guided.enable_tui_popup;
                    chosen_global_router = guided.enable_global_router;
                }
            }

            let effective_format = format.unwrap_or_else(|| {
                if io::stdout().is_terminal() {
                    OutputFormat::Text
                } else {
                    OutputFormat::Json
                }
            });
            let is_zh_install = chosen_lang.as_deref() == Some("zh");
            let spinner = CliSpinner::start(
                effective_format == OutputFormat::Text,
                if is_zh_install {
                    "正在写入 Orbit 二进制、技能与配置..."
                } else {
                    "Installing Orbit binary, skills & configuration..."
                },
            );
            let binary_source = std::env::current_exe().ok();
            let report = install_global(InstallGlobalRequest {
                binary_source,
                bin_dir,
                harnesses: chosen_harnesses,
                skills: chosen_skills,
                enable_tui_popup: chosen_tui_popup,
                enable_global_router: chosen_global_router,
                save_acp_harnesses: chosen_save_acp_harnesses,
                language: chosen_lang,
                default_transport: chosen_transport,
                orbit_version: env!("CARGO_PKG_VERSION").to_string(),
                dry_run: effective_dry_run,
            });
            spinner.clear();
            let report = report?;
            match effective_format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => print_install_text_report(&report),
            }
            Ok(0)
        }
        Commands::Init {
            harnesses,
            profile,
            vendor,
            force,
            dry_run,
            format,
        } => {
            let target_dir = match cli.root.clone() {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            let report = init_repo(InitRepoRequest {
                target_dir,
                harnesses,
                profile,
                vendor,
                force,
                dry_run,
                orbit_version: env!("CARGO_PKG_VERSION").to_string(),
            })?;
            let effective_format = format.unwrap_or_else(|| {
                if io::stdout().is_terminal() {
                    OutputFormat::Text
                } else {
                    OutputFormat::Json
                }
            });
            match effective_format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => {
                    let is_zh =
                        resolve_ui_language(Some(Path::new(&report.canonical_root))) == "zh";
                    print_init_text_report(&report, is_zh);
                }
            }
            Ok(0)
        }
        Commands::Update {
            dry_run,
            apply,
            yes,
            force,
            version,
            repo,
            source_dir,
            checksums,
            changelog,
            binary_name,
            target_version,
            bin_dir,
            format,
        } => {
            let effective_format = format.unwrap_or_else(|| {
                if io::stdout().is_terminal() {
                    OutputFormat::Text
                } else {
                    OutputFormat::Json
                }
            });
            let is_zh = resolve_ui_language(None) == "zh";
            let explicit_apply = (apply || yes) && !dry_run;
            let bin_name = binary_name.unwrap_or_else(|| {
                if cfg!(windows) {
                    "orbit.exe".to_string()
                } else {
                    "orbit".to_string()
                }
            });

            // Either use offline --source-dir or download & verify from GitHub Releases into a temp staging dir.
            let _online_guard: Option<OnlineUpdateStaging>;
            let (resolved_source_dir, resolved_checksums, resolved_changelog, resolved_target_ver) =
                if let Some(dir) = source_dir {
                    _online_guard = None;
                    let tv = target_version
                        .or(version)
                        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
                    (dir, checksums, changelog, tv)
                } else {
                    let repo_slug = repo
                        .or_else(|| std::env::var("ORBIT_RELEASE_REPO").ok())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "orbit-harness/orbit".to_string());
                    let requested = version.unwrap_or_else(|| "latest".to_string());
                    let spinner = CliSpinner::start(
                        effective_format == OutputFormat::Text,
                        if is_zh {
                            "正在检查 GitHub Releases 最新版本..."
                        } else {
                            "Checking latest Orbit release on GitHub..."
                        },
                    );
                    let resolved_tag = resolve_online_target_tag(&repo_slug, &requested);
                    spinner.clear();
                    let resolved_tag = resolved_tag?;
                    let ver = target_version
                        .unwrap_or_else(|| resolved_tag.trim_start_matches('v').to_string());

                    // Short-circuit before downloading the archive when already on the target version
                    // (applies to both interactive and --yes/--apply unless --force is specified).
                    let global_paths = OrbitGlobalPaths::resolve(bin_dir.as_deref());
                    let current_ver = load_global_settings()
                        .map(|s| s.orbit_version)
                        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
                    if !force
                        && !dry_run
                        && current_ver.trim_start_matches('v') == ver.trim_start_matches('v')
                    {
                        match effective_format {
                            OutputFormat::Text => {
                                if is_zh {
                                    println!("✓ Orbit 已是最新版本（v{ver}）");
                                } else {
                                    println!("✓ Orbit is already up to date (v{ver})");
                                }
                            }
                            OutputFormat::Json => {
                                let noop = UpdateGlobalReport {
                                    applied: false,
                                    previous_version: current_ver,
                                    target_version: ver,
                                    verified_sha256: String::new(),
                                    binary_path: global_paths
                                        .installed_binary_path()
                                        .display()
                                        .to_string(),
                                    refreshed_skills: load_global_settings()
                                        .map(|s| s.skills)
                                        .unwrap_or_default(),
                                    changelog_delta: String::new(),
                                };
                                print_json(&noop)?;
                            }
                        }
                        return Ok(0);
                    }

                    let dl_spinner = CliSpinner::start(
                        effective_format == OutputFormat::Text,
                        if is_zh {
                            "正在从 GitHub Releases 下载并校验版本..."
                        } else {
                            "Fetching and verifying Orbit release from GitHub..."
                        },
                    );
                    let staged = fetch_online_update_staging(&repo_slug, &resolved_tag, &bin_name);
                    dl_spinner.clear();
                    let staged = staged?;
                    let dir = staged.dir.clone();
                    _online_guard = Some(staged);
                    (dir, None, None, ver)
                };

            let mut do_apply = explicit_apply;
            // In online interactive mode with neither --dry-run nor --apply/--yes, preview first and prompt.
            let interactive_prompt = _online_guard.is_some()
                && !dry_run
                && !explicit_apply
                && io::stdin().is_terminal()
                && io::stdout().is_terminal()
                && effective_format == OutputFormat::Text;

            if interactive_prompt {
                let preview = update_global(UpdateGlobalRequest {
                    source_dir: resolved_source_dir.clone(),
                    checksums_path: resolved_checksums.clone(),
                    changelog_path: resolved_changelog.clone(),
                    bin_dir: bin_dir.clone(),
                    binary_name: bin_name.clone(),
                    target_version: resolved_target_ver.clone(),
                    apply: false,
                })?;
                print_update_text_report(&preview, is_zh);
                let stdin = io::stdin();
                let mut reader = io::BufReader::new(stdin.lock());
                let prompt = if is_zh {
                    "是否应用上述已校验的更新？"
                } else {
                    "Apply this verified update?"
                };
                if !prompt_yes_no(&mut reader, prompt, true)? {
                    if is_zh {
                        println!("已取消更新。");
                    } else {
                        println!("Update cancelled.");
                    }
                    return Ok(0);
                }
                do_apply = true;
            }

            let mut report = update_global(UpdateGlobalRequest {
                source_dir: resolved_source_dir,
                checksums_path: resolved_checksums,
                changelog_path: resolved_changelog,
                bin_dir: bin_dir.clone(),
                binary_name: bin_name,
                target_version: resolved_target_ver,
                apply: do_apply,
            })?;
            // Delegate post-upgrade skill & template refresh to the NEWLY installed binary so
            // newly added/renamed skills and sunset cleanups come from the target release, not
            // this older process's compile-time embedded bundle. Falls back gracefully if the
            // installed binary is a mock stub (e.g. offline tests).
            if report.applied {
                let mut refresh_cmd = std::process::Command::new(&report.binary_path);
                refresh_cmd.args(["install", "--global", "--refresh", "--format", "json"]);
                if let Some(ref custom_bin_dir) = bin_dir {
                    refresh_cmd.arg("--bin-dir").arg(custom_bin_dir);
                }
                if let Ok(out) = refresh_cmd.output()
                    && out.status.success()
                    && let Ok(parsed) = serde_json::from_slice::<Value>(&out.stdout)
                    && let Some(skills_arr) = parsed.get("skills").and_then(Value::as_array)
                {
                    let refreshed: Vec<String> = skills_arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    if !refreshed.is_empty() {
                        report.refreshed_skills = refreshed;
                    }
                }
            }
            match effective_format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => print_update_text_report(&report, is_zh),
            }
            Ok(0)
        }
        Commands::Uninstall {
            purge,
            repo,
            purge_tasks,
            dry_run,
            yes,
            bin_dir,
            format,
        } => {
            let effective_format = format.unwrap_or_else(|| {
                if io::stdout().is_terminal() {
                    OutputFormat::Text
                } else {
                    OutputFormat::Json
                }
            });
            let is_zh = resolve_ui_language(None) == "zh";

            if repo {
                let target_dir = match cli.root.clone() {
                    Some(p) => p,
                    None => std::env::current_dir()?,
                };
                let preview = uninstall_repo(UninstallRepoRequest {
                    target_dir: target_dir.clone(),
                    purge_tasks,
                    dry_run: true,
                })?;
                if !dry_run && !yes {
                    if io::stdin().is_terminal() && io::stderr().is_terminal() {
                        print_uninstall_repo_text_report(&preview, is_zh);
                        let stdin = io::stdin();
                        let mut reader = io::BufReader::new(stdin.lock());
                        let prompt = if is_zh {
                            "确认移除当前仓库的 Orbit 配置？"
                        } else {
                            "Proceed with removing Orbit scaffolding from this repository?"
                        };
                        if !prompt_yes_no(&mut reader, prompt, false)? {
                            return Err(OrbitError::invalid(if is_zh {
                                "用户已取消卸载"
                            } else {
                                "uninstall cancelled by user"
                            }));
                        }
                    } else {
                        return Err(OrbitError::invalid(
                            "non-interactive `orbit uninstall --repo` requires `--yes` (or pass `--dry-run` to preview)",
                        ));
                    }
                }
                #[cfg(feature = "daemon")]
                if !dry_run {
                    let _ = orbitd::stop_daemon(Path::new(&preview.canonical_root));
                }
                let report = if dry_run {
                    preview
                } else {
                    uninstall_repo(UninstallRepoRequest {
                        target_dir,
                        purge_tasks,
                        dry_run: false,
                    })?
                };
                match effective_format {
                    OutputFormat::Json => print_json(&report)?,
                    OutputFormat::Text => print_uninstall_repo_text_report(&report, is_zh),
                }
                return Ok(0);
            }

            // Global uninstall
            let preview = uninstall_global(UninstallGlobalRequest {
                bin_dir: bin_dir.clone(),
                purge,
                dry_run: true,
            })?;
            if !dry_run && !yes {
                if io::stdin().is_terminal() && io::stderr().is_terminal() {
                    print_uninstall_global_text_report(&preview, is_zh);
                    let stdin = io::stdin();
                    let mut reader = io::BufReader::new(stdin.lock());
                    let prompt = if is_zh {
                        "确认卸载 Orbit？"
                    } else {
                        "Proceed with uninstalling Orbit?"
                    };
                    if !prompt_yes_no(&mut reader, prompt, false)? {
                        return Err(OrbitError::invalid(if is_zh {
                            "用户已取消卸载"
                        } else {
                            "uninstall cancelled by user"
                        }));
                    }
                } else {
                    return Err(OrbitError::invalid(
                        "non-interactive `orbit uninstall` requires `--yes` (or pass `--dry-run` to preview)",
                    ));
                }
            }

            let spinner = CliSpinner::start(
                !dry_run && effective_format == OutputFormat::Text,
                if is_zh {
                    "正在停止守护进程并清理 Orbit 文件..."
                } else {
                    "Stopping daemons and removing Orbit files..."
                },
            );
            #[cfg(feature = "daemon")]
            if !dry_run {
                stop_registered_daemons();
            }
            let report = if dry_run {
                preview
            } else {
                uninstall_global(UninstallGlobalRequest {
                    bin_dir,
                    purge,
                    dry_run: false,
                })?
            };
            spinner.clear();
            match effective_format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => print_uninstall_global_text_report(&report, is_zh),
            }
            Ok(0)
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
