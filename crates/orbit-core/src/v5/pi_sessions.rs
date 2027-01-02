//! Pure filesystem and timestamp helpers for local Pi harness session transcripts,
//! shared between `orbit-core` and `orbit-tui`.
//!
//! 100% synchronous with zero external process-inspection calls.

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::Value;

/// Lightweight metadata extracted from a Pi session `.jsonl` file (first line + `stat`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiSessionMeta {
    pub path: PathBuf,
    pub session_id: String,
    pub created_at_epoch_ms: Option<i64>,
    pub cwd: Option<String>,
    pub mtime: SystemTime,
    pub mtime_epoch_ms: i64,
}

/// Resolve the effective home directory for harness session transcripts (`ORBIT_HOME`, then
/// `HOME`, then `USERPROFILE` on Windows).
pub fn resolve_harness_home() -> Option<PathBuf> {
    std::env::var_os("ORBIT_HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Compute Pi's per-cwd session directory slug (`--<trimmed-cwd-with-hyphens>--`),
/// normalizing trailing slashes and both Unix/Windows path separators.
pub fn pi_cwd_slug(cwd: &str) -> String {
    let trimmed = cwd.trim().trim_matches(['/', '\\']);
    let slug = trimmed.replace(['/', '\\', ':'], "-");
    format!("--{slug}--")
}

/// Path to Pi's session directory for `cwd` under `home`.
pub fn pi_sessions_dir_for_cwd(home: &Path, cwd: &str) -> PathBuf {
    home.join(".pi")
        .join("agent")
        .join("sessions")
        .join(pi_cwd_slug(cwd))
}

/// Normalize a directory path for equality checks across trailing slashes, Unix/Windows
/// separators, and local symlinks (e.g. macOS `/tmp` vs `/private/tmp`) so slug-colliding
/// directories like `/tmp/alpha` and `/tmp-alpha` never cross-match.
pub fn pi_cwd_matches(transcript_cwd: &str, seat_cwd: &str) -> bool {
    let normalize = |raw: &str| -> String {
        let trimmed = raw.trim();
        let resolved = fs::canonicalize(trimmed)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| trimmed.to_string());
        let unified = resolved.replace('\\', "/");
        let stripped = unified.trim_end_matches('/');
        if stripped.is_empty() && unified.starts_with('/') {
            "/".to_string()
        } else {
            stripped.to_string()
        }
    };
    normalize(transcript_cwd) == normalize(seat_cwd)
}

/// Locate a Pi session `.jsonl` file by canonical `session_id` (valid header `id` first,
/// filename fallback only when header `id` is absent), checking `cwd`'s slug directory first
/// and falling back to scanning all cwd subdirectories under `~/.pi/agent/sessions/`.
pub fn find_pi_session_file(home: &Path, cwd: Option<&str>, sid: &str) -> Option<PathBuf> {
    let base = home.join(".pi").join("agent").join("sessions");
    let scan_dir = |dir: &Path| -> Option<PathBuf> {
        let entries = fs::read_dir(dir).ok()?;
        let mut matched: Option<(SystemTime, PathBuf)> = None;
        for ent in entries.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(meta) = read_pi_session_meta(&p)
                && meta.session_id == sid
                && matched.as_ref().is_none_or(|(best, _)| meta.mtime > *best)
            {
                matched = Some((meta.mtime, p));
            }
        }
        matched.map(|(_, p)| p)
    };
    let preferred_dir = cwd.map(|c| base.join(pi_cwd_slug(c)));
    if let Some(ref dir) = preferred_dir
        && let Some(found) = scan_dir(dir)
    {
        return Some(found);
    }
    let dirs = fs::read_dir(&base).ok()?;
    for ent in dirs.flatten() {
        let p = ent.path();
        if p.is_dir()
            && preferred_dir.as_ref().is_none_or(|pref| pref != &p)
            && let Some(found) = scan_dir(&p)
        {
            return Some(found);
        }
    }
    None
}

