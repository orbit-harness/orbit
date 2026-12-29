//! Unified wake-effect journal (`.orbit/daemon/effects.jsonl`).
//!
//! Owns the durable write-ahead log format, parsing, torn-tail repair, retirement and
//! `infer_defer_reason` used by `orbitd`, `orbit-tui`, and `orbit-actions` (RFC 0006 PR 2).
//! `pid.json` (`V5_PID_REL` / `DaemonPidInfo`) intentionally stays in `orbitd::effect_log`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::OrbitError;
use crate::common::sha256_hex;
use crate::lock::AdvisoryLock;
use crate::root::safe_relative_path;
use crate::v5::now_board_timestamp;

pub const V5_DAEMON_DIR: &str = ".orbit/daemon";
pub const V5_EFFECTS_REL: &str = ".orbit/daemon/effects.jsonl";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EffectStatus {
    Queued,
    InFlight,
    Delivered,
    Deferred,
    Superseded,
    Failed,
    Unverifiable,
}

impl EffectStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::InFlight => "in_flight",
            Self::Delivered => "delivered",
            Self::Deferred => "deferred",
            Self::Superseded => "superseded",
            Self::Failed => "failed",
            Self::Unverifiable => "unverifiable",
        }
    }

    /// Returns `true` when this ticket should NOT be automatically re-dispatched.
    ///
    /// Note: `Deferred` (e.g., `draft_wait` while human is typing) is intentionally
    /// non-terminal so a subsequent tick can re-check once the draft clears!
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Delivered | Self::Superseded | Self::Failed | Self::Unverifiable
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EffectRecord {
    pub effect_id: String,
    pub ticket_id: String,
    pub task_id: String,
    pub target_role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub transport: String,
    pub status: EffectStatus,
    pub attempt: u32,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
    pub ts: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defer_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_since_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_retry_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consecutive_defers: Option<u32>,
}

impl EffectRecord {
    pub fn make_id(ticket_id: &str, status: EffectStatus, attempt: u32, salt: &str) -> String {
        let seed = format!("{ticket_id}:{}:{attempt}:{salt}", status.as_str());
        format!("eff_{}", &sha256_hex(seed.as_bytes())[..12])
    }

    pub fn now_epoch_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// A pending wake ticket eligible for retirement as `superseded`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetireWakeTicket {
    pub ticket_id: String,
    pub task_id: String,
    pub target_role: String,
}

/// Derive a compact, user-facing defer reason tag (`copy_mode`, `scroll`, `modal`,
/// `draft`, `busy`, `streaming`, or `deferred`) from readiness payload & detail text.
pub fn infer_defer_reason(detail: &str, payload: Option<&Value>) -> String {
    if let Some(p) = payload {
        if p.get("tmux_copy_mode").and_then(Value::as_bool) == Some(true) {
            return "copy_mode".to_string();
        }
        if p.get("herdr_scrolled_back").and_then(Value::as_bool) == Some(true) {
            return "scroll".to_string();
        }
        if p.get("modal_prompt").and_then(Value::as_bool) == Some(true) {
            return "modal".to_string();
        }
        if p.get("draft_non_empty").and_then(Value::as_bool) == Some(true) {
            return "draft".to_string();
        }
        if p.get("rex_program_status_busy").and_then(Value::as_bool) == Some(true)
            || p.get("herdr_agent_status_busy").and_then(Value::as_bool) == Some(true)
            || p.get("busy").and_then(Value::as_bool) == Some(true)
        {
            return "busy".to_string();
        }
        if p.get("pane_streaming").and_then(Value::as_bool) == Some(true) {
            return "streaming".to_string();
        }
    }
    let lower = detail.to_ascii_lowercase();
    if lower.contains("copy_mode") {
        "copy_mode".to_string()
    } else if lower.contains("scrolled_back") {
        "scroll".to_string()
    } else if lower.contains("modal_prompt=true") {
        "modal".to_string()
    } else if lower.contains("draft_non_empty=true") {
        "draft".to_string()
    } else if lower.contains("busy=true")
        || lower.contains("program_status_busy")
        || lower.contains("agent_status_busy")
    {
        "busy".to_string()
    } else if lower.contains("pane_streaming=true") {
        "streaming".to_string()
    } else {
        "deferred".to_string()
    }
}

