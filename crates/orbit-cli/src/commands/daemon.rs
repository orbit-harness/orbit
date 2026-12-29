//! Daemon and raw PTY run command handlers.

#[cfg(feature = "daemon")]
use std::fs;
use std::io::{self, IsTerminal};
#[cfg(feature = "daemon")]
use std::path::PathBuf;

#[cfg(feature = "daemon")]
use orbit_core::install::OrbitGlobalPaths;
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, UnbindRoleRequest, bind_role, unbind_role,
};
use orbit_core::{OrbitError, resolve_root};
#[cfg(feature = "daemon")]
use serde_json::json;

use crate::cli::*;
#[cfg(feature = "daemon")]
use crate::output::*;

#[cfg(feature = "daemon")]
pub(crate) fn stop_registered_daemons() {
    let paths = OrbitGlobalPaths::resolve(None);
    if let Ok(raw) = fs::read(&paths.repos_file)
        && let Ok(reg) = serde_json::from_slice::<orbit_core::install::ReposRegistryV5>(&raw)
    {
        for repo in reg.repos {
            let root = PathBuf::from(&repo.root);
            if root.is_dir() {
                let _ = orbitd::stop_daemon(&root);
            }
        }
    }
}

#[cfg(feature = "daemon")]
pub(crate) fn build_tokio_runtime() -> Result<tokio::runtime::Runtime, OrbitError> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))
}