/// Convert `SystemTime` to UTC epoch milliseconds.
pub fn system_time_to_epoch_ms(ts: SystemTime) -> i64 {
    ts.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// Parse an Orbit board timestamp (`YYYY-MM-DD HH:MM[:SS]` in local time, or RFC3339) into
/// UTC epoch milliseconds.
pub fn parse_board_timestamp_epoch_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.timestamp_millis());
    }
    let naive = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S"))
        .ok()?;
    let local_dt = Local
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&naive).latest())?;
    Some(local_dt.with_timezone(&Utc).timestamp_millis())
}

/// Parse Pi's strict filename ISO timestamp prefix (`YYYY-MM-DDTHH-MM-SS-mmmZ` or
/// `YYYY-MM-DDTHH-MM-SSZ`) into UTC epoch ms.
fn parse_pi_filename_timestamp_ms(prefix: &str) -> Option<i64> {
    let (date_part, time_raw) = prefix.split_once('T')?;
    if !is_strict_iso_date(date_part) {
        return None;
    }
    let time_no_z = time_raw.strip_suffix('Z')?;
    let parts: Vec<&str> = time_no_z.split('-').collect();
    let iso = match parts.as_slice() {
        [hh, mm, ss, ms]
            if hh.len() == 2
                && mm.len() == 2
                && ss.len() == 2
                && ms.len() == 3
                && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) =>
        {
            format!("{date_part}T{hh}:{mm}:{ss}.{ms}Z")
        }
        [hh, mm, ss]
            if hh.len() == 2
                && mm.len() == 2
                && ss.len() == 2
                && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) =>
        {
            format!("{date_part}T{hh}:{mm}:{ss}Z")
        }
        _ => return None,
    };
    DateTime::parse_from_rfc3339(&iso)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn is_strict_iso_date(raw: &str) -> bool {
    raw.len() == 10
        && NaiveDate::parse_from_str(raw, "%Y-%m-%d")
            .is_ok_and(|d| d.format("%Y-%m-%d").to_string() == raw)
}

/// Extract `(filename_timestamp_ms, fallback_session_id)` from a Pi `.jsonl` file name.
/// Only strips a `<prefix>_` when `prefix` is a recognizable strict Pi ISO timestamp or legacy
/// `YYYY-MM-DD` date prefix so bare session IDs containing underscores (e.g. `team_alpha.jsonl`,
/// `1-2-3_team_alpha.jsonl`) keep their full stem intact.
fn parse_pi_filename(name: &str) -> Option<(Option<i64>, String)> {
    let stem = name.strip_suffix(".jsonl")?;
    if stem.is_empty() {
        return None;
    }
    if let Some((prefix, sid)) = stem.split_once('_')
        && !sid.is_empty()
    {
        if let Some(ts_ms) = parse_pi_filename_timestamp_ms(prefix) {
            return Some((Some(ts_ms), sid.to_string()));
        }
        if is_strict_iso_date(prefix) {
            return Some((None, sid.to_string()));
        }
    }
    Some((None, stem.to_string()))
}

