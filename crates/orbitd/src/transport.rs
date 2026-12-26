//! 3-Tier `WakeTransport` abstraction and concrete implementations:
//! - Tier 1A: `PiRpcTransport` (NDJSON RPC waiting on `agent_settled`)
//! - Tier 1B: `AcpTransport` (capability-detected JSON-RPC `initialize` -> `session/prompt`)
//! - Tier 2A: `TmuxPaneTransport` (`tmux capture-pane` + `OSC 7501`/`7577` + `draft_wait`)
//! - Tier 2B: `OrbitPtyTransport` + `PtySession` (`portable-pty` strictly in `orbitd`)
//! - Tier 3:  `ColdResumeTransport` (bounded by `restart_limit`) & `ExternalCardTransport`

use std::collections::BTreeMap;
use std::future::Future;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, STANDARD_NO_PAD};

use orbit_core::OrbitError;
use orbit_core::install::resolve_acp_profile;
use orbit_core::storage::{JsonlDirStorage, OpenCardRequest, OpenMode, Storage};
use orbit_core::v5::acp_catalog::{find_acp_harness, resolve_acp_command};
use orbit_core::v5::acp_events::{
    AcpLiveEvent, AcpLiveEventKind, append_acp_live_event, now_epoch_ms, now_hms_local,
};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::schema::{
    AcpPermissionPolicy, CardOption, CardStatus, DecisionCardKind, InboxMessage,
};
use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::acp_client::{
    build_initialize_request, collect_stderr_summary, extract_auth_methods,
    extract_permission_options, format_auth_hint, format_session_update_log_line, is_auth_error,
    is_workspace_safe_permission, parse_session_update_live_event, response_matches_id,
    spawn_stderr_collector, supports_load_session, supports_resume_session,
    terminate_child_bounded,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub const OSC_7501_MAX_SEQ_BYTES: usize = 4096;
pub const OSC_7501_MAX_RECORDS: usize = 256;
pub const OSC_7501_CAPABILITY_REPLY: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Osc7501State {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Clear,
}

impl Osc7501State {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "idle" => Some(Self::Idle),
            "working" => Some(Self::Working),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "error" => Some(Self::Error),
            "clear" => Some(Self::Clear),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Osc7501BlockedKind {
    Permission,
    Question,
    Auth,
}

impl Osc7501BlockedKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "permission" => Some(Self::Permission),
            "question" => Some(Self::Question),
            "auth" => Some(Self::Auth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Osc7501Record {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Osc7501State>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Osc7501BlockedKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OscPromptState {
    pub ready: bool,
    pub saw_ready_signal: bool,
    pub draft_non_empty: bool,
    pub last_osc_code: Option<u16>,
    pub raw_markers: Vec<String>,
    #[serde(default)]
    pub capability_query_seen: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub records: BTreeMap<String, Osc7501Record>,
}

impl OscPromptState {
    /// Returns true if any active OSC 7501 rev 0.4 record reports `working` or `blocked`,
    /// or a legacy/OSC 7577 signal explicitly marked the prompt busy.
    pub fn is_busy_or_blocked(&self) -> bool {
        let rev04_busy = self.records.values().any(|rec| {
            matches!(
                rec.state,
                Some(Osc7501State::Working | Osc7501State::Blocked)
            )
        });
        rev04_busy || (self.saw_ready_signal && !self.ready)
    }

    /// Return the highest-priority active OSC 7501 rev 0.4 record (`blocked > working > error > done > idle`).
    pub fn primary_status(&self) -> Option<&Osc7501Record> {
        let rank = |s: Option<Osc7501State>| match s {
            Some(Osc7501State::Blocked) => 5,
            Some(Osc7501State::Working) => 4,
            Some(Osc7501State::Error) => 3,
            Some(Osc7501State::Done) => 2,
            Some(Osc7501State::Idle) => 1,
            _ => 0,
        };
        self.records
            .values()
            .max_by_key(|rec| (rank(rec.state), rec.id.as_str()))
    }

    /// Mandatory OSC 7501 rev 0.4 capability query response to write back to PTY stdin
    /// whenever a harness (e.g. Pi 1.1+ or Claude Code 2.1.295+) probes `OSC 7501 ; ? ST`.
    pub fn capability_reply() -> &'static str {
        OSC_7501_CAPABILITY_REPLY
    }

    fn sync_ready_from_records(&mut self) {
        if self.records.is_empty() {
            return;
        }
        let any_busy = self
            .records
            .values()
            .any(|r| matches!(r.state, Some(Osc7501State::Working | Osc7501State::Blocked)));
        let any_settled = self.records.values().any(|r| {
            matches!(
                r.state,
                Some(Osc7501State::Idle | Osc7501State::Done | Osc7501State::Error)
            )
        });
        if any_busy {
            self.saw_ready_signal = true;
            self.ready = false;
        } else if any_settled {
            self.saw_ready_signal = true;
            self.ready = true;
        }
    }
}

fn decode_osc7501_base64(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > OSC_7501_MAX_SEQ_BYTES {
        return None;
    }
    let bytes = BASE64_STANDARD
        .decode(trimmed)
        .or_else(|_| STANDARD_NO_PAD.decode(trimmed))
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn is_osc7501_rev04_payload(rest: &str) -> bool {
    let trimmed = rest.trim();
    if trimmed == "?" {
        return true;
    }
    trimmed.split(':').any(|pair| {
        if let Some((k, _)) = pair.split_once('=') {
            matches!(
                k.trim().to_ascii_lowercase().as_str(),
                "state" | "app" | "id" | "kind" | "msg" | "title"
            )
        } else {
            false
        }
    })
}

fn apply_osc7501_rev04(state: &mut OscPromptState, rest: &str) {
    let trimmed = rest.trim();
    if trimmed == "?" {
        state.capability_query_seen = true;
        return;
    }

    let mut parsed_state: Option<Osc7501State> = None;
    let mut app: Option<String> = None;
    let mut id: Option<String> = None;
    let mut kind: Option<Osc7501BlockedKind> = None;
    let mut msg: Option<String> = None;
    let mut title: Option<String> = None;

    for part in trimmed.split(':') {
        let Some((raw_k, raw_v)) = part.split_once('=') else {
            continue;
        };
        let key = raw_k.trim().to_ascii_lowercase();
        let val = raw_v.trim();
        match key.as_str() {
            "state" => {
                parsed_state = Osc7501State::parse(val);
            }
            "app" if !val.is_empty() => {
                app = Some(val.to_string());
            }
            "id" if !val.is_empty() => {
                id = Some(val.to_string());
            }
            "kind" => {
                kind = Osc7501BlockedKind::parse(val);
            }
            "msg" => {
                msg = decode_osc7501_base64(val);
            }
            "title" => {
                title = decode_osc7501_base64(val);
            }
            _ => {}
        }
    }

    let Some(st) = parsed_state else {
        return;
    };

    if st == Osc7501State::Clear {
        match (id.as_deref(), app.as_deref()) {
            (Some(k), _) => {
                state.records.remove(k);
            }
            (None, Some(a)) => {
                state.records.remove(a);
                state.records.retain(|_, r| r.app.as_deref() != Some(a));
            }
            (None, None) => {
                state.records.clear();
            }
        }
        if state.records.is_empty() {
            state.saw_ready_signal = false;
            state.ready = false;
        } else {
            state.sync_ready_from_records();
        }
        return;
    }

    let rec_key = id
        .clone()
        .or_else(|| app.clone())
        .unwrap_or_else(|| "default".to_string());

    if !state.records.contains_key(&rec_key) && state.records.len() >= OSC_7501_MAX_RECORDS {
        return;
    }

    let entry = state
        .records
        .entry(rec_key.clone())
        .or_insert_with(|| Osc7501Record {
            id: rec_key,
            ..Osc7501Record::default()
        });
    entry.state = Some(st);
    if let Some(a) = app {
        entry.app = Some(a);
    }
    entry.kind = if st == Osc7501State::Blocked {
        kind
    } else {
        None
    };
    if msg.is_some() {
        entry.msg = msg;
    }
    if title.is_some() {
        entry.title = title;
    }
    state.sync_ready_from_records();
}

/// Parse **OSC 7501 Program Status Protocol rev 0.4**, legacy `v0.3.3` OSC 7501 tokens,
/// `OSC 7577` prompt/draft telemetry markers, and `OSC 133;A` shell-prompt resets from a stream.
///
/// Supported OSC payloads (terminated by BEL `\x07` or ST `\x1b\\`, dropped if `> 4096` bytes):
/// - Capability query: `\x1b]7501;?\x1b\\`
/// - OSC 7501 rev 0.4: `\x1b]7501;state=working:app=pi:id=task/sub:msg=<base64>\x1b\\`
/// - Legacy OSC 7501: `\x1b]7501;idle\x07`, `\x1b]7501;ready;draft=0\x07`, `\x1b]7501;busy\x07`
/// - OSC 7577: `\x1b]7577;prompt;draft=1\x07`, `\x1b]7577;draft=hello\x07`, `\x1b]7577;draft=0\x07`
/// - OSC 133;A: clears transient `working`/`blocked`/`idle` records (retaining `done`/`error`).
pub fn parse_osc_prompt_state(stream: &str) -> OscPromptState {
    let mut state = OscPromptState::default();
    let bytes = stream.as_bytes();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == 0x1b && bytes[i + 1] == b']' {
            let start = i + 2;
            let mut end = start;
            let mut next_i = bytes.len();
            let mut terminated = false;
            while end < bytes.len() {
                if bytes[end] == 0x07 {
                    next_i = end + 1;
                    terminated = true;
                    break;
                }
                if bytes[end] == 0x1b && end + 1 < bytes.len() && bytes[end + 1] == b'\\' {
                    next_i = end + 2;
                    terminated = true;
                    break;
                }
                end += 1;
            }
            if terminated && end > start && (end - start) <= OSC_7501_MAX_SEQ_BYTES {
                let body = &stream[start..end];
                if let Some((code_str, rest)) = body.split_once(';')
                    && let Ok(code) = code_str.parse::<u16>()
                {
                    match code {
                        7501 => {
                            state.last_osc_code = Some(7501);
                            state.raw_markers.push(format!("7501;{rest}"));
                            if is_osc7501_rev04_payload(rest) {
                                apply_osc7501_rev04(&mut state, rest);
                            } else {
                                parse_legacy_osc_tokens(&mut state, rest);
                            }
                        }
                        7577 => {
                            state.last_osc_code = Some(7577);
                            state.raw_markers.push(format!("7577;{rest}"));
                            parse_legacy_osc_tokens(&mut state, rest);
                        }
                        133 => {
                            // Shell prompt start (OSC 133;A): clear transient working/blocked/idle
                            // records while keeping done/error visible until human keypress.
                            let trimmed = rest.trim();
                            if trimmed == "A" || trimmed.starts_with("A;") {
                                state.records.retain(|_, r| {
                                    matches!(
                                        r.state,
                                        Some(Osc7501State::Done | Osc7501State::Error)
                                    )
                                });
                                if state.records.is_empty() {
                                    state.saw_ready_signal = true;
                                    state.ready = true;
                                } else {
                                    state.sync_ready_from_records();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            i = next_i;
            continue;
        }
        i += 1;
    }
    state
}

fn parse_legacy_osc_tokens(state: &mut OscPromptState, rest: &str) {
    for token in rest.split([';', ',', ' ']) {
        let tok = token.trim();
        if tok.is_empty() {
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "idle" | "ready" | "prompt" | "settled" => {
                state.ready = true;
                state.saw_ready_signal = true;
            }
            "busy" | "running" | "streaming" => {
                state.ready = false;
                state.saw_ready_signal = true;
            }
            "draft=0" | "draft=false" | "draft=empty" | "draft=" => {
                state.draft_non_empty = false;
            }
            "draft=1" | "draft=true" | "draft=dirty" => {
                state.draft_non_empty = true;
            }
            _ if lower.starts_with("draft=") => {
                let val = &tok[6..];
                state.draft_non_empty = !val.trim().is_empty();
            }
            _ => {}
        }
    }
}

/// Strip ANSI CSI/OSC escape sequences and check whether the visible prompt line
/// (including prompts placed above TUI status footers such as `agy`/`pi`) contains
/// unsent human draft text (Tier 2 `draft_wait` safety check).
pub fn has_unsent_draft(pane_text: &str) -> bool {
    let cleaned = strip_ansi_sequences(pane_text);
    for line in cleaned
        .lines()
        .rev()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .take(8)
    {
        let trimmed = line.trim_start();
        if is_tui_footer_chrome(trimmed) {
            continue;
        }
        for prefix in ["> ", "❯ ", "$ ", "pi> ", "orbit> ", "codex> ", "claude> "] {
            if let Some(after) = trimmed.strip_prefix(prefix) {
                return !after.trim().is_empty();
            }
        }
        if matches!(trimmed, ">" | "❯" | "$") {
            return false;
        }
        // Reached non-footer, non-prompt output line — stop scanning upward.
        break;
    }
    false
}

/// Detect active TUI footer busy indicators (e.g., `agy` `╭─ ⚙ WORKING`).
fn has_tui_busy_footer(pane_text: &str) -> bool {
    let cleaned = strip_ansi_sequences(pane_text);
    cleaned
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(4)
        .any(|line| line.contains("⚙ WORKING") || line.contains("Running command..."))
}

fn is_tui_footer_chrome(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    let first = trimmed.chars().next().unwrap_or(' ');
    if matches!(first, '─' | '━' | '═' | '╭' | '╰' | '│' | '├' | '└') {
        return true;
    }
    trimmed.starts_with("ctx ")
}

/// Collapse whitespace/newlines and truncate safely on UTF-8 char boundaries so
/// terminal wake injections stay single-line and well below OS PTY input buffer limits.
pub fn truncate_single_line(raw: &str, max_chars: usize) -> String {
    let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max_chars {
        return compact;
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = compact.chars().take(keep).collect();
    out.push_str("...");
    out
}

/// Build a compact, bounded single-line wake prompt pointing the target role to `state.md`.
pub fn build_wake_prompt(
    task_id: &str,
    role: &str,
    from_actor: &str,
    summary: &str,
    board_revision: &str,
) -> String {
    let rev_short: String = board_revision.chars().take(8).collect();
    let rev_tag = if rev_short.is_empty() {
        String::new()
    } else {
        format!(" (rev {rev_short})")
    };
    let short_summary = truncate_single_line(summary, 120);
    let prompt = format!(
        "[Orbit wake task={task_id} role={role} from={from_actor}] Read .orbit/tasks/{task_id}/state.md{rev_tag} — {short_summary}"
    );
    truncate_single_line(&prompt, 240)
}

fn strip_ansi_sequences(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                    continue;
                }
                b'[' => {
                    i += 2;
                    while i < bytes.len() {
                        let b = bytes[i];
                        i += 1;
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                    continue;
                }
                _ => {
                    i += 2;
                    continue;
                }
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct WakeContext {
    pub root: PathBuf,
    pub task_id: String,
    pub target_role: String,
    pub ticket: InboxMessage,
    pub session: SessionRecord,
    pub prompt_text: String,
    pub acp_permission_policy: AcpPermissionPolicy,
    pub restart_limit: u32,
    pub prior_cold_resumes: u32,
    pub timeout_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Delivered,
    DraftWaitDeferred,
    FailedClosed { reason: String, detail: String },
    TransportError(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryReceipt {
    pub transport: TransportKind,
    pub status: DeliveryStatus,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_payload: Option<Value>,
}

pub trait WakeTransport: Send + Sync {
    fn kind(&self) -> TransportKind;
    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt>;
}

/// Split a `cmd:<program> <args...>` handle into argv tokens (respecting single/double quotes).
pub fn parse_cmd_handle(handle: &str) -> Option<Vec<String>> {
    let raw = handle
        .strip_prefix("cmd:")
        .or_else(|| handle.strip_prefix("exec:"))?
        .trim();
    if raw.is_empty() {
        return None;
    }
    Some(split_shell_words(raw))
}

pub fn split_shell_words(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in input.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Tier 1A: Pi NDJSON RPC transport waiting explicitly on `agent_settled` before sending prompt.
pub struct PiRpcTransport;

impl WakeTransport for PiRpcTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::PiRpc
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let argv = ctx
                .session
                .handle
                .as_deref()
                .and_then(parse_cmd_handle)
                .or_else(|| {
                    std::env::var("ORBIT_PI_RPC_CMD")
                        .ok()
                        .map(|s| split_shell_words(&s))
                        .filter(|v| !v.is_empty())
                });
            let Some(argv) = argv else {
                return DeliveryReceipt {
                    transport: TransportKind::PiRpc,
                    status: DeliveryStatus::FailedClosed {
                        reason: "pi_rpc_unconfigured".to_string(),
                        detail: "pi_rpc seat has no cmd:<...> handle or ORBIT_PI_RPC_CMD"
                            .to_string(),
                    },
                    detail: "missing pi_rpc handle".to_string(),
                    response_payload: None,
                };
            };

            let (program, args) = (&argv[0], &argv[1..]);
            let mut child = match Command::new(program)
                .args(args)
                .current_dir(&ctx.root)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::PiRpc,
                        status: DeliveryStatus::TransportError(format!("spawn pi_rpc failed: {e}")),
                        detail: format!("spawn failed: {e}"),
                        response_payload: None,
                    };
                }
            };

            let Some(mut stdin) = child.stdin.take() else {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::PiRpc,
                    status: DeliveryStatus::TransportError("pi_rpc stdin unavailable".to_string()),
                    detail: "stdin unavailable".to_string(),
                    response_payload: None,
                };
            };
            let Some(stdout) = child.stdout.take() else {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::PiRpc,
                    status: DeliveryStatus::TransportError("pi_rpc stdout unavailable".to_string()),
                    detail: "stdout unavailable".to_string(),
                    response_payload: None,
                };
            };

            let mut reader = BufReader::new(stdout);
            let deadline = tokio::time::Instant::now()
                + Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 30.0));
            let mut settled = false;
            let mut line = String::new();

            while tokio::time::Instant::now() < deadline {
                line.clear();
                let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(rem, reader.read_line(&mut line)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(_)) => {
                        if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                            let ev_type = val
                                .get("type")
                                .or_else(|| val.get("event"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if ev_type == "agent_settled" {
                                settled = true;
                                break;
                            }
                        }
                    }
                    Ok(Err(e)) => {
                        let _ = child.start_kill();
                        return DeliveryReceipt {
                            transport: TransportKind::PiRpc,
                            status: DeliveryStatus::TransportError(format!(
                                "pi_rpc read error: {e}"
                            )),
                            detail: format!("read error: {e}"),
                            response_payload: None,
                        };
                    }
                    Err(_) => break,
                }
            }

            if !settled {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::PiRpc,
                    status: DeliveryStatus::FailedClosed {
                        reason: "pi_rpc_not_settled".to_string(),
                        detail: "pi_rpc endpoint did not emit agent_settled before timeout"
                            .to_string(),
                    },
                    detail: "timed out waiting for agent_settled".to_string(),
                    response_payload: None,
                };
            }

            let prompt_frame = json!({
                "type": "prompt",
                "task_id": ctx.task_id,
                "ticket_id": ctx.ticket.id,
                "target_role": ctx.target_role,
                "session_id": ctx.session.session_id,
                "text": ctx.prompt_text,
            });
            let wire = format!("{prompt_frame}\n");
            if let Err(e) = stdin.write_all(wire.as_bytes()).await {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::PiRpc,
                    status: DeliveryStatus::TransportError(format!("pi_rpc write failed: {e}")),
                    detail: format!("write failed: {e}"),
                    response_payload: None,
                };
            }
            let _ = stdin.flush().await;
            drop(stdin);

            let mut ack_payload = None;
            while tokio::time::Instant::now() < deadline {
                line.clear();
                let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(rem, reader.read_line(&mut line)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(_)) => {
                        if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                            let ok = val.get("type").and_then(Value::as_str) == Some("ack")
                                || val.get("accepted").and_then(Value::as_bool) == Some(true)
                                || val.get("ok").and_then(Value::as_bool) == Some(true);
                            if ok {
                                ack_payload = Some(val);
                                break;
                            }
                        }
                    }
                    _ => break,
                }
            }

            let _ = child.wait().await;
            if let Some(ack) = ack_payload {
                DeliveryReceipt {
                    transport: TransportKind::PiRpc,
                    status: DeliveryStatus::Delivered,
                    detail: "pi_rpc observed agent_settled and delivered wake prompt".to_string(),
                    response_payload: Some(ack),
                }
            } else {
                DeliveryReceipt {
                    transport: TransportKind::PiRpc,
                    status: DeliveryStatus::FailedClosed {
                        reason: "pi_rpc_no_ack".to_string(),
                        detail: "pi_rpc prompt written after agent_settled but no ack received"
                            .to_string(),
                    },
                    detail: "missing ack from pi_rpc".to_string(),
                    response_payload: None,
                }
            }
        })
    }
}

