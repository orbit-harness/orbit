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
//!    post-submit capture verifying the prompt left the input box (at most ONE retry `Enter`,
//!    never re-typing the prompt text).

use std::time::Duration;

use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;

use crate::transport::osc::{
    has_tui_busy_indicator, has_unsent_draft, normalize_screen_for_stability,
    parse_osc_prompt_state, prompt_contains_unsent_text,
};
use crate::transport::{
    BackendProbe, BoxFuture, DeliveryReceipt, DeliveryStatus, ReadinessReport, ReadinessState,
    SeatCandidate, SeatModel, TransportConfig, WakeContext, WakeTransport, WatchTarget,
    truncate_single_line,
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
}

const TMUX_META_FORMAT: &str = "#{pane_dead}|#{pane_in_mode}|#{pane_current_command}|#{pane_pid}|#{pane_current_path}|#{session_name}|#{window_index}";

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
    })
}

/// Returns true when the seat's declared harness is a known interactive agent CLI
/// (meaning dropping back to a bare shell like `zsh` or `bash` indicates the agent exited).
pub fn is_known_agent_harness(harness: Option<&str>) -> bool {
    let Some(h) = harness.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    matches!(
        h.to_ascii_lowercase().as_str(),
        "pi" | "antigravity"
            | "agy"
            | "claude"
            | "claude-code"
            | "codex"
            | "gemini"
            | "opencode"
            | "cursor"
            | "goose"
            | "amp"
            | "cline"
            | "kimi-code"
            | "qwen-code"
    )
}

/// Returns true when `pane_current_command` is a bare interactive shell rather than an agent.
pub fn is_bare_shell_command(cmd: &str) -> bool {
    let base = cmd
        .trim()
        .trim_start_matches('-')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh" | "csh" | "tcsh" | "nu" | "pwsh"
    )
}

fn resolve_tmux_bin(cfg: Option<&TransportConfig>) -> String {
    if let Ok(env_bin) = std::env::var("ORBIT_TMUX_BIN")
        && !env_bin.trim().is_empty()
    {
        return env_bin;
    }
    if let Some(c) = cfg
        && let Some(bin) = c.tmux_bin.as_deref().filter(|s| !s.trim().is_empty())
    {
        return bin.to_string();
    }
    "tmux".to_string()
}

