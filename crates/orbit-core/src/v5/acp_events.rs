//! Structured append-only ACP live transcript events (`runs/<ticket_id>/acp_events.jsonl`)
//! shared by `orbitd` (writer), `orbit-tui` (`Live` tab reader), and `orbit acp logs` CLI.
//!
//! 100% pure synchronous Rust (zero `tokio` / async deps).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};

pub const ACP_EVENTS_FILE: &str = "acp_events.jsonl";
pub const ACP_LOG_FILE: &str = "acp.log";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AcpLiveEventKind {
    Start,
    Attach,
    Config,
    Thought,
    Agent,
    Tool,
    Plan,
    Perm,
    End,
    Error,
}

impl AcpLiveEventKind {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Start => "START",
            Self::Attach => "ATTACH",
            Self::Config => "CONFIG",
            Self::Thought => "THOUGHT",
            Self::Agent => "AGENT",
            Self::Tool => "TOOL",
            Self::Plan => "PLAN",
            Self::Perm => "PERM",
            Self::End => "END",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpLiveEvent {
    pub ts: String,
    pub epoch_ms: u64,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    pub ticket_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    pub kind: AcpLiveEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
}

/// Coalesced display block for rendering in `orbit-tui` `Live` tab and `orbit acp logs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpTranscriptBlock {
    pub ts: String,
    pub epoch_ms: u64,
    pub role: String,
    pub session_id: Option<String>,
    pub kind: AcpLiveEventKind,
    pub text: String,
    pub tool_id: Option<String>,
    pub tool_name: Option<String>,
    pub status: Option<String>,
    pub args: Option<String>,
    pub result: Option<String>,
    pub card_id: Option<String>,
}

/// Summary metadata for a single ACP wake run under `.orbit/tasks/<task_id>/runs/<ticket_id>/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpRoleRunRef {
    pub ticket_id: String,
    pub role: String,
    pub harness: Option<String>,
    pub session_id: Option<String>,
    pub acp_session_id: Option<String>,
    pub events_path: PathBuf,
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub ended_ts: Option<String>,
    pub running: bool,
    pub pending_perm_card_id: Option<String>,
    pub mtime_ms: u64,
}

pub fn now_hms_local() -> String {
    Local::now().format("%H:%M:%S").to_string()
}

pub fn now_epoch_ms() -> u64 {
    Utc::now().timestamp_millis().max(0) as u64
}

pub fn acp_run_dir(root: &Path, task_id: &str, ticket_id: &str) -> PathBuf {
    let safe_ticket: String = ticket_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    root.join(".orbit")
        .join("tasks")
        .join(task_id)
        .join("runs")
        .join(if safe_ticket.is_empty() {
            "acp_turn"
        } else {
            &safe_ticket
        })
}

pub fn acp_events_path(root: &Path, task_id: &str, ticket_id: &str) -> PathBuf {
    acp_run_dir(root, task_id, ticket_id).join(ACP_EVENTS_FILE)
}

pub fn append_acp_live_event(root: &Path, task_id: &str, event: &AcpLiveEvent) {
    let run_dir = acp_run_dir(root, task_id, &event.ticket_id);
    if fs::create_dir_all(&run_dir).is_err() {
        return;
    }
    let path = run_dir.join(ACP_EVENTS_FILE);
    if let Ok(line) = serde_json::to_string(event)
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Tear-safe incremental JSONL reader starting at byte `offset`.
/// Only advances `offset` past complete newline-terminated lines so concurrent appends
/// never lose or corrupt a partial trailing frame.
pub fn read_acp_events_incremental(path: &Path, offset: &mut u64) -> Vec<AcpLiveEvent> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len < *offset {
        *offset = 0;
    }
    if len == *offset {
        return Vec::new();
    }
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }
    let mut reader = BufReader::new(file);
    let mut out = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(n) => {
                if !line.ends_with('\n') {
                    // Partial line still being flushed by writer; retry on next poll.
                    break;
                }
                *offset += n as u64;
                if let Ok(ev) = serde_json::from_str::<AcpLiveEvent>(line.trim()) {
                    out.push(ev);
                }
            }
            Err(_) => break,
        }
    }
    out
}

/// Read all structured ACP events from `path`.
pub fn read_all_acp_events(path: &Path) -> Vec<AcpLiveEvent> {
    let mut offset = 0u64;
    read_acp_events_incremental(path, &mut offset)
}