/// Tier 1B: Production Agent Client Protocol (ACP v1, JSON-RPC 2.0 over stdio) transport.
///
/// Lifecycle (strictly aligned to ACP v1 spec + Orbit's never-spawn boundary):
/// 1. `initialize` (`protocolVersion: 1`, `clientCapabilities`, `clientInfo`) -> reads `agentCapabilities`.
/// 2. Requires a human-bound `acp_session_id` and prefers `session/resume` (zero history replay)
///    when advertised, falling back to `session/load`. NEVER silently calls `session/new`!
/// 3. Calls `session/prompt` with split timeouts (handshake vs streaming idle heartbeat vs max turn).
/// 4. Streams readable `session/update` progress to `.orbit/tasks/<task>/runs/<ticket_id>/acp.log`.
/// 5. Enforces `ctx.acp_permission_policy` on `session/request_permission`:
///    - `Supervised` (default): opens a live Orbit Select Decision Card and forwards the human's
///      exact chosen `optionId` back over JSON-RPC to the waiting agent!
///    - `WorkspaceAuto`: auto-approves workspace-safe read/edit/test actions (`allow_once`),
///      bridging destructive/out-of-workspace actions to a Supervised Decision Card.
///    - `FailClosed`: cancels immediately and fails closed with `acp_permission_required`.
pub struct AcpTransport;

