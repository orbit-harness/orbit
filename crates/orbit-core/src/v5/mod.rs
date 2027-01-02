//! Unified v5 data model, dependency DAG, Hot-Cold Markdown projector, and
//! lossless v4 -> v5 migration engine.
//!
//! Remains 100% synchronous and pure-Rust (zero `tokio`, zero C deps).

pub mod acp_catalog;
pub mod acp_events;
pub mod dag;
pub mod migrate;
pub mod pi_sessions;
pub mod policy;
pub mod projector;
pub mod roles;
pub mod roster_seen;
pub mod schema;
pub mod seat_status;
pub mod sessions;
pub mod wire;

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
    #[cfg(windows)]
    if let Ok(host) = std::env::var("COMPUTERNAME") {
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
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn gethostname(name: *mut std::ffi::c_char, len: usize) -> std::ffi::c_int;
        }
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is a valid writable byte buffer of length `buf.len()`.
        let rc = unsafe { gethostname(buf.as_mut_ptr().cast::<std::ffi::c_char>(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(raw) = std::str::from_utf8(&buf[..end]) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

/// 3-valued liveness evaluation (`live` | `unverifiable` | `exited`).
///
/// Never guesses across remote hosts or unsupported platforms.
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
                Some(local) if local.eq_ignore_ascii_case(remote) => {}
                _ => return LivenessState::Unverifiable,
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::path::Path;
        if Path::new("/proc").is_dir() {
            return if Path::new(&format!("/proc/{pid}")).exists() {
                LivenessState::Live
            } else {
                LivenessState::Exited
            };
        }
    }

    #[cfg(unix)]
    {
        // POSIX pid_t is signed 32-bit; no live Unix process can have pid > i32::MAX.
        let Ok(pid_i32) = i32::try_from(pid) else {
            return LivenessState::Exited;
        };
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: `kill(pid, 0)` performs an OS process-existence check without sending a signal.
        let rc = unsafe { kill(pid_i32, 0) };
        if rc == 0 {
            return LivenessState::Live;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return LivenessState::Live;
        }
        // ESRCH (3 on Linux, macOS, and BSDs) means no such process.
        if err.raw_os_error() == Some(3) {
            return LivenessState::Exited;
        }
        LivenessState::Unverifiable
    }

    #[cfg(windows)]
    {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        const ERROR_ACCESS_DENIED: u32 = 5;
        const ERROR_INVALID_PARAMETER: u32 = 87;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> *mut std::ffi::c_void;
            fn GetExitCodeProcess(h_process: *mut std::ffi::c_void, lp_exit_code: *mut u32) -> i32;
            fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
            fn GetLastError() -> u32;
        }

        // SAFETY: Win32 `OpenProcess` with read-only query flag inspects process existence without modifying it.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !handle.is_null() {
            let mut exit_code: u32 = 0;
            // SAFETY: `handle` is non-null from `OpenProcess` and `exit_code` is a valid out-pointer.
            let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
            // SAFETY: `handle` is closed exactly once before returning.
            unsafe { CloseHandle(handle) };
            if ok != 0 {
                return if exit_code == STILL_ACTIVE {
                    LivenessState::Live
                } else {
                    LivenessState::Exited
                };
            }
            return LivenessState::Unverifiable;
        }

        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code immediately after `OpenProcess`.
        return match unsafe { GetLastError() } {
            ERROR_ACCESS_DENIED => LivenessState::Live,
            ERROR_INVALID_PARAMETER => LivenessState::Exited,
            _ => LivenessState::Unverifiable,
        };
    }

    #[cfg(all(not(unix), not(windows)))]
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
