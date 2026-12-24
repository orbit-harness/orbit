use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::Path;

use chrono::{Local, NaiveDateTime};
use sha2::{Digest, Sha256};

use crate::OrbitError;
use crate::model::{
    ClaimItem, GlobalStatus, STATUS_SCHEMA_VERSION, TaskStatus, TaskSummary, UnreadableTask,
};
use crate::root::{STATE_DIR, safe_relative_path};
use crate::v4::workspace::resolve_stage_file;

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const SHARED_REL: &str = ".orbit/shared/README.md";
const CLAIMS_START: &str = "<!-- orbit:claims:start -->";
const CLAIMS_END: &str = "<!-- orbit:claims:end -->";
const CLAIMS_HEADER: &str = "| Claim | Task | Session | Resources | Since | Job |";
const CLAIMS_SEPARATOR: &str = "|---|---|---|---|---|---|";
const TERMINAL_STATES: &[&str] = &["done", "cancelled"];
const VALID_ROLES: &[&str] = &["planner", "executor", "reviewer", "solo"];

pub fn is_valid_task_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    let bytes = value.as_bytes();
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    if bytes.ends_with(b"_") {
        return false;
    }
    let mut prev_underscore = false;
    for &b in bytes {
        if b == b'_' {
            if prev_underscore {
                return false;
            }
            prev_underscore = true;
        } else if b.is_ascii_lowercase() || b.is_ascii_digit() {
            prev_underscore = false;
        } else {
            return false;
        }
    }
    true
}

pub fn check_task(value: &str) -> Result<(), OrbitError> {
    if !is_valid_task_id(value) {
        return Err(OrbitError::invalid(
            "task must be snake_case, start with a letter, and be <=64 characters",
        ));
    }
    Ok(())
}

pub fn is_valid_session(value: &str) -> bool {
    if value.is_empty() || value.len() > 140 {
        return false;
    }
    let rest = if let Some((role, rem)) = value.split_once('/') {
        if !VALID_ROLES.contains(&role) {
            return false;
        }
        rem
    } else {
        value
    };
    if rest.is_empty() || rest.len() > 128 {
        return false;
    }
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

fn check_cell(value: &str) -> Result<&str, OrbitError> {
    if value.is_empty() || value.len() > 512 || value != value.trim() {
        return Err(OrbitError::invalid("empty, padded or oversized table cell"));
    }
    if value.contains('|') || value.chars().any(|c| (c as u32) < 32 || (c as u32) == 127) {
        return Err(OrbitError::invalid(
            "table cells cannot contain pipes or control characters",
        ));
    }
    Ok(value)
}

fn check_resource(value: &str) -> Result<String, OrbitError> {
    check_cell(value)?;
    let parts: Vec<&str> = value.split('/').collect();
    if parts.len() < 2
        || parts.iter().any(|p| {
            p.is_empty()
                || *p == "."
                || *p == ".."
                || !p
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
        })
    {
        return Err(OrbitError::invalid(
            "resource must be a canonical slash-separated namespace, without dot segments",
        ));
    }
    Ok(value.to_string())
}

fn overlaps(left: &str, right: &str) -> bool {
    left == right
        || left
            .strip_prefix(right)
            .is_some_and(|rest| rest.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn sanitize_line(value: &str, max_len: usize) -> String {
    if value.is_empty() {
        return String::new();
    }
    let mut cleaned = String::with_capacity(value.len());
    for ch in value.chars() {
        let code = ch as u32;
        if matches!(ch, '\r' | '\n' | '\t') {
            cleaned.push(' ');
        } else if code < 32
            || code == 127
            || (0x80..0xA0).contains(&code)
            || ch == '\u{2028}'
            || ch == '\u{2029}'
        {
            continue;
        } else {
            cleaned.push(ch);
        }
    }
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let char_count = collapsed.chars().count();
    if char_count > max_len && max_len > 0 {
        let mut out: String = collapsed.chars().take(max_len - 1).collect();
        out.push('…');
        out
    } else {
        collapsed
    }
}

fn read_bounded_bytes(root: &Path, relative: &str) -> Result<Option<Vec<u8>>, OrbitError> {
    let path = safe_relative_path(root, relative, false)?;
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(0x20000); // O_NOFOLLOW
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(0x0100); // O_NOFOLLOW
    }
    let mut file: File = match open.open(&path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(OrbitError::from(err)),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(OrbitError::invalid("not a regular file"));
    }
    let mut buf = Vec::new();
    file.by_ref()
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut buf)?;
    if buf.len() > MAX_BYTES {
        return Err(OrbitError::invalid("board exceeds 2 MiB limit"));
    }
    if std::str::from_utf8(&buf).is_err() {
        return Err(OrbitError::invalid("board is not valid UTF-8"));
    }
    Ok(Some(buf))
}

/// Parse key/value bullets from the first section (`## Current state`) of `state.md`.
pub fn parse_task_fields(text: &str) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    for line in text.lines() {
        if line.starts_with("## ") && !fields.is_empty() {
            break;
        }
        let Some(after_dash) = line.strip_prefix("- ") else {
            continue;
        };
        let Some((raw_key, raw_val)) = after_dash.split_once(':') else {
            continue;
        };
        let key_s = raw_key.trim();
        let mut val = raw_val.trim();
        if key_s.starts_with("**")
            && !key_s.ends_with("**")
            && let Some(stripped) = val.strip_prefix("**")
        {
            val = stripped.trim_start();
        }
        let key = key_s.trim_matches(|c: char| matches!(c, '*' | '_' | '`' | ' '));
        if key.is_empty() {
            continue;
        }
        let val_final = if matches!(key, "State" | "Status")
            && val.len() >= 2
            && val.starts_with('`')
            && val.ends_with('`')
        {
            val[1..val.len() - 1].trim().to_string()
        } else {
            val.to_string()
        };
        fields.insert(key.to_string(), val_final);
    }
    if !fields.contains_key("State")
        && let Some(v) = fields.get("Status").cloned()
    {
        fields.insert("State".to_string(), v);
    }
    if !fields.contains_key("Goal")
        && let Some(v) = fields.get("Purpose").cloned()
    {
        fields.insert("Goal".to_string(), v);
    }
    fields
}

