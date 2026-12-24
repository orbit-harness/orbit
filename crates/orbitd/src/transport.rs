//! 3-Tier `WakeTransport` abstraction and concrete implementations:
//! - Tier 1A: `PiRpcTransport` (NDJSON RPC waiting on `agent_settled`)
//! - Tier 1B: `AcpTransport` (capability-detected JSON-RPC `initialize` -> `session/prompt`)
//! - Tier 2A: `TmuxPaneTransport` (`tmux capture-pane` + `OSC 7501`/`7577` + `draft_wait`)
//! - Tier 2B: `OrbitPtyTransport` + `PtySession` (`portable-pty` strictly in `orbitd`)
//! - Tier 3:  `ColdResumeTransport` (bounded by `restart_limit`) & `ExternalCardTransport`

use std::future::Future;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orbit_core::OrbitError;
use orbit_core::v5::schema::InboxMessage;
use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OscPromptState {
    pub ready: bool,
    pub saw_ready_signal: bool,
    pub draft_non_empty: bool,
    pub last_osc_code: Option<u16>,
    pub raw_markers: Vec<String>,
}

/// Parse `OSC 7501` and `OSC 7577` terminal prompt/draft telemetry markers from a byte/text stream.
///
/// Recognized OSC payloads (terminated by BEL `\x07` or ST `\x1b\\`):
/// - `\x1b]7501;idle\x07`, `\x1b]7501;ready;draft=0\x07`, `\x1b]7501;busy\x07`
/// - `\x1b]7577;prompt;draft=1\x07`, `\x1b]7577;draft=hello\x07`, `\x1b]7577;draft=0\x07`
pub fn parse_osc_prompt_state(stream: &str) -> OscPromptState {
    let mut state = OscPromptState::default();
    let bytes = stream.as_bytes();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == 0x1b && bytes[i + 1] == b']' {
            let start = i + 2;
            let mut end = start;
            let mut next_i = bytes.len();
            while end < bytes.len() {
                if bytes[end] == 0x07 {
                    next_i = end + 1;
                    break;
                }
                if bytes[end] == 0x1b && end + 1 < bytes.len() && bytes[end + 1] == b'\\' {
                    next_i = end + 2;
                    break;
                }
                end += 1;
            }
            if next_i <= bytes.len() && end > start {
                let body = &stream[start..end];
                if let Some((code_str, rest)) = body.split_once(';')
                    && let Ok(code) = code_str.parse::<u16>()
                    && (code == 7501 || code == 7577)
                {
                    state.last_osc_code = Some(code);
                    state.raw_markers.push(format!("{code};{rest}"));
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
            }
            i = next_i;
            continue;
        }
        i += 1;
    }
    state
}

