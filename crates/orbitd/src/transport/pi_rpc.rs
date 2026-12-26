//! Tier 1A: Pi NDJSON RPC transport waiting explicitly on `agent_settled` before sending prompt.

use std::time::Duration;

use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::transport::{
    BoxFuture, DeliveryReceipt, DeliveryStatus, TransportConfig, WakeContext, WakeTransport,
    WatchTarget, parse_cmd_handle, split_shell_words,
};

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

    fn watch_target(&self, _seat: &SessionRecord, _cfg: &TransportConfig) -> WatchTarget {
        WatchTarget::NotSupported {
            reason: "Headless Pi RPC seat — does not attach to a terminal window".to_string(),
        }
    }
}