pub fn extract_section_bullets(text: &str, heading: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().position(|l| l.trim() == heading) else {
        return Vec::new();
    };
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, l)| l.starts_with("## "))
        .map(|(i, _)| i)
        .unwrap_or(lines.len());
    lines[start + 1..end]
        .iter()
        .filter(|l| l.starts_with("- "))
        .map(|l| (*l).to_string())
        .collect()
}

pub fn parse_claims(text: &str) -> Result<Vec<ClaimItem>, OrbitError> {
    if text.matches(CLAIMS_START).count() != 1 || text.matches(CLAIMS_END).count() != 1 {
        return Err(OrbitError::invalid(
            "shared board needs exactly one claims block; no automatic migration",
        ));
    }
    let start = text.find(CLAIMS_START).unwrap() + CLAIMS_START.len();
    let end = text.find(CLAIMS_END).unwrap();
    if end < start {
        return Err(OrbitError::invalid("reversed claims markers"));
    }
    let block = text[start..end].trim();
    let lines: Vec<&str> = block.lines().collect();
    if lines.len() < 2 || lines[0] != CLAIMS_HEADER || lines[1] != CLAIMS_SEPARATOR {
        return Err(OrbitError::invalid("invalid claims table header"));
    }
    let mut claims = Vec::new();
    let mut seen = HashSet::new();
    let mut occupied: Vec<String> = Vec::new();
    for line in &lines[2..] {
        if !line.starts_with('|') || !line.ends_with('|') {
            return Err(OrbitError::invalid("invalid claims row"));
        }
        let inner = &line[1..line.len() - 1];
        let parts: Vec<&str> = inner.split('|').map(str::trim).collect();
        if parts.len() != 6 {
            return Err(OrbitError::invalid("claims rows need six cells"));
        }
        let claim_id = check_cell(parts[0])?;
        let task = check_cell(parts[1])?;
        let session = check_cell(parts[2])?;
        let resources_raw = check_cell(parts[3])?;
        let since = check_cell(parts[4])?;
        let job = check_cell(parts[5])?;

        let valid_hex = claim_id.len() == 32
            && claim_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid_hex || !seen.insert(claim_id.to_string()) {
            return Err(OrbitError::invalid("invalid or duplicate claim ID"));
        }
        check_task(task)?;
        if !is_valid_session(session) {
            return Err(OrbitError::invalid(
                "invalid session identity; use <session> or <role>/<session>",
            ));
        }
        NaiveDateTime::parse_from_str(since, "%Y-%m-%d %H:%M")
            .map_err(|_| OrbitError::invalid("invalid claim timestamp"))?;

        let mut items = Vec::new();
        for raw_item in resources_raw.split(", ") {
            let item = check_resource(raw_item)?;
            if occupied.iter().any(|prev| overlaps(&item, prev)) {
                return Err(OrbitError::invalid(
                    "existing claims contain overlapping resources; resolve with owners",
                ));
            }
            occupied.push(item.clone());
            items.push(item);
        }

        claims.push(ClaimItem {
            claim: claim_id.to_string(),
            task: task.to_string(),
            session: session.to_string(),
            resources: items,
            since: since.to_string(),
            job: job.to_string(),
            stale_hints: Vec::new(),
        });
    }
    Ok(claims)
}

