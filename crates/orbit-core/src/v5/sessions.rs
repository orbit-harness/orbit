//! `.orbit/sessions.json` human-bound seat registry with anti-hijack `--replace`
//! protection and atomic sync into `TaskStateV5::seats` + `events.jsonl`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use crate::OrbitError;
use crate::common::{check_task, sanitize_line, sha256_hex};
use crate::lock::AdvisoryLock;
use crate::root::{safe_relative_path, validate_canonical_root};
use crate::storage::{EventQuery, JsonlDirStorage, OpenMode, Storage};
use crate::v5::acp_catalog::is_local_host;
use crate::v5::projector::render_hot_state_md_with_root;
use crate::v5::roles::{RoleRegistry, SeatKey};
use crate::v5::schema::{
    AcpPermissionPolicy, EventKind, ExecutionMode, LivenessState, OrbitEvent, RoleSeat, TaskMode,
    TaskStateV5, V5_EVENTS_FILE, V5_SCHEMA_VERSION, V5_SESSIONS_REL, V5_STATE_FILE, check_actor,
};
use crate::v5::{evaluate_pid_liveness, now_board_timestamp};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    NativeTermd,
    PiRpc,
    Acp,
    OrbitPty,
    TmuxPane,
    RexBlock,
    HerdrPane,
    ColdResume,
    #[default]
    ExternalCard,
}

impl TransportKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NativeTermd => "native_termd",
            Self::PiRpc => "pi_rpc",
            Self::Acp => "acp",
            Self::OrbitPty => "orbit_pty",
            Self::TmuxPane => "tmux_pane",
            Self::RexBlock => "rex_block",
            Self::HerdrPane => "herdr_pane",
            Self::ColdResume => "cold_resume",
            Self::ExternalCard => "external_card",
        }
    }

    pub fn parse_str(value: &str) -> Result<Self, OrbitError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "native_termd" | "native-termd" | "native" | "termd" => Ok(Self::NativeTermd),
            "pi_rpc" | "pi-rpc" | "rpc" => Ok(Self::PiRpc),
            "acp" => Ok(Self::Acp),
            "orbit_pty" | "orbit-pty" | "pty" => Ok(Self::OrbitPty),
            "tmux_pane" | "tmux-pane" | "tmux" => Ok(Self::TmuxPane),
            "rex_block" | "rex-block" | "rex" => Ok(Self::RexBlock),
            "herdr_pane" | "herdr-pane" | "herdr" => Ok(Self::HerdrPane),
            "cold_resume" | "cold-resume" | "resume" => Ok(Self::ColdResume),
            "external_card" | "external-card" | "card" => Ok(Self::ExternalCard),
            other => Err(OrbitError::invalid(format!(
                "invalid transport '{other}'; expected native_termd, herdr_pane, rex_block, tmux_pane, acp, pi_rpc, orbit_pty, cold_resume, or external_card"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionRecord {
    pub task_id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default)]
    pub transport: TransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termd_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default)]
    pub liveness: LivenessState,
    pub bound_at: String,
    pub updated_at: String,
}

impl SessionRecord {
    /// Canonical task-local seat key: `<role>` (default slot) or `<role>:<slot>`.
    pub fn seat_key(&self) -> String {
        match self.slot.as_deref() {
            Some(slot) if !slot.is_empty() => format!("{}:{slot}", self.role),
            _ => self.role.clone(),
        }
    }

