//! Modular `WakeTransport` architecture and concrete backend implementations.
//!
//! **Frozen Core Trait Contract (RFC 0004 §5.1 — frozen prior to `crates/orbit-protocol`):**
//! - `WakeTransport::{kind, probe, discover_seats, check_readiness, deliver, deliver_verified, watch_target}`
//! - `WatchTarget::{NativeProtocolEndpoint, ExternalCommand, NotSupported}`
//! - `SeatModel::{InteractiveTerminal, HeadlessAcp, HeadlessRpc, ManualFallback}`
//! - All external transport drivers stay strictly inside `crates/orbitd/src/transport/`
//!   (NEVER inside `orbit-tui` or `orbit-app`).
//!
//! Backends:
//! - Tier 1  (Native): `NativeTermdTransport` (`native_termd.rs`, Interactive Terminal seat)
//! - Tier 1A (Headless RPC): `PiRpcTransport` (`pi_rpc.rs`)
//! - Tier 1B (Headless ACP): `AcpTransport` (`acp.rs`)
//! - Tier 2A (Interactive Terminal Multiplexers): `HerdrPaneTransport` (`herdr/`),
//!   `RexBlockTransport` (`rex/`), `TmuxPaneTransport` (`tmux.rs`)
//! - Tier 2B (Managed PTY): `OrbitPtyTransport` + `PtySession` (`orbit_pty.rs`)
//! - Tier 3  (Manual Fallback): `ColdResumeTransport` (`cold_resume.rs`) & `ExternalCardTransport` (`external_card.rs`)
//! - Telemetry: OSC 7501 rev 0.4 + OSC 7577 + harness-aware TUI heuristics (`osc.rs`)

pub mod acp;
pub mod cold_resume;
pub mod external_card;
pub mod herdr;
pub mod native_termd;
pub mod orbit_pty;
pub mod osc;
pub mod pi_rpc;
pub mod rex;
pub mod terminal_common;
pub mod tmux;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use orbit_core::install::{EffectiveTransportSettings, resolve_effective_transport_settings};
use orbit_core::v5::schema::{AcpPermissionPolicy, InboxMessage};
use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use acp::AcpTransport;
pub use cold_resume::ColdResumeTransport;
pub use external_card::ExternalCardTransport;
pub use herdr::{
    HERDR_MIN_PROTOCOL, HerdrPaneInfo, HerdrPaneMeta, HerdrPaneTarget, HerdrPaneTransport,
    HerdrProcessEntry, HerdrProcessInfo, HerdrScrollInfo, format_herdr_handle, parse_herdr_handle,
    query_herdr_pane_meta_sync,
};
pub use native_termd::{NativeTermdTransport, parse_termd_handle, resolve_termd_socket};
pub use orbit_pty::{OrbitPtyTransport, PtySession};
pub use osc::{
    HarnessInputProfile, OSC_7501_CAPABILITY_REPLY, OSC_7501_MAX_RECORDS, OSC_7501_MAX_SEQ_BYTES,
    Osc7501BlockedKind, Osc7501Record, Osc7501State, OscPromptState, harness_input_profile,
    has_interactive_modal_prompt, has_tui_busy_indicator, has_unsent_draft,
    has_unsent_draft_for_harness, normalize_screen_for_stability, parse_osc_prompt_state,
    prompt_contains_unsent_text, strip_ansi_sequences,
};
pub use pi_rpc::PiRpcTransport;
pub use rex::{
    REX_MIN_API_REVISION, RexBlockMeta, RexBlockTarget, RexBlockTransport, RexInputMode,
    RexProcessEntry, RexProcessInfo, RexProgramStatusOwner, RexProgramStatusRecord,
    RexProgramStatusResponse, format_rex_handle, parse_rex_handle, query_rex_block_meta_sync,
    tail_capture_lines,
};
pub use tmux::{
    TmuxPaneMeta, TmuxPaneTransport, is_bare_shell_command, is_known_agent_harness,
    parse_tmux_pane_meta, query_tmux_pane_meta_sync,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub use orbit_protocol::{SeatModel, WatchClientRole, WatchTarget};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransportConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termd_socket: Option<String>,
}