/// Coalesce a stream of fine-grained `AcpLiveEvent`s into display blocks:
/// - Consecutive `Thought` chunks from the same `(role, session_id)` merge into one `[THOUGHT]` block.
/// - Consecutive `Agent` chunks from the same `(role, session_id)` merge into one `[AGENT]` block (preserving newlines).
/// - `Tool` updates sharing `(role, session_id, tool_id)` update the existing `[TOOL]` block in-place.
/// - `Perm` updates sharing `card_id` update the existing `[PERM]` block in-place.
pub fn coalesce_acp_events(events: &[AcpLiveEvent]) -> Vec<AcpTranscriptBlock> {
    let mut blocks: Vec<AcpTranscriptBlock> = Vec::new();
    for ev in events {
        match ev.kind {
            AcpLiveEventKind::Thought | AcpLiveEventKind::Agent => {
                let chunk = ev.text.as_deref().unwrap_or("");
                if chunk.is_empty() {
                    continue;
                }
                if let Some(last) = blocks.last_mut()
                    && last.kind == ev.kind
                    && last.role == ev.role
                    && last.session_id == ev.session_id
                {
                    last.text.push_str(chunk);
                    continue;
                }
                blocks.push(AcpTranscriptBlock {
                    ts: ev.ts.clone(),
                    epoch_ms: ev.epoch_ms,
                    role: ev.role.clone(),
                    session_id: ev.session_id.clone(),
                    kind: ev.kind,
                    text: chunk.to_string(),
                    tool_id: None,
                    tool_name: None,
                    status: None,
                    args: None,
                    result: None,
                    card_id: None,
                });
            }
            AcpLiveEventKind::Tool => {
                if let Some(tid) = ev.tool_id.as_deref().filter(|s| !s.is_empty())
                    && let Some(existing) = blocks.iter_mut().rev().find(|b| {
                        b.kind == AcpLiveEventKind::Tool
                            && b.tool_id.as_deref() == Some(tid)
                            && b.role == ev.role
                            && b.session_id == ev.session_id
                    })
                {
                    if let Some(name) = ev.tool_name.as_deref().filter(|n| !n.is_empty())
                        && (existing.tool_name.is_none()
                            || existing.tool_name.as_deref() == Some(tid)
                            || name != tid)
                    {
                        existing.tool_name = Some(name.to_string());
                    }
                    if let Some(st) = ev.status.as_deref().filter(|s| !s.is_empty()) {
                        existing.status = Some(st.to_string());
                    }
                    if let Some(args) = ev.args.as_deref().filter(|s| !s.is_empty()) {
                        existing.args = Some(args.to_string());
                    }
                    if let Some(res) = ev.result.as_deref().filter(|s| !s.is_empty()) {
                        existing.result = Some(res.to_string());
                    }
                    if let Some(txt) = ev.text.as_deref().filter(|s| !s.is_empty()) {
                        existing.text = txt.to_string();
                    }
                    continue;
                }
                blocks.push(AcpTranscriptBlock {
                    ts: ev.ts.clone(),
                    epoch_ms: ev.epoch_ms,
                    role: ev.role.clone(),
                    session_id: ev.session_id.clone(),
                    kind: AcpLiveEventKind::Tool,
                    text: ev.text.clone().unwrap_or_default(),
                    tool_id: ev.tool_id.clone(),
                    tool_name: ev
                        .tool_name
                        .clone()
                        .or_else(|| ev.tool_id.clone())
                        .or_else(|| Some("tool".to_string())),
                    status: ev.status.clone().or_else(|| Some("running".to_string())),
                    args: ev.args.clone(),
                    result: ev.result.clone(),
                    card_id: None,
                });
            }
            AcpLiveEventKind::Perm => {
                if let Some(cid) = ev.card_id.as_deref().filter(|s| !s.is_empty())
                    && let Some(existing) = blocks.iter_mut().rev().find(|b| {
                        b.kind == AcpLiveEventKind::Perm && b.card_id.as_deref() == Some(cid)
                    })
                {
                    if let Some(st) = ev.status.as_deref().filter(|s| !s.is_empty()) {
                        existing.status = Some(st.to_string());
                    }
                    if let Some(res) = ev.result.as_deref().filter(|s| !s.is_empty()) {
                        existing.result = Some(res.to_string());
                    }
                    continue;
                }
                blocks.push(AcpTranscriptBlock {
                    ts: ev.ts.clone(),
                    epoch_ms: ev.epoch_ms,
                    role: ev.role.clone(),
                    session_id: ev.session_id.clone(),
                    kind: AcpLiveEventKind::Perm,
                    text: ev.text.clone().unwrap_or_default(),
                    tool_id: None,
                    tool_name: ev.tool_name.clone(),
                    status: ev.status.clone().or_else(|| Some("pending".to_string())),
                    args: ev.args.clone(),
                    result: ev.result.clone(),
                    card_id: ev.card_id.clone(),
                });
            }
            other => {
                blocks.push(AcpTranscriptBlock {
                    ts: ev.ts.clone(),
                    epoch_ms: ev.epoch_ms,
                    role: ev.role.clone(),
                    session_id: ev.session_id.clone(),
                    kind: other,
                    text: ev.text.clone().unwrap_or_default(),
                    tool_id: ev.tool_id.clone(),
                    tool_name: ev.tool_name.clone(),
                    status: ev.status.clone(),
                    args: ev.args.clone(),
                    result: ev.result.clone(),
                    card_id: ev.card_id.clone(),
                });
            }
        }
    }
    blocks
}

