//! Seat observations and ticket bookkeeping. The watchdog never dispatches wakes.
use crate::{
    LaneConfig, ReadinessReport, ReadinessState, TransportConfig, WakeContext,
    lanes::{compute_defer_backoff, next_targets_lane},
    transport,
};
use orbit_core::{
    OrbitError,
    storage::{AnswerCardRequest, EventQuery, JsonlDirStorage, OpenCardRequest, OpenMode, Storage},
    v5::{
        acp_catalog::is_local_host,
        acp_events::now_epoch_ms,
        evaluate_pid_liveness,
        schema::{
            CardStatus, DecisionCardKind, EventKind, ExecutionMode, LivenessState, TaskStateV5,
            V5_EVENTS_FILE, WorkState,
        },
        seat_status::{
            SeatRuntimeState as State, SeatRuntimeStatus as Status, SeatStatusSource as Source,
            is_seat_status_fresh, read_seat_status, recover_seat_status, update_wake_status,
            upsert_seat_status,
        },
        sessions::{SessionRecord, TransportKind, refresh_seat_pid},
    },
};
use serde_json::json;
use std::{
    path::Path,
    time::{Duration, UNIX_EPOCH},
};
use tokio::{task::JoinHandle, time::Instant};

fn setting(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}
fn seconds(key: &str, default: u64) -> u64 {
    setting(key, default).saturating_mul(1000)
}

fn current(root: &Path, seat: &SessionRecord) -> Option<Status> {
    read_seat_status(root, &seat.task_id, &seat.seat_key())
        .ok()
        .flatten()
        .filter(|s| s.session_id == seat.session_id)
}
fn authoritative(s: &Status) -> bool {
    // `Source::Termd` is strictly reserved for structured OSC 7501 telemetry from `orbit-termd`
    // (heuristic screen probes remain `Source::Probe`).
    matches!(s.source, Source::Hook | Source::Acp | Source::Termd)
}

pub(crate) fn readiness(ctx: &WakeContext) -> Option<ReadinessReport> {
    let s = current(&ctx.root, &ctx.session)?;
    if s.state == State::Crashed {
        return Some(ReadinessReport {
            state: ReadinessState::FailedClosed {
                reason: "seat_crashed".into(),
            },
            detail: s.detail,
            payload: None,
        });
    }
    if !authoritative(&s) || !is_seat_status_fresh(&s, now_epoch_ms()) {
        return None;
    }
    let (detail, payload) = match s.state {
        State::Working => (
            "hook_working=true, busy=true",
            json!({"hook_working":true,"busy":true}),
        ),
        State::Blocked => (
            "hook_blocked=true, blocked=true",
            json!({"hook_blocked":true,"blocked":true}),
        ),
        _ => return None,
    };
    Some(ReadinessReport {
        state: ReadinessState::Deferred,
        detail: detail.into(),
        payload: Some(payload),
    })
}

fn fresh_working(s: &Status) -> bool {
    authoritative(s) && s.state == State::Working && is_seat_status_fresh(s, now_epoch_ms())
}

pub(crate) fn has_fresh_authoritative_working(ctx: &WakeContext) -> bool {
    current(&ctx.root, &ctx.session)
        .as_ref()
        .is_some_and(fresh_working)
}

pub(crate) fn has_fresh_authoritative_idle(ctx: &WakeContext) -> bool {
    let Some(s) = current(&ctx.root, &ctx.session) else {
        return false;
    };
    authoritative(&s) && s.state == State::Idle && is_seat_status_fresh(&s, now_epoch_ms())
}

pub(crate) fn became_idle(
    root: &Path,
    seats: &[SessionRecord],
    lane: &(String, String, String),
    ticket: &str,
) -> bool {
    seats
        .iter()
        .find(|s| {
            s.task_id == lane.0
                && s.role == lane.1
                && (s.session_id == lane.2 || s.seat_key() == lane.2)
        })
        .and_then(|seat| current(root, seat))
        .is_some_and(|s| {
            authoritative(&s)
                && s.state == State::Idle
                && s.deferred.as_ref().is_some_and(|d| {
                    let last = d.next_retry_at_ms.saturating_sub(
                        compute_defer_backoff(d.consecutive_defers).as_millis() as u64,
                    );
                    d.ticket_id == ticket && s.updated_at_ms > last
                })
        })
}

pub(crate) fn clear_deferred(root: &Path, seats: &[SessionRecord], task: &str, ticket: &str) {
    for seat in seats.iter().filter(|s| s.task_id == task) {
        let matches = |s: &Status| s.deferred.as_ref().is_some_and(|d| d.ticket_id == ticket);
        if current(root, seat).as_ref().is_some_and(matches) {
            let _ = update_wake_status(root, seat, now_epoch_ms(), |s, _| {
                if !matches(s) {
                    return false;
                }
                s.deferred = None;
                true
            });
        }
    }
}

fn explicit_ack(s: &Status, delivered: u64) -> bool {
    authoritative(s) && s.last_event == "wake_ack" && s.updated_at_ms >= delivered
}

fn starts_turn(s: &Status, delivered: u64) -> bool {
    authoritative(s)
        && !matches!(s.last_event.as_str(), "compact" | "heartbeat" | "wake_ack")
        && matches!(s.state, State::Working | State::Blocked)
        && s.state_since_ms >= delivered
}

fn acknowledge(s: &mut Status) {
    if let Some(id) = s.pending_ack_ticket_id.take() {
        s.acked_ticket_id = Some(id);
        s.ack_wait_for_idle = false;
        s.unacked = false;
        if s.detail.starts_with("unacked wake (") {
            s.detail.clear()
        }
    }
}

pub(crate) fn delivered(ctx: &WakeContext, started: u64, event: Option<String>) {
    let now = now_epoch_ms();
    let receipt_ts = started.min(now);
    if let Err(e) = update_wake_status(&ctx.root, &ctx.session, receipt_ts, |s, _| {
        s.deferred = None;
        s.pending_ack_ticket_id = Some(ctx.ticket.id.clone());
        s.delivered_at_ms = Some(receipt_ts);
        s.delivered_event_id = event;
        s.unacked = false;
        if s.detail.starts_with("unacked wake (") {
            s.detail.clear()
        }
        // A fast hook can arrive between the send and the verified receipt.
        s.ack_wait_for_idle = authoritative(s)
            && matches!(s.state, State::Working | State::Blocked)
            && s.state_since_ms < started;
        if explicit_ack(s, started)
            || (!s.ack_wait_for_idle
                && (ctx.session.transport == TransportKind::Acp || starts_turn(s, started)))
        {
            acknowledge(s)
        }
        true
    }) {
        eprintln!("orbitd: recording wake receipt: {e}")
    }
}

pub(crate) fn acp(ctx: &WakeContext, state: State, event: &str) {
    let mut s = Status::new(&ctx.session, state, Source::Acp, now_epoch_ms());
    s.last_event = event.into();
    if let Err(e) = upsert_seat_status(&ctx.root, s) {
        eprintln!("orbitd: tracking ACP turn: {e}")
    }
}

#[derive(Default)]
pub(crate) struct Watchdog {
    last: Option<Instant>,
    worker: Option<JoinHandle<()>>,
}
impl Watchdog {
    pub fn schedule(
        &mut self,
        cfg: &LaneConfig,
        seats: &[SessionRecord],
        active: impl Fn(&SessionRecord) -> bool,
        latest: &std::collections::BTreeMap<String, crate::EffectRecord>,
    ) {
        if self.worker.as_ref().is_some_and(|h| !h.is_finished())
            || self.last.is_some_and(|t| {
                t.elapsed() < Duration::from_millis(setting("ORBIT_WATCHDOG_INTERVAL_MS", 2000))
            })
        {
            return;
        }
        self.last = Some(Instant::now());
        let cfg = cfg.clone();
        let seats: Vec<_> = seats.iter().filter(|seat| !active(seat)).cloned().collect();
        if seats.is_empty() {
            return;
        }
        // Retirements initiated outside this daemon (e.g. handoff) have no lane outcome.
        let terminal: std::collections::HashSet<_> = latest
            .values()
            .filter(|r| r.status.is_terminal())
            .map(|r| r.ticket_id.clone())
            .collect();
        self.worker = Some(tokio::spawn(async move {
            let config = TransportConfig::for_root(Some(&cfg.root));
            for seat in &seats {
                tokio::task::yield_now().await;
                if let Some(d) = current(&cfg.root, seat).and_then(|s| s.deferred)
                    && terminal.contains(&d.ticket_id)
                {
                    clear_deferred(
                        &cfg.root,
                        std::slice::from_ref(seat),
                        &seat.task_id,
                        &d.ticket_id,
                    );
                }
                if let Err(e) = inspect(&cfg, &config, seat, now_epoch_ms()).await {
                    eprintln!("orbitd: watchdog {}: {e}", seat.session_id)
                }
            }
        }));
    }
    pub fn stop(&mut self) {
        if let Some(h) = self.worker.take() {
            h.abort()
        }
    }
}
impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop()
    }
}