/// Read metadata from a Pi session `.jsonl` file (inspects only the first line + `stat`).
pub fn read_pi_session_meta(path: &Path) -> Option<PiSessionMeta> {
    let name = path.file_name()?.to_str()?;
    let (filename_ts_ms, fallback_sid) = parse_pi_filename(name)?;
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let mtime_epoch_ms = system_time_to_epoch_ms(mtime);

    let mut session_id = fallback_sid;
    let mut created_at_epoch_ms = filename_ts_ms;
    let mut cwd: Option<String> = None;

    if let Ok(file) = File::open(path) {
        let mut reader = BufReader::new(file);
        let mut first_line = String::new();
        if reader.read_line(&mut first_line).is_ok() {
            let trimmed = first_line.trim();
            if trimmed.starts_with('{')
                && let Ok(val) = serde_json::from_str::<Value>(trimmed)
                && val.get("type").and_then(Value::as_str) == Some("session")
            {
                if let Some(id) = val
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    session_id = id.to_string();
                }
                if let Some(ts) = val.get("timestamp").and_then(Value::as_str)
                    && let Ok(dt) = DateTime::parse_from_rfc3339(ts.trim())
                {
                    created_at_epoch_ms = Some(dt.timestamp_millis());
                }
                if let Some(c) = val
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    cwd = Some(c.to_string());
                }
            }
        }
    }

    Some(PiSessionMeta {
        path: path.to_path_buf(),
        session_id,
        created_at_epoch_ms,
        cwd,
        mtime,
        mtime_epoch_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_cwd_slug_normalizes_trailing_slashes_and_windows_separators() {
        assert_eq!(pi_cwd_slug("/Users/dev/orbit"), "--Users-dev-orbit--");
        assert_eq!(pi_cwd_slug("/Users/dev/orbit/"), "--Users-dev-orbit--");
        assert_eq!(
            pi_cwd_slug("C:\\Users\\dev\\orbit\\"),
            "--C--Users-dev-orbit--"
        );
        assert!(pi_cwd_matches("/tmp/alpha", "/tmp/alpha/"));
        assert!(!pi_cwd_matches("/tmp/alpha", "/tmp-alpha"));
    }

    #[test]
    fn parse_board_timestamp_handles_rfc3339_and_local_board_format() {
        assert_eq!(
            parse_board_timestamp_epoch_ms("2026-12-28T12:00:00Z"),
            Some(1_798_459_200_000)
        );
        assert!(parse_board_timestamp_epoch_ms("2026-12-28 12:00").is_some());
        assert!(parse_board_timestamp_epoch_ms("2026-12-28 12:00:30").is_some());
        assert_eq!(parse_board_timestamp_epoch_ms(""), None);
        assert_eq!(parse_board_timestamp_epoch_ms("not-a-timestamp"), None);
    }

    #[test]
    fn read_pi_session_meta_prefers_header_fields_and_falls_back_to_filename() {
        let dir = std::env::temp_dir().join(format!("orbit-pi-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let with_header = dir.join("2026-12-29T08-00-00-000Z_fallback-id.jsonl");
        fs::write(
            &with_header,
            "{\"type\":\"session\",\"version\":3,\"id\":\"header-id\",\"timestamp\":\"2026-12-29T09:15:30.250Z\"}\n",
        )
        .unwrap();
        let meta = read_pi_session_meta(&with_header).expect("meta");
        assert_eq!(meta.session_id, "header-id");
        assert_eq!(
            meta.created_at_epoch_ms,
            DateTime::parse_from_rfc3339("2026-12-29T09:15:30.250Z")
                .ok()
                .map(|d| d.timestamp_millis())
        );

        let filename_only = dir.join("2026-12-29T08-43-45-875Z_only-name-id.jsonl");
        fs::write(&filename_only, "{\"type\":\"message\"}\n").unwrap();
        let meta2 = read_pi_session_meta(&filename_only).expect("meta2");
        assert_eq!(meta2.session_id, "only-name-id");
        assert_eq!(
            meta2.created_at_epoch_ms,
            DateTime::parse_from_rfc3339("2026-12-29T08:43:45.875Z")
                .ok()
                .map(|d| d.timestamp_millis())
        );

        let bare_underscore = dir.join("team_alpha.jsonl");
        fs::write(&bare_underscore, "{\"type\":\"message\"}\n").unwrap();
        let meta3 = read_pi_session_meta(&bare_underscore).expect("meta3");
        assert_eq!(meta3.session_id, "team_alpha");
        assert_eq!(meta3.created_at_epoch_ms, None);

        let legacy_date = dir.join("2026-12-27_pi-bugfix.jsonl");
        fs::write(&legacy_date, "{\"type\":\"message\"}\n").unwrap();
        let meta4 = read_pi_session_meta(&legacy_date).expect("meta4");
        assert_eq!(meta4.session_id, "pi-bugfix");
        assert_eq!(meta4.created_at_epoch_ms, None);

        // Variable-width numeric prefixes MUST NOT be stripped as YYYY-MM-DD dates.
        for bare in ["1-2-3_team_alpha", "2026-1-2_team_alpha"] {
            let p = dir.join(format!("{bare}.jsonl"));
            fs::write(&p, "{\"type\":\"message\"}\n").unwrap();
            let m = read_pi_session_meta(&p).expect("numeric bare meta");
            assert_eq!(m.session_id, bare);
            assert_eq!(m.created_at_epoch_ms, None);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