impl AcpTransport {
    pub fn resolve_adapter_argv(ctx: &WakeContext) -> Option<Vec<String>> {
        if let Some(argv) = ctx.session.handle.as_deref().and_then(parse_cmd_handle) {
            return Some(argv);
        }
        if let Ok(cmd) = std::env::var("ORBIT_ACP_CMD") {
            let argv = split_shell_words(&cmd);
            if !argv.is_empty() {
                return Some(argv);
            }
        }
        match resolve_acp_command(
            ctx.session.harness.as_deref(),
            ctx.session.handle.as_deref(),
            Some(&ctx.root),
        ) {
            Ok(resolved) if resolved.available => Some(resolved.argv),
            _ => None,
        }
    }
}

fn env_timeout_secs(var: &str, default_secs: f64, min_secs: f64, max_secs: f64) -> Duration {
    let secs = std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(default_secs)
        .clamp(min_secs, max_secs);
    Duration::from_secs_f64(secs)
}

fn append_acp_run_log(root: &Path, task_id: &str, ticket_id: &str, line: &str) {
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
    let run_dir = root
        .join(".orbit")
        .join("tasks")
        .join(task_id)
        .join("runs")
        .join(if safe_ticket.is_empty() {
            "acp_turn"
        } else {
            &safe_ticket
        });
    if std::fs::create_dir_all(&run_dir).is_err() {
        return;
    }
    let log_path = run_dir.join("acp.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        let _ = writeln!(f, "{} {line}", now_board_timestamp());
    }
}

/// Coalesces fine-grained streaming `agent_message_chunk` / `agent_thought_chunk`
/// notifications into clean readable lines in `acp.log`, flushing on newlines,
/// kind transitions, tool calls, permission requests, or turn end.
struct AcpLogCoalescer {
    pending_kind: Option<&'static str>,
    pending_text: String,
}

impl AcpLogCoalescer {
    fn new() -> Self {
        Self {
            pending_kind: None,
            pending_text: String::new(),
        }
    }

    fn push_update(&mut self, root: &Path, task_id: &str, ticket_id: &str, val: &Value) {
        let Some(update) = val.get("params").and_then(|p| p.get("update")) else {
            return;
        };
        let kind = update
            .get("sessionUpdate")
            .or_else(|| update.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let tag = if kind == "agent_thought_chunk" {
                    "THOUGHT"
                } else {
                    "AGENT"
                };
                let chunk = update
                    .get("content")
                    .and_then(|c| c.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if chunk.is_empty() {
                    return;
                }
                if self.pending_kind.is_some() && self.pending_kind != Some(tag) {
                    self.flush(root, task_id, ticket_id);
                }
                self.pending_kind = Some(tag);
                self.pending_text.push_str(chunk);

                // Flush any completed newline-terminated lines immediately.
                while let Some(nl) = self.pending_text.find('\n') {
                    let line_part: String = self.pending_text.drain(..=nl).collect();
                    let trimmed = line_part.trim();
                    if !trimmed.is_empty() {
                        append_acp_run_log(root, task_id, ticket_id, &format!("[{tag}] {trimmed}"));
                    }
                }
                // Guard against unbounded single-line paragraphs (>320 chars): flush cleanly at word boundary.
                if self.pending_text.chars().count() >= 320 {
                    let cut = self
                        .pending_text
                        .rfind(char::is_whitespace)
                        .filter(|&idx| idx > 80)
                        .unwrap_or(self.pending_text.len());
                    let piece: String = self.pending_text.drain(..cut).collect();
                    let trimmed = piece.trim();
                    if !trimmed.is_empty() {
                        append_acp_run_log(root, task_id, ticket_id, &format!("[{tag}] {trimmed}"));
                    }
                }
            }
            _ => {
                self.flush(root, task_id, ticket_id);
                if let Some(formatted) = format_session_update_log_line(val) {
                    append_acp_run_log(root, task_id, ticket_id, &formatted);
                }
            }
        }
    }

    fn flush(&mut self, root: &Path, task_id: &str, ticket_id: &str) {
        if let Some(tag) = self.pending_kind.take() {
            let trimmed = self.pending_text.trim();
            if !trimmed.is_empty() {
                append_acp_run_log(root, task_id, ticket_id, &format!("[{tag}] {trimmed}"));
            }
        }
        self.pending_text.clear();
    }
}

async fn send_acp_config_rpc(
    stdin: &mut tokio::process::ChildStdin,
    reader: &mut BufReader<tokio::process::ChildStdout>,
    req: &Value,
    req_id: u64,
    timeout: Duration,
) -> Option<Value> {
    stdin.write_all(format!("{req}\n").as_bytes()).await.ok()?;
    stdin.flush().await.ok()?;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut line = String::new();
    while tokio::time::Instant::now() < deadline {
        line.clear();
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, reader.read_line(&mut line)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(_)) => {
                if let Ok(val) = serde_json::from_str::<Value>(line.trim())
                    && response_matches_id(&val, req_id)
                {
                    return Some(val);
                }
            }
            _ => break,
        }
    }
    None
}

fn emit_live_event(ctx: &WakeContext, kind: AcpLiveEventKind, text: impl Into<String>) {
    append_acp_live_event(
        &ctx.root,
        &ctx.task_id,
        &AcpLiveEvent {
            ts: now_hms_local(),
            epoch_ms: now_epoch_ms(),
            role: ctx.target_role.clone(),
            harness: ctx.session.harness.clone(),
            ticket_id: ctx.ticket.id.clone(),
            session_id: Some(ctx.session.session_id.clone()),
            acp_session_id: ctx.session.acp_session_id.clone(),
            kind,
            text: Some(text.into()),
            tool_id: None,
            tool_name: None,
            status: None,
            args: None,
            result: None,
            card_id: None,
        },
    );
}

fn emit_perm_live_event(
    ctx: &WakeContext,
    tool_title: &str,
    status: &str,
    card_id: Option<&str>,
    result: Option<&str>,
) {
    append_acp_live_event(
        &ctx.root,
        &ctx.task_id,
        &AcpLiveEvent {
            ts: now_hms_local(),
            epoch_ms: now_epoch_ms(),
            role: ctx.target_role.clone(),
            harness: ctx.session.harness.clone(),
            ticket_id: ctx.ticket.id.clone(),
            session_id: Some(ctx.session.session_id.clone()),
            acp_session_id: ctx.session.acp_session_id.clone(),
            kind: AcpLiveEventKind::Perm,
            text: Some(tool_title.to_string()),
            tool_id: None,
            tool_name: Some(tool_title.to_string()),
            status: Some(status.to_string()),
            args: None,
            result: result.map(str::to_string),
            card_id: card_id.map(str::to_string),
        },
    );
}

enum PermissionResolution {
    Selected(String),
    HumanCancelled,
    TimedOutOrFailClosed,
}