async fn recover_reopened_pid(seat: &SessionRecord, config: &TransportConfig) -> Option<u32> {
    if !is_local_host(seat.host.as_deref()) {
        return None;
    }
    let handle = seat.handle.as_deref()?;
    let harness = seat.harness.as_deref();
    let pid = match seat.transport {
        TransportKind::NativeTermd => {
            let summary = transport::native_termd::query_session_summary(handle, config)
                .await
                .ok()
                .flatten()?;
            if summary.liveness != orbit_protocol::TermLiveness::Live {
                return None;
            }
            if let Some(expected_gen) = seat.termd_generation
                && expected_gen != summary.generation
            {
                return None;
            }
            summary.child_pid?
        }
        TransportKind::RexBlock => transport::rex::live_agent_pid(handle, harness, config).await?,
        TransportKind::HerdrPane => {
            transport::herdr::live_agent_pid(handle, harness, config).await?
        }
        TransportKind::TmuxPane => transport::tmux::live_agent_pid(handle, harness, config).await?,
        _ => return None,
    };
    (evaluate_pid_liveness(Some(pid), seat.host.as_deref()) == LivenessState::Live).then_some(pid)
}

async fn crash_reason(
    seat: &SessionRecord,
    status: Option<&Status>,
    config: &TransportConfig,
) -> Option<String> {
    if !is_local_host(seat.host.as_deref()) || seat.transport == TransportKind::ColdResume {
        return None;
    }
    if seat.transport == TransportKind::NativeTermd
        && let Some(handle) = seat.handle.as_deref()
    {
        match transport::native_termd::query_session_summary(handle, config).await {
            Ok(Some(summary)) => match classify_termd_summary(seat, &summary) {
                TermdSyncOutcome::CleanExit | TermdSyncOutcome::Live => return None,
                TermdSyncOutcome::Crashed(reason) => return Some(reason),
                TermdSyncOutcome::SessionNotFound => {
                    return Some("native_termd session not found".into());
                }
            },
            Ok(None) => {
                return Some("native_termd session not found".into());
            }
            Err(_) => {
                // `termd` unreachable right now; avoid false Crashed until live transport check.
                return None;
            }
        }
    }
    if seat.liveness == LivenessState::Exited
        || evaluate_pid_liveness(seat.pid, seat.host.as_deref()) == LivenessState::Exited
    {
        return Some("agent process exited".into());
    }
    if status.and_then(|s| s.pid).is_some_and(|pid| {
        evaluate_pid_liveness(Some(pid), seat.host.as_deref()) == LivenessState::Exited
    }) {
        // The pane can restart between the tick's initial probe and this decision.
        return recover_reopened_pid(seat, config)
            .await
            .is_none()
            .then(|| "agent process exited".into());
    }
    if !transport::is_known_agent_harness(seat.harness.as_deref()) {
        return None;
    }
    let handle = seat.handle.as_deref()?;
    let harness = seat.harness.as_deref();
    let working = status.is_some_and(fresh_working);
    match seat.transport {
        TransportKind::TmuxPane => {
            transport::tmux::watchdog_probe(handle, harness, working, config).await
        }
        TransportKind::RexBlock => {
            transport::rex::watchdog_probe(handle, harness, working, config).await
        }
        TransportKind::HerdrPane => {
            transport::herdr::watchdog_probe(handle, harness, working, config).await
        }
        _ => None,
    }
}

fn owns(task: &TaskStateV5, seat: &SessionRecord) -> bool {
    next_targets_lane(
        &task.next,
        &seat.role,
        Some(&seat.seat_key()),
        &[],
        &task.task_id,
    ) && (seat.slot.is_none()
        || task.next.contains(&seat.seat_key())
        || task.seats.values().filter(|s| s.role == seat.role).count() == 1)
}

fn events_modified_ms(root: &Path, seat: &SessionRecord) -> Result<u64, OrbitError> {
    let path = orbit_core::root::safe_relative_path(
        root,
        &format!(".orbit/tasks/{}/{V5_EVENTS_FILE}", seat.task_id),
        false,
    )?;
    Ok(path
        .metadata()?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64)
}

fn acted(
    root: &Path,
    db: &JsonlDirStorage,
    seat: &SessionRecord,
    event: Option<&str>,
    delivered: u64,
) -> bool {
    let Some(id) = event else { return false };
    let Ok(events) = db.get_events(&seat.task_id, &EventQuery::default()) else {
        return false;
    };
    let key = seat.seat_key();
    let handoff = |e: &orbit_core::v5::schema::OrbitEvent| {
        e.kind == EventKind::Handoff && (e.actor == seat.session_id || e.actor == key)
    };
    if let Some(i) = events.iter().position(|e| e.id == id) {
        return events[i + 1..].iter().any(handoff);
    }
    // Compaction can archive the fence. Board times have only local minute precision.
    if !events_modified_ms(root, seat).is_ok_and(|mtime| mtime >= delivered) {
        return false;
    }
    let floor = delivered / 60_000;
    events.iter().any(|e| {
        handoff(e)
            && chrono::NaiveDateTime::parse_from_str(&e.ts, "%Y-%m-%d %H:%M")
                .ok()
                .and_then(|ts| ts.and_local_timezone(chrono::Local).single())
                .and_then(|ts| u64::try_from(ts.timestamp_millis()).ok())
                .is_some_and(|ms| ms / 60_000 >= floor)
    })
}