    pub fn to_role_seat(&self) -> RoleSeat {
        RoleSeat {
            role: self.role.clone(),
            slot: self.slot.clone(),
            session_id: self.session_id.clone(),
            harness: self.harness.clone(),
            transport: Some(self.transport.as_str().to_string()),
            liveness: self.liveness,
            host: self.host.clone(),
            pid: self.pid,
            handle: self.handle.clone(),
            termd_generation: self.termd_generation,
            acp_session_id: self.acp_session_id.clone(),
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            thinking: self.thinking.clone(),
            updated_at: self.updated_at.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionsFileV5 {
    pub schema_version: u32,
    pub revision: String,
    pub sessions: Vec<SessionRecord>,
}

impl Default for SessionsFileV5 {
    fn default() -> Self {
        let mut f = Self {
            schema_version: V5_SCHEMA_VERSION,
            revision: String::new(),
            sessions: Vec::new(),
        };
        let _ = f.recompute_revision();
        f
    }
}

impl SessionsFileV5 {
    pub fn recompute_revision(&mut self) -> Result<String, OrbitError> {
        self.revision.clear();
        let bytes = serde_json::to_vec(self)
            .map_err(|e| OrbitError::invalid(format!("serialize sessions.json: {e}")))?;
        let hash = sha256_hex(&bytes);
        self.revision = hash.clone();
        Ok(hash)
    }
}

#[derive(Debug, Clone)]
pub struct BindRoleRequest {
    pub task_id: String,
    /// Target role or `<role>:<slot>` seat key.
    pub role: String,
    pub session_id: String,
    pub harness: Option<String>,
    pub transport: TransportKind,
    pub handle: Option<String>,
    pub acp_session_id: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
    pub host: Option<String>,
    pub pid: Option<u32>,
    pub replace: bool,
    pub liveness_override: Option<LivenessState>,
}

impl BindRoleRequest {
    /// Attach an optional multi-seat slot name to this bind request (`<role>:<slot>`).
    pub fn with_slot(mut self, slot: Option<&str>) -> Result<Self, OrbitError> {
        let key = SeatKey::from_parts(&self.role, slot)?;
        self.role = key.as_key();
        Ok(self)
    }
}

/// Exact binding identity captured by an interactive confirmation modal before retiring
/// or unbinding a seat. Checked atomically under the `sessions.json` + task state locks so
/// a same-`session_id` replacement (`orbit bind --replace` onto a new handle/transport/generation)
/// can never be accidentally retired or terminated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatBindingExpectation {
    pub seat_key: String,
    pub session_id: String,
    pub transport: TransportKind,
    pub handle: Option<String>,
    pub termd_generation: Option<u64>,
}

impl SeatBindingExpectation {
    pub fn from_record(rec: &SessionRecord) -> Self {
        Self {
            seat_key: rec.seat_key(),
            session_id: rec.session_id.clone(),
            transport: rec.transport,
            handle: rec.handle.clone(),
            termd_generation: rec.termd_generation,
        }
    }

    pub fn matches(&self, rec: &SessionRecord) -> bool {
        self.seat_key == rec.seat_key()
            && self.session_id == rec.session_id
            && self.transport == rec.transport
            && self.handle == rec.handle
            && self.termd_generation == rec.termd_generation
    }
}

#[derive(Debug, Clone)]
pub struct UnbindRoleRequest {
    pub task_id: String,
    /// Target role or `<role>:<slot>` seat key.
    pub role: String,
    pub session_id: Option<String>,
    pub force: bool,
}

impl UnbindRoleRequest {
    /// Attach an optional multi-seat slot name to this unbind request (`<role>:<slot>`).
    pub fn with_slot(mut self, slot: Option<&str>) -> Result<Self, OrbitError> {
        let key = SeatKey::from_parts(&self.role, slot)?;
        self.role = key.as_key();
        Ok(self)
    }
}

fn read_sessions_file(root: &Path) -> Result<SessionsFileV5, OrbitError> {
    let path = safe_relative_path(root, V5_SESSIONS_REL, false)?;
    if !path.exists() {
        return Ok(SessionsFileV5::default());
    }
    let bytes = fs::read(&path)?;
    serde_json::from_slice(&bytes)
        .map_err(|e| OrbitError::invalid(format!("corrupt sessions.json: {e}")))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), OrbitError> {
    let parent = path
        .parent()
        .ok_or_else(|| OrbitError::invalid("missing parent dir"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("orbit-tmp");
    let tmp = parent.join(format!(".{name}.tmp.{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Evaluate 3-valued liveness for a bound seat.
///
/// For local `TransportKind::Acp` seats bound to a persisted `acp_session_id` without a standing
/// CLI PID, `orbitd` attaches on-demand via ACP stdio, so the seat is `Live` as long as it targets
/// the local host (not a remote `remote:` endpoint).
pub fn evaluate_session_liveness(
    transport: TransportKind,
    pid: Option<u32>,
    host: Option<&str>,
    acp_session_id: Option<&str>,
    handle: Option<&str>,
) -> LivenessState {
    if pid.is_some() {
        return evaluate_pid_liveness(pid, host);
    }
    if transport == TransportKind::Acp
        && acp_session_id.is_some_and(|s| !s.trim().is_empty())
        && is_local_host(host)
        && !handle.is_some_and(|h| h.trim().starts_with("remote:"))
    {
        return LivenessState::Live;
    }
    if transport == TransportKind::NativeTermd
        && handle.is_some_and(|h| {
            let trimmed = h.trim();
            !trimmed.is_empty() && !trimmed.starts_with("remote:")
        })
        && is_local_host(host)
    {
        return LivenessState::Live;
    }
    LivenessState::Unverifiable
}

/// Strictly read-only listing of bound seats with freshly evaluated 3-valued liveness.
pub fn list_sessions(
    root: &Path,
    task_filter: Option<&str>,
) -> Result<Vec<SessionRecord>, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    if let Some(tid) = task_filter {
        check_task(tid)?;
    }
    let file = read_sessions_file(&canonical)?;
    let mut out = Vec::new();
    for mut rec in file.sessions {
        if let Some(tid) = task_filter
            && rec.task_id != tid
        {
            continue;
        }
        if rec.pid.is_some()
            || (rec.transport == TransportKind::Acp
                && rec.acp_session_id.is_some()
                && rec.liveness == LivenessState::Unverifiable)
            || (rec.transport == TransportKind::NativeTermd
                && rec.handle.is_some()
                && rec.liveness == LivenessState::Unverifiable)
        {
            rec.liveness = evaluate_session_liveness(
                rec.transport,
                rec.pid,
                rec.host.as_deref(),
                rec.acp_session_id.as_deref(),
                rec.handle.as_deref(),
            );
        }
        out.push(rec);
    }
    Ok(out)
}

/// Bind a human session to `(task_id, seat_key)` in `.orbit/sessions.json` and `TaskStateV5::seats`.
///
/// Validates `req.role` (`<role>` or `<role>:<slot>`) against the 4-layer `RoleRegistry`
/// (rejecting unregistered or retired roles). Refuses silent seat hijacking on the same
/// `seat_key` with exit `3` (`code: "seat_already_bound"`) unless `replace == true`.
pub fn bind_role(
    root: &Path,
    req: BindRoleRequest,
    timeout_secs: f64,
) -> Result<SessionRecord, OrbitError> {
    bind_role_with_generation(root, req, None, timeout_secs)
}

/// Like [`bind_role`], additionally persisting an authoritative `termd_generation` for
/// `TransportKind::NativeTermd` seats so stale wakes and hooks are rejected fail-closed.
pub fn bind_role_with_generation(
    root: &Path,
    req: BindRoleRequest,
    termd_generation: Option<u64>,
    timeout_secs: f64,
) -> Result<SessionRecord, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(&req.task_id)?;
    let registry = RoleRegistry::load(&canonical, Some(&req.task_id))?;
    let (seat_key, _spec) = registry.resolve_bindable(&req.role)?;
    let seat_key_str = seat_key.as_key();
    let role = seat_key.role.clone();
    check_actor(&req.session_id)?;

    let _sessions_lock = AdvisoryLock::acquire(&canonical, V5_SESSIONS_REL, timeout_secs)?;
    let task_state_rel = format!(".orbit/tasks/{}/{V5_STATE_FILE}", req.task_id);
    let _task_lock = AdvisoryLock::acquire(&canonical, &task_state_rel, timeout_secs)?;

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let mut state = ro.get_task(&req.task_id)?;
    if state.mode == TaskMode::Solo && role == "solo" && seat_key.slot.is_some() {
        return Err(OrbitError::invalid(
            "solo mode supports only the default 'solo' seat without a --slot suffix",
        ));
    }
    let mut events = ro.get_events(&req.task_id, &EventQuery::default())?;

    let mut sessions_file = read_sessions_file(&canonical)?;
    let existing_session = sessions_file
        .sessions
        .iter()
        .find(|s| s.task_id == req.task_id && s.seat_key() == seat_key_str)
        .map(|s| s.session_id.clone());
    if let Some(ref existing) = existing_session
        && !req.replace
    {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("seat_already_bound"));
        details.insert("task_id".to_string(), json!(req.task_id));
        details.insert("role".to_string(), json!(role));
        details.insert("seat_key".to_string(), json!(seat_key_str));
        details.insert("existing_session".to_string(), json!(existing));
        return Err(OrbitError::conflict(format!(
            "seat '{seat_key_str}' on task '{}' is already bound to '{existing}'; pass --replace to rebind or --slot <name> to add another seat",
            req.task_id
        ))
        .with_details(details));
    }

    let now = now_board_timestamp();
    let liveness = req.liveness_override.unwrap_or_else(|| {
        evaluate_session_liveness(
            req.transport,
            req.pid,
            req.host.as_deref(),
            req.acp_session_id.as_deref(),
            req.handle.as_deref(),
        )
    });

    let record = SessionRecord {
        task_id: req.task_id.clone(),
        role: role.clone(),
        slot: seat_key.slot.clone(),
        session_id: req.session_id.clone(),
        harness: req.harness,
        transport: req.transport,
        handle: req.handle,
        termd_generation,
        acp_session_id: req.acp_session_id,
        cwd: req.cwd,
        model: req.model,
        thinking: req.thinking,
        host: req.host,
        pid: req.pid,
        liveness,
        bound_at: now.clone(),
        updated_at: now.clone(),
    };

    sessions_file
        .sessions
        .retain(|s| !(s.task_id == req.task_id && s.seat_key() == seat_key_str));
    sessions_file.sessions.push(record.clone());
    sessions_file.sessions.sort_by(|a, b| {
        (a.task_id.as_str(), a.seat_key()).cmp(&(b.task_id.as_str(), b.seat_key()))
    });
    sessions_file.recompute_revision()?;

    let sessions_path = safe_relative_path(&canonical, V5_SESSIONS_REL, true)?;
    let sessions_bytes = serde_json::to_vec_pretty(&sessions_file)
        .map_err(|e| OrbitError::invalid(format!("serialize sessions.json: {e}")))?;
    write_atomic(&sessions_path, &sessions_bytes)?;

    // Sync into TaskStateV5::seats + role header fields + events.jsonl + projected Hot state.md.
    state
        .seats
        .insert(seat_key_str.clone(), record.to_role_seat());
    sync_role_field_on_bind(
        &mut state,
        &role,
        &req.session_id,
        existing_session.as_deref(),
    );
    let ev = build_seat_event(
        &state,
        &events,
        &req.session_id,
        "bound",
        &role,
        &seat_key_str,
        seat_key.slot.as_deref(),
        &req.session_id,
        record.transport.as_str(),
    );
    state.head_event_id = Some(ev.id.clone());
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;

    append_and_persist_task(&canonical, &state, &mut events, &ev)?;
    if existing_session.is_some() {
        super::seat_status::remove_seat_status(&canonical, &req.task_id, &seat_key_str)?;
    }
    Ok(record)
}

/// Unbind `(task_id, seat_key)` from `.orbit/sessions.json` and `TaskStateV5::seats`.
///
/// Accepts `<role>` or `<role>:<slot>` in `req.role` (and still allows unbinding seats of
/// retired role definitions).
pub fn unbind_role(
    root: &Path,
    req: UnbindRoleRequest,
    timeout_secs: f64,
) -> Result<SessionRecord, OrbitError> {
    unbind_role_with_action(root, req, "unbound", None, None, timeout_secs)
}

/// Unbind `(task_id, seat_key)` while emitting a `SeatUpdated` event carrying `action`
/// (e.g. `"retired"` for safe seat retirement, distinct from `"unbound"`).
///
/// When `new_next` is provided, `state.next` is updated atomically inside the same
/// task mutation so the stale-`Next` guard never leaves a half-applied retirement.
/// When `actor_override` is provided, that actor is recorded on the emitted event.
pub fn unbind_role_with_action(
    root: &Path,
    req: UnbindRoleRequest,
    action: &str,
    new_next: Option<&str>,
    actor_override: Option<&str>,
    timeout_secs: f64,
) -> Result<SessionRecord, OrbitError> {
    unbind_role_with_action_checked(
        root,
        req,
        action,
        new_next,
        actor_override,
        None,
        timeout_secs,
    )
}

/// Variant of [`unbind_role_with_action`] that atomically verifies `expected_binding`
/// (`session_id`, `transport`, `handle`, `termd_generation`) under the `sessions.json` +
/// task state locks before removing the binding.
pub fn unbind_role_with_action_checked(
    root: &Path,
    req: UnbindRoleRequest,
    action: &str,
    new_next: Option<&str>,
    actor_override: Option<&str>,
    expected_binding: Option<&SeatBindingExpectation>,
    timeout_secs: f64,
) -> Result<SessionRecord, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(&req.task_id)?;
    let seat_key = SeatKey::parse(&req.role)?;
    let seat_key_str = seat_key.as_key();
    if let Some(ref sid) = req.session_id {
        check_actor(sid)?;
    }

    let _sessions_lock = AdvisoryLock::acquire(&canonical, V5_SESSIONS_REL, timeout_secs)?;
    let task_state_rel = format!(".orbit/tasks/{}/{V5_STATE_FILE}", req.task_id);
    let _task_lock = AdvisoryLock::acquire(&canonical, &task_state_rel, timeout_secs)?;

    let mut sessions_file = read_sessions_file(&canonical)?;
    let idx = sessions_file
        .sessions
        .iter()
        .position(|s| s.task_id == req.task_id && s.seat_key() == seat_key_str)
        .or_else(|| {
            // Never fall back across sibling slots when an exact binding expectation is given.
            if seat_key.slot.is_some() || expected_binding.is_some() {
                return None;
            }
            if let Some(ref sid) = req.session_id {
                return sessions_file.sessions.iter().position(|s| {
                    s.task_id == req.task_id && s.role == seat_key.role && s.session_id == *sid
                });
            }
            let matching: Vec<usize> = sessions_file
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, s)| s.task_id == req.task_id && s.role == seat_key.role)
                .map(|(i, _)| i)
                .collect();
            if matching.len() == 1 {
                Some(matching[0])
            } else {
                None
            }
        })
        .ok_or_else(|| {
            OrbitError::invalid(format!(
                "seat '{seat_key_str}' on task '{}' is not currently bound",
                req.task_id
            ))
        })?;
    if let Some(exp) = expected_binding
        && !exp.matches(&sessions_file.sessions[idx])
    {
        let actual = &sessions_file.sessions[idx];
        return Err(OrbitError::conflict(format!(
            "seat '{}' binding changed (now {} / {} / {:?} gen {:?}); refresh and reconfirm",
            actual.seat_key(),
            actual.session_id,
            actual.transport.as_str(),
            actual.handle,
            actual.termd_generation
        )));
    }
    if !req.force {
        match req.session_id.as_deref() {
            Some(caller) if caller == sessions_file.sessions[idx].session_id => {}
            Some(caller) => {
                return Err(OrbitError::conflict(format!(
                    "seat '{}' is bound to '{}', not '{caller}'; pass --force to unbind",
                    sessions_file.sessions[idx].seat_key(),
                    sessions_file.sessions[idx].session_id
                )));
            }
            None => {
                return Err(OrbitError::conflict(format!(
                    "seat '{}' is bound to '{}'; pass --session or --force to unbind",
                    sessions_file.sessions[idx].seat_key(),
                    sessions_file.sessions[idx].session_id
                )));
            }
        }
    }

    let removed = sessions_file.sessions.remove(idx);
    let removed_seat_key = removed.seat_key();
    sessions_file.recompute_revision()?;
    let sessions_path = safe_relative_path(&canonical, V5_SESSIONS_REL, true)?;
    let sessions_bytes = serde_json::to_vec_pretty(&sessions_file)
        .map_err(|e| OrbitError::invalid(format!("serialize sessions.json: {e}")))?;
    write_atomic(&sessions_path, &sessions_bytes)?;

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    if let Ok(mut state) = ro.get_task(&req.task_id) {
        let mut events = ro.get_events(&req.task_id, &EventQuery::default())?;
        state.seats.remove(&removed_seat_key);
        sync_role_field_on_unbind(&mut state, &removed.role, &removed.session_id);
        if let Some(next_value) = new_next {
            state.next = sanitize_line(next_value, 512);
        }
        let actor = actor_override
            .map(str::to_string)
            .or_else(|| req.session_id.clone())
            .unwrap_or_else(|| removed.session_id.clone());
        let ev = build_seat_event(
            &state,
            &events,
            &actor,
            action,
            &removed.role,
            &removed_seat_key,
            removed.slot.as_deref(),
            &removed.session_id,
            removed.transport.as_str(),
        );
        state.head_event_id = Some(ev.id.clone());
        state.updated_at = now_board_timestamp();
        state.rev_seq += 1;
        state.recompute_revision()?;
        append_and_persist_task(&canonical, &state, &mut events, &ev)?;
    }
    super::seat_status::remove_seat_status(&canonical, &req.task_id, &removed_seat_key)?;
    let _ = crate::v5::roster_seen::remove_roster_seen(&canonical, &req.task_id, &removed_seat_key);

    Ok(removed)
}

/// Refresh a bound seat's live PID in `.orbit/sessions.json` when the same bound pane/session
/// reopens its agent process in place. Strictly updates `sessions.json` only (zero `state.md` /
/// `board_revision` churn) and refuses dead PIDs or mismatched `(task_id, seat_key, session_id)`.
pub fn refresh_seat_pid(
    root: &Path,
    task_id: &str,
    seat_key: &str,
    session_id: &str,
    new_pid: u32,
    harness: Option<&str>,
    timeout_secs: f64,
) -> Result<bool, OrbitError> {
    refresh_seat_runtime(
        root,
        task_id,
        seat_key,
        session_id,
        Some(new_pid),
        None,
        harness,
        timeout_secs,
    )
}

fn process_cmdline(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        let output = std::process::Command::new("ps")
            .args(["-ww", "-p", &pid.to_string(), "-o", "args="])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let line = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (!line.is_empty()).then_some(line)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        None
    }
}