async fn resolve_supervised_permission_via_card(
    ctx: &WakeContext,
    tool_title: &str,
    params: &Value,
    perm_wait_timeout: Duration,
) -> PermissionResolution {
    let raw_opts = extract_permission_options(params);
    let mut card_options: Vec<CardOption> = raw_opts
        .iter()
        .map(|o| CardOption {
            id: o.option_id.clone(),
            label: format!("{} ({})", o.name, o.kind),
            description: None,
        })
        .collect();
    if !card_options.iter().any(|o| o.id == "cancel") {
        card_options.push(CardOption {
            id: "cancel".to_string(),
            label: "Cancel permission request".to_string(),
            description: Some("Deny and abort this tool action".to_string()),
        });
    }
    let recommended = raw_opts
        .iter()
        .find(|o| o.kind == "allow_once")
        .map(|o| o.option_id.clone())
        .or_else(|| Some("cancel".to_string()));

    let Ok(mut store) = JsonlDirStorage::open(&ctx.root, OpenMode::ReadWrite) else {
        return PermissionResolution::TimedOutOrFailClosed;
    };
    let Ok((_, card)) = store.open_card(OpenCardRequest {
        task_id: ctx.task_id.clone(),
        actor: "orbitd".to_string(),
        slice_id: None,
        title: format!("ACP permission ({}): {tool_title}", ctx.target_role),
        prompt: format!(
            "ACP agent '{}' (role '{}', session '{}') requests permission for '{}'. Answer in `orbit tui` (`a`) or `orbit card answer`.",
            ctx.session.session_id,
            ctx.target_role,
            ctx.session.acp_session_id.as_deref().unwrap_or(""),
            tool_title
        ),
        context_refs: vec![
            format!("acp_permission:{}", ctx.ticket.id),
            format!("ticket:{}", ctx.ticket.id),
        ],
        kind: DecisionCardKind::Select {
            options: card_options,
            recommended,
            multi: false,
        },
        timeout_at: None,
        op_id: None,
    }) else {
        return PermissionResolution::TimedOutOrFailClosed;
    };
    drop(store);

    append_acp_run_log(
        &ctx.root,
        &ctx.task_id,
        &ctx.ticket.id,
        &format!(
            "[PERM] opened Decision Card {} for '{}' (waiting up to {:.0}s)",
            card.id,
            tool_title,
            perm_wait_timeout.as_secs_f64()
        ),
    );
    emit_perm_live_event(ctx, tool_title, "pending", Some(&card.id), None);

    let deadline = tokio::time::Instant::now() + perm_wait_timeout;
    let poll = Duration::from_millis(120);
    while tokio::time::Instant::now() < deadline {
        if let Ok(ro) = JsonlDirStorage::open(&ctx.root, OpenMode::ReadOnly)
            && let Ok(task) = ro.get_task(&ctx.task_id)
            && let Some(cur) = task.cards.iter().find(|c| c.id == card.id)
            && cur.status != CardStatus::Pending
        {
            if cur.status == CardStatus::Answered
                && let Some(resp) = cur.response.as_ref()
                && let Some(choice) = resp.value.as_str()
                && choice != "cancel"
                && !choice.trim().is_empty()
            {
                append_acp_run_log(
                    &ctx.root,
                    &ctx.task_id,
                    &ctx.ticket.id,
                    &format!("[PERM] human approved {} -> optionId={choice}", card.id),
                );
                emit_perm_live_event(
                    ctx,
                    tool_title,
                    "approved",
                    Some(&card.id),
                    Some(&format!("optionId={choice}")),
                );
                return PermissionResolution::Selected(choice.to_string());
            }
            append_acp_run_log(
                &ctx.root,
                &ctx.task_id,
                &ctx.ticket.id,
                &format!("[PERM] human denied/cancelled {}", card.id),
            );
            emit_perm_live_event(
                ctx,
                tool_title,
                "cancelled",
                Some(&card.id),
                Some("denied by human"),
            );
            return PermissionResolution::HumanCancelled;
        }
        tokio::time::sleep(poll).await;
    }

    // Auto-close the expired permission Decision Card so `state.md` never retains
    // a duplicate dead card alongside the fail-closed wake gate card.
    if let Ok(mut store) = JsonlDirStorage::open(&ctx.root, OpenMode::ReadWrite) {
        let _ = store.answer_card(orbit_core::storage::AnswerCardRequest {
            task_id: ctx.task_id.clone(),
            card_id: card.id.clone(),
            actor: "orbitd".to_string(),
            status: CardStatus::Expired,
            value: json!("cancel"),
            note: Some(format!(
                "Timed out after {:.0}s waiting for ACP permission approval",
                perm_wait_timeout.as_secs_f64()
            )),
            op_id: None,
        });
    }

    append_acp_run_log(
        &ctx.root,
        &ctx.task_id,
        &ctx.ticket.id,
        &format!("[PERM] timed out waiting for Decision Card {}", card.id),
    );
    emit_perm_live_event(
        ctx,
        tool_title,
        "cancelled",
        Some(&card.id),
        Some("timed out"),
    );
    PermissionResolution::TimedOutOrFailClosed
}

