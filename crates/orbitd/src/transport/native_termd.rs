//! Tier 1 (Native): Orbit `termd` protocol transport (`native_termd`, RFC 0004 & RFC 0008).
//!
//! Connects directly to Orbit's headless `orbit-termd` runtime over `crates/orbit-protocol`
//! (`Orchestrator` role) without depending on `crates/orbit-termd` (keeping `orbitd`'s
//! crate dependency boundary strictly `{orbit-core, orbit-protocol}`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use orbit_core::v5::acp_events::now_epoch_ms;
use orbit_core::v5::seat_status::{
    SeatRuntimeState, SeatStatusSource, is_seat_status_fresh, read_seat_status,
};
use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use orbit_protocol::{
    AutomaticInputPayload, CAP_AUTOMATIC_INPUT, CAP_FRAMED_MUX_V1, CAP_NATIVE_TERMD,
    CAP_SEAT_STATUS_GUARD, ClientRole, DEFAULT_QUIET_WINDOW_MS, EndpointEnv, EndpointError,
    EndpointPlatform, ExternalSeatStatus, Frame, FrameDecoder, FrameKind, HelloParams, HelloResult,
    InjectWakeStatus, METHOD_HELLO, METHOD_PING, METHOD_SESSION_GET, METHOD_SESSION_GET_OP_RESULT,
    METHOD_SESSION_INJECT_WAKE, MIN_TERMD_PROTOCOL_VERSION, OpOutcome, PHASE1_MAX_LINE_BYTES,
    PingResult, RpcRequest, RpcResponse, SessionGetOpResultParams, SessionGetOpResultResult,
    SessionInjectWakeParams, SessionInjectWakeResult, SessionSummary, TERMD_PROTOCOL_VERSION,
    TermLiveness, TermdEndpoint, decode_ndjson_line, encode_ndjson_line, resolve_termd_endpoint,
    verify_server_hello,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::transport::{
    BackendProbe, BoxFuture, DeliveryReceipt, DeliveryStatus, ReadinessReport, ReadinessState,
    SeatModel, TransportConfig, WakeContext, WakeTransport, WatchClientRole, WatchTarget,
    safe_subprocess_timeout,
};
use crate::watchdog;

const PROBE_TIMEOUT: Duration = Duration::from_millis(800);
const WATCHDOG_TIMEOUT: Duration = Duration::from_millis(1_000);

/// Resolve the canonical cross-platform `termd` endpoint (`ORBIT_TERMD_SOCKET` > global settings > platform default).
pub fn resolve_termd_endpoint_for(
    cfg: Option<&TransportConfig>,
) -> Result<TermdEndpoint, EndpointError> {
    let settings_socket = cfg.and_then(|c| c.termd_socket.clone());
    let env = EndpointEnv::from_process(settings_socket);
    resolve_termd_endpoint(EndpointPlatform::current(), &env)
}

/// Backward-compatible display path helper for callers expecting a `PathBuf`.
pub fn resolve_termd_socket(cfg: Option<&TransportConfig>) -> PathBuf {
    match resolve_termd_endpoint_for(cfg) {
        Ok(ep) => PathBuf::from(ep.display_path()),
        Err(_) => PathBuf::from("termd.sock"),
    }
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

#[derive(Debug)]
enum WireErr {
    Connect(String),
    Rpc { code: i64, message: String },
    Protocol(String),
    Timeout,
}

impl std::fmt::Display for WireErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(msg) => write!(f, "connect failed: {msg}"),
            Self::Rpc { code, message } => write!(f, "rpc error ({code}): {message}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Self::Timeout => write!(f, "timed out communicating with termd"),
        }
    }
}

#[cfg(unix)]
type PlatformStream = tokio::net::UnixStream;
#[cfg(windows)]
type PlatformStream = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
async fn connect_platform_stream(endpoint: &TermdEndpoint) -> Result<PlatformStream, WireErr> {
    let TermdEndpoint::UnixSocket { path } = endpoint else {
        return Err(WireErr::Connect(
            "expected UnixSocket endpoint on Unix".to_string(),
        ));
    };
    tokio::net::UnixStream::connect(path)
        .await
        .map_err(|e| WireErr::Connect(format!("{}: {e}", path.display())))
}

