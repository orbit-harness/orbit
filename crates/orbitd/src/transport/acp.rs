//! Tier 1B: Production Agent Client Protocol (ACP v1, JSON-RPC 2.0 over stdio) transport.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use orbit_core::install::resolve_acp_profile;
use orbit_core::storage::{JsonlDirStorage, OpenCardRequest, OpenMode, Storage};
use orbit_core::v5::acp_catalog::{find_acp_harness, resolve_acp_command};
use orbit_core::v5::acp_events::{
    AcpLiveEvent, AcpLiveEventKind, append_acp_live_event, now_epoch_ms, now_hms_local,
};
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::schema::{AcpPermissionPolicy, CardOption, CardStatus, DecisionCardKind};
use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::acp_client::{
    build_initialize_request, collect_stderr_summary, extract_auth_methods,
    extract_permission_options, format_auth_hint, format_session_update_log_line, is_auth_error,
    is_workspace_safe_permission_for_task, parse_session_update_live_event, response_matches_id,
    spawn_stderr_collector, supports_load_session, supports_resume_session,
    terminate_child_bounded,
};
use crate::transport::{
    BoxFuture, DeliveryReceipt, DeliveryStatus, TransportConfig, WakeContext, WakeTransport,
    WatchTarget, parse_cmd_handle, split_shell_words,
};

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
                                        if is_workspace_safe_permission_for_task(
                                            params,
                                            &seat_cwd,
                                            &ctx.root,
                                            &ctx.task_id,
                                        ) && let Some(allow) =
                                            opts.iter().find(|o| o.kind == "allow_once").or_else(
                                                || opts.iter().find(|o| o.kind == "allow_always"),
                                            )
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

    fn watch_target(&self, seat: &SessionRecord, _cfg: &TransportConfig) -> WatchTarget {
        let resume_hint = match (seat.harness.as_deref(), seat.acp_session_id.as_deref()) {
            (Some(harness), Some(sid)) => {
                if let Some(cmd) =
                    orbit_core::v5::acp_catalog::format_cold_resume_command(harness, sid)
                {
                    format!("; resume via `{cmd}`")
                } else {
                    format!("; resume session `{sid}` in your harness CLI")
                }
            }
            _ => String::new(),
        };
        WatchTarget::NotSupported {
            reason: format!(
                "Headless ACP seat — monitor structured thoughts/tools and [PERM] cards in `orbit tui` Live (cannot attach a terminal window directly{resume_hint})"
            ),
        }
    }
}