fn cmd_basename(cmdline: &str) -> &str {
    let token = cmdline.split_whitespace().next().unwrap_or("");
    let base = token
        .trim_start_matches('-')
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base)
}

fn is_bare_shell_cmdline(cmdline: &str) -> bool {
    matches!(
        cmd_basename(cmdline).to_ascii_lowercase().as_str(),
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ksh"
            | "csh"
            | "tcsh"
            | "nu"
            | "pwsh"
            | "powershell"
    )
}

fn is_shared_daemon_cmdline(cmdline: &str) -> bool {
    let lower = cmdline.to_ascii_lowercase();
    lower.contains("app-server-daemon")
        || lower.contains("app-server-daem")
        || (cmd_basename(cmdline).eq_ignore_ascii_case("codex")
            && (lower.contains(" app-server") || lower.contains("--managed-daemon")))
}

fn preserve_pane_pid(old_cmdline: &str, new_cmdline: &str) -> bool {
    is_shared_daemon_cmdline(new_cmdline) && !is_bare_shell_cmdline(old_cmdline)
}

/// Returns true when `pid` belongs to a shared background harness daemon (such as
/// Codex's `app-server --managed-daemon`), whose inherited terminal multiplexer env vars
/// come from whichever pane first booted the daemon rather than the active client pane.
pub fn is_shared_agent_daemon_pid(pid: Option<u32>) -> bool {
    pid.and_then(process_cmdline)
        .is_some_and(|cmd| is_shared_daemon_cmdline(&cmd))
}

