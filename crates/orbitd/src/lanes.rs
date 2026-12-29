//! Isolated per-role `EffectWorker` lanes (`planner`, `executor`, `reviewer`, `solo`)
//! with crash-safe stranded-effect retirement and fail-closed Human Gate Decision Cards.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use orbit_core::OrbitError;
use orbit_core::root::validate_canonical_root;
use orbit_core::storage::{EventQuery, JsonlDirStorage, OpenCardRequest, OpenMode, Storage};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::schema::{
    DecisionCardKind, EventKind, ExecutionMode, InboxMessage, LivenessState,
};
use orbit_core::v5::sessions::{SessionRecord, TransportKind, list_sessions};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::effect_log::{EffectJournal, EffectRecord, EffectStatus, infer_defer_reason};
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
            defer_reason: None,
            deferred_since_ms: None,
            next_retry_at_ms: None,
            consecutive_defers: None,
        };
        EffectJournal::append(&canonical, &retired_rec, timeout_secs)?;
        retired.push(retired_rec);
    }

    Ok(retired)
}

/// Non-blocking per-`(task_id, role, seat)` worker pool used by the standing `orbitd` daemon loop
/// so a long ACP turn in one role, seat, or task NEVER blocks wakes for other seats, roles, or tasks.
#[derive(Default)]
pub struct DaemonRuntime {
    active_lanes: BTreeMap<(String, String, String), tokio::task::JoinHandle<Vec<LaneOutcome>>>,
    /// Per-ticket exponential defer backoff (`ticket_id -> (next_retry_at, consecutive_defers)`).
    deferred_backoff: BTreeMap<String, (tokio::time::Instant, u32)>,
    recovered_startup: bool,
}

/// Resolve the canonical seat discriminator for coalescing & lane isolation:
/// - When `ticket.target_seat` is set (e.g. `executor/pi-1` or `executor:backend`), use it verbatim
///   so multiple agents in the same `(task_id, role)` never coalesce into or block each other.
/// - For legacy tickets (`target_seat: None`), resolve to the currently bound seat's `session_id`
///   for `(task_id, role)` so legacy and seat-tagged tickets on a single-seat role coalesce cleanly.
fn effective_seat_key(ticket: &InboxMessage, role: &str, sessions: &[SessionRecord]) -> String {
    if let Some(seat) = ticket
        .target_seat
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return seat.to_string();
    }
    sessions
        .iter()
        .find(|s| s.task_id == ticket.task_id && s.role == role)
        .map(|s| s.session_id.clone())
        .unwrap_or_default()
}

