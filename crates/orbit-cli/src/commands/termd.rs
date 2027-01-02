//! `orbit termd` subcommands (`serve`, `status`, `ls`, `stop`) and lock-guarded
//! on-demand `ensure_termd_running()` helper for `orbit bind --transport native_termd`.

#[cfg(feature = "termd")]
use std::collections::BTreeMap;
#[cfg(feature = "termd")]
use std::path::Path;
#[cfg(feature = "termd")]
use std::process::Stdio;
#[cfg(feature = "termd")]
use std::time::{Duration, Instant};

use orbit_core::OrbitError;
#[cfg(feature = "termd")]
use orbit_core::install::resolve_effective_transport_settings;
#[cfg(feature = "termd")]
use orbit_core::resolve_root;
#[cfg(feature = "termd")]
use orbit_protocol::{
    ClientRole, EndpointEnv, EndpointPlatform, SessionCreateParams, SessionCreateResult,
    SessionSummary, TermdEndpoint, resolve_termd_endpoint,
};
#[cfg(feature = "termd")]
use orbit_termd::{EndpointLock, ServerConfig, TermdClient};
#[cfg(feature = "termd")]
use serde_json::json;

#[cfg(feature = "termd")]
use crate::cli::OutputFormat;
use crate::cli::{Cli, TermdCommands};
#[cfg(feature = "termd")]
use crate::output::{print_json, resolve_output_format};

#[cfg(feature = "termd")]
fn build_termd_tokio_runtime() -> Result<tokio::runtime::Runtime, OrbitError> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| OrbitError::invalid(format!("build tokio runtime: {e}")))
}

#[cfg(feature = "termd")]
pub(crate) fn resolve_cli_termd_endpoint(
    root: Option<&Path>,
    explicit_socket: Option<&str>,
) -> Result<TermdEndpoint, OrbitError> {
    let settings_socket = resolve_effective_transport_settings(root)
        .backends
        .get("native_termd")
        .and_then(|b| b.socket.clone());
    let mut env = EndpointEnv::from_process(settings_socket);
    if let Some(raw) = explicit_socket.map(str::trim).filter(|s| !s.is_empty()) {
        env.orbit_termd_socket = Some(raw.to_string());
    }
    resolve_termd_endpoint(EndpointPlatform::current(), &env)
        .map_err(|e| OrbitError::invalid(e.to_string()))
}

#[cfg(feature = "termd")]
async fn probe_termd_ping(endpoint: &TermdEndpoint, timeout: Duration) -> bool {
    let fut = async {
        let mut client = TermdClient::connect(
            endpoint,
            concat!("orbit-cli/", env!("CARGO_PKG_VERSION")),
            ClientRole::Interactive,
        )
        .await
        .ok()?;
        client.ping().await.ok()
    };
    tokio::time::timeout(timeout, fut)
        .await
        .ok()
        .flatten()
        .is_some()
}