/// Returns true when `new_pid` belongs to a shared background harness daemon (such as
/// Codex's `app-server-daemon`) while `old_pid` is still a live non-shell pane process.
pub fn should_preserve_pane_pid(
    old_pid: Option<u32>,
    new_pid: Option<u32>,
    host: Option<&str>,
) -> bool {
    let (Some(old), Some(new)) = (old_pid, new_pid) else {
        return false;
    };
    if old == new || evaluate_pid_liveness(Some(old), host) != LivenessState::Live {
        return false;
    }
    process_cmdline(new).is_some_and(|new_cmd| {
        is_shared_daemon_cmdline(&new_cmd)
            && process_cmdline(old).is_some_and(|old_cmd| preserve_pane_pid(&old_cmd, &new_cmd))
    })
}

/// Refresh volatile binding metadata without writing the task board.
#[allow(clippy::too_many_arguments)]
pub fn refresh_seat_runtime(
    root: &Path,
    task_id: &str,
    seat_key: &str,
    session_id: &str,
    new_pid: Option<u32>,
    new_cwd: Option<&str>,
    harness: Option<&str>,
    timeout_secs: f64,
) -> Result<bool, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(task_id)?;
    let parsed_key = SeatKey::parse(seat_key)?;
    let seat_key_str = parsed_key.as_key();
    check_actor(session_id)?;

    let _sessions_lock = AdvisoryLock::acquire(&canonical, V5_SESSIONS_REL, timeout_secs)?;
    let mut sessions_file = read_sessions_file(&canonical)?;
    let Some(rec) = sessions_file.sessions.iter_mut().find(|s| {
        s.task_id == task_id && s.seat_key() == seat_key_str && s.session_id == session_id
    }) else {
        return Ok(false);
    };
    let before = rec.clone();
    if let Some(cwd) = new_cwd.filter(|cwd| !cwd.trim().is_empty()) {
        rec.cwd = Some(cwd.to_owned());
    }
    if let Some(pid) = new_pid
        .filter(|p| !is_shared_agent_daemon_pid(Some(*p)))
        .filter(|p| evaluate_pid_liveness(Some(*p), rec.host.as_deref()) == LivenessState::Live)
    {
        if rec.pid != Some(pid)
            && !should_preserve_pane_pid(rec.pid, Some(pid), rec.host.as_deref())
        {
            rec.pid = Some(pid);
        }
        rec.liveness = LivenessState::Live;
    }
    if rec.harness.is_none() {
        rec.harness = harness
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(str::to_owned);
    }
    if *rec == before {
        return Ok(false);
    }
    rec.updated_at = now_board_timestamp();
    sessions_file.recompute_revision()?;
    let sessions_path = safe_relative_path(&canonical, V5_SESSIONS_REL, true)?;
    let sessions_bytes = serde_json::to_vec_pretty(&sessions_file)
        .map_err(|e| OrbitError::invalid(format!("serialize sessions.json: {e}")))?;
    write_atomic(&sessions_path, &sessions_bytes)?;
    Ok(true)
}