/// Compute retry backoff after a `Deferred` readiness check:
/// - 1st defer: snappy `400ms` default (`ORBIT_DEFER_FIRST_RETRY_MS`, clamped `50..=2000ms`)
///   so short tasks feel responsive immediately.
/// - 2nd+ defer: exponential backoff `1s -> 2s -> 4s -> 5s` (`ORBIT_DEFER_BACKOFF_BASE_MS`).
pub(crate) fn compute_defer_backoff(consecutive_defers: u32) -> Duration {
    let base_ms = std::env::var("ORBIT_DEFER_BACKOFF_BASE_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(1000)
        .clamp(25, 5000);
    if consecutive_defers <= 1 {
        let first_ms = std::env::var("ORBIT_DEFER_FIRST_RETRY_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or_else(|| base_ms.min(400))
            .clamp(25, 2000);
        return Duration::from_millis(first_ms);
    }
    let shift = consecutive_defers.saturating_sub(2).min(3);
    let ms = base_ms.saturating_mul(1u64 << shift).min(5000);
    Duration::from_millis(ms)
}

fn infer_role_token(text: &str) -> Option<String> {
    let first = text.split_whitespace().next()?.to_ascii_lowercase();
    let prefix = first
        .split(['/', ':', '—', '–', '-', '@'])
        .next()
        .unwrap_or(&first);
    match prefix {
        "planner" | "executor" | "reviewer" | "solo" => Some(prefix.to_string()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn record_superseded(
    cfg: &LaneConfig,
    root: &Path,
    ticket: &InboxMessage,
    role: &str,
    session_id: Option<&str>,
    transport: &str,
    detail: String,
    local_effects: &mut Vec<EffectRecord>,
) -> LaneOutcome {
    let attempt = EffectJournal::attempt_count_for_ticket(local_effects, &ticket.id);
    let ts = now_board_timestamp();
    let rec = EffectRecord {
        effect_id: EffectRecord::make_id(&ticket.id, EffectStatus::Superseded, attempt, &ts),
        ticket_id: ticket.id.clone(),
        task_id: ticket.task_id.clone(),
        target_role: role.to_string(),
        session_id: session_id.map(str::to_string),
        transport: transport.to_string(),
        status: EffectStatus::Superseded,
        attempt,
        detail: detail.clone(),
        card_id: None,
        ts,
        defer_reason: None,
        deferred_since_ms: None,
        next_retry_at_ms: None,
        consecutive_defers: None,
    };
    let _ = EffectJournal::append(root, &rec, cfg.timeout_secs);
    local_effects.push(rec);
    LaneOutcome {
        role: role.to_string(),
        ticket_id: ticket.id.clone(),
        task_id: ticket.task_id.clone(),
        transport: transport.to_string(),
        status: EffectStatus::Superseded,
        detail,
        card_id: None,
    }
}

impl DaemonRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of `(task_id, role)` workers currently executing in the background.
    pub fn active_worker_count(&self) -> usize {
        self.active_lanes.len()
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
    /// 2. Harvest outcomes from any background `(task_id, role)` workers that completed since the last tick.
    /// 3. Spawn background workers for idle `(task_id, role)` lanes that have pending `wake` tickets
    ///    (respecting per-ticket defer backoff), returning immediately.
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
        let finished_lanes: Vec<(String, String, String)> = self
            .active_lanes
            .iter()
            .filter(|(_, h)| h.is_finished())
            .map(|(k, _)| k.clone())
            .collect();
        for lane_key in finished_lanes {
            if let Some(handle) = self.active_lanes.remove(&lane_key)
                && let Ok(mut items) = handle.await
            {
                self.record_backoff_from_outcomes(&items);
                lane_outcomes.append(&mut items);
            }
        }

        let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
        let all_effects = EffectJournal::read_all(&canonical)?;
        let latest_effects = EffectJournal::latest_by_ticket(&all_effects);
        self.deferred_backoff
            .retain(|tid, _| !EffectJournal::is_ticket_terminal(&latest_effects, tid));
        let sessions = list_sessions(&canonical, None)?;
        let now = tokio::time::Instant::now();

        for role in ROLE_LANES {
            let msgs = match ro.read_inbox(role) {
                Ok(msgs) => msgs,
                Err(e) => {
                    eprintln!("orbitd: error reading inbox '{role}': {e}");
                    continue;
                }
            };
            // Group ALL non-terminal wake tickets per `(task_id, role, target_seat)` BEFORE
            // checking `deferred_backoff` so a newer/forced wake cleanly supersedes any sleeping
            // deferred ticket for the SAME seat while keeping sibling seats in the same role
            // isolated in independent coalescing buckets and worker lanes.
            let mut by_task_seat: BTreeMap<(String, String), Vec<InboxMessage>> = BTreeMap::new();
            for m in msgs.into_iter().filter(|m| {
                m.kind == "wake" && !EffectJournal::is_ticket_terminal(&latest_effects, &m.id)
            }) {
                let seat_key = effective_seat_key(&m, role, &sessions);
                by_task_seat
                    .entry((m.task_id.clone(), seat_key))
                    .or_default()
                    .push(m);
            }
            for ((task_id, seat_key), task_tickets) in by_task_seat {
                let lane_key = (task_id, role.to_string(), seat_key);
                if self.active_lanes.contains_key(&lane_key) {
                    continue;
                }
                if task_tickets.iter().any(|t| {
                    latest_effects
                        .get(&t.id)
                        .is_some_and(|rec| rec.status == EffectStatus::InFlight)
                }) {
                    continue;
                }
                let effective_force = task_tickets.iter().any(|t| t.force);
                let Some(latest_ticket) = task_tickets.last() else {
                    continue;
                };
                if !effective_force
                    && self
                        .deferred_backoff
                        .get(&latest_ticket.id)
                        .is_some_and(|(until, _)| now < *until)
                {
                    continue;
                }
                let prior_defers = self
                    .deferred_backoff
                    .get(&latest_ticket.id)
                    .map(|(_, c)| *c)
                    .unwrap_or(0);
                // Prune any older tickets that are about to be superseded by `latest_ticket`.
                for older in &task_tickets[..task_tickets.len().saturating_sub(1)] {
                    self.deferred_backoff.remove(&older.id);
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
                        task_tickets,
                        lane_sessions,
                        lane_effects,
                        prior_defers,
                    )
                    .await
                });
                self.active_lanes.insert(lane_key, handle);
            }
        }

        Ok(TickReport {
            root: canonical.display().to_string(),
            skipped_untrusted: false,
            recovered_stranded,
            lane_outcomes,
        })
    }

    /// Await all currently running background `(task_id, role)` workers to completion and return their outcomes.
    pub async fn drain_active_lanes(&mut self) -> Vec<LaneOutcome> {
        let handles: Vec<_> = std::mem::take(&mut self.active_lanes)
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

    /// Cleanly abort/drain background `(task_id, role)` workers on daemon shutdown.
    pub async fn shutdown(&mut self) {
        let handles: Vec<_> = std::mem::take(&mut self.active_lanes)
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
/// 2. Spawn isolated concurrent per-`(task_id, role)` `EffectWorker` lanes
///    so a stalled transport in one task or role NEVER blocks other tasks, roles, or `orbit-core`.
pub async fn run_tick(cfg: &LaneConfig) -> Result<TickReport, OrbitError> {
    let canonical = validate_canonical_root(&cfg.root)?;
    let recovered_stranded = recover_stranded_effects(&canonical, cfg.timeout_secs)?;

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let all_effects = EffectJournal::read_all(&canonical)?;
    let latest_effects = EffectJournal::latest_by_ticket(&all_effects);
    let sessions = list_sessions(&canonical, None)?;

    let mut handles = Vec::new();
    for role in ROLE_LANES {
        let msgs = match ro.read_inbox(role) {
            Ok(msgs) => msgs,
            Err(e) => {
                eprintln!("orbitd: error reading inbox '{role}': {e}");
                continue;
            }
        };
        let mut by_task_seat: BTreeMap<(String, String), Vec<InboxMessage>> = BTreeMap::new();
        for m in msgs.into_iter().filter(|m| {
            m.kind == "wake" && !EffectJournal::is_ticket_terminal(&latest_effects, &m.id)
        }) {
            let seat_key = effective_seat_key(&m, role, &sessions);
            by_task_seat
                .entry((m.task_id.clone(), seat_key))
                .or_default()
                .push(m);
        }
        for (_key, task_tickets) in by_task_seat {
            if task_tickets.iter().any(|t| {
                latest_effects
                    .get(&t.id)
                    .is_some_and(|rec| rec.status == EffectStatus::InFlight)
            }) {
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
                    task_tickets,
                    lane_sessions,
                    lane_effects,
                    0,
                )
                .await
            }));
        }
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
    prior_consecutive_defers: u32,
) -> Vec<LaneOutcome> {
    let mut outcomes = Vec::new();
    let mut local_effects = initial_effects;
    let effective_force = tickets.iter().any(|t| t.force);

    // Coalesce multiple pending wake tickets for the same `(task_id, role, target_seat)`: retire
    // all older tickets as `Superseded` and deliver only the latest ticket (preserving `force` if
    // any ticket in the coalesced batch requested `--force`).
    if tickets.len() > 1 {
        let latest_id = tickets.last().map(|t| t.id.clone()).unwrap_or_default();
        for older in &tickets[..tickets.len() - 1] {
            let outcome = record_superseded(
                &cfg,
                &root,
                older,
                &role,
                older.target_seat.as_deref(),
                "coalesced",
                format!("superseded by newer wake ticket '{latest_id}'"),
                &mut local_effects,
            );
            outcomes.push(outcome);
        }
    }

    if let Some(latest_ticket) = tickets.last() {
        let mut ticket = latest_ticket.clone();
        if effective_force {
            ticket.force = true;
        }
        let outcome = process_single_ticket(
            &cfg,
            &root,
            &role,
            &ticket,
            &sessions,
            &mut local_effects,
            prior_consecutive_defers,
        )
        .await;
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
    prior_consecutive_defers: u32,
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

    // Pre-injection stale/superseded guard:
    // 1. If the task is already closed (`done` / `cancelled`), retire without injecting.
    if task.state.is_terminal() {
        return record_superseded(
            cfg,
            root,
            ticket,
            role,
            None,
            "policy",
            format!(
                "superseded: task '{}' is already in terminal state '{}'",
                task.task_id,
                task.state.as_str()
            ),
            local_effects,
        );
    }

    // 2. If `!ticket.force` and the board moved past `ticket.board_revision`, check using the
    //    exact `origin_event_id` (or `wake_<ev_id>`) whether `role` already recorded a newer
    //    handoff after `ticket`'s originating event AND ownership (`task.next`) moved away from
    //    `role`. Never guess by minute-precision timestamps.
    if !ticket.force
        && !ticket.board_revision.is_empty()
        && task.board_revision != ticket.board_revision
        && infer_role_token(&task.next).as_deref() != Some(role)
        && let Some(origin_ev_id) = ticket
            .origin_event_id
            .as_deref()
            .or_else(|| ticket.id.strip_prefix("wake_"))
        && let Ok(events) = ro.get_events(&ticket.task_id, &EventQuery::default())
        && let Some(idx) = events.iter().position(|e| e.id == origin_ev_id)
    {
        let role_acted_after = events[idx + 1..].iter().any(|e| {
            e.kind == EventKind::Handoff
                && match ticket
                    .target_seat
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(seat) => e.actor == seat,
                    None => infer_role_token(&e.actor).as_deref() == Some(role),
                }
        });
        if role_acted_after {
            let short_old = &ticket.board_revision[..ticket.board_revision.len().min(8)];
            let short_cur = &task.board_revision[..task.board_revision.len().min(8)];
            return record_superseded(
                cfg,
                root,
                ticket,
                role,
                ticket.target_seat.as_deref(),
                "policy",
                format!(
                    "superseded: role '{role}' already advanced task '{}' from rev {short_old} to {short_cur}",
                    task.task_id
                ),
                local_effects,
            );
        }
    }

    let requested_seat = ticket
        .target_seat
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let seat_opt = match requested_seat {
        Some(target_seat) => sessions
            .iter()
            .find(|s| s.task_id == ticket.task_id && s.role == role && s.session_id == target_seat)
            .cloned(),
        None => sessions
            .iter()
            .find(|s| s.task_id == ticket.task_id && s.role == role)
            .cloned(),
    };
    let Some(seat) = seat_opt else {
        let detail = match requested_seat {
            Some(target_seat) => format!(
                "Seat '{target_seat}' for role '{role}' on task '{}' is not bound; run `/bind-task` (orbitd never spawns agents)",
                ticket.task_id
            ),
            None => format!(
                "Role '{role}' on task '{}' has no bound seat; run `/bind-task` (orbitd never spawns agents)",
                ticket.task_id
            ),
        };
        return record_fail_closed(
            cfg,
            root,
            ticket,
            role,
            requested_seat,
            "none",
            "role_unbound",
            detail,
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
                defer_reason: None,
                deferred_since_ms: None,
                next_retry_at_ms: None,
                consecutive_defers: None,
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
                        defer_reason: None,
                        deferred_since_ms: None,
                        next_retry_at_ms: None,
                        consecutive_defers: None,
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
    let prev_deferred = local_effects
        .iter()
        .rev()
        .find(|e| e.ticket_id == ticket.id)
        .filter(|e| e.status == EffectStatus::Deferred)
        .cloned();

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
            let is_tmux_copy_mode = readiness
                .payload
                .as_ref()
                .and_then(|p| p.get("tmux_copy_mode"))
                .and_then(Value::as_bool)
                == Some(true);
            // `--force` skips soft deferral gates (`draft`, `busy`, `modal`, `scroll`, `streaming`),
            // while still protecting `tmux` copy-mode (where `send-keys` cannot reach the agent)
            // and all `FailedClosed` invariants (seat liveness, bare-shell, password prompt).
            if !(ticket.force && !is_tmux_copy_mode) {
                let now_ms = EffectRecord::now_epoch_ms();
                let reason = infer_defer_reason(&readiness.detail, readiness.payload.as_ref());
                let prev_count = prior_consecutive_defers.max(
                    prev_deferred
                        .as_ref()
                        .and_then(|e| e.consecutive_defers)
                        .unwrap_or(0),
                );
                let next_count = prev_count.saturating_add(1);
                let deferred_since_ms = prev_deferred
                    .as_ref()
                    .and_then(|e| e.deferred_since_ms)
                    .unwrap_or(now_ms);
                let retry_delay_ms = compute_defer_backoff(next_count).as_millis() as u64;
                let next_retry_at_ms = now_ms.saturating_add(retry_delay_ms);

                let reason_changed = prev_deferred
                    .as_ref()
                    .and_then(|e| e.defer_reason.as_deref())
                    != Some(reason.as_str());
                let detail_changed = prev_deferred.as_ref().map(|e| e.detail.as_str())
                    != Some(readiness.detail.as_str());
                let prev_retry_stale = prev_deferred
                    .as_ref()
                    .and_then(|e| e.next_retry_at_ms)
                    .is_none_or(|prev_at| now_ms >= prev_at.saturating_add(15_000));
                if prev_deferred.is_none() || reason_changed || detail_changed || prev_retry_stale {
                    let ts = now_board_timestamp();
                    let rec = EffectRecord {
                        effect_id: EffectRecord::make_id(
                            &ticket.id,
                            EffectStatus::Deferred,
                            next_count,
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
                        defer_reason: Some(reason),
                        deferred_since_ms: Some(deferred_since_ms),
                        next_retry_at_ms: Some(next_retry_at_ms),
                        consecutive_defers: Some(next_count),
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
        detail: if ticket.force {
            format!("dispatching via {} (--force)", seat.transport.as_str())
        } else {
            format!("dispatching via {}", seat.transport.as_str())
        },
        card_id: None,
        ts: now_board_timestamp(),
        defer_reason: None,
        deferred_since_ms: None,
        next_retry_at_ms: None,
        consecutive_defers: None,
    };
    // Atomically claim `InFlight` under lock after async `check_readiness`: if a concurrent
    // `handoff` retired this ticket as `Superseded` (or another worker claimed it) while
    // `check_readiness` ran, abort cleanly with ZERO bytes injected!
    match EffectJournal::try_transition_to_in_flight(root, &in_flight, cfg.timeout_secs) {
        Ok(Some(existing)) => {
            local_effects.push(existing.clone());
            return LaneOutcome {
                role: role.to_string(),
                ticket_id: ticket.id.clone(),
                task_id: ticket.task_id.clone(),
                transport: existing.transport,
                status: existing.status,
                detail: existing.detail,
                card_id: existing.card_id,
            };
        }
        Ok(None) => {
            local_effects.push(in_flight);
        }
        Err(_) => {
            let _ = EffectJournal::append(root, &in_flight, cfg.timeout_secs);
            local_effects.push(in_flight);
        }
    }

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
                defer_reason: None,
                deferred_since_ms: None,
                next_retry_at_ms: None,
                consecutive_defers: None,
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
            let now_ms = EffectRecord::now_epoch_ms();
            let reason = infer_defer_reason(&receipt.detail, receipt.response_payload.as_ref());
            let prev_count = prior_consecutive_defers.max(
                prev_deferred
                    .as_ref()
                    .and_then(|e| e.consecutive_defers)
                    .unwrap_or(0),
            );
            let next_count = prev_count.saturating_add(1);
            let deferred_since_ms = prev_deferred
                .as_ref()
                .and_then(|e| e.deferred_since_ms)
                .unwrap_or(now_ms);
            let retry_delay_ms = compute_defer_backoff(next_count).as_millis() as u64;
            let ts = now_board_timestamp();
            let rec = EffectRecord {
                effect_id: EffectRecord::make_id(
                    &ticket.id,
                    EffectStatus::Deferred,
                    next_count,
                    &ts,
                ),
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
                defer_reason: Some(reason),
                deferred_since_ms: Some(deferred_since_ms),
                next_retry_at_ms: Some(now_ms.saturating_add(retry_delay_ms)),
                consecutive_defers: Some(next_count),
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
        defer_reason: None,
        deferred_since_ms: None,
        next_retry_at_ms: None,
        consecutive_defers: None,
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
