//! Execution policy (`manual` vs. `always-on`), `max_hops` / `restart_limit`
//! loop breakers, and explicit `~/.config/orbit/trust.json` input-loading gate.
//!
//! Security note (RFC 0002 §3 Slice 4):
//! `trust.json` is strictly an input-loading / auto-execution gate preventing untrusted
//! clones from running local hooks or `always-on` wake automation automatically.
//! It is NOT an OS kernel sandbox for agent shell execution.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use crate::OrbitError;
use crate::root::validate_canonical_root;
use crate::v5::schema::{ExecutionMode, LivenessState, RoleSeat, TaskStateV5, WorkState};
use crate::v5::{evaluate_pid_liveness, now_rfc3339};

pub const TRUST_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustEntry {
    pub root: String,
    pub trusted_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustRegistry {
    pub schema_version: u32,
    pub trusted_roots: Vec<TrustEntry>,
}

impl Default for TrustRegistry {
    fn default() -> Self {
        Self {
            schema_version: TRUST_SCHEMA_VERSION,
            trusted_roots: Vec::new(),
        }
    }
}

/// Resolve `~/.config/orbit/trust.json` (respecting `ORBIT_TRUST_FILE` and `XDG_CONFIG_HOME`).
pub fn resolve_trust_file_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("ORBIT_TRUST_FILE") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("orbit").join("trust.json");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join(".config")
                .join("orbit")
                .join("trust.json");
        }
    }
    std::env::temp_dir().join("orbit-config").join("trust.json")
}

/// Strictly read-only load of the trust registry (returns empty registry if absent).
pub fn load_trust_registry(explicit_path: Option<&Path>) -> Result<TrustRegistry, OrbitError> {
    let path = match explicit_path {
        Some(p) => p.to_path_buf(),
        None => resolve_trust_file_path(),
    };
    if !path.exists() {
        return Ok(TrustRegistry::default());
    }
    let meta = fs::symlink_metadata(&path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(OrbitError::invalid(
            "trust.json must be a regular non-symlink file",
        ));
    }
    let bytes = fs::read(&path)?;
    serde_json::from_slice(&bytes)
        .map_err(|e| OrbitError::invalid(format!("corrupt trust.json: {e}")))
}

pub fn save_trust_registry(
    registry: &TrustRegistry,
    explicit_path: Option<&Path>,
) -> Result<PathBuf, OrbitError> {
    let path = match explicit_path {
        Some(p) => p.to_path_buf(),
        None => resolve_trust_file_path(),
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = path
        .parent()
        .ok_or_else(|| OrbitError::invalid("invalid trust.json path"))?;
    let tmp = parent.join(format!(".trust.json.tmp.{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(registry)
        .map_err(|e| OrbitError::invalid(format!("serialize trust.json: {e}")))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &path)?;
    Ok(path)
}

pub fn is_root_trusted(root: &Path, explicit_path: Option<&Path>) -> Result<bool, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let canon_str = canonical.to_string_lossy();
    let reg = load_trust_registry(explicit_path)?;
    Ok(reg.trusted_roots.iter().any(|e| e.root == canon_str))
}

pub fn trust_root(
    root: &Path,
    note: Option<String>,
    explicit_path: Option<&Path>,
) -> Result<TrustRegistry, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let canon_str = canonical.to_string_lossy().into_owned();
    let mut reg = load_trust_registry(explicit_path)?;
    if let Some(existing) = reg.trusted_roots.iter_mut().find(|e| e.root == canon_str) {
        existing.trusted_at = now_rfc3339();
        if note.is_some() {
            existing.note = note;
        }
    } else {
        reg.trusted_roots.push(TrustEntry {
            root: canon_str,
            trusted_at: now_rfc3339(),
            note,
        });
        reg.trusted_roots.sort_by(|a, b| a.root.cmp(&b.root));
    }
    save_trust_registry(&reg, explicit_path)?;
    Ok(reg)
}

pub fn untrust_root(
    root: &Path,
    explicit_path: Option<&Path>,
) -> Result<TrustRegistry, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let canon_str = canonical.to_string_lossy();
    let mut reg = load_trust_registry(explicit_path)?;
    reg.trusted_roots.retain(|e| e.root != canon_str);
    save_trust_registry(&reg, explicit_path)?;
    Ok(reg)
}

