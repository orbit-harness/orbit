//! Tier 2A: Hardened `tmux` pane wake transport (`tmux_pane`).
//!
//! Safety layers:
//! 1. Single-call `tmux display-message` metadata preflight (`pane_dead`, `pane_in_mode`
//!    copy-mode defer, and bare-shell `seat_agent_exited` fail-closed guard when a known
//!    agent harness exits back to `zsh`/`bash`/`sh`/`fish`).
//! 2. Multi-layer `draft_wait` & busy check: OSC 7501 rev 0.4 (`working`/`blocked`) +
//!    OSC 7577 (`draft=1`) + harness-aware TUI parsing (`pi`, `agy`, `claude`, `codex`) +
//!    2-sample screen stability check when no explicit OSC settled signal is present.
//! 3. Reliable submit: bounded single-line `send-keys -l`, settle delay, `Enter`, plus
//!    post-submit capture verifying the prompt left the input box (at most two verified retries of `Enter`,
//!    never re-typing the prompt text).

use std::time::Duration;

use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;

use crate::transport::terminal_common::{
    ScreenSignals, SendOutcome, StabilityDeferral, VerifiedDeliverySpec, check_screen_stability,
    deferred_detail, deliver_with_verify, env_ms, evaluate_screen_signals,
    stability_deferred_detail, unready_receipt,
};
pub use crate::transport::terminal_common::{is_bare_shell_command, is_known_agent_harness};
use crate::transport::{
    BackendProbe, BoxFuture, DeliveryReceipt, DeliveryStatus, ReadinessReport, ReadinessState,
    SeatCandidate, SeatModel, TransportConfig, WakeContext, WakeTransport, WatchTarget,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TmuxPaneMeta {
    pub pane_dead: bool,
    pub pane_in_mode: bool,
    pub current_command: String,
    pub pane_pid: Option<u32>,
    pub current_path: Option<String>,
    pub session_name: Option<String>,
    pub window_index: Option<String>,
    pub pane_width: Option<u16>,
    pub pane_height: Option<u16>,
}

const TMUX_META_FORMAT: &str = "#{pane_dead}|#{pane_in_mode}|#{pane_current_command}|#{pane_pid}|#{pane_current_path}|#{session_name}|#{window_index}|#{pane_width}|#{pane_height}";

pub fn parse_tmux_pane_meta(raw: &str) -> Option<TmuxPaneMeta> {
    let line = raw.lines().next()?.trim();
    let parts: Vec<&str> = line.split('|').collect();
    if parts.len() < 7 {
        return None;
    }
    let pane_dead = parts[0].trim() == "1";
    let pane_in_mode = parts[1].trim() == "1";
    let current_command = parts[2].trim().to_string();
    let pane_pid = parts[3].trim().parse::<u32>().ok();
    let current_path = Some(parts[4].trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let session_name = Some(parts[5].trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let window_index = Some(parts[6].trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(TmuxPaneMeta {
        pane_dead,
        pane_in_mode,
        current_command,
        pane_pid,
        current_path,
        session_name,
        window_index,
        pane_width: parts.get(7).and_then(|s| s.trim().parse().ok()),
        pane_height: parts.get(8).and_then(|s| s.trim().parse().ok()),
    })
}

fn cramped_pane(
    meta: &TmuxPaneMeta,
    pane: &str,
    min_width: u16,
    min_height: u16,
) -> Option<ReadinessReport> {
    let (w, h) = (meta.pane_width?, meta.pane_height?);
    (w<min_width || h<min_height).then(||ReadinessReport{
        state:ReadinessState::Deferred,
        detail:format!("pane_too_small=true ({w}x{h} < {min_width}x{min_height}); enlarge/zoom pane or enable agent hooks"),
        payload:Some(json!({"pane":pane,"pane_too_small":true,"pane_width":w,"pane_height":h})),
    })
}

pub(crate) async fn watchdog_probe(
    handle: &str,
    harness: Option<&str>,
    working: bool,
    cfg: &TransportConfig,
) -> Option<String> {
    let meta =
        TmuxPaneTransport::query_meta(&resolve_tmux_bin(Some(cfg)), handle, Duration::from_secs(1))
            .await
            .ok()??;
    if meta.pane_dead {
        return Some("agent process exited".into());
    }
    let cmd = meta.current_command;
    (!working
        && is_bare_shell_command(&cmd)
        && meta
            .pane_pid
            .and_then(|pid| {
                crate::transport::terminal_common::find_descendant_agent_pid(pid, harness)
            })
            .is_none())
    .then(|| format!("pane returned to bare shell '{cmd}'"))
}

/// Probe a local tmux pane for a live foreground agent matching `harness` (for in-place
/// recovery when an agent is quit and reopened inside the same bound pane).
pub(crate) async fn live_agent_pid(
    handle: &str,
    harness: Option<&str>,
    cfg: &TransportConfig,
) -> Option<u32> {
    let meta =
        TmuxPaneTransport::query_meta(&resolve_tmux_bin(Some(cfg)), handle, Duration::from_secs(1))
            .await
            .ok()??;
    if meta.pane_dead {
        return None;
    }
    let pid = meta.pane_pid.filter(|&p| p > 0)?;
    crate::transport::terminal_common::find_descendant_agent_pid(pid, harness).or_else(|| {
        crate::transport::terminal_common::foreground_matches_harness(
            &[meta.current_command.as_str()],
            harness,
        )
        .then_some(pid)
    })
}
fn resolve_tmux_bin(cfg: Option<&TransportConfig>) -> String {
    if let Ok(env_bin) = std::env::var("ORBIT_TMUX_BIN")
        && !env_bin.trim().is_empty()
    {
        return env_bin.trim().to_string();
    }
    if let Some(c) = cfg
        && let Some(bin) = c.tmux_bin.as_deref().filter(|s| !s.trim().is_empty())
    {
        return bin.to_string();
    }
    "tmux".to_string()
}

async fn run_tmux_with_timeout(
    tmux_bin: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(tmux_bin);
    cmd.args(args).kill_on_drop(true);
    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("failed to run '{tmux_bin}': {e}")),
        Err(_) => Err(format!(
            "tmux {} timed out after {:.1}s",
            args.first().copied().unwrap_or(""),
            timeout.as_secs_f64()
        )),
    }
}

/// Synchronous tmux metadata query helper for CLI (`orbit bind` auto-detect & `orbit watch`).
pub fn query_tmux_pane_meta_sync(
    pane: &str,
    tmux_bin_override: Option<&str>,
) -> Option<TmuxPaneMeta> {
    let tmux_bin = tmux_bin_override
        .map(str::to_string)
        .or_else(|| {
            std::env::var("ORBIT_TMUX_BIN")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "tmux".to_string());
    let out = std::process::Command::new(tmux_bin)
        .args(["display-message", "-p", "-t", pane, TMUX_META_FORMAT])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_tmux_pane_meta(&String::from_utf8_lossy(&out.stdout))
}

/// Tier 2A: Hardened `tmux` pane wake transport.
pub struct TmuxPaneTransport;

impl TmuxPaneTransport {
    async fn query_meta(
        tmux_bin: &str,
        pane: &str,
        timeout: Duration,
    ) -> Result<Option<TmuxPaneMeta>, String> {
        let out = run_tmux_with_timeout(
            tmux_bin,
            &["display-message", "-p", "-t", pane, TMUX_META_FORMAT],
            timeout,
        )
        .await?;
        if !out.status.success() {
            // Legacy mocks may not implement `display-message`; let `capture-pane` be authoritative
            // for unreachable pane detection so existing test harnesses keep working cleanly.
            return Ok(None);
        }
        Ok(parse_tmux_pane_meta(&String::from_utf8_lossy(&out.stdout)))
    }
}

impl WakeTransport for TmuxPaneTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::TmuxPane
    }

    fn probe<'a>(&'a self, cfg: &'a TransportConfig) -> BoxFuture<'a, BackendProbe> {
        Box::pin(async move {
            let tmux_bin = resolve_tmux_bin(Some(cfg));
            let timeout = Duration::from_secs(2);
            let version = match run_tmux_with_timeout(&tmux_bin, &["-V"], timeout).await {
                Ok(out) if out.status.success() => {
                    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
                }
                Ok(out) => {
                    return BackendProbe {
                        transport: TransportKind::TmuxPane,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: false,
                        version: None,
                        detail: format!(
                            "tmux binary returned error: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        ),
                    };
                }
                Err(e) => {
                    return BackendProbe {
                        transport: TransportKind::TmuxPane,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: false,
                        version: None,
                        detail: e,
                    };
                }
            };
            let inside_tmux = std::env::var("TMUX_PANE")
                .ok()
                .is_some_and(|v| !v.trim().is_empty());
            let server_live = run_tmux_with_timeout(&tmux_bin, &["list-sessions"], timeout)
                .await
                .is_ok_and(|o| o.status.success());
            BackendProbe {
                transport: TransportKind::TmuxPane,
                seat_model: SeatModel::InteractiveTerminal,
                available: true,
                version,
                detail: if inside_tmux {
                    "Interactive Terminal seat — active inside tmux session".to_string()
                } else if server_live {
                    "Interactive Terminal seat — tmux installed and server live".to_string()
                } else {
                    "Interactive Terminal seat — tmux installed (no active server yet)".to_string()
                },
            }
        })
    }

    fn discover_seats<'a>(&'a self, cfg: &'a TransportConfig) -> BoxFuture<'a, Vec<SeatCandidate>> {
        Box::pin(async move {
            let tmux_bin = resolve_tmux_bin(Some(cfg));
            let timeout = Duration::from_secs(2);
            let current_pane = std::env::var("TMUX_PANE").ok();
            let fmt = "#{pane_id}|#{pane_pid}|#{pane_current_command}|#{pane_current_path}|#{session_name}|#{window_index}|#{pane_width}|#{pane_height}";
            let Ok(out) =
                run_tmux_with_timeout(&tmux_bin, &["list-panes", "-a", "-F", fmt], timeout).await
            else {
                return Vec::new();
            };
            if !out.status.success() {
                return Vec::new();
            }
            let mut candidates = Vec::new();
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let parts: Vec<&str> = line.split('|').collect();
                if parts.len() < 6 {
                    continue;
                }
                let pane_id = parts[0].trim().to_string();
                let pid = parts[1].trim().parse::<u32>().ok();
                let cmd = parts[2].trim();
                let cwd = Some(parts[3].trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let sess = parts[4].trim();
                let win = parts[5].trim();
                let is_current = current_pane.as_deref() == Some(pane_id.as_str());
                candidates.push(SeatCandidate {
                    transport: TransportKind::TmuxPane,
                    handle: pane_id.clone(),
                    pid,
                    cwd,
                    label: format!("{sess}:{win} ({pane_id}, {cmd})"),
                    is_current,
                });
            }
            candidates
        })
    }

    fn check_readiness<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, ReadinessReport> {
        Box::pin(async move {
            let Some(pane) = ctx.session.handle.as_deref().map(str::trim).filter(|s| {
                !s.is_empty()
                    && !s.starts_with('-')
                    && !s.chars().any(|c| c.is_whitespace() || c.is_control())
            }) else {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "tmux_pane_missing".to_string(),
                    },
                    detail: "tmux_pane seat has no pane handle (e.g. %42)".to_string(),
                    payload: None,
                };
            };
            let cfg = TransportConfig::for_root(Some(&ctx.root));
            let tmux_bin = resolve_tmux_bin(Some(&cfg));
            let tmux_timeout = crate::transport::safe_subprocess_timeout(ctx.timeout_secs);

            // 1. Metadata preflight (pane_dead, copy-mode, bare-shell agent-exited guard)
            let meta = match Self::query_meta(&tmux_bin, pane, tmux_timeout).await {
                Ok(m) => m,
                Err(e) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "tmux_unavailable".to_string(),
                        },
                        detail: e,
                        payload: None,
                    };
                }
            };
            if let Some(ref m) = meta {
                if m.pane_dead {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "seat_offline".to_string(),
                        },
                        detail: format!(
                            "tmux pane {pane} is dead (pane_dead=1); restart or rebind seat"
                        ),
                        payload: Some(json!({ "pane": pane, "meta": m })),
                    };
                }
                if is_known_agent_harness(ctx.session.harness.as_deref())
                    && is_bare_shell_command(&m.current_command)
                    && !crate::watchdog::has_fresh_authoritative_working(ctx)
                    && m.pane_pid
                        .and_then(|pid| {
                            crate::transport::terminal_common::find_descendant_agent_pid(
                                pid,
                                ctx.session.harness.as_deref(),
                            )
                        })
                        .is_none()
                {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "seat_agent_exited".to_string(),
                        },
                        detail: format!(
                            "tmux pane {pane} returned to bare shell '{}' (expected harness '{}'); refusing to inject wake prompt into shell",
                            m.current_command,
                            ctx.session.harness.as_deref().unwrap_or("agent")
                        ),
                        payload: Some(json!({ "pane": pane, "meta": m })),
                    };
                }
                if m.pane_in_mode {
                    return ReadinessReport {
                        state: ReadinessState::Deferred,
                        detail: format!(
                            "draft_wait deferred tmux injection on pane {pane} (tmux_copy_mode=true)"
                        ),
                        payload: Some(json!({ "pane": pane, "tmux_copy_mode": true, "meta": m })),
                    };
                }
            }
            if let Some(report) = crate::watchdog::readiness(ctx) {
                return report;
            }
            // Idle exempts only the size limit. A human can still be typing.
            if let Some(ref m) = meta
                && !crate::watchdog::has_fresh_authoritative_idle(ctx)
            {
                let limit = |key| std::env::var(key).ok().and_then(|v| v.parse::<u16>().ok());
                if let Some(report) = cramped_pane(
                    m,
                    pane,
                    limit("ORBIT_TMUX_MIN_WIDTH").unwrap_or(40),
                    limit("ORBIT_TMUX_MIN_HEIGHT").unwrap_or(8),
                ) {
                    return report;
                }
            }

            // 2. Capture visible pane & run Layer 1 + Layer 2 OSC / TUI heuristics
            let capture = match run_tmux_with_timeout(
                &tmux_bin,
                &["capture-pane", "-p", "-e", "-J", "-t", pane],
                tmux_timeout,
            )
            .await
            {
                Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).to_string(),
                Ok(out) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "tmux_pane_unreachable".to_string(),
                        },
                        detail: format!(
                            "tmux capture-pane failed for {pane}: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        ),
                        payload: None,
                    };
                }
                Err(e) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "tmux_unavailable".to_string(),
                        },
                        detail: e,
                        payload: None,
                    };
                }
            };

            let signals = evaluate_screen_signals(&capture, ctx.session.harness.as_deref());
            let ScreenSignals {
                osc,
                modal: modal_detected,
                draft: draft_detected,
                busy: busy_detected,
            } = signals;
            if modal_detected || draft_detected || busy_detected {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: deferred_detail(
                        "tmux",
                        &format!("pane {pane}"),
                        &ScreenSignals {
                            osc: osc.clone(),
                            modal: modal_detected,
                            draft: draft_detected,
                            busy: busy_detected,
                        },
                    ),
                    payload: Some(json!({
                        "pane": pane,
                        "modal_prompt": modal_detected,
                        "draft_non_empty": draft_detected,
                        "busy": busy_detected,
                        "osc": osc,
                        "meta": meta,
                    })),
                };
            }

            // 3. Layer 3: 2-sample screen stability check when no explicit OSC settled signal
            //    is present (prevents premature wakes while an agent streams output).
            let stability_ms = env_ms("ORBIT_TMUX_STABILITY_MS", 250, 2000);
            if !osc.saw_ready_signal
                && stability_ms > 0
                && let Some(deferral) = check_screen_stability(
                    &capture,
                    ctx.session.harness.as_deref(),
                    stability_ms,
                    || async {
                        run_tmux_with_timeout(
                            &tmux_bin,
                            &["capture-pane", "-p", "-e", "-J", "-t", pane],
                            tmux_timeout,
                        )
                        .await
                        .ok()
                        .filter(|out2| out2.status.success())
                        .map(|out2| String::from_utf8_lossy(&out2.stdout).to_string())
                    },
                )
                .await
            {
                let detail = stability_deferred_detail("tmux", &format!("pane {pane}"), &deferral);
                let StabilityDeferral {
                    streaming,
                    signals:
                        ScreenSignals {
                            osc: osc2,
                            modal: modal2,
                            draft: draft2,
                            busy: busy2,
                        },
                } = deferral;
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail,
                    payload: Some(json!({
                        "pane": pane,
                        "pane_streaming": streaming,
                        "modal_prompt": modal2,
                        "draft_non_empty": draft2,
                        "busy": busy2,
                        "osc": osc2,
                        "meta": meta,
                    })),
                };
            }

            ReadinessReport {
                state: ReadinessState::Ready,
                detail: format!("tmux pane {pane} ready for wake injection"),
                payload: Some(json!({ "pane": pane, "osc": osc, "meta": meta })),
            }
        })
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let readiness = self.check_readiness(ctx).await;
            if readiness.state == ReadinessState::Ready {
                self.deliver_verified(ctx, readiness).await
            } else {
                unready_receipt(TransportKind::TmuxPane, readiness)
            }
        })
    }

    fn deliver_verified<'a>(
        &'a self,
        ctx: &'a WakeContext,
        readiness: ReadinessReport,
    ) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(pane) = ctx.session.handle.as_deref().map(str::trim).filter(|s| {
                !s.is_empty()
                    && !s.starts_with('-')
                    && !s.chars().any(|c| c.is_whitespace() || c.is_control())
            }) else {
                return DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::FailedClosed {
                        reason: "tmux_pane_missing".to_string(),
                        detail: "tmux_pane seat has no pane handle (e.g. %42)".to_string(),
                    },
                    detail: "missing tmux pane handle".to_string(),
                    response_payload: None,
                };
            };
            let cfg = TransportConfig::for_root(Some(&ctx.root));
            let tmux_bin = resolve_tmux_bin(Some(&cfg));
            let tmux_timeout = crate::transport::safe_subprocess_timeout(ctx.timeout_secs);
            let codex =
                crate::transport::terminal_common::is_codex_harness(ctx.session.harness.as_deref());
            let submit_delay_ms = env_ms(
                "ORBIT_TMUX_SUBMIT_DELAY_MS",
                if codex { 300 } else { 150 },
                2000,
            );
            let verify_delay_ms = env_ms("ORBIT_TMUX_VERIFY_DELAY_MS", 250, 2000);
            let tmux_bin_ref = tmux_bin.as_str();
            let spec = VerifiedDeliverySpec {
                transport: TransportKind::TmuxPane,
                label: format!("tmux pane {pane}"),
                literal_fail_prefix: "tmux send-keys literal failed",
                literal_fail_detail: "send-keys literal failed",
                enter_fail_prefix: "tmux send-keys Enter failed",
                enter_fail_detail: "send-keys Enter failed",
                submit_delay_ms,
                verify_delay_ms,
                codex,
                default_payload: json!({ "pane": pane }),
            };
            deliver_with_verify(
                spec,
                &ctx.prompt_text,
                &ctx.task_id,
                readiness,
                |safe_prompt| async move {
                    SendOutcome::from_result(
                        run_tmux_with_timeout(
                            tmux_bin_ref,
                            &["send-keys", "-t", pane, "-l", &safe_prompt],
                            tmux_timeout,
                        )
                        .await,
                    )
                },
                || async {
                    SendOutcome::from_result(
                        run_tmux_with_timeout(
                            tmux_bin_ref,
                            &["send-keys", "-t", pane, "Enter"],
                            tmux_timeout,
                        )
                        .await,
                    )
                },
                || async {
                    run_tmux_with_timeout(
                        tmux_bin_ref,
                        &["capture-pane", "-p", "-e", "-J", "-t", pane],
                        tmux_timeout,
                    )
                    .await
                    .ok()
                    .filter(|after| after.status.success())
                    .map(|after| String::from_utf8_lossy(&after.stdout).to_string())
                },
            )
            .await
        })
    }

    fn watch_target(&self, seat: &SessionRecord, cfg: &TransportConfig) -> WatchTarget {
        let Some(pane) = seat
            .handle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return WatchTarget::NotSupported {
                reason: "tmux_pane seat has no pane handle (rebind via `orbit bind --transport tmux_pane`)".to_string(),
            };
        };
        let tmux_bin = resolve_tmux_bin(Some(cfg));
        let meta = query_tmux_pane_meta_sync(pane, Some(&tmux_bin));
        let inside_tmux = std::env::var("TMUX")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());

        if let Some(m) = meta
            && let Some(session) = m.session_name
        {
            let target_spec = match m.window_index.as_deref() {
                Some(win) => format!("{session}:{win}"),
                None => session.clone(),
            };
            if inside_tmux {
                return WatchTarget::ExternalCommand {
                    cmd: tmux_bin,
                    args: vec![
                        "switch-client".to_string(),
                        "-t".to_string(),
                        pane.to_string(),
                    ],
                    label: format!("Switch tmux client to {target_spec} ({pane})"),
                };
            }
            return WatchTarget::ExternalCommand {
                cmd: tmux_bin,
                args: vec![
                    "attach-session".to_string(),
                    "-t".to_string(),
                    session.clone(),
                ],
                label: format!("Attach tmux session {target_spec} ({pane})"),
            };
        }

        WatchTarget::ExternalCommand {
            cmd: tmux_bin,
            args: vec![
                "select-pane".to_string(),
                "-t".to_string(),
                pane.to_string(),
            ],
            label: format!("Focus tmux pane {pane}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cramped_dimensions_defer_before_draft_detection() {
        for (w, h) in [(30, 10), (80, 5), (40, 8)] {
            let meta = parse_tmux_pane_meta(&format!("0|0|pi|1|/tmp|s|0|{w}|{h}")).unwrap();
            assert_eq!((meta.pane_width, meta.pane_height), (Some(w), Some(h)));
            let report = cramped_pane(&meta, "%1", 40, 8);
            if w == 40 {
                assert!(report.is_none());
                continue;
            }
            let report = report.unwrap();
            assert!(matches!(report.state, ReadinessState::Deferred));
            assert_eq!(report.payload.unwrap()["pane_too_small"], true);
            assert!(!report.detail.contains("draft"));
        }
    }

    #[test]
    fn parses_tmux_meta_and_bare_shell_guards() {
        let meta =
            parse_tmux_pane_meta("0|1|zsh|474|/Users/demo/repo|orbit|1\n").expect("valid meta");
        assert_eq!((meta.pane_width, meta.pane_height), (None, None));
        assert!(!meta.pane_dead);
        assert!(meta.pane_in_mode);
        assert_eq!(meta.current_command, "zsh");
        assert_eq!(meta.pane_pid, Some(474));
        assert_eq!(meta.current_path.as_deref(), Some("/Users/demo/repo"));
        assert_eq!(meta.session_name.as_deref(), Some("orbit"));
        assert_eq!(meta.window_index.as_deref(), Some("1"));

        assert!(is_known_agent_harness(Some("pi")));
        assert!(is_known_agent_harness(Some("antigravity")));
        assert!(is_known_agent_harness(Some("claude-code")));
        assert!(!is_known_agent_harness(None));

        assert!(is_bare_shell_command("zsh"));
        assert!(is_bare_shell_command("-zsh"));
        assert!(is_bare_shell_command("/bin/bash"));
        assert!(!is_bare_shell_command("node"));
        assert!(!is_bare_shell_command("agy"));
    }
}