impl WakeTransport for AcpTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Acp
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(acp_session_id) = ctx
                .session
                .acp_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_session_id_missing".to_string(),
                        detail: "ACP seat has no bound acp_session_id; bind with `--acp-session <id>` or `--latest`/`--new-session` (orbitd never auto-spawns blank session/new)".to_string(),
                    },
                    detail: "missing bound acp_session_id".to_string(),
                    response_payload: None,
                };
            };

            let Some(argv) = Self::resolve_adapter_argv(ctx) else {
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_unavailable".to_string(),
                        detail: format!(
                            "no ACP adapter binary or npx fallback resolved for harness '{}' (run `orbit acp doctor`)",
                            ctx.session.harness.as_deref().unwrap_or("unknown")
                        ),
                    },
                    detail: "acp adapter unavailable".to_string(),
                    response_payload: None,
                };
            };

            let seat_cwd = ctx
                .session
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| ctx.root.clone());

            let (program, args) = (&argv[0], &argv[1..]);
            let start_msg = format!(
                "spawning `{}` (session={acp_session_id} cwd={} policy={})",
                argv.join(" "),
                seat_cwd.display(),
                ctx.acp_permission_policy.as_str()
            );
            append_acp_run_log(
                &ctx.root,
                &ctx.task_id,
                &ctx.ticket.id,
                &format!("[START] {start_msg}"),
            );
            emit_live_event(ctx, AcpLiveEventKind::Start, start_msg);
            let mut child = match Command::new(program)
                .args(args)
                .current_dir(&seat_cwd)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::Acp,
                        status: DeliveryStatus::FailedClosed {
                            reason: "acp_unavailable".to_string(),
                            detail: format!("failed to spawn ACP adapter '{program}': {e}"),
                        },
                        detail: format!("acp spawn failed: {e}"),
                        response_payload: None,
                    };
                }
            };

            let Some(mut stdin) = child.stdin.take() else {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::TransportError("acp stdin unavailable".to_string()),
                    detail: "stdin unavailable".to_string(),
                    response_payload: None,
                };
            };
            let Some(stdout) = child.stdout.take() else {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::TransportError("acp stdout unavailable".to_string()),
                    detail: "stdout unavailable".to_string(),
                    response_payload: None,
                };
            };
            let mut reader = BufReader::new(stdout);
            let mut stderr_task = spawn_stderr_collector(child.stderr.take());

            // Split timeouts decoupled from orbitd's 2s file-lock timeout: real ACP adapters
            // (e.g. `npx -y pi-acp`, `agy acp --stdio`) need 15-45s for cold init/session load.
            let init_timeout = env_timeout_secs("ORBIT_ACP_INIT_TIMEOUT_SECS", 20.0, 1.0, 120.0);
            let attach_timeout =
                env_timeout_secs("ORBIT_ACP_ATTACH_TIMEOUT_SECS", 45.0, 2.0, 300.0);
            let idle_heartbeat_timeout =
                env_timeout_secs("ORBIT_ACP_IDLE_TIMEOUT_SECS", 300.0, 1.0, 3600.0);
            let max_turn_timeout =
                env_timeout_secs("ORBIT_ACP_TURN_TIMEOUT_SECS", 1800.0, 2.0, 7200.0);
            let perm_wait_timeout =
                env_timeout_secs("ORBIT_ACP_PERM_TIMEOUT_SECS", 600.0, 1.0, 3600.0);

            // 1. ACP v1 `initialize`
            let init_req = build_initialize_request(1);
            if let Err(e) = stdin.write_all(format!("{init_req}\n").as_bytes()).await {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::TransportError(format!("acp init write failed: {e}")),
                    detail: format!("init write failed: {e}"),
                    response_payload: None,
                };
            }
            let _ = stdin.flush().await;

            let init_deadline = tokio::time::Instant::now() + init_timeout;
            let mut init_val: Option<Value> = None;
            let mut line = String::new();
            while tokio::time::Instant::now() < init_deadline {
                line.clear();
                let rem = init_deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(rem, reader.read_line(&mut line)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(_)) => {
                        if let Ok(val) = serde_json::from_str::<Value>(line.trim())
                            && response_matches_id(&val, 1)
                        {
                            init_val = Some(val);
                            break;
                        }
                    }
                    _ => break,
                }
            }
            let Some(init_val) = init_val else {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
                let suffix = collect_stderr_summary(stderr_task.take())
                    .await
                    .map(|s| format!(" (stderr: {s})"))
                    .unwrap_or_default();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_unavailable".to_string(),
                        detail: format!(
                            "ACP adapter did not respond to initialize handshake{suffix}"
                        ),
                    },
                    detail: format!("initialize timeout/eof{suffix}"),
                    response_payload: None,
                };
            };
            if let Some(err) = init_val.get("error") {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: if is_auth_error(err) {
                            "acp_auth_required".to_string()
                        } else {
                            "acp_unavailable".to_string()
                        },
                        detail: format!("ACP initialize returned error: {err}"),
                    },
                    detail: "ACP initialize error".to_string(),
                    response_payload: Some(init_val),
                };
            }

            let init_result = &init_val["result"];
            let auth_methods = extract_auth_methods(init_result);
            let supports_resume = supports_resume_session(init_result);
            let supports_load = supports_load_session(init_result);

            // Prefer lightweight `session/resume` (zero history replay!) over `session/load`.
            let attach_method = if supports_resume {
                "session/resume"
            } else if supports_load {
                "session/load"
            } else {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_load_session_unsupported".to_string(),
                        detail: "ACP agent does not advertise session/resume or loadSession; refusing silent blank session/new".to_string(),
                    },
                    detail: "ACP agent lacks resume/loadSession".to_string(),
                    response_payload: Some(init_val),
                };
            };

            // 2. Attach to existing human-bound session (`session/resume` preferred, else `session/load`)
            let attach_req = json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": attach_method,
                "params": {
                    "sessionId": acp_session_id,
                    "cwd": seat_cwd.display().to_string(),
                    "mcpServers": []
                }
            });
            if let Err(e) = stdin.write_all(format!("{attach_req}\n").as_bytes()).await {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::TransportError(format!(
                        "acp {attach_method} write failed: {e}"
                    )),
                    detail: format!("{attach_method} write failed: {e}"),
                    response_payload: None,
                };
            }
            let _ = stdin.flush().await;

            let attach_hard_deadline = tokio::time::Instant::now()
                + attach_timeout.mul_f64(3.0).max(Duration::from_secs(180));
            let mut attach_deadline = tokio::time::Instant::now() + attach_timeout;
            let mut attach_val: Option<Value> = None;
            let mut replay_updates: usize = 0;
            loop {
                let now = tokio::time::Instant::now();
                let next_deadline = attach_hard_deadline.min(attach_deadline);
                if now >= next_deadline {
                    break;
                }
                line.clear();
                let rem = next_deadline.saturating_duration_since(now);
                match tokio::time::timeout(rem, reader.read_line(&mut line)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(_)) => {
                        if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                            if val.get("method").and_then(Value::as_str) == Some("session/update") {
                                replay_updates += 1;
                                attach_deadline = tokio::time::Instant::now() + attach_timeout;
                                continue;
                            }
                            if response_matches_id(&val, 2) {
                                attach_val = Some(val);
                                break;
                            }
                        }
                    }
                    _ => break,
                }
            }
            let Some(attach_val) = attach_val else {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
                let suffix = collect_stderr_summary(stderr_task.take())
                    .await
                    .map(|s| format!(" (stderr: {s})"))
                    .unwrap_or_default();
                append_acp_run_log(
                    &ctx.root,
                    &ctx.task_id,
                    &ctx.ticket.id,
                    &format!("[ERR] {attach_method} timeout/eof{suffix}"),
                );
                emit_live_event(
                    ctx,
                    AcpLiveEventKind::Error,
                    format!("{attach_method} timeout/eof{suffix}"),
                );
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_session_load_failed".to_string(),
                        detail: format!(
                            "ACP adapter did not respond to {attach_method} (cwd={}){suffix}",
                            seat_cwd.display()
                        ),
                    },
                    detail: format!("{attach_method} timeout/eof{suffix}"),
                    response_payload: None,
                };
            };
            if let Some(err) = attach_val.get("error") {
                let _ = child.start_kill();
                let (reason, hint) = if is_auth_error(err) {
                    (
                        "acp_auth_required".to_string(),
                        format!(" {}", format_auth_hint(&auth_methods)),
                    )
                } else {
                    ("acp_session_load_failed".to_string(), String::new())
                };
                let detail =
                    format!("ACP {attach_method} rejected session '{acp_session_id}': {err}{hint}");
                emit_live_event(ctx, AcpLiveEventKind::Error, detail.clone());
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed { reason, detail },
                    detail: format!("{attach_method} rejected"),
                    response_payload: Some(attach_val),
                };
            }

            append_acp_run_log(
                &ctx.root,
                &ctx.task_id,
                &ctx.ticket.id,
                &format!("[ATTACH] {attach_method} ok (replay_updates={replay_updates})"),
            );
            emit_live_event(
                ctx,
                AcpLiveEventKind::Attach,
                format!("{attach_method} ok (replay={replay_updates})"),
            );

            // 2b. Apply configured ACP model / thinking overrides (seat -> repo -> global profile)
            let canonical_harness = ctx.session.harness.as_deref().map(|h| {
                find_acp_harness(h, Some(&ctx.root))
                    .map(|s| s.id)
                    .unwrap_or_else(|| h.to_string())
            });
            let profile = canonical_harness
                .as_deref()
                .map(|h| resolve_acp_profile(h, Some(&ctx.root)))
                .unwrap_or_default();
            let desired_model = ctx
                .session
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or(profile.model);
            let desired_thinking = ctx
                .session
                .thinking
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or(profile.thinking);

            if let Some(model_id) = desired_model.as_deref() {
                let set_opt = json!({
                    "jsonrpc": "2.0",
                    "id": 20,
                    "method": "session/set_config_option",
                    "params": {
                        "sessionId": acp_session_id,
                        "configId": "model",
                        "value": model_id
                    }
                });
                let resp = send_acp_config_rpc(
                    &mut stdin,
                    &mut reader,
                    &set_opt,
                    20,
                    Duration::from_secs(10),
                )
                .await;
                let method_not_found = resp
                    .as_ref()
                    .and_then(|v| v.get("error"))
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_i64)
                    == Some(-32601);
                if method_not_found {
                    let legacy_set = json!({
                        "jsonrpc": "2.0",
                        "id": 21,
                        "method": "session/set_model",
                        "params": {
                            "sessionId": acp_session_id,
                            "modelId": model_id
                        }
                    });
                    match send_acp_config_rpc(
                        &mut stdin,
                        &mut reader,
                        &legacy_set,
                        21,
                        Duration::from_secs(10),
                    )
                    .await
                    {
                        Some(v) if v.get("error").is_none() => {
                            append_acp_run_log(
                                &ctx.root,
                                &ctx.task_id,
                                &ctx.ticket.id,
                                &format!("[CONFIG] model={model_id} ok (session/set_model)"),
                            );
                        }
                        other => {
                            append_acp_run_log(
                                &ctx.root,
                                &ctx.task_id,
                                &ctx.ticket.id,
                                &format!(
                                    "[CONFIG] WARN model={model_id} fallback error: {other:?}"
                                ),
                            );
                        }
                    }
                } else if let Some(v) = resp {
                    if let Some(err) = v.get("error") {
                        append_acp_run_log(
                            &ctx.root,
                            &ctx.task_id,
                            &ctx.ticket.id,
                            &format!("[CONFIG] WARN model={model_id} rejected: {err}"),
                        );
                    } else {
                        append_acp_run_log(
                            &ctx.root,
                            &ctx.task_id,
                            &ctx.ticket.id,
                            &format!("[CONFIG] model={model_id} ok"),
                        );
                    }
                }
            }

            if let Some(thinking_val) = desired_thinking.as_deref() {
                let set_think = json!({
                    "jsonrpc": "2.0",
                    "id": 22,
                    "method": "session/set_config_option",
                    "params": {
                        "sessionId": acp_session_id,
                        "configId": "thought_level",
                        "value": thinking_val
                    }
                });
                match send_acp_config_rpc(
                    &mut stdin,
                    &mut reader,
                    &set_think,
                    22,
                    Duration::from_secs(10),
                )
                .await
                {
                    Some(v) if v.get("error").is_none() => {
                        append_acp_run_log(
                            &ctx.root,
                            &ctx.task_id,
                            &ctx.ticket.id,
                            &format!("[CONFIG] thought_level={thinking_val} ok"),
                        );
                    }
                    Some(v) => {
                        append_acp_run_log(
                            &ctx.root,
                            &ctx.task_id,
                            &ctx.ticket.id,
                            &format!(
                                "[CONFIG] WARN thought_level={thinking_val} rejected: {}",
                                v["error"]
                            ),
                        );
                    }
                    None => {}
                }
            }

            // 3. ACP v1 `session/prompt` with standard content blocks
            let prompt_req = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/prompt",
                "params": {
                    "sessionId": acp_session_id,
                    "prompt": [
                        {
                            "type": "text",
                            "text": ctx.prompt_text
                        }
                    ]
                }
            });
            if let Err(e) = stdin.write_all(format!("{prompt_req}\n").as_bytes()).await {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::TransportError(format!("acp prompt write failed: {e}")),
                    detail: format!("prompt write failed: {e}"),
                    response_payload: None,
                };
            }
            let _ = stdin.flush().await;

            // 4. Stream `session/update` notifications (resetting idle heartbeat deadline!) and
            //    handle `session/request_permission` per `ctx.acp_permission_policy` until `id: 3`.
            let turn_hard_deadline = tokio::time::Instant::now() + max_turn_timeout;
            let mut idle_deadline = tokio::time::Instant::now() + idle_heartbeat_timeout;
            let mut prompt_val: Option<Value> = None;
            let mut stream_updates: usize = 0;
            let mut denied_permission_summary: Option<String> = None;
            let mut log_coalescer = AcpLogCoalescer::new();

            loop {
                let now = tokio::time::Instant::now();
                let next_deadline = turn_hard_deadline.min(idle_deadline);
                if now >= next_deadline {
                    break;
                }
                line.clear();
                let rem = next_deadline.saturating_duration_since(now);
                match tokio::time::timeout(rem, reader.read_line(&mut line)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(_)) => {
                        let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                            continue;
                        };
                        match val.get("method").and_then(Value::as_str) {
                            Some("session/update") => {
                                stream_updates += 1;
                                idle_deadline =
                                    tokio::time::Instant::now() + idle_heartbeat_timeout;
                                log_coalescer.push_update(
                                    &ctx.root,
                                    &ctx.task_id,
                                    &ctx.ticket.id,
                                    &val,
                                );
                                if let Some(live_ev) = parse_session_update_live_event(
                                    &val,
                                    &ctx.target_role,
                                    ctx.session.harness.as_deref(),
                                    &ctx.ticket.id,
                                    Some(&ctx.session.session_id),
                                    Some(acp_session_id),
                                ) {
                                    append_acp_live_event(&ctx.root, &ctx.task_id, &live_ev);
                                }
                                continue;
                            }
                            Some("session/request_permission") => {
                                log_coalescer.flush(&ctx.root, &ctx.task_id, &ctx.ticket.id);
                                let params = val.get("params").unwrap_or(&Value::Null);
                                let tool_title = params["toolCall"]["title"]
                                    .as_str()
                                    .or_else(|| params["title"].as_str())
                                    .unwrap_or("unspecified tool action");
                                let resolution = match ctx.acp_permission_policy {
                                    AcpPermissionPolicy::FailClosed => {
                                        PermissionResolution::TimedOutOrFailClosed
                                    }
                                    AcpPermissionPolicy::WorkspaceAuto => {
                                        let opts = extract_permission_options(params);
                                        if is_workspace_safe_permission(params, &seat_cwd)
                                            && let Some(allow) = opts
                                                .iter()
                                                .find(|o| o.kind == "allow_once")
                                                .or_else(|| {
                                                    opts.iter().find(|o| o.kind == "allow_always")
                                                })
                                        {
                                            append_acp_run_log(
                                                &ctx.root,
                                                &ctx.task_id,
                                                &ctx.ticket.id,
                                                &format!(
                                                    "[PERM] workspace_auto approved '{tool_title}' -> {}",
                                                    allow.option_id
                                                ),
                                            );
                                            emit_perm_live_event(
                                                ctx,
                                                tool_title,
                                                "approved",
                                                None,
                                                Some(&format!(
                                                    "workspace_auto -> {}",
                                                    allow.option_id
                                                )),
                                            );
                                            PermissionResolution::Selected(allow.option_id.clone())
                                        } else {
                                            resolve_supervised_permission_via_card(
                                                ctx,
                                                tool_title,
                                                params,
                                                perm_wait_timeout,
                                            )
                                            .await
                                        }
                                    }
                                    AcpPermissionPolicy::Supervised => {
                                        resolve_supervised_permission_via_card(
                                            ctx,
                                            tool_title,
                                            params,
                                            perm_wait_timeout,
                                        )
                                        .await
                                    }
                                };

                                idle_deadline =
                                    tokio::time::Instant::now() + idle_heartbeat_timeout;

                                if let Some(req_id) = val.get("id") {
                                    let resp = match resolution {
                                        PermissionResolution::Selected(option_id) => json!({
                                            "jsonrpc": "2.0",
                                            "id": req_id,
                                            "result": {
                                                "outcome": {
                                                    "outcome": "selected",
                                                    "optionId": option_id
                                                }
                                            }
                                        }),
                                        PermissionResolution::HumanCancelled => json!({
                                            "jsonrpc": "2.0",
                                            "id": req_id,
                                            "result": {
                                                "outcome": {
                                                    "outcome": "cancelled"
                                                }
                                            }
                                        }),
                                        PermissionResolution::TimedOutOrFailClosed => {
                                            denied_permission_summary =
                                                Some(tool_title.to_string());
                                            json!({
                                                "jsonrpc": "2.0",
                                                "id": req_id,
                                                "result": {
                                                    "outcome": {
                                                        "outcome": "cancelled"
                                                    }
                                                }
                                            })
                                        }
                                    };
                                    let _ = stdin.write_all(format!("{resp}\n").as_bytes()).await;
                                    let _ = stdin.flush().await;
                                }
                                continue;
                            }
                            _ => {}
                        }
                        if response_matches_id(&val, 3) {
                            prompt_val = Some(val);
                            break;
                        }
                    }
                    _ => break,
                }
            }

            log_coalescer.flush(&ctx.root, &ctx.task_id, &ctx.ticket.id);
            drop(stdin);
            terminate_child_bounded(&mut child).await;

            if let Some(perm_title) = denied_permission_summary {
                append_acp_run_log(
                    &ctx.root,
                    &ctx.task_id,
                    &ctx.ticket.id,
                    &format!("[END] cancelled at permission gate: {perm_title}"),
                );
                emit_live_event(
                    ctx,
                    AcpLiveEventKind::Error,
                    format!("cancelled at permission gate: {perm_title}"),
                );
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_permission_required".to_string(),
                        detail: format!(
                            "ACP agent requested permission for '{perm_title}' during wake on session '{acp_session_id}'; cancelled fail-closed for human Decision Card approval"
                        ),
                    },
                    detail: format!("ACP permission gate: {perm_title}"),
                    response_payload: prompt_val,
                };
            }

            let Some(resp_val) = prompt_val else {
                let suffix = collect_stderr_summary(stderr_task.take())
                    .await
                    .map(|s| format!(" (stderr: {s})"))
                    .unwrap_or_default();
                append_acp_run_log(
                    &ctx.root,
                    &ctx.task_id,
                    &ctx.ticket.id,
                    &format!("[END] timeout/eof waiting for session/prompt response{suffix}"),
                );
                emit_live_event(
                    ctx,
                    AcpLiveEventKind::Error,
                    format!("timeout/eof waiting for session/prompt response{suffix}"),
                );
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_no_ack".to_string(),
                        detail: format!(
                            "ACP adapter did not return session/prompt stopReason response{suffix}"
                        ),
                    },
                    detail: format!("missing ACP prompt response{suffix}"),
                    response_payload: None,
                };
            };

            if let Some(err) = resp_val.get("error") {
                let (reason, hint) = if is_auth_error(err) {
                    (
                        "acp_auth_required".to_string(),
                        format!(" {}", format_auth_hint(&auth_methods)),
                    )
                } else {
                    ("acp_prompt_rejected".to_string(), String::new())
                };
                append_acp_run_log(
                    &ctx.root,
                    &ctx.task_id,
                    &ctx.ticket.id,
                    &format!("[END] prompt error: {err}"),
                );
                emit_live_event(ctx, AcpLiveEventKind::Error, format!("prompt error: {err}"));
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason,
                        detail: format!("ACP session/prompt error: {err}{hint}"),
                    },
                    detail: "ACP prompt error".to_string(),
                    response_payload: Some(resp_val),
                };
            }

            let stop_reason = resp_val["result"]
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("");
            let end_summary = format!(
                "stopReason={stop_reason} (attach={attach_method}, replay={replay_updates}, updates={stream_updates})"
            );
            append_acp_run_log(
                &ctx.root,
                &ctx.task_id,
                &ctx.ticket.id,
                &format!("[END] {end_summary}"),
            );
            emit_live_event(
                ctx,
                if stop_reason == "end_turn" {
                    AcpLiveEventKind::End
                } else {
                    AcpLiveEventKind::Error
                },
                end_summary,
            );
            if stop_reason == "end_turn" {
                DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::Delivered,
                    detail: format!(
                        "ACP v1 {attach_method} + session/prompt completed (stopReason=end_turn, replay_updates={replay_updates}, stream_updates={stream_updates})"
                    ),
                    response_payload: Some(resp_val),
                }
            } else {
                DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_prompt_stopped".to_string(),
                        detail: format!(
                            "ACP session/prompt ended with non-normal stopReason='{stop_reason}'"
                        ),
                    },
                    detail: format!("ACP stopReason={stop_reason}"),
                    response_payload: Some(resp_val),
                }
            }
        })
    }
}

