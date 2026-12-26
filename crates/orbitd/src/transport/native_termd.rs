//! Tier 1 (Future Native): Orbit `termd` protocol transport (`native_termd`).
//!
//! Connects to Orbit's own `termd` PTY runtime over `crates/orbit-protocol` (RFC 0004).
//! Until Stage 04 wires the live `termd` binary, this transport cleanly reports its
//! availability probe (checking `ORBIT_TERMD_SOCKET` / `cfg.termd_socket` / default
//! state socket), exposes typed `WatchTarget::NativeProtocolEndpoint`, and fails closed
//! on delivery when `termd` is not running.

use std::path::PathBuf;

use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde_json::json;

use crate::transport::{
    BackendProbe, BoxFuture, DeliveryReceipt, DeliveryStatus, ReadinessReport, ReadinessState,
    SeatModel, TransportConfig, WakeContext, WakeTransport, WatchClientRole, WatchTarget,
};

pub fn resolve_termd_socket(cfg: Option<&TransportConfig>) -> PathBuf {
    if let Ok(env_sock) = std::env::var("ORBIT_TERMD_SOCKET")
        && !env_sock.trim().is_empty()
    {
        return PathBuf::from(env_sock.trim());
    }
    if let Some(c) = cfg
        && let Some(sock) = c.termd_socket.as_deref().filter(|s| !s.trim().is_empty())
    {
        return PathBuf::from(sock.trim());
    }
    let home = std::env::var_os("ORBIT_HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local")
        .join("state")
        .join("orbit")
        .join("termd.sock")
}

/// Parse a `native_termd` handle (`termd://<term_id>` or raw `<term_id>`).
pub fn parse_termd_handle(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let id = trimmed
        .strip_prefix("termd://")
        .or_else(|| trimmed.strip_prefix("native_termd://"))
        .unwrap_or(trimmed)
        .trim();
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return None;
    }
    Some(id.to_string())
}

/// Native Orbit `termd` transport (`native_termd`, RFC 0004).
pub struct NativeTermdTransport;

impl WakeTransport for NativeTermdTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::NativeTermd
    }

    fn probe<'a>(&'a self, cfg: &'a TransportConfig) -> BoxFuture<'a, BackendProbe> {
        Box::pin(async move {
            let sock = resolve_termd_socket(Some(cfg));
            let exists = sock.exists();
            BackendProbe {
                transport: TransportKind::NativeTermd,
                seat_model: SeatModel::InteractiveTerminal,
                available: exists,
                version: if exists {
                    Some("orbit-protocol/v1".to_string())
                } else {
                    None
                },
                detail: if exists {
                    format!(
                        "Interactive Terminal seat — native Orbit termd socket found at {}",
                        sock.display()
                    )
                } else {
                    format!(
                        "Interactive Terminal seat — native Orbit termd daemon not running (expected socket {})",
                        sock.display()
                    )
                },
            }
        })
    }

    fn check_readiness<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, ReadinessReport> {
        Box::pin(async move {
            let Some(term_id) = ctx.session.handle.as_deref().and_then(parse_termd_handle) else {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "termd_handle_missing".to_string(),
                    },
                    detail: "native_termd seat has no term_id handle (e.g. termd://<term_id>)"
                        .to_string(),
                    payload: None,
                };
            };
            let sock = resolve_termd_socket(None);
            ReadinessReport {
                state: ReadinessState::FailedClosed {
                    reason: "termd_unavailable".to_string(),
                },
                detail: format!(
                    "native_termd daemon is not yet connected for term_id '{term_id}' (socket {})",
                    sock.display()
                ),
                payload: Some(json!({
                    "term_id": term_id,
                    "socket": sock.display().to_string(),
                })),
            }
        })
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let readiness = self.check_readiness(ctx).await;
            match readiness.state {
                ReadinessState::FailedClosed { reason } => DeliveryReceipt {
                    transport: TransportKind::NativeTermd,
                    status: DeliveryStatus::FailedClosed {
                        reason,
                        detail: readiness.detail.clone(),
                    },
                    detail: readiness.detail,
                    response_payload: readiness.payload,
                },
                ReadinessState::Deferred => DeliveryReceipt {
                    transport: TransportKind::NativeTermd,
                    status: DeliveryStatus::DraftWaitDeferred,
                    detail: readiness.detail,
                    response_payload: readiness.payload,
                },
                ReadinessState::Ready => DeliveryReceipt {
                    transport: TransportKind::NativeTermd,
                    status: DeliveryStatus::FailedClosed {
                        reason: "termd_unavailable".to_string(),
                        detail: "native_termd delivery protocol not yet connected".to_string(),
                    },
                    detail: "native_termd not yet connected".to_string(),
                    response_payload: readiness.payload,
                },
            }
        })
    }

    fn watch_target(&self, seat: &SessionRecord, cfg: &TransportConfig) -> WatchTarget {
        let Some(term_id) = seat.handle.as_deref().and_then(parse_termd_handle) else {
            return WatchTarget::NotSupported {
                reason: "native_termd seat has no term_id handle".to_string(),
            };
        };
        let sock = resolve_termd_socket(Some(cfg));
        WatchTarget::NativeProtocolEndpoint {
            endpoint: format!("unix://{}", sock.display()),
            term_id,
            role: WatchClientRole::Observer,
        }
    }
}