#[cfg(feature = "daemon")]
fn handle_daemon_command(
    root: &std::path::Path,
    action: DaemonCommands,
    timeout: f64,
) -> Result<(), OrbitError> {
    match action {
        DaemonCommands::Tick { format } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))?;
            let cfg = orbitd::LaneConfig::new(root).with_timeout_secs(timeout);
            let report = rt.block_on(orbitd::run_tick(&cfg))?;
            match format {
                OutputFormat::Json => print_json(&report)?,
                OutputFormat::Text => {
                    println!(
                        "orbitd tick: skipped_untrusted={} recovered_stranded={} outcomes={}",
                        report.skipped_untrusted,
                        report.recovered_stranded.len(),
                        report.lane_outcomes.len()
                    );
                    for o in &report.lane_outcomes {
                        println!(
                            "  role={} task={} ticket={} transport={} status={} detail={}",
                            o.role,
                            o.task_id,
                            o.ticket_id,
                            o.transport,
                            o.status.as_str(),
                            o.detail
                        );
                    }
                }
            }
        }
        DaemonCommands::Start {
            poll_ms,
            max_ticks,
            background,
            foreground,
            format,
        } => {
            if background && max_ticks.is_some() {
                return Err(OrbitError::invalid(
                    "--background cannot be combined with --max-ticks",
                ));
            }
            let run_background = background
                || (!foreground && max_ticks.is_none() && std::io::stdout().is_terminal());
            if run_background {
                let st = orbitd::daemon_status(root)?;
                if st.running {
                    let pid = st.pid_info.as_ref().map(|p| p.pid);
                    match format {
                        OutputFormat::Json => print_json(&json!({
                            "started": false,
                            "already_running": true,
                            "background": true,
                            "pid": pid,
                            "root": root.display().to_string(),
                        }))?,
                        OutputFormat::Text => {
                            println!(
                                "orbitd already running (pid={}, root={})",
                                pid.map(|p| p.to_string())
                                    .unwrap_or_else(|| "?".to_string()),
                                root.display()
                            );
                        }
                    }
                    return Ok(());
                }
                let daemon_dir = root.join(".orbit").join("daemon");
                fs::create_dir_all(&daemon_dir)?;
                let log_path = daemon_dir.join("daemon.log");
                let log_out = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&log_path)?;
                let log_err = log_out.try_clone()?;
                let exe = std::env::current_exe()?;
                let mut cmd = std::process::Command::new(exe);
                cmd.arg("--root")
                    .arg(root)
                    .arg("--timeout")
                    .arg(timeout.to_string())
                    .arg("daemon")
                    .arg("start")
                    .arg("--foreground")
                    .arg("--poll-ms")
                    .arg(poll_ms.to_string())
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::from(log_out))
                    .stderr(std::process::Stdio::from(log_err));
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    // 1. Clear HANDLE_FLAG_INHERIT on our own stdin/stdout/stderr pipe handles
                    //    before `CreateProcessW(..., bInheritHandles=TRUE)` so callers piping our
                    //    output (PowerShell `| Out-String`, `orbit tui` `Command::output()`) get
                    //    immediate EOF instead of hanging on handles leaked into `orbitd`.
                    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
                    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
                    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
                    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
                    #[link(name = "kernel32")]
                    unsafe extern "system" {
                        fn GetStdHandle(n_std_handle: u32) -> *mut std::ffi::c_void;
                        fn SetHandleInformation(
                            h_object: *mut std::ffi::c_void,
                            dw_mask: u32,
                            dw_flags: u32,
                        ) -> i32;
                    }
                    for std_id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                        // SAFETY: Clearing HANDLE_FLAG_INHERIT on our own standard handles does
                        // not close them and stops the detached daemon child from keeping pipes open.
                        let h = unsafe { GetStdHandle(std_id) };
                        if !h.is_null() && h as isize != -1 {
                            unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) };
                        }
                    }
                    // 2. CREATE_NO_WINDOW (0x0800_0000) | CREATE_NEW_PROCESS_GROUP (0x0000_0200)
                    //    detaches `orbitd` from the parent console so closing PowerShell or Ctrl-C won't kill it.
                    cmd.creation_flags(0x0800_0000 | 0x0000_0200);
                }
                let mut child = cmd.spawn()?;
                let child_pid = child.id();
                // Wait briefly until PID file is written and observed live, failing fast if
                // the background daemon child exits immediately.
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
                let mut observed_live = false;
                while std::time::Instant::now() < deadline {
                    if let Some(status) = child.try_wait()? {
                        return Err(OrbitError::invalid(format!(
                            "orbitd background process (pid={child_pid}) exited immediately with {status}; inspect {}",
                            log_path.display()
                        )));
                    }
                    if let Ok(cur) = orbitd::daemon_status(root)
                        && cur.running
                    {
                        observed_live = true;
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                match format {
                    OutputFormat::Json => print_json(&json!({
                        "started": true,
                        "already_running": false,
                        "background": true,
                        "pid": child_pid,
                        "live": observed_live,
                        "log_path": log_path.display().to_string(),
                        "root": root.display().to_string(),
                    }))?,
                    OutputFormat::Text => {
                        println!(
                            "orbitd started in background (pid={}, live={}, log={})",
                            child_pid,
                            observed_live,
                            log_path.display()
                        );
                    }
                }
                return Ok(());
            }

            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))?;
            let reports = rt.block_on(orbitd::run_daemon_loop(orbitd::DaemonLoopOptions {
                root: root.to_path_buf(),
                poll_ms,
                max_ticks,
                timeout_secs: timeout,
                trust_file: None,
            }))?;
            match format {
                OutputFormat::Json => print_json(&json!({
                    "ticks": reports.len(),
                    "reports": reports,
                }))?,
                OutputFormat::Text => {
                    println!("orbitd stopped cleanly after {} tick(s)", reports.len());
                }
            }
        }
        DaemonCommands::Status { format } => {
            let st = orbitd::daemon_status(root)?;
            match format {
                OutputFormat::Json => print_json(&st)?,
                OutputFormat::Text => {
                    println!(
                        "orbitd: running={} liveness={} total_effects={}",
                        st.running, st.liveness, st.total_effects
                    );
                    for (role, count) in &st.pending_inbox_by_role {
                        println!("  inbox[{role}]: {count} pending");
                    }
                    for err in &st.inbox_errors {
                        println!("  inbox error: {err}");
                    }
                    if !st.deferred_wakes.is_empty() {
                        let now_ms = orbitd::EffectRecord::now_epoch_ms();
                        for dw in &st.deferred_wakes {
                            let retry_txt = dw
                                .next_retry_at_ms
                                .map(|at| {
                                    let rem_ms = at.saturating_sub(now_ms);
                                    if rem_ms == 0 {
                                        "retry soon".to_string()
                                    } else {
                                        let secs = rem_ms.div_ceil(1000);
                                        format!("retry in {secs}s")
                                    }
                                })
                                .unwrap_or_else(|| "retry pending".to_string());
                            println!(
                                "  deferred: {}/{} [{}] ({}, {retry_txt})",
                                dw.task_id, dw.target_role, dw.transport, dw.reason
                            );
                        }
                    }
                }
            }
        }
        DaemonCommands::Stop { format } => {
            let res = orbitd::stop_daemon(root)?;
            match format {
                OutputFormat::Json => print_json(&res)?,
                OutputFormat::Text => {
                    let stopped = res
                        .get("stopped")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let pid = res.get("pid").and_then(|v| v.as_u64());
                    let reason = res.get("reason").and_then(|v| v.as_str());
                    if stopped {
                        println!(
                            "orbitd stopped (pid={})",
                            pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into())
                        );
                    } else if let Some(r) = reason {
                        println!("orbitd not running ({r})");
                    } else {
                        println!("orbitd stop failed");
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(not(feature = "daemon"))]
fn handle_daemon_command(
    _root: &std::path::Path,
    _action: DaemonCommands,
    _timeout: f64,
) -> Result<(), OrbitError> {
    Err(OrbitError::invalid(
        "orbit-cli was compiled without the `daemon` feature; rebuild with `--features daemon`",
    ))
}

#[cfg(feature = "daemon")]
pub(crate) fn run_pty_session(
    program: &str,
    args: &[String],
    root: &std::path::Path,
) -> Result<i32, OrbitError> {
    let mut pty = orbitd::PtySession::spawn(program, args, root)?;
    let code = pty.wait_exit()?;
    let out = pty.transcript();
    if !out.is_empty() {
        print!("{out}");
    }
    Ok(code)
}

#[cfg(not(feature = "daemon"))]
fn run_pty_session(
    _program: &str,
    _args: &[String],
    _root: &std::path::Path,
) -> Result<i32, OrbitError> {
    Err(OrbitError::invalid(
        "orbit_pty requires the `daemon` feature; rebuild with `--features daemon` or use another transport",
    ))
}

pub(crate) fn dispatch(cli: &Cli, command: Commands) -> Result<i32, OrbitError> {
    let daemon_timeout = cli.daemon_timeout();
    let lock_timeout = cli.lock_timeout();
    match command {
        Commands::Daemon { action } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            handle_daemon_command(&root, action, daemon_timeout)?;
            Ok(0)
        }
        Commands::Run {
            task,
            role,
            session,
            harness,
            transport,
            acp_session,
            replace,
            cmd,
        } => {
            let root = resolve_root(cli.root.as_deref(), None)?;
            let run_cwd = std::env::current_dir().unwrap_or_else(|_| root.clone());
            let herdr_pane = std::env::var("HERDR_PANE_ID")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let herdr_session = std::env::var("HERDR_SESSION")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("default"));
            let rex_block = std::env::var("REX_BLOCK")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let tmux_pane = std::env::var("TMUX_PANE")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let parsed_transport = match transport.as_deref() {
                Some(raw) => TransportKind::parse_str(raw)?,
                None if herdr_pane.is_some() => TransportKind::HerdrPane,
                None if rex_block.is_some() => TransportKind::RexBlock,
                None if tmux_pane.is_some() => TransportKind::TmuxPane,
                None => TransportKind::OrbitPty,
            };
            let (program, args) = cmd
                .split_first()
                .ok_or_else(|| OrbitError::invalid("orbit run requires a command after --"))?;
            let handle = if parsed_transport == TransportKind::HerdrPane {
                herdr_pane
                    .map(|p| {
                        if let Some(ref sess) = herdr_session {
                            format!("herdr://{sess}/{p}")
                        } else {
                            format!("herdr://{p}")
                        }
                    })
                    .unwrap_or_else(|| format!("cmd:{}", cmd.join(" ")))
            } else if parsed_transport == TransportKind::RexBlock {
                rex_block
                    .map(|b| {
                        if b.starts_with("rex://") {
                            b
                        } else {
                            format!("rex://{b}")
                        }
                    })
                    .unwrap_or_else(|| format!("cmd:{}", cmd.join(" ")))
            } else if parsed_transport == TransportKind::TmuxPane {
                tmux_pane.unwrap_or_else(|| format!("cmd:{}", cmd.join(" ")))
            } else {
                format!("cmd:{}", cmd.join(" "))
            };
            let wrapper_pid = std::process::id();

            bind_role(
                &root,
                BindRoleRequest {
                    task_id: task.clone(),
                    role: role.clone(),
                    session_id: session.clone(),
                    harness,
                    transport: parsed_transport,
                    handle: Some(handle),
                    acp_session_id: acp_session,
                    cwd: Some(run_cwd.display().to_string()),
                    model: None,
                    thinking: None,
                    host: None,
                    pid: Some(wrapper_pid),
                    replace,
                    liveness_override: None,
                },
                lock_timeout,
            )?;

            let interactive_tty = io::stdin().is_terminal() && io::stdout().is_terminal();
            let exit_code = if parsed_transport == TransportKind::OrbitPty && !interactive_tty {
                run_pty_session(program, args, &run_cwd)?
            } else {
                let status = std::process::Command::new(program)
                    .args(args)
                    .current_dir(&run_cwd)
                    .env("ORBIT_ROOT", &root)
                    .env("ORBIT_TASK_ID", &task)
                    .env("ORBIT_ROLE", &role)
                    .env("ORBIT_SESSION_ID", &session)
                    .status()?;
                status.code().unwrap_or(1)
            };

            let _ = unbind_role(
                &root,
                UnbindRoleRequest {
                    task_id: task,
                    role,
                    session_id: Some(session),
                    force: true,
                },
                lock_timeout,
            );
            Ok(exit_code)
        }
        _ => Err(OrbitError::invalid("internal dispatch error")),
    }
}