#[cfg(windows)]
async fn connect_platform_stream(endpoint: &TermdEndpoint) -> Result<PlatformStream, WireErr> {
    let TermdEndpoint::NamedPipe { name } = endpoint else {
        return Err(WireErr::Connect(
            "expected NamedPipe endpoint on Windows".to_string(),
        ));
    };
    tokio::net::windows::named_pipe::ClientOptions::new()
        .open(name)
        .map_err(|e| WireErr::Connect(format!("{name}: {e}")))
}

struct OrchestratorWireClient<S = PlatformStream> {
    stream: S,
    decoder: FrameDecoder,
    next_id: AtomicU64,
    hello: HelloResult,
}

impl OrchestratorWireClient<PlatformStream> {
    async fn connect(endpoint: &TermdEndpoint, timeout: Duration) -> Result<Self, WireErr> {
        tokio::time::timeout(timeout, async {
            let stream = connect_platform_stream(endpoint).await?;
            Self::handshake(stream).await
        })
        .await
        .map_err(|_| WireErr::Timeout)?
    }
}

impl<S> OrchestratorWireClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    async fn handshake(stream: S) -> Result<Self, WireErr> {
        let mut reader = BufReader::new(stream);
        let hello_params = HelloParams {
            client_name: format!("orbitd/{}", env!("CARGO_PKG_VERSION")),
            client_role: ClientRole::Orchestrator,
            protocol_version: TERMD_PROTOCOL_VERSION,
            min_protocol_version: MIN_TERMD_PROTOCOL_VERSION,
            required_capabilities: vec![
                CAP_NATIVE_TERMD.to_string(),
                CAP_FRAMED_MUX_V1.to_string(),
                CAP_AUTOMATIC_INPUT.to_string(),
                CAP_SEAT_STATUS_GUARD.to_string(),
            ],
            remote_authority_required: false,
            framed: true,
        };
        let req = RpcRequest::new(
            1,
            METHOD_HELLO,
            Some(
                serde_json::to_value(&hello_params)
                    .map_err(|e| WireErr::Protocol(e.to_string()))?,
            ),
        );
        let wire = encode_ndjson_line(&req).map_err(|e| WireErr::Protocol(e.to_string()))?;
        reader
            .get_mut()
            .write_all(&wire)
            .await
            .map_err(|e| WireErr::Connect(e.to_string()))?;
        reader
            .get_mut()
            .flush()
            .await
            .map_err(|e| WireErr::Connect(e.to_string()))?;

        let line = read_bounded_line(&mut reader, PHASE1_MAX_LINE_BYTES).await?;
        if line.is_empty() {
            return Err(WireErr::Protocol(
                "termd closed connection during hello".to_string(),
            ));
        }
        let resp: RpcResponse =
            decode_ndjson_line(&line).map_err(|e| WireErr::Protocol(e.to_string()))?;
        if let Some(err) = resp.error {
            return Err(WireErr::Rpc {
                code: err.code,
                message: err.message,
            });
        }
        let hello: HelloResult = serde_json::from_value(
            resp.result
                .ok_or_else(|| WireErr::Protocol("missing hello result".to_string()))?,
        )
        .map_err(|e| WireErr::Protocol(e.to_string()))?;
        verify_server_hello(&hello_params, &hello).map_err(|e| WireErr::Protocol(e.to_string()))?;

        let mut decoder = FrameDecoder::new();
        let leftover = reader.buffer().to_vec();
        if !leftover.is_empty() {
            let len = leftover.len();
            reader.consume(len);
            decoder
                .try_push(&leftover)
                .map_err(|e| WireErr::Protocol(e.to_string()))?;
        }