/// Merge and coalesce ACP events from multiple seats/roles in chronological `epoch_ms` order.
pub fn coalesce_acp_events_merged(events: &[AcpLiveEvent]) -> Vec<AcpTranscriptBlock> {
    let mut sorted: Vec<AcpLiveEvent> = events.to_vec();
    sorted.sort_by_key(|ev| ev.epoch_ms);
    coalesce_acp_events(&sorted)
}

/// Discover all ACP structured runs for `task_id` sorted chronologically (oldest -> newest).
pub fn discover_task_runs(root: &Path, task_id: &str) -> Vec<AcpRoleRunRef> {
    let mut out: Vec<AcpRoleRunRef> = discover_role_runs(root, task_id)
        .into_values()
        .flatten()
        .collect();
    out.sort_by(|a, b| {
        a.started_ms
            .unwrap_or(a.mtime_ms)
            .cmp(&b.started_ms.unwrap_or(b.mtime_ms))
            .then_with(|| a.ticket_id.cmp(&b.ticket_id))
    });
    out
}

/// Discover all ACP structured runs for `task_id` grouped by role (oldest -> newest per role).
pub fn discover_role_runs(root: &Path, task_id: &str) -> BTreeMap<String, Vec<AcpRoleRunRef>> {
    let mut by_role: BTreeMap<String, Vec<AcpRoleRunRef>> = BTreeMap::new();
    let runs_dir = root.join(".orbit").join("tasks").join(task_id).join("runs");
    let Ok(entries) = fs::read_dir(&runs_dir) else {
        return by_role;
    };

    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        let events_path = dir.join(ACP_EVENTS_FILE);
        let Ok(file_meta) = fs::symlink_metadata(&events_path) else {
            continue;
        };
        if !file_meta.is_file() || file_meta.file_type().is_symlink() {
            continue;
        }
        let mtime_ms = file_meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let events = read_all_acp_events(&events_path);
        let Some(first) = events.first() else {
            continue;
        };
        let role = first.role.to_ascii_lowercase();
        let ticket_id = first.ticket_id.clone();
        let harness = events.iter().find_map(|e| e.harness.clone());
        let session_id = events.iter().find_map(|e| e.session_id.clone());
        let acp_session_id = events.iter().find_map(|e| e.acp_session_id.clone());
        let started_ms = events
            .iter()
            .find(|e| e.kind == AcpLiveEventKind::Start)
            .or(Some(first))
            .map(|e| e.epoch_ms);
        let end_ev = events
            .iter()
            .rev()
            .find(|e| matches!(e.kind, AcpLiveEventKind::End | AcpLiveEventKind::Error));
        let ended_ms = end_ev.map(|e| e.epoch_ms);
        let ended_ts = end_ev.map(|e| e.ts.clone());
        let running = end_ev.is_none();

        let mut pending_perm: Option<String> = None;
        for ev in &events {
            if ev.kind == AcpLiveEventKind::Perm {
                let st = ev.status.as_deref().unwrap_or("pending");
                if st == "pending" {
                    pending_perm = ev.card_id.clone();
                } else if pending_perm.is_some() && ev.card_id == pending_perm {
                    pending_perm = None;
                }
            }
        }
        if !running {
            pending_perm = None;
        }

        by_role
            .entry(role.clone())
            .or_default()
            .push(AcpRoleRunRef {
                ticket_id,
                role,
                harness,
                session_id,
                acp_session_id,
                events_path,
                started_ms,
                ended_ms,
                ended_ts,
                running,
                pending_perm_card_id: pending_perm,
                mtime_ms,
            });
    }

    for runs in by_role.values_mut() {
        runs.sort_by(|a, b| {
            a.started_ms
                .unwrap_or(a.mtime_ms)
                .cmp(&b.started_ms.unwrap_or(b.mtime_ms))
                .then_with(|| a.ticket_id.cmp(&b.ticket_id))
        });
    }
    by_role
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ev(kind: AcpLiveEventKind, text: Option<&str>) -> AcpLiveEvent {
        AcpLiveEvent {
            ts: "14:32:01".to_string(),
            epoch_ms: 1000,
            role: "planner".to_string(),
            harness: Some("antigravity".to_string()),
            ticket_id: "wk_1".to_string(),
            session_id: Some("planner/agy-acp".to_string()),
            acp_session_id: Some("sess_1".to_string()),
            kind,
            text: text.map(str::to_string),
            tool_id: None,
            tool_name: None,
            status: None,
            args: None,
            result: None,
            card_id: None,
        }
    }

    #[test]
    fn coalesce_merges_chunks_and_updates_tools_in_place() {
        let mut t1 = mk_ev(AcpLiveEventKind::Tool, None);
        t1.tool_id = Some("tc_1".into());
        t1.tool_name = Some("read_file".into());
        t1.status = Some("running".into());
        t1.args = Some("path: state.md".into());

        let mut t2 = mk_ev(AcpLiveEventKind::Tool, None);
        t2.tool_id = Some("tc_1".into());
        t2.tool_name = Some("tc_1".into());
        t2.status = Some("completed".into());
        t2.result = Some("2.1KB".into());

        let events = vec![
            mk_ev(AcpLiveEventKind::Thought, Some("analyzing ")),
            mk_ev(AcpLiveEventKind::Thought, Some("stage...")),
            t1,
            t2,
            mk_ev(AcpLiveEventKind::Agent, Some("Hello ")),
            mk_ev(AcpLiveEventKind::Agent, Some("world!\nSecond line.")),
            mk_ev(AcpLiveEventKind::End, Some("stopReason=end_turn")),
        ];

        let blocks = coalesce_acp_events(&events);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].kind, AcpLiveEventKind::Thought);
        assert_eq!(blocks[0].text, "analyzing stage...");
        assert_eq!(blocks[1].kind, AcpLiveEventKind::Tool);
        assert_eq!(blocks[1].tool_name.as_deref(), Some("read_file"));
        assert_eq!(blocks[1].status.as_deref(), Some("completed"));
        assert_eq!(blocks[1].args.as_deref(), Some("path: state.md"));
        assert_eq!(blocks[1].result.as_deref(), Some("2.1KB"));
        assert_eq!(blocks[2].kind, AcpLiveEventKind::Agent);
        assert_eq!(blocks[2].text, "Hello world!\nSecond line.");
        assert_eq!(blocks[3].kind, AcpLiveEventKind::End);
    }

    #[test]
    fn incremental_reader_ignores_partial_trailing_line() {
        let dir = std::env::temp_dir().join(format!("orbit-acp-ev-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join(ACP_EVENTS_FILE);
        let ev1 = mk_ev(AcpLiveEventKind::Start, Some("boot"));
        let raw = format!(
            "{}\n{{\"partial\":true",
            serde_json::to_string(&ev1).unwrap()
        );
        fs::write(&p, raw).unwrap();

        let mut offset = 0u64;
        let first = read_acp_events_incremental(&p, &mut offset);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].kind, AcpLiveEventKind::Start);
        let saved_offset = offset;
        assert!(read_acp_events_incremental(&p, &mut offset).is_empty());
        assert_eq!(offset, saved_offset);

        let _ = fs::remove_dir_all(&dir);
    }
}