async fn run_tmux_with_timeout(
    tmux_bin: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(tmux_bin);
    cmd.args(args).kill_on_drop(true);
    match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("failed to run '{tmux_bin}': {e}")),
        Err(_) => Err(format!(
            "tmux {} timed out after {:.1}s",
            args.first().copied().unwrap_or(""),
            timeout.as_secs_f64()
        )),
    }
}

/// Tier 2A: `tmux` pane wake injection with `OSC 7501`/`7577` and `draft_wait` safety.
pub struct TmuxPaneTransport;

impl WakeTransport for TmuxPaneTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::TmuxPane
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(pane) = ctx
                .session
                .handle
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            else {
                return DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::FailedClosed {
                        reason: "tmux_pane_missing".to_string(),
                        detail: "tmux_pane seat has no pane handle (e.g. %42)".to_string(),
                    },
                    detail: "missing tmux pane handle".to_string(),
                    response_payload: None,
                };
            };
            let tmux_bin = std::env::var("ORBIT_TMUX_BIN").unwrap_or_else(|_| "tmux".to_string());
            let tmux_timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 10.0));

            let capture = match run_tmux_with_timeout(
                &tmux_bin,
                &["capture-pane", "-p", "-e", "-t", pane],
                tmux_timeout,
            )
            .await
            {
                Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).to_string(),
                Ok(out) => {
                    return DeliveryReceipt {
                        transport: TransportKind::TmuxPane,
                        status: DeliveryStatus::FailedClosed {
                            reason: "tmux_pane_unreachable".to_string(),
                            detail: format!(
                                "tmux capture-pane failed for {pane}: {}",
                                String::from_utf8_lossy(&out.stderr).trim()
                            ),
                        },
                        detail: "capture-pane failed".to_string(),
                        response_payload: None,
                    };
                }
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::TmuxPane,
                        status: DeliveryStatus::FailedClosed {
                            reason: "tmux_unavailable".to_string(),
                            detail: e.clone(),
                        },
                        detail: e,
                        response_payload: None,
                    };
                }
            };

            let osc = parse_osc_prompt_state(&capture);
            let draft_detected = osc.draft_non_empty || has_unsent_draft(&capture);
            let busy_detected = osc.is_busy_or_blocked() || has_tui_busy_footer(&capture);
            if draft_detected || busy_detected {
                return DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::DraftWaitDeferred,
                    detail: format!(
                        "draft_wait deferred tmux injection on pane {pane} (draft_non_empty={draft_detected}, busy={busy_detected})"
                    ),
                    response_payload: Some(json!({
                        "pane": pane,
                        "draft_non_empty": draft_detected,
                        "busy": busy_detected,
                        "osc": osc,
                    })),
                };
            }

            // Defense-in-depth: keep tmux literal keystrokes single-line and bounded well
            // below OS PTY canonical input limits (~1024 bytes on macOS).
            let safe_prompt = truncate_single_line(&ctx.prompt_text, 280);
            let send_literal = run_tmux_with_timeout(
                &tmux_bin,
                &["send-keys", "-t", pane, "-l", &safe_prompt],
                tmux_timeout,
            )
            .await;
            let send_enter = match send_literal {
                Ok(out) if out.status.success() => {
                    // Brief settle delay so interactive TUIs (agy/pi) absorb the text before Enter.
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    run_tmux_with_timeout(
                        &tmux_bin,
                        &["send-keys", "-t", pane, "Enter"],
                        tmux_timeout,
                    )
                    .await
                }
                Ok(out) => {
                    return DeliveryReceipt {
                        transport: TransportKind::TmuxPane,
                        status: DeliveryStatus::TransportError(format!(
                            "tmux send-keys literal failed: {}",
                            String::from_utf8_lossy(&out.stderr).trim()
                        )),
                        detail: "send-keys literal failed".to_string(),
                        response_payload: None,
                    };
                }
                Err(e) => {
                    return DeliveryReceipt {
                        transport: TransportKind::TmuxPane,
                        status: DeliveryStatus::TransportError(e.clone()),
                        detail: e,
                        response_payload: None,
                    };
                }
            };

            match send_enter {
                Ok(out) if out.status.success() => DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::Delivered,
                    detail: format!(
                        "tmux pane {pane} verified clean draft_wait and injected wake prompt"
                    ),
                    response_payload: Some(json!({ "pane": pane, "osc": osc })),
                },
                Ok(out) => DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::TransportError(format!(
                        "tmux send-keys Enter failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    )),
                    detail: "send-keys Enter failed".to_string(),
                    response_payload: None,
                },
                Err(e) => DeliveryReceipt {
                    transport: TransportKind::TmuxPane,
                    status: DeliveryStatus::TransportError(e.clone()),
                    detail: e,
                    response_payload: None,
                },
            }
        })
    }
}

