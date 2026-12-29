//! Shared terminal readiness & verified-delivery helpers for interactive terminal wake
//! transports (`tmux_pane`, `herdr_pane`, `rex_block`) (RFC 0006 PR 5).
//!
//! Each backend keeps its own IPC/CLI metadata probes and payload keys; this module unifies
//! the identical 5-layer screen-signal evaluation, 2-sample stability comparison, and
//! send/verify-Enter flow while preserving every wake delay, payload key, and rejection detail.

use std::future::Future;
use std::time::Duration;

use orbit_core::v5::acp_catalog::is_known_harness_id;
use serde_json::Value;

use crate::transport::osc::{
    OscPromptState, has_interactive_modal_prompt, has_tui_busy_indicator,
    has_unsent_draft_for_harness, normalize_screen_for_stability, parse_osc_prompt_state,
    prompt_contains_unsent_text,
};
use crate::transport::{
    DeliveryReceipt, DeliveryStatus, ReadinessReport, ReadinessState, TransportKind,
    truncate_single_line,
};

/// Returns true when the seat's declared harness is a known interactive agent CLI
/// (meaning dropping back to a bare shell like `zsh` or `bash` indicates the agent exited).
pub fn is_known_agent_harness(harness: Option<&str>) -> bool {
    let Some(h) = harness.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    is_known_harness_id(h)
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

/// Read a bounded millisecond delay/duration override from an environment variable.
pub fn env_ms(var: &str, default_ms: u64, max_ms: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default_ms)
        .min(max_ms)
}

/// Five-layer screen-text readiness signals (OSC 7501/7577 + interactive modal + draft + TUI busy).
#[derive(Debug, Clone)]
pub struct ScreenSignals {
    pub osc: OscPromptState,
    pub modal: bool,
    pub draft: bool,
    pub busy: bool,
}

impl ScreenSignals {
    pub fn any_blocking(&self) -> bool {
        self.modal || self.draft || self.busy
    }
}

/// Evaluate Layer 1/2 screen signals from a captured pane/screen text using the seat harness.
pub fn evaluate_screen_signals(text: &str, harness: Option<&str>) -> ScreenSignals {
    let osc = parse_osc_prompt_state(text);
    let modal = has_interactive_modal_prompt(text);
    let draft = osc.draft_non_empty
        || (!osc.has_explicit_empty_draft() && has_unsent_draft_for_harness(text, harness));
    let busy = osc.is_busy_or_blocked() || has_tui_busy_indicator(text);
    ScreenSignals {
        osc,
        modal,
        draft,
        busy,
    }
}

/// Result of the 2-sample screen-stability comparison when a wake must stay deferred.
#[derive(Debug, Clone)]
pub struct StabilityDeferral {
    pub streaming: bool,
    pub signals: ScreenSignals,
}

/// Layer 3/4/5: 2-sample screen stability check. Sleeps `stability_ms`, re-captures via
/// `recapture`, and returns `Some(StabilityDeferral)` when the second sample still shows
/// blocking signals or its normalized screen differs from the first sample.
pub async fn check_screen_stability<F, Fut>(
    first_text: &str,
    harness: Option<&str>,
    stability_ms: u64,
    recapture: F,
) -> Option<StabilityDeferral>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Option<String>>,
{
    let first_norm = normalize_screen_for_stability(first_text);
    tokio::time::sleep(Duration::from_millis(stability_ms)).await;
    let second_text = recapture().await?;
    let signals = evaluate_screen_signals(&second_text, harness);
    let second_norm = normalize_screen_for_stability(&second_text);
    let streaming = second_norm != first_norm;
    if signals.any_blocking() || streaming {
        Some(StabilityDeferral { streaming, signals })
    } else {
        None
    }
}

/// Format the standard Layer 1/2 deferral detail string (unchanged per-backend wording).
pub fn deferred_detail(backend: &str, label: &str, signals: &ScreenSignals) -> String {
    format!(
        "draft_wait deferred {backend} injection on {label} (modal_prompt={}, draft_non_empty={}, busy={})",
        signals.modal, signals.draft, signals.busy
    )
}

/// Format the standard stability-check deferral detail string (unchanged wording).
pub fn stability_deferred_detail(
    backend: &str,
    label: &str,
    deferral: &StabilityDeferral,
) -> String {
    format!(
        "draft_wait deferred {backend} injection on {label} (pane_streaming={}, modal_prompt={}, draft_non_empty={}, busy={})",
        deferral.streaming, deferral.signals.modal, deferral.signals.draft, deferral.signals.busy
    )
}