        Ok(Self {
            stream: reader.into_inner(),
            decoder,
            next_id: AtomicU64::new(2),
            hello,
        })
    }

    async fn rpc<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<T, WireErr> {
        tokio::time::timeout(timeout, async {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let req = RpcRequest::new(id, method, params);
            let frame = Frame::control_json(&req).map_err(|e| WireErr::Protocol(e.to_string()))?;
            let encoded = frame
                .encode()
                .map_err(|e| WireErr::Protocol(e.to_string()))?;
            self.stream
                .write_all(&encoded)
                .await
                .map_err(|e| WireErr::Connect(e.to_string()))?;
            self.stream
                .flush()
                .await
                .map_err(|e| WireErr::Connect(e.to_string()))?;

            loop {
                while let Some(f) = self
                    .decoder
                    .next_frame()
                    .map_err(|e| WireErr::Protocol(e.to_string()))?
                {
                    if f.kind == FrameKind::ControlJson
                        && f.channel_id == 0
                        && let Ok(resp) = f.decode_json::<RpcResponse>()
                        && resp.id == json!(id)
                    {
                        if let Some(err) = resp.error {
                            return Err(WireErr::Rpc {
                                code: err.code,
                                message: err.message,
                            });
                        }
                        return serde_json::from_value(resp.result.unwrap_or(Value::Null))
                            .map_err(|e| WireErr::Protocol(e.to_string()));
                    }
                }
                let mut buf = [0u8; 8192];
                let n = self
                    .stream
                    .read(&mut buf)
                    .await
                    .map_err(|e| WireErr::Connect(e.to_string()))?;
                if n == 0 {
                    return Err(WireErr::Connect("termd closed connection".to_string()));
                }
                self.decoder
                    .try_push(&buf[..n])
                    .map_err(|e| WireErr::Protocol(e.to_string()))?;
            }
        })
        .await
        .map_err(|_| WireErr::Timeout)?
    }

    async fn ping(&mut self, timeout: Duration) -> Result<PingResult, WireErr> {
        self.rpc(METHOD_PING, None, timeout).await
    }

    async fn get_session(
        &mut self,
        term_id: &str,
        timeout: Duration,
    ) -> Result<SessionSummary, WireErr> {
        self.rpc(
            METHOD_SESSION_GET,
            Some(json!({ "term_id": term_id })),
            timeout,
        )
        .await
    }

    async fn inject_wake(
        &mut self,
        params: &SessionInjectWakeParams,
        timeout: Duration,
    ) -> Result<SessionInjectWakeResult, WireErr> {
        let val = serde_json::to_value(params).map_err(|e| WireErr::Protocol(e.to_string()))?;
        self.rpc(METHOD_SESSION_INJECT_WAKE, Some(val), timeout)
            .await
    }

    async fn get_op_result(
        &mut self,
        params: &SessionGetOpResultParams,
        timeout: Duration,
    ) -> Result<SessionGetOpResultResult, WireErr> {
        let val = serde_json::to_value(params).map_err(|e| WireErr::Protocol(e.to_string()))?;
        self.rpc(METHOD_SESSION_GET_OP_RESULT, Some(val), timeout)
            .await
    }
}

async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    max_bytes: usize,
) -> Result<Vec<u8>, WireErr> {
    let mut out = Vec::new();
    loop {
        let buf = reader
            .fill_buf()
            .await
            .map_err(|e| WireErr::Connect(e.to_string()))?;
        if buf.is_empty() {
            return Ok(out);
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len() + take > max_bytes {
                return Err(WireErr::Protocol("phase1 hello line too long".to_string()));
            }
            out.extend_from_slice(&buf[..take]);
            reader.consume(take);
            return Ok(out);
        }
        let len = buf.len();
        if out.len() + len > max_bytes {
            return Err(WireErr::Protocol("phase1 hello line too long".to_string()));
        }
        out.extend_from_slice(buf);
        reader.consume(len);
    }
}