// Walk only the current ownership interval. A handoff by the owner is progress
// even when the owner deliberately retains Next.
fn owner_handed_off(db: &JsonlDirStorage, seat: &SessionRecord) -> Result<bool, OrbitError> {
    for event in db
        .get_events(&seat.task_id, &EventQuery::default())?
        .iter()
        .rev()
    {
        if let Some(next) = event.payload.get("next").and_then(|v| v.as_str())
            && !next_targets_lane(next, &seat.role, Some(&seat.seat_key()), &[], &seat.task_id)
        {
            break;
        }
        if event.kind == EventKind::Handoff
            && (event.actor == seat.session_id || event.actor == seat.seat_key())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn resolve_crash_cards(root: &Path, seat: &SessionRecord) -> Result<(), OrbitError> {
    let mut db = JsonlDirStorage::open(root, OpenMode::ReadWrite)?;
    let task = db.get_task(&seat.task_id)?;
    let key = seat.seat_key();
    if task.state.is_terminal()
        || task
            .seats
            .get(&key)
            .is_none_or(|s| s.session_id != seat.session_id)
    {
        return Ok(());
    }
    let tag = format!("seat:{key}");
    for card in task.cards.into_iter().filter(|c| {
        c.status == CardStatus::Pending
            && c.context_refs.contains(&tag)
            && c.context_refs.iter().any(|r| r == "daemon:seat_crashed")
    }) {
        db.answer_card(AnswerCardRequest {
            task_id: seat.task_id.clone(),
            card_id: card.id,
            actor: "solo/orbitd".into(),
            status: CardStatus::Dismissed,
            value: json!(null),
            note: Some("seat recovered in place".into()),
            op_id: None,
        })?;
    }
    Ok(())
}

fn crash_card(root: &Path, seat: &SessionRecord, s: &Status) -> Result<(), OrbitError> {
    let mut db = JsonlDirStorage::open(root, OpenMode::ReadWrite)?;
    let task = db.get_task(&seat.task_id)?;
    let key = seat.seat_key();
    let tag = format!("seat:{key}");
    if task.state.is_terminal()
        || !owns(&task, seat)
        || task
            .seats
            .get(&key)
            .is_none_or(|x| x.session_id != seat.session_id)
        || task.cards.iter().any(|c| {
            c.status == CardStatus::Pending
                && c.context_refs.contains(&tag)
                && c.context_refs.iter().any(|r| r == "daemon:seat_crashed")
        })
    {
        return Ok(());
    }
    db.open_card(OpenCardRequest {
        task_id: seat.task_id.clone(),
        actor: "solo/orbitd".into(),
        slice_id: None,
        title: format!("Wake gate (seat_crashed) for {key}"),
        prompt: format!(
            "{}: {}. Restart or rebind this seat before continuing.",
            seat.session_id, s.detail
        ),
        context_refs: vec!["daemon:seat_crashed".into(), tag],
        kind: DecisionCardKind::Confirm {
            default: Some(false),
            confirm_label: Some("Acknowledge".into()),
            cancel_label: Some("Keep paused".into()),
        },
        timeout_at: None,
        op_id: Some(format!(
            "crash-{}-{}",
            key.replace(':', "-"),
            s.state_since_ms
        )),
    })?;
    Ok(())
}

fn parse_termd_osc7501_state(summary: &str) -> Option<State> {
    let lead = summary
        .split(|c: char| c.is_whitespace() || c == ':' || c == '(')
        .next()?
        .trim()
        .to_ascii_lowercase();
    match lead.as_str() {
        "working" => Some(State::Working),
        "blocked" => Some(State::Blocked),
        "idle" | "done" | "error" => Some(State::Idle),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TermdSyncOutcome {
    Live,
    CleanExit,
    SessionNotFound,
    Crashed(String),
}

fn classify_termd_summary(
    seat: &SessionRecord,
    summary: &orbit_protocol::SessionSummary,
) -> TermdSyncOutcome {
    // Generation mismatch ALWAYS takes precedence over exit_code == 0 so a wrong-generation
    // session can never be treated as a clean exit or heal an older crash.
    if let Some(expected_gen) = seat.termd_generation
        && expected_gen != summary.generation
    {
        return TermdSyncOutcome::Crashed(format!(
            "native_termd generation mismatch (seat={expected_gen}, live={})",
            summary.generation
        ));
    }
    if summary.liveness == orbit_protocol::TermLiveness::Exited {
        if summary.exit_code == Some(0) && summary.signal.is_none() {
            return TermdSyncOutcome::CleanExit;
        }
        let reason = match (summary.exit_code, summary.signal.as_deref()) {
            (Some(code), _) => format!("native_termd session exited (code {code})"),
            (None, Some(sig)) => format!("native_termd session exited (signal {sig})"),
            (None, None) => "native_termd session exited".to_string(),
        };
        return TermdSyncOutcome::Crashed(reason);
    }
    TermdSyncOutcome::Live
}

fn record_termd_clean_exit(
    root: &Path,
    seat: &SessionRecord,
    expected_seq: u64,
    now: u64,
) -> Result<bool, OrbitError> {
    update_wake_status(root, seat, now, |s, _| {
        if s.seq != expected_seq {
            return false;
        }
        s.source = Source::Termd;
        s.state = State::Idle;
        s.last_event = "session_end".into();
        s.detail = "native_termd session exited cleanly (code 0)".into();
        s.state_since_ms = now;
        s.updated_at_ms = now;
        s.pending_ack_ticket_id = None;
        s.unacked = false;
        s.ack_wait_for_idle = false;
        s.deferred = None;
        true
    })
}

async fn sync_native_termd_osc_status(
    root: &Path,
    seat: &SessionRecord,
    config: &TransportConfig,
    now: u64,
    allow_osc_upsert: bool,
) -> Result<TermdSyncOutcome, OrbitError> {
    if seat.transport != TransportKind::NativeTermd || !is_local_host(seat.host.as_deref()) {
        return Ok(TermdSyncOutcome::Live);
    }
    let Some(handle) = seat.handle.as_deref() else {
        return Ok(TermdSyncOutcome::Live);
    };
    match transport::native_termd::query_session_summary(handle, config).await {
        Ok(Some(summary)) => {
            let outcome = classify_termd_summary(seat, &summary);
            if outcome != TermdSyncOutcome::Live {
                return Ok(outcome);
            }
            if allow_osc_upsert
                && let Some(osc_summary) = summary.osc_7501_summary.as_deref()
                && let Some(state) = parse_termd_osc7501_state(osc_summary)
            {
                let event_ts = summary.osc_7501_updated_at_ms.unwrap_or(now);
                let unchanged = current(root, seat).is_some_and(|old| {
                    old.source == Source::Termd
                        && old.state == state
                        && old.detail == osc_summary
                        && old.updated_at_ms >= event_ts
                });
                if !unchanged {
                    let mut status = Status::new(seat, state, Source::Termd, event_ts);
                    status.last_event = "osc7501".into();
                    status.detail = osc_summary.to_string();
                    let _ = upsert_seat_status(root, status)?;
                }
            }
            Ok(TermdSyncOutcome::Live)
        }
        Ok(None) => Ok(TermdSyncOutcome::SessionNotFound),
        Err(_) => Ok(TermdSyncOutcome::Live),
    }
}

async fn inspect(
    cfg: &LaneConfig,
    config: &TransportConfig,
    seat: &SessionRecord,
    now: u64,
) -> Result<(), OrbitError> {
    let root = &cfg.root;
    let db = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
    let task = db.get_task(&seat.task_id)?;
    if task.state.is_terminal() {
        return Ok(());
    }
    let mut old = current(root, seat);
    let seat_dead = seat.liveness == LivenessState::Exited
        || evaluate_pid_liveness(seat.pid, seat.host.as_deref()) == LivenessState::Exited;
    let status_needs_recovery = old.as_ref().is_some_and(|s| {
        s.state == State::Crashed
            || s.pid.is_some_and(|p| {
                evaluate_pid_liveness(Some(p), seat.host.as_deref()) == LivenessState::Exited
            })
    });
    if (seat_dead || status_needs_recovery)
        && let Some(new_pid) = recover_reopened_pid(seat, config).await
    {
        refresh_seat_pid(
            root,
            &seat.task_id,
            &seat.seat_key(),
            &seat.session_id,
            new_pid,
            None,
            2.0,
        )?;
        // Only reset seat-status when no status exists yet or the existing status is
        // Crashed / carries a dead PID. Never downgrade a live authoritative Hook:Working
        // report that raced ahead of a stale tick-start sessions snapshot.
        let old_is_live_authoritative = old.as_ref().is_some_and(|s| {
            matches!(s.source, Source::Acp | Source::Hook)
                && s.state != State::Crashed
                && !status_needs_recovery
        });
        if !old_is_live_authoritative {
            recover_seat_status(root, seat, new_pid, now, old.as_ref().map(|s| s.seq))?;
        }
        if task.cards.iter().any(|c| c.status == CardStatus::Pending) {
            resolve_crash_cards(root, seat)?;
        }
        return Ok(());
    }
    if old.is_none() && seat.liveness == LivenessState::Exited {
        return Ok(());
    }
    if let Some(s) = &old
        && s.state == State::Crashed
    {
        if seat.transport == TransportKind::NativeTermd
            && sync_native_termd_osc_status(root, seat, config, now, false).await?
                == TermdSyncOutcome::CleanExit
        {
            if record_termd_clean_exit(root, seat, s.seq, now)?
                && task.cards.iter().any(|c| c.status == CardStatus::Pending)
            {
                resolve_crash_cards(root, seat)?;
            }
            return Ok(());
        }
        if owns(&task, seat) {
            crash_card(root, seat, s)?
        }
        return Ok(());
    }
    let clean_exit = old
        .as_ref()
        .is_some_and(|s| s.state == State::Idle && s.last_event == "session_end");
    let termd_sync = if seat.transport == TransportKind::NativeTermd {
        // Always consult native termd facts even if a `SessionEnd` hook already landed,
        // so a subsequent non-zero exit / signal / generation mismatch is still detected.
        let outcome = sync_native_termd_osc_status(root, seat, config, now, !clean_exit).await?;
        if outcome == TermdSyncOutcome::Live && !clean_exit {
            old = current(root, seat);
        }
        outcome
    } else {
        TermdSyncOutcome::Live
    };
    if !clean_exit && termd_sync == TermdSyncOutcome::CleanExit {
        let seq = old.as_ref().map_or(0, |s| s.seq);
        if record_termd_clean_exit(root, seat, seq, now)?
            && task.cards.iter().any(|c| c.status == CardStatus::Pending)
        {
            resolve_crash_cards(root, seat)?;
        }
        return Ok(());
    }
    let crash = if seat.transport == TransportKind::NativeTermd {
        match termd_sync {
            TermdSyncOutcome::CleanExit => None,
            TermdSyncOutcome::Crashed(reason) => Some(reason),
            TermdSyncOutcome::SessionNotFound => {
                if clean_exit {
                    None
                } else {
                    Some("native_termd session not found".into())
                }
            }
            TermdSyncOutcome::Live => {
                if clean_exit {
                    None
                } else if seat_dead {
                    Some("agent process exited".into())
                } else {
                    None
                }
            }
        }
    } else if clean_exit {
        None
    } else {
        crash_reason(seat, old.as_ref(), config).await
    };
    if let Some(reason) = crash {
        let seq = old.as_ref().map_or(0, |s| s.seq);
        if update_wake_status(root, seat, now, |s, _| {
            if s.seq != seq {
                return false;
            }
            transition(s, State::Crashed, now, reason);
            true
        })? && let Some(s) = current(root, seat)
            && s.state == State::Crashed
            && owns(&task, seat)
        {
            crash_card(root, seat, &s)?
        }
        return Ok(());
    }
    let seat_tag = format!("seat:{}", seat.seat_key());
    if seat.liveness == LivenessState::Live
        && !clean_exit
        && task.cards.iter().any(|c| {
            c.status == CardStatus::Pending
                && c.context_refs.iter().any(|r| r == "daemon:seat_crashed")
                && c.context_refs.iter().any(|r| r == &seat_tag)
        })
    {
        resolve_crash_cards(root, seat)?;
    }
    let Some(s) = old else { return Ok(()) };
    let mut next = s.clone();
    if s.pending_ack_ticket_id.is_some()
        && let Some(delivered) = s.delivered_at_ms
    {
        if explicit_ack(&s, delivered)
            || acted(root, &db, seat, s.delivered_event_id.as_deref(), delivered)
        {
            acknowledge(&mut next)
        } else if s.ack_wait_for_idle {
            if s.state == State::Idle {
                next.ack_wait_for_idle = false;
                next.delivered_at_ms = Some(s.state_since_ms.max(delivered));
            }
        } else if starts_turn(&s, delivered) {
            acknowledge(&mut next)
        } else if !s.unacked
            && now.saturating_sub(delivered) >= seconds("ORBIT_WAKE_ACK_GRACE_SECS", 20)
        {
            next.unacked = true;
            next.detail = format!(
                "unacked wake ({})",
                s.pending_ack_ticket_id.as_deref().unwrap_or_default()
            );
        }
    }
    let owner = owns(&task, seat);
    let stall_eligible = task.state == WorkState::Running
        || s.last_event == "compact"
        || s.delivered_at_ms.is_some()
        || s.acked_ticket_id.is_some();
    if s.state == State::Stalled && (!owner || !stall_eligible) {
        transition(&mut next, State::Idle, now, String::new());
    } else if owner
        && stall_eligible
        && task.execution_mode == ExecutionMode::AlwaysOn
        && authoritative(&s)
        && (next.pending_ack_ticket_id.is_none() || next.unacked)
        && s.deferred.is_none()
        && s.state == State::Idle
        && s.last_event != "session_start"
        && s.last_event != "session_end"
        && matches!(
            task.state,
            WorkState::Ready | WorkState::Running | WorkState::Review
        )
        && !task.cards.iter().any(|c| c.status == CardStatus::Pending)
    {
        // Events are minute-granularity on the board. Use the append time to avoid early stalls.
        let modified = events_modified_ms(root, seat)?;
        let since = modified
            .max(s.state_since_ms)
            .max(s.delivered_at_ms.unwrap_or(0));
        if now.saturating_sub(since) >= seconds("ORBIT_STALL_DEBOUNCE_SECS", 20)
            && !owner_handed_off(&db, seat)?
        {
            transition(
                &mut next,
                State::Stalled,
                now,
                if s.last_event == "compact" {
                    "stalled after compact"
                } else {
                    "stalled (idle while owning Next)"
                }
                .into(),
            );
        }
    }
    if next != s {
        update_wake_status(root, seat, now, |latest, board| {
            if latest.seq != s.seq || board.head_event_id != task.head_event_id {
                return false;
            }
            *latest = next;
            true
        })?;
    }
    Ok(())
}
fn transition(s: &mut Status, state: State, now: u64, detail: String) {
    s.state = state;
    s.source = Source::Daemon;
    s.detail = detail;
    s.state_since_ms = now;
    s.updated_at_ms = now;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BoxFuture, DaemonRuntime, DeliveryReceipt, DeliveryStatus, EffectJournal, EffectStatus,
        WakeTransport,
    };
    use orbit_core::{
        storage::{CreateTaskRequest, HandoffV5Request},
        v5::{
            schema::InboxMessage,
            sessions::{BindRoleRequest, bind_role},
        },
    };
    use std::{
        fs,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[derive(Default)]
    struct Mock {
        delivered: AtomicUsize,
        checked: AtomicUsize,
        handoff_on_send: std::sync::atomic::AtomicBool,
    }
    impl WakeTransport for Mock {
        fn kind(&self) -> TransportKind {
            TransportKind::TmuxPane
        }
        fn check_readiness<'a>(&'a self, _: &'a WakeContext) -> BoxFuture<'a, ReadinessReport> {
            self.checked.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                ReadinessReport {
                    state: ReadinessState::Ready,
                    detail: "ready".into(),
                    payload: None,
                }
            })
        }
        fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
            if self.handoff_on_send.load(Ordering::SeqCst) {
                let mut db = JsonlDirStorage::open(&ctx.root, OpenMode::ReadWrite).unwrap();
                handoff(&mut db, &ctx.session, "executor");
            }
            self.delivered.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::Delivered,
                    detail: "sent".into(),
                    response_payload: None,
                }
            })
        }
    }

    struct Fixture {
        cfg: LaneConfig,
        seat: SessionRecord,
        db: JsonlDirStorage,
        mock: Arc<Mock>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.cfg.root);
        }
    }
    impl Fixture {
        fn new(next: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "orbit-watchdog-{}-{:?}-{}",
                std::process::id(),
                std::thread::current().id(),
                now_epoch_ms()
            ));
            fs::create_dir_all(&root).unwrap();
            let root = root.canonicalize().unwrap();
            let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
            let mut req = CreateTaskRequest::simple("demo", "watchdog", "planner/p");
            req.next = next.into();
            db.create_task(req).unwrap();
            let seat = bind_role(
                &root,
                BindRoleRequest {
                    task_id: "demo".into(),
                    role: "executor".into(),
                    session_id: "executor/test".into(),
                    harness: Some("codex".into()),
                    transport: TransportKind::TmuxPane,
                    handle: None,
                    acp_session_id: None,
                    cwd: None,
                    model: None,
                    thinking: None,
                    host: None,
                    pid: Some(std::process::id()),
                    replace: false,
                    liveness_override: None,
                },
                2.0,
            )
            .unwrap();
            let mock = Arc::new(Mock::default());
            let cfg = LaneConfig::new(root).with_transport(seat.transport, mock.clone());
            Self {
                cfg,
                seat,
                db,
                mock,
            }
        }
        fn enqueue(&mut self) {
            self.enqueue_with_force(false);
        }
        fn enqueue_with_force(&mut self, force: bool) {
            self.db
                .append_inbox(
                    "executor",
                    InboxMessage {
                        id: "wake_demo".into(),
                        ts: orbit_core::v5::now_board_timestamp(),
                        task_id: "demo".into(),
                        slice_id: None,
                        from_actor: "planner/p".into(),
                        target_role: "executor".into(),
                        target_seat: Some(self.seat.session_id.clone()),
                        kind: "wake".into(),
                        summary: "test".into(),
                        board_revision: self.task().board_revision,
                        origin_event_id: None,
                        op_id: None,
                        force,
                    },
                )
                .unwrap();
        }
        fn context(&mut self) -> WakeContext {
            self.enqueue();
            WakeContext {
                root: self.cfg.root.clone(),
                task_id: "demo".into(),
                target_role: "executor".into(),
                ticket: self.db.read_inbox("executor").unwrap().remove(0),
                session: self.seat.clone(),
                prompt_text: "wake".into(),
                acp_permission_policy: Default::default(),
                restart_limit: 0,
                prior_cold_resumes: 0,
                timeout_secs: 2.0,
            }
        }
        fn task(&self) -> TaskStateV5 {
            self.db.get_task("demo").unwrap()
        }
        fn hook(&self, state: State, event: &str) {
            // Keep the simulated clock monotonic after advancing past debounce.
            let now = current(&self.cfg.root, &self.seat)
                .map_or(now_epoch_ms(), |s| now_epoch_ms().max(s.updated_at_ms + 1));
            let mut s = Status::new(&self.seat, state, Source::Hook, now);
            s.last_event = event.into();
            assert!(upsert_seat_status(&self.cfg.root, s).unwrap());
        }
        fn status(&self) -> Status {
            current(&self.cfg.root, &self.seat).unwrap()
        }
        async fn inspect(&self) {
            inspect(
                &self.cfg,
                &TransportConfig::default(),
                &self.seat,
                now_epoch_ms() + 60_000,
            )
            .await
            .unwrap();
        }
        fn handoff(&mut self, next: &str) {
            handoff(&mut self.db, &self.seat, next);
        }
    }

    fn handoff(db: &mut JsonlDirStorage, seat: &SessionRecord, next: &str) {
        db.apply_handoff(HandoffV5Request {
            task_id: "demo".into(),
            actor: seat.session_id.clone(),
            msg: "progress".into(),
            expected_revision: None,
            state: None,
            stage: None,
            next: Some(next.into()),
            blocked_by: None,
            evidence: vec![],
            op_id: None,
            inbox_target_role: None,
        })
        .unwrap();
    }

    #[tokio::test]
    async fn delivery_fences_handoff_during_send() {
        let mut f = Fixture::new("executor");
        f.enqueue();
        let before = f.task().head_event_id;
        f.mock.handoff_on_send.store(true, Ordering::SeqCst);
        crate::run_tick(&f.cfg).await.unwrap();
        assert_ne!(before, f.task().head_event_id);
        assert_eq!(f.status().delivered_event_id, f.task().head_event_id);
        f.inspect().await;
        assert!(f.status().unacked);
        f.handoff("planner");
        f.inspect().await;
        assert_eq!(f.status().acked_ticket_id.as_deref(), Some("wake_demo"));
    }

    #[tokio::test]
    async fn busy_deferrals_are_coalesced_and_idle_wakes_once() {
        let mut f = Fixture::new("executor");
        f.enqueue();
        f.hook(State::Working, "start");
        let mut last = 0;
        for n in 1..=10 {
            let report = crate::run_tick(&f.cfg).await.unwrap();
            assert_eq!(report.lane_outcomes[0].status, EffectStatus::Deferred);
            let live = f.status().deferred.unwrap();
            assert_eq!(live.reason, "busy");
            assert_eq!(live.consecutive_defers, n);
            assert!(live.next_retry_at_ms > last);
            if n == 1 {
                // Simulate a retry over 30 seconds past the original countdown.
                let mut row = EffectJournal::read_all(&f.cfg.root).unwrap().remove(0);
                row.next_retry_at_ms = Some(now_epoch_ms() - 30_000);
                fs::write(
                    f.cfg.root.join(crate::V5_EFFECTS_REL),
                    format!("{}\n", serde_json::to_string(&row).unwrap()),
                )
                .unwrap();
            }
            last = live.next_retry_at_ms;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(EffectJournal::read_all(&f.cfg.root).unwrap().len(), 1);
        f.hook(State::Blocked, "permission");
        let mut runtime = DaemonRuntime::new();
        runtime.run_tick_nonblocking(&f.cfg).await.unwrap();
        runtime.drain_active_lanes().await;
        assert_eq!(f.status().deferred.unwrap().reason, "blocked");
        assert_eq!(EffectJournal::read_all(&f.cfg.root).unwrap().len(), 2);
        assert_eq!(runtime.deferred_ticket_count(), 1);
        assert_eq!(f.mock.checked.load(Ordering::SeqCst), 0);
        tokio::time::sleep(Duration::from_millis(2)).await;
        f.hook(State::Idle, "stop");
        runtime.run_tick_nonblocking(&f.cfg).await.unwrap();
        assert_eq!(
            runtime.drain_active_lanes().await[0].status,
            EffectStatus::Delivered
        );
        assert!(f.status().deferred.is_none());
        assert_eq!(
            f.status().pending_ack_ticket_id.as_deref(),
            Some("wake_demo")
        );
        f.inspect().await;
        assert!(f.status().unacked);
        assert_eq!(f.status().state, State::Stalled);
        assert_eq!(f.status().detail, "stalled (idle while owning Next)");
        assert_eq!(
            f.status().pending_ack_ticket_id.as_deref(),
            Some("wake_demo")
        );
        runtime.run_tick_nonblocking(&f.cfg).await.unwrap();
        runtime.drain_active_lanes().await;
        assert_eq!(f.mock.delivered.load(Ordering::SeqCst), 1);
        f.hook(State::Working, "start");
        assert_eq!(f.status().acked_ticket_id.as_deref(), Some("wake_demo"));
        assert!(!f.status().unacked);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cramped_tmux_idle_still_checks_screen() {
        use crate::transport::TmuxPaneTransport;
        use std::os::unix::fs::PermissionsExt;
        let mut f = Fixture::new("executor");
        let mut ctx = f.context();
        ctx.session.handle = Some("%42".into());
        // Backend paths are global-only. Isolate the override from parallel tests.
        if std::env::var_os("ORBIT_TEST_CRAMPED_TMUX").is_none() {
            let bin = ctx.root.join("mock-tmux");
            fs::write(
                &bin,
                r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case "$1" in
 display-message) echo '0|0|codex|1|/tmp|s|0|30|6' ;;
 capture-pane) echo "$*" >> captures; cat screen ;;
 *) exit 1 ;;
esac
"#,
            )
            .unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "watchdog::tests::cramped_tmux_idle_still_checks_screen",
                    "--nocapture",
                ])
                .env("ORBIT_TEST_CRAMPED_TMUX", "1")
                .env("ORBIT_TMUX_BIN", bin)
                .env("ORBIT_TMUX_STABILITY_MS", "10")
                .env("ORBIT_TMUX_MIN_WIDTH", "40")
                .env("ORBIT_TMUX_MIN_HEIGHT", "8")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let stub_root = std::path::PathBuf::from(std::env::var_os("ORBIT_TMUX_BIN").unwrap());
        let root = stub_root.parent().unwrap();
        let first = TmuxPaneTransport.check_readiness(&ctx).await;
        assert_eq!(first.state, ReadinessState::Deferred, "{first:?}");
        assert_eq!(first.payload.unwrap()["pane_too_small"], true);
        assert!(!root.join("captures").exists());
        f.hook(State::Idle, "stop");
        for (screen, flag) in [
            ("> ", None),
            ("> half typed", Some("draft_non_empty")),
            ("1. Allow once\nEnter to select", Some("modal_prompt")),
        ] {
            fs::write(root.join("screen"), screen).unwrap();
            fs::write(root.join("captures"), "").unwrap();
            let r = TmuxPaneTransport.check_readiness(&ctx).await;
            assert!(
                fs::read_to_string(root.join("captures"))
                    .unwrap()
                    .contains("capture-pane -p -e -J")
            );
            if let Some(key) = flag {
                assert_eq!(r.state, ReadinessState::Deferred, "{r:?}");
                assert_eq!(r.payload.unwrap()[key], true);
            } else {
                assert_eq!(r.state, ReadinessState::Ready, "{r:?}");
            }
        }
    }

    #[tokio::test]
    async fn queued_wake_needs_explicit_ack_even_during_delivery() {
        for phase in ["before_receipt", "after_receipt", "inspect"] {
            let mut f = Fixture::new("executor");
            let ctx = f.context();
            let start = now_epoch_ms() - 10;
            let mut s = Status::new(&f.seat, State::Working, Source::Hook, start - 5);
            s.last_event = "wake_ack".into(); // stale relative to this send
            upsert_seat_status(&ctx.root, s).unwrap();
            if phase == "before_receipt" {
                f.hook(State::Working, "wake_ack");
            }
            delivered(&ctx, start, None);
            if phase != "before_receipt" {
                f.inspect().await;
                assert!(f.status().ack_wait_for_idle);
                let before = f.status();
                f.hook(State::Working, "heartbeat");
                f.inspect().await;
                let after = f.status();
                assert!(after.updated_at_ms > before.updated_at_ms);
                assert_eq!(after.state_since_ms, before.state_since_ms);
                assert!(after.ack_wait_for_idle && after.pending_ack_ticket_id.is_some());
                if phase == "inspect" {
                    update_wake_status(&ctx.root, &ctx.session, now_epoch_ms(), |s, _| {
                        s.last_event = "wake_ack".into();
                        true
                    })
                    .unwrap();
                    f.inspect().await;
                } else {
                    f.hook(State::Working, "wake_ack");
                }
            }
            let result = f.status();
            assert!(
                !result.ack_wait_for_idle
                    && !result.unacked
                    && result.pending_ack_ticket_id.is_none(),
                "{phase} {result:?}"
            );
            assert_eq!(result.acked_ticket_id.as_deref(), Some("wake_demo"));
        }
    }

    #[tokio::test]
    async fn timer_heartbeat_cannot_ack_even_when_working_begins_after_send() {
        for during_send in [true, false] {
            let mut f = Fixture::new("executor");
            let ctx = f.context();
            let start = now_epoch_ms();
            if during_send {
                f.hook(State::Working, "heartbeat");
            }
            delivered(&ctx, start, None);
            f.hook(State::Working, "heartbeat");
            f.inspect().await;
            assert_eq!(
                f.status().pending_ack_ticket_id.as_deref(),
                Some("wake_demo")
            );
        }
    }

    #[tokio::test]
    async fn forced_wake_waits_for_new_turn() {
        for resume in [true, false] {
            let mut f = Fixture::new("executor");
            f.hook(State::Working, "start");
            f.enqueue_with_force(true);
            tokio::time::sleep(Duration::from_millis(3)).await;
            crate::run_tick(&f.cfg).await.unwrap();
            assert!(f.status().ack_wait_for_idle);
            let before = f.status().updated_at_ms;
            f.hook(State::Working, "PreToolUse");
            assert!(f.status().updated_at_ms > before);
            f.inspect().await;
            assert!(f.status().ack_wait_for_idle && !f.status().unacked);
            f.hook(State::Idle, "post_compact");
            f.inspect().await;
            assert_eq!(f.status().state, State::Working);
            assert_eq!(f.status().last_event, "compact");
            f.hook(State::Idle, "stop");
            let idle = f.status();
            assert!(!idle.ack_wait_for_idle);
            assert_eq!(idle.delivered_at_ms, Some(idle.updated_at_ms));
            if resume {
                f.hook(State::Working, "agent_start");
                assert_eq!(f.status().acked_ticket_id.as_deref(), Some("wake_demo"));
            } else {
                f.inspect().await;
                assert!(f.status().unacked);
                assert_eq!(f.status().state, State::Stalled);
                assert_eq!(f.status().detail, "stalled after compact");
            }
        }
    }

    #[test]
    fn archived_fence_requires_recent_handoff_and_file() {
        let mut f = Fixture::new("executor");
        let delivery = now_epoch_ms().saturating_sub(100);
        assert!(!acted(
            &f.cfg.root,
            &f.db,
            &f.seat,
            Some("archived"),
            delivery
        ));
        f.handoff("planner");
        assert!(acted(
            &f.cfg.root,
            &f.db,
            &f.seat,
            Some("archived"),
            delivery
        ));
        assert!(!acted(
            &f.cfg.root,
            &f.db,
            &f.seat,
            f.task().head_event_id.as_deref(),
            delivery
        ));
        assert!(!acted(
            &f.cfg.root,
            &f.db,
            &f.seat,
            Some("archived"),
            now_epoch_ms() + 10000
        ));
    }

    #[tokio::test]
    async fn newer_handoff_acks_even_within_same_minute() {
        let mut f = Fixture::new("executor");
        f.enqueue();
        crate::run_tick(&f.cfg).await.unwrap();
        f.handoff("planner");
        f.inspect().await;
        assert_eq!(f.status().acked_ticket_id.as_deref(), Some("wake_demo"));
        assert!(!f.status().unacked);
    }

    #[tokio::test]
    async fn watchdog_checks_quiet_seats_without_inbox_traffic() {
        let f = Fixture::new("executor");
        let mut s = Status::new(&f.seat, State::Working, Source::Hook, now_epoch_ms());
        s.pid = Some(0);
        upsert_seat_status(&f.cfg.root, s).unwrap();
        let mut runtime = DaemonRuntime::new();
        runtime.run_tick_nonblocking(&f.cfg).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while f.task().cards.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await
            }
        })
        .await
        .unwrap();
        assert_eq!(f.status().state, State::Crashed);
        assert!(EffectJournal::read_all(&f.cfg.root).unwrap().is_empty());
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn retained_owner_handoff_prevents_stall() {
        let mut f = Fixture::new("executor");
        f.hook(State::Idle, "stop");
        f.handoff("executor — further work");
        f.inspect().await;
        assert_eq!(f.status().state, State::Idle);
    }

    #[tokio::test]
    async fn crash_card_is_owner_only_and_deduplicated() {
        for next in ["executor", "planner"] {
            let mut f = Fixture::new(next);
            let mut s = Status::new(&f.seat, State::Working, Source::Hook, now_epoch_ms());
            s.pid = Some(0);
            upsert_seat_status(&f.cfg.root, s).unwrap();
            f.inspect().await;
            let rev = f.task().board_revision;
            f.inspect().await;
            assert_eq!(f.status().state, State::Crashed);
            assert_eq!(f.task().cards.len(), usize::from(next == "executor"));
            assert_eq!(f.task().board_revision, rev);
            if next == "executor" {
                f.db.open_card(OpenCardRequest {
                    task_id: "demo".into(),
                    actor: "solo/orbitd".into(),
                    slice_id: None,
                    title: "Other seat".into(),
                    prompt: "Review".into(),
                    context_refs: vec!["seat:planner".into(), "daemon:seat_crashed".into()],
                    kind: DecisionCardKind::Confirm {
                        default: Some(false),
                        confirm_label: None,
                        cancel_label: None,
                    },
                    timeout_at: None,
                    op_id: None,
                })
                .unwrap();
                f.hook(State::Idle, "stop");
                f.inspect().await;
                assert_eq!(f.status().state, State::Idle);
                let cards = f.task().cards;
                assert_eq!(cards[0].status, CardStatus::Dismissed);
                assert_eq!(
                    cards[0].response.as_ref().unwrap().note.as_deref(),
                    Some("seat recovered in place")
                );
                assert_eq!(cards[1].status, CardStatus::Pending);
            }
        }
    }

    #[tokio::test]
    async fn compact_stall_clears_on_owner_change_without_waking() {
        let mut f = Fixture::new("executor");
        f.hook(State::Idle, "compact");
        let rev = f.task().board_revision;
        f.inspect().await;
        assert_eq!(f.status().state, State::Stalled);
        assert_eq!(f.status().detail, "stalled after compact");
        assert_eq!(f.task().board_revision, rev);
        assert!(f.db.read_inbox("executor").unwrap().is_empty());
        f.handoff("planner");
        f.inspect().await;
        assert_eq!(f.status().state, State::Idle);
        f.hook(State::Idle, "stop");
        f.inspect().await;
        assert_eq!(f.status().state, State::Idle);
    }

    #[tokio::test]
    async fn fresh_ready_task_without_wake_does_not_false_stall() {
        let mut f = Fixture::new("executor");
        f.hook(State::Idle, "stop");
        f.inspect().await;
        assert_eq!(
            f.status().state,
            State::Idle,
            "brand-new Ready seat with no wake or compact must stay Idle"
        );

        // Pre-existing false-positive Stalled on a never-woken Ready seat clears back to Idle.
        update_wake_status(&f.cfg.root, &f.seat, now_epoch_ms(), |s, _| {
            transition(
                s,
                State::Stalled,
                now_epoch_ms(),
                "stalled (idle while owning Next)".into(),
            );
            true
        })
        .unwrap();
        f.inspect().await;
        assert_eq!(f.status().state, State::Idle);

        // Once the task is actively Running, an idle owner without handoff still stalls.
        f.db.apply_handoff(HandoffV5Request {
            task_id: "demo".into(),
            actor: "planner/p".into(),
            msg: "start work".into(),
            expected_revision: None,
            state: Some(WorkState::Running),
            stage: None,
            next: Some("executor".into()),
            blocked_by: None,
            evidence: vec![],
            op_id: None,
            inbox_target_role: None,
        })
        .unwrap();
        f.hook(State::Idle, "stop");
        let after_debounce = f.status().state_since_ms + 60_000;
        inspect(&f.cfg, &TransportConfig::default(), &f.seat, after_debounce)
            .await
            .unwrap();
        assert_eq!(f.status().state, State::Stalled);
        assert_eq!(f.status().detail, "stalled (idle while owning Next)");
    }

    #[tokio::test]
    async fn session_start_and_clean_exit_do_not_false_stall_or_crash() {
        let f = Fixture::new("executor");
        f.hook(State::Idle, "session_start");
        f.inspect().await;
        assert_eq!(f.status().state, State::Idle);

        // Clean SessionEnd with an exited PID must stay Idle, not flip to Crashed or Stalled.
        let mut ended = Status::new(&f.seat, State::Idle, Source::Hook, now_epoch_ms() + 10);
        ended.last_event = "session_end".into();
        ended.pid = Some(0);
        upsert_seat_status(&f.cfg.root, ended).unwrap();
        f.inspect().await;
        assert_eq!(f.status().state, State::Idle);
        assert!(f.task().cards.is_empty());

        // An already-exited seat with no prior status file must not fabricate a Crashed file.
        let mut f2 = Fixture::new("executor");
        f2.seat.liveness = LivenessState::Exited;
        f2.inspect().await;
        assert!(current(&f2.cfg.root, &f2.seat).is_none());
        assert!(f2.task().cards.is_empty());

        // B1 regression: an Idle Stop hook arriving after Delivered must NOT ack the pending wake.
        let mut f3 = Fixture::new("executor");
        f3.enqueue();
        crate::run_tick(&f3.cfg).await.unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
        f3.hook(State::Idle, "stop");
        f3.inspect().await;
        assert!(f3.status().unacked);
        assert!(f3.status().acked_ticket_id.is_none());

        // W1 regression: a seat with a live deferred wake must not be flagged Stalled while idle.
        let f4 = Fixture::new("executor");
        f4.hook(State::Idle, "stop");
        update_wake_status(&f4.cfg.root, &f4.seat, now_epoch_ms(), |s, _| {
            s.deferred = Some(orbit_core::v5::seat_status::LiveDeferralState {
                ticket_id: "wake_pending".into(),
                reason: "draft".into(),
                detail: String::new(),
                deferred_since_ms: 1,
                next_retry_at_ms: 2,
                consecutive_defers: 1,
            });
            true
        })
        .unwrap();
        f4.inspect().await;
        assert_eq!(f4.status().state, State::Idle);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_probe_respects_fresh_work_and_recovers_only_matching_cards() {
        use std::os::unix::fs::PermissionsExt;
        // Repository settings intentionally cannot select binaries. Isolate the
        // test process so parallel tests never inherit our mock CLI overrides.
        let Some(path) = std::env::var_os("ORBIT_TEST_SHELL_PROBE_DIR") else {
            let owner = Fixture::new("executor");
            let bin = owner.cfg.root.join("probe.sh");
            let output=std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","watchdog::tests::shell_probe_respects_fresh_work_and_recovers_only_matching_cards","--nocapture"])
                .env("ORBIT_TEST_SHELL_PROBE_DIR",&owner.cfg.root)
                .env("ORBIT_TMUX_BIN",&bin)
                .env("ORBIT_HERDR_BIN",&bin)
                .env("ORBIT_REX_BIN",&bin)
                .output().unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        };
        let mock = std::path::PathBuf::from(path).join("probe.sh");
        for (kind, handle, output) in [
            (TransportKind::TmuxPane, "%55", "0|0|bash|0|/tmp|s|0|80|25"),
            (
                TransportKind::HerdrPane,
                "herdr://w1:p1",
                r#"{"result":{"pane":{"pane_id":"w1:p1"},"process_info":{"foreground_processes":[{"name":"bash"}]}}}"#,
            ),
            (
                TransportKind::RexBlock,
                "rex://block:test",
                r#"{"foreground":{"name":"bash"}}"#,
            ),
        ] {
            let mut f = Fixture::new("executor");
            f.seat.transport = kind;
            f.seat.handle = Some(handle.into());
            f.seat.harness = Some("pi".into());
            fs::write(&mock, format!("#!/bin/sh\necho '{output}'\n")).unwrap();
            fs::set_permissions(&mock, fs::Permissions::from_mode(0o755)).unwrap();
            let bin = Some(mock.display().to_string());
            let cfg = TransportConfig {
                tmux_bin: bin.clone(),
                rex_bin: bin.clone(),
                herdr_bin: bin,
                ..Default::default()
            };
            f.enqueue();
            let ctx = WakeContext {
                root: f.cfg.root.clone(),
                task_id: "demo".into(),
                target_role: "executor".into(),
                session: f.seat.clone(),
                ticket: f.db.read_inbox("executor").unwrap().remove(0),
                prompt_text: "wake".into(),
                acp_permission_policy: orbit_core::v5::schema::AcpPermissionPolicy::Supervised,
                restart_limit: 0,
                prior_cold_resumes: 0,
                timeout_secs: 2.0,
            };
            let backend = transport::default_transport_for(kind);
            f.hook(State::Working, "agent_start");
            let busy = backend.check_readiness(&ctx).await;
            assert_eq!(busy.state, ReadinessState::Deferred, "{kind:?}: {busy:?}");
            inspect(&f.cfg, &cfg, &f.seat, now_epoch_ms())
                .await
                .unwrap();
            assert_eq!(f.status().state, State::Working);
            if kind == TransportKind::RexBlock {
                fs::write(&mock,"#!/bin/sh\necho '{\"foreground\":{\"name\":\"sh\"},\"ancestors\":[{\"name\":\"pi\"}]}'\n").unwrap();
                assert!(crash_reason(&f.seat, None, &cfg).await.is_none());
                fs::write(&mock, format!("#!/bin/sh\necho '{output}'\n")).unwrap();
            }
            f.hook(State::Idle, "stop");
            let exited = backend.check_readiness(&ctx).await;
            assert_eq!(
                exited.state,
                ReadinessState::FailedClosed {
                    reason: "seat_agent_exited".into()
                },
                "{kind:?}: {exited:?}"
            );
            inspect(&f.cfg, &cfg, &f.seat, now_epoch_ms() + 10)
                .await
                .unwrap();
            assert_eq!(f.status().state, State::Crashed, "{kind:?}");
            assert_eq!(f.task().cards[0].status, CardStatus::Pending);
            if kind == TransportKind::TmuxPane {
                fs::write(
                    &mock,
                    format!(
                        "#!/bin/sh\necho '0|0|pi|{}|/tmp|s|0|80|25'\n",
                        std::process::id()
                    ),
                )
                .unwrap();
                inspect(&f.cfg, &cfg, &f.seat, now_epoch_ms() + 20)
                    .await
                    .unwrap();
                assert_eq!(f.task().cards[0].status, CardStatus::Dismissed);
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watchdog_recovers_exited_rex_seat_when_agent_reopens_in_same_block() {
        use std::os::unix::fs::PermissionsExt;

        let mut f = Fixture::new("executor");
        let dead_pid = 999_999u32;
        let live_pid = std::process::id();
        let fake_rex = f.cfg.root.join("fake-rex.sh");
        let mode_file = f.cfg.root.join("rex-mode.txt");
        std::fs::write(&mode_file, "zsh").unwrap();
        std::fs::write(
            &fake_rex,
            format!(
                "#!/bin/sh\n\
                 mode=$(cat '{}')\n\
                 if [ \"$mode\" = \"pi\" ]; then\n\
                   printf '{{\"last_exit\":null,\"foreground\":{{\"pid\":{live_pid},\"name\":\"node\",\"argv0\":\"pi\"}}}}'\n\
                 elif [ \"$mode\" = \"vim\" ]; then\n\
                   printf '{{\"last_exit\":null,\"foreground\":{{\"pid\":{live_pid},\"name\":\"vim\",\"argv0\":\"vim\"}}}}'\n\
                 else\n\
                   printf '{{\"last_exit\":null,\"foreground\":{{\"pid\":{live_pid},\"name\":\"zsh\",\"argv0\":\"-zsh\"}}}}'\n\
                 fi\n",
                mode_file.display()
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fake_rex).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_rex, perms).unwrap();

        f.seat = orbit_core::v5::sessions::bind_role(
            &f.cfg.root,
            BindRoleRequest {
                task_id: f.seat.task_id.clone(),
                role: "executor".into(),
                session_id: f.seat.session_id.clone(),
                harness: Some("pi".into()),
                transport: TransportKind::RexBlock,
                handle: Some("rex://block:01a2c21d-d430-76e9-ac5d-07676643d0e8".into()),
                acp_session_id: None,
                cwd: Some(f.cfg.root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(dead_pid),
                replace: true,
                liveness_override: Some(LivenessState::Exited),
            },
            2.0,
        )
        .unwrap();
        let tcfg = TransportConfig {
            rex_bin: Some(fake_rex.display().to_string()),
            ..TransportConfig::default()
        };
        let rev_before = f.task().board_revision;

        // Bare shell (zsh) or unrelated command (vim) must NOT revive the exited pi seat.
        inspect(&f.cfg, &tcfg, &f.seat, now_epoch_ms() + 60_000)
            .await
            .unwrap();
        assert_eq!(
            orbit_core::v5::sessions::list_sessions(&f.cfg.root, Some(&f.seat.task_id)).unwrap()[0]
                .liveness,
            LivenessState::Exited
        );
        std::fs::write(&mode_file, "vim").unwrap();
        inspect(&f.cfg, &tcfg, &f.seat, now_epoch_ms() + 60_000)
            .await
            .unwrap();
        assert_eq!(
            orbit_core::v5::sessions::list_sessions(&f.cfg.root, Some(&f.seat.task_id)).unwrap()[0]
                .liveness,
            LivenessState::Exited
        );

        // Reopening `pi` in the exact same Rex block revives sessions.json PID + seat-status.
        std::fs::write(&mode_file, "pi").unwrap();
        inspect(&f.cfg, &tcfg, &f.seat, now_epoch_ms() + 60_000)
            .await
            .unwrap();
        let revived = &orbit_core::v5::sessions::list_sessions(&f.cfg.root, Some(&f.seat.task_id))
            .unwrap()[0];
        assert_eq!(revived.liveness, LivenessState::Live);
        assert_eq!(revived.pid, Some(live_pid));
        assert_eq!(f.status().state, State::Idle);
        assert_eq!(f.status().last_event, "reopened");
        assert_eq!(f.status().pid, Some(live_pid));
        assert_eq!(f.task().board_revision, rev_before);

        // W1 regression: if a concurrent Hook:Working already landed while the tick-start
        // sessions snapshot still shows seat_dead, watchdog refreshes sessions.json PID
        // WITHOUT downgrading Hook:Working to Probe:Idle("reopened") or wiping agent_session_id.
        let mut live_hook = Status::new(
            &f.seat,
            State::Working,
            Source::Hook,
            f.status().updated_at_ms + 100,
        );
        live_hook.pid = Some(live_pid);
        live_hook.agent_session_id = Some("live-agent-sid".into());
        live_hook.last_event = "agent_start".into();
        assert!(upsert_seat_status(&f.cfg.root, live_hook).unwrap());
        let mut stale_seat = f.seat.clone();
        stale_seat.liveness = LivenessState::Exited;
        stale_seat.pid = Some(dead_pid);
        inspect(&f.cfg, &tcfg, &stale_seat, now_epoch_ms() + 60_000)
            .await
            .unwrap();
        let preserved = f.status();
        assert_eq!(preserved.state, State::Working);
        assert_eq!(preserved.source, Source::Hook);
        assert_eq!(
            preserved.agent_session_id.as_deref(),
            Some("live-agent-sid")
        );
        let mut stale = preserved;
        stale.pid = Some(dead_pid);
        let mut healthy = stale_seat;
        healthy.pid = Some(live_pid);
        healthy.liveness = LivenessState::Live;
        assert_eq!(crash_reason(&healthy, Some(&stale), &tcfg).await, None);
        orbit_core::v5::seat_status::write_seat_status(&f.cfg.root, &stale).unwrap();
        inspect(&f.cfg, &tcfg, &healthy, now_epoch_ms() + 120_000)
            .await
            .unwrap();
        assert_ne!(f.status().state, State::Crashed);
        assert!(f.task().cards.is_empty());
    }

    #[tokio::test]
    async fn fast_working_hook_before_delivery_lock_still_acks() {
        let mut f = Fixture::new("executor");
        f.enqueue();
        let ctx = WakeContext {
            root: f.cfg.root.clone(),
            task_id: "demo".into(),
            target_role: "executor".into(),
            session: f.seat.clone(),
            ticket: f.db.read_inbox("executor").unwrap().remove(0),
            prompt_text: "wake".into(),
            acp_permission_policy: orbit_core::v5::schema::AcpPermissionPolicy::Supervised,
            restart_limit: 0,
            prior_cold_resumes: 0,
            timeout_secs: 2.0,
        };
        let now = now_epoch_ms();
        let started = now.saturating_sub(2_000);
        // Simulate delivery finishing at `now`, while a fast Working hook ran at `started + 50`
        // and acquired the seat-status lock after `delivered()`.
        delivered(&ctx, started, None);
        assert_eq!(f.status().delivered_at_ms, Some(started));
        let fast = Status::new(&f.seat, State::Working, Source::Hook, started + 50);
        assert!(upsert_seat_status(&f.cfg.root, fast).unwrap());
        let saved = f.status();
        assert!(saved.pending_ack_ticket_id.is_none());
        assert!(!saved.unacked);
        assert!(saved.acked_ticket_id.is_some());
    }

    #[test]
    fn classify_termd_summary_distinguishes_clean_exit_from_crash() {
        let mut f = Fixture::new("executor");
        f.seat.transport = TransportKind::NativeTermd;
        f.seat.termd_generation = Some(2);

        let base = |liveness, exit_code, signal: Option<&str>, generation| {
            orbit_protocol::SessionSummary {
                term_id: "term_demo".into(),
                generation,
                holder_pid: Some(1234),
                child_pid: Some(5678),
                cols: 120,
                rows: 40,
                liveness,
                exit_code,
                signal: signal.map(str::to_string),
                osc_7501_summary: None,
                osc_7501_updated_at_ms: None,
                draft_non_empty: false,
                labels: Default::default(),
                attached_clients: 0,
            }
        };

        assert_eq!(
            classify_termd_summary(
                &f.seat,
                &base(orbit_protocol::TermLiveness::Exited, Some(0), None, 2)
            ),
            TermdSyncOutcome::CleanExit
        );
        assert_eq!(
            classify_termd_summary(
                &f.seat,
                &base(orbit_protocol::TermLiveness::Exited, Some(137), None, 2)
            ),
            TermdSyncOutcome::Crashed("native_termd session exited (code 137)".into())
        );
        assert_eq!(
            classify_termd_summary(
                &f.seat,
                &base(
                    orbit_protocol::TermLiveness::Exited,
                    None,
                    Some("SIGKILL"),
                    2
                )
            ),
            TermdSyncOutcome::Crashed("native_termd session exited (signal SIGKILL)".into())
        );
        assert_eq!(
            classify_termd_summary(
                &f.seat,
                &base(orbit_protocol::TermLiveness::Exited, None, None, 2)
            ),
            TermdSyncOutcome::Crashed("native_termd session exited".into())
        );
        assert_eq!(
            classify_termd_summary(
                &f.seat,
                &base(orbit_protocol::TermLiveness::Exited, Some(0), None, 3)
            ),
            TermdSyncOutcome::Crashed("native_termd generation mismatch (seat=2, live=3)".into())
        );
        assert_eq!(
            classify_termd_summary(
                &f.seat,
                &base(orbit_protocol::TermLiveness::Live, None, None, 3)
            ),
            TermdSyncOutcome::Crashed("native_termd generation mismatch (seat=2, live=3)".into())
        );
        assert_eq!(
            classify_termd_summary(
                &f.seat,
                &base(orbit_protocol::TermLiveness::Live, None, None, 2)
            ),
            TermdSyncOutcome::Live
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_termd_clean_exit_records_session_end_and_self_heals_stale_crash() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        let f = Fixture::new("executor");
        let sock_path = std::path::PathBuf::from(format!(
            "/tmp/orbit-wd-termd-{}-{}.sock",
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).unwrap();

        let summary_state = Arc::new(Mutex::new(orbit_protocol::SessionSummary {
            term_id: "term_clean".into(),
            generation: 1,
            holder_pid: Some(std::process::id()),
            child_pid: Some(999_999),
            cols: 120,
            rows: 40,
            liveness: orbit_protocol::TermLiveness::Exited,
            exit_code: Some(0),
            signal: None,
            osc_7501_summary: None,
            osc_7501_updated_at_ms: None,
            draft_non_empty: false,
            labels: Default::default(),
            attached_clients: 0,
        }));
        let srv_state = summary_state.clone();
        let srv = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let st = srv_state.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut hello_line = String::new();
                    if reader.read_line(&mut hello_line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let req: orbit_protocol::RpcRequest =
                        orbit_protocol::decode_ndjson_line(hello_line.as_bytes()).unwrap();
                    let params: orbit_protocol::HelloParams =
                        serde_json::from_value(req.params.unwrap()).unwrap();
                    let server_caps = orbit_protocol::ProtocolCapabilities::default();
                    let hello = orbit_protocol::negotiate_termd_hello(
                        &params,
                        "mock-termd",
                        "mock-1",
                        &server_caps,
                    )
                    .unwrap();
                    let resp = orbit_protocol::RpcResponse::ok(
                        req.id,
                        serde_json::to_value(hello).unwrap(),
                    );
                    let line = orbit_protocol::encode_ndjson_line(&resp).unwrap();
                    let mut stream = reader.into_inner();
                    let _ = stream.write_all(&line).await;
                    let _ = stream.flush().await;

                    let mut decoder = orbit_protocol::FrameDecoder::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let n = match stream.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        if decoder.try_push(&buf[..n]).is_err() {
                            break;
                        }
                        while let Ok(Some(frame)) = decoder.next_frame() {
                            if frame.kind == orbit_protocol::FrameKind::ControlJson
                                && let Ok(rpc) = frame.decode_json::<orbit_protocol::RpcRequest>()
                            {
                                let summary = st.lock().unwrap().clone();
                                let reply = orbit_protocol::RpcResponse::ok(
                                    rpc.id,
                                    serde_json::to_value(summary).unwrap(),
                                );
                                let encoded = orbit_protocol::Frame::control_json(&reply)
                                    .unwrap()
                                    .encode()
                                    .unwrap();
                                let _ = stream.write_all(&encoded).await;
                                let _ = stream.flush().await;
                            }
                        }
                    }
                });
            }
        });

        let mut seat = orbit_core::v5::sessions::bind_role_with_generation(
            &f.cfg.root,
            BindRoleRequest {
                task_id: "demo".into(),
                role: "executor".into(),
                session_id: f.seat.session_id.clone(),
                harness: Some("pi".into()),
                transport: TransportKind::NativeTermd,
                handle: Some("termd://term_clean".into()),
                acp_session_id: None,
                cwd: Some(f.cfg.root.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(999_999),
                replace: true,
                liveness_override: None,
            },
            Some(1),
            2.0,
        )
        .unwrap();
        seat.liveness = LivenessState::Live;

        let tcfg = TransportConfig {
            termd_socket: Some(sock_path.display().to_string()),
            ..Default::default()
        };

        // 1. Active working seat exits cleanly (code 0) -> records Idle + session_end, NO crash card.
        let mut working = Status::new(&seat, State::Working, Source::Hook, now_epoch_ms());
        working.last_event = "agent_start".into();
        upsert_seat_status(&f.cfg.root, working).unwrap();
        inspect(&f.cfg, &tcfg, &seat, now_epoch_ms() + 10)
            .await
            .unwrap();
        let after_clean = current(&f.cfg.root, &seat).expect("clean exit status");
        assert_eq!(after_clean.state, State::Idle);
        assert_eq!(after_clean.last_event, "session_end");
        assert!(f.task().cards.is_empty());

        // 2. Stale false-positive Crashed + pending daemon:seat_crashed card self-heals on code 0.
        let mut stale_crash = after_clean;
        stale_crash.state = State::Crashed;
        stale_crash.source = Source::Daemon;
        stale_crash.last_event = "crashed".into();
        stale_crash.detail = "native_termd session exited".into();
        orbit_core::v5::seat_status::write_seat_status(&f.cfg.root, &stale_crash).unwrap();
        crash_card(&f.cfg.root, &seat, &stale_crash).unwrap();
        assert_eq!(f.task().cards.len(), 1);
        assert_eq!(f.task().cards[0].status, CardStatus::Pending);

        inspect(&f.cfg, &tcfg, &seat, now_epoch_ms() + 20)
            .await
            .unwrap();
        let healed = current(&f.cfg.root, &seat).expect("healed status");
        assert_eq!(healed.state, State::Idle);
        assert_eq!(healed.last_event, "session_end");
        assert_eq!(f.task().cards[0].status, CardStatus::Dismissed);

        // 3. Non-zero exit (code 137) still marks Crashed and opens a wake-gate Decision Card.
        summary_state.lock().unwrap().exit_code = Some(137);
        let mut working2 = Status::new(&seat, State::Working, Source::Hook, now_epoch_ms() + 30);
        working2.last_event = "agent_start".into();
        upsert_seat_status(&f.cfg.root, working2).unwrap();
        inspect(&f.cfg, &tcfg, &seat, now_epoch_ms() + 40)
            .await
            .unwrap();
        let crashed = current(&f.cfg.root, &seat).expect("crashed status");
        assert_eq!(crashed.state, State::Crashed);
        assert_eq!(crashed.detail, "native_termd session exited (code 137)");
        assert!(
            f.task()
                .cards
                .iter()
                .any(|c| c.status == CardStatus::Pending
                    && c.context_refs.iter().any(|r| r == "daemon:seat_crashed"))
        );

        // 4. B2 regression: a prior `SessionEnd` hook (Idle + session_end) followed by a non-zero
        //    exit or signal from native termd MUST still transition to Crashed and open a card.
        for (exit_code, signal, expected_detail) in [
            (Some(137), None, "native_termd session exited (code 137)"),
            (
                None,
                Some("SIGKILL".to_string()),
                "native_termd session exited (signal SIGKILL)",
            ),
        ] {
            let mut ended = Status::new(&seat, State::Idle, Source::Hook, now_epoch_ms() + 100);
            ended.last_event = "session_end".into();
            orbit_core::v5::seat_status::write_seat_status(&f.cfg.root, &ended).unwrap();
            resolve_crash_cards(&f.cfg.root, &seat).unwrap();
            {
                let mut guard = summary_state.lock().unwrap();
                guard.liveness = orbit_protocol::TermLiveness::Exited;
                guard.exit_code = exit_code;
                guard.signal = signal;
                guard.generation = 1;
            }
            inspect(&f.cfg, &tcfg, &seat, now_epoch_ms() + 110)
                .await
                .unwrap();
            let post_hook_crash = current(&f.cfg.root, &seat).expect("post-hook crashed status");
            assert_eq!(post_hook_crash.state, State::Crashed);
            assert_eq!(post_hook_crash.detail, expected_detail);
            assert!(
                f.task()
                    .cards
                    .iter()
                    .any(|c| c.status == CardStatus::Pending
                        && c.context_refs.iter().any(|r| r == "daemon:seat_crashed")),
                "expected pending crash card for {expected_detail}"
            );
        }

        // 5. W1 regression: wrong generation with exit_code == 0 must NOT heal a Crashed seat.
        {
            let mut guard = summary_state.lock().unwrap();
            guard.liveness = orbit_protocol::TermLiveness::Exited;
            guard.exit_code = Some(0);
            guard.signal = None;
            guard.generation = 99;
        }
        inspect(&f.cfg, &tcfg, &seat, now_epoch_ms() + 150)
            .await
            .unwrap();
        let still_crashed = current(&f.cfg.root, &seat).expect("still crashed");
        assert_eq!(still_crashed.state, State::Crashed);
        assert!(
            f.task()
                .cards
                .iter()
                .any(|c| c.status == CardStatus::Pending
                    && c.context_refs.iter().any(|r| r == "daemon:seat_crashed"))
        );

        srv.abort();
        let _ = std::fs::remove_file(&sock_path);
    }
}