/// Convert a non-Ready readiness report into the backend's `DeliveryReceipt`.
pub fn unready_receipt(transport: TransportKind, readiness: ReadinessReport) -> DeliveryReceipt {
    match readiness.state {
        ReadinessState::Ready => DeliveryReceipt {
            transport,
            status: DeliveryStatus::Delivered,
            detail: readiness.detail,
            response_payload: readiness.payload,
        },
        ReadinessState::Deferred => DeliveryReceipt {
            transport,
            status: DeliveryStatus::DraftWaitDeferred,
            detail: readiness.detail,
            response_payload: readiness.payload,
        },
        ReadinessState::FailedClosed { reason } => DeliveryReceipt {
            transport,
            status: DeliveryStatus::FailedClosed {
                reason,
                detail: readiness.detail.clone(),
            },
            detail: readiness.detail,
            response_payload: readiness.payload,
        },
    }
}

/// Outcome of a backend send/write invocation.
pub enum SendOutcome {
    Ok,
    NonZero(String),
    SpawnErr(String),
}

impl SendOutcome {
    pub fn from_result(result: Result<std::process::Output, String>) -> Self {
        match result {
            Ok(out) if out.status.success() => Self::Ok,
            Ok(out) => Self::NonZero(String::from_utf8_lossy(&out.stderr).trim().to_string()),
            Err(e) => Self::SpawnErr(e),
        }
    }
}

/// Backend-specific labels/error text for [`deliver_with_verify`].
pub struct VerifiedDeliverySpec<'a> {
    pub transport: TransportKind,
    pub label: String,
    pub literal_fail_prefix: &'a str,
    pub literal_fail_detail: &'a str,
    pub enter_fail_prefix: &'a str,
    pub enter_fail_detail: &'a str,
    pub submit_delay_ms: u64,
    pub verify_delay_ms: u64,
    pub default_payload: Value,
}

/// Shared verified delivery flow:
/// send literal prompt → optional submit settle delay → send Enter → optional verify delay →
/// capture once and retry Enter at most once if the wake prompt text is still unsent.
pub async fn deliver_with_verify<FS, FSFut, FE, FEFut, FC, FCFut>(
    spec: VerifiedDeliverySpec<'_>,
    prompt_text: &str,
    task_id: &str,
    readiness: ReadinessReport,
    send_literal: FS,
    mut send_enter: FE,
    verify_capture: FC,
) -> DeliveryReceipt
where
    FS: FnOnce(String) -> FSFut,
    FSFut: Future<Output = SendOutcome>,
    FE: FnMut() -> FEFut,
    FEFut: Future<Output = SendOutcome>,
    FC: FnOnce() -> FCFut,
    FCFut: Future<Output = Option<String>>,
{
    let safe_prompt = truncate_single_line(prompt_text, 280);
    match send_literal(safe_prompt).await {
        SendOutcome::Ok => {}
        SendOutcome::NonZero(stderr) => {
            return DeliveryReceipt {
                transport: spec.transport,
                status: DeliveryStatus::TransportError(format!(
                    "{}: {stderr}",
                    spec.literal_fail_prefix
                )),
                detail: spec.literal_fail_detail.to_string(),
                response_payload: None,
            };
        }
        SendOutcome::SpawnErr(e) => {
            return DeliveryReceipt {
                transport: spec.transport,
                status: DeliveryStatus::TransportError(e.clone()),
                detail: e,
                response_payload: None,
            };
        }
    }

    if spec.submit_delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(spec.submit_delay_ms)).await;
    }

    match send_enter().await {
        SendOutcome::Ok => {}
        SendOutcome::NonZero(stderr) => {
            return DeliveryReceipt {
                transport: spec.transport,
                status: DeliveryStatus::TransportError(format!(
                    "{}: {stderr}",
                    spec.enter_fail_prefix
                )),
                detail: spec.enter_fail_detail.to_string(),
                response_payload: None,
            };
        }
        SendOutcome::SpawnErr(e) => {
            return DeliveryReceipt {
                transport: spec.transport,
                status: DeliveryStatus::TransportError(e.clone()),
                detail: e,
                response_payload: None,
            };
        }
    }

    // Post-submit verification + single-retry Enter guard (never re-type prompt text!).
    let mut enter_retried = false;
    if spec.verify_delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(spec.verify_delay_ms)).await;
        let wake_prefix = format!("[Orbit wake task={task_id}");
        if let Some(after_text) = verify_capture().await
            && prompt_contains_unsent_text(&after_text, &wake_prefix)
        {
            let _ = send_enter().await;
            enter_retried = true;
        }
    }

    let mut payload = readiness.payload.unwrap_or(spec.default_payload);
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "enter_retried".to_string(),
            serde_json::json!(enter_retried),
        );
    }
    DeliveryReceipt {
        transport: spec.transport,
        status: DeliveryStatus::Delivered,
        detail: if enter_retried {
            format!(
                "{} verified clean draft_wait and injected wake prompt (retried Enter once)",
                spec.label
            )
        } else {
            format!(
                "{} verified clean draft_wait and injected wake prompt",
                spec.label
            )
        },
        response_payload: Some(payload),
    }
}