pub struct EffectJournal;

impl EffectJournal {
    /// Strictly read-only scan of `.orbit/daemon/effects.jsonl`.
    /// Silently ignores a truncated trailing line so read-only viewers never fail.
    pub fn read_all(root: &Path) -> Result<Vec<EffectRecord>, OrbitError> {
        let path = safe_relative_path(root, V5_EFFECTS_REL, false)?;
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path)?;
        let lines: Vec<&str> = raw.lines().collect();
        let mut out = Vec::with_capacity(lines.len());
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<EffectRecord>(trimmed) {
                Ok(rec) => out.push(rec),
                Err(_) if idx + 1 == lines.len() => {
                    // Tolerate torn tail on crash.
                    break;
                }
                Err(e) => {
                    return Err(OrbitError::invalid(format!(
                        "corrupt effect journal line {}: {e}",
                        idx + 1
                    )));
                }
            }
        }
        Ok(out)
    }

    /// Best-effort strictly read-only scan for passive viewers (`orbit-tui`).
    ///
    /// Skips any malformed/unparseable line (mid-file corruption or truncated tail) without
    /// failing or truncating on disk.
    pub fn read_best_effort(root: &Path) -> Vec<EffectRecord> {
        let Ok(path) = safe_relative_path(root, V5_EFFECTS_REL, false) else {
            return Vec::new();
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return Vec::new();
        };
        raw.lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    return None;
                }
                serde_json::from_str::<EffectRecord>(trimmed).ok()
            })
            .collect()
    }

    /// Scan raw `effects.jsonl` bytes into valid records + byte offset of last complete valid line.
    fn scan_bytes_with_offset(bytes: &[u8]) -> (Vec<EffectRecord>, usize, bool) {
        let mut records = Vec::new();
        let mut offset = 0usize;
        let mut valid_end = 0usize;
        let mut had_torn = false;
        while offset < bytes.len() {
            let line_end = bytes[offset..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|p| offset + p + 1)
                .unwrap_or(bytes.len());
            let slice = &bytes[offset..line_end];
            let trimmed = std::str::from_utf8(slice).map(str::trim).unwrap_or("");
            if trimmed.is_empty() {
                valid_end = line_end;
                offset = line_end;
                continue;
            }
            if let Ok(rec) = serde_json::from_str::<EffectRecord>(trimmed) {
                records.push(rec);
                valid_end = line_end;
                offset = line_end;
            } else {
                had_torn = true;
                break;
            }
        }
        (records, valid_end, had_torn)
    }

    fn append_under_lock(path: &Path, record: &EffectRecord) -> Result<(), OrbitError> {
        if path.exists() {
            let bytes = fs::read(path)?;
            let (_recs, valid_end, had_torn) = Self::scan_bytes_with_offset(&bytes);
            if had_torn {
                let f = OpenOptions::new().write(true).open(path)?;
                f.set_len(valid_end as u64)?;
                f.sync_all()?;
            }
        }
        let mut line = serde_json::to_string(record)
            .map_err(|e| OrbitError::invalid(format!("serialize effect record: {e}")))?;
        line.push('\n');
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }

    /// Append a durable effect transition under advisory lock + torn-tail repair + `sync_all`.
    pub fn append(root: &Path, record: &EffectRecord, timeout_secs: f64) -> Result<(), OrbitError> {
        let _lock = AdvisoryLock::acquire(root, V5_EFFECTS_REL, timeout_secs)?;
        let path = safe_relative_path(root, V5_EFFECTS_REL, true)?;
        Self::append_under_lock(&path, record)
    }

    /// Atomically check under `AdvisoryLock` that `record.ticket_id` has NOT already transitioned
    /// to a terminal status (`delivered` / `superseded` / `failed` / `unverifiable`) or `in_flight`,
    /// then append the `InFlight` WAL record. Returns `Ok(None)` when successfully claimed, or
    /// `Ok(Some(existing))` if another writer (e.g., `handoff` retiring as `superseded`) won the race!
    pub fn try_transition_to_in_flight(
        root: &Path,
        record: &EffectRecord,
        timeout_secs: f64,
    ) -> Result<Option<EffectRecord>, OrbitError> {
        let _lock = AdvisoryLock::acquire(root, V5_EFFECTS_REL, timeout_secs)?;
        let path = safe_relative_path(root, V5_EFFECTS_REL, true)?;
        if path.exists() {
            let bytes = fs::read(&path)?;
            let (recs, _valid_end, _had_torn) = Self::scan_bytes_with_offset(&bytes);
            let latest = Self::latest_by_ticket(&recs);
            if let Some(existing) = latest.get(&record.ticket_id)
                && (existing.status.is_terminal() || existing.status == EffectStatus::InFlight)
            {
                return Ok(Some(existing.clone()));
            }
        }
        Self::append_under_lock(&path, record)?;
        Ok(None)
    }

    /// Retire pending wake tickets as `superseded` under a single `AdvisoryLock` on the journal.
    ///
    /// Repairs a torn tail, skips tickets whose latest status is `in_flight` or terminal, and
    /// appends typed `EffectRecord`s (`transport: "handoff_guard"`, `status: Superseded`,
    /// `attempt: 0`, `detail: "superseded by {actor} handoff {superseding_event_id}"`) with
    /// `sync_all()`. Returns the number of records appended.
    pub fn retire_pending_wakes(
        root: &Path,
        tickets: &[RetireWakeTicket],
        actor: &str,
        superseding_event_id: &str,
        timeout_secs: f64,
    ) -> Result<usize, OrbitError> {
        if tickets.is_empty() {
            return Ok(0);
        }
        let _lock = AdvisoryLock::acquire(root, V5_EFFECTS_REL, timeout_secs)?;
        let path = safe_relative_path(root, V5_EFFECTS_REL, true)?;
        let mut latest: BTreeMap<String, EffectRecord> = BTreeMap::new();
        let mut valid_end = 0usize;
        let mut had_torn = false;
        if path.exists() {
            let bytes = fs::read(&path)?;
            let (recs, end, torn) = Self::scan_bytes_with_offset(&bytes);
            valid_end = end;
            had_torn = torn;
            for rec in recs {
                latest.insert(rec.ticket_id.clone(), rec);
            }
        }

        let ts = now_board_timestamp();
        let salt = format!("{superseding_event_id}:{ts}");
        let mut appended: Vec<EffectRecord> = Vec::new();
        for ticket in tickets {
            if let Some(existing) = latest.get(&ticket.ticket_id)
                && (existing.status == EffectStatus::InFlight || existing.status.is_terminal())
            {
                continue;
            }
            let rec = EffectRecord {
                effect_id: EffectRecord::make_id(
                    &ticket.ticket_id,
                    EffectStatus::Superseded,
                    0,
                    &salt,
                ),
                ticket_id: ticket.ticket_id.clone(),
                task_id: ticket.task_id.clone(),
                target_role: ticket.target_role.clone(),
                session_id: None,
                transport: "handoff_guard".to_string(),
                status: EffectStatus::Superseded,
                attempt: 0,
                detail: format!("superseded by {actor} handoff {superseding_event_id}"),
                card_id: None,
                ts: ts.clone(),
                defer_reason: None,
                deferred_since_ms: None,
                next_retry_at_ms: None,
                consecutive_defers: None,
            };
            latest.insert(ticket.ticket_id.clone(), rec.clone());
            appended.push(rec);
        }

        if appended.is_empty() {
            return Ok(0);
        }
        if had_torn {
            let f = OpenOptions::new().write(true).open(&path)?;
            f.set_len(valid_end as u64)?;
            f.sync_all()?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        for rec in &appended {
            let mut line = serde_json::to_string(rec).map_err(|e| {
                OrbitError::invalid(format!("serialize superseded effect record: {e}"))
            })?;
            line.push('\n');
            file.write_all(line.as_bytes())?;
        }
        file.sync_all()?;
        Ok(appended.len())
    }

    pub fn latest_by_ticket(records: &[EffectRecord]) -> BTreeMap<String, EffectRecord> {
        let mut map = BTreeMap::new();
        for rec in records {
            map.insert(rec.ticket_id.clone(), rec.clone());
        }
        map
    }

    pub fn is_ticket_terminal(latest: &BTreeMap<String, EffectRecord>, ticket_id: &str) -> bool {
        latest
            .get(ticket_id)
            .is_some_and(|r| r.status.is_terminal())
    }

    pub fn in_flight_records(records: &[EffectRecord]) -> Vec<EffectRecord> {
        Self::latest_by_ticket(records)
            .into_values()
            .filter(|r| r.status == EffectStatus::InFlight)
            .collect()
    }

    pub fn attempt_count_for_ticket(records: &[EffectRecord], ticket_id: &str) -> u32 {
        records
            .iter()
            .filter(|r| r.ticket_id == ticket_id && r.status == EffectStatus::InFlight)
            .count() as u32
    }

    pub fn cold_resume_attempts(records: &[EffectRecord], task_id: &str, role: &str) -> u32 {
        records
            .iter()
            .filter(|r| {
                r.task_id == task_id
                    && r.target_role == role
                    && r.transport == "cold_resume"
                    && matches!(r.status, EffectStatus::Delivered | EffectStatus::Failed)
            })
            .count() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "orbit-core-effects-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(dir.join(".orbit/daemon")).unwrap();
        fs::canonicalize(&dir).unwrap()
    }

    fn record(ticket_id: &str, status: EffectStatus) -> EffectRecord {
        EffectRecord {
            effect_id: EffectRecord::make_id(ticket_id, status, 0, "test"),
            ticket_id: ticket_id.to_string(),
            task_id: "demo_task".to_string(),
            target_role: "executor".to_string(),
            session_id: None,
            transport: "handoff_guard".to_string(),
            status,
            attempt: 0,
            detail: "seed".to_string(),
            card_id: None,
            ts: "2026-12-29 10:00".to_string(),
            defer_reason: None,
            deferred_since_ms: None,
            next_retry_at_ms: None,
            consecutive_defers: None,
        }
    }

    fn write_raw(root: &Path, raw: &str) {
        fs::write(root.join(V5_EFFECTS_REL), raw).unwrap();
    }

    #[test]
    fn read_all_errors_on_corrupt_midfile_and_tolerates_truncated_tail() {
        let root = temp_root("read-all");
        let line1 = serde_json::to_string(&record("t1", EffectStatus::Queued)).unwrap();
        let line2 = serde_json::to_string(&record("t2", EffectStatus::Queued)).unwrap();
        write_raw(&root, &format!("{line1}\nNOT JSON\n{line2}\n"));
        assert!(EffectJournal::read_all(&root).is_err());

        write_raw(&root, &format!("{line1}\n{line2}\n{{\"ticket_id\":\"torn"));
        let ok = EffectJournal::read_all(&root).unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(ok[1].ticket_id, "t2");
    }

    #[test]
    fn read_best_effort_skips_corrupt_midfile_and_truncated_tail() {
        let root = temp_root("best-effort");
        let line1 = serde_json::to_string(&record("t1", EffectStatus::Queued)).unwrap();
        let line2 = serde_json::to_string(&record("t2", EffectStatus::Deferred)).unwrap();
        write_raw(
            &root,
            &format!("{line1}\nNOT JSON\n{line2}\n{{\"ticket_id\":\"torn"),
        );
        let recs = EffectJournal::read_best_effort(&root);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].ticket_id, "t1");
        assert_eq!(recs[1].status, EffectStatus::Deferred);
        // Strictly read-only: raw bytes untouched (no torn-tail repair).
        assert!(
            fs::read_to_string(root.join(V5_EFFECTS_REL))
                .unwrap()
                .contains("NOT JSON")
        );
    }

    #[test]
    fn read_best_effort_missing_file_is_empty() {
        let root = temp_root("missing");
        assert!(EffectJournal::read_best_effort(&root).is_empty());
    }

    #[test]
    fn retire_pending_wakes_repairs_tail_skips_protected_and_matches_legacy_json() {
        let root = temp_root("retire");
        let in_flight = record("wake_inflight", EffectStatus::InFlight);
        let terminal = record("wake_done", EffectStatus::Delivered);
        let pending = record("wake_pending", EffectStatus::Deferred);
        let line1 = serde_json::to_string(&in_flight).unwrap();
        let line2 = serde_json::to_string(&terminal).unwrap();
        let line3 = serde_json::to_string(&pending).unwrap();
        write_raw(
            &root,
            &format!("{line1}\n{line2}\n{line3}\n{{\"torn_tail\":"),
        );

        let tickets = vec![
            RetireWakeTicket {
                ticket_id: "wake_inflight".to_string(),
                task_id: "demo_task".to_string(),
                target_role: "executor".to_string(),
            },
            RetireWakeTicket {
                ticket_id: "wake_done".to_string(),
                task_id: "demo_task".to_string(),
                target_role: "executor".to_string(),
            },
            RetireWakeTicket {
                ticket_id: "wake_pending".to_string(),
                task_id: "demo_task".to_string(),
                target_role: "executor".to_string(),
            },
        ];
        let appended = EffectJournal::retire_pending_wakes(
            &root,
            &tickets,
            "planner/p1",
            "ev_000001_abc",
            2.0,
        )
        .unwrap();
        assert_eq!(appended, 1);

        let raw = fs::read_to_string(root.join(V5_EFFECTS_REL)).unwrap();
        assert!(!raw.contains("torn_tail"));
        let recs = EffectJournal::read_all(&root).unwrap();
        assert_eq!(recs.len(), 4);
        let retired = recs.last().unwrap();
        assert_eq!(retired.ticket_id, "wake_pending");
        assert_eq!(retired.transport, "handoff_guard");
        assert_eq!(retired.status, EffectStatus::Superseded);
        assert_eq!(retired.attempt, 0);
        assert_eq!(
            retired.detail,
            "superseded by planner/p1 handoff ev_000001_abc"
        );
        assert_eq!(retired.task_id, "demo_task");
        assert_eq!(retired.target_role, "executor");

        // Exact JSON field set/order matches the legacy hand-rolled serialization.
        let last_line = raw.lines().last().unwrap();
        let value: Value = serde_json::from_str(last_line).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "attempt",
                "detail",
                "effect_id",
                "status",
                "target_role",
                "task_id",
                "ticket_id",
                "transport",
                "ts",
            ]
        );
        let expected_id = {
            let seed = format!("wake_pending:superseded:0:ev_000001_abc:{}", retired.ts);
            format!("eff_{}", &sha256_hex(seed.as_bytes())[..12])
        };
        assert_eq!(retired.effect_id, expected_id);
        assert_eq!(retired.effect_id, value["effect_id"].as_str().unwrap());

        // Terminal and in-flight tickets were untouched.
        let latest = EffectJournal::latest_by_ticket(&recs);
        assert_eq!(latest["wake_inflight"].status, EffectStatus::InFlight);
        assert_eq!(latest["wake_done"].status, EffectStatus::Delivered);
    }

    #[test]
    fn retire_pending_wakes_empty_tickets_is_noop() {
        let root = temp_root("retire-empty");
        assert_eq!(
            EffectJournal::retire_pending_wakes(&root, &[], "planner/p1", "ev_x", 2.0).unwrap(),
            0
        );
        assert!(!root.join(V5_EFFECTS_REL).exists());
    }
}