/// Authoritative `termd` session lookup for `watchdog.rs` crash / recovery inspection.
pub(crate) async fn query_session_summary(
    handle: &str,
    cfg: &TransportConfig,
) -> Result<Option<SessionSummary>, String> {
    let Some(term_id) = parse_termd_handle(handle) else {
        return Ok(None);
    };
    let ep = resolve_termd_endpoint_for(Some(cfg)).map_err(|e| e.to_string())?;
    let mut client = OrchestratorWireClient::connect(&ep, WATCHDOG_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    match client.get_session(&term_id, WATCHDOG_TIMEOUT).await {
        Ok(summary) => Ok(Some(summary)),
        Err(WireErr::Rpc { code: -32004, .. }) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn fresh_external_seat_status(ctx: &WakeContext) -> Option<ExternalSeatStatus> {
    let status = read_seat_status(&ctx.root, &ctx.session.task_id, &ctx.session.seat_key())
        .ok()
        .flatten()?;
    if status.session_id != ctx.session.session_id {
        return None;
    }
    if !matches!(
        status.source,
        SeatStatusSource::Acp | SeatStatusSource::Hook | SeatStatusSource::Termd
    ) {
        return None;
    }
    if !is_seat_status_fresh(&status, now_epoch_ms()) {
        return None;
    }
    Some(match status.state {
        SeatRuntimeState::Idle => ExternalSeatStatus::Idle,
        SeatRuntimeState::Working => ExternalSeatStatus::Working,
        SeatRuntimeState::Blocked => ExternalSeatStatus::Blocked,
        SeatRuntimeState::Crashed => ExternalSeatStatus::Crashed,
        SeatRuntimeState::Stalled => ExternalSeatStatus::Stalled,
    })
}

fn map_inject_result(term_id: &str, res: SessionInjectWakeResult) -> DeliveryReceipt {
    let payload = serde_json::to_value(&res).ok();
    let (status, detail) = match res.status {
        InjectWakeStatus::Delivered => (
            DeliveryStatus::Delivered,
            format!("delivered wake to native_termd session '{term_id}'"),
        ),
        InjectWakeStatus::DuplicateOp => match res.recorded_status {
            Some(OpOutcome::Aborted) => (
                DeliveryStatus::Aborted {
                    reason: "aborted_by_human".to_string(),
                    detail: format!(
                        "native_termd duplicate_op for '{term_id}' had prior outcome aborted; refusing resend"
                    ),
                },
                format!("duplicate_op (prior aborted) on '{term_id}'"),
            ),
            Some(OpOutcome::Uncertain) => (
                DeliveryStatus::Unverifiable {
                    reason: "termd_write_uncertain".to_string(),
                    detail: format!(
                        "native_termd duplicate_op for '{term_id}' had prior outcome uncertain; manual confirmation required"
                    ),
                },
                format!("duplicate_op (prior uncertain) on '{term_id}'"),
            ),
            Some(OpOutcome::CanceledBeforeWrite) => (
                DeliveryStatus::DraftWaitDeferred,
                format!("native_termd '{term_id}' canceled_before_write (draft=true)"),
            ),
            Some(OpOutcome::Written) | None => (
                DeliveryStatus::Delivered,
                format!("native_termd duplicate_op already written on '{term_id}'"),
            ),
        },
        InjectWakeStatus::BusyDeferred => (
            DeliveryStatus::DraftWaitDeferred,
            format!("native_termd '{term_id}' busy_deferred (busy=true)"),
        ),
        InjectWakeStatus::DraftWaitDeferred => (
            DeliveryStatus::DraftWaitDeferred,
            format!("native_termd '{term_id}' draft_wait_deferred (draft=true)"),
        ),
        InjectWakeStatus::CanceledBeforeWrite => (
            DeliveryStatus::DraftWaitDeferred,
            format!("native_termd '{term_id}' canceled_before_write before PTY write (draft=true)"),
        ),
        InjectWakeStatus::Aborted => (
            DeliveryStatus::Aborted {
                reason: "aborted_by_human".to_string(),
                detail: format!(
                    "native_termd '{term_id}' aborted auto-wake after text write (human input / modal / busy during settle); CR withheld"
                ),
            },
            format!("native_termd '{term_id}' aborted_by_human"),
        ),
        InjectWakeStatus::Uncertain => (
            DeliveryStatus::Unverifiable {
                reason: "termd_write_uncertain".to_string(),
                detail: format!(
                    "native_termd '{term_id}' PTY write outcome uncertain (partial write or timeout); refusing automatic retry"
                ),
            },
            format!("native_termd '{term_id}' write outcome uncertain"),
        ),
        InjectWakeStatus::Exited | InjectWakeStatus::SeatAgentExited => (
            DeliveryStatus::FailedClosed {
                reason: "seat_offline".to_string(),
                detail: format!("native_termd session '{term_id}' has exited"),
            },
            format!("native_termd session '{term_id}' exited"),
        ),
        InjectWakeStatus::GenerationMismatch => (
            DeliveryStatus::FailedClosed {
                reason: "generation_mismatch".to_string(),
                detail: format!(
                    "native_termd session '{term_id}' generation mismatch (seat was restarted or replaced)"
                ),
            },
            format!("native_termd session '{term_id}' generation_mismatch"),
        ),
    };
    DeliveryReceipt {
        transport: TransportKind::NativeTermd,
        status,
        detail,
        response_payload: payload,
    }
}

/// Native Orbit `termd` transport (`native_termd`, RFC 0004 & RFC 0008).
pub struct NativeTermdTransport;

impl WakeTransport for NativeTermdTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::NativeTermd
    }

    fn probe<'a>(&'a self, cfg: &'a TransportConfig) -> BoxFuture<'a, BackendProbe> {
        Box::pin(async move {
            let ep = match resolve_termd_endpoint_for(Some(cfg)) {
                Ok(ep) => ep,
                Err(err) => {
                    return BackendProbe {
                        transport: TransportKind::NativeTermd,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: false,
                        version: None,
                        detail: format!(
                            "Interactive Terminal seat — invalid native_termd endpoint: {err}"
                        ),
                    };
                }
            };
            match OrchestratorWireClient::connect(&ep, PROBE_TIMEOUT).await {
                Ok(mut client) => match client.ping(PROBE_TIMEOUT).await {
                    Ok(ping) => BackendProbe {
                        transport: TransportKind::NativeTermd,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: true,
                        version: Some(client.hello.server_name.clone()),
                        detail: format!(
                            "Interactive Terminal seat — native Orbit termd reachable at {} (instance {})",
                            ep.display_path(),
                            ping.server_instance_id
                        ),
                    },
                    Err(err) => BackendProbe {
                        transport: TransportKind::NativeTermd,
                        seat_model: SeatModel::InteractiveTerminal,
                        available: false,
                        version: None,
                        detail: format!(
                            "Interactive Terminal seat — native Orbit termd ping failed at {} ({err})",
                            ep.display_path()
                        ),
                    },
                },
                Err(err) => BackendProbe {
                    transport: TransportKind::NativeTermd,
                    seat_model: SeatModel::InteractiveTerminal,
                    available: false,
                    version: None,
                    detail: format!(
                        "Interactive Terminal seat — native Orbit termd daemon not reachable at {} ({err})",
                        ep.display_path()
                    ),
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
            let cfg = TransportConfig::for_root(Some(&ctx.root));
            let ep = match resolve_termd_endpoint_for(Some(&cfg)) {
                Ok(ep) => ep,
                Err(err) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "termd_endpoint_invalid".to_string(),
                        },
                        detail: format!("invalid native_termd endpoint: {err}"),
                        payload: None,
                    };
                }
            };
            let timeout = safe_subprocess_timeout(ctx.timeout_secs);
            let mut client = match OrchestratorWireClient::connect(&ep, timeout).await {
                Ok(c) => c,
                Err(err) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "termd_unavailable".to_string(),
                        },
                        detail: format!(
                            "native_termd daemon unreachable at {} for term_id '{term_id}': {err}",
                            ep.display_path()
                        ),
                        payload: Some(json!({
                            "term_id": term_id,
                            "endpoint": ep.to_uri(),
                        })),
                    };
                }
            };

            let summary = match client.get_session(&term_id, timeout).await {
                Ok(s) => s,
                Err(WireErr::Rpc { code: -32004, .. }) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "termd_session_not_found".to_string(),
                        },
                        detail: format!(
                            "native_termd session '{term_id}' no longer exists on {}",
                            ep.display_path()
                        ),
                        payload: Some(json!({ "term_id": term_id })),
                    };
                }
                Err(err) => {
                    return ReadinessReport {
                        state: ReadinessState::FailedClosed {
                            reason: "termd_unavailable".to_string(),
                        },
                        detail: format!("session.get failed for '{term_id}': {err}"),
                        payload: Some(json!({ "term_id": term_id })),
                    };
                }
            };

            // Mandatory liveness + generation checks run BEFORE any soft deferral gate.
            if summary.liveness == TermLiveness::Exited {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "seat_offline".to_string(),
                    },
                    detail: format!("native_termd session '{term_id}' has exited"),
                    payload: serde_json::to_value(&summary).ok(),
                };
            }
            if let Some(expected_gen) = ctx.session.termd_generation
                && expected_gen != summary.generation
            {
                return ReadinessReport {
                    state: ReadinessState::FailedClosed {
                        reason: "generation_mismatch".to_string(),
                    },
                    detail: format!(
                        "native_termd generation mismatch for '{term_id}' (expected {expected_gen}, live {})",
                        summary.generation
                    ),
                    payload: serde_json::to_value(&summary).ok(),
                };
            }

            // Consult authoritative seat status (Hook / ACP / Termd OSC 7501).
            if let Some(gate) = watchdog::readiness(ctx) {
                return gate;
            }

            if summary
                .osc_7501_summary
                .as_deref()
                .is_some_and(|s| s.starts_with("working") || s.starts_with("blocked"))
            {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: format!(
                        "native_termd '{term_id}' osc_7501 busy=true ({})",
                        summary.osc_7501_summary.as_deref().unwrap_or("")
                    ),
                    payload: serde_json::to_value(&summary).ok(),
                };
            }
            if summary.draft_non_empty {
                return ReadinessReport {
                    state: ReadinessState::Deferred,
                    detail: format!("native_termd '{term_id}' draft_non_empty=true, draft=true"),
                    payload: serde_json::to_value(&summary).ok(),
                };
            }

            ReadinessReport {
                state: ReadinessState::Ready,
                detail: format!(
                    "native_termd session '{term_id}' ready (gen={}, {}x{})",
                    summary.generation, summary.cols, summary.rows
                ),
                payload: serde_json::to_value(&summary).ok(),
            }
        })
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(term_id) = ctx.session.handle.as_deref().and_then(parse_termd_handle) else {
                return DeliveryReceipt {
                    transport: TransportKind::NativeTermd,
                    status: DeliveryStatus::FailedClosed {
                        reason: "termd_handle_missing".to_string(),
                        detail: "native_termd seat has no term_id handle".to_string(),
                    },
                    detail: "native_termd seat has no term_id handle".to_string(),
                    response_payload: None,
                };
            };
            let cfg = TransportConfig::for_root(Some(&ctx.root));
            let ep = match resolve_termd_endpoint_for(Some(&cfg)) {
                Ok(ep) => ep,
                Err(err) => {
                    return DeliveryReceipt {
                        transport: TransportKind::NativeTermd,
                        status: DeliveryStatus::FailedClosed {
                            reason: "termd_endpoint_invalid".to_string(),
                            detail: err.to_string(),
                        },
                        detail: err.to_string(),
                        response_payload: None,
                    };
                }
            };
            let timeout = safe_subprocess_timeout(ctx.timeout_secs);
            let mut client = match OrchestratorWireClient::connect(&ep, timeout).await {
                Ok(c) => c,
                Err(err) => {
                    return DeliveryReceipt {
                        transport: TransportKind::NativeTermd,
                        status: DeliveryStatus::FailedClosed {
                            reason: "termd_unavailable".to_string(),
                            detail: format!("termd unreachable at {}: {err}", ep.display_path()),
                        },
                        detail: format!("termd unreachable: {err}"),
                        response_payload: None,
                    };
                }
            };

            let seat_status = fresh_external_seat_status(ctx);
            let params = SessionInjectWakeParams {
                term_id: term_id.clone(),
                expected_generation: ctx.session.termd_generation,
                input: AutomaticInputPayload {
                    ticket_id: ctx.ticket.id.clone(),
                    op_id: ctx.ticket.id.clone(),
                    text: ctx.prompt_text.clone(),
                    submit_cr: true,
                    require_idle: !ctx.ticket.force,
                    require_empty_draft: !ctx.ticket.force,
                    quiet_window_ms: if ctx.ticket.force {
                        0
                    } else {
                        DEFAULT_QUIET_WINDOW_MS
                    },
                    seat_status,
                },
            };

            match client.inject_wake(&params, timeout).await {
                Ok(res) => map_inject_result(&term_id, res),
                Err(WireErr::Rpc {
                    code: -32004,
                    message,
                }) => DeliveryReceipt {
                    transport: TransportKind::NativeTermd,
                    status: DeliveryStatus::FailedClosed {
                        reason: "termd_session_not_found".to_string(),
                        detail: message.clone(),
                    },
                    detail: message,
                    response_payload: None,
                },
                Err(WireErr::Timeout) | Err(WireErr::Connect(_)) => {
                    // Connection dropped or timed out AFTER sending `session.inject_wake`:
                    // query `session.get_op_result` once if reachable; otherwise fail closed as
                    // `Unverifiable` so orbitd NEVER auto-retries an ambiguous delivery!
                    if let Ok(mut check_client) =
                        OrchestratorWireClient::connect(&ep, PROBE_TIMEOUT).await
                        && let Ok(op_res) = check_client
                            .get_op_result(
                                &SessionGetOpResultParams {
                                    term_id: term_id.clone(),
                                    op_id: ctx.ticket.id.clone(),
                                    expected_generation: ctx.session.termd_generation,
                                },
                                PROBE_TIMEOUT,
                            )
                            .await
                    {
                        match op_res.outcome {
                            Some(OpOutcome::Written) => {
                                return DeliveryReceipt {
                                    transport: TransportKind::NativeTermd,
                                    status: DeliveryStatus::Delivered,
                                    detail: format!(
                                        "recovered written op_result for '{term_id}' after RPC disconnect"
                                    ),
                                    response_payload: serde_json::to_value(&op_res).ok(),
                                };
                            }
                            Some(OpOutcome::Aborted) => {
                                return DeliveryReceipt {
                                    transport: TransportKind::NativeTermd,
                                    status: DeliveryStatus::Aborted {
                                        reason: "aborted_by_human".to_string(),
                                        detail: format!(
                                            "recovered aborted op_result for '{term_id}'"
                                        ),
                                    },
                                    detail: format!("recovered aborted op_result for '{term_id}'"),
                                    response_payload: serde_json::to_value(&op_res).ok(),
                                };
                            }
                            _ => {}
                        }
                    }
                    DeliveryReceipt {
                        transport: TransportKind::NativeTermd,
                        status: DeliveryStatus::Unverifiable {
                            reason: "termd_rpc_ambiguous".to_string(),
                            detail: format!(
                                "native_termd inject_wake timed out or disconnected for '{term_id}'; outcome unverifiable (refusing auto-retry)"
                            ),
                        },
                        detail: format!(
                            "native_termd inject_wake outcome unverifiable for '{term_id}'"
                        ),
                        response_payload: None,
                    }
                }
                Err(err) => DeliveryReceipt {
                    transport: TransportKind::NativeTermd,
                    status: DeliveryStatus::FailedClosed {
                        reason: "termd_rpc_error".to_string(),
                        detail: err.to_string(),
                    },
                    detail: err.to_string(),
                    response_payload: None,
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
        let endpoint = resolve_termd_endpoint_for(Some(cfg))
            .map(|ep| ep.to_uri())
            .unwrap_or_else(|_| format!("unix://{}", resolve_termd_socket(Some(cfg)).display()));
        WatchTarget::NativeProtocolEndpoint {
            endpoint,
            term_id,
            role: WatchClientRole::Interactive,
        }
    }
}