/// Strip ANSI CSI/OSC escape sequences and check whether the bottom prompt line
/// contains unsent human draft text (Tier 2 `draft_wait` safety check).
pub fn has_unsent_draft(pane_text: &str) -> bool {
    let cleaned = strip_ansi_sequences(pane_text);
    let Some(last) = cleaned
        .lines()
        .rev()
        .map(str::trim_end)
        .find(|line| !line.trim().is_empty())
    else {
        return false;
    };
    let trimmed = last.trim_start();
    for prefix in ["> ", "❯ ", "$ ", "pi> ", "orbit> ", "codex> ", "claude> "] {
        if let Some(after) = trimmed.strip_prefix(prefix) {
            return !after.trim().is_empty();
        }
    }
    false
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

/// Tier 1B: Capability-detected ACP transport (`codex-acp` / `claude-agent-acp` / explicit `cmd:`).
pub struct AcpTransport;

impl AcpTransport {
    fn resolve_adapter_argv(ctx: &WakeContext) -> Option<Vec<String>> {
        if let Some(argv) = ctx.session.handle.as_deref().and_then(parse_cmd_handle) {
            return Some(argv);
        }
        if let Ok(cmd) = std::env::var("ORBIT_ACP_CMD") {
            let argv = split_shell_words(&cmd);
            if !argv.is_empty() {
                return Some(argv);
            }
        }
        let bin = match ctx.session.harness.as_deref() {
            Some("codex") => "codex-acp",
            Some("claude-code") | Some("claude") => "claude-agent-acp",
            _ => return None,
        };
        if which_exists(bin) {
            Some(vec![bin.to_string()])
        } else {
            None
        }
    }
}

fn which_exists(bin: &str) -> bool {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin);
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

impl WakeTransport for AcpTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::Acp
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(argv) = Self::resolve_adapter_argv(ctx) else {
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_unavailable".to_string(),
                        detail: "no ACP adapter binary detected (codex-acp / claude-agent-acp) and no cmd: handle configured".to_string(),
                    },
                    detail: "acp adapter unavailable".to_string(),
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
            let dur = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 30.0));

            let init_req = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "client": "orbitd",
                    "protocolVersion": 1
                }
            });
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

            let mut init_line = String::new();
            let init_ok = matches!(
                tokio::time::timeout(dur, reader.read_line(&mut init_line)).await,
                Ok(Ok(n)) if n > 0
            );
            if !init_ok {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_unavailable".to_string(),
                        detail: "ACP adapter did not respond to initialize probe".to_string(),
                    },
                    detail: "initialize timeout/eof".to_string(),
                    response_payload: None,
                };
            }

            let init_val: Value = match serde_json::from_str(init_line.trim()) {
                Ok(v) => v,
                Err(e) => {
                    let _ = child.start_kill();
                    return DeliveryReceipt {
                        transport: TransportKind::Acp,
                        status: DeliveryStatus::FailedClosed {
                            reason: "acp_unavailable".to_string(),
                            detail: format!("invalid ACP initialize JSON: {e}"),
                        },
                        detail: "invalid initialize JSON".to_string(),
                        response_payload: None,
                    };
                }
            };
            let caps = &init_val["result"]["capabilities"];
            let supports_prompt = caps.get("session_prompt").and_then(Value::as_bool) == Some(true)
                || caps.get("prompt").and_then(Value::as_bool) == Some(true);
            if !supports_prompt {
                let _ = child.start_kill();
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_capability_missing".to_string(),
                        detail: "ACP adapter lacks session/prompt capability".to_string(),
                    },
                    detail: "missing ACP prompt capability".to_string(),
                    response_payload: Some(init_val),
                };
            }

            let prompt_req = json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/prompt",
                "params": {
                    "task_id": ctx.task_id,
                    "ticket_id": ctx.ticket.id,
                    "role": ctx.target_role,
                    "session_id": ctx.session.session_id,
                    "text": ctx.prompt_text,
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
            drop(stdin);

            let mut resp_line = String::new();
            let got_resp = matches!(
                tokio::time::timeout(dur, reader.read_line(&mut resp_line)).await,
                Ok(Ok(n)) if n > 0
            );
            let _ = child.wait().await;
            if !got_resp {
                return DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_no_ack".to_string(),
                        detail: "ACP adapter did not acknowledge session/prompt".to_string(),
                    },
                    detail: "missing ACP ack".to_string(),
                    response_payload: None,
                };
            }
            let resp_val: Value = serde_json::from_str(resp_line.trim()).unwrap_or(Value::Null);
            let delivered = resp_val.get("error").is_none()
                && (resp_val["result"].get("accepted").and_then(Value::as_bool) == Some(true)
                    || resp_val["result"].get("ok").and_then(Value::as_bool) == Some(true));
            if delivered {
                DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::Delivered,
                    detail: "ACP adapter verified capability and delivered session/prompt"
                        .to_string(),
                    response_payload: Some(resp_val),
                }
            } else {
                DeliveryReceipt {
                    transport: TransportKind::Acp,
                    status: DeliveryStatus::FailedClosed {
                        reason: "acp_prompt_rejected".to_string(),
                        detail: format!("ACP session/prompt rejected: {resp_val}"),
                    },
                    detail: "ACP prompt rejected".to_string(),
                    response_payload: Some(resp_val),
                }
            }
        })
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

            let capture = match Command::new(&tmux_bin)
                .args(["capture-pane", "-p", "-e", "-t", pane])
                .output()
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
                            detail: format!("failed to run '{tmux_bin}': {e}"),
                        },
                        detail: format!("tmux spawn failed: {e}"),
                        response_payload: None,
                    };
                }
            };

            let osc = parse_osc_prompt_state(&capture);
            let draft_detected = osc.draft_non_empty || has_unsent_draft(&capture);
            let busy_detected = osc.saw_ready_signal && !osc.ready;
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

            let send_literal = Command::new(&tmux_bin)
                .args(["send-keys", "-t", pane, "-l", &ctx.prompt_text])
                .output()
                .await;
            let send_enter = match send_literal {
                Ok(out) if out.status.success() => {
                    Command::new(&tmux_bin)
                        .args(["send-keys", "-t", pane, "Enter"])
                        .output()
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
                        status: DeliveryStatus::TransportError(format!(
                            "tmux send-keys error: {e}"
                        )),
                        detail: format!("send-keys error: {e}"),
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
                    status: DeliveryStatus::TransportError(format!(
                        "tmux send-keys Enter error: {e}"
                    )),
                    detail: format!("send-keys Enter error: {e}"),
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
        if osc.draft_non_empty || (osc.saw_ready_signal && !osc.ready) || has_unsent_draft(&text) {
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
}