/// Update `execution_mode` (`manual` | `always-on`), `max_hops`, `restart_limit`,
/// and `confirm_wake` on a v5 task. Enabling `always-on` is executable directly without
/// a separate `trust.json` allowlist step.
#[allow(clippy::too_many_arguments)]
pub fn set_task_execution_policy(
    root: &Path,
    task_id: &str,
    actor: &str,
    execution_mode: ExecutionMode,
    max_hops: Option<u32>,
    restart_limit: Option<u32>,
    confirm_wake: Option<bool>,
    reset_hops: bool,
    _explicit_trust_file: Option<&Path>,
    timeout_secs: f64,
) -> Result<TaskStateV5, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(task_id)?;
    check_actor(actor)?;

    let task_state_rel = format!(".orbit/tasks/{task_id}/{V5_STATE_FILE}");
    let _task_lock = AdvisoryLock::acquire(&canonical, &task_state_rel, timeout_secs)?;

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let mut state = ro.get_task(task_id)?;
    let mut events = ro.get_events(task_id, &EventQuery::default())?;

    state.execution_mode = execution_mode;
    if let Some(mh) = max_hops {
        if mh == 0 || mh > 100 {
            return Err(OrbitError::invalid("max_hops must be between 1 and 100"));
        }
        state.max_hops = mh;
    }
    if let Some(rl) = restart_limit {
        if rl > 20 {
            return Err(OrbitError::invalid("restart_limit must be <= 20"));
        }
        state.restart_limit = rl;
    }
    if let Some(cw) = confirm_wake {
        state.confirm_wake = cw;
    }
    if reset_hops {
        state.hop_count = 0;
    }

    let now = now_board_timestamp();
    let seq = events.len() as u64 + 1;
    let seed = format!(
        "{task_id}:{seq}:{}",
        events.last().map(|e| e.id.as_str()).unwrap_or("root")
    );
    let ev_id = format!("ev_{seq:06}_{}", &sha256_hex(seed.as_bytes())[..6]);
    let ev = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: actor.to_string(),
        op_id: None,
        kind: EventKind::StateChanged,
        payload: json!({
            "msg": format!(
                "execution policy -> {} (max_hops={}, restart_limit={}, confirm_wake={})",
                state.execution_mode.as_str(),
                state.max_hops,
                state.restart_limit,
                state.confirm_wake
            ),
            "execution_mode": state.execution_mode.as_str(),
            "max_hops": state.max_hops,
            "restart_limit": state.restart_limit,
            "confirm_wake": state.confirm_wake,
        }),
        evidence: Vec::new(),
    };

    state.head_event_id = Some(ev_id);
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    append_and_persist_task(&canonical, &state, &mut events, &ev)?;
    Ok(state)
}