/// Ensure a local `orbit termd serve` server is listening on `endpoint`, starting it detached
/// under the cross-process `EndpointLock` to prevent thundering-herd races.
#[cfg(feature = "termd")]
pub(crate) async fn ensure_termd_running(
    endpoint: &TermdEndpoint,
    timeout: Duration,
) -> Result<(), OrbitError> {
    let probe_timeout = timeout.min(Duration::from_millis(600));
    if probe_termd_ping(endpoint, probe_timeout).await {
        return Ok(());
    }
    // Retry once briefly to ride out a concurrent lock-safe idle self-exit transition.
    tokio::time::sleep(Duration::from_millis(40)).await;
    if probe_termd_ping(endpoint, probe_timeout).await {
        return Ok(());
    }

    let ep_for_lock = endpoint.clone();
    let lock_timeout = timeout.min(Duration::from_secs(3));
    let lock =
        tokio::task::spawn_blocking(move || EndpointLock::acquire(&ep_for_lock, lock_timeout))
            .await
            .map_err(|e| OrbitError::invalid(format!("join termd lock task: {e}")))?
            .map_err(|e| OrbitError::invalid(format!("acquire termd startup lock: {e}")))?;

    // Re-check once holding the startup lock in case another caller just spawned termd.
    if probe_termd_ping(endpoint, probe_timeout).await {
        drop(lock);
        return Ok(());
    }

    let exe = std::env::current_exe()
        .map_err(|e| OrbitError::invalid(format!("resolve current orbit executable: {e}")))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["termd", "serve", "--socket", &endpoint.display_path()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid()` is async-signal-safe and detaches the termd server from the
        // caller's controlling terminal / process group.
        unsafe {
            cmd.pre_exec(|| {
                unsafe extern "C" {
                    fn setsid() -> i32;
                }
                let _ = setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }

    cmd.spawn()
        .map_err(|e| OrbitError::invalid(format!("spawn `orbit termd serve`: {e}")))?;

    // Release the startup lock so the newly spawned `orbit termd serve` can acquire it and bind.
    drop(lock);

    let deadline = Instant::now() + timeout.max(Duration::from_secs(2));
    while Instant::now() < deadline {
        if probe_termd_ping(endpoint, Duration::from_millis(300)).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    Err(OrbitError::invalid(format!(
        "timed out waiting for `orbit termd serve` to listen on {}",
        endpoint.display_path()
    )))
}

#[cfg(feature = "termd")]
pub(crate) fn create_native_termd_session(
    root: &Path,
    cwd: &Path,
    argv: Vec<String>,
    cols: u16,
    rows: u16,
    labels: BTreeMap<String, String>,
    timeout_secs: f64,
) -> Result<SessionCreateResult, OrbitError> {
    let endpoint = resolve_cli_termd_endpoint(Some(root), None)?;
    let timeout = Duration::from_secs_f64(timeout_secs.clamp(1.0, 30.0));
    let rt = build_termd_tokio_runtime()?;
    rt.block_on(async move {
        ensure_termd_running(&endpoint, timeout).await?;
        let mut client = TermdClient::connect(
            &endpoint,
            concat!("orbit-cli/", env!("CARGO_PKG_VERSION")),
            ClientRole::Interactive,
        )
        .await
        .map_err(|e| OrbitError::invalid(format!("connect to termd: {e}")))?;
        let params = SessionCreateParams {
            cwd: cwd.display().to_string(),
            argv,
            env: BTreeMap::new(),
            cols,
            rows,
            labels,
        };
        client
            .create_session(&params)
            .await
            .map_err(|e| OrbitError::invalid(format!("termd session.create failed: {e}")))
    })
}

#[cfg(feature = "termd")]
pub(crate) fn get_native_termd_session(
    root: &Path,
    term_id: &str,
    timeout_secs: f64,
) -> Result<SessionSummary, OrbitError> {
    let endpoint = resolve_cli_termd_endpoint(Some(root), None)?;
    let timeout = Duration::from_secs_f64(timeout_secs.clamp(0.5, 10.0));
    let rt = build_termd_tokio_runtime()?;
    let tid = term_id.to_string();
    rt.block_on(async move {
        let fut = async {
            let mut client = TermdClient::connect(
                &endpoint,
                concat!("orbit-cli/", env!("CARGO_PKG_VERSION")),
                ClientRole::Interactive,
            )
            .await
            .map_err(|e| {
                OrbitError::invalid(format!(
                    "unable to connect to native termd at {}: {e}",
                    endpoint.display_path()
                ))
            })?;
            client.get_session(&tid).await.map_err(|e| {
                OrbitError::invalid(format!("native termd session '{tid}' lookup failed: {e}"))
            })
        };
        tokio::time::timeout(timeout, fut).await.map_err(|_| {
            OrbitError::invalid(format!(
                "timed out querying native termd session '{tid}' at {}",
                endpoint.display_path()
            ))
        })?
    })
}

#[cfg(feature = "termd")]
pub(crate) fn terminate_native_termd_session(root: &Path, term_id: &str, timeout_secs: f64) {
    let Ok(endpoint) = resolve_cli_termd_endpoint(Some(root), None) else {
        return;
    };
    let timeout = Duration::from_secs_f64(timeout_secs.clamp(0.5, 5.0));
    let Ok(rt) = build_termd_tokio_runtime() else {
        return;
    };
    let tid = term_id.to_string();
    let _ = rt.block_on(async move {
        let fut = async {
            let mut client = TermdClient::connect(
                &endpoint,
                concat!("orbit-cli/", env!("CARGO_PKG_VERSION")),
                ClientRole::Interactive,
            )
            .await
            .ok()?;
            client.terminate_session(&tid).await.ok()
        };
        tokio::time::timeout(timeout, fut).await
    });
}

pub(crate) fn dispatch(cli: &Cli, action: TermdCommands) -> Result<i32, OrbitError> {
    #[cfg(not(feature = "termd"))]
    {
        let _ = (cli, action);
        Err(OrbitError::invalid(
            "orbit-cli was compiled without the `termd` feature; rebuild with `--features termd`",
        ))
    }

    #[cfg(feature = "termd")]
    {
        let repo_root = resolve_root(cli.root.as_deref(), None).ok();
        let timeout = Duration::from_secs_f64(cli.daemon_timeout().clamp(0.5, 30.0));
        match action {
            TermdCommands::Serve {
                socket,
                idle_exit_secs,
            } => {
                let endpoint = resolve_cli_termd_endpoint(repo_root.as_deref(), socket.as_deref())?;
                let rt = build_termd_tokio_runtime()?;
                let cfg = ServerConfig {
                    idle_timeout: idle_exit_secs.map(Duration::from_secs),
                    ..ServerConfig::default()
                };
                rt.block_on(async move {
                    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
                    tokio::spawn(async move {
                        wait_for_shutdown_signal().await;
                        let _ = shutdown_tx.send(true);
                    });
                    orbit_termd::serve(endpoint, cfg, shutdown_rx)
                        .await
                        .map_err(|e| OrbitError::invalid(format!("orbit termd serve: {e}")))
                })?;
                Ok(0)
            }
            TermdCommands::Status { socket, format } => {
                let endpoint = resolve_cli_termd_endpoint(repo_root.as_deref(), socket.as_deref())?;
                let rt = build_termd_tokio_runtime()?;
                let probe = rt.block_on(async {
                    let fut = async {
                        let mut client = TermdClient::connect(
                            &endpoint,
                            concat!("orbit-cli/", env!("CARGO_PKG_VERSION")),
                            ClientRole::Interactive,
                        )
                        .await
                        .ok()?;
                        let ping = client.ping().await.ok()?;
                        let sessions = client.list_sessions().await.unwrap_or_default();
                        Some((ping, sessions))
                    };
                    tokio::time::timeout(timeout, fut).await.ok().flatten()
                });
                match resolve_output_format(format) {
                    OutputFormat::Json => {
                        if let Some((ping, sessions)) = probe {
                            print_json(&json!({
                                "running": true,
                                "endpoint": endpoint.to_uri(),
                                "path": endpoint.display_path(),
                                "server_instance_id": ping.server_instance_id,
                                "server_time_ms": ping.server_time_ms,
                                "session_count": sessions.len(),
                                "sessions": sessions,
                            }))?;
                        } else {
                            print_json(&json!({
                                "running": false,
                                "endpoint": endpoint.to_uri(),
                                "path": endpoint.display_path(),
                                "session_count": 0,
                            }))?;
                        }
                    }
                    OutputFormat::Text => {
                        if let Some((ping, sessions)) = probe {
                            println!(
                                "orbit-termd: running ({}) instance={} sessions={}",
                                endpoint.display_path(),
                                ping.server_instance_id,
                                sessions.len()
                            );
                        } else {
                            println!(
                                "orbit-termd: stopped (endpoint {})",
                                endpoint.display_path()
                            );
                        }
                    }
                }
                Ok(0)
            }
            TermdCommands::Ls { socket, format } => {
                let endpoint = resolve_cli_termd_endpoint(repo_root.as_deref(), socket.as_deref())?;
                let rt = build_termd_tokio_runtime()?;
                let sessions = rt.block_on(async {
                    let fut = async {
                        let mut client = TermdClient::connect(
                            &endpoint,
                            concat!("orbit-cli/", env!("CARGO_PKG_VERSION")),
                            ClientRole::Interactive,
                        )
                        .await?;
                        client.list_sessions().await
                    };
                    match tokio::time::timeout(timeout, fut).await {
                        Ok(Ok(list)) => Ok(list),
                        Ok(Err(e)) => Err(OrbitError::invalid(format!(
                            "orbit termd ls failed ({}): {e}",
                            endpoint.display_path()
                        ))),
                        Err(_) => Err(OrbitError::invalid(format!(
                            "orbit termd ls timed out connecting to {}",
                            endpoint.display_path()
                        ))),
                    }
                })?;
                match resolve_output_format(format) {
                    OutputFormat::Json => print_json(&json!({
                        "endpoint": endpoint.to_uri(),
                        "sessions": sessions,
                    }))?,
                    OutputFormat::Text => {
                        if sessions.is_empty() {
                            println!("No termd sessions on {}", endpoint.display_path());
                        } else {
                            for s in &sessions {
                                let task = s
                                    .labels
                                    .get("orbit_task_id")
                                    .or_else(|| s.labels.get("task_id"))
                                    .map(String::as_str)
                                    .unwrap_or("-");
                                let seat = s
                                    .labels
                                    .get("orbit_seat_key")
                                    .or_else(|| s.labels.get("role"))
                                    .map(String::as_str)
                                    .unwrap_or("-");
                                println!(
                                    "{}  gen={}  {}  {}x{}  pid={}  clients={}  task={}  seat={}",
                                    s.term_id,
                                    s.generation,
                                    match s.liveness {
                                        orbit_protocol::TermLiveness::Live => "live",
                                        orbit_protocol::TermLiveness::Exited => "exited",
                                    },
                                    s.cols,
                                    s.rows,
                                    s.child_pid
                                        .map(|p| p.to_string())
                                        .unwrap_or_else(|| "-".to_string()),
                                    s.attached_clients,
                                    task,
                                    seat,
                                );
                            }
                        }
                    }
                }
                Ok(0)
            }
            TermdCommands::Stop { socket, format } => {
                let endpoint = resolve_cli_termd_endpoint(repo_root.as_deref(), socket.as_deref())?;
                let rt = build_termd_tokio_runtime()?;
                let stopped = rt.block_on(async {
                    let fut = async {
                        let mut client = TermdClient::connect(
                            &endpoint,
                            concat!("orbit-cli/", env!("CARGO_PKG_VERSION")),
                            ClientRole::Interactive,
                        )
                        .await
                        .ok()?;
                        client.stop_server().await.ok()
                    };
                    tokio::time::timeout(timeout, fut)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or(false)
                });
                match resolve_output_format(format) {
                    OutputFormat::Json => print_json(&json!({
                        "stopped": stopped,
                        "endpoint": endpoint.to_uri(),
                        "path": endpoint.display_path(),
                    }))?,
                    OutputFormat::Text => {
                        if stopped {
                            println!("Stopped orbit-termd at {}", endpoint.display_path());
                        } else {
                            println!("orbit-termd is not running at {}", endpoint.display_path());
                        }
                    }
                }
                Ok(0)
            }
        }
    }
}

#[cfg(feature = "termd")]
async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