/// Persistent `portable-pty` session wrapper (strictly in `crates/orbitd`) tracking
/// `OSC 7501`/`7577` telemetry and `draft_wait` safety before wake injection.
pub struct PtySession {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    transcript: Arc<Mutex<String>>,
    _reader_thread: std::thread::JoinHandle<()>,
}

impl PtySession {
    pub fn spawn(program: &str, args: &[String], cwd: &Path) -> Result<Self, OrbitError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| OrbitError::invalid(format!("openpty failed: {e}")))?;

        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(cwd);
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| OrbitError::invalid(format!("pty spawn '{program}' failed: {e}")))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| OrbitError::invalid(format!("pty clone reader failed: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| OrbitError::invalid(format!("pty take writer failed: {e}")))?;
        let transcript = Arc::new(Mutex::new(String::new()));
        let transcript_bg = Arc::clone(&transcript);

        let reader_thread = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        if let Ok(mut guard) = transcript_bg.lock() {
                            guard.push_str(&chunk);
                        }
                    }
                }
            }
        });

        Ok(Self {
            child,
            writer,
            transcript,
            _reader_thread: reader_thread,
        })
    }

    pub fn transcript(&self) -> String {
        self.transcript
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn prompt_state(&self) -> OscPromptState {
        parse_osc_prompt_state(&self.transcript())
    }

    pub fn wait_for_output(&self, needle: &str, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if self.transcript().contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        self.transcript().contains(needle)
    }

    pub fn write_raw(&mut self, bytes: &[u8]) -> Result<(), OrbitError> {
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }

    /// Injects wake prompt ONLY when `OSC 7501`/`7577` and visible prompt line confirm
    /// there is no unsent human draft (`draft_wait`). Returns `Ok(false)` when deferred!
    pub fn try_inject_wake(&mut self, prompt_text: &str) -> Result<bool, OrbitError> {
        let text = self.transcript();
        let osc = parse_osc_prompt_state(&text);
        if osc.draft_non_empty || osc.is_busy_or_blocked() || has_unsent_draft(&text) {
            return Ok(false);
        }
        let line = format!("{prompt_text}\r");
        self.writer.write_all(line.as_bytes())?;
        self.writer.flush()?;
        Ok(true)
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }

    pub fn wait_exit(&mut self) -> Result<i32, OrbitError> {
        let status = self
            .child
            .wait()
            .map_err(|e| OrbitError::invalid(format!("pty wait failed: {e}")))?;
        // Allow reader thread a brief window to flush final output bytes before returning.
        std::thread::sleep(Duration::from_millis(25));
        Ok(i32::try_from(status.exit_code()).unwrap_or(1))
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Tier 2B: `portable-pty` wake transport (`orbit_pty`) enforcing `OSC 7501`/`7577` + `draft_wait`.
pub struct OrbitPtyTransport;

impl WakeTransport for OrbitPtyTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::OrbitPty
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(argv) = ctx.session.handle.as_deref().and_then(parse_cmd_handle) else {
                return DeliveryReceipt {
                    transport: TransportKind::OrbitPty,
                    status: DeliveryStatus::FailedClosed {
                        reason: "orbit_pty_unconfigured".to_string(),
                        detail: "orbit_pty seat has no cmd:<...> handle".to_string(),
                    },
                    detail: "missing orbit_pty handle".to_string(),
                    response_payload: None,
                };
            };

            let root = ctx.root.clone();
            let prompt = ctx.prompt_text.clone();
            let timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 20.0));
            let res = tokio::task::spawn_blocking(move || {
                let mut pty = PtySession::spawn(&argv[0], &argv[1..], &root)?;
                let deadline = Instant::now() + Duration::from_millis(600);
                while Instant::now() < deadline {
                    let osc = pty.prompt_state();
                    if osc.last_osc_code.is_some() || !pty.transcript().trim().is_empty() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                let osc_before = pty.prompt_state();
                if !pty.try_inject_wake(&prompt)? {
                    pty.kill();
                    return Ok::<DeliveryReceipt, OrbitError>(DeliveryReceipt {
                        transport: TransportKind::OrbitPty,
                        status: DeliveryStatus::DraftWaitDeferred,
                        detail: "draft_wait deferred PTY wake injection (unsent draft or busy)"
                            .to_string(),
                        response_payload: Some(json!({ "osc": osc_before })),
                    });
                }
                let acked = pty.wait_for_output("ORBIT_WAKE_ACK", timeout);
                let transcript = pty.transcript();
                pty.kill();
                Ok(DeliveryReceipt {
                    transport: TransportKind::OrbitPty,
                    status: DeliveryStatus::Delivered,
                    detail: if acked {
                        "orbit_pty verified clean draft_wait and observed ORBIT_WAKE_ACK"
                            .to_string()
                    } else {
                        "orbit_pty verified clean draft_wait and injected wake prompt".to_string()
                    },
                    response_payload: Some(json!({
                        "acked": acked,
                        "osc": osc_before,
                        "transcript_len": transcript.len(),
                    })),
                })
            })
            .await;

            match res {
                Ok(Ok(receipt)) => receipt,
                Ok(Err(e)) => DeliveryReceipt {
                    transport: TransportKind::OrbitPty,
                    status: DeliveryStatus::TransportError(e.message),
                    detail: "orbit_pty error".to_string(),
                    response_payload: None,
                },
                Err(e) => DeliveryReceipt {
                    transport: TransportKind::OrbitPty,
                    status: DeliveryStatus::TransportError(format!("pty task join error: {e}")),
                    detail: "pty join error".to_string(),
                    response_payload: None,
                },
            }
        })
    }
}

/// Tier 3A: Cold resume transport bounded strictly by `task.restart_limit`.
pub struct ColdResumeTransport;

