//! `orbitd` — optional always-on wake daemon for Orbit (RFC 0002 §2.3 & §3 Slice 3).
//!
//! Architecture invariants:
//! - `orbit-core` remains 100% pure-Rust sync; all async runtime (`tokio`), PTY
//!   management (`portable-pty`), subprocess transports, and hook execution live
//!   strictly inside `crates/orbitd`.
//! - Zero-daemon `manual` mode remains the default: `orbitd` only dispatches wakes
//!   and hooks when the project root is explicitly trusted in `~/.config/orbit/trust.json`
//!   and the task is in `always_on` mode.
//! - Agents NEVER spawn other agents: `orbitd` only wakes already human-bound role
//!   seats from `.orbit/sessions.json` and fails closed to Human Gate Decision Cards.

pub mod acp_client;
pub mod effect_log;
pub mod hooks;
pub mod lanes;
pub mod remote;
pub mod transport;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_core::OrbitError;
use orbit_core::root::validate_canonical_root;
use orbit_core::storage::{JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::schema::LivenessState;
use orbit_core::v5::{evaluate_pid_liveness, now_board_timestamp};
use serde::{Deserialize, Serialize};

pub use acp_client::{
    AcpAuthMethod, AcpConfigChoice, AcpModelsReport, AcpPermissionOption, AcpProbeReport,
    AcpSessionInfo, create_acp_session, list_acp_sessions, probe_acp_adapter, probe_acp_models,
};
pub use effect_log::{
    DaemonPidInfo, EffectJournal, EffectRecord, EffectStatus, V5_DAEMON_DIR, V5_EFFECTS_REL,
    V5_PID_REL,
};
pub use hooks::{
    HookEvent, HookExecution, HookRunReport, NotificationProvider, build_notification_payload,
    run_transition_hooks,
};
pub use lanes::{
    DaemonRuntime, LaneConfig, LaneOutcome, ROLE_LANES, TickReport, recover_stranded_effects,
    run_tick,
};
pub use remote::{
    RemoteWakePayload, RemoteWakeResponse, execute_remote_wake, serve_remote_handshake,
};
pub use transport::{
    AcpTransport, BackendProbe, BoxFuture, ColdResumeTransport, DeliveryReceipt, DeliveryStatus,
    ExternalCardTransport, HERDR_MIN_PROTOCOL, HerdrPaneInfo, HerdrPaneMeta, HerdrPaneTarget,
    HerdrPaneTransport, HerdrProcessEntry, HerdrProcessInfo, HerdrScrollInfo, NativeTermdTransport,
    OSC_7501_CAPABILITY_REPLY, OSC_7501_MAX_RECORDS, OSC_7501_MAX_SEQ_BYTES, OrbitPtyTransport,
    Osc7501BlockedKind, Osc7501Record, Osc7501State, OscPromptState, PiRpcTransport, PtySession,
    REX_MIN_API_REVISION, ReadinessReport, ReadinessState, RexBlockMeta, RexBlockTarget,
    RexBlockTransport, RexInputMode, RexProcessEntry, RexProcessInfo, RexProgramStatusOwner,
    RexProgramStatusRecord, RexProgramStatusResponse, SEAT_MODEL_BOUNDARY_NOTE, SeatCandidate,
    SeatModel, TmuxPaneMeta, TmuxPaneTransport, TransportConfig, TransportDoctorEntry,
    TransportDoctorReport, WakeContext, WakeTransport, WatchClientRole, WatchTarget,
    diagnose_transports, format_herdr_handle, format_rex_handle, has_tui_busy_indicator,
    has_unsent_draft, parse_herdr_handle, parse_osc_prompt_state, parse_rex_handle,
    parse_termd_handle, query_herdr_pane_meta_sync, query_rex_block_meta_sync,
    query_tmux_pane_meta_sync, resolve_termd_socket, resolve_watch_target, seat_model_for,
    tail_capture_lines,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatusReport {
    pub root: String,
    pub running: bool,
    pub liveness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid_info: Option<DaemonPidInfo>,
    pub effect_counts: BTreeMap<String, usize>,
    pub pending_inbox_by_role: BTreeMap<String, usize>,
    pub total_effects: usize,
}

/// Strictly read-only status summary of `orbitd` PID, effect journal, and pending role inboxes.
pub fn daemon_status(root: &Path) -> Result<DaemonStatusReport, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let pid_info = EffectJournal::read_pid_file(&canonical)?;
    let liveness = match pid_info.as_ref() {
        Some(info) => evaluate_pid_liveness(Some(info.pid), Some(&info.host)),
        None => LivenessState::Exited,
    };
    let running = liveness == LivenessState::Live;

    let effects = EffectJournal::read_all(&canonical)?;
    let latest = EffectJournal::latest_by_ticket(&effects);
    let mut effect_counts: BTreeMap<String, usize> = BTreeMap::new();
    for rec in latest.values() {
        *effect_counts
            .entry(rec.status.as_str().to_string())
            .or_insert(0) += 1;
    }

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let mut pending_inbox_by_role = BTreeMap::new();
    for role in ROLE_LANES {
        let msgs = ro.read_inbox(role).unwrap_or_default();
        let pending = msgs
            .iter()
            .filter(|m| m.kind == "wake" && !EffectJournal::is_ticket_terminal(&latest, &m.id))
            .count();
        pending_inbox_by_role.insert((*role).to_string(), pending);
    }

    Ok(DaemonStatusReport {
        root: canonical.display().to_string(),
        running,
        liveness: liveness.as_str().to_string(),
        pid_info,
        effect_counts,
        pending_inbox_by_role,
        total_effects: effects.len(),
    })
}

#[derive(Debug, Clone)]
pub struct DaemonLoopOptions {
    pub root: PathBuf,
    pub poll_ms: u64,
    pub max_ticks: Option<u64>,
    pub timeout_secs: f64,
    pub trust_file: Option<PathBuf>,
}

/// Run the `orbitd` async polling loop (bounded when `max_ticks` is `Some`, or until Ctrl-C).
pub async fn run_daemon_loop(opts: DaemonLoopOptions) -> Result<Vec<TickReport>, OrbitError> {
    let canonical = validate_canonical_root(&opts.root)?;
    let pid_info = DaemonPidInfo {
        pid: std::process::id(),
        host: orbit_core::v5::local_hostname().unwrap_or_else(|| "localhost".to_string()),
        started_at: now_board_timestamp(),
        poll_ms: opts.poll_ms.max(25),
        version: env!("CARGO_PKG_VERSION").to_string(),
    };
    EffectJournal::write_pid_file(&canonical, &pid_info)?;

    if opts.max_ticks.is_none() {
        eprintln!(
            "orbitd started (pid={}, root={}, poll_ms={}); press Ctrl-C or run `orbit daemon stop --root {}` to stop",
            pid_info.pid,
            canonical.display(),
            pid_info.poll_ms,
            canonical.display()
        );
    }

    let cfg = LaneConfig {
        root: canonical.clone(),
        timeout_secs: opts.timeout_secs,
        trust_file: opts.trust_file,
        custom_transports: BTreeMap::new(),
    };

    const MAX_RETAINED_UNBOUNDED_REPORTS: usize = 64;
    let mut runtime = DaemonRuntime::new();
    let mut reports = Vec::new();
    let mut ticks: u64 = 0;
    let poll = Duration::from_millis(opts.poll_ms.max(25));

    loop {
        let report = if opts.max_ticks.is_some() {
            run_tick(&cfg).await?
        } else {
            runtime.run_tick_nonblocking(&cfg).await?
        };
        if opts.max_ticks.is_none() && reports.len() >= MAX_RETAINED_UNBOUNDED_REPORTS {
            reports.remove(0);
        }
        reports.push(report);
        ticks += 1;
        if let Some(limit) = opts.max_ticks
            && ticks >= limit
        {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(poll) => {}
            _ = tokio::signal::ctrl_c() => {
                break;
            }
        }
    }

    runtime.shutdown().await;
    let _ = EffectJournal::remove_pid_file(&canonical);
    Ok(reports)
}

/// Request a running local `orbitd` process to stop cleanly.
pub fn stop_daemon(root: &Path) -> Result<serde_json::Value, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let Some(info) = EffectJournal::read_pid_file(&canonical)? else {
        return Ok(serde_json::json!({
            "stopped": false,
            "reason": "not_running",
            "root": canonical.display().to_string(),
        }));
    };
    let liveness = evaluate_pid_liveness(Some(info.pid), Some(&info.host));
    if liveness != LivenessState::Live {
        let _ = EffectJournal::remove_pid_file(&canonical);
        return Ok(serde_json::json!({
            "stopped": false,
            "reason": "stale_pid_cleaned",
            "pid": info.pid,
            "liveness": liveness.as_str(),
        }));
    }

    #[cfg(unix)]
    {
        let status = std::process::Command::new("kill")
            .arg("-TERM")
            .arg(info.pid.to_string())
            .status()?;
        let _ = EffectJournal::remove_pid_file(&canonical);
        Ok(serde_json::json!({
            "stopped": status.success(),
            "pid": info.pid,
            "signal": "SIGTERM",
        }))
    }
    #[cfg(not(unix))]
    {
        Err(OrbitError::invalid(
            "orbit daemon stop is only supported on Unix hosts",
        ))
    }
}