/// Update `acp_permission_policy` (`supervised` | `workspace_auto` | `fail_closed`) on a v5 task.
pub fn set_task_acp_permission_policy(
    root: &Path,
    task_id: &str,
    actor: &str,
    policy: AcpPermissionPolicy,
    timeout_secs: f64,
) -> Result<TaskStateV5, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(task_id)?;
    check_actor(actor)?;

    let task_state_rel = format!(".orbit/tasks/{task_id}/{V5_STATE_FILE}");
    let _task_lock = AdvisoryLock::acquire(&canonical, &task_state_rel, timeout_secs)?;

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let mut state = ro.get_task(task_id)?;
    let mut events = ro.get_events(task_id, &EventQuery::default())?;

    state.acp_permission_policy = policy;
    let now = now_board_timestamp();
    let seq = events.len() as u64 + 1;
    let seed = format!(
        "{task_id}:{seq}:{}",
        events.last().map(|e| e.id.as_str()).unwrap_or("root")
    );
    let ev_id = format!("ev_{seq:06}_{}", &sha256_hex(seed.as_bytes())[..6]);
    let ev = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: actor.to_string(),
        op_id: None,
        kind: EventKind::StateChanged,
        payload: json!({
            "msg": format!("acp permission policy -> {}", policy.as_str()),
            "acp_permission_policy": policy.as_str(),
        }),
        evidence: Vec::new(),
    };
    state.head_event_id = Some(ev_id);
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    append_and_persist_task(&canonical, &state, &mut events, &ev)?;
    Ok(state)
}

/// Increment `hop_count` on a task when a wake ticket is enqueued.
pub fn increment_task_hop_count(
    root: &Path,
    task_id: &str,
    timeout_secs: f64,
) -> Result<TaskStateV5, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(task_id)?;
    let task_state_rel = format!(".orbit/tasks/{task_id}/{V5_STATE_FILE}");
    let _task_lock = AdvisoryLock::acquire(&canonical, &task_state_rel, timeout_secs)?;
    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let mut state = ro.get_task(task_id)?;
    let events = ro.get_events(task_id, &EventQuery::default())?;
    state.hop_count = state.hop_count.saturating_add(1);
    state.updated_at = now_board_timestamp();
    state.rev_seq += 1;
    state.recompute_revision()?;
    persist_state_and_hot(&canonical, &state, &events)?;
    Ok(state)
}

#[allow(clippy::too_many_arguments)]
fn build_seat_event(
    state: &TaskStateV5,
    events: &[OrbitEvent],
    actor: &str,
    action: &str,
    role: &str,
    seat_key: &str,
    slot: Option<&str>,
    session_id: &str,
    transport: &str,
) -> OrbitEvent {
    let seq = events.len() as u64 + 1;
    let seed = format!(
        "{}:{seq}:{}",
        state.task_id,
        events.last().map(|e| e.id.as_str()).unwrap_or("root")
    );
    let ev_id = format!("ev_{seq:06}_{}", &sha256_hex(seed.as_bytes())[..6]);
    let mut payload = json!({
        "msg": format!("seat {seat_key} {action}: {session_id} ({transport})"),
        "action": action,
        "role": role,
        "seat_key": seat_key,
        "session_id": session_id,
        "transport": transport,
    });
    if let Some(s) = slot
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("slot".to_string(), json!(s));
    }
    OrbitEvent {
        id: ev_id,
        parent_id: state.head_event_id.clone(),
        ts: now_board_timestamp(),
        actor: actor.to_string(),
        op_id: None,
        kind: EventKind::SeatUpdated,
        payload,
        evidence: Vec::new(),
    }
}

fn append_and_persist_task(
    root: &Path,
    state: &TaskStateV5,
    events: &mut Vec<OrbitEvent>,
    ev: &OrbitEvent,
) -> Result<(), OrbitError> {
    let events_rel = format!(".orbit/tasks/{}/{V5_EVENTS_FILE}", state.task_id);
    let events_path = safe_relative_path(root, &events_rel, true)?;
    let mut line = serde_json::to_string(ev)
        .map_err(|e| OrbitError::invalid(format!("serialize event: {e}")))?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&events_path)?;
    file.write_all(line.as_bytes())?;
    file.sync_all()?;
    drop(file);

    events.push(ev.clone());
    persist_state_and_hot(root, state, events)
}

