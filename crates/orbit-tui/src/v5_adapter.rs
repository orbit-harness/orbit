//! Transparent v5/v4 storage adapter for `orbit-tui`.
//!
//! Guarantees (RFC 0002 §2.2 & Slice 2C):
//! - Passive reads ALWAYS open `JsonlDirStorage` in `OpenMode::ReadOnly` (never mutating disk
//!   or truncating torn JSONL tails).
//! - On v5 tasks/repos, mutations (`handoff`, `decide`, `release`, `answer_card`) execute
//!   natively in Rust via `JsonlDirStorage` with ZERO `coord.py` subprocess spawning.
//! - Unmigrated v4 repos continue to load via native Rust v4 reader and mutate via `CoordBridge`.

use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use orbit_core::OrbitError;
use orbit_core::model::GlobalStatus;
use orbit_core::root::STATE_DIR;
use orbit_core::storage::{
    AnswerCardRequest, DecisionV5Request, HandoffV5Request, JsonlDirStorage, OpenCardRequest,
    OpenMode, ReleaseClaimRequest, Storage,
};
use orbit_core::v4::reader::{is_valid_session, is_valid_task_id, sha256_hex};
use orbit_core::v4::{
    CoordBridge, DecideRequest, HandoffRequest, ReleaseRequest, read_global_status,
};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::is_root_trusted;
use orbit_core::v5::schema::{
    CardStatus, DecisionCardKind, ExecutionMode, InboxMessage, LivenessState, TaskStateV5,
    V5_CLAIMS_REL, V5_SESSIONS_REL, V5_STATE_FILE, WorkState,
};
use orbit_core::v5::sessions::{
    SessionRecord, UnbindRoleRequest, increment_task_hop_count, list_sessions,
    set_task_execution_policy, unbind_role,
};
use serde_json::Value;

use crate::app::MutationOutcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToggleModeAction {
    pub task_id: String,
    pub target_mode: ExecutionMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeRoleAction {
    pub task_id: String,
    pub role: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnbindSeatAction {
    pub task_id: String,
    pub role: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardAnswerAction {
    pub task_id: String,
    pub card_id: String,
    pub actor: String,
    pub status: CardStatus,
    pub value: Value,
    pub note: Option<String>,
}

pub fn is_v5_task(root: &Path, task_id: &str) -> bool {
    root.join(STATE_DIR)
        .join("tasks")
        .join(task_id)
        .join(V5_STATE_FILE)
        .is_file()
}

pub fn is_v5_repo(root: &Path) -> bool {
    if root.join(V5_CLAIMS_REL).is_file() {
        return true;
    }
    let tasks_dir = root.join(STATE_DIR).join("tasks");
    if let Ok(entries) = fs::read_dir(tasks_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && entry.file_name().to_str().is_some_and(is_valid_task_id)
                && path.join(V5_STATE_FILE).is_file()
            {
                return true;
            }
        }
    }
    false
}

/// Load `GlobalStatus` using v5 `JsonlDirStorage(ReadOnly)` when v5 is present,
/// falling back cleanly to the v4 Markdown reader on unmigrated repos.
pub fn load_status_auto(root: &Path) -> Result<GlobalStatus, OrbitError> {
    if is_v5_repo(root) {
        let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
        ro.global_status(true, false)
    } else {
        read_global_status(root, true, false)
    }
}

/// Load rich v5 task metadata (`cards`, `slices`, `seats`, `execution_mode`) strictly read-only.
pub fn load_v5_task_detail(root: &Path, task_id: &str) -> Option<TaskStateV5> {
    if !is_v5_task(root, task_id) {
        return None;
    }
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).ok()?;
    ro.get_task(task_id).ok()
}

/// Strictly read-only listing of bound `.orbit/sessions.json` seats for a task with live 3-valued liveness.
pub fn load_task_sessions(root: &Path, task_id: &str) -> Vec<SessionRecord> {
    if !is_v5_task(root, task_id) {
        return Vec::new();
    }
    list_sessions(root, Some(task_id)).unwrap_or_default()
}

/// Strictly read-only trust check against `~/.config/orbit/trust.json` (`ORBIT_TRUST_FILE` override).
pub fn load_repo_trusted(root: &Path) -> bool {
    is_root_trusted(root, None).unwrap_or(false)
}

/// GPFS/NFS-safe mtime/size signature covering both v4 Markdown and v5 JSON SSOT files.
pub fn compute_watch_signature(root: &Path) -> String {
    let v4_sig = orbit_core::v4::compute_signature(root);
    if !is_v5_repo(root) {
        return v4_sig;
    }
    let mut parts = vec![v4_sig];
    for rel in [V5_CLAIMS_REL, V5_SESSIONS_REL] {
        let p = root.join(rel);
        if let Ok(meta) = fs::metadata(&p) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            parts.push(format!("{rel}:{}:{}", meta.len(), mtime));
        }
    }
    let tasks_dir = root.join(STATE_DIR).join("tasks");
    if let Ok(entries) = fs::read_dir(tasks_dir) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| is_valid_task_id(n))
            .collect();
        names.sort();
        for tid in names {
            let sj = root
                .join(STATE_DIR)
                .join("tasks")
                .join(&tid)
                .join(V5_STATE_FILE);
            if let Ok(meta) = fs::metadata(&sj) {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                parts.push(format!("{tid}/state.json:{}:{}", meta.len(), mtime));
            }
        }
    }
    sha256_hex(parts.join("|").as_bytes())
}

