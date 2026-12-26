//! Isolated per-role `EffectWorker` lanes (`planner`, `executor`, `reviewer`, `solo`)
//! with crash-safe stranded-effect retirement and fail-closed Human Gate Decision Cards.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use orbit_core::OrbitError;
use orbit_core::root::validate_canonical_root;
use orbit_core::storage::{JsonlDirStorage, OpenCardRequest, OpenMode, Storage};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::require_trusted_for_automation;
use orbit_core::v5::schema::{DecisionCardKind, ExecutionMode, InboxMessage, LivenessState};
use orbit_core::v5::sessions::{SessionRecord, TransportKind, list_sessions};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::effect_log::{EffectJournal, EffectRecord, EffectStatus};
use crate::hooks::{HookEvent, run_transition_hooks};
use crate::remote::{RemoteWakePayload, execute_remote_wake};
use crate::transport::{
    DeliveryStatus, ReadinessState, WakeContext, WakeTransport, build_wake_prompt,
    default_transport_for, split_shell_words,
};

pub const ROLE_LANES: [&str; 4] = ["planner", "executor", "reviewer", "solo"];

#[derive(Clone)]
pub struct LaneConfig {
    pub root: PathBuf,
    pub timeout_secs: f64,
    pub trust_file: Option<PathBuf>,
    /// Optional per-transport overrides (e.g., deterministic mocks in tests).
    pub custom_transports: BTreeMap<String, Arc<dyn WakeTransport>>,
}