fn persist_state_and_hot(
    root: &Path,
    state: &TaskStateV5,
    events: &[OrbitEvent],
) -> Result<(), OrbitError> {
    let state_rel = format!(".orbit/tasks/{}/{V5_STATE_FILE}", state.task_id);
    let state_path = safe_relative_path(root, &state_rel, true)?;
    let state_bytes = serde_json::to_vec_pretty(state)
        .map_err(|e| OrbitError::invalid(format!("serialize state.json: {e}")))?;
    write_atomic(&state_path, &state_bytes)?;

    let hot_rel = format!(".orbit/tasks/{}/state.md", state.task_id);
    let hot_path = safe_relative_path(root, &hot_rel, true)?;
    let hot_md = render_hot_state_md_with_root(root, state, events, 20, 15);
    write_atomic(&hot_path, hot_md.as_bytes())?;
    Ok(())
}

fn is_placeholder_role_value(val: &str) -> bool {
    let trimmed = val.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("(unassigned)")
        || trimmed.eq_ignore_ascii_case("(optional)")
}

fn sync_role_field_on_bind(
    state: &mut TaskStateV5,
    role: &str,
    session_id: &str,
    previous_session: Option<&str>,
) {
    match role {
        "executor" => {
            if is_placeholder_role_value(&state.executors) {
                state.executors = session_id.to_string();
            } else {
                let mut parts: Vec<String> = state
                    .executors
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !is_placeholder_role_value(s))
                    .map(str::to_string)
                    .collect();
                if let Some(prev) = previous_session {
                    parts.retain(|p| p != prev);
                }
                if !parts.iter().any(|p| p == session_id) {
                    parts.push(session_id.to_string());
                }
                state.executors = parts.join(", ");
            }
        }
        "planner" => {
            if is_placeholder_role_value(&state.planner)
                || state.planner.trim() == "planner"
                || previous_session.is_some_and(|prev| state.planner.trim() == prev)
            {
                state.planner = session_id.to_string();
            }
        }
        "reviewer" => {
            if is_placeholder_role_value(&state.reviewer)
                || previous_session.is_some_and(|prev| state.reviewer.trim() == prev)
            {
                state.reviewer = session_id.to_string();
            }
        }
        "solo"
            if is_placeholder_role_value(&state.owner)
                || previous_session.is_some_and(|prev| state.owner.trim() == prev) =>
        {
            state.owner = session_id.to_string();
        }
        _ => {}
    }
}

fn sync_role_field_on_unbind(state: &mut TaskStateV5, role: &str, removed_session: &str) {
    match role {
        "executor" => {
            let parts: Vec<String> = state
                .executors
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != removed_session)
                .map(str::to_string)
                .collect();
            state.executors = parts.join(", ");
        }
        "planner" => {
            if state.planner.trim() == removed_session {
                state.planner.clear();
            }
        }
        "reviewer" => {
            if state.reviewer.trim() == removed_session {
                state.reviewer.clear();
            }
        }
        "solo" if state.owner.trim() == removed_session => {
            state.owner.clear();
        }
        _ => {}
    }
}

/// Atomically update `workspace` and/or `write_scope` on a v5 task under advisory lock,
/// appending a `StateChanged` event and projecting Hot `state.md`.
pub fn set_task_workspace(
    root: &Path,
    task_id: &str,
    actor: &str,
    workspace: Option<&str>,
    write_scope: Option<&str>,
    timeout_secs: f64,
) -> Result<TaskStateV5, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(task_id)?;
    check_actor(actor)?;
    if workspace.is_none() && write_scope.is_none() {
        return Err(OrbitError::invalid(
            "set_task_workspace requires workspace and/or write_scope",
        ));
    }

    let task_state_rel = format!(".orbit/tasks/{task_id}/{V5_STATE_FILE}");
    let _task_lock = AdvisoryLock::acquire(&canonical, &task_state_rel, timeout_secs)?;

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let mut state = ro.get_task(task_id)?;
    let mut events = ro.get_events(task_id, &EventQuery::default())?;

    let mut changes = Vec::new();
    if let Some(ws) = workspace {
        let trimmed = ws.trim();
        if trimmed.is_empty() {
            return Err(OrbitError::invalid("workspace must not be empty"));
        }
        state.workspace = trimmed.to_string();
        changes.push(format!("workspace={}", state.workspace));
    }
    if let Some(scope) = write_scope {
        state.write_scope = scope.trim().to_string();
        changes.push(format!("write_scope={}", state.write_scope));
    }

    let now = now_board_timestamp();
    let seq = events.len() as u64 + 1;
    let seed = format!(
        "{task_id}:{seq}:{}",
        events.last().map(|e| e.id.as_str()).unwrap_or("root")
    );
    let ev_id = format!("ev_{seq:06}_{}", &sha256_hex(seed.as_bytes())[..6]);
    let ev = OrbitEvent {
        id: ev_id.clone(),
        parent_id: state.head_event_id.clone(),
        ts: now.clone(),
        actor: actor.to_string(),
        op_id: None,
        kind: EventKind::StateChanged,
        payload: json!({
            "msg": format!("task workspace updated ({})", changes.join(", ")),
            "workspace": state.workspace,
            "write_scope": state.write_scope,
        }),
        evidence: Vec::new(),
    };

    state.head_event_id = Some(ev_id);
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;
    append_and_persist_task(&canonical, &state, &mut events, &ev)?;
    Ok(state)
}

fn parse_write_scope_tokens(raw: &str) -> Vec<String> {
    raw.split([',', ';', '\n'])
        .flat_map(|chunk| chunk.split_whitespace())
        .map(|tok| {
            tok.trim()
                .trim_matches('`')
                .trim_matches('"')
                .trim_matches('\'')
        })
        .map(|tok| tok.strip_prefix("./").unwrap_or(tok))
        .map(|tok| tok.trim_end_matches('/'))
        .filter(|tok| !tok.is_empty())
        .map(str::to_string)
        .collect()
}