fn find_key_number(text: &str, key: &str, require_suffix_m: bool) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let kbytes = key.as_bytes();
    let mut i = 0;
    while i + kbytes.len() <= bytes.len() {
        if &bytes[i..i + kbytes.len()] == kbytes {
            let boundary_before =
                i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if boundary_before {
                let mut j = i + kbytes.len();
                let mut saw_sep = false;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    saw_sep = true;
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                    saw_sep = true;
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                }
                if saw_sep {
                    let num_start = j;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > num_start {
                        if require_suffix_m {
                            let mut k = j;
                            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                                k += 1;
                            }
                            if k < bytes.len() && bytes[k] == b'm' {
                                let boundary_after = k + 1 == bytes.len()
                                    || !(bytes[k + 1].is_ascii_alphanumeric()
                                        || bytes[k + 1] == b'_');
                                if boundary_after
                                    && let Ok(val) = lower[num_start..j].parse::<u64>()
                                {
                                    return Some(val);
                                }
                            }
                        } else {
                            let boundary_after = j == bytes.len()
                                || !(bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_');
                            if boundary_after && let Ok(val) = lower[num_start..j].parse::<u64>() {
                                return Some(val);
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

#[cfg(unix)]
fn pid_alive_local(pid: u64) -> bool {
    let Ok(pid_i32) = i32::try_from(pid) else {
        return true;
    };
    if pid_i32 < 1 {
        return true;
    }
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: `kill(pid, 0)` performs only an OS process-existence check without sending a signal.
    let rc = unsafe { kill(pid_i32, 0) };
    if rc == 0 {
        return true;
    }
    // ESRCH (3 on Linux & macOS) means no such process; EPERM means process exists.
    let err = std::io::Error::last_os_error();
    err.raw_os_error() != Some(3)
}

#[cfg(not(unix))]
fn pid_alive_local(_pid: u64) -> bool {
    true
}

fn compute_stale_hints(claim: &ClaimItem, now: NaiveDateTime) -> Vec<String> {
    let mut hints = Vec::new();
    if let Some(pid) = find_key_number(&claim.job, "pid", false)
        && pid >= 1
        && !pid_alive_local(pid)
    {
        hints.push(format!("pid {pid} not running (local host)"));
    }
    if let Some(ttl_minutes) = find_key_number(&claim.job, "ttl", true)
        && let Ok(since_dt) = NaiveDateTime::parse_from_str(&claim.since, "%Y-%m-%d %H:%M")
    {
        let age_minutes = (now - since_dt).num_seconds().div_euclid(60);
        if age_minutes > ttl_minutes as i64 {
            hints.push(format!("age {age_minutes}m > ttl {ttl_minutes}m"));
        }
    }
    hints
}

/// Native read-only global status matching `coord.py status --format json` (schema_version = 1).
pub fn read_global_status(
    root: &Path,
    include_closed: bool,
    attention: bool,
) -> Result<GlobalStatus, OrbitError> {
    let now = Local::now().naive_local();
    let mut claims = Vec::new();
    if let Some(shared_bytes) = read_bounded_bytes(root, SHARED_REL)? {
        let shared_text = std::str::from_utf8(&shared_bytes)
            .map_err(|_| OrbitError::invalid("shared board is not valid UTF-8"))?;
        for mut item in parse_claims(shared_text)? {
            item.stale_hints = compute_stale_hints(&item, now);
            claims.push(item);
        }
    }

    let mut stale_by_task: HashSet<String> = HashSet::new();
    for c in &claims {
        if !c.stale_hints.is_empty() {
            stale_by_task.insert(c.task.clone());
        }
    }

    let mut tasks = Vec::new();
    let mut unreadable_tasks = Vec::new();
    let mut closed_tasks = 0usize;

    let tasks_dir = root.join(format!("{STATE_DIR}/tasks"));
    if let Ok(dmeta) = fs::symlink_metadata(&tasks_dir)
        && !dmeta.file_type().is_symlink()
        && dmeta.is_dir()
        && let Ok(read_dir) = fs::read_dir(&tasks_dir)
    {
        let mut entries: Vec<_> = read_dir.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !is_valid_task_id(&name) {
                continue;
            }
            let rel = format!("{STATE_DIR}/tasks/{name}/state.md");
            let raw = match read_bounded_bytes(root, &rel) {
                Ok(b) => b,
                Err(exc) => {
                    unreadable_tasks.push(UnreadableTask {
                        task: name,
                        state: "unreadable".to_string(),
                        error: sanitize_line(&exc.message, 240),
                    });
                    continue;
                }
            };

            let Some(bytes) = raw else {
                let record_path = entry.path().join("README.md");
                if let Ok(rmeta) = fs::symlink_metadata(&record_path)
                    && !rmeta.file_type().is_symlink()
                    && rmeta.is_file()
                {
                    closed_tasks += 1;
                    if include_closed && !attention {
                        tasks.push(TaskSummary {
                            task: name,
                            mode: "archived".to_string(),
                            state: "archived".to_string(),
                            stage: String::new(),
                            workspace: "(current workspace)".to_string(),
                            board_revision: String::new(),
                            next: "archived (README.md only)".to_string(),
                            owner: String::new(),
                            planner: String::new(),
                            executors: String::new(),
                            blocked: String::new(),
                            handoff_count: None,
                            decision_count: None,
                            archived_only: Some(true),
                            attention_reasons: Vec::new(),
                        });
                    }
                }
                continue;
            };

            let text = std::str::from_utf8(&bytes).unwrap_or("");
            let fields = parse_task_fields(text);
            let state_val = fields.get("State").cloned().unwrap_or_default();
            let state_low = state_val.trim().to_ascii_lowercase();
            let is_closed = TERMINAL_STATES.contains(&state_low.as_str());
            if is_closed {
                closed_tasks += 1;
                if !include_closed {
                    continue;
                }
            }

            let mode_raw = fields
                .get("Mode")
                .map(|s| {
                    s.trim_matches(|c: char| c == '`' || c.is_whitespace())
                        .to_ascii_lowercase()
                })
                .unwrap_or_else(|| "cowork".to_string());
            let mode = if mode_raw == "solo" {
                "solo".to_string()
            } else {
                "cowork".to_string()
            };

            let owner = fields.get("Owner").cloned().unwrap_or_default();
            let planner = fields.get("Planner").cloned().unwrap_or_default();
            let mut attention_reasons = Vec::new();
            if attention {
                if state_low == "blocked" || state_low == "review" {
                    attention_reasons.push(state_low.clone());
                }
                let holder = if mode == "solo" {
                    owner.trim()
                } else {
                    planner.trim()
                };
                if holder.is_empty() || holder.eq_ignore_ascii_case("(unassigned)") {
                    attention_reasons.push("unassigned owner".to_string());
                }
                if stale_by_task.contains(&name) {
                    attention_reasons.push("stale claim".to_string());
                }
                if attention_reasons.is_empty() {
                    continue;
                }
            }

            tasks.push(TaskSummary {
                task: name,
                mode,
                state: state_val,
                stage: fields.get("Stage").cloned().unwrap_or_default(),
                workspace: fields.get("Workspace").cloned().unwrap_or_default(),
                board_revision: sha256_hex(&bytes),
                next: fields.get("Next").cloned().unwrap_or_default(),
                owner,
                planner,
                executors: fields.get("Executors").cloned().unwrap_or_default(),
                blocked: fields
                    .get("Blocked by / Unblock")
                    .cloned()
                    .unwrap_or_default(),
                handoff_count: Some(extract_section_bullets(text, "## Handoffs").len()),
                decision_count: Some(extract_section_bullets(text, "## Decisions").len()),
                archived_only: None,
                attention_reasons,
            });
        }
    }

    Ok(GlobalStatus {
        schema_version: STATUS_SCHEMA_VERSION,
        root: root.to_string_lossy().to_string(),
        tasks,
        closed_tasks,
        include_closed,
        attention,
        claims,
        unreadable_tasks,
    })
}

/// Native read-only single-task status (reads zero sibling task boards).
pub fn read_task_status(
    root: &Path,
    task: &str,
    role: Option<&str>,
) -> Result<TaskStatus, OrbitError> {
    check_task(task)?;
    if let Some(r) = role
        && !VALID_ROLES.contains(&r)
    {
        return Err(OrbitError::invalid(format!(
            "role must be one of: {}",
            VALID_ROLES.join(", ")
        )));
    }

    let board_rel = format!("{STATE_DIR}/tasks/{task}/state.md");
    let raw = read_bounded_bytes(root, &board_rel)?
        .ok_or_else(|| OrbitError::invalid(format!("task state board missing: {task}")))?;
    let text =
        std::str::from_utf8(&raw).map_err(|_| OrbitError::invalid("board is not valid UTF-8"))?;
    let fields = parse_task_fields(text);

    let mode_raw = fields
        .get("Mode")
        .map(|s| {
            s.trim_matches(|c: char| c == '`' || c.is_whitespace())
                .to_ascii_lowercase()
        })
        .unwrap_or_else(|| "cowork".to_string());
    let mode = if mode_raw == "solo" {
        "solo".to_string()
    } else {
        "cowork".to_string()
    };
    let state_val = fields.get("State").cloned().unwrap_or_default();
    let state_low = state_val.trim().to_ascii_lowercase();
    let stage_val = fields
        .get("Stage")
        .map(|s| {
            s.trim_matches(|c: char| c == '`' || c.is_whitespace())
                .to_string()
        })
        .unwrap_or_default();
    let stage_res = resolve_stage_file(root, task, &stage_val);

    let now = Local::now().naive_local();
    let mut shared_status = "ok".to_string();
    let mut task_claims = Vec::new();
    let mut other_claims_count = 0usize;
    match read_bounded_bytes(root, SHARED_REL) {
        Ok(None) => shared_status = "missing".to_string(),
        Ok(Some(shared_bytes)) => {
            if let Ok(shared_text) = std::str::from_utf8(&shared_bytes)
                && let Ok(parsed) = parse_claims(shared_text)
            {
                for mut item in parsed {
                    if item.task == task {
                        item.stale_hints = compute_stale_hints(&item, now);
                        task_claims.push(item);
                    } else {
                        other_claims_count += 1;
                    }
                }
            } else {
                shared_status = "unreadable".to_string();
            }
        }
        Err(_) => shared_status = "unreadable".to_string(),
    }

    let mut readiness_warnings = Vec::new();
    if state_low == "ready" && text.contains("(plan/command, expected result, negative cases") {
        readiness_warnings.push(
            "plan incomplete: acceptance check still contains template placeholder".to_string(),
        );
    }
    if let Some(ref sr) = stage_res
        && !sr.exists
    {
        readiness_warnings.push(format!("missing active stage plan: {}", sr.rel));
    }
    if shared_status == "missing" {
        readiness_warnings.push(format!(
            "shared registry missing: {SHARED_REL} (do not infer free resources)"
        ));
    } else if shared_status == "unreadable" {
        readiness_warnings.push(format!(
            "shared registry unreadable/malformed: {SHARED_REL}"
        ));
    }

    let next_val = fields.get("Next").cloned().unwrap_or_default();
    let planner_val = fields.get("Planner").cloned().unwrap_or_default();
    let owner_val = fields.get("Owner").cloned().unwrap_or_default();
    let mut role_guidance = Vec::new();
    match role {
        Some("executor") => {
            let next_low = next_val.trim().to_ascii_lowercase();
            if next_low.starts_with("planner/")
                || next_low.starts_with("reviewer/")
                || next_low.starts_with("user ")
            {
                role_guidance.push(
                    "You are not the Next owner; report evidence via note-only handoff without advancing State/Next."
                        .to_string(),
                );
            }
        }
        Some("planner") => {
            if mode == "solo" {
                role_guidance.push(
                    "Task mode is solo, not cowork; confirm before taking Planner role."
                        .to_string(),
                );
            } else {
                let p_trim = planner_val.trim();
                if !p_trim.is_empty()
                    && !p_trim.eq_ignore_ascii_case("(unassigned)")
                    && !p_trim.eq_ignore_ascii_case("(optional)")
                {
                    role_guidance.push(format!(
                        "Verify whether your session owns Planner ({}); confirm takeover before updating board ownership.",
                        sanitize_line(&planner_val, 240)
                    ));
                }
            }
        }
        Some("solo") => {
            if mode != "solo" {
                role_guidance.push(
                    "Task mode is cowork, not solo; confirm before taking solo ownership."
                        .to_string(),
                );
            } else {
                let o_trim = owner_val.trim();
                if !o_trim.is_empty()
                    && !o_trim.eq_ignore_ascii_case("(unassigned)")
                    && !o_trim.eq_ignore_ascii_case("(optional)")
                {
                    role_guidance.push(format!(
                        "Verify whether your session owns Owner ({}); confirm takeover before updating board ownership.",
                        sanitize_line(&owner_val, 240)
                    ));
                }
            }
        }
        _ => {}
    }

    Ok(TaskStatus {
        schema_version: STATUS_SCHEMA_VERSION,
        root: root.to_string_lossy().to_string(),
        task: task.to_string(),
        mode,
        state: state_val,
        stage: stage_val,
        workspace: fields.get("Workspace").cloned().unwrap_or_default(),
        board_revision: sha256_hex(&raw),
        board_path: root.join(&board_rel).to_string_lossy().to_string(),
        stage_path: stage_res.as_ref().map(|s| s.path.clone()),
        stage_exists: stage_res.as_ref().map(|s| s.exists),
        record_path: root
            .join(format!("{STATE_DIR}/tasks/{task}/README.md"))
            .to_string_lossy()
            .to_string(),
        planner: planner_val,
        owner: owner_val,
        executors: fields.get("Executors").cloned().unwrap_or_default(),
        reviewer: fields.get("Reviewer").cloned().unwrap_or_default(),
        next: next_val,
        blocked: fields
            .get("Blocked by / Unblock")
            .cloned()
            .unwrap_or_default(),
        handoff_count: extract_section_bullets(text, "## Handoffs").len(),
        decision_count: extract_section_bullets(text, "## Decisions").len(),
        shared_status,
        claims: task_claims,
        other_claims_count,
        readiness_warnings,
        role: role.map(str::to_string),
        role_guidance,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bold_backtick_and_alias_fields() {
        let md = "# Task: demo\n\n## Current state\n- **Purpose:** Ship faster\n- **Status**: `running`\n- **Planner:** planner/a\n- Next: executor/b — test\n\n## Handoffs\n- 2026-12-24 10:00 planner/a — init\n";
        let f = parse_task_fields(md);
        assert_eq!(f.get("Goal").map(String::as_str), Some("Ship faster"));
        assert_eq!(f.get("State").map(String::as_str), Some("running"));
        assert_eq!(f.get("Planner").map(String::as_str), Some("planner/a"));
        assert_eq!(extract_section_bullets(md, "## Handoffs").len(), 1);
    }

    #[test]
    fn parses_pid_and_ttl_tokens() {
        assert_eq!(
            find_key_number("pid=999999; ttl=15m; build", "pid", false),
            Some(999999)
        );
        assert_eq!(
            find_key_number("pid=999999; ttl=15m; build", "ttl", true),
            Some(15)
        );
        assert_eq!(find_key_number("rapid=42", "pid", false), None);
    }
}
