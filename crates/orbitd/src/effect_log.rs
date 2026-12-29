//! Daemon PID file (`.orbit/daemon/pid.json`) and backward-compatible re-export of the unified
//! wake-effect journal (`.orbit/daemon/effects.jsonl`) now owned by `orbit_core::effects`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use orbit_core::OrbitError;
use orbit_core::root::safe_relative_path;
use serde::{Deserialize, Serialize};

pub use orbit_core::effects::{
    EffectRecord, EffectStatus, RetireWakeTicket, V5_DAEMON_DIR, V5_EFFECTS_REL, infer_defer_reason,
};

pub const V5_PID_REL: &str = ".orbit/daemon/pid.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DaemonPidInfo {
    pub pid: u32,
    pub host: String,
    pub started_at: String,
    pub poll_ms: u64,
    pub version: String,
}

/// Thin source-compatible facade over `orbit_core::effects::EffectJournal` (journal methods)
/// plus the daemon-local `pid.json` helpers.
pub struct EffectJournal;

impl EffectJournal {
    pub fn read_all(root: &Path) -> Result<Vec<EffectRecord>, OrbitError> {
        orbit_core::effects::EffectJournal::read_all(root)
    }

    pub fn read_best_effort(root: &Path) -> Vec<EffectRecord> {
        orbit_core::effects::EffectJournal::read_best_effort(root)
    }

    pub fn append(root: &Path, record: &EffectRecord, timeout_secs: f64) -> Result<(), OrbitError> {
        orbit_core::effects::EffectJournal::append(root, record, timeout_secs)
    }

    pub fn try_transition_to_in_flight(
        root: &Path,
        record: &EffectRecord,
        timeout_secs: f64,
    ) -> Result<Option<EffectRecord>, OrbitError> {
        orbit_core::effects::EffectJournal::try_transition_to_in_flight(root, record, timeout_secs)
    }

    pub fn retire_pending_wakes(
        root: &Path,
        tickets: &[RetireWakeTicket],
        actor: &str,
        superseding_event_id: &str,
        timeout_secs: f64,
    ) -> Result<usize, OrbitError> {
        orbit_core::effects::EffectJournal::retire_pending_wakes(
            root,
            tickets,
            actor,
            superseding_event_id,
            timeout_secs,
        )
    }

    pub fn latest_by_ticket(
        records: &[EffectRecord],
    ) -> std::collections::BTreeMap<String, EffectRecord> {
        orbit_core::effects::EffectJournal::latest_by_ticket(records)
    }

    pub fn is_ticket_terminal(
        latest: &std::collections::BTreeMap<String, EffectRecord>,
        ticket_id: &str,
    ) -> bool {
        orbit_core::effects::EffectJournal::is_ticket_terminal(latest, ticket_id)
    }

    pub fn in_flight_records(records: &[EffectRecord]) -> Vec<EffectRecord> {
        orbit_core::effects::EffectJournal::in_flight_records(records)
    }

    pub fn attempt_count_for_ticket(records: &[EffectRecord], ticket_id: &str) -> u32 {
        orbit_core::effects::EffectJournal::attempt_count_for_ticket(records, ticket_id)
    }

    pub fn cold_resume_attempts(records: &[EffectRecord], task_id: &str, role: &str) -> u32 {
        orbit_core::effects::EffectJournal::cold_resume_attempts(records, task_id, role)
    }

    pub fn read_pid_file(root: &Path) -> Result<Option<DaemonPidInfo>, OrbitError> {
        let path = safe_relative_path(root, V5_PID_REL, false)?;
        if !path.exists() {
            return Ok(None);
        }
        let raw = fs::read(&path)?;
        let info = serde_json::from_slice::<DaemonPidInfo>(&raw)
            .map_err(|e| OrbitError::invalid(format!("corrupt daemon pid.json: {e}")))?;
        Ok(Some(info))
    }

    pub fn write_pid_file(root: &Path, info: &DaemonPidInfo) -> Result<(), OrbitError> {
        let path = safe_relative_path(root, V5_PID_REL, true)?;
        let bytes = serde_json::to_vec_pretty(info)
            .map_err(|e| OrbitError::invalid(format!("serialize pid.json: {e}")))?;
        let parent = path
            .parent()
            .ok_or_else(|| OrbitError::invalid("missing parent dir for pid.json"))?;
        let tmp = parent.join(format!(".pid.json.tmp.{}", std::process::id()));
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn remove_pid_file(root: &Path) -> Result<(), OrbitError> {
        let path = safe_relative_path(root, V5_PID_REL, false)?;
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }
}
