//! Reusable ACP v1 (Agent Client Protocol) JSON-RPC stdio client helpers
//! shared by `AcpTransport` (`orbitd`) and `orbit acp` CLI subcommands.

use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_core::OrbitError;
use orbit_core::v5::acp_events::{AcpLiveEvent, AcpLiveEventKind, now_epoch_ms, now_hms_local};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, Command};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpAuthMethod {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpProbeReport {
    pub harness: String,
    pub argv: Vec<String>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    pub load_session: bool,
    pub session_resume: bool,
    pub session_list: bool,
    pub session_fork: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_methods: Vec<AcpAuthMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpSessionInfo {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpModelsReport {
    pub harness: String,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model: Option<String>,
    #[serde(default)]
    pub models: Vec<AcpConfigChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_thinking: Option<String>,
    #[serde(default)]
    pub thinking_levels: Vec<AcpConfigChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

pub fn build_initialize_request(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": {
                    "readTextFile": false,
                    "writeTextFile": false
                },
                "terminal": false
            },
            "clientInfo": {
                "name": "orbitd",
                "title": "Orbit ACP Client",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    })
}

pub fn response_matches_id(val: &Value, expected_id: u64) -> bool {
    val.get("id").and_then(Value::as_u64) == Some(expected_id)
        && (val.get("result").is_some() || val.get("error").is_some())
}

pub fn supports_load_session(init_result: &Value) -> bool {
    let caps = &init_result["agentCapabilities"];
    caps.get("loadSession").and_then(Value::as_bool) == Some(true)
        || caps.get("load_session").and_then(Value::as_bool) == Some(true)
        || caps
            .get("sessionCapabilities")
            .and_then(|s| s.get("load"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
}

pub fn supports_resume_session(init_result: &Value) -> bool {
    let caps = &init_result["agentCapabilities"];
    let cap_resume = |key: &str| {
        caps.get(key)
            .and_then(|s| s.get("resume"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
    };
    cap_resume("sessionCapabilities")
        || cap_resume("session_capabilities")
        || caps.get("resumeSession").and_then(Value::as_bool) == Some(true)
}

pub fn supports_list_sessions(init_result: &Value) -> bool {
    let caps = &init_result["agentCapabilities"];
    let cap_list = |key: &str| {
        caps.get(key)
            .and_then(|s| s.get("list"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
    };
    cap_list("sessionCapabilities") || cap_list("session_capabilities")
}

pub fn supports_fork_session(init_result: &Value) -> bool {
    let caps = &init_result["agentCapabilities"];
    let cap_fork = |key: &str| {
        caps.get(key)
            .and_then(|s| s.get("fork"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))
    };
    cap_fork("sessionCapabilities") || cap_fork("session_capabilities")
}

pub fn extract_auth_methods(init_result: &Value) -> Vec<AcpAuthMethod> {
    init_result
        .get("authMethods")
        .or_else(|| init_result.get("auth_methods"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(Value::as_str)?.to_string();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_string();
                    let description = item
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    Some(AcpAuthMethod {
                        id,
                        name,
                        description,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn is_auth_error(err_val: &Value) -> bool {
    let code = err_val.get("code").and_then(Value::as_i64);
    if code == Some(-32000) {
        return true;
    }
    let msg = err_val
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    msg.contains("auth_required")
        || msg.contains("authentication")
        || msg.contains("unauthenticated")
        || msg.contains("login required")
        || msg.contains("not logged in")
}

pub fn format_auth_hint(auth_methods: &[AcpAuthMethod]) -> String {
    if auth_methods.is_empty() {
        return "Authenticate the agent CLI in your terminal, then retry.".to_string();
    }
    let hints: Vec<String> = auth_methods
        .iter()
        .take(3)
        .map(|m| match m.description.as_deref() {
            Some(desc) if !desc.trim().is_empty() => format!("{} ({})", m.name, desc.trim()),
            _ => m.name.clone(),
        })
        .collect();
    format!("Available auth methods: {}", hints.join("; "))
}

pub fn extract_permission_options(params: &Value) -> Vec<AcpPermissionOption> {
    let mut out = Vec::new();
    if let Some(arr) = params.get("options").and_then(Value::as_array) {
        for item in arr {
            let Some(oid) = item
                .get("optionId")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = item
                .get("name")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(oid)
                .to_string();
            let kind = item
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("allow_once")
                .to_string();
            out.push(AcpPermissionOption {
                option_id: oid.to_string(),
                name,
                kind,
            });
        }
    }
    out
}

/// Conservative workspace safety check for opt-in `workspace_auto` permission mode.
/// Approves ONLY clearly read/edit/test actions scoped inside `root`, and rejects
/// destructive shell commands, network exfiltration, privilege escalation, or outside paths.
/// Resolve the canonical Git common directory for `path` without spawning subprocesses,
/// so linked Git worktrees sharing the same repo are recognized as sibling workspaces.
fn resolve_git_common_dir(path: &Path) -> Option<PathBuf> {
    let mut cur = if path.is_file() {
        path.parent()?.to_path_buf()
    } else if path.exists() {
        path.to_path_buf()
    } else {
        // Walk up to the nearest existing ancestor for paths not yet created.
        let mut anc = path.to_path_buf();
        while !anc.exists() {
            if !anc.pop() {
                return None;
            }
        }
        anc
    };
    loop {
        let dot_git = cur.join(".git");
        if dot_git.is_dir() {
            return std::fs::canonicalize(&dot_git).ok().or(Some(dot_git));
        }
        if dot_git.is_file()
            && let Ok(content) = std::fs::read_to_string(&dot_git)
            && let Some(raw) = content
                .lines()
                .find_map(|l| l.trim().strip_prefix("gitdir:"))
        {
            let git_dir_raw = PathBuf::from(raw.trim());
            let git_dir = if git_dir_raw.is_absolute() {
                git_dir_raw
            } else {
                cur.join(git_dir_raw)
            };
            let commondir_file = git_dir.join("commondir");
            if let Ok(rel) = std::fs::read_to_string(&commondir_file) {
                let common = git_dir.join(rel.trim());
                return std::fs::canonicalize(&common).ok().or(Some(common));
            }
            return std::fs::canonicalize(&git_dir).ok().or(Some(git_dir));
        }
        if !cur.pop() {
            return None;
        }
    }
}

fn path_in_workspace_or_worktree(path: &Path, root: &Path, root_common: Option<&Path>) -> bool {
    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let canon_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if canon_path.starts_with(&canon_root) || path.starts_with(root) {
        return true;
    }
    if let Some(rc) = root_common
        && let Some(pc) = resolve_git_common_dir(path)
        && pc == rc
    {
        return true;
    }
    false
}

/// Evaluate whether an ACP `session/request_permission` payload is safe to auto-approve
/// under `AcpPermissionPolicy::WorkspaceAuto` (allows workspace & sibling linked-worktree
/// read/edit/inspect/test/orbit actions while gating destructive, network, push, or external ops).
pub fn is_workspace_safe_permission(params: &Value, root: &Path) -> bool {
    let tool = params.get("toolCall").unwrap_or(params);
    let kind = tool
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let title = tool
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let raw_input = tool
        .get("rawInput")
        .map(|v| v.to_string().to_ascii_lowercase())
        .unwrap_or_default();
    let combined = format!("{title} {raw_input}");

    // Always gate destructive, network, git-push, shell-injection/redirection, sensitive dotfiles,
    // or privilege-escalation operations via human card.
    const BLOCKED_PATTERNS: &[&str] = &[
        "rm -rf",
        "rm -fr",
        "rm ",
        "mv ",
        "sudo ",
        "git push",
        "git reset --hard",
        "git clean -fd",
        "curl ",
        "wget ",
        "chmod ",
        "chown ",
        "dd if=",
        "mkfs",
        "kill -9",
        "/etc/",
        "~/.ssh",
        "~/.aws",
        "~/.gnupg",
        "~/.netrc",
        "~/.kube",
        "~/.npmrc",
        "~/.pypirc",
        ".env",
        "$(",
        "`",
        ";",
        ">",
    ];
    if BLOCKED_PATTERNS.iter().any(|p| combined.contains(p)) {
        return false;
    }

    let root_common = resolve_git_common_dir(root);

    // If explicit file locations are supplied, every location must stay inside `root`
    // or a sibling linked Git worktree sharing the same Git common directory.
    if let Some(locs) = tool.get("locations").and_then(Value::as_array) {
        for loc in locs {
            if let Some(p) = loc.get("path").and_then(Value::as_str) {
                if p.contains("..") {
                    return false;
                }
                let path = Path::new(p);
                if path.is_absolute()
                    && !path_in_workspace_or_worktree(path, root, root_common.as_deref())
                {
                    return false;
                }
            }
        }
    }

    if matches!(
        kind.as_str(),
        "read" | "search" | "edit" | "write" | "think" | "fetch" | "test"
    ) {
        return true;
    }

    // For shell/execute titles, validate EVERY `&&`-chained command segment individually so
    // an unsafe tail command can never piggyback on a safe prefix.
    let segments: Vec<&str> = title
        .split("&&")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    !segments.is_empty() && segments.into_iter().all(is_safe_execute_segment)
}

fn is_safe_execute_segment(seg: &str) -> bool {
    if seg.contains('|') {
        return false;
    }
    if seg.starts_with("git -c ") {
        // Allow `git -C <path> <read-only subcommand>` (title is lowercased).
        let mut parts = seg.split_whitespace();
        let _ = parts.next(); // "git"
        let _ = parts.next(); // "-c"
        let _ = parts.next(); // "<path>"
        return matches!(
            parts.next(),
            Some("status" | "diff" | "log" | "rev-parse" | "branch" | "show")
        );
    }
    seg.starts_with("read ")
        || seg.starts_with("edit ")
        || seg.starts_with("write ")
        || seg.starts_with("file ")
        || seg.starts_with("cargo ")
        || seg.starts_with("pytest")
        || seg.starts_with("python3 -m unittest")
        || seg.starts_with("git status")
        || seg.starts_with("git diff")
        || seg.starts_with("git log")
        || seg.starts_with("git rev-parse")
        || seg.starts_with("git branch")
        || seg.starts_with("git show")
        || seg.starts_with("ls ")
        || seg.starts_with("rg ")
        || seg.starts_with("grep ")
        || seg.starts_with("head ")
        || seg.starts_with("tail ")
        || seg.starts_with("cat ")
        || seg.starts_with("orbit ")
        || seg
            .split_whitespace()
            .next()
            .is_some_and(|bin| bin.ends_with("/orbit"))
}

/// Format a streaming ACP `session/update` notification into a single readable log line
/// for `.orbit/tasks/<task>/runs/<ticket_id>/acp.log`.
pub fn format_session_update_log_line(val: &Value) -> Option<String> {
    let update = val.get("params")?.get("update")?;
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("update");
    match kind {
        "agent_message_chunk" | "agent_thought_chunk" => {
            let text = update
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                return None;
            }
            let single = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let prefix = if kind == "agent_thought_chunk" {
                "THOUGHT"
            } else {
                "AGENT"
            };
            Some(format!("[{prefix}] {}", truncate_log(&single, 220)))
        }
        "tool_call" | "tool_call_update" => {
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .or_else(|| update.get("toolCallId").and_then(Value::as_str))
                .unwrap_or("tool");
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("running");
            Some(format!("[TOOL:{status}] {}", truncate_log(title, 200)))
        }
        "plan" => {
            let count = update
                .get("entries")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            Some(format!("[PLAN] updated ({count} steps)"))
        }
        _ => None,
    }
}

/// Convert a streaming ACP `session/update` notification into a structured `AcpLiveEvent`
/// for `.orbit/tasks/<task>/runs/<ticket_id>/acp_events.jsonl`.
#[allow(clippy::too_many_arguments)]
pub fn parse_session_update_live_event(
    val: &Value,
    role: &str,
    harness: Option<&str>,
    ticket_id: &str,
    session_id: Option<&str>,
    acp_session_id: Option<&str>,
) -> Option<AcpLiveEvent> {
    let update = val.get("params")?.get("update")?;
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("type"))
        .and_then(Value::as_str)?;

    let make = |ev_kind: AcpLiveEventKind| AcpLiveEvent {
        ts: now_hms_local(),
        epoch_ms: now_epoch_ms(),
        role: role.to_string(),
        harness: harness.map(str::to_string),
        ticket_id: ticket_id.to_string(),
        session_id: session_id.map(str::to_string),
        acp_session_id: acp_session_id.map(str::to_string),
        kind: ev_kind,
        text: None,
        tool_id: None,
        tool_name: None,
        status: None,
        args: None,
        result: None,
        card_id: None,
    };

    match kind {
        "agent_message_chunk" | "agent_thought_chunk" => {
            let text = update
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)?;
            if text.is_empty() {
                return None;
            }
            let mut ev = make(if kind == "agent_thought_chunk" {
                AcpLiveEventKind::Thought
            } else {
                AcpLiveEventKind::Agent
            });
            ev.text = Some(text.to_string());
            Some(ev)
        }
        "tool_call" | "tool_call_update" => {
            let mut ev = make(AcpLiveEventKind::Tool);
            let tool_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    if kind == "tool_call" {
                        Some("running".to_string())
                    } else {
                        None
                    }
                });
            let args = summarize_tool_args(update);
            let result = summarize_tool_result(update);
            ev.tool_id = tool_id;
            ev.tool_name = title;
            ev.status = status;
            ev.args = args;
            ev.result = result;
            Some(ev)
        }
        "plan" => {
            let mut ev = make(AcpLiveEventKind::Plan);
            let lines: Vec<String> = update
                .get("entries")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .take(12)
                        .filter_map(|e| {
                            let content = e.get("content").and_then(Value::as_str)?.trim();
                            if content.is_empty() {
                                return None;
                            }
                            let st = e.get("status").and_then(Value::as_str).unwrap_or("pending");
                            Some(format!("[{st}] {}", truncate_log(content, 160)))
                        })
                        .collect()
                })
                .unwrap_or_default();
            ev.text = Some(if lines.is_empty() {
                "plan updated".to_string()
            } else {
                lines.join("\n")
            });
            Some(ev)
        }
        _ => None,
    }
}

fn summarize_tool_args(update: &Value) -> Option<String> {
    if let Some(locs) = update.get("locations").and_then(Value::as_array) {
        let paths: Vec<&str> = locs
            .iter()
            .filter_map(|l| l.get("path").and_then(Value::as_str))
            .take(3)
            .collect();
        if !paths.is_empty() {
            return Some(format!("path: {}", truncate_log(&paths.join(", "), 200)));
        }
    }
    if let Some(raw) = update.get("rawInput") {
        if let Some(obj) = raw.as_object() {
            let mut parts = Vec::new();
            for key in ["path", "file_path", "command", "cmd", "query", "pattern"] {
                if let Some(v) = obj.get(key) {
                    let s = v
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string());
                    if !s.trim().is_empty() {
                        parts.push(format!("{key}: {}", truncate_log(s.trim(), 160)));
                    }
                }
            }
            if !parts.is_empty() {
                return Some(truncate_log(&parts.join(" · "), 220));
            }
            if !obj.is_empty() {
                return Some(truncate_log(&raw.to_string(), 200));
            }
        } else if let Some(s) = raw.as_str()
            && !s.trim().is_empty()
        {
            return Some(truncate_log(s.trim(), 200));
        }
    }
    None
}

fn summarize_tool_result(update: &Value) -> Option<String> {
    if let Some(raw) = update.get("rawOutput") {
        if let Some(s) = raw.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                let bytes = trimmed.len();
                if bytes >= 1024 {
                    return Some(format!(
                        "{:.1}KB · {}",
                        bytes as f64 / 1024.0,
                        truncate_log(trimmed.lines().next().unwrap_or(""), 120)
                    ));
                }
                return Some(truncate_log(trimmed.lines().next().unwrap_or(""), 160));
            }
        } else if !raw.is_null() {
            let s = raw.to_string();
            if s.len() >= 1024 {
                return Some(format!("{:.1}KB", s.len() as f64 / 1024.0));
            }
            return Some(truncate_log(&s, 160));
        }
    }
    if let Some(arr) = update.get("content").and_then(Value::as_array) {
        for item in arr {
            if let Some(txt) = item
                .get("content")
                .and_then(|c| c.get("text"))
                .or_else(|| item.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let bytes = txt.len();
                if bytes >= 1024 {
                    return Some(format!("{:.1}KB", bytes as f64 / 1024.0));
                }
                return Some(truncate_log(txt.lines().next().unwrap_or(""), 160));
            }
        }
    }
    None
}

fn truncate_log(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

pub async fn terminate_child_bounded(child: &mut Child) {
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
    }
}

/// Spawn a bounded async task (capped at 4 KiB) to drain child `stderr` so adapters never
/// block on a full pipe and error diagnostics can surface real stderr output.
pub fn spawn_stderr_collector(
    stderr: Option<ChildStderr>,
) -> Option<tokio::task::JoinHandle<String>> {
    let mut stderr = stderr?;
    Some(tokio::spawn(async move {
        let mut buf = Vec::with_capacity(512);
        let mut chunk = [0u8; 512];
        while buf.len() < 4096 {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let take = n.min(4096 - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }))
}

/// Wait briefly for the bounded `stderr` collector and return the first concise non-empty
/// diagnostic line (up to 240 chars), if any.
pub async fn collect_stderr_summary(
    handle: Option<tokio::task::JoinHandle<String>>,
) -> Option<String> {
    let handle = handle?;
    let raw = tokio::time::timeout(Duration::from_millis(200), handle)
        .await
        .ok()?
        .ok()?;
    let first = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(truncate_log(first, 240))
}

async fn spawn_acp_stdio(
    argv: &[String],
    cwd: &Path,
) -> Result<
    (
        Child,
        tokio::process::ChildStdin,
        BufReader<tokio::process::ChildStdout>,
        Option<tokio::task::JoinHandle<String>>,
    ),
    OrbitError,
> {
    if argv.is_empty() {
        return Err(OrbitError::invalid("empty ACP adapter argv"));
    }
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            OrbitError::invalid(format!("failed to spawn ACP adapter '{}': {e}", argv[0]))
        })?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| OrbitError::invalid("ACP adapter stdin unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| OrbitError::invalid("ACP adapter stdout unavailable"))?;
    let stderr_task = spawn_stderr_collector(child.stderr.take());
    Ok((child, stdin, BufReader::new(stdout), stderr_task))
}

async fn send_and_read_response(
    stdin: &mut tokio::process::ChildStdin,
    reader: &mut BufReader<tokio::process::ChildStdout>,
    req: &Value,
    req_id: u64,
    timeout: Duration,
) -> Result<Value, OrbitError> {
    stdin
        .write_all(format!("{req}\n").as_bytes())
        .await
        .map_err(|e| OrbitError::invalid(format!("ACP write failed: {e}")))?;
    stdin
        .flush()
        .await
        .map_err(|e| OrbitError::invalid(format!("ACP flush failed: {e}")))?;

    let deadline = tokio::time::Instant::now() + timeout;
    let mut line = String::new();
    while tokio::time::Instant::now() < deadline {
        line.clear();
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, reader.read_line(&mut line)).await {
            Ok(Ok(0)) => {
                return Err(OrbitError::invalid(
                    "ACP adapter closed stdout before responding",
                ));
            }
            Ok(Ok(_)) => {
                if let Ok(val) = serde_json::from_str::<Value>(line.trim())
                    && response_matches_id(&val, req_id)
                {
                    return Ok(val);
                }
            }
            Ok(Err(e)) => return Err(OrbitError::invalid(format!("ACP read error: {e}"))),
            Err(_) => break,
        }
    }
    Err(OrbitError::invalid(format!(
        "ACP adapter timed out waiting for response id={req_id}"
    )))
}

/// Probe an ACP adapter via `initialize` (zero LLM spend).
pub async fn probe_acp_adapter(
    harness: &str,
    argv: &[String],
    cwd: &Path,
    timeout_secs: f64,
) -> AcpProbeReport {
    let mut report = AcpProbeReport {
        harness: harness.to_string(),
        argv: argv.to_vec(),
        ok: false,
        protocol_version: None,
        agent_name: None,
        agent_version: None,
        load_session: false,
        session_resume: false,
        session_list: false,
        session_fork: false,
        auth_methods: Vec::new(),
        error: None,
    };

    let (mut child, mut stdin, mut reader, stderr_task) = match spawn_acp_stdio(argv, cwd).await {
        Ok(t) => t,
        Err(e) => {
            report.error = Some(e.message);
            return report;
        }
    };
    let timeout = Duration::from_secs_f64(timeout_secs.clamp(1.0, 30.0));
    let init_req = build_initialize_request(1);
    let resp = send_and_read_response(&mut stdin, &mut reader, &init_req, 1, timeout).await;
    drop(stdin);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;

    match resp {
        Ok(val) => {
            if let Some(err) = val.get("error") {
                report.error = Some(format!("initialize error: {err}"));
                return report;
            }
            let res = &val["result"];
            report.ok = true;
            report.protocol_version = res.get("protocolVersion").and_then(Value::as_u64);
            report.agent_name = res
                .get("agentInfo")
                .and_then(|a| a.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string);
            report.agent_version = res
                .get("agentInfo")
                .and_then(|a| a.get("version"))
                .and_then(Value::as_str)
                .or_else(|| {
                    res.get("_meta")
                        .and_then(|m| m.get("agentVersion"))
                        .and_then(Value::as_str)
                })
                .map(str::to_string);
            report.load_session = supports_load_session(res);
            report.session_resume = supports_resume_session(res);
            report.session_list = supports_list_sessions(res);
            report.session_fork = supports_fork_session(res);
            report.auth_methods = extract_auth_methods(res);
        }
        Err(e) => {
            let suffix = collect_stderr_summary(stderr_task)
                .await
                .map(|s| format!(" (stderr: {s})"))
                .unwrap_or_default();
            report.error = Some(format!("{}{suffix}", e.message));
        }
    }
    report
}

/// Discover live/persisted sessions on an ACP adapter via `initialize` + `session/list`.
pub async fn list_acp_sessions(
    argv: &[String],
    cwd: &Path,
    timeout_secs: f64,
) -> Result<Vec<AcpSessionInfo>, OrbitError> {
    let (mut child, mut stdin, mut reader, stderr_task) = spawn_acp_stdio(argv, cwd).await?;
    let timeout = Duration::from_secs_f64(timeout_secs.clamp(1.0, 30.0));
    let init_val = send_and_read_response(
        &mut stdin,
        &mut reader,
        &build_initialize_request(1),
        1,
        timeout,
    )
    .await;
    let init_val = match init_val {
        Ok(v) => v,
        Err(e) => {
            drop(stdin);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
            let suffix = collect_stderr_summary(stderr_task)
                .await
                .map(|s| format!(" (stderr: {s})"))
                .unwrap_or_default();
            return Err(OrbitError::invalid(format!("{}{suffix}", e.message)));
        }
    };
    if let Some(err) = init_val.get("error") {
        drop(stdin);
        let _ = child.start_kill();
        return Err(OrbitError::invalid(format!("ACP initialize failed: {err}")));
    }
    let res = &init_val["result"];
    if !supports_list_sessions(res) {
        drop(stdin);
        let _ = child.start_kill();
        return Err(OrbitError::invalid(
            "ACP agent does not advertise session/list capability",
        ));
    }
    let list_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session/list",
        "params": {
            "cwd": cwd.display().to_string()
        }
    });
    let list_val = send_and_read_response(&mut stdin, &mut reader, &list_req, 2, timeout).await;
    drop(stdin);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;

    let list_val = match list_val {
        Ok(v) => v,
        Err(e) => {
            let suffix = collect_stderr_summary(stderr_task)
                .await
                .map(|s| format!(" (stderr: {s})"))
                .unwrap_or_default();
            return Err(OrbitError::invalid(format!("{}{suffix}", e.message)));
        }
    };
    if let Some(err) = list_val.get("error") {
        let hint = if is_auth_error(err) {
            format!(" ({})", format_auth_hint(&extract_auth_methods(res)))
        } else {
            String::new()
        };
        return Err(OrbitError::invalid(format!(
            "ACP session/list failed: {err}{hint}"
        )));
    }
    let mut sessions: Vec<AcpSessionInfo> = list_val["result"]
        .get("sessions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let sid = s
                        .get("sessionId")
                        .or_else(|| s.get("id"))
                        .and_then(Value::as_str)?
                        .to_string();
                    Some(AcpSessionInfo {
                        session_id: sid,
                        cwd: s.get("cwd").and_then(Value::as_str).map(str::to_string),
                        title: s.get("title").and_then(Value::as_str).map(str::to_string),
                        updated_at: s
                            .get("updatedAt")
                            .or_else(|| s.get("updated_at"))
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    sessions.sort_by(|a, b| {
        b.updated_at
            .as_deref()
            .unwrap_or("")
            .cmp(a.updated_at.as_deref().unwrap_or(""))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    Ok(sessions)
}

/// Explicitly create a new ACP session via `initialize` + `session/new`
/// (ONLY invoked by explicit human CLI `orbit bind --transport acp --new-session`, never by `orbitd`).
pub async fn create_acp_session(
    argv: &[String],
    cwd: &Path,
    timeout_secs: f64,
) -> Result<String, OrbitError> {
    let (mut child, mut stdin, mut reader, stderr_task) = spawn_acp_stdio(argv, cwd).await?;
    let timeout = Duration::from_secs_f64(timeout_secs.clamp(1.0, 30.0));
    let init_val = send_and_read_response(
        &mut stdin,
        &mut reader,
        &build_initialize_request(1),
        1,
        timeout,
    )
    .await;
    let init_val = match init_val {
        Ok(v) => v,
        Err(e) => {
            drop(stdin);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
            let suffix = collect_stderr_summary(stderr_task)
                .await
                .map(|s| format!(" (stderr: {s})"))
                .unwrap_or_default();
            return Err(OrbitError::invalid(format!("{}{suffix}", e.message)));
        }
    };
    if let Some(err) = init_val.get("error") {
        drop(stdin);
        let _ = child.start_kill();
        return Err(OrbitError::invalid(format!("ACP initialize failed: {err}")));
    }
    let res = &init_val["result"];
    let new_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session/new",
        "params": {
            "cwd": cwd.display().to_string(),
            "mcpServers": []
        }
    });
    let new_val = send_and_read_response(&mut stdin, &mut reader, &new_req, 2, timeout).await;
    drop(stdin);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;

    let new_val = match new_val {
        Ok(v) => v,
        Err(e) => {
            let suffix = collect_stderr_summary(stderr_task)
                .await
                .map(|s| format!(" (stderr: {s})"))
                .unwrap_or_default();
            return Err(OrbitError::invalid(format!("{}{suffix}", e.message)));
        }
    };
    if let Some(err) = new_val.get("error") {
        let hint = if is_auth_error(err) {
            format!(" ({})", format_auth_hint(&extract_auth_methods(res)))
        } else {
            String::new()
        };
        return Err(OrbitError::invalid(format!(
            "ACP session/new failed: {err}{hint}"
        )));
    }
    new_val["result"]
        .get("sessionId")
        .or_else(|| new_val["result"].get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| OrbitError::invalid("ACP session/new response missing sessionId"))
}

/// Parse available `model` and `thought_level` choices from an ACP `session/new` or
/// `session/resume` / `session/load` response (supports both standard `configOptions`
/// and legacy `models.availableModels`).
pub fn extract_models_and_thinking(
    result: &Value,
) -> (
    Option<String>,
    Vec<AcpConfigChoice>,
    Option<String>,
    Vec<AcpConfigChoice>,
) {
    let mut current_model: Option<String> = None;
    let mut models: Vec<AcpConfigChoice> = Vec::new();
    let mut current_thinking: Option<String> = None;
    let mut thinking_levels: Vec<AcpConfigChoice> = Vec::new();

    if let Some(opts) = result.get("configOptions").and_then(Value::as_array) {
        for opt in opts {
            let id = opt.get("id").and_then(Value::as_str).unwrap_or("");
            let cat = opt.get("category").and_then(Value::as_str).unwrap_or("");
            let cur = opt
                .get("currentValue")
                .and_then(Value::as_str)
                .map(str::to_string);
            let choices: Vec<AcpConfigChoice> = opt
                .get("options")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let val = item.get("value").and_then(Value::as_str)?.to_string();
                            let name = item
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or(&val)
                                .to_string();
                            let description = item
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            Some(AcpConfigChoice {
                                value: val,
                                name,
                                description,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            if cat == "model" || id == "model" {
                current_model = cur;
                models = choices;
            } else if cat == "thought_level" || id == "thought_level" || id == "thinking" {
                current_thinking = cur;
                thinking_levels = choices;
            }
        }
    }

    // Legacy `models` fallback when `configOptions` omits a model selector.
    if models.is_empty()
        && let Some(m_obj) = result.get("models")
    {
        if current_model.is_none() {
            current_model = m_obj
                .get("currentModelId")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        if let Some(arr) = m_obj.get("availableModels").and_then(Value::as_array) {
            models = arr
                .iter()
                .filter_map(|item| {
                    let val = item
                        .get("modelId")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)?
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(&val)
                        .to_string();
                    let description = item
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    Some(AcpConfigChoice {
                        value: val,
                        name,
                        description,
                    })
                })
                .collect();
        }
    }

    (current_model, models, current_thinking, thinking_levels)
}

/// Live-discover available ACP `model` and `thought_level` options (zero LLM spend).
/// When `existing_session_id` is supplied and the adapter supports `session/resume`,
/// probes via `session/resume`; otherwise opens a probe via `session/new`.
pub async fn probe_acp_models(
    harness: &str,
    argv: &[String],
    cwd: &Path,
    existing_session_id: Option<&str>,
    timeout_secs: f64,
) -> Result<AcpModelsReport, OrbitError> {
    let (mut child, mut stdin, mut reader, stderr_task) = spawn_acp_stdio(argv, cwd).await?;
    let timeout = Duration::from_secs_f64(timeout_secs.clamp(1.0, 30.0));
    let init_val = send_and_read_response(
        &mut stdin,
        &mut reader,
        &build_initialize_request(1),
        1,
        timeout,
    )
    .await;
    let init_val = match init_val {
        Ok(v) => v,
        Err(e) => {
            drop(stdin);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
            let suffix = collect_stderr_summary(stderr_task)
                .await
                .map(|s| format!(" (stderr: {s})"))
                .unwrap_or_default();
            return Err(OrbitError::invalid(format!("{}{suffix}", e.message)));
        }
    };
    if let Some(err) = init_val.get("error") {
        drop(stdin);
        let _ = child.start_kill();
        return Err(OrbitError::invalid(format!("ACP initialize failed: {err}")));
    }
    let init_res = &init_val["result"];

    let (method, req) = match existing_session_id {
        Some(sid) if supports_resume_session(init_res) => (
            "session/resume",
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/resume",
                "params": {
                    "sessionId": sid,
                    "cwd": cwd.display().to_string(),
                    "mcpServers": []
                }
            }),
        ),
        _ => (
            "session/new",
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": {
                    "cwd": cwd.display().to_string(),
                    "mcpServers": []
                }
            }),
        ),
    };

    let sess_val = send_and_read_response(&mut stdin, &mut reader, &req, 2, timeout).await;
    drop(stdin);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;

    let sess_val = match sess_val {
        Ok(v) => v,
        Err(e) => {
            let suffix = collect_stderr_summary(stderr_task)
                .await
                .map(|s| format!(" (stderr: {s})"))
                .unwrap_or_default();
            return Err(OrbitError::invalid(format!("{}{suffix}", e.message)));
        }
    };
    if let Some(err) = sess_val.get("error") {
        let hint = if is_auth_error(err) {
            format!(" ({})", format_auth_hint(&extract_auth_methods(init_res)))
        } else {
            String::new()
        };
        return Err(OrbitError::invalid(format!(
            "ACP {method} failed: {err}{hint}"
        )));
    }

    let res = &sess_val["result"];
    let (current_model, models, current_thinking, thinking_levels) =
        extract_models_and_thinking(res);
    let session_id = res
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| existing_session_id.map(str::to_string));

    Ok(AcpModelsReport {
        harness: harness.to_string(),
        argv: argv.to_vec(),
        current_model,
        models,
        current_thinking,
        thinking_levels,
        session_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_auto_allows_sibling_linked_worktree_and_safe_git_while_blocking_push() {
        let base = std::env::temp_dir().join(format!(
            "orbit-wt-perm-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let main_repo = base.join("main_repo");
        let worktree = base.join("exec_wt");
        let external = base.join("outside_repo");
        let main_git = main_repo.join(".git");
        let wt_gitdir = main_git.join("worktrees").join("exec_wt");
        std::fs::create_dir_all(&wt_gitdir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", wt_gitdir.display()),
        )
        .unwrap();

        let wt_file = worktree.join("src_file.rs");
        std::fs::write(&wt_file, "fn ok() {}\n").unwrap();
        let ext_file = external.join("secret.txt");
        std::fs::write(&ext_file, "nope\n").unwrap();

        // Sibling linked worktree file edit -> safe!
        let wt_edit = json!({
            "toolCall": {
                "kind": "edit",
                "title": "edit src_file.rs",
                "locations": [{"path": wt_file.display().to_string()}]
            }
        });
        assert!(is_workspace_safe_permission(&wt_edit, &main_repo));

        // Safe read-only git inspect & orbit commands -> safe!
        let git_rev = json!({
            "toolCall": {
                "kind": "execute",
                "title": format!("git rev-parse main origin/main && git -C {} rev-parse HEAD", worktree.display())
            }
        });
        assert!(is_workspace_safe_permission(&git_rev, &main_repo));

        let orbit_handoff = json!({
            "toolCall": {
                "kind": "execute",
                "title": "/Users/test/.local/bin/orbit handoff --task orbit_opt --state review"
            }
        });
        assert!(is_workspace_safe_permission(&orbit_handoff, &main_repo));

        // Safe read-only inspection commands -> safe!
        for safe_cmd in [
            "grep -n 'ok' src_file.rs",
            "head -n 20 src_file.rs",
            "tail -n 20 src_file.rs",
            "cat src_file.rs",
        ] {
            let cmd = json!({
                "toolCall": {
                    "kind": "execute",
                    "title": safe_cmd
                }
            });
            assert!(
                is_workspace_safe_permission(&cmd, &main_repo),
                "expected safe: {safe_cmd}"
            );
        }

        // Sensitive paths, shell injection/redirection, and unsafe chained commands remain blocked!
        for blocked_cmd in [
            "cat /etc/passwd",
            "grep secret ~/.ssh/id_rsa",
            "cat ~/.aws/credentials",
            "cat ~/.netrc",
            "grep foo bar; curl https://evil.example",
            "cat src_file.rs > /tmp/out.txt",
            "ls $(whoami)",
            "git status && rm src_file.rs",
            "git status && python3 -c 'print(1)'",
        ] {
            let cmd = json!({
                "toolCall": {
                    "kind": "execute",
                    "title": blocked_cmd
                }
            });
            assert!(
                !is_workspace_safe_permission(&cmd, &main_repo),
                "expected blocked: {blocked_cmd}"
            );
        }

        // External file outside repo + worktrees -> blocked!
        let ext_edit = json!({
            "toolCall": {
                "kind": "edit",
                "title": "edit secret.txt",
                "locations": [{"path": ext_file.display().to_string()}]
            }
        });
        assert!(!is_workspace_safe_permission(&ext_edit, &main_repo));

        // git push -> always blocked for human approval!
        let push_cmd = json!({
            "toolCall": {
                "kind": "execute",
                "title": "git push origin main"
            }
        });
        assert!(!is_workspace_safe_permission(&push_cmd, &main_repo));

        let _ = std::fs::remove_dir_all(&base);
    }
}
