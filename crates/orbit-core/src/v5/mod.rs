//! Unified v5 data model, dependency DAG, Hot-Cold Markdown projector, and
//! lossless v4 -> v5 migration engine.
//!
//! Remains 100% synchronous and pure-Rust (zero `tokio`, zero `rusqlite`, zero C deps).

pub mod dag;
pub mod migrate;
pub mod policy;
pub mod projector;
pub mod schema;
pub mod sessions;
pub mod wire;

use std::path::Path;

use chrono::{Local, Utc};

use crate::v5::schema::{ClaimRecordV5, LivenessState};

/// Current local timestamp formatted for Orbit boards (`YYYY-MM-DD HH:MM`).
pub fn now_board_timestamp() -> String {
    Local::now().format("%Y-%m-%d %H:%M").to_string()
}

/// Current UTC timestamp in RFC3339 format (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Best-effort local hostname without external crates.
pub fn local_hostname() -> Option<String> {
    if let Ok(host) = std::env::var("HOSTNAME") {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(raw) = std::fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// 3-valued liveness evaluation (`live` | `unverifiable` | `exited`).
///
/// Never guesses across remote hosts or when `/proc` is unavailable.
pub fn evaluate_pid_liveness(pid: Option<u32>, host: Option<&str>) -> LivenessState {
    let Some(pid) = pid else {
        return LivenessState::Unverifiable;
    };
    if pid == 0 {
        return LivenessState::Exited;
    }
    if let Some(remote_host) = host {
        let remote = remote_host.trim();
        if !remote.is_empty() && remote != "localhost" && remote != "127.0.0.1" {
            match local_hostname() {
                Some(local) if local == remote => {}
                _ => return LivenessState::Unverifiable,
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        if Path::new("/proc").is_dir() {
            return if Path::new(&format!("/proc/{pid}")).exists() {
                LivenessState::Live
            } else {
                LivenessState::Exited
            };
        }
    }

    LivenessState::Unverifiable
}

/// Evaluate 3-valued liveness and stale hints for a v5 claim record.
pub fn evaluate_claim_liveness(claim: &ClaimRecordV5) -> (LivenessState, Vec<String>) {
    let mut hints = Vec::new();
    let pid_state = if let Some(pid) = claim.pid {
        let state = evaluate_pid_liveness(Some(pid), claim.host.as_deref());
        if state == LivenessState::Exited {
            hints.push(format!("pid={pid} not alive"));
        }
        state
    } else {
        claim.liveness
    };

    if let Some(ttl_secs) = claim.ttl_seconds
        && let Ok(since_dt) = chrono::NaiveDateTime::parse_from_str(&claim.since, "%Y-%m-%d %H:%M")
    {
        let now = Local::now().naive_local();
        let age = now.signed_duration_since(since_dt).num_seconds();
        if age > ttl_secs as i64 {
            hints.push(format!("ttl={ttl_secs}s expired"));
        }
    }

    (pid_state, hints)
}