fn env_ms(var: &str, default_ms: u64, max_ms: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default_ms)
        .min(max_ms)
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
            let fmt = "#{pane_id}|#{pane_pid}|#{pane_current_command}|#{pane_current_path}|#{session_name}|#{window_index}";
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
            let Some(pane) = ctx
                .session
                .handle
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            else {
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
            let tmux_timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 15.0));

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
                if m.pane_in_mode {
                    return ReadinessReport {
                        state: ReadinessState::Deferred,
                        detail: format!(
                            "draft_wait deferred tmux injection on pane {pane} (tmux_copy_mode=true)"
                        ),
                        payload: Some(json!({ "pane": pane, "tmux_copy_mode": true, "meta": m })),
                    };
                }
                if is_known_agent_harness(ctx.session.harness.as_deref())
                    && is_bare_shell_command(&m.current_command)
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
            }

            // 2. Capture visible pane & run Layer 1 + Layer 2 OSC / TUI heuristics
            let capture = match run_tmux_with_timeout(
                &tmux_bin,
                &["capture-pane", "-p", "-e", "-t", pane],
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

            let osc = parse_osc_prompt_state(&capture);
            let draft_detected = osc.draft_non_empty || has_unsent_draft(&capture);
            let busy_detected = osc.is_busy_or_blocked() || has_tui_busy_indicator(&capture);
            if draft_detected || busy_detected {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: format!(
                        "draft_wait deferred tmux injection on pane {pane} (draft_non_empty={draft_detected}, busy={busy_detected})"
                    ),
                    payload: Some(json!({
                        "pane": pane,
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
            if !osc.saw_ready_signal && stability_ms > 0 {
                let first_norm = normalize_screen_for_stability(&capture);
                tokio::time::sleep(Duration::from_millis(stability_ms)).await;
                if let Ok(out2) = run_tmux_with_timeout(
                    &tmux_bin,
                    &["capture-pane", "-p", "-e", "-t", pane],
                    tmux_timeout,
                )
                .await
                    && out2.status.success()
                {
                    let capture2 = String::from_utf8_lossy(&out2.stdout).to_string();
                    let osc2 = parse_osc_prompt_state(&capture2);
                    let draft2 = osc2.draft_non_empty || has_unsent_draft(&capture2);
                    let busy2 = osc2.is_busy_or_blocked() || has_tui_busy_indicator(&capture2);
                    let second_norm = normalize_screen_for_stability(&capture2);
                    if draft2 || busy2 || second_norm != first_norm {
                        let streaming = second_norm != first_norm;
                        return ReadinessReport {
                            state: ReadinessState::Deferred,
                            detail: format!(
                                "draft_wait deferred tmux injection on pane {pane} (pane_streaming={streaming}, draft_non_empty={draft2}, busy={busy2})"
                            ),
                            payload: Some(json!({
                                "pane": pane,
                                "pane_streaming": streaming,
                                "draft_non_empty": draft2,
                                "busy": busy2,
                                "osc": osc2,
                                "meta": meta,
                            })),
                        };
                    }
                }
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
            match readiness.state {
                ReadinessState::Ready => self.deliver_verified(ctx, readiness).await,
                ReadinessState::Deferred => DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::DraftWaitDeferred,
                    detail: readiness.detail,
                    response_payload: readiness.payload,
                },
                ReadinessState::FailedClosed { reason } => DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::FailedClosed {
                        reason,
                        detail: readiness.detail.clone(),
                    },
                    detail: readiness.detail,
                    response_payload: readiness.payload,
                },
            }
        })
    }

    fn deliver_verified<'a>(
        &'a self,
        ctx: &'a WakeContext,
        readiness: ReadinessReport,
    ) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(pane) = ctx
                .session
                .handle
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            else {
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
            let tmux_timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 15.0));
            let submit_delay_ms = env_ms("ORBIT_TMUX_SUBMIT_DELAY_MS", 150, 2000);
            let verify_delay_ms = env_ms("ORBIT_TMUX_VERIFY_DELAY_MS", 250, 2000);

            // Defense-in-depth: keep tmux literal keystrokes single-line and bounded well
            // below OS PTY canonical input limits (~1024 bytes on macOS).
            let safe_prompt = truncate_single_line(&ctx.prompt_text, 280);
            let send_literal = run_tmux_with_timeout(
                &tmux_bin,
                &["send-keys", "-t", pane, "-l", &safe_prompt],
                tmux_timeout,
            )
            .await;
            let send_enter = match send_literal {
                Ok(out) if out.status.success() => {
                    if submit_delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(submit_delay_ms)).await;
                    }
                    run_tmux_with_timeout(
                        &tmux_bin,
                        &["send-keys", "-t", pane, "Enter"],
                        tmux_timeout,
                    )
                    .await
                }
                Ok(out) => {
                    return DeliveryReceipt {
                        transport: TransportKind::TmuxPane,
                        status: DeliveryStatus::TransportError(format!(
                            "tmux send-keys literal failed: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        )),
                        detail: "send-keys literal failed".to_string(),
                        response_payload: None,
                    };
                }
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::TmuxPane,
                        status: DeliveryStatus::TransportError(e.clone()),
                        detail: e,
                        response_payload: None,
                    };
                }
            };

            match send_enter {
                Ok(out) if out.status.success() => {}
                Ok(out) => {
                    return DeliveryReceipt {
                        transport: TransportKind::TmuxPane,
                        status: DeliveryStatus::TransportError(format!(
                            "tmux send-keys Enter failed: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        )),
                        detail: "send-keys Enter failed".to_string(),
                        response_payload: None,
                    };
                }
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::TmuxPane,
                        status: DeliveryStatus::TransportError(e.clone()),
                        detail: e,
                        response_payload: None,
                    };
                }
            }

            // Post-submit verification + single-retry Enter guard (never re-type prompt text!).
            let mut enter_retried = false;
            if verify_delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(verify_delay_ms)).await;
                let wake_prefix = format!("[Orbit wake task={}", ctx.task_id);
                if let Ok(after) = run_tmux_with_timeout(
                    &tmux_bin,
                    &["capture-pane", "-p", "-e", "-t", pane],
                    tmux_timeout,
                )
                .await
                    && after.status.success()
                {
                    let after_text = String::from_utf8_lossy(&after.stdout);
                    if prompt_contains_unsent_text(&after_text, &wake_prefix) {
                        let _ = run_tmux_with_timeout(
                            &tmux_bin,
                            &["send-keys", "-t", pane, "Enter"],
                            tmux_timeout,
                        )
                        .await;
                        enter_retried = true;
                    }
                }
            }

            let mut payload = readiness.payload.unwrap_or_else(|| json!({ "pane": pane }));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("enter_retried".to_string(), json!(enter_retried));
            }
            DeliveryReceipt {
                transport: TransportKind::TmuxPane,
                status: DeliveryStatus::Delivered,
                detail: if enter_retried {
                    format!(
                        "tmux pane {pane} verified clean draft_wait and injected wake prompt (retried Enter once)"
                    )
                } else {
                    format!("tmux pane {pane} verified clean draft_wait and injected wake prompt")
                },
                response_payload: Some(payload),
            }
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
    fn parses_tmux_meta_and_bare_shell_guards() {
        let meta =
            parse_tmux_pane_meta("0|1|zsh|474|/Users/demo/repo|orbit|1\n").expect("valid meta");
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