impl TransportConfig {
    pub fn for_root(root: Option<&Path>) -> Self {
        let eff = resolve_effective_transport_settings(root);
        Self::from_effective(&eff)
    }

    pub fn from_effective(settings: &EffectiveTransportSettings) -> Self {
        Self {
            tmux_bin: settings
                .backends
                .get("tmux_pane")
                .and_then(|b| b.bin.clone()),
            rex_bin: settings
                .backends
                .get("rex_block")
                .and_then(|b| b.bin.clone()),
            herdr_bin: settings
                .backends
                .get("herdr_pane")
                .and_then(|b| b.bin.clone()),
            termd_socket: settings
                .backends
                .get("native_termd")
                .and_then(|b| b.socket.clone()),
        }
    }
}

/// Fixed UX boundary copy distinguishing Interactive Terminal seats from Headless ACP seats.
pub const SEAT_MODEL_BOUNDARY_NOTE: &str = "Seat model boundary: Interactive Terminal seats (native_termd, herdr_pane, rex_block, tmux_pane) support live same-session window watching via `orbit watch`. Headless ACP seats (acp) run over stdio JSON-RPC and CANNOT attach a terminal window — monitor them in `orbit tui` Live tab or resume manually via the harness CLI.";

/// Unified scrollback / copy-mode policy note surfaced in `orbit transport doctor`.
pub const SCROLLBACK_POLICY_GUIDANCE: &str = "Scrollback / copy-mode policy: tmux_pane (pane_in_mode) and herdr_pane (scrolled_back) DEFER wakes until returned to bottom; rex_block keeps scrollback client-side (cannot observe server-side yet); native_termd keeps observer viewports non-disruptive without hijacking scroll or focus.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransportDoctorEntry {
    pub transport: TransportKind,
    pub seat_model: SeatModel,
    pub seat_model_label: String,
    pub enabled: bool,
    pub available: bool,
    pub selected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransportDoctorReport {
    pub configured_default: String,
    pub default_source: String,
    pub fallback_order: Vec<String>,
    pub fallback_source: String,
    pub selected_transport: String,
    pub selected_seat_model: SeatModel,
    pub selected_seat_model_label: String,
    pub selection_reason: String,
    pub seat_model_guidance: String,
    pub scrollback_guidance: String,
    pub entries: Vec<TransportDoctorEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendProbe {
    pub transport: TransportKind,
    pub seat_model: SeatModel,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SeatCandidate {
    pub transport: TransportKind,
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub label: String,
    pub is_current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessState {
    Ready,
    Deferred,
    FailedClosed { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadinessReport {
    pub state: ReadinessState,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct WakeContext {
    pub root: PathBuf,
    pub task_id: String,
    pub target_role: String,
    pub ticket: InboxMessage,
    pub session: SessionRecord,
    pub prompt_text: String,
    pub acp_permission_policy: AcpPermissionPolicy,
    pub restart_limit: u32,
    pub prior_cold_resumes: u32,
    pub timeout_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Delivered,
    DraftWaitDeferred,
    /// Wake text hit the PTY but submit was withheld (e.g. human input or modal during settle);
    /// terminal without opening a failure Decision Card and NEVER auto-retried.
    Aborted {
        reason: String,
        detail: String,
    },
    /// Partial/timed-out PTY write whose delivery outcome cannot be verified; records
    /// `EffectStatus::Unverifiable` + Human Gate Decision Card and NEVER auto-retried.
    Unverifiable {
        reason: String,
        detail: String,
    },
    FailedClosed {
        reason: String,
        detail: String,
    },
    TransportError(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryReceipt {
    pub transport: TransportKind,
    pub status: DeliveryStatus,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_payload: Option<Value>,
}

pub trait WakeTransport: Send + Sync {
    fn kind(&self) -> TransportKind;

    fn probe<'a>(&'a self, _cfg: &'a TransportConfig) -> BoxFuture<'a, BackendProbe> {
        let kind = self.kind();
        let seat_model = seat_model_for(kind);
        Box::pin(async move {
            BackendProbe {
                transport: kind,
                seat_model,
                available: true,
                version: None,
                detail: format!("{} ({})", kind.as_str(), seat_model.display_label()),
            }
        })
    }

    fn discover_seats<'a>(
        &'a self,
        _cfg: &'a TransportConfig,
    ) -> BoxFuture<'a, Vec<SeatCandidate>> {
        Box::pin(async { Vec::new() })
    }

    fn check_readiness<'a>(&'a self, _ctx: &'a WakeContext) -> BoxFuture<'a, ReadinessReport> {
        Box::pin(async {
            ReadinessReport {
                state: ReadinessState::Ready,
                detail: "ready".to_string(),
                payload: None,
            }
        })
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt>;

    /// Deliver after `check_readiness` already succeeded (avoids duplicate preflight probes
    /// while keeping standalone `deliver()` self-contained).
    fn deliver_verified<'a>(
        &'a self,
        ctx: &'a WakeContext,
        _readiness: ReadinessReport,
    ) -> BoxFuture<'a, DeliveryReceipt> {
        self.deliver(ctx)
    }

    fn watch_target(&self, _seat: &SessionRecord, _cfg: &TransportConfig) -> WatchTarget {
        WatchTarget::NotSupported {
            reason: format!(
                "{} does not expose a terminal watch target",
                self.kind().as_str()
            ),
        }
    }
}

pub fn seat_model_for(kind: TransportKind) -> SeatModel {
    match kind {
        TransportKind::NativeTermd
        | TransportKind::TmuxPane
        | TransportKind::RexBlock
        | TransportKind::HerdrPane
        | TransportKind::OrbitPty => SeatModel::InteractiveTerminal,
        TransportKind::Acp => SeatModel::HeadlessAcp,
        TransportKind::PiRpc => SeatModel::HeadlessRpc,
        TransportKind::ColdResume | TransportKind::ExternalCard => SeatModel::ManualFallback,
    }
}

/// Probe configured wake transports in `fallback_order` and explain why the active backend
/// is selected (RFC 0004 §5.2 — used by `orbit transport doctor` and `orbit transport list`).
pub async fn diagnose_transports(root: Option<&Path>) -> TransportDoctorReport {
    let eff = resolve_effective_transport_settings(root);
    let cfg = TransportConfig::from_effective(&eff);

    // Ensure every backend in `fallback_order` (plus any explicit default) is probed.
    let mut order_kinds: Vec<TransportKind> = Vec::new();
    let mut push_unique = |kind: TransportKind| {
        if !order_kinds.contains(&kind) {
            order_kinds.push(kind);
        }
    };
    for name in &eff.fallback_order {
        if let Ok(kind) = TransportKind::parse_str(name) {
            push_unique(kind);
        }
    }
    if eff.default != "auto"
        && let Ok(kind) = TransportKind::parse_str(&eff.default)
    {
        push_unique(kind);
    }

    let mut entries = Vec::new();
    for kind in order_kinds {
        let enabled = eff
            .backends
            .get(kind.as_str())
            .and_then(|b| b.enabled)
            .unwrap_or(true);
        let seat_model = seat_model_for(kind);
        if !enabled {
            entries.push(TransportDoctorEntry {
                transport: kind,
                seat_model,
                seat_model_label: seat_model.display_label().to_string(),
                enabled: false,
                available: false,
                selected: false,
                version: None,
                detail: format!(
                    "{} — disabled in transport settings",
                    seat_model.display_label()
                ),
            });
            continue;
        }
        let backend = default_transport_for(kind);
        let probe = backend.probe(&cfg).await;
        entries.push(TransportDoctorEntry {
            transport: kind,
            seat_model: probe.seat_model,
            seat_model_label: probe.seat_model.display_label().to_string(),
            enabled: true,
            available: probe.available,
            selected: false,
            version: probe.version,
            detail: probe.detail,
        });
    }

    // Decide selected backend and synthesize human-readable explanation.
    let (selected_kind, selection_reason) = if eff.default != "auto" {
        let pinned = TransportKind::parse_str(&eff.default).unwrap_or(TransportKind::ExternalCard);
        if let Some(entry) = entries.iter().find(|e| e.transport == pinned) {
            let reason = if !entry.enabled {
                format!(
                    "Pinned to '{}' ({}) via {}, but it is disabled in settings ({})",
                    pinned.as_str(),
                    entry.seat_model_label,
                    eff.default_source,
                    entry.detail
                )
            } else if entry.available {
                format!(
                    "Pinned to '{}' ({}) via {} — {}",
                    pinned.as_str(),
                    entry.seat_model_label,
                    eff.default_source,
                    entry.detail
                )
            } else {
                format!(
                    "Pinned to '{}' ({}) via {}, currently unavailable ({}); switch via `orbit transport use auto` or start its server",
                    pinned.as_str(),
                    entry.seat_model_label,
                    eff.default_source,
                    entry.detail
                )
            };
            (pinned, reason)
        } else {
            (
                pinned,
                format!("Pinned to '{}' via {}", pinned.as_str(), eff.default_source),
            )
        }
    } else {
        let mut skipped: Vec<String> = Vec::new();
        let mut winner: Option<&TransportDoctorEntry> = None;
        for entry in &entries {
            if entry.enabled && entry.available {
                winner = Some(entry);
                break;
            }
            let why = if !entry.enabled {
                "disabled"
            } else {
                "unavailable"
            };
            skipped.push(format!("{} ({why})", entry.transport.as_str()));
        }
        if let Some(win) = winner {
            let reason = if skipped.is_empty() {
                format!(
                    "Auto-selected '{}' ({}) as first available in fallback_order ({}) — {}",
                    win.transport.as_str(),
                    win.seat_model_label,
                    eff.fallback_source,
                    win.detail
                )
            } else {
                format!(
                    "Auto-selected '{}' ({}) from fallback_order ({}); skipped earlier backends: {} — {}",
                    win.transport.as_str(),
                    win.seat_model_label,
                    eff.fallback_source,
                    skipped.join(", "),
                    win.detail
                )
            };
            (win.transport, reason)
        } else {
            (
                TransportKind::ExternalCard,
                format!(
                    "No configured backend in fallback_order ({}) reported available; falling back to 'external_card' (Manual fallback seat)",
                    eff.fallback_source
                ),
            )
        }
    };

    for entry in &mut entries {
        if entry.transport == selected_kind {
            entry.selected = true;
        }
    }

    let selected_seat_model = seat_model_for(selected_kind);
    TransportDoctorReport {
        configured_default: eff.default,
        default_source: eff.default_source,
        fallback_order: eff.fallback_order,
        fallback_source: eff.fallback_source,
        selected_transport: selected_kind.as_str().to_string(),
        selected_seat_model,
        selected_seat_model_label: selected_seat_model.display_label().to_string(),
        selection_reason,
        seat_model_guidance: SEAT_MODEL_BOUNDARY_NOTE.to_string(),
        scrollback_guidance: SCROLLBACK_POLICY_GUIDANCE.to_string(),
        entries,
    }
}

/// Resolve the typed `WatchTarget` for any bound `SessionRecord`.
pub fn resolve_watch_target(seat: &SessionRecord, cfg: &TransportConfig) -> WatchTarget {
    let transport = default_transport_for(seat.transport);
    transport.watch_target(seat, cfg)
}

/// Collapse whitespace/newlines and truncate safely on UTF-8 char boundaries so
/// terminal wake injections stay single-line and well below OS PTY input buffer limits.
pub fn truncate_single_line(raw: &str, max_chars: usize) -> String {
    let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max_chars {
        return compact;
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = compact.chars().take(keep).collect();
    out.push_str("...");
    out
}

/// Build a compact, bounded single-line wake prompt pointing the target role to `state.md`.
const WAKE_PROMPT_TEMPLATE: &str = include_str!("../prompts/wake_prompt.txt");

pub fn build_wake_prompt(
    task_id: &str,
    role: &str,
    from_actor: &str,
    summary: &str,
    board_revision: &str,
) -> String {
    build_ticket_prompt("wake", task_id, role, from_actor, summary, board_revision)
}

/// Build the single-line (`<= 240` chars) inbox prompt for a `wake` or `notify` ticket.
///
/// `kind` controls the `[Orbit wake ...]` vs `[Orbit notify ...]` prefix; unknown kinds
/// fall back to `wake`.
pub fn build_ticket_prompt(
    kind: &str,
    task_id: &str,
    role: &str,
    from_actor: &str,
    summary: &str,
    board_revision: &str,
) -> String {
    build_ticket_prompt_with_suffix(
        kind,
        task_id,
        role,
        from_actor,
        summary,
        board_revision,
        None,
    )
}

/// Build the single-line (`<= 240` chars) inbox prompt with an optional compact `team_suffix`
/// (e.g. ` | Team: +reviewer:security (see ## Team)`). Reserves `team_suffix`'s length BEFORE
/// truncating `summary` so the 240-char clamp never clips the team delta suffix.
pub fn build_ticket_prompt_with_suffix(
    kind: &str,
    task_id: &str,
    role: &str,
    from_actor: &str,
    summary: &str,
    board_revision: &str,
    team_suffix: Option<&str>,
) -> String {
    const MAX_PROMPT_CHARS: usize = 240;
    let kind_label = match kind.trim().to_ascii_lowercase().as_str() {
        "notify" => "notify",
        _ => "wake",
    };
    let rev_short: String = board_revision.chars().take(8).collect();
    let rev_tag = if rev_short.is_empty() {
        String::new()
    } else {
        format!(" (rev {rev_short})")
    };
    let clean_suffix = team_suffix
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| {
            let single = s.split_whitespace().collect::<Vec<_>>().join(" ");
            let body = single.trim_start_matches('|').trim();
            if body.is_empty() {
                None
            } else {
                // Keep leading " | " outside truncate_single_line, which strips leading whitespace.
                Some(format!(" | {}", truncate_single_line(body, 62)))
            }
        });
    let suffix_len = clean_suffix
        .as_deref()
        .map(|s| s.chars().count())
        .unwrap_or(0);
    let base_without_summary = WAKE_PROMPT_TEMPLATE
        .replace("{kind}", kind_label)
        .replace("{task_id}", task_id)
        .replace("{role}", role)
        .replace("{rev_tag}", &rev_tag)
        .replace("{from_actor}", from_actor)
        .replace("{short_summary}", "");
    let base_len = base_without_summary.chars().count();
    let summary_budget = MAX_PROMPT_CHARS
        .saturating_sub(base_len)
        .saturating_sub(suffix_len)
        .min(120);
    let short_summary = if summary_budget >= 4 {
        truncate_single_line(summary, summary_budget)
    } else {
        String::new()
    };
    let mut prompt = WAKE_PROMPT_TEMPLATE
        .replace("{kind}", kind_label)
        .replace("{task_id}", task_id)
        .replace("{role}", role)
        .replace("{rev_tag}", &rev_tag)
        .replace("{from_actor}", from_actor)
        .replace("{short_summary}", &short_summary);
    if let Some(suf) = clean_suffix {
        prompt.push_str(&suf);
    }
    if prompt.chars().count() <= MAX_PROMPT_CHARS {
        prompt
    } else {
        truncate_single_line(&prompt, MAX_PROMPT_CHARS)
    }
}

/// Split a `cmd:<program> <args...>` handle into argv tokens (respecting single/double quotes).
pub fn parse_cmd_handle(handle: &str) -> Option<Vec<String>> {
    let raw = handle
        .strip_prefix("cmd:")
        .or_else(|| handle.strip_prefix("exec:"))?
        .trim();
    if raw.is_empty() {
        return None;
    }
    Some(split_shell_words(raw))
}

pub fn split_shell_words(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in input.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Convert a caller-supplied timeout in seconds into a panic-free bounded `Duration`
/// (`0.5..=15.0s`, defaulting non-finite `NaN`/`inf` values to `8.0s`).
pub(crate) fn safe_subprocess_timeout(secs: f64) -> std::time::Duration {
    let finite = if secs.is_finite() { secs } else { 8.0 };
    std::time::Duration::from_secs_f64(finite.clamp(0.5, 15.0))
}

pub fn default_transport_for(kind: TransportKind) -> Arc<dyn WakeTransport> {
    match kind {
        TransportKind::NativeTermd => Arc::new(NativeTermdTransport),
        TransportKind::PiRpc => Arc::new(PiRpcTransport),
        TransportKind::Acp => Arc::new(AcpTransport),
        TransportKind::TmuxPane => Arc::new(TmuxPaneTransport),
        TransportKind::RexBlock => Arc::new(RexBlockTransport),
        TransportKind::HerdrPane => Arc::new(HerdrPaneTransport),
        TransportKind::OrbitPty => Arc::new(OrbitPtyTransport),
        TransportKind::ColdResume => Arc::new(ColdResumeTransport),
        TransportKind::ExternalCard => Arc::new(ExternalCardTransport),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::v5::schema::LivenessState;

    #[test]
    fn acp_resolves_cmd_handle_and_watch_target_boundary() {
        let mut ctx = WakeContext {
            root: PathBuf::from("."),
            task_id: "t1".to_string(),
            target_role: "planner".to_string(),
            ticket: InboxMessage {
                id: "inb_1".to_string(),
                ts: "2026-12-25 00:00".to_string(),
                task_id: "t1".to_string(),
                slice_id: None,
                from_actor: "executor".to_string(),
                target_role: "planner".to_string(),
                target_seat: None,
                kind: "wake".to_string(),
                summary: "wake".to_string(),
                board_revision: String::new(),
                origin_event_id: None,
                op_id: None,
                force: false,
            },
            session: SessionRecord {
                task_id: "t1".to_string(),
                role: "planner".to_string(),
                slot: None,
                session_id: "planner/p1".to_string(),
                harness: Some("antigravity".to_string()),
                transport: TransportKind::Acp,
                handle: Some("cmd:agy acp --stdio".to_string()),
                termd_generation: None,
                acp_session_id: Some("conv-123".to_string()),
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: None,
                liveness: LivenessState::Live,
                bound_at: "2026-12-25 00:00".to_string(),
                updated_at: "2026-12-25 00:00".to_string(),
            },
            prompt_text: "hello".to_string(),
            acp_permission_policy: AcpPermissionPolicy::Supervised,
            restart_limit: 2,
            prior_cold_resumes: 0,
            timeout_secs: 2.0,
        };
        assert_eq!(
            AcpTransport::resolve_adapter_argv(&ctx),
            Some(vec![
                "agy".to_string(),
                "acp".to_string(),
                "--stdio".to_string()
            ])
        );
        let watch = resolve_watch_target(&ctx.session, &TransportConfig::default());
        match watch {
            WatchTarget::NotSupported { reason } => {
                assert!(reason.contains("Headless ACP seat"));
                assert!(reason.contains("agy --resume conv-123"));
            }
            other => panic!("expected WatchTarget::NotSupported for ACP, got {other:?}"),
        }

        ctx.session.handle = None;
        if orbit_core::v5::acp_catalog::find_executable_in_path("agy").is_some() {
            assert_eq!(
                AcpTransport::resolve_adapter_argv(&ctx),
                Some(vec![
                    "agy".to_string(),
                    "acp".to_string(),
                    "--stdio".to_string()
                ])
            );
        }
    }

    #[test]
    fn footer_aware_draft_wait_and_bounded_wake_prompt() {
        let agy_idle = "done\n────────\n>\n────────\n╭─ READY ╱ agy\n╰─ ctx 60%";
        assert!(!has_unsent_draft(agy_idle));
        assert!(!has_tui_busy_indicator(agy_idle));

        let agy_draft =
            "done\n────────\n> typing half a sentence\n────────\n╭─ READY ╱ agy\n╰─ ctx 60%";
        assert!(has_unsent_draft(agy_draft));

        let agy_working = "done\n────────\n>\n────────\n╭─ ⚙ WORKING [auto] ╱ agy\n╰─ ctx 60%";
        assert!(!has_unsent_draft(agy_working));
        assert!(has_tui_busy_indicator(agy_working));

        let long_summary = "Completed Slice 2C\n".repeat(80);
        let prompt = build_wake_prompt(
            "orbit_opt",
            "planner",
            "executor/pi-1",
            &long_summary,
            "de94020b194595a0b46f3845",
        );
        assert!(!prompt.contains('\n'));
        assert!(prompt.chars().count() <= 240);
        assert!(prompt.contains("Read .orbit/tasks/orbit_opt/state.md (rev de94020b)"));

        // Non-finite timeouts must never panic in Duration::from_secs_f64.
        assert_eq!(
            safe_subprocess_timeout(f64::NAN),
            std::time::Duration::from_secs(8)
        );
        assert_eq!(
            safe_subprocess_timeout(f64::INFINITY),
            std::time::Duration::from_secs(8)
        );
        assert_eq!(
            safe_subprocess_timeout(-5.0),
            std::time::Duration::from_millis(500)
        );
        assert_eq!(
            safe_subprocess_timeout(99.0),
            std::time::Duration::from_secs(15)
        );
    }

    #[test]
    fn wake_prompt_template_is_byte_identical_to_legacy_format() {
        assert_eq!(
            build_wake_prompt(
                "orbit_refactor",
                "executor",
                "planner/agy-rex",
                "Delegated Stage 03",
                "de94020b194595a0b46f3845",
            ),
            "[Orbit wake task=orbit_refactor role=executor from=planner/agy-rex] Read .orbit/tasks/orbit_refactor/state.md (rev de94020b) — Delegated Stage 03"
        );
        assert_eq!(
            build_wake_prompt("demo", "planner", "executor/pi-1", "Ping", ""),
            "[Orbit wake task=demo role=planner from=executor/pi-1] Read .orbit/tasks/demo/state.md — Ping"
        );
    }

    #[test]
    fn team_suffix_preserves_leading_space_and_240_char_cap() {
        let prompt = build_ticket_prompt_with_suffix(
            "notify",
            "dogfood_auth",
            "planner",
            "tracker/t1",
            "Joined task as tracker (tracker/t1)",
            "1c149a87e20f3325",
            Some(" | Team: +tracker (see ## Team)"),
        );
        assert!(
            prompt.ends_with("Joined task as tracker (tracker/t1) | Team: +tracker (see ## Team)"),
            "expected preserved space before | Team suffix, got: {prompt}"
        );
        assert!(prompt.chars().count() <= 240);

        let long_summary = "Detailed summary ".repeat(20);
        let bounded = build_ticket_prompt_with_suffix(
            "wake",
            "dogfood_auth",
            "planner",
            "executor/b1",
            &long_summary,
            "1c149a87e20f3325",
            Some(" | Team: +reviewer:security (see ## Team)"),
        );
        assert!(bounded.chars().count() <= 240);
        assert!(
            bounded.ends_with(" | Team: +reviewer:security (see ## Team)"),
            "expected suffix preserved with space on truncation, got: {bounded}"
        );
    }
}
