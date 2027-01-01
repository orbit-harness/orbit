//! Generic `AsyncRead + AsyncWrite` `orbit-termd` server loop, Channel-0 JSON-RPC 2.0
//! dispatcher, multi-connection channel multiplexing, and lock-safe idle self-exit.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use orbit_protocol::{
    AutomaticInputPayload, ClientRole, ClientSlotKey, EVENT_SESSION_CREATED, Frame, FrameDecoder,
    FrameKind, HelloParams, METHOD_HELLO, METHOD_PING, METHOD_SESSION_ATTACH,
    METHOD_SESSION_CLAIM_SIZE_LEADER, METHOD_SESSION_CREATE, METHOD_SESSION_DETACH,
    METHOD_SESSION_GET, METHOD_SESSION_GET_OP_RESULT, METHOD_SESSION_INJECT_WAKE,
    METHOD_SESSION_LIST, METHOD_SESSION_READ_SCREEN, METHOD_SESSION_TERMINATE,
    PHASE1_MAX_LINE_BYTES, PingResult, ProtocolCapabilities, ProtocolError, RpcNotification,
    RpcRequest, RpcResponse, SessionAttachParams, SessionCreateParams, SessionGetOpResultParams,
    SessionInjectWakeParams, SessionReadScreenParams, SessionSummary, TermLiveness, TermdEndpoint,
    decode_ndjson_line, encode_ndjson_line, negotiate_termd_hello, role_allows_method,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{RwLock, broadcast, mpsc, watch};

use crate::error::TermdError;
use crate::platform::{self, EndpointLock, IpcListener};
use crate::seat::{AttachOutcome, SeatHandle, SeatRuntimeConfig, now_epoch_ms, spawn_seat};

const RPC_ERR_INVALID_PARAMS: i64 = -32602;
const RPC_ERR_NOT_FOUND: i64 = -32004;
const RPC_ERR_INTERNAL: i64 = -32603;
pub const METHOD_SERVER_STOP: &str = "server.stop";

/// Derive the companion PID file path next to a `TermdEndpoint` (used by `orbit termd stop`
/// and `orbit termd status`).
pub fn pid_file_for_endpoint(endpoint: &TermdEndpoint) -> PathBuf {
    match endpoint {
        TermdEndpoint::UnixSocket { path } => {
            let mut os = path.as_os_str().to_os_string();
            os.push(".pid");
            PathBuf::from(os)
        }
        TermdEndpoint::NamedPipe { name } => {
            let clean: String = name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            std::env::temp_dir().join(format!("orbit-termd-{clean}.pid"))
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub server_name: String,
    pub idle_timeout: Option<Duration>,
    pub seat_config: SeatRuntimeConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_name: format!("orbit-termd/{}", env!("CARGO_PKG_VERSION")),
            idle_timeout: None,
            seat_config: SeatRuntimeConfig::default(),
        }
    }
}

/// Shared multi-connection `orbit-termd` server state.
pub struct TermdServer {
    pub server_name: String,
    pub server_instance_id: String,
    capabilities: ProtocolCapabilities,
    seat_config: SeatRuntimeConfig,
    sessions: RwLock<BTreeMap<String, SeatHandle>>,
    active_conns: AtomicUsize,
    next_conn_id: AtomicU64,
    next_session_seq: AtomicU64,
    event_tx: broadcast::Sender<RpcNotification>,
    shutdown_tx: watch::Sender<bool>,
}

impl TermdServer {
    pub fn new(config: ServerConfig) -> Arc<Self> {
        let (event_tx, _) = broadcast::channel(512);
        let (shutdown_tx, _) = watch::channel(false);
        let now = now_epoch_ms();
        let pid = std::process::id();
        let server_instance_id = format!("termd_{pid}_{now:x}");
        Arc::new(Self {
            server_name: config.server_name,
            server_instance_id,
            capabilities: ProtocolCapabilities::default(),
            seat_config: config.seat_config,
            sessions: RwLock::new(BTreeMap::new()),
            active_conns: AtomicUsize::new(0),
            next_conn_id: AtomicU64::new(1),
            next_session_seq: AtomicU64::new(1),
            event_tx,
            shutdown_tx,
        })
    }

