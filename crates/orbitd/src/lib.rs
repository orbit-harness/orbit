//! `orbitd` — optional always-on wake daemon for Orbit (RFC 0002 §2.3 & §3 Slice 3).
//!
//! Architecture invariants:
//! - `orbit-core` remains 100% pure-Rust sync; all async runtime (`tokio`), PTY
//!   management (`portable-pty`), subprocess transports, and hook execution live
//!   strictly inside `crates/orbitd`.
//! - Zero-daemon `manual` mode remains the default: `orbitd` dispatches wakes when
//!   a task is in `always_on` mode (`trust.json` has been sunset; git-tracked `.orbit/hooks/*`
//!   and repo-local executable/socket overrides are refused).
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
    V5_PID_REL, infer_defer_reason,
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
    ExternalCardTransport, HERDR_MIN_PROTOCOL, HarnessInputProfile, HerdrPaneInfo, HerdrPaneMeta,
    HerdrPaneTarget, HerdrPaneTransport, HerdrProcessEntry, HerdrProcessInfo, HerdrScrollInfo,
    NativeTermdTransport, OSC_7501_CAPABILITY_REPLY, OSC_7501_MAX_RECORDS, OSC_7501_MAX_SEQ_BYTES,
    OrbitPtyTransport, Osc7501BlockedKind, Osc7501Record, Osc7501State, OscPromptState,
    PiRpcTransport, PtySession, REX_MIN_API_REVISION, ReadinessReport, ReadinessState,
    RexBlockMeta, RexBlockTarget, RexBlockTransport, RexInputMode, RexProcessEntry, RexProcessInfo,
    RexProgramStatusOwner, RexProgramStatusRecord, RexProgramStatusResponse,
    SCROLLBACK_POLICY_GUIDANCE, SEAT_MODEL_BOUNDARY_NOTE, SeatCandidate, SeatModel, TmuxPaneMeta,
    TmuxPaneTransport, TransportConfig, TransportDoctorEntry, TransportDoctorReport, WakeContext,
    WakeTransport, WatchClientRole, WatchTarget, diagnose_transports, format_herdr_handle,
    format_rex_handle, harness_input_profile, has_interactive_modal_prompt, has_tui_busy_indicator,
    has_unsent_draft, has_unsent_draft_for_harness, parse_herdr_handle, parse_osc_prompt_state,
    parse_rex_handle, parse_termd_handle, query_herdr_pane_meta_sync, query_rex_block_meta_sync,
    query_tmux_pane_meta_sync, resolve_termd_socket, resolve_watch_target, seat_model_for,
    tail_capture_lines,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeferredWakeSummary {
    pub ticket_id: String,
    pub task_id: String,
    pub target_role: String,
    pub transport: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_since_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_retry_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consecutive_defers: Option<u32>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatusReport {
    pub root: String,
    pub running: bool,
    pub liveness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid_info: Option<DaemonPidInfo>,
    pub effect_counts: BTreeMap<String, usize>,
    pub pending_inbox_by_role: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inbox_errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred_wakes: Vec<DeferredWakeSummary>,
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
    let mut inbox_errors: Vec<String> = Vec::new();
    for role in ROLE_LANES {
        match ro.read_inbox(role) {
            Ok(msgs) => {
                let pending = msgs
                    .iter()
                    .filter(|m| {
                        m.kind == "wake" && !EffectJournal::is_ticket_terminal(&latest, &m.id)
                    })
                    .count();
                pending_inbox_by_role.insert((*role).to_string(), pending);
            }
            Err(e) => {
                inbox_errors.push(format!("{role}: {e}"));
                pending_inbox_by_role.insert((*role).to_string(), 0);
            }
        }
    }

    let active_task_ids: std::collections::HashSet<String> = ro
        .list_tasks(false)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| !t.state.is_terminal())
        .map(|t| t.task_id)
        .collect();
    let mut deferred_wakes: Vec<DeferredWakeSummary> = latest
        .values()
        .filter(|rec| {
            rec.status == EffectStatus::Deferred && active_task_ids.contains(&rec.task_id)
        })
        .map(|rec| DeferredWakeSummary {
            ticket_id: rec.ticket_id.clone(),
            task_id: rec.task_id.clone(),
            target_role: rec.target_role.clone(),
            transport: rec.transport.clone(),
            reason: rec
                .defer_reason
                .clone()
                .unwrap_or_else(|| infer_defer_reason(&rec.detail, None)),
            deferred_since_ms: rec.deferred_since_ms,
            next_retry_at_ms: rec.next_retry_at_ms,
            consecutive_defers: rec.consecutive_defers,
            detail: rec.detail.clone(),
        })
        .collect();
    deferred_wakes.sort_by(|a, b| {
        a.task_id
            .cmp(&b.task_id)
            .then_with(|| a.target_role.cmp(&b.target_role))
            .then_with(|| a.ticket_id.cmp(&b.ticket_id))
    });

    Ok(DaemonStatusReport {
        root: canonical.display().to_string(),
        running,
        liveness: liveness.as_str().to_string(),
        pid_info,
        effect_counts,
        pending_inbox_by_role,
        inbox_errors,
        deferred_wakes,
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

fn daemon_stop_sentinel(canonical: &Path, pid: u32) -> PathBuf {
    canonical
        .join(".orbit")
        .join("daemon")
        .join(format!("stop.{pid}"))
}

/// Run the `orbitd` async polling loop (bounded when `max_ticks` is `Some`, or until Ctrl-C / stop sentinel).
pub async fn run_daemon_loop(opts: DaemonLoopOptions) -> Result<Vec<TickReport>, OrbitError> {
    let canonical = validate_canonical_root(&opts.root)?;
    let pid_info = DaemonPidInfo {
        pid: std::process::id(),
        host: orbit_core::v5::local_hostname().unwrap_or_else(|| "localhost".to_string()),
        started_at: now_board_timestamp(),
        poll_ms: opts.poll_ms.max(25),
        version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let stop_sentinel = daemon_stop_sentinel(&canonical, pid_info.pid);
    let _ = std::fs::remove_file(&stop_sentinel);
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
        if stop_sentinel.exists() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(poll) => {
                if stop_sentinel.exists() {
                    break;
                }
            }
            _ = tokio::signal::ctrl_c() => {
                break;
            }
        }
    }

    runtime.shutdown().await;
    let _ = std::fs::remove_file(&stop_sentinel);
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
    #[cfg(windows)]
    {
        // Stage 1: request graceful shutdown via stop sentinel so `run_daemon_loop` runs `runtime.shutdown()`.
        let sentinel = daemon_stop_sentinel(&canonical, info.pid);
        if let Some(parent) = sentinel.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&sentinel, format!("{}\n", info.pid));
        let deadline = std::time::Instant::now() + Duration::from_millis(1500);
        let mut exited_gracefully = false;
        while std::time::Instant::now() < deadline {
            if evaluate_pid_liveness(Some(info.pid), Some(&info.host)) == LivenessState::Exited {
                exited_gracefully = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        if exited_gracefully {
            let _ = std::fs::remove_file(&sentinel);
            let _ = EffectJournal::remove_pid_file(&canonical);
            return Ok(serde_json::json!({
                "stopped": true,
                "pid": info.pid,
                "signal": "graceful_sentinel",
            }));
        }

        // Stage 2: bounded fallback via Win32 `TerminateProcess` if the daemon did not exit in time.
        const PROCESS_TERMINATE: u32 = 0x0001;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> *mut std::ffi::c_void;
            fn TerminateProcess(h_process: *mut std::ffi::c_void, u_exit_code: u32) -> i32;
            fn WaitForSingleObject(h_handle: *mut std::ffi::c_void, dw_milliseconds: u32) -> u32;
            fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
        }

        // SAFETY: Terminating the verified local `orbitd` PID after graceful stop timed out.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, info.pid) };
        let terminated = if !handle.is_null() {
            // SAFETY: `handle` is non-null from `OpenProcess`.
            let ok = unsafe { TerminateProcess(handle, 0) } != 0;
            if ok {
                // SAFETY: Wait briefly for OS process cleanup before releasing handle.
                unsafe { WaitForSingleObject(handle, 1000) };
            }
            // SAFETY: `handle` is closed exactly once.
            unsafe { CloseHandle(handle) };
            ok
        } else {
            evaluate_pid_liveness(Some(info.pid), Some(&info.host)) == LivenessState::Exited
        };
        let _ = std::fs::remove_file(&sentinel);
        let _ = EffectJournal::remove_pid_file(&canonical);
        Ok(serde_json::json!({
            "stopped": terminated,
            "pid": info.pid,
            "signal": "TerminateProcess",
        }))
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        Err(OrbitError::invalid(
            "orbit daemon stop is not supported on this platform",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "orbitd-lib-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn daemon_status_surfaces_inbox_errors_and_omits_when_healthy() {
        let root = temp_root("status-inbox");
        let healthy = daemon_status(&root).unwrap();
        assert!(healthy.inbox_errors.is_empty());
        let healthy_json = serde_json::to_value(&healthy).unwrap();
        assert!(
            healthy_json.get("inbox_errors").is_none(),
            "healthy daemon status JSON must omit inbox_errors: {healthy_json}"
        );

        let inbox_dir = root.join(".orbit/inbox");
        fs::create_dir_all(&inbox_dir).unwrap();
        let oversized = inbox_dir.join("executor.jsonl");
        let f = fs::File::create(&oversized).unwrap();
        f.set_len(33 * 1024 * 1024).unwrap();
        drop(f);

        let status = daemon_status(&root).unwrap();
        assert_eq!(status.inbox_errors.len(), 1, "{:?}", status.inbox_errors);
        assert!(
            status.inbox_errors[0].starts_with("executor: "),
            "unexpected inbox_errors: {:?}",
            status.inbox_errors
        );
        assert!(status.inbox_errors[0].contains("maximum safe size"));
        assert_eq!(status.pending_inbox_by_role.get("executor"), Some(&0));
        let status_json = serde_json::to_value(&status).unwrap();
        assert!(
            status_json["inbox_errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e.as_str().unwrap_or("").starts_with("executor: "))
        );
        let _ = fs::remove_dir_all(&root);
    }
}