fn scope_prefix_for_overlap(pattern: &str) -> (&str, bool) {
    if let Some(idx) = pattern.find(['*', '?', '[']) {
        let prefix = pattern[..idx].trim_end_matches('/');
        (prefix, true)
    } else {
        (pattern, false)
    }
}

fn path_prefix_contains(parent: &str, child: &str) -> bool {
    if parent.is_empty() {
        return true;
    }
    if parent == child {
        return true;
    }
    child
        .strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn single_scope_tokens_overlap(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (pa, ga) = scope_prefix_for_overlap(a);
    let (pb, gb) = scope_prefix_for_overlap(b);
    if (ga && pa.is_empty()) || (gb && pb.is_empty()) {
        return true;
    }
    if path_prefix_contains(pa, pb) || path_prefix_contains(pb, pa) {
        return true;
    }
    false
}

/// Detect overlapping file/directory/glob write scopes between two tasks.
/// Returns all overlapping `(token_a, token_b)` pairs (empty if disjoint or either scope is empty).
pub fn write_scopes_overlap(scope_a: &str, scope_b: &str) -> Vec<(String, String)> {
    let tokens_a = parse_write_scope_tokens(scope_a);
    let tokens_b = parse_write_scope_tokens(scope_b);
    if tokens_a.is_empty() || tokens_b.is_empty() {
        return Vec::new();
    }
    let mut overlaps = Vec::new();
    for ta in &tokens_a {
        for tb in &tokens_b {
            if single_scope_tokens_overlap(ta, tb) {
                overlaps.push((ta.clone(), tb.clone()));
            }
        }
    }
    overlaps
}

#[cfg(test)]
mod workspace_tests {
    use super::*;
    use crate::storage::CreateTaskRequest;

    #[test]
    fn shared_daemon_does_not_replace_live_pane_agent() {
        let codex_daemon = "/Users/dev/.codex/packages/app-server-daemon/releases/0.180.0-aarch64-apple-darwin/bin/codex app-server --listen unix:// --managed-daemon";
        assert!(preserve_pane_pid("codex", "app-server-daemon"));
        assert!(preserve_pane_pid("codex", codex_daemon));
        assert!(preserve_pane_pid(
            "/opt/homebrew/bin/codex",
            "codex app-server --listen unix://"
        ));
        assert!(!preserve_pane_pid("-zsh", codex_daemon));
        assert!(!preserve_pane_pid("powershell.exe", codex_daemon));
        assert!(!preserve_pane_pid("node", "pi"));
    }

    #[test]
    fn shared_daemon_cmdline_detection_covers_codex_app_server_variants() {
        assert!(is_shared_daemon_cmdline("app-server-daemon"));
        assert!(is_shared_daemon_cmdline("app-server-daem"));
        assert!(is_shared_daemon_cmdline(
            "/Users/dev/.codex/packages/app-server-daemon/releases/0.180.0/bin/codex app-server --listen unix:// --managed-daemon"
        ));
        assert!(is_shared_daemon_cmdline("codex --managed-daemon"));
        assert!(!is_shared_daemon_cmdline("codex"));
        assert!(!is_shared_daemon_cmdline(
            "/opt/homebrew/bin/codex --full-auto"
        ));
        assert!(!is_shared_daemon_cmdline("-zsh"));
        assert!(!is_shared_daemon_cmdline("node /usr/local/bin/pi"));
    }

    #[test]
    fn write_scopes_overlap_detects_nested_globs_and_allows_disjoint_crates() {
        assert!(write_scopes_overlap("", "crates/orbitd/**").is_empty());
        assert!(write_scopes_overlap("crates/orbitd/**", "crates/orbit-tui/**").is_empty());
        assert!(
            write_scopes_overlap(
                "crates/orbit-cli/src/power.rs",
                "crates/orbit-cli/src/format.rs"
            )
            .is_empty()
        );

        let hit1 = write_scopes_overlap("crates/orbitd/**", "crates/orbitd/src/lanes.rs");
        assert_eq!(
            hit1,
            vec![(
                "crates/orbitd/**".into(),
                "crates/orbitd/src/lanes.rs".into()
            )]
        );

        let hit2 = write_scopes_overlap("./crates/orbit-cli/src/", "crates/orbit-cli/src/main.rs");
        assert_eq!(
            hit2,
            vec![(
                "crates/orbit-cli/src".into(),
                "crates/orbit-cli/src/main.rs".into()
            )]
        );

        let hit3 = write_scopes_overlap("docs/**, crates/orbitd/src/lanes.rs", "crates/orbitd/**");
        assert_eq!(
            hit3,
            vec![(
                "crates/orbitd/src/lanes.rs".into(),
                "crates/orbitd/**".into()
            )]
        );

        let hit4 = write_scopes_overlap("*", "docs/guides/use-cases.md");
        assert_eq!(hit4, vec![("*".into(), "docs/guides/use-cases.md".into())]);
    }

    #[test]
    fn set_task_workspace_updates_json_and_projects_state_md() {
        let base = std::env::temp_dir().join(format!(
            "orbit-set-ws-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let root = std::fs::canonicalize(&base).unwrap();
        let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        rw.create_task(CreateTaskRequest::simple(
            "ws_task",
            "test ws",
            "planner/p1",
        ))
        .unwrap();

        let updated = set_task_workspace(
            &root,
            "ws_task",
            "planner/p1",
            Some("/tmp/linked-wt"),
            Some("crates/orbit-cli/**"),
            2.0,
        )
        .unwrap();
        assert_eq!(updated.workspace, "/tmp/linked-wt");
        assert_eq!(updated.write_scope, "crates/orbit-cli/**");

        let state_md = std::fs::read_to_string(root.join(".orbit/tasks/ws_task/state.md")).unwrap();
        assert!(
            state_md.contains("- Workspace: /tmp/linked-wt"),
            "{state_md}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