fn normalize_v5_actor(by: &str) -> String {
    if is_valid_session(by) {
        by.to_string()
    } else {
        "solo/orbit-tui".to_string()
    }
}

pub fn execute_handoff(root: &Path, req: &HandoffRequest) -> MutationOutcome {
    if is_v5_task(root, &req.task) {
        let res = (|| -> Result<(), OrbitError> {
            let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
            let parsed_state = match req.state.as_deref() {
                Some(s) => Some(WorkState::parse_str(s)?),
                None => None,
            };
            let actor = normalize_v5_actor(&req.by);
            let (mut cur, _) = rw.apply_handoff(HandoffV5Request {
                task_id: req.task.clone(),
                actor: actor.clone(),
                msg: req.msg.clone(),
                expected_revision: req.expected.clone(),
                state: parsed_state,
                stage: req.stage.clone(),
                next: req.next.clone(),
                blocked_by: req.blocker.clone(),
                evidence: Vec::new(),
                op_id: req.op_id.clone(),
                inbox_target_role: None,
            })?;
            for dec in &req.decisions {
                let (next_state, _) = rw.apply_decision(DecisionV5Request {
                    task_id: req.task.clone(),
                    actor: actor.clone(),
                    msg: dec.clone(),
                    expected_revision: Some(cur.board_revision.clone()),
                    kind: Some("decision".to_string()),
                    evidence: Vec::new(),
                    op_id: None,
                })?;
                cur = next_state;
            }
            Ok(())
        })();
        return match res {
            Ok(()) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "handoff".into(),
                message: format!("Recorded v5 handoff on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "handoff".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.handoff(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "handoff".into(),
            message: format!("Recorded handoff on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "handoff".into(),
            message: e.message,
        },
    }
}

pub fn execute_decide(root: &Path, req: &DecideRequest) -> MutationOutcome {
    if is_v5_task(root, &req.task) {
        let res = (|| -> Result<(), OrbitError> {
            let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
            let actor = normalize_v5_actor(&req.by);
            let _ = rw.apply_decision(DecisionV5Request {
                task_id: req.task.clone(),
                actor,
                msg: req.msg.clone(),
                expected_revision: req.expected.clone(),
                kind: req.kind.clone(),
                evidence: Vec::new(),
                op_id: req.op_id.clone(),
            })?;
            Ok(())
        })();
        return match res {
            Ok(()) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "decide".into(),
                message: format!("Recorded v5 decision on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "decide".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.decide(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "decide".into(),
            message: format!("Recorded decision on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "decide".into(),
            message: e.message,
        },
    }
}

pub fn execute_release(root: &Path, req: &ReleaseRequest) -> MutationOutcome {
    if is_v5_repo(root) {
        let res = (|| -> Result<(), OrbitError> {
            let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
            let _ = rw.release_claim(ReleaseClaimRequest {
                claim_id: req.claim.clone(),
                session: req.session.clone(),
                force: false,
            })?;
            Ok(())
        })();
        return match res {
            Ok(()) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "release".into(),
                message: format!("Released v5 claim on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "release".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.release(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "release".into(),
            message: format!("Released claim on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "release".into(),
            message: e.message,
        },
    }
}

pub fn execute_answer_card(root: &Path, req: &CardAnswerAction) -> MutationOutcome {
    let res = (|| -> Result<(), OrbitError> {
        let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
        let actor = normalize_v5_actor(&req.actor);
        let _ = rw.answer_card(AnswerCardRequest {
            task_id: req.task_id.clone(),
            card_id: req.card_id.clone(),
            actor,
            status: req.status,
            value: req.value.clone(),
            note: req.note.clone(),
            op_id: None,
        })?;
        Ok(())
    })();
    match res {
        Ok(()) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "card".into(),
            message: format!("Updated decision card {} ({:?})", req.card_id, req.status),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "card".into(),
            message: e.message,
        },
    }
}

pub fn execute_toggle_mode(root: &Path, req: &ToggleModeAction) -> MutationOutcome {
    match set_task_execution_policy(
        root,
        &req.task_id,
        "solo/orbit-tui",
        req.target_mode,
        None,
        None,
        None,
        false,
        None,
        2.0,
    ) {
        Ok(state) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "mode".into(),
            message: format!(
                "Task {} execution mode -> {}",
                state.task_id,
                state.execution_mode.as_str()
            ),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "mode".into(),
            message: e.message,
        },
    }
}

pub fn execute_wake_role(root: &Path, req: &WakeRoleAction) -> MutationOutcome {
    let res = (|| -> Result<String, OrbitError> {
        let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
        let task = ro.get_task(&req.task_id)?;
        let sessions = list_sessions(root, Some(&req.task_id))?;
        let seat = sessions.into_iter().find(|s| s.role == req.role);
        let trusted = is_root_trusted(root, None).unwrap_or(false);

        let fail_reason = if !trusted {
            Some((
                "untrusted_project",
                "Project root is not trusted; run `orbit trust add` before waking roles"
                    .to_string(),
            ))
        } else if task.execution_mode != ExecutionMode::AlwaysOn {
            Some((
                "manual_mode",
                "Task is in manual mode; press M to enable always-on first".to_string(),
            ))
        } else if task.hop_count >= task.max_hops {
            Some((
                "max_hops_exceeded",
                format!(
                    "Task reached max_hops ({}/{}); reset hops before waking",
                    task.hop_count, task.max_hops
                ),
            ))
        } else {
            match seat.as_ref() {
                None => Some((
                    "role_unbound",
                    format!(
                        "Role '{}' is unbound on task '{}'; run `/bind-role` (Orbit never spawns agents)",
                        req.role, req.task_id
                    ),
                )),
                Some(s) if s.liveness == LivenessState::Exited => Some((
                    "seat_offline",
                    format!(
                        "Seat '{}' for role '{}' has exited; rebind via `/bind-role --replace`",
                        s.session_id, req.role
                    ),
                )),
                Some(s) if s.liveness == LivenessState::Unverifiable => Some((
                    "seat_unverifiable",
                    format!(
                        "Seat '{}' for role '{}' has unverifiable liveness",
                        s.session_id, req.role
                    ),
                )),
                Some(_) => None,
            }
        };

        let mut rw = JsonlDirStorage::open(root, OpenMode::ReadWrite)?.with_lock_timeout(2.0);
        if let Some((reason, detail)) = fail_reason {
            let (_st, card) = rw.open_card(OpenCardRequest {
                task_id: req.task_id.clone(),
                actor: "solo/orbit-tui".to_string(),
                slice_id: None,
                title: format!("Wake gate ({reason}) for role '{}'", req.role),
                prompt: detail.clone(),
                context_refs: vec![format!("wake:{reason}")],
                kind: DecisionCardKind::Confirm {
                    default: Some(false),
                    confirm_label: Some("Acknowledge".to_string()),
                    cancel_label: Some("Cancel".to_string()),
                },
                timeout_at: None,
                op_id: None,
            })?;
            return Ok(format!(
                "Wake blocked ({reason}) -> opened card {}: {detail}",
                card.id
            ));
        }

        let seat = seat.expect("live seat verified above");
        let ts = now_board_timestamp();
        let ticket_seed = format!(
            "{}:{}:{}:{}",
            req.task_id, req.role, task.board_revision, req.summary
        );
        let ticket_id = format!("wake_tui_{}", &sha256_hex(ticket_seed.as_bytes())[..12]);
        rw.append_inbox(
            &req.role,
            InboxMessage {
                id: ticket_id.clone(),
                ts,
                task_id: req.task_id.clone(),
                slice_id: None,
                from_actor: "solo/orbit-tui".to_string(),
                target_role: req.role.clone(),
                kind: "wake".to_string(),
                summary: req.summary.clone(),
                board_revision: task.board_revision,
                op_id: None,
            },
        )?;
        let updated = increment_task_hop_count(root, &req.task_id, 2.0)?;
        Ok(format!(
            "Enqueued wake {} for {} ({}) [hops={}/{}]",
            ticket_id, seat.session_id, req.role, updated.hop_count, updated.max_hops
        ))
    })();

    match res {
        Ok(msg) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "wake".into(),
            message: msg,
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "wake".into(),
            message: e.message,
        },
    }
}

pub fn execute_unbind_seat(root: &Path, req: &UnbindSeatAction) -> MutationOutcome {
    match unbind_role(
        root,
        UnbindRoleRequest {
            task_id: req.task_id.clone(),
            role: req.role.clone(),
            session_id: Some(req.session_id.clone()),
            force: true,
        },
        2.0,
    ) {
        Ok(removed) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "unbind".into(),
            message: format!(
                "Unbound role '{}' ({}) from task {}",
                removed.role, removed.session_id, removed.task_id
            ),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "unbind".into(),
            message: e.message,
        },
    }
}
