//! `.orbit/sessions.json` human-bound seat registry with anti-hijack `--replace`
//! protection and atomic sync into `TaskStateV5::seats` + `events.jsonl`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use crate::OrbitError;
use crate::common::{check_task, sha256_hex};
use crate::lock::AdvisoryLock;
use crate::root::{safe_relative_path, validate_canonical_root};
use crate::storage::{EventQuery, JsonlDirStorage, OpenMode, Storage};
use crate::v5::acp_catalog::is_local_host;
use crate::v5::projector::render_hot_state_md_with_root;
use crate::v5::schema::{
    AcpPermissionPolicy, EventKind, ExecutionMode, LivenessState, OrbitEvent, RoleSeat,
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
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default)]
    pub transport: TransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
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
    pub fn to_role_seat(&self) -> RoleSeat {
        RoleSeat {
            role: self.role.clone(),
            session_id: self.session_id.clone(),
            harness: self.harness.clone(),
            transport: Some(self.transport.as_str().to_string()),
            liveness: self.liveness,
            host: self.host.clone(),
            pid: self.pid,
            handle: self.handle.clone(),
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

#[derive(Debug, Clone)]
pub struct UnbindRoleRequest {
    pub task_id: String,
    pub role: String,
    pub session_id: Option<String>,
    pub force: bool,
}

fn check_bindable_role(role: &str) -> Result<String, OrbitError> {
    let lower = role.trim().to_ascii_lowercase();
    match lower.as_str() {
        "planner" | "executor" | "reviewer" | "solo" => Ok(lower),
        other => Err(OrbitError::invalid(format!(
            "invalid bindable role '{other}'; expected planner, executor, reviewer, or solo"
        ))),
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

/// Bind a human session to `(task_id, role)` in `.orbit/sessions.json` and `TaskStateV5::seats`.
///
/// Refuses silent seat hijacking with exit `3` (`code: "seat_already_bound"`) unless `replace == true`.
pub fn bind_role(
    root: &Path,
    req: BindRoleRequest,
    timeout_secs: f64,
) -> Result<SessionRecord, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(&req.task_id)?;
    let role = check_bindable_role(&req.role)?;
    check_actor(&req.session_id)?;

    let _sessions_lock = AdvisoryLock::acquire(&canonical, V5_SESSIONS_REL, timeout_secs)?;
    let task_state_rel = format!(".orbit/tasks/{}/{V5_STATE_FILE}", req.task_id);
    let _task_lock = AdvisoryLock::acquire(&canonical, &task_state_rel, timeout_secs)?;

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    let mut state = ro.get_task(&req.task_id)?;
    let mut events = ro.get_events(&req.task_id, &EventQuery::default())?;

    let mut sessions_file = read_sessions_file(&canonical)?;
    let existing_session = sessions_file
        .sessions
        .iter()
        .find(|s| s.task_id == req.task_id && s.role == role)
        .map(|s| s.session_id.clone());
    if let Some(ref existing) = existing_session
        && !req.replace
    {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("seat_already_bound"));
        details.insert("task_id".to_string(), json!(req.task_id));
        details.insert("role".to_string(), json!(role));
        details.insert("existing_session".to_string(), json!(existing));
        return Err(OrbitError::conflict(format!(
            "role '{role}' on task '{}' is already bound to '{existing}'; pass --replace to rebind explicitly",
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
        session_id: req.session_id.clone(),
        harness: req.harness,
        transport: req.transport,
        handle: req.handle,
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
        .retain(|s| !(s.task_id == req.task_id && s.role == role));
    sessions_file.sessions.push(record.clone());
    sessions_file
        .sessions
        .sort_by(|a, b| (&a.task_id, &a.role).cmp(&(&b.task_id, &b.role)));
    sessions_file.recompute_revision()?;

    let sessions_path = safe_relative_path(&canonical, V5_SESSIONS_REL, true)?;
    let sessions_bytes = serde_json::to_vec_pretty(&sessions_file)
        .map_err(|e| OrbitError::invalid(format!("serialize sessions.json: {e}")))?;
    write_atomic(&sessions_path, &sessions_bytes)?;

    // Sync into TaskStateV5::seats + role header fields + events.jsonl + projected Hot state.md.
    state.seats.insert(role.clone(), record.to_role_seat());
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
        &req.session_id,
        record.transport.as_str(),
    );
    state.head_event_id = Some(ev.id.clone());
    state.updated_at = now;
    state.rev_seq += 1;
    state.recompute_revision()?;

    append_and_persist_task(&canonical, &state, &mut events, &ev)?;
    Ok(record)
}

/// Unbind `(task_id, role)` from `.orbit/sessions.json` and `TaskStateV5::seats`.
pub fn unbind_role(
    root: &Path,
    req: UnbindRoleRequest,
    timeout_secs: f64,
) -> Result<SessionRecord, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    check_task(&req.task_id)?;
    let role = check_bindable_role(&req.role)?;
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
        .position(|s| s.task_id == req.task_id && s.role == role)
        .ok_or_else(|| {
            OrbitError::invalid(format!(
                "role '{role}' on task '{}' is not currently bound",
                req.task_id
            ))
        })?;
    if !req.force {
        match req.session_id.as_deref() {
            Some(caller) if caller == sessions_file.sessions[idx].session_id => {}
            Some(caller) => {
                return Err(OrbitError::conflict(format!(
                    "role '{role}' is bound to '{}', not '{caller}'; pass --force to unbind",
                    sessions_file.sessions[idx].session_id
                )));
            }
            None => {
                return Err(OrbitError::conflict(format!(
                    "role '{role}' is bound to '{}'; pass --session or --force to unbind",
                    sessions_file.sessions[idx].session_id
                )));
            }
        }
    }

    let removed = sessions_file.sessions.remove(idx);
    sessions_file.recompute_revision()?;
    let sessions_path = safe_relative_path(&canonical, V5_SESSIONS_REL, true)?;
    let sessions_bytes = serde_json::to_vec_pretty(&sessions_file)
        .map_err(|e| OrbitError::invalid(format!("serialize sessions.json: {e}")))?;
    write_atomic(&sessions_path, &sessions_bytes)?;

    let ro = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;
    if let Ok(mut state) = ro.get_task(&req.task_id) {
        let mut events = ro.get_events(&req.task_id, &EventQuery::default())?;
        state.seats.remove(&role);
        sync_role_field_on_unbind(&mut state, &role, &removed.session_id);
        let actor = req.session_id.unwrap_or_else(|| removed.session_id.clone());
        let ev = build_seat_event(
            &state,
            &events,
            &actor,
            "unbound",
            &role,
            &removed.session_id,
            removed.transport.as_str(),
        );
        state.head_event_id = Some(ev.id.clone());
        state.updated_at = now_board_timestamp();
        state.rev_seq += 1;
        state.recompute_revision()?;
        append_and_persist_task(&canonical, &state, &mut events, &ev)?;
    }

    Ok(removed)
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

fn build_seat_event(
    state: &TaskStateV5,
    events: &[OrbitEvent],
    actor: &str,
    action: &str,
    role: &str,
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
    OrbitEvent {
        id: ev_id,
        parent_id: state.head_event_id.clone(),
        ts: now_board_timestamp(),
        actor: actor.to_string(),
        op_id: None,
        kind: EventKind::SeatUpdated,
        payload: json!({
            "msg": format!("seat {role} {action}: {session_id} ({transport})"),
            "action": action,
            "role": role,
            "session_id": session_id,
            "transport": transport,
        }),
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