    pub fn shutdown_subscribe(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    pub fn request_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub fn active_connection_count(&self) -> usize {
        self.active_conns.load(Ordering::SeqCst)
    }

    pub async fn session_summaries(&self) -> Vec<SessionSummary> {
        let handles: Vec<SeatHandle> = self.sessions.read().await.values().cloned().collect();
        let mut out = Vec::with_capacity(handles.len());
        for handle in handles {
            if let Ok(summary) = handle.summary().await {
                out.push(summary);
            }
        }
        out
    }

    pub async fn live_session_count(&self) -> usize {
        self.session_summaries()
            .await
            .into_iter()
            .filter(|s| s.liveness == TermLiveness::Live)
            .count()
    }

    pub async fn shutdown_all_sessions(&self) {
        let handles: Vec<SeatHandle> = {
            let mut map = self.sessions.write().await;
            std::mem::take(&mut *map).into_values().collect()
        };
        for handle in handles {
            let _ = handle.terminate().await;
        }
    }

    async fn get_handle(&self, term_id: &str) -> Result<SeatHandle, TermdError> {
        self.sessions
            .read()
            .await
            .get(term_id)
            .cloned()
            .ok_or_else(|| TermdError::SessionNotFound(term_id.to_string()))
    }
}

/// Bind `endpoint` (under advisory startup lock), write its companion PID file, serve until
/// `shutdown_rx` signals `true` or `config.idle_timeout` triggers lock-safe idle self-exit,
/// then clean up socket and PID files.
pub async fn serve(
    endpoint: TermdEndpoint,
    config: ServerConfig,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<(), TermdError> {
    let listener = {
        let _lock = EndpointLock::acquire(&endpoint, Duration::from_secs(5))?;
        platform::bind_listener(&endpoint)?
    };
    let pid_file = pid_file_for_endpoint(&endpoint);
    if let Some(parent) = pid_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&pid_file, format!("{}\n", std::process::id()));

    let server = TermdServer::new(config.clone());
    let res = serve_on_listener(server.clone(), listener, config.idle_timeout, shutdown_rx).await;

    server.shutdown_all_sessions().await;
    let _ = fs::remove_file(&pid_file);
    res
}

/// Serve connections on an already-bound `IpcListener` (useful for tests & custom launchers).
pub async fn serve_on_listener(
    server: Arc<TermdServer>,
    listener: IpcListener,
    idle_timeout: Option<Duration>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), TermdError> {
    let endpoint = listener.endpoint();
    let mut idle_since: Option<tokio::time::Instant> = None;
    let mut internal_shutdown_rx = server.shutdown_subscribe();

    loop {
        if *shutdown_rx.borrow() || *internal_shutdown_rx.borrow() {
            break;
        }

        let idle_tick = Duration::from_millis(250);
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok(stream) => {
                        idle_since = None;
                        let srv = Arc::clone(&server);
                        tokio::spawn(async move {
                            let _ = serve_connection(srv, stream).await;
                        });
                    }
                    Err(e) => {
                        return Err(e);
                    }
                }
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            changed = internal_shutdown_rx.changed() => {
                if changed.is_err() || *internal_shutdown_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(idle_tick), if idle_timeout.is_some() => {
                let limit = idle_timeout.unwrap();
                let no_conns = server.active_connection_count() == 0;
                let no_live = server.live_session_count().await == 0;
                if no_conns && no_live {
                    let since = idle_since.get_or_insert_with(tokio::time::Instant::now);
                    if since.elapsed() >= limit {
                        // Lock-safe idle self-exit: acquire endpoint lock, re-check empty,
                        // unlink socket while holding lock, then exit loop.
                        if let Ok(Some(_lock)) = EndpointLock::try_acquire(&endpoint)
                            && server.active_connection_count() == 0
                            && server.live_session_count().await == 0
                        {
                            listener.cleanup_socket();
                            break;
                        }
                    }
                } else {
                    idle_since = None;
                }
            }
        }
    }

    listener.cleanup_socket();
    Ok(())
}