pub fn require_trusted_for_automation(
    root: &Path,
    explicit_path: Option<&Path>,
) -> Result<(), OrbitError> {
    if is_root_trusted(root, explicit_path)? {
        return Ok(());
    }
    let mut details = Map::new();
    details.insert("code".to_string(), json!("untrusted_project"));
    details.insert("root".to_string(), json!(root.to_string_lossy()));
    Err(OrbitError::invalid(
        "project root is not trusted for always-on wake or hooks; run `orbit trust add` first",
    )
    .with_details(details))
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum WakeDecision {
    SkipManual,
    Enqueue {
        target_role: String,
        seat: RoleSeat,
    },
    HumanGateCard {
        reason_code: &'static str,
        title: String,
        prompt: String,
        block_task: bool,
    },
}

/// Evaluate whether `orbit handoff --wake` may enqueue a wake for `target_role`.
///
/// Strict fail-closed invariants:
/// - NEVER authorizes spawning a new agent.
/// - Unbound, `exited`, or `unverifiable` seats route cleanly to a Human Attention Decision Card.
/// - Exceeding `max_hops` routes cleanly to `blocked` + Human Gate Decision Card.
pub fn evaluate_wake_policy(state: &TaskStateV5, target_role: &str, trusted: bool) -> WakeDecision {
    if state.execution_mode == ExecutionMode::Manual {
        return WakeDecision::SkipManual;
    }
    if !trusted {
        return WakeDecision::HumanGateCard {
            reason_code: "untrusted_project",
            title: "Project not trusted for always-on wake".to_string(),
            prompt: format!(
                "Run `orbit trust add` to authorize always-on wake for role '{target_role}'."
            ),
            block_task: false,
        };
    }
    if state.state == WorkState::Blocked || state.state.is_terminal() {
        return WakeDecision::HumanGateCard {
            reason_code: "human_gate_state",
            title: format!("Task in {} state — wake paused", state.state.as_str()),
            prompt: "Resolve the human gate or unblock the task before waking the next role."
                .to_string(),
            block_task: false,
        };
    }
    if state.hop_count >= state.max_hops {
        return WakeDecision::HumanGateCard {
            reason_code: "max_hops_exceeded",
            title: format!("Max hops reached ({}/{})", state.hop_count, state.max_hops),
            prompt: format!(
                "Automatic handoff loop paused before waking '{target_role}'. Review progress and approve continuing."
            ),
            block_task: true,
        };
    }

    let Some(seat) = state.seats.get(target_role) else {
        return WakeDecision::HumanGateCard {
            reason_code: "role_unbound",
            title: format!("Role '{target_role}' is unbound"),
            prompt: format!(
                "Bind a human session with `/bind-task {} {target_role}` or `orbit bind` (Orbit never auto-spawns agents).",
                state.task_id
            ),
            block_task: false,
        };
    };

    let live_state = if seat.pid.is_some() {
        evaluate_pid_liveness(seat.pid, seat.host.as_deref())
    } else {
        seat.liveness
    };

    match live_state {
        LivenessState::Live => {
            if state.confirm_wake {
                WakeDecision::HumanGateCard {
                    reason_code: "confirm_wake",
                    title: format!("Confirm wake for {target_role} ({})", seat.session_id),
                    prompt: format!(
                        "Task '{}' has confirm_wake enabled. Approve waking '{}'?",
                        state.task_id, seat.session_id
                    ),
                    block_task: false,
                }
            } else {
                let mut refreshed = seat.clone();
                refreshed.liveness = LivenessState::Live;
                WakeDecision::Enqueue {
                    target_role: target_role.to_string(),
                    seat: refreshed,
                }
            }
        }
        LivenessState::Exited => WakeDecision::HumanGateCard {
            reason_code: "seat_offline",
            title: format!("Bound seat '{target_role}' is offline"),
            prompt: format!(
                "Session '{}' exited; restart or rebind with `orbit bind --replace` (Orbit never auto-spawns agents).",
                seat.session_id
            ),
            block_task: false,
        },
        LivenessState::Unverifiable => WakeDecision::HumanGateCard {
            reason_code: "seat_unverifiable",
            title: format!("Bound seat '{target_role}' liveness is unverifiable"),
            prompt: format!(
                "Session '{}' liveness cannot be verified locally; confirm seat health or rebind with `orbit bind --replace`.",
                seat.session_id
            ),
            block_task: false,
        },
    }
}
