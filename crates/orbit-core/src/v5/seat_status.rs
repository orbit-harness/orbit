//! Volatile seat telemetry. Never project these updates onto the task board.
use super::{roles::SeatKey, schema::V5_STATE_FILE, sessions::SessionRecord};
use crate::{
    OrbitError,
    common::check_task,
    lock::AdvisoryLock,
    root::safe_relative_path,
    settings::write_atomic_json,
    storage::{JsonlDirStorage, OpenMode, Storage},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeatRuntimeState {
    Working,
    Blocked,
    Idle,
    Crashed,
    Stalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeatStatusSource {
    Acp,
    Hook,
    Termd,
    Probe,
    Daemon,
}

impl SeatStatusSource {
    pub fn priority(self) -> u8 {
        match self {
            Self::Acp => 4,
            Self::Hook => 3,
            Self::Termd => 2,
            Self::Probe => 1,
            Self::Daemon => 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveDeferralState {
    pub ticket_id: String,
    pub reason: String,
    pub detail: String,
    pub deferred_since_ms: u64,
    pub next_retry_at_ms: u64,
    pub consecutive_defers: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatRuntimeStatus {
    pub schema_version: u32,
    pub task_id: String,
    pub seat_key: String,
    pub session_id: String,
    pub harness: String,
    pub state: SeatRuntimeState,
    pub source: SeatStatusSource,
    pub last_event: String,
    pub detail: String,
    pub pid: Option<u32>,
    pub agent_session_id: Option<String>,
    pub pending_ack_ticket_id: Option<String>,
    /// Event fence for acknowledgments (board timestamps have minute precision).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_event_id: Option<String>,
    pub delivered_at_ms: Option<u64>,
    pub acked_ticket_id: Option<String>,
    /// The wake arrived mid-turn. Wait for Idle before starting the grace period.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ack_wait_for_idle: bool,
    pub unacked: bool,
    pub deferred: Option<LiveDeferralState>,
    pub state_since_ms: u64,
    pub updated_at_ms: u64,
    pub seq: u64,
}

fn is_false(value: &bool) -> bool {
    !*value
}

pub const DEFAULT_SEAT_STATUS_STALE_SECS: u64 = 600;

pub fn seat_status_stale_ms() -> u64 {
    std::env::var("ORBIT_SEAT_STATUS_STALE_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_SEAT_STATUS_STALE_SECS)
        .saturating_mul(1000)
}

pub fn is_seat_status_fresh(status: &SeatRuntimeStatus, now_ms: u64) -> bool {
    (status.source == SeatStatusSource::Daemon
        && matches!(
            status.state,
            SeatRuntimeState::Crashed | SeatRuntimeState::Stalled
        ))
        || now_ms.saturating_sub(status.updated_at_ms) <= seat_status_stale_ms()
}

pub fn is_unacked_fresh(status: &SeatRuntimeStatus, now_ms: u64) -> bool {
    status.unacked
        && (is_seat_status_fresh(status, now_ms)
            || status.delivered_at_ms.is_some_and(|delivered| {
                now_ms.saturating_sub(delivered) <= seat_status_stale_ms()
            }))
}

impl SeatRuntimeStatus {
    pub fn new(
        seat: &SessionRecord,
        state: SeatRuntimeState,
        source: SeatStatusSource,
        now: u64,
    ) -> Self {
        Self {
            schema_version: 1,
            task_id: seat.task_id.clone(),
            seat_key: seat.seat_key(),
            session_id: seat.session_id.clone(),
            harness: seat.harness.clone().unwrap_or_default(),
            state,
            source,
            last_event: String::new(),
            detail: String::new(),
            pid: seat.pid,
            agent_session_id: seat.acp_session_id.clone(),
            pending_ack_ticket_id: None,
            delivered_at_ms: None,
            delivered_event_id: None,
            acked_ticket_id: None,
            ack_wait_for_idle: false,
            unacked: false,
            deferred: None,
            state_since_ms: now,
            updated_at_ms: now,
            seq: 1,
        }
    }
}

pub fn seat_status_path(root: &Path, task: &str, seat: &str) -> Result<PathBuf, OrbitError> {
    check_task(task)?;
    // Roles cannot contain hyphens, so the first hyphen uniquely separates the slot.
    let name = SeatKey::parse(seat)?.as_key().replace(':', "-");
    safe_relative_path(
        root,
        &format!(".orbit/seat-status/{task}/{name}.json"),
        false,
    )
}

pub fn read_seat_status(
    root: &Path,
    task: &str,
    seat: &str,
) -> Result<Option<SeatRuntimeStatus>, OrbitError> {
    let path = seat_status_path(root, task, seat)?;
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(serde_json::from_slice::<SeatRuntimeStatus>(&bytes)
        .ok()
        .filter(|s| s.schema_version == 1 && s.task_id == task && s.seat_key == seat))
}

fn status_files(root: &Path, task: &str) -> Result<Vec<String>, OrbitError> {
    check_task(task)?;
    let anchor = safe_relative_path(root, &format!(".orbit/seat-status/{task}/.scan"), false)?;
    let dir = anchor.parent().unwrap();
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
        {
            names.push(name.replacen('-', ":", 1));
        }
    }
    names.sort();
    Ok(names)
}

pub fn list_seat_statuses(root: &Path, task: &str) -> Result<Vec<SeatRuntimeStatus>, OrbitError> {
    let mut result = vec![];
    for seat in status_files(root, task)? {
        if let Ok(Some(status)) = read_seat_status(root, task, &seat) {
            result.push(status)
        }
    }
    Ok(result)
}

pub fn remove_seat_status(root: &Path, task: &str, seat: &str) -> Result<(), OrbitError> {
    match fs::remove_file(seat_status_path(root, task, seat)?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

pub fn remove_task_seat_statuses(root: &Path, task: &str) -> Result<(), OrbitError> {
    for seat in status_files(root, task)? {
        if SeatKey::parse(&seat).is_ok() {
            remove_seat_status(root, task, &seat)?
        }
    }
    Ok(())
}

/// Low-level snapshot writer. Read-modify-write callers must hold the task lock.
pub fn write_seat_status(root: &Path, status: &SeatRuntimeStatus) -> Result<(), OrbitError> {
    let path = seat_status_path(root, &status.task_id, &status.seat_key)?;
    write_atomic_json(&path, status)
}

/// Mutate ancillary wake fields without refreshing an agent observation. The
/// callback runs under the same lock as binding, task closure and hook reports.
pub fn update_wake_status(
    root: &Path,
    seat: &SessionRecord,
    now: u64,
    update: impl FnOnce(&mut SeatRuntimeStatus, &crate::v5::schema::TaskStateV5) -> bool,
) -> Result<bool, OrbitError> {
    let task = &seat.task_id;
    check_task(task)?;
    let _lock = AdvisoryLock::acquire(root, &format!(".orbit/tasks/{task}/{V5_STATE_FILE}"), 2.0)?;
    let board = JsonlDirStorage::open(root, OpenMode::ReadOnly)?.get_task(task)?;
    let key = seat.seat_key();
    if board.state.is_terminal()
        || board
            .seats
            .get(&key)
            .is_none_or(|s| s.session_id != seat.session_id)
    {
        return Ok(false);
    }
    let mut status = read_seat_status(root, task, &key)?
        .filter(|s| s.session_id == seat.session_id)
        .unwrap_or_else(|| {
            let mut s =
                SeatRuntimeStatus::new(seat, SeatRuntimeState::Idle, SeatStatusSource::Probe, now);
            s.seq = 0;
            s
        });
    if !update(&mut status, &board) {
        return Ok(false);
    }
    status.seq = status.seq.saturating_add(1);
    write_seat_status(root, &status)?;
    Ok(true)
}

/// Serialize with unbind and closure. A watchdog must cite the sequence it observed.
pub fn upsert_seat_status(root: &Path, mut report: SeatRuntimeStatus) -> Result<bool, OrbitError> {
    let task = &report.task_id;
    check_task(task)?;
    let _lock = AdvisoryLock::acquire(root, &format!(".orbit/tasks/{task}/{V5_STATE_FILE}"), 2.0)?;
    let board = JsonlDirStorage::open(root, OpenMode::ReadOnly)?.get_task(task)?;
    if board.state.is_terminal()
        || !board
            .seats
            .get(&report.seat_key)
            .is_some_and(|s| s.session_id == report.session_id)
    {
        return Ok(false);
    }
    let previous = read_seat_status(root, task, &report.seat_key)?
        .filter(|s| s.session_id == report.session_id);
    let watchdog = report.source == SeatStatusSource::Daemon;
    if watchdog
        && (!matches!(
            report.state,
            SeatRuntimeState::Crashed | SeatRuntimeState::Stalled
        ) || !previous.as_ref().is_some_and(|s| s.seq == report.seq))
    {
        return Ok(false);
    }
    let pre_compact = report.source == SeatStatusSource::Hook
        && report.last_event == "compact"
        && report.state == SeatRuntimeState::Working;
    let post_compact =
        report.source == SeatStatusSource::Hook && report.last_event == "post_compact";
    if post_compact {
        report.last_event = "compact".into();
        report.state = if previous
            .as_ref()
            .is_some_and(|s| s.state == SeatRuntimeState::Working)
        {
            SeatRuntimeState::Working
        } else {
            SeatRuntimeState::Idle
        };
    }
    let is_compact = report.source == SeatStatusSource::Hook && report.last_event == "compact";
    if let Some(old) = previous {
        let lower_source_blocked = !watchdog
            && report.source.priority() < old.source.priority()
            && (report.source == SeatStatusSource::Probe || old.state != SeatRuntimeState::Idle);
        if report.updated_at_ms < old.updated_at_ms || lower_source_blocked {
            return Ok(false);
        }
        if pre_compact {
            report.state = old.state
        } else if old.last_event == "compact"
            && report.source == SeatStatusSource::Hook
            && report.state == SeatRuntimeState::Idle
            && matches!(report.last_event.as_str(), "stop" | "idle")
        {
            report.last_event = "compact".to_string();
        }
        report.state_since_ms = if report.state == old.state {
            old.state_since_ms
        } else {
            report.updated_at_ms
        };
        report.seq = old.seq.saturating_add(1);
        report.pid = report.pid.or_else(|| {
            (old.state != SeatRuntimeState::Crashed)
                .then_some(old.pid)
                .flatten()
                .filter(|pid| !crate::v5::sessions::is_shared_agent_daemon_pid(Some(*pid)))
        });
        report.agent_session_id = report.agent_session_id.or(old.agent_session_id);
        report.pending_ack_ticket_id = old.pending_ack_ticket_id;
        report.delivered_at_ms = old.delivered_at_ms;
        report.delivered_event_id = old.delivered_event_id;
        report.acked_ticket_id = old.acked_ticket_id;
        report.unacked = old.unacked;
        report.ack_wait_for_idle = old.ack_wait_for_idle;
        report.deferred = old.deferred;
    }
    let is_wake_ack = report.source == SeatStatusSource::Hook && report.last_event == "wake_ack";
    let is_heartbeat = report.source == SeatStatusSource::Hook && report.last_event == "heartbeat";
    if is_wake_ack && report.updated_at_ms >= report.delivered_at_ms.unwrap_or(0) {
        report.ack_wait_for_idle = false;
        if let Some(ticket) = report.pending_ack_ticket_id.take() {
            report.acked_ticket_id = Some(ticket);
            report.unacked = false;
        }
    } else if report.ack_wait_for_idle {
        if report.state == SeatRuntimeState::Idle {
            report.ack_wait_for_idle = false;
            report.delivered_at_ms = Some(report.updated_at_ms);
        }
    } else if !is_compact
        && !is_heartbeat
        && !is_wake_ack
        && matches!(
            report.state,
            SeatRuntimeState::Working | SeatRuntimeState::Blocked
        )
        && report.state_since_ms >= report.delivered_at_ms.unwrap_or(0)
        && let Some(ticket) = report.pending_ack_ticket_id.take()
    {
        report.acked_ticket_id = Some(ticket);
        report.unacked = false;
    }
    write_seat_status(root, &report)?;
    Ok(true)
}

/// Recover a previously crashed or exited seat once its bound pane reopens a live agent PID.
/// Uses `expected_seq` under the seat-status lock so a concurrent hook report is never clobbered.
pub fn recover_seat_status(
    root: &Path,
    seat: &SessionRecord,
    new_pid: u32,
    now: u64,
    expected_seq: Option<u64>,
) -> Result<bool, OrbitError> {
    let task = seat.task_id.as_str();
    check_task(task)?;
    let key = seat.seat_key();
    let _lock = AdvisoryLock::acquire(root, &format!(".orbit/tasks/{task}/{V5_STATE_FILE}"), 2.0)?;
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
    let board = ro.get_task(task)?;
    if board.state.is_terminal()
        || !board
            .seats
            .get(&key)
            .is_some_and(|s| s.session_id == seat.session_id)
    {
        return Ok(false);
    }
    let existing = read_seat_status(root, task, &key)?.filter(|s| s.session_id == seat.session_id);
    if existing.as_ref().map(|s| s.seq) != expected_seq {
        return Ok(false);
    }
    let mut recovered =
        SeatRuntimeStatus::new(seat, SeatRuntimeState::Idle, SeatStatusSource::Probe, now);
    recovered.last_event = "reopened".to_string();
    recovered.detail.clear();
    recovered.pid = Some(new_pid);
    recovered.agent_session_id = None;
    recovered.seq = existing.as_ref().map_or(1, |s| s.seq.saturating_add(1));
    write_seat_status(root, &recovered)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{CreateTaskRequest, HandoffV5Request, SetStateV5Request};
    use crate::v5::{
        schema::WorkState,
        sessions::{BindRoleRequest, UnbindRoleRequest, bind_role, unbind_role},
    };
    use SeatRuntimeState::*;
    use SeatStatusSource::*;

    const TASK: &str = "runtime_test";
    const KEY: &str = "executor:backend";
    fn fixture() -> (PathBuf, JsonlDirStorage, SessionRecord) {
        let dir = std::env::temp_dir().join(format!(
            "orbit-runtime-{:?}-{}-{}",
            std::thread::current().id(),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple(TASK, "test", "planner/p"))
            .unwrap();
        let seat = bind_role(
            &root,
            BindRoleRequest {
                task_id: TASK.into(),
                role: KEY.into(),
                session_id: "executor/e".into(),
                harness: Some("pi".into()),
                transport: Default::default(),
                handle: None,
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: None,
                replace: false,
                liveness_override: None,
            },
            2.0,
        )
        .unwrap();
        (root, db, seat)
    }

    #[test]
    fn round_trip_without_board_changes_and_unbind() {
        let (root, db, seat) = fixture();
        let revision = db.get_task(TASK).unwrap().board_revision;
        assert!(seat_status_path(&root, TASK, "executor:../a").is_err());
        assert!(seat_status_path(&root, "../x", KEY).is_err());
        assert!(list_seat_statuses(&root, TASK).unwrap().is_empty());
        assert!(!root.join(".orbit/seat-status").exists());
        let path = seat_status_path(&root, TASK, KEY).unwrap();
        assert!(path.ends_with("executor-backend.json"));
        let s = SeatRuntimeStatus::new(&seat, Idle, Hook, 10);
        write_seat_status(&root, &s).unwrap();
        assert_eq!(
            list_seat_statuses(&root, TASK).unwrap(),
            std::slice::from_ref(&s)
        );
        fs::write(&path, b"{").unwrap();
        assert!(read_seat_status(&root, TASK, KEY).unwrap().is_none());
        assert!(list_seat_statuses(&root, TASK).unwrap().is_empty());
        assert!(upsert_seat_status(&root, s.clone()).unwrap());
        assert_eq!(db.get_task(TASK).unwrap().board_revision, revision);
        unbind_role(
            &root,
            UnbindRoleRequest {
                task_id: TASK.into(),
                role: KEY.into(),
                session_id: Some(seat.session_id),
                force: false,
            },
            2.0,
        )
        .unwrap();
        assert!(!upsert_seat_status(&root, s).unwrap());
        assert!(!path.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn heartbeat_cannot_ack_a_turn_that_predates_delivery() {
        let (root, _, seat) = fixture();
        let mut working = SeatRuntimeStatus::new(&seat, Working, Hook, 10);
        working.pending_ack_ticket_id = Some("wake".into());
        working.delivered_at_ms = Some(20);
        write_seat_status(&root, &working).unwrap();
        assert!(
            upsert_seat_status(&root, SeatRuntimeStatus::new(&seat, Working, Hook, 30)).unwrap()
        );
        let saved = read_seat_status(&root, TASK, KEY).unwrap().unwrap();
        assert_eq!(saved.pending_ack_ticket_id.as_deref(), Some("wake"));
        assert_eq!(saved.state_since_ms, 10);
        assert!(
            upsert_seat_status(&root, SeatRuntimeStatus::new(&seat, Blocked, Hook, 40)).unwrap()
        );
        assert_eq!(
            read_seat_status(&root, TASK, KEY)
                .unwrap()
                .unwrap()
                .acked_ticket_id
                .as_deref(),
            Some("wake")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn arbitration_and_watchdog_fence() {
        let (root, _, seat) = fixture();
        let update = |source, t| {
            upsert_seat_status(&root, SeatRuntimeStatus::new(&seat, Working, source, t)).unwrap()
        };
        assert!(update(Probe, 1));
        assert!(update(Hook, 2));
        assert!(!update(Probe, 3));
        assert!(!update(Acp, 1));
        assert!(update(Acp, 3));
        assert!(!update(Hook, 4));
        assert!(!update(Daemon, 5));
        let mut watchdog = read_seat_status(&root, TASK, KEY).unwrap().unwrap();
        assert_eq!((watchdog.seq, watchdog.state_since_ms), (3, 1));
        watchdog.source = Daemon;
        watchdog.state = Stalled;
        watchdog.updated_at_ms = 6;
        assert!(upsert_seat_status(&root, watchdog.clone()).unwrap());
        assert!(!upsert_seat_status(&root, watchdog).unwrap());

        // PreCompact followed by Stop must preserve `last_event == "compact"` until a new turn starts.
        let mut pre_compact = SeatRuntimeStatus::new(&seat, Working, Hook, 10);
        pre_compact.last_event = "compact".into();
        assert!(upsert_seat_status(&root, pre_compact).unwrap());
        let mut stop = SeatRuntimeStatus::new(&seat, Idle, Hook, 11);
        stop.last_event = "stop".into();
        assert!(upsert_seat_status(&root, stop).unwrap());
        let after_stop = read_seat_status(&root, TASK, KEY).unwrap().unwrap();
        assert_eq!(after_stop.state, Idle);
        assert_eq!(after_stop.last_event, "compact");
        let mut resumed = SeatRuntimeStatus::new(&seat, Working, Hook, 12);
        resumed.last_event = "UserPromptSubmit".into();
        assert!(upsert_seat_status(&root, resumed).unwrap());
        assert_eq!(
            read_seat_status(&root, TASK, KEY)
                .unwrap()
                .unwrap()
                .last_event,
            "UserPromptSubmit"
        );

        // Post-compact Idle (e.g. SessionStart(source="compact")) must transition Working -> Idle
        // with last_event="compact" rather than staying stuck in Working.
        let mut post_compact = SeatRuntimeStatus::new(&seat, Idle, Hook, 13);
        post_compact.last_event = "compact".into();
        assert!(upsert_seat_status(&root, post_compact).unwrap());
        let after_post = read_seat_status(&root, TASK, KEY).unwrap().unwrap();
        assert_eq!(after_post.state, Idle);
        assert_eq!(after_post.last_event, "compact");

        // bind --replace with the SAME session_id must still clear stale Crashed status + dead pid.
        let mut crashed = after_post;
        crashed.state = Crashed;
        crashed.source = Daemon;
        crashed.pid = Some(0);
        crashed.updated_at_ms = 14;
        assert!(upsert_seat_status(&root, crashed).unwrap());
        bind_role(
            &root,
            BindRoleRequest {
                task_id: TASK.into(),
                role: KEY.into(),
                session_id: seat.session_id.clone(),
                harness: Some("pi".into()),
                transport: Default::default(),
                handle: None,
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: None,
                replace: true,
                liveness_override: None,
            },
            2.0,
        )
        .unwrap();
        assert!(read_seat_status(&root, TASK, KEY).unwrap().is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn terminal_transitions_clean_status_and_reject_late_reports() {
        for handoff in [true, false] {
            let (root, mut db, seat) = fixture();
            let s = SeatRuntimeStatus::new(&seat, Working, Hook, 10);
            write_seat_status(&root, &s).unwrap();
            if handoff {
                db.apply_handoff(HandoffV5Request {
                    task_id: TASK.into(),
                    actor: "planner/p".into(),
                    msg: "cancel".into(),
                    state: Some(WorkState::Cancelled),
                    expected_revision: None,
                    stage: None,
                    next: None,
                    blocked_by: None,
                    evidence: vec![],
                    op_id: None,
                    inbox_target_role: None,
                })
                .unwrap();
            } else {
                db.set_state(SetStateV5Request {
                    task_id: TASK.into(),
                    actor: "planner/p".into(),
                    state: WorkState::Done,
                    expected_revision: None,
                    next: None,
                    blocked_by: None,
                    msg: None,
                    op_id: None,
                })
                .unwrap();
            }
            assert!(!upsert_seat_status(&root, s).unwrap());
            assert!(!seat_status_path(&root, TASK, KEY).unwrap().exists());
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn recovery_from_crashed_does_not_inherit_dead_pid() {
        let (root, _db, seat) = fixture();
        let mut crashed = SeatRuntimeStatus::new(&seat, Crashed, Daemon, 10);
        crashed.pid = Some(999_999);
        write_seat_status(&root, &crashed).unwrap();

        let mut recovered = SeatRuntimeStatus::new(&seat, Working, Hook, 20);
        recovered.pid = None;
        assert!(upsert_seat_status(&root, recovered).unwrap());
        let saved = read_seat_status(&root, TASK, KEY).unwrap().unwrap();
        assert_eq!(saved.state, Working);
        assert_eq!(
            saved.pid, None,
            "in-place recovery without --pid must not re-inherit dead PID from Crashed"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unacked_freshness_uses_delivered_timestamp_on_long_idle_seat() {
        let (root, _db, seat) = fixture();
        let mut s = SeatRuntimeStatus::new(&seat, Idle, Hook, 1_000);
        s.unacked = true;
        s.delivered_at_ms = Some(970_000);
        let now = 1_000_000;
        assert!(!is_seat_status_fresh(&s, now));
        assert!(is_unacked_fresh(&s, now));
        assert!(!is_unacked_fresh(&s, now + 700_000));
        s.unacked = false;
        assert!(!is_unacked_fresh(&s, now));
        fs::remove_dir_all(root).unwrap();
    }
}