/// Serve a single generic `AsyncRead + AsyncWrite` `orbit-protocol` connection.
pub async fn serve_connection<S>(server: Arc<TermdServer>, stream: S) -> Result<(), TermdError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let conn_id = server.next_conn_id.fetch_add(1, Ordering::Relaxed);
    server.active_conns.fetch_add(1, Ordering::SeqCst);
    let _conn_guard = ConnDropGuard {
        server: Arc::clone(&server),
    };

    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    // Phase 1: NDJSON `hello` handshake (bounded line length + 5s timeout).
    let mut line = Vec::new();
    let read_res = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let avail = reader.fill_buf().await?;
            if avail.is_empty() {
                return Ok::<usize, std::io::Error>(line.len());
            }
            if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
                let take = pos + 1;
                if line.len() + take > PHASE1_MAX_LINE_BYTES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "phase1 hello line exceeds limit",
                    ));
                }
                line.extend_from_slice(&avail[..take]);
                reader.consume(take);
                return Ok(line.len());
            }
            let take = avail.len();
            if line.len() + take > PHASE1_MAX_LINE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "phase1 hello line exceeds limit",
                ));
            }
            line.extend_from_slice(avail);
            reader.consume(take);
        }
    })
    .await;

    let bytes_read = match read_res {
        Ok(Ok(n)) if n > 0 => n,
        _ => return Ok(()),
    };
    let _ = bytes_read;

    let hello_req: RpcRequest = match decode_ndjson_line(&line) {
        Ok(r) => r,
        Err(e) => {
            let resp = RpcResponse::err(Value::Null, -32700, e.to_string(), None);
            let _ = write_half.write_all(&encode_ndjson_line(&resp)?).await;
            return Ok(());
        }
    };
    if hello_req.method != METHOD_HELLO {
        let resp = RpcResponse::err(
            hello_req.id,
            RPC_ERR_INVALID_PARAMS,
            "first Phase 1 request must be 'hello'",
            None,
        );
        let _ = write_half.write_all(&encode_ndjson_line(&resp)?).await;
        return Ok(());
    }
    let hello_params: HelloParams =
        match serde_json::from_value(hello_req.params.unwrap_or(Value::Null)) {
            Ok(p) => p,
            Err(e) => {
                let resp = RpcResponse::err(
                    hello_req.id,
                    RPC_ERR_INVALID_PARAMS,
                    format!("invalid hello params: {e}"),
                    None,
                );
                let _ = write_half.write_all(&encode_ndjson_line(&resp)?).await;
                return Ok(());
            }
        };

    let hello_result = match negotiate_termd_hello(
        &hello_params,
        &server.server_name,
        &server.server_instance_id,
        &server.capabilities,
    ) {
        Ok(r) => r,
        Err(err) => {
            let (code, data) = protocol_error_to_rpc(&err);
            let resp = RpcResponse::err(hello_req.id, code, err.to_string(), data);
            let _ = write_half.write_all(&encode_ndjson_line(&resp)?).await;
            let _ = write_half.flush().await;
            return Ok(());
        }
    };

    let ok_resp = RpcResponse::ok(hello_req.id, serde_json::to_value(&hello_result)?);
    write_half.write_all(&encode_ndjson_line(&ok_resp)?).await?;
    write_half.flush().await?;

    if !hello_result.framed {
        // Non-framed Phase 1 probe finished cleanly.
        return Ok(());
    }

    // Phase 2: 9-byte binary framed multiplexer.
    let client_role = hello_params.client_role;
    let client_name = hello_params.client_name;
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(512);

    let writer_task = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let Ok(encoded) = frame.encode() else {
                continue;
            };
            if write_half.write_all(&encoded).await.is_err() {
                break;
            }
            if write_half.flush().await.is_err() {
                break;
            }
        }
    });

    let mut notif_rx = server.event_tx.subscribe();
    let notif_tx = out_tx.clone();
    let notif_task = tokio::spawn(async move {
        loop {
            match notif_rx.recv().await {
                Ok(notif) => {
                    if let Ok(frame) = Frame::control_json(&notif)
                        && notif_tx.send(frame).await.is_err()
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let leftover = reader.buffer().to_vec();
    let leftover_len = leftover.len();
    reader.consume(leftover_len);
    let mut raw_read = reader.into_inner();
    let mut decoder = FrameDecoder::new();
    let mut conn_state = ConnState {
        conn_id,
        client_name,
        client_role,
        next_channel_id: 1,
        channels: BTreeMap::new(),
    };

    if !leftover.is_empty() && decoder.try_push(&leftover).is_ok() {
        while let Ok(Some(frame)) = decoder.next_frame() {
            dispatch_frame(&server, &mut conn_state, &out_tx, frame).await;
        }
    }

    let mut buf = [0u8; 16_384];
    loop {
        match raw_read.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if decoder.try_push(&buf[..n]).is_err() {
                    break;
                }
                loop {
                    match decoder.next_frame() {
                        Ok(Some(frame)) => {
                            dispatch_frame(&server, &mut conn_state, &out_tx, frame).await;
                        }
                        Ok(None) => break,
                        Err(_) => {
                            // Fail closed on framing violation.
                            drop(out_tx);
                            detach_all(&server, &mut conn_state).await;
                            notif_task.abort();
                            let _ = writer_task.await;
                            return Ok(());
                        }
                    }
                }
            }
        }
    }

    detach_all(&server, &mut conn_state).await;
    drop(out_tx);
    notif_task.abort();
    let _ = writer_task.await;
    Ok(())
}

struct ConnDropGuard {
    server: Arc<TermdServer>,
}

impl Drop for ConnDropGuard {
    fn drop(&mut self) {
        self.server.active_conns.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ConnState {
    conn_id: u64,
    client_name: String,
    client_role: ClientRole,
    next_channel_id: u32,
    channels: BTreeMap<u32, String>,
}

async fn detach_all(server: &TermdServer, conn: &mut ConnState) {
    let entries: Vec<(u32, String)> = std::mem::take(&mut conn.channels).into_iter().collect();
    for (channel_id, term_id) in entries {
        if let Ok(handle) = server.get_handle(&term_id).await {
            handle
                .detach(ClientSlotKey::new(conn.conn_id, channel_id))
                .await;
        }
    }
}

async fn dispatch_frame(
    server: &Arc<TermdServer>,
    conn: &mut ConnState,
    out_tx: &mpsc::Sender<Frame>,
    frame: Frame,
) {
    if frame.channel_id == 0 {
        if frame.kind != FrameKind::ControlJson {
            return;
        }
        let Ok(req) = frame.decode_json::<RpcRequest>() else {
            return;
        };
        if req.method == METHOD_SESSION_INJECT_WAKE {
            dispatch_inject_wake_async(server, conn.client_role, out_tx.clone(), req).await;
            return;
        }
        let (resp, post_frames) = dispatch_rpc(server, conn, out_tx, req).await;
        if let Ok(reply_frame) = Frame::control_json(&resp) {
            let _ = out_tx.send(reply_frame).await;
        }
        for extra in post_frames {
            let _ = out_tx.send(extra).await;
        }
        return;
    }

    let Some(term_id) = conn.channels.get(&frame.channel_id).cloned() else {
        return;
    };
    let Ok(handle) = server.get_handle(&term_id).await else {
        return;
    };
    let slot = ClientSlotKey::new(conn.conn_id, frame.channel_id);

    match frame.kind {
        FrameKind::DataIn => {
            if let Err(err) = handle.data_in(slot, frame.payload).await
                && let Ok(close) = Frame::close(
                    frame.channel_id,
                    &orbit_protocol::ClosePayload {
                        code: "role_forbidden".to_string(),
                        reason: err.to_string(),
                    },
                )
            {
                let _ = out_tx.send(close).await;
            }
        }
        FrameKind::Credit => {
            if let Ok(delta) = frame.decode_credit() {
                handle.credit(slot, delta).await;
            }
        }
        FrameKind::Resize => {
            if let Ok(resize) = frame.decode_resize() {
                handle.resize(slot, resize).await;
            }
        }
        FrameKind::Focus => {
            if let Ok(focused) = frame.decode_focus() {
                handle.focus(slot, focused).await;
            }
        }
        FrameKind::AutomaticInput => {
            if let Ok(input) = frame.decode_json::<AutomaticInputPayload>() {
                let params = SessionInjectWakeParams {
                    term_id,
                    expected_generation: None,
                    input,
                };
                let _ = handle.inject_wake(conn.client_role, params).await;
            }
        }
        _ => {}
    }
}

async fn dispatch_inject_wake_async(
    server: &Arc<TermdServer>,
    client_role: ClientRole,
    out_tx: mpsc::Sender<Frame>,
    req: RpcRequest,
) {
    if let Err(err) = role_allows_method(client_role, &req.method) {
        let (code, data) = protocol_error_to_rpc(&err);
        let resp = RpcResponse::err(req.id, code, err.to_string(), data);
        if let Ok(frame) = Frame::control_json(&resp) {
            let _ = out_tx.send(frame).await;
        }
        return;
    }
    let params: SessionInjectWakeParams =
        match serde_json::from_value(req.params.unwrap_or(Value::Null)) {
            Ok(p) => p,
            Err(e) => {
                let resp = RpcResponse::err(
                    req.id,
                    RPC_ERR_INVALID_PARAMS,
                    format!("invalid session.inject_wake params: {e}"),
                    None,
                );
                if let Ok(frame) = Frame::control_json(&resp) {
                    let _ = out_tx.send(frame).await;
                }
                return;
            }
        };
    let handle = match server.get_handle(&params.term_id).await {
        Ok(h) => h,
        Err(e) => {
            let resp = termd_error_to_rpc(req.id, e);
            if let Ok(frame) = Frame::control_json(&resp) {
                let _ = out_tx.send(frame).await;
            }
            return;
        }
    };
    tokio::spawn(async move {
        let resp = match handle.inject_wake(client_role, params).await {
            Ok(res) => RpcResponse::ok(req.id, serde_json::to_value(res).unwrap_or(Value::Null)),
            Err(e) => termd_error_to_rpc(req.id, e),
        };
        if let Ok(frame) = Frame::control_json(&resp) {
            let _ = out_tx.send(frame).await;
        }
    });
}

async fn dispatch_rpc(
    server: &Arc<TermdServer>,
    conn: &mut ConnState,
    out_tx: &mpsc::Sender<Frame>,
    req: RpcRequest,
) -> (RpcResponse, Vec<Frame>) {
    if req.method == METHOD_SERVER_STOP {
        if conn.client_role != ClientRole::Interactive {
            return (
                RpcResponse::err(
                    req.id,
                    -32001,
                    format!(
                        "role '{}' cannot call server.stop",
                        conn.client_role.as_str()
                    ),
                    None,
                ),
                Vec::new(),
            );
        }
        server.request_shutdown();
        return (
            RpcResponse::ok(req.id, json!({ "stopping": true })),
            Vec::new(),
        );
    }
    if let Err(err) = role_allows_method(conn.client_role, &req.method) {
        let (code, data) = protocol_error_to_rpc(&err);
        return (
            RpcResponse::err(req.id, code, err.to_string(), data),
            Vec::new(),
        );
    }

    match req.method.as_str() {
        METHOD_PING => {
            let res = PingResult {
                server_time_ms: now_epoch_ms(),
                server_instance_id: server.server_instance_id.clone(),
            };
            (
                RpcResponse::ok(req.id, serde_json::to_value(res).unwrap_or(Value::Null)),
                Vec::new(),
            )
        }
        METHOD_SESSION_LIST => {
            let list = server.session_summaries().await;
            (
                RpcResponse::ok(req.id, json!({ "sessions": list })),
                Vec::new(),
            )
        }
        METHOD_SESSION_GET => {
            let Some(term_id) = req
                .params
                .as_ref()
                .and_then(|v| v.get("term_id"))
                .and_then(Value::as_str)
            else {
                return (
                    RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, "missing term_id", None),
                    Vec::new(),
                );
            };
            match server.get_handle(term_id).await {
                Ok(handle) => match handle.summary().await {
                    Ok(summary) => (
                        RpcResponse::ok(
                            req.id,
                            serde_json::to_value(summary).unwrap_or(Value::Null),
                        ),
                        Vec::new(),
                    ),
                    Err(e) => (
                        RpcResponse::err(req.id, RPC_ERR_NOT_FOUND, e.to_string(), None),
                        Vec::new(),
                    ),
                },
                Err(e) => (
                    RpcResponse::err(req.id, RPC_ERR_NOT_FOUND, e.to_string(), None),
                    Vec::new(),
                ),
            }
        }
        METHOD_SESSION_CREATE => {
            let params: SessionCreateParams =
                match serde_json::from_value(req.params.unwrap_or(Value::Null)) {
                    Ok(p) => p,
                    Err(e) => {
                        return (
                            RpcResponse::err(
                                req.id,
                                RPC_ERR_INVALID_PARAMS,
                                format!("invalid session.create params: {e}"),
                                None,
                            ),
                            Vec::new(),
                        );
                    }
                };
            let seq = server.next_session_seq.fetch_add(1, Ordering::Relaxed);
            let term_id = format!("term_{seq:04}_{:x}", now_epoch_ms() & 0xffff_ffff);
            let generation = 1;
            match spawn_seat(
                term_id.clone(),
                generation,
                params,
                server.seat_config.clone(),
                server.event_tx.clone(),
            ) {
                Ok((handle, created)) => {
                    server
                        .sessions
                        .write()
                        .await
                        .insert(term_id.clone(), handle);
                    let _ = server.event_tx.send(RpcNotification::new(
                        EVENT_SESSION_CREATED,
                        Some(serde_json::to_value(&created).unwrap_or(Value::Null)),
                    ));
                    (
                        RpcResponse::ok(
                            req.id,
                            serde_json::to_value(created).unwrap_or(Value::Null),
                        ),
                        Vec::new(),
                    )
                }
                Err(e) => (
                    RpcResponse::err(req.id, RPC_ERR_INTERNAL, e.to_string(), None),
                    Vec::new(),
                ),
            }
        }
        METHOD_SESSION_ATTACH => {
            let params: SessionAttachParams =
                match serde_json::from_value(req.params.unwrap_or(Value::Null)) {
                    Ok(p) => p,
                    Err(e) => {
                        return (
                            RpcResponse::err(
                                req.id,
                                RPC_ERR_INVALID_PARAMS,
                                format!("invalid session.attach params: {e}"),
                                None,
                            ),
                            Vec::new(),
                        );
                    }
                };
            let handle = match server.get_handle(&params.term_id).await {
                Ok(h) => h,
                Err(e) => {
                    return (
                        RpcResponse::err(req.id, RPC_ERR_NOT_FOUND, e.to_string(), None),
                        Vec::new(),
                    );
                }
            };
            let channel_id = conn.next_channel_id;
            conn.next_channel_id = conn.next_channel_id.saturating_add(1).max(1);
            let slot = ClientSlotKey::new(conn.conn_id, channel_id);
            let term_id = params.term_id.clone();
            match handle
                .attach(
                    slot,
                    conn.client_name.clone(),
                    conn.client_role,
                    params,
                    out_tx.clone(),
                )
                .await
            {
                Ok(AttachOutcome {
                    result: attached,
                    initial_snapshot,
                }) => {
                    conn.channels.insert(channel_id, term_id);
                    let mut post = Vec::new();
                    if let Some(snap) = initial_snapshot
                        && let Ok(frame) = Frame::data_out(channel_id, snap)
                    {
                        post.push(frame);
                    }
                    (
                        RpcResponse::ok(
                            req.id,
                            serde_json::to_value(attached).unwrap_or(Value::Null),
                        ),
                        post,
                    )
                }
                Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
            }
        }
        METHOD_SESSION_DETACH => {
            let Some(channel_id) = req
                .params
                .as_ref()
                .and_then(|v| v.get("channel_id"))
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
            else {
                return (
                    RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, "missing channel_id", None),
                    Vec::new(),
                );
            };
            if let Some(term_id) = conn.channels.remove(&channel_id)
                && let Ok(handle) = server.get_handle(&term_id).await
            {
                handle
                    .detach(ClientSlotKey::new(conn.conn_id, channel_id))
                    .await;
            }
            (
                RpcResponse::ok(req.id, json!({ "detached": true })),
                Vec::new(),
            )
        }
        METHOD_SESSION_CLAIM_SIZE_LEADER => {
            let Some(channel_id) = req
                .params
                .as_ref()
                .and_then(|v| v.get("channel_id"))
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
            else {
                return (
                    RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, "missing channel_id", None),
                    Vec::new(),
                );
            };
            let Some(term_id) = conn.channels.get(&channel_id).cloned() else {
                return (
                    RpcResponse::err(
                        req.id,
                        RPC_ERR_NOT_FOUND,
                        format!("channel {channel_id} is not attached"),
                        None,
                    ),
                    Vec::new(),
                );
            };
            match server.get_handle(&term_id).await {
                Ok(handle) => match handle
                    .claim_size_leader(ClientSlotKey::new(conn.conn_id, channel_id))
                    .await
                {
                    Ok(ctrl) => (
                        RpcResponse::ok(req.id, serde_json::to_value(ctrl).unwrap_or(Value::Null)),
                        Vec::new(),
                    ),
                    Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
                },
                Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
            }
        }
        METHOD_SESSION_INJECT_WAKE => {
            let params: SessionInjectWakeParams =
                match serde_json::from_value(req.params.unwrap_or(Value::Null)) {
                    Ok(p) => p,
                    Err(e) => {
                        return (
                            RpcResponse::err(
                                req.id,
                                RPC_ERR_INVALID_PARAMS,
                                format!("invalid session.inject_wake params: {e}"),
                                None,
                            ),
                            Vec::new(),
                        );
                    }
                };
            match server.get_handle(&params.term_id).await {
                Ok(handle) => match handle.inject_wake(conn.client_role, params).await {
                    Ok(res) => (
                        RpcResponse::ok(req.id, serde_json::to_value(res).unwrap_or(Value::Null)),
                        Vec::new(),
                    ),
                    Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
                },
                Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
            }
        }
        METHOD_SESSION_GET_OP_RESULT => {
            let params: SessionGetOpResultParams =
                match serde_json::from_value(req.params.unwrap_or(Value::Null)) {
                    Ok(p) => p,
                    Err(e) => {
                        return (
                            RpcResponse::err(
                                req.id,
                                RPC_ERR_INVALID_PARAMS,
                                format!("invalid session.get_op_result params: {e}"),
                                None,
                            ),
                            Vec::new(),
                        );
                    }
                };
            match server.get_handle(&params.term_id).await {
                Ok(handle) => match handle
                    .get_op_result(params.op_id, params.expected_generation)
                    .await
                {
                    Ok(res) => (
                        RpcResponse::ok(req.id, serde_json::to_value(res).unwrap_or(Value::Null)),
                        Vec::new(),
                    ),
                    Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
                },
                Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
            }
        }
        METHOD_SESSION_READ_SCREEN => {
            let params: SessionReadScreenParams =
                match serde_json::from_value(req.params.unwrap_or(Value::Null)) {
                    Ok(p) => p,
                    Err(e) => {
                        return (
                            RpcResponse::err(
                                req.id,
                                RPC_ERR_INVALID_PARAMS,
                                format!("invalid session.read_screen params: {e}"),
                                None,
                            ),
                            Vec::new(),
                        );
                    }
                };
            match server.get_handle(&params.term_id).await {
                Ok(handle) => match handle.read_screen(params).await {
                    Ok(res) => (
                        RpcResponse::ok(req.id, serde_json::to_value(res).unwrap_or(Value::Null)),
                        Vec::new(),
                    ),
                    Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
                },
                Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
            }
        }
        METHOD_SESSION_TERMINATE => {
            let Some(term_id) = req
                .params
                .as_ref()
                .and_then(|v| v.get("term_id"))
                .and_then(Value::as_str)
            else {
                return (
                    RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, "missing term_id", None),
                    Vec::new(),
                );
            };
            let handle = server.sessions.write().await.remove(term_id);
            match handle {
                Some(h) => match h.terminate().await {
                    Ok(summary) => (
                        RpcResponse::ok(
                            req.id,
                            serde_json::to_value(summary).unwrap_or(Value::Null),
                        ),
                        Vec::new(),
                    ),
                    Err(e) => (termd_error_to_rpc(req.id, e), Vec::new()),
                },
                None => (
                    RpcResponse::err(
                        req.id,
                        RPC_ERR_NOT_FOUND,
                        format!("session not found: {term_id}"),
                        None,
                    ),
                    Vec::new(),
                ),
            }
        }
        other => (
            RpcResponse::err(
                req.id,
                -32601,
                format!("unsupported RPC method '{other}'"),
                None,
            ),
            Vec::new(),
        ),
    }
}

fn protocol_error_to_rpc(err: &ProtocolError) -> (i64, Option<Value>) {
    match err {
        ProtocolError::RoleForbidden { code, .. } => (
            -32001,
            Some(json!({ "code": code, "error": err.to_string() })),
        ),
        ProtocolError::HandshakeRejected {
            code,
            fallback_allowed,
            ..
        } => (
            -32002,
            Some(json!({ "code": code, "fallback_allowed": fallback_allowed })),
        ),
        _ => (RPC_ERR_INVALID_PARAMS, None),
    }
}

fn termd_error_to_rpc(id: Value, err: TermdError) -> RpcResponse {
    match err {
        TermdError::Protocol(ref pe) => {
            let (code, data) = protocol_error_to_rpc(pe);
            RpcResponse::err(id, code, pe.to_string(), data)
        }
        TermdError::SessionNotFound(tid) => RpcResponse::err(
            id,
            RPC_ERR_NOT_FOUND,
            format!("session not found: {tid}"),
            None,
        ),
        other => RpcResponse::err(id, RPC_ERR_INTERNAL, other.to_string(), None),
    }
}