impl LaneConfig {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            timeout_secs: 5.0,
            trust_file: None,
            custom_transports: BTreeMap::new(),
        }
    }

    pub fn with_trust_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.trust_file = Some(path.into());
        self
    }

    pub fn with_timeout_secs(mut self, secs: f64) -> Self {
        self.timeout_secs = secs;
        self
    }

    pub fn with_transport(
        mut self,
        kind: TransportKind,
        transport: Arc<dyn WakeTransport>,
    ) -> Self {
        self.custom_transports
            .insert(kind.as_str().to_string(), transport);
        self
    }

    fn resolve_transport(&self, kind: TransportKind) -> Arc<dyn WakeTransport> {
        self.custom_transports
            .get(kind.as_str())
            .cloned()
            .unwrap_or_else(|| default_transport_for(kind))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaneOutcome {
    pub role: String,
    pub ticket_id: String,
    pub task_id: String,
    pub transport: String,
    pub status: EffectStatus,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TickReport {
    pub root: String,
    pub skipped_untrusted: bool,
    pub recovered_stranded: Vec<EffectRecord>,
    pub lane_outcomes: Vec<LaneOutcome>,
}

/// Crash-safe recovery: retire any effect left `in_flight` (e.g., after daemon `SIGKILL`)
/// into `unverifiable` and open a Human Gate Decision Card (`stranded_effect`).
///
/// Guarantee: NEVER blindly re-sends an `in_flight` prompt to avoid double-triggering an agent!
pub fn recover_stranded_effects(
    root: &Path,
    timeout_secs: f64,
) -> Result<Vec<EffectRecord>, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let records = EffectJournal::read_all(&canonical)?;
    let stranded = EffectJournal::in_flight_records(&records);
    let mut retired = Vec::new();

    for rec in stranded {
        let card_id = open_fail_closed_card(
            &canonical,
            &rec.task_id,
            "stranded_effect",
            format!("Stranded wake effect for role '{}'", rec.target_role),
            format!(
                "Daemon crashed while wake ticket '{}' for role '{}' (session '{}') was in_flight. \
                 Retired to 'unverifiable' to prevent duplicate delivery. Confirm whether the agent received it.",
                rec.ticket_id,
                rec.target_role,
                rec.session_id.as_deref().unwrap_or("unknown")
            ),
            timeout_secs,
        )
        .ok();

        let ts = now_board_timestamp();
        let retired_rec = EffectRecord {
            effect_id: EffectRecord::make_id(
                &rec.ticket_id,
                EffectStatus::Unverifiable,
                rec.attempt,
                &ts,
            ),
            ticket_id: rec.ticket_id.clone(),
            task_id: rec.task_id.clone(),
            target_role: rec.target_role.clone(),
            session_id: rec.session_id.clone(),
            transport: rec.transport.clone(),
            status: EffectStatus::Unverifiable,
            attempt: rec.attempt,
            detail: "retired stranded in_flight effect after crash (no duplicate resend)"
                .to_string(),
            card_id,
            ts,
        };
        EffectJournal::append(&canonical, &retired_rec, timeout_secs)?;
        retired.push(retired_rec);
    }

    Ok(retired)
}

/// Non-blocking per-role worker pool used by the standing `orbitd` daemon loop so a long
/// ACP turn in one role (e.g. Executor) NEVER blocks wakes for Planner or Reviewer.
#[derive(Default)]
pub struct DaemonRuntime {
    active_roles: BTreeMap<String, tokio::task::JoinHandle<Vec<LaneOutcome>>>,
    /// Per-ticket exponential defer backoff (`ticket_id -> (next_retry_at, consecutive_defers)`).
    deferred_backoff: BTreeMap<String, (tokio::time::Instant, u32)>,
    recovered_startup: bool,
}

fn compute_defer_backoff(consecutive_defers: u32) -> Duration {
    let base_ms = std::env::var("ORBIT_DEFER_BACKOFF_BASE_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(1000)
        .clamp(25, 5000);
    let shift = consecutive_defers.saturating_sub(1).min(2);
    let ms = base_ms.saturating_mul(1u64 << shift).min(5000);
    Duration::from_millis(ms)
}

impl DaemonRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of role workers currently executing in the background.
    pub fn active_worker_count(&self) -> usize {
        self.active_roles.len()
    }

    /// Returns the number of tickets currently waiting in exponential defer backoff.
    pub fn deferred_ticket_count(&self) -> usize {
        self.deferred_backoff.len()
    }

    fn record_backoff_from_outcomes(&mut self, items: &[LaneOutcome]) {
        let now = tokio::time::Instant::now();
        for out in items {
            if out.status == EffectStatus::Deferred {
                let count = self
                    .deferred_backoff
                    .get(&out.ticket_id)
                    .map(|(_, c)| c.saturating_add(1))
                    .unwrap_or(1);
                let delay = compute_defer_backoff(count);
                self.deferred_backoff
                    .insert(out.ticket_id.clone(), (now + delay, count));
            } else {
                self.deferred_backoff.remove(&out.ticket_id);
            }
        }
    }

    /// Execute one non-blocking daemon tick:
    /// 1. On startup only, recover any stranded `in_flight` effects left by a crashed daemon.
    /// 2. Harvest outcomes from any background role workers that completed since the last tick.
    /// 3. Spawn background workers for idle roles that have pending `wake` tickets (respecting
    ///    per-ticket defer backoff), returning immediately.
    pub async fn run_tick_nonblocking(
        &mut self,
        cfg: &LaneConfig,
    ) -> Result<TickReport, OrbitError> {
        let canonical = validate_canonical_root(&cfg.root)?;
        let recovered_stranded = if !self.recovered_startup {
            self.recovered_startup = true;
            recover_stranded_effects(&canonical, cfg.timeout_secs)?
        } else {
            Vec::new()
        };

        let mut lane_outcomes = Vec::new();
        let finished_roles: Vec<String> = self
            .active_roles
            .iter()
            .filter(|(_, h)| h.is_finished())
            .map(|(r, _)| r.clone())
            .collect();
        for role in finished_roles {
            if let Some(handle) = self.active_roles.remove(&role)
                && let Ok(mut items) = handle.await
            {
                self.record_backoff_from_outcomes(&items);
                lane_outcomes.append(&mut items);
            }
        }

        if require_trusted_for_automation(&canonical, cfg.trust_file.as_deref()).is_err() {
            return Ok(TickReport {
                root: canonical.display().to_string(),
                skipped_untrusted: true,
                recovered_stranded,
                lane_outcomes,
            });
        }

        let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
        let all_effects = EffectJournal::read_all(&canonical)?;
        let latest_effects = EffectJournal::latest_by_ticket(&all_effects);
        let sessions = list_sessions(&canonical, None)?;
        let now = tokio::time::Instant::now();

        for role in ROLE_LANES {
            if self.active_roles.contains_key(role) {
                continue;
            }
            let msgs = ro.read_inbox(role).unwrap_or_default();
            let pending: Vec<InboxMessage> = msgs
                .into_iter()
                .filter(|m| {
                    m.kind == "wake"
                        && !EffectJournal::is_ticket_terminal(&latest_effects, &m.id)
                        && latest_effects
                            .get(&m.id)
                            .is_none_or(|rec| rec.status != EffectStatus::InFlight)
                        && self
                            .deferred_backoff
                            .get(&m.id)
                            .is_none_or(|(until, _)| now >= *until)
                })
                .collect();
            if pending.is_empty() {
                continue;
            }
            let role_name = role.to_string();
            let lane_cfg = cfg.clone();
            let lane_root = canonical.clone();
            let lane_sessions = sessions.clone();
            let lane_effects = all_effects.clone();
            let handle = tokio::spawn(async move {
                process_role_lane(
                    lane_cfg,
                    lane_root,
                    role_name,
                    pending,
                    lane_sessions,
                    lane_effects,
                )
                .await
            });
            self.active_roles.insert(role.to_string(), handle);
        }

        Ok(TickReport {
            root: canonical.display().to_string(),
            skipped_untrusted: false,
            recovered_stranded,
            lane_outcomes,
        })
    }

    /// Await all currently running background role workers to completion and return their outcomes.
    pub async fn drain_active_lanes(&mut self) -> Vec<LaneOutcome> {
        let handles: Vec<_> = std::mem::take(&mut self.active_roles)
            .into_values()
            .collect();
        let mut out = Vec::new();
        for handle in handles {
            if let Ok(mut items) = handle.await {
                self.record_backoff_from_outcomes(&items);
                out.append(&mut items);
            }
        }
        out
    }

    /// Cleanly abort/drain background role workers on daemon shutdown.
    pub async fn shutdown(&mut self) {
        let handles: Vec<_> = std::mem::take(&mut self.active_roles)
            .into_values()
            .collect();
        for handle in handles {
            handle.abort();
            let _ = handle.await;
        }
    }
}

/// Execute one deterministic `orbitd` cycle:
/// 1. Recover any stranded `in_flight` effects (`in_flight` -> `unverifiable` + Decision Card).
/// 2. Enforce explicit `trust.json` gate before dispatching wakes or running hooks.
/// 3. Spawn isolated concurrent per-role `EffectWorker` lanes (`planner`, `executor`, `reviewer`, `solo`)
///    so a stalled transport in one role NEVER blocks other roles or `orbit-core`.
pub async fn run_tick(cfg: &LaneConfig) -> Result<TickReport, OrbitError> {
    let canonical = validate_canonical_root(&cfg.root)?;
    let recovered_stranded = recover_stranded_effects(&canonical, cfg.timeout_secs)?;

    if require_trusted_for_automation(&canonical, cfg.trust_file.as_deref()).is_err() {
        return Ok(TickReport {
            root: canonical.display().to_string(),
            skipped_untrusted: true,
            recovered_stranded,
            lane_outcomes: Vec::new(),
        });
    }

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let all_effects = EffectJournal::read_all(&canonical)?;
    let latest_effects = EffectJournal::latest_by_ticket(&all_effects);
    let sessions = list_sessions(&canonical, None)?;

    let mut handles = Vec::new();
    for role in ROLE_LANES {
        let msgs = ro.read_inbox(role).unwrap_or_default();
        let pending: Vec<InboxMessage> = msgs
            .into_iter()
            .filter(|m| {
                m.kind == "wake" && !EffectJournal::is_ticket_terminal(&latest_effects, &m.id)
            })
            .collect();
        if pending.is_empty() {
            continue;
        }
        let role_name = role.to_string();
        let lane_cfg = cfg.clone();
        let lane_root = canonical.clone();
        let lane_sessions = sessions.clone();
        let lane_effects = all_effects.clone();
        handles.push(tokio::spawn(async move {
            process_role_lane(
                lane_cfg,
                lane_root,
                role_name,
                pending,
                lane_sessions,
                lane_effects,
            )
            .await
        }));
    }

    let mut lane_outcomes = Vec::new();
    for handle in handles {
        if let Ok(mut items) = handle.await {
            lane_outcomes.append(&mut items);
        }
    }

    Ok(TickReport {
        root: canonical.display().to_string(),
        skipped_untrusted: false,
        recovered_stranded,
        lane_outcomes,
    })
}

async fn process_role_lane(
    cfg: LaneConfig,
    root: PathBuf,
    role: String,
    tickets: Vec<InboxMessage>,
    sessions: Vec<SessionRecord>,
    initial_effects: Vec<EffectRecord>,
) -> Vec<LaneOutcome> {
    let mut outcomes = Vec::new();
    let mut local_effects = initial_effects;

    for ticket in tickets {
        let outcome =
            process_single_ticket(&cfg, &root, &role, &ticket, &sessions, &mut local_effects).await;
        outcomes.push(outcome);
    }
    outcomes
}

async fn process_single_ticket(
    cfg: &LaneConfig,
    root: &Path,
    role: &str,
    ticket: &InboxMessage,
    sessions: &[SessionRecord],
    local_effects: &mut Vec<EffectRecord>,
) -> LaneOutcome {
    let ro = match JsonlDirStorage::open(root, OpenMode::ReadOnly) {
        Ok(s) => s,
        Err(e) => {
            return LaneOutcome {
                role: role.to_string(),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                transport: "none".to_string(),
                status: EffectStatus::Failed,
                detail: format!("open storage failed: {e}"),
                card_id: None,
            };
        }
    };
    let task = match ro.get_task(&ticket.task_id) {
        Ok(t) => t,
        Err(e) => {
            return LaneOutcome {
                role: role.to_string(),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                transport: "none".to_string(),
                status: EffectStatus::Failed,
                detail: format!("load task failed: {e}"),
                card_id: None,
            };
        }
    };

    if task.execution_mode != ExecutionMode::AlwaysOn {
        return record_fail_closed(
            cfg,
            root,
            ticket,
            role,
            None,
            "policy",
            "manual_mode",
            format!(
                "Task '{}' is in manual mode; skipping auto-wake",
                task.task_id
            ),
            false,
            local_effects,
        )
        .await;
    }

    let Some(seat) = sessions
        .iter()
        .find(|s| s.task_id == ticket.task_id && s.role == role)
        .cloned()
    else {
        return record_fail_closed(
            cfg,
            root,
            ticket,
            role,
            None,
            "none",
            "role_unbound",
            format!(
                "Role '{role}' on task '{}' has no bound seat; run `/bind-task` (orbitd never spawns agents)",
                ticket.task_id
            ),
            true,
            local_effects,
        )
        .await;
    };

    let prompt_text = build_wake_prompt(
        &ticket.task_id,
        role,
        &ticket.from_actor,
        &ticket.summary,
        &ticket.board_revision,
    );

    // Handle remote/unverifiable seats via capability-gated wire handshake when explicitly configured;
    // otherwise fail closed without silent local fallback!
    if seat.liveness == LivenessState::Unverifiable {
        if let Some(remote_cmd) = seat
            .handle
            .as_deref()
            .and_then(|h| h.strip_prefix("remote:"))
            .map(split_shell_words)
            .filter(|v| !v.is_empty())
        {
            let attempt = EffectJournal::attempt_count_for_ticket(local_effects, &ticket.id) + 1;
            let in_flight = EffectRecord {
                effect_id: EffectRecord::make_id(
                    &ticket.id,
                    EffectStatus::InFlight,
                    attempt,
                    &now_board_timestamp(),
                ),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                target_role: role.to_string(),
                session_id: Some(seat.session_id.clone()),
                transport: "remote_wire".to_string(),
                status: EffectStatus::InFlight,
                attempt,
                detail: format!(
                    "initiating capability-gated remote wake to host '{}'",
                    seat.host.as_deref().unwrap_or("remote")
                ),
                card_id: None,
                ts: now_board_timestamp(),
            };
            let _ = EffectJournal::append(root, &in_flight, cfg.timeout_secs);
            local_effects.push(in_flight);

            let req_caps = vec![seat.transport.as_str().to_string()];
            let payload = RemoteWakePayload {
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                target_role: role.to_string(),
                session_id: seat.session_id.clone(),
                prompt_text: prompt_text.clone(),
            };
            match execute_remote_wake(
                &remote_cmd,
                seat.host.as_deref().unwrap_or("remote"),
                req_caps,
                &payload,
                cfg.timeout_secs,
            )
            .await
            {
                Ok(resp) => {
                    let ts = now_board_timestamp();
                    let delivered = EffectRecord {
                        effect_id: EffectRecord::make_id(
                            &ticket.id,
                            EffectStatus::Delivered,
                            attempt,
                            &ts,
                        ),
                        ticket_id: ticket.id.clone(),
                        task_id: ticket.task_id.clone(),
                        target_role: role.to_string(),
                        session_id: Some(seat.session_id.clone()),
                        transport: "remote_wire".to_string(),
                        status: EffectStatus::Delivered,
                        attempt,
                        detail: resp.detail.clone(),
                        card_id: None,
                        ts,
                    };
                    let _ = EffectJournal::append(root, &delivered, cfg.timeout_secs);
                    local_effects.push(delivered);
                    let _ = run_transition_hooks(
                        root,
                        HookEvent::OnWake,
                        &ticket.task_id,
                        &json!({
                            "ticket_id": ticket.id,
                            "task_id": ticket.task_id,
                            "role": role,
                            "transport": "remote_wire",
                            "status": "delivered",
                        }),
                        cfg.trust_file.as_deref(),
                        cfg.timeout_secs,
                    )
                    .await;
                    return LaneOutcome {
                        role: role.to_string(),
                        ticket_id: ticket.id.clone(),
                        task_id: ticket.task_id.clone(),
                        transport: "remote_wire".to_string(),
                        status: EffectStatus::Delivered,
                        detail: resp.detail,
                        card_id: None,
                    };
                }
                Err(err) => {
                    return record_fail_closed(
                        cfg,
                        root,
                        ticket,
                        role,
                        Some(&seat.session_id),
                        "remote_wire",
                        "remote_handshake_failed",
                        format!("Remote authority failed closed (no silent local fallback): {err}"),
                        true,
                        local_effects,
                    )
                    .await;
                }
            }
        } else {
            return record_fail_closed(
                cfg,
                root,
                ticket,
                role,
                Some(&seat.session_id),
                seat.transport.as_str(),
                "seat_unverifiable",
                format!(
                    "Seat '{}' for role '{}' has unverifiable liveness (host={}) and no verified remote endpoint",
                    seat.session_id,
                    role,
                    seat.host.as_deref().unwrap_or("unknown")
                ),
                true,
                local_effects,
            )
            .await;
        }
    }

    // Exited local seat: allow Tier 3 ColdResume ONLY if explicitly configured as ColdResume transport;
    // otherwise fail closed to `seat_offline` Decision Card.
    if seat.liveness == LivenessState::Exited && seat.transport != TransportKind::ColdResume {
        return record_fail_closed(
            cfg,
            root,
            ticket,
            role,
            Some(&seat.session_id),
            seat.transport.as_str(),
            "seat_offline",
            format!(
                "Seat '{}' for role '{}' has exited; rebind via `/bind-task` or resume manually",
                seat.session_id, role
            ),
            true,
            local_effects,
        )
        .await;
    }

    let attempt = EffectJournal::attempt_count_for_ticket(local_effects, &ticket.id) + 1;
    let prior_cold_resumes =
        EffectJournal::cold_resume_attempts(local_effects, &ticket.task_id, role);
    let prev_deferred_detail = local_effects
        .iter()
        .rev()
        .find(|e| e.ticket_id == ticket.id)
        .filter(|e| e.status == EffectStatus::Deferred)
        .map(|e| e.detail.clone());

    let wake_ctx = WakeContext {
        root: root.to_path_buf(),
        task_id: ticket.task_id.clone(),
        target_role: role.to_string(),
        ticket: ticket.clone(),
        session: seat.clone(),
        prompt_text,
        acp_permission_policy: task.acp_permission_policy,
        restart_limit: task.restart_limit,
        prior_cold_resumes,
        timeout_secs: cfg.timeout_secs,
    };
    let transport = cfg.resolve_transport(seat.transport);

    // Run read-only readiness preflight BEFORE writing an `in_flight` WAL entry so repeated
    // `draft_wait` / busy deferrals never spam `effects.jsonl` with redundant `in_flight` +
    // identical `deferred` rows.
    let readiness = transport.check_readiness(&wake_ctx).await;
    match readiness.state {
        ReadinessState::Ready => {}
        ReadinessState::Deferred => {
            if prev_deferred_detail.as_deref() != Some(readiness.detail.as_str()) {
                let ts = now_board_timestamp();
                let rec = EffectRecord {
                    effect_id: EffectRecord::make_id(
                        &ticket.id,
                        EffectStatus::Deferred,
                        attempt,
                        &ts,
                    ),
                    ticket_id: ticket.id.clone(),
                    task_id: ticket.task_id.clone(),
                    target_role: role.to_string(),
                    session_id: Some(seat.session_id.clone()),
                    transport: seat.transport.as_str().to_string(),
                    status: EffectStatus::Deferred,
                    attempt,
                    detail: readiness.detail.clone(),
                    card_id: None,
                    ts,
                };
                let _ = EffectJournal::append(root, &rec, cfg.timeout_secs);
                local_effects.push(rec);
            }
            return LaneOutcome {
                role: role.to_string(),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                transport: seat.transport.as_str().to_string(),
                status: EffectStatus::Deferred,
                detail: readiness.detail,
                card_id: None,
            };
        }
        ReadinessState::FailedClosed { reason } => {
            return record_fail_closed(
                cfg,
                root,
                ticket,
                role,
                Some(&seat.session_id),
                seat.transport.as_str(),
                &reason,
                readiness.detail,
                true,
                local_effects,
            )
            .await;
        }
    }

    let in_flight = EffectRecord {
        effect_id: EffectRecord::make_id(
            &ticket.id,
            EffectStatus::InFlight,
            attempt,
            &now_board_timestamp(),
        ),
        ticket_id: ticket.id.clone(),
        task_id: ticket.task_id.clone(),
        target_role: role.to_string(),
        session_id: Some(seat.session_id.clone()),
        transport: seat.transport.as_str().to_string(),
        status: EffectStatus::InFlight,
        attempt,
        detail: format!("dispatching via {}", seat.transport.as_str()),
        card_id: None,
        ts: now_board_timestamp(),
    };
    let _ = EffectJournal::append(root, &in_flight, cfg.timeout_secs);
    local_effects.push(in_flight);

    let receipt = transport.deliver_verified(&wake_ctx, readiness).await;

    match receipt.status {
        DeliveryStatus::Delivered => {
            let ts = now_board_timestamp();
            let rec = EffectRecord {
                effect_id: EffectRecord::make_id(&ticket.id, EffectStatus::Delivered, attempt, &ts),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                target_role: role.to_string(),
                session_id: Some(seat.session_id.clone()),
                transport: seat.transport.as_str().to_string(),
                status: EffectStatus::Delivered,
                attempt,
                detail: receipt.detail.clone(),
                card_id: None,
                ts,
            };
            let _ = EffectJournal::append(root, &rec, cfg.timeout_secs);
            local_effects.push(rec);
            let _ = run_transition_hooks(
                root,
                HookEvent::OnWake,
                &ticket.task_id,
                &json!({
                    "ticket_id": ticket.id,
                    "task_id": ticket.task_id,
                    "role": role,
                    "session_id": seat.session_id,
                    "transport": seat.transport.as_str(),
                    "status": "delivered",
                }),
                cfg.trust_file.as_deref(),
                cfg.timeout_secs,
            )
            .await;
            LaneOutcome {
                role: role.to_string(),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                transport: seat.transport.as_str().to_string(),
                status: EffectStatus::Delivered,
                detail: receipt.detail,
                card_id: None,
            }
        }
        DeliveryStatus::DraftWaitDeferred => {
            let ts = now_board_timestamp();
            let rec = EffectRecord {
                effect_id: EffectRecord::make_id(&ticket.id, EffectStatus::Deferred, attempt, &ts),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                target_role: role.to_string(),
                session_id: Some(seat.session_id.clone()),
                transport: seat.transport.as_str().to_string(),
                status: EffectStatus::Deferred,
                attempt,
                detail: receipt.detail.clone(),
                card_id: None,
                ts,
            };
            let _ = EffectJournal::append(root, &rec, cfg.timeout_secs);
            local_effects.push(rec);
            LaneOutcome {
                role: role.to_string(),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                transport: seat.transport.as_str().to_string(),
                status: EffectStatus::Deferred,
                detail: receipt.detail,
                card_id: None,
            }
        }
        DeliveryStatus::FailedClosed { reason, detail } => {
            record_fail_closed(
                cfg,
                root,
                ticket,
                role,
                Some(&seat.session_id),
                seat.transport.as_str(),
                &reason,
                detail,
                true,
                local_effects,
            )
            .await
        }
        DeliveryStatus::TransportError(msg) => {
            record_fail_closed(
                cfg,
                root,
                ticket,
                role,
                Some(&seat.session_id),
                seat.transport.as_str(),
                "transport_error",
                msg,
                true,
                local_effects,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn record_fail_closed(
    cfg: &LaneConfig,
    root: &Path,
    ticket: &InboxMessage,
    role: &str,
    session_id: Option<&str>,
    transport: &str,
    reason: &str,
    detail: String,
    open_card: bool,
    local_effects: &mut Vec<EffectRecord>,
) -> LaneOutcome {
    let card_id = if open_card {
        open_fail_closed_card(
            root,
            &ticket.task_id,
            reason,
            format!("Wake gate ({reason}) for role '{role}'"),
            detail.clone(),
            cfg.timeout_secs,
        )
        .ok()
    } else {
        None
    };

    let attempt = EffectJournal::attempt_count_for_ticket(local_effects, &ticket.id).max(1);
    let ts = now_board_timestamp();
    let rec = EffectRecord {
        effect_id: EffectRecord::make_id(&ticket.id, EffectStatus::Failed, attempt, &ts),
        ticket_id: ticket.id.clone(),
        task_id: ticket.task_id.clone(),
        target_role: role.to_string(),
        session_id: session_id.map(str::to_string),
        transport: transport.to_string(),
        status: EffectStatus::Failed,
        attempt,
        detail: detail.clone(),
        card_id: card_id.clone(),
        ts,
    };
    let _ = EffectJournal::append(root, &rec, cfg.timeout_secs);
    local_effects.push(rec);

    if card_id.is_some() {
        let _ = run_transition_hooks(
            root,
            HookEvent::OnCard,
            &ticket.task_id,
            &json!({
                "ticket_id": ticket.id,
                "task_id": ticket.task_id,
                "role": role,
                "reason": reason,
                "card_id": card_id,
            }),
            cfg.trust_file.as_deref(),
            cfg.timeout_secs,
        )
        .await;
    }

    LaneOutcome {
        role: role.to_string(),
        ticket_id: ticket.id.clone(),
        task_id: ticket.task_id.clone(),
        transport: transport.to_string(),
        status: EffectStatus::Failed,
        detail,
        card_id,
    }
}

fn open_fail_closed_card(
    root: &Path,
    task_id: &str,
    reason: &str,
    title: String,
    prompt: String,
    timeout_secs: f64,
) -> Result<String, OrbitError> {
    let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(timeout_secs);
    let (_state, card) = rw.open_card(OpenCardRequest {
        task_id: task_id.to_string(),
        actor: "solo/orbitd".to_string(),
        slice_id: None,
        title,
        prompt,
        context_refs: vec![format!("daemon:{reason}")],
        kind: DecisionCardKind::Confirm {
            default: Some(false),
            confirm_label: Some("Acknowledge & Resolve".to_string()),
            cancel_label: Some("Keep Paused".to_string()),
        },
        timeout_at: None,
        op_id: None,
    })?;
    Ok(card.id)
}