impl WakeTransport for ColdResumeTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::ColdResume
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            if ctx.prior_cold_resumes >= ctx.restart_limit {
                return DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "restart_limit_exceeded".to_string(),
                        detail: format!(
                            "cold_resume restart_limit reached ({}/{}) for role '{}'",
                            ctx.prior_cold_resumes, ctx.restart_limit, ctx.target_role
                        ),
                    },
                    detail: "restart_limit exceeded".to_string(),
                    response_payload: None,
                };
            }
            let Some(argv) = ctx.session.handle.as_deref().and_then(parse_cmd_handle) else {
                return DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "cold_resume_unconfigured".to_string(),
                        detail: "cold_resume seat requires an explicit cmd:<...> resume handle"
                            .to_string(),
                    },
                    detail: "missing cold_resume handle".to_string(),
                    response_payload: None,
                };
            };

            let (program, args) = (&argv[0], &argv[1..]);
            let dur = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 60.0));
            let mut cmd = Command::new(program);
            cmd.args(args)
                .current_dir(&ctx.root)
                .env("ORBIT_TASK_ID", &ctx.task_id)
                .env("ORBIT_TARGET_ROLE", &ctx.target_role)
                .env("ORBIT_WAKE_PROMPT", &ctx.prompt_text);

            match tokio::time::timeout(dur, cmd.output()).await {
                Ok(Ok(out)) if out.status.success() => DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::Delivered,
                    detail: format!(
                        "cold_resume succeeded ({}/{})",
                        ctx.prior_cold_resumes + 1,
                        ctx.restart_limit
                    ),
                    response_payload: Some(json!({
                        "stdout": String::from_utf8_lossy(&out.stdout).trim(),
                    })),
                },
                Ok(Ok(out)) => DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "cold_resume_failed".to_string(),
                        detail: format!(
                            "cold_resume exited with {:?}: {}",
                            out.status.code(),
                            String::from_utf8_lossy(&out.stderr).trim()
                        ),
                    },
                    detail: "cold_resume non-zero exit".to_string(),
                    response_payload: None,
                },
                Ok(Err(e)) => DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "cold_resume_failed".to_string(),
                        detail: format!("cold_resume spawn failed: {e}"),
                    },
                    detail: format!("cold_resume spawn failed: {e}"),
                    response_payload: None,
                },
                Err(_) => DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "cold_resume_timeout".to_string(),
                        detail: "cold_resume command timed out".to_string(),
                    },
                    detail: "cold_resume timeout".to_string(),
                    response_payload: None,
                },
            }
        })
    }
}

/// Tier 3B: Explicit Decision Card fallback (never spawns).
pub struct ExternalCardTransport;

impl WakeTransport for ExternalCardTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::ExternalCard
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            DeliveryReceipt {
                transport: TransportKind::ExternalCard,
                status: DeliveryStatus::FailedClosed {
                    reason: "external_card_required".to_string(),
                    detail: format!(
                        "role '{}' on task '{}' uses external_card transport; open Human Gate Decision Card",
                        ctx.target_role, ctx.task_id
                    ),
                },
                detail: "external_card fallback".to_string(),
                response_payload: None,
            }
        })
    }
}

pub fn default_transport_for(kind: TransportKind) -> Arc<dyn WakeTransport> {
    match kind {
        TransportKind::PiRpc => Arc::new(PiRpcTransport),
        TransportKind::Acp => Arc::new(AcpTransport),
        TransportKind::TmuxPane => Arc::new(TmuxPaneTransport),
        TransportKind::OrbitPty => Arc::new(OrbitPtyTransport),
        TransportKind::ColdResume => Arc::new(ColdResumeTransport),
        TransportKind::ExternalCard => Arc::new(ExternalCardTransport),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_7501_and_7577_prompt_and_draft_wait_parsing() {
        let dirty = "output\n\x1b]7501;ready;draft=1\x07> half typed";
        let st = parse_osc_prompt_state(dirty);
        assert!(st.ready);
        assert!(st.draft_non_empty);
        assert_eq!(st.last_osc_code, Some(7501));
        assert!(has_unsent_draft(dirty));

        let clean = "\x1b]7577;idle;draft=0\x1b\\\n> ";
        let st2 = parse_osc_prompt_state(clean);
        assert!(st2.ready);
        assert!(!st2.draft_non_empty);
        assert_eq!(st2.last_osc_code, Some(7577));
        assert!(!has_unsent_draft(clean));
    }

    #[test]
    fn acp_resolves_cmd_handle_and_native_agy_subcommand() {
        let mut ctx = WakeContext {
            root: PathBuf::from("."),
            task_id: "t1".to_string(),
            target_role: "planner".to_string(),
            ticket: InboxMessage {
                id: "inb_1".to_string(),
                ts: "2026-12-25 00:00".to_string(),
                task_id: "t1".to_string(),
                slice_id: None,
                from_actor: "executor".to_string(),
                target_role: "planner".to_string(),
                kind: "wake".to_string(),
                summary: "wake".to_string(),
                board_revision: String::new(),
                op_id: None,
            },
            session: SessionRecord {
                task_id: "t1".to_string(),
                role: "planner".to_string(),
                session_id: "planner/p1".to_string(),
                harness: Some("antigravity".to_string()),
                transport: TransportKind::Acp,
                handle: Some("cmd:agy acp --stdio".to_string()),
                acp_session_id: Some("conv-123".to_string()),
                cwd: None,
                model: None,
                thinking: None,
                host: None,
                pid: None,
                liveness: orbit_core::v5::schema::LivenessState::Live,
                bound_at: "2026-12-25 00:00".to_string(),
                updated_at: "2026-12-25 00:00".to_string(),
            },
            prompt_text: "hello".to_string(),
            acp_permission_policy: AcpPermissionPolicy::Supervised,
            restart_limit: 2,
            prior_cold_resumes: 0,
            timeout_secs: 2.0,
        };
        assert_eq!(
            AcpTransport::resolve_adapter_argv(&ctx),
            Some(vec![
                "agy".to_string(),
                "acp".to_string(),
                "--stdio".to_string()
            ])
        );
        ctx.session.handle = None;
        if orbit_core::v5::acp_catalog::find_executable_in_path("agy").is_some() {
            assert_eq!(
                AcpTransport::resolve_adapter_argv(&ctx),
                Some(vec![
                    "agy".to_string(),
                    "acp".to_string(),
                    "--stdio".to_string()
                ])
            );
        }
    }

    #[test]
    fn footer_aware_draft_wait_and_bounded_wake_prompt() {
        let agy_idle = "done\n────────\n>\n────────\n╭─ READY ╱ agy\n╰─ ctx 60%";
        assert!(!has_unsent_draft(agy_idle));
        assert!(!has_tui_busy_footer(agy_idle));

        let agy_draft =
            "done\n────────\n> typing half a sentence\n────────\n╭─ READY ╱ agy\n╰─ ctx 60%";
        assert!(has_unsent_draft(agy_draft));

        let agy_working = "done\n────────\n>\n────────\n╭─ ⚙ WORKING [auto] ╱ agy\n╰─ ctx 60%";
        assert!(!has_unsent_draft(agy_working));
        assert!(has_tui_busy_footer(agy_working));

        let long_summary = "Completed Slice 2C\n".repeat(80);
        let prompt = build_wake_prompt(
            "orbit_opt",
            "planner",
            "executor/pi-1",
            &long_summary,
            "de94020b194595a0b46f3845",
        );
        assert!(!prompt.contains('\n'));
        assert!(prompt.chars().count() <= 240);
        assert!(prompt.contains("Read .orbit/tasks/orbit_opt/state.md (rev de94020b)"));
    }

    #[test]
    fn osc_7501_rev04_conformance_records_base64_bounds_and_query() {
        let msg_b64 = BASE64_STANDARD.encode("运行 cargo test 中 (CJK)");
        let title_b64 = BASE64_STANDARD.encode("Pi Agent");
        let stream = format!(
            "\x1b]7501;?\x1b\\\
             \x1b]7501;state=working:app=pi:id=task/sub:title={title_b64}:msg={msg_b64}\x1b\\\
             \x1b]7501;state=blocked:app=claude:id=perm1:kind=permission:msg={}\x07",
            BASE64_STANDARD.encode("Approve git push?")
        );
        let st = parse_osc_prompt_state(&stream);
        assert!(st.capability_query_seen);
        assert!(OscPromptState::capability_reply().starts_with("\x1b]7501;?:"));
        assert!(st.is_busy_or_blocked());
        assert!(!st.ready);
        assert_eq!(st.records.len(), 2);

        let pi_rec = st.records.get("task/sub").expect("pi record");
        assert_eq!(pi_rec.state, Some(Osc7501State::Working));
        assert_eq!(pi_rec.app.as_deref(), Some("pi"));
        assert_eq!(pi_rec.title.as_deref(), Some("Pi Agent"));
        assert_eq!(pi_rec.msg.as_deref(), Some("运行 cargo test 中 (CJK)"));

        let claude_rec = st.records.get("perm1").expect("claude record");
        assert_eq!(claude_rec.state, Some(Osc7501State::Blocked));
        assert_eq!(claude_rec.kind, Some(Osc7501BlockedKind::Permission));
        assert_eq!(claude_rec.msg.as_deref(), Some("Approve git push?"));
        assert_eq!(st.primary_status().map(|r| r.id.as_str()), Some("perm1"));

        // Clear perm1 and finish task/sub -> no longer busy.
        let cleared = format!(
            "{stream}\x1b]7501;state=clear:id=perm1\x1b\\\x1b]7501;state=done:app=pi:id=task/sub\x1b\\"
        );
        let st2 = parse_osc_prompt_state(&cleared);
        assert_eq!(st2.records.len(), 1);
        assert!(!st2.is_busy_or_blocked());
        assert!(st2.ready);

        // OSC 133;A clears transient working/blocked/idle but retains done/error.
        let with_prompt = "\x1b]7501;state=working:app=pi:id=w1\x1b\\\
             \x1b]7501;state=done:app=pi:id=d1\x1b\\\
             \x1b]133;A\x1b\\";
        let st3 = parse_osc_prompt_state(with_prompt);
        assert!(!st3.records.contains_key("w1"));
        assert!(st3.records.contains_key("d1"));
        assert!(!st3.is_busy_or_blocked());

        // Sequences exceeding 4096 bytes must be dropped safely.
        let huge = format!("\x1b]7501;state=working:id={}\x1b\\", "a".repeat(4100));
        let st_huge = parse_osc_prompt_state(&huge);
        assert!(st_huge.records.is_empty());
        assert!(!st_huge.is_busy_or_blocked());

        // Record table caps strictly at 256 active IDs.
        let mut many = String::new();
        for idx in 0..270 {
            many.push_str(&format!("\x1b]7501;state=idle:id=rec_{idx}\x1b\\"));
        }
        let st_many = parse_osc_prompt_state(&many);
        assert_eq!(st_many.records.len(), OSC_7501_MAX_RECORDS);
    }
}
