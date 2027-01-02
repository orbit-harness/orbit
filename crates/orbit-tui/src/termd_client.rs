//! UI-agnostic async `orbit-protocol` client for `orbit-termd`.
//!
//! Strictly ZERO UI-framework or host-state imports so this module can be
//! extracted directly into `crates/orbit-client` for `orbit-ade` Desktop & Mobile clients.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use orbit_protocol::{
    CAP_CREDIT_FLOW_CONTROL, CAP_FRAMED_MUX_V1, CAP_NATIVE_TERMD, CAP_OBSERVER_MODE,
    CAP_OSC_7501_V04, CAP_RESYNC_BARRIER_V1, CAP_SCROLL_VIEW, CAP_TERM_MODES, ClientRole,
    DEFAULT_ATTACH_CREDIT_BYTES, EVENT_CREDIT_NEEDED, EVENT_FACTS_CHANGED, EVENT_SESSION_CREATED,
    EVENT_SESSION_EXITED, EndpointEnv, EndpointPlatform, Frame, FrameDecoder, FrameKind,
    HelloParams, HelloResult, INITIAL_REPAINT_BURST_CAP_BYTES, METHOD_HELLO, METHOD_PING,
    METHOD_SESSION_ATTACH, METHOD_SESSION_CLAIM_SIZE_LEADER, METHOD_SESSION_CREATE,
    METHOD_SESSION_DETACH, METHOD_SESSION_READ_SCREEN, METHOD_SESSION_TERMINATE,
    MIN_TERMD_PROTOCOL_VERSION, PHASE1_MAX_LINE_BYTES, ResizePayload, ResyncPayload,
    RpcNotification, RpcRequest, RpcResponse, SessionAttachParams, SessionAttachResult,
    SessionCreateParams, SessionCreateResult, SessionFacts, SessionReadScreenParams,
    SessionReadScreenResult, SizeControlPayload, SnapshotMode, TERMD_PROTOCOL_VERSION,
    TermdEndpoint, WireTermModes, decode_ndjson_line, encode_ndjson_line, resolve_termd_endpoint,
    verify_server_hello,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

const CREDIT_REPLENISH_THRESHOLD: u32 = 65_536;
const SUBTHRESHOLD_CREDIT_FLUSH_DELAY: Duration = Duration::from_millis(40);
const CLIENT_NAME: &str = concat!("orbit-tui/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone)]
struct ChannelCreditState {
    server_credit: u32,
    in_flight_unacked: u32,
    acked_since_flush: u32,
    pending_snapshot_deficit: Option<u32>,
}

impl ChannelCreditState {
    fn new(required_credit_bytes: Option<u32>) -> Self {
        Self {
            server_credit: DEFAULT_ATTACH_CREDIT_BYTES,
            in_flight_unacked: 0,
            acked_since_flush: 0,
            pending_snapshot_deficit: required_credit_bytes
                .map(|b| b.min(INITIAL_REPAINT_BURST_CAP_BYTES)),
        }
    }

    fn has_subthreshold_pending(&self) -> bool {
        self.in_flight_unacked == 0
            && self.acked_since_flush > 0
            && DEFAULT_ATTACH_CREDIT_BYTES.saturating_sub(self.server_credit) > 0
    }
}

fn maybe_flush_credit(
    ch: u32,
    state: &mut ChannelCreditState,
    out_tx: &mpsc::UnboundedSender<Frame>,
    force_subthreshold: bool,
) {
    // 1. If the server withheld a large snapshot (>256 KiB, <=4 MiB), grant the exact
    //    bounded one-time deficit ONLY once the consumer has drained all in-flight bytes.
    if state.in_flight_unacked == 0
        && let Some(deficit) = state.pending_snapshot_deficit.take()
    {
        let cap_room = INITIAL_REPAINT_BURST_CAP_BYTES.saturating_sub(state.server_credit);
        let grant = deficit.min(cap_room);
        if grant > 0
            && let Ok(credit_frame) = Frame::credit(ch, grant)
        {
            let _ = out_tx.send(credit_frame);
            state.server_credit = state.server_credit.saturating_add(grant);
            state.acked_since_flush = 0;
        }
        return;
    }

    // 2. Normal consumer-driven streaming window replenishment back up to 256 KiB.
    let room = DEFAULT_ATTACH_CREDIT_BYTES.saturating_sub(state.server_credit);
    if room == 0 {
        if state.in_flight_unacked == 0 {
            state.acked_since_flush = 0;
        }
        return;
    }
    let grant = state.acked_since_flush.min(room);
    if (grant >= CREDIT_REPLENISH_THRESHOLD
        || (force_subthreshold && state.in_flight_unacked == 0 && grant > 0))
        && let Ok(credit_frame) = Frame::credit(ch, grant)
    {
        let _ = out_tx.send(credit_frame);
        state.server_credit = state.server_credit.saturating_add(grant);
        state.acked_since_flush = state.acked_since_flush.saturating_sub(grant);
    }
}

/// Commands sent by a frontend (`orbit-tui`, future desktop/mobile UI) to the background client.
#[derive(Debug)]
pub enum TermdClientCommand {
    Attach {
        term_id: String,
        size_leader_eligible: bool,
    },
    Detach {
        term_id: String,
    },
    DataIn {
        term_id: String,
        bytes: Vec<u8>,
    },
    Resize {
        term_id: String,
        cols: u16,
        rows: u16,
    },
    /// Claim Size Leader for `term_id` and resize the PTY to `(cols, rows)` once granted
    /// (only emits `RESIZE` if the server's current PTY size differs).
    ClaimSizeLeader {
        term_id: String,
        cols: u16,
        rows: u16,
    },
    Focus {
        term_id: String,
        focused: bool,
    },
    ReadScreen {
        term_id: String,
        start_abs_line: u64,
        rows: u16,
    },
    /// Consumer acknowledgment that `bytes` of `DataOut` were drained into the local VT mirror,
    /// allowing `termd_client` to replenish `CREDIT` strictly after UI consumption.
    AckBytes {
        term_id: String,
        bytes: u32,
    },
    /// Nudge the reconnect loop immediately after starting `orbit termd serve`.
    WakeConnect,
    Shutdown,
}

/// UI-agnostic events emitted by the `orbit-termd` protocol client.
#[derive(Debug, Clone)]
pub enum TermdClientEvent {
    Connected {
        server_instance_id: String,
    },
    Disconnected {
        reason: String,
    },
    Attached {
        term_id: String,
        channel_id: u32,
        generation: u64,
        history_end_line: u64,
        modes: WireTermModes,
        facts: SessionFacts,
        size_control: SizeControlPayload,
    },
    DataOut {
        term_id: String,
        bytes: Vec<u8>,
    },
    Resync {
        term_id: String,
        payload: ResyncPayload,
    },
    FactsChanged {
        term_id: String,
        facts: SessionFacts,
    },
    SizeControl {
        term_id: String,
        payload: SizeControlPayload,
    },
    /// Emitted when our own `session.claim_size_leader` RPC succeeds.
    SizeLeaderClaimed {
        term_id: String,
        payload: SizeControlPayload,
    },
    SessionExited {
        term_id: String,
        exit_code: Option<i32>,
        signal: Option<String>,
    },
    ScreenHistory {
        term_id: String,
        result: SessionReadScreenResult,
    },
    ChannelClosed {
        term_id: String,
        reason: String,
    },
}

/// Cloneable handle to the background `termd` connection task.
#[derive(Clone)]
pub struct TermdClientHandle {
    cmd_tx: mpsc::UnboundedSender<TermdClientCommand>,
}

impl TermdClientHandle {
    pub fn spawn(
        endpoint: TermdEndpoint,
        role: ClientRole,
        event_tx: mpsc::UnboundedSender<TermdClientEvent>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        tokio::spawn(client_supervisor_loop(endpoint, role, cmd_rx, event_tx));
        Self { cmd_tx }
    }

    /// Spawn a single-connection client directly over an arbitrary async stream (e.g. `tokio::io::duplex`)
    /// for deterministic protocol, delayed-ACK, and backpressure testing without OS sockets.
    pub fn spawn_on_stream<S>(
        stream: S,
        role: ClientRole,
        event_tx: mpsc::UnboundedSender<TermdClientEvent>,
    ) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let (stream, decoder, hello) = match perform_hello(stream, role).await {
                Ok(v) => v,
                Err(reason) => {
                    let _ = event_tx.send(TermdClientEvent::Disconnected { reason });
                    return;
                }
            };
            let _ = event_tx.send(TermdClientEvent::Connected {
                server_instance_id: hello.server_instance_id.clone(),
            });
            let mut desired_attach: Option<(String, bool, u64)> = None;
            let mut next_attach_epoch: u64 = 1;
            let mut pending_cmds: Vec<TermdClientCommand> = Vec::new();
            let _ = run_connected_session(
                stream,
                decoder,
                role,
                &mut desired_attach,
                &mut next_attach_epoch,
                &mut pending_cmds,
                &mut cmd_rx,
                &event_tx,
            )
            .await;
            let _ = event_tx.send(TermdClientEvent::Disconnected {
                reason: "stream closed".to_string(),
            });
        });
        Self { cmd_tx }
    }

    pub fn send(&self, cmd: TermdClientCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn attach(&self, term_id: String, size_leader_eligible: bool) {
        self.send(TermdClientCommand::Attach {
            term_id,
            size_leader_eligible,
        });
    }

    pub fn detach(&self, term_id: String) {
        self.send(TermdClientCommand::Detach { term_id });
    }

    pub fn data_in(&self, term_id: String, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.send(TermdClientCommand::DataIn { term_id, bytes });
        }
    }

    pub fn resize(&self, term_id: String, cols: u16, rows: u16) {
        self.send(TermdClientCommand::Resize {
            term_id,
            cols,
            rows,
        });
    }

    pub fn claim_size_leader(&self, term_id: String, cols: u16, rows: u16) {
        self.send(TermdClientCommand::ClaimSizeLeader {
            term_id,
            cols,
            rows,
        });
    }

    pub fn focus(&self, term_id: String, focused: bool) {
        self.send(TermdClientCommand::Focus { term_id, focused });
    }

    pub fn read_screen(&self, term_id: String, start_abs_line: u64, rows: u16) {
        self.send(TermdClientCommand::ReadScreen {
            term_id,
            start_abs_line,
            rows,
        });
    }

    pub fn ack_bytes(&self, term_id: String, bytes: u32) {
        if bytes > 0 {
            self.send(TermdClientCommand::AckBytes { term_id, bytes });
        }
    }

    pub fn wake_connect(&self) {
        self.send(TermdClientCommand::WakeConnect);
    }

    pub fn shutdown(&self) {
        self.send(TermdClientCommand::Shutdown);
    }
}

/// Resolve the canonical `termd` endpoint for the current environment & global settings.
pub fn resolve_endpoint(settings_socket: Option<String>) -> Result<TermdEndpoint, String> {
    let env = EndpointEnv::from_process(settings_socket);
    resolve_termd_endpoint(EndpointPlatform::current(), &env).map_err(|e| e.to_string())
}

/// Parse `termd://<id>` into `<id>`.
pub fn parse_termd_handle(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let id = trimmed
        .strip_prefix("termd://")
        .or_else(|| trimmed.strip_prefix("native_termd://"))?
        .trim();
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return None;
    }
    Some(id.to_string())
}

#[cfg(unix)]
type PlatformStream = tokio::net::UnixStream;
#[cfg(windows)]
type PlatformStream = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
async fn connect_platform(endpoint: &TermdEndpoint) -> Result<PlatformStream, String> {
    let TermdEndpoint::UnixSocket { path } = endpoint else {
        return Err("expected UnixSocket endpoint on Unix".to_string());
    };
    tokio::net::UnixStream::connect(path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(windows)]
async fn connect_platform(endpoint: &TermdEndpoint) -> Result<PlatformStream, String> {
    let TermdEndpoint::NamedPipe { name } = endpoint else {
        return Err("expected NamedPipe endpoint on Windows".to_string());
    };
    tokio::net::windows::named_pipe::ClientOptions::new()
        .open(name)
        .map_err(|e| format!("{name}: {e}"))
}

async fn perform_hello<S>(
    stream: S,
    role: ClientRole,
) -> Result<(S, FrameDecoder, HelloResult), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(stream);
    let mut required_caps = vec![
        CAP_NATIVE_TERMD.to_string(),
        CAP_FRAMED_MUX_V1.to_string(),
        CAP_OSC_7501_V04.to_string(),
        CAP_CREDIT_FLOW_CONTROL.to_string(),
        CAP_SCROLL_VIEW.to_string(),
        CAP_TERM_MODES.to_string(),
        CAP_RESYNC_BARRIER_V1.to_string(),
    ];
    if role == ClientRole::Observer {
        required_caps.push(CAP_OBSERVER_MODE.to_string());
    }
    let params = HelloParams {
        client_name: CLIENT_NAME.to_string(),
        client_role: role,
        protocol_version: TERMD_PROTOCOL_VERSION,
        min_protocol_version: MIN_TERMD_PROTOCOL_VERSION,
        required_capabilities: required_caps,
        remote_authority_required: false,
        framed: true,
    };
    let req = RpcRequest::new(
        1,
        METHOD_HELLO,
        Some(serde_json::to_value(&params).map_err(|e| e.to_string())?),
    );
    let wire = encode_ndjson_line(&req).map_err(|e| e.to_string())?;
    reader
        .get_mut()
        .write_all(&wire)
        .await
        .map_err(|e| e.to_string())?;
    reader.get_mut().flush().await.map_err(|e| e.to_string())?;

    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf().await.map_err(|e| e.to_string())?;
        if buf.is_empty() {
            return Err("termd closed connection during hello".to_string());
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if line.len() + take > PHASE1_MAX_LINE_BYTES {
                return Err("phase1 hello line too long".to_string());
            }
            line.extend_from_slice(&buf[..take]);
            reader.consume(take);
            break;
        }
        let len = buf.len();
        if line.len() + len > PHASE1_MAX_LINE_BYTES {
            return Err("phase1 hello line too long".to_string());
        }
        line.extend_from_slice(buf);
        reader.consume(len);
    }

    let resp: RpcResponse = decode_ndjson_line(&line).map_err(|e| e.to_string())?;
    if let Some(err) = resp.error {
        return Err(format!("hello rpc error ({}): {}", err.code, err.message));
    }
    let hello: HelloResult = serde_json::from_value(
        resp.result
            .ok_or_else(|| "missing hello result".to_string())?,
    )
    .map_err(|e| e.to_string())?;
    verify_server_hello(&params, &hello).map_err(|e| e.to_string())?;

    let mut decoder = FrameDecoder::new();
    let leftover = reader.buffer().to_vec();
    if !leftover.is_empty() {
        let len = leftover.len();
        reader.consume(len);
        decoder.try_push(&leftover).map_err(|e| e.to_string())?;
    }
    Ok((reader.into_inner(), decoder, hello))
}

pub async fn probe_termd(endpoint: &TermdEndpoint) -> bool {
    let fut = async {
        let stream = connect_platform(endpoint).await.ok()?;
        let (mut stream, mut decoder, _hello) =
            perform_hello(stream, ClientRole::Interactive).await.ok()?;
        let req = RpcRequest::new(2, METHOD_PING, None);
        let frame = Frame::control_json(&req).ok()?;
        let encoded = frame.encode().ok()?;
        stream.write_all(&encoded).await.ok()?;
        stream.flush().await.ok()?;
        let mut buf = [0u8; 4096];
        loop {
            while let Ok(Some(f)) = decoder.next_frame() {
                if f.kind == FrameKind::ControlJson
                    && f.channel_id == 0
                    && let Ok(resp) = f.decode_json::<RpcResponse>()
                    && resp.id == json!(2)
                {
                    return Some(resp.error.is_none());
                }
            }
            let n = stream.read(&mut buf).await.ok()?;
            if n == 0 {
                return None;
            }
            decoder.try_push(&buf[..n]).ok()?;
        }
    };
    tokio::time::timeout(Duration::from_millis(500), fut)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Ensure a local `orbit termd serve` daemon is running before creating a new native session.
pub async fn ensure_termd_running(endpoint: &TermdEndpoint) -> Result<(), String> {
    if probe_termd(endpoint).await {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| format!("resolve orbit binary: {e}"))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["termd", "serve", "--socket", &endpoint.display_path()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid()` is async-signal-safe and detaches `termd` so closing `orbit-tui`
        // never sends SIGHUP to live native agent sessions.
        unsafe {
            cmd.pre_exec(|| {
                unsafe extern "C" {
                    fn setsid() -> i32;
                }
                let _ = setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    cmd.spawn()
        .map_err(|e| format!("spawn `orbit termd serve`: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if probe_termd(endpoint).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!(
        "timed out waiting for `orbit termd serve` on {}",
        endpoint.display_path()
    ))
}

/// One-shot RPC helper for spawning a native `termd` session (auto-starting `termd` if needed).
pub async fn create_session_oneshot(
    endpoint: &TermdEndpoint,
    params: SessionCreateParams,
) -> Result<SessionCreateResult, String> {
    ensure_termd_running(endpoint).await?;
    let stream = connect_platform(endpoint).await?;
    let (mut stream, mut decoder, _hello) = perform_hello(stream, ClientRole::Interactive).await?;
    let req = RpcRequest::new(
        2,
        METHOD_SESSION_CREATE,
        Some(serde_json::to_value(&params).map_err(|e| e.to_string())?),
    );
    let encoded = Frame::control_json(&req)
        .and_then(|f| f.encode())
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&encoded)
        .await
        .map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;

    let mut buf = [0u8; 8192];
    let resp: RpcResponse = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            while let Some(f) = decoder.next_frame().map_err(|e| e.to_string())? {
                if f.kind == FrameKind::ControlJson
                    && f.channel_id == 0
                    && let Ok(r) = f.decode_json::<RpcResponse>()
                    && r.id == json!(2)
                {
                    return Ok::<RpcResponse, String>(r);
                }
            }
            let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("termd closed connection during session.create".to_string());
            }
            decoder.try_push(&buf[..n]).map_err(|e| e.to_string())?;
        }
    })
    .await
    .map_err(|_| "timed out waiting for session.create".to_string())??;

    if let Some(err) = resp.error {
        return Err(format!(
            "session.create failed ({}): {}",
            err.code, err.message
        ));
    }
    serde_json::from_value(resp.result.unwrap_or(Value::Null)).map_err(|e| e.to_string())
}

/// Stop the local `orbit termd` daemon cleanly via `orbit termd stop --socket <endpoint>`.
pub async fn stop_termd_oneshot(endpoint: &TermdEndpoint) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("resolve orbit binary: {e}"))?;
    let sock = endpoint.display_path();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(exe)
            .args(["termd", "stop", "--socket", &sock])
            .stdin(Stdio::null())
            .output()
    })
    .await
    .map_err(|e| format!("join termd stop task: {e}"))?
    .map_err(|e| format!("run `orbit termd stop`: {e}"))?;
    if output.status.success() {
        let msg = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(if msg.is_empty() {
            "Stopped orbit-termd".to_string()
        } else {
            msg
        })
    } else {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("`orbit termd stop` exited with {}", output.status)
        } else {
            err
        })
    }
}

/// One-shot helper terminating a `termd` session (rollback on bind failure or cleanup on seat retire).
pub async fn terminate_session_oneshot(endpoint: &TermdEndpoint, term_id: &str) {
    let Ok(stream) = connect_platform(endpoint).await else {
        return;
    };
    let Ok((mut stream, mut decoder, _hello)) =
        perform_hello(stream, ClientRole::Interactive).await
    else {
        return;
    };
    let req = RpcRequest::new(
        2,
        METHOD_SESSION_TERMINATE,
        Some(json!({ "term_id": term_id })),
    );
    let Ok(encoded) = Frame::control_json(&req).and_then(|f| f.encode()) else {
        return;
    };
    if stream.write_all(&encoded).await.is_err() || stream.flush().await.is_err() {
        return;
    }
    let mut buf = [0u8; 4096];
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            while let Ok(Some(f)) = decoder.next_frame() {
                if f.kind == FrameKind::ControlJson
                    && f.channel_id == 0
                    && let Ok(r) = f.decode_json::<RpcResponse>()
                    && r.id == json!(2)
                {
                    return;
                }
            }
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    if decoder.try_push(&buf[..n]).is_err() {
                        return;
                    }
                }
            }
        }
    })
    .await;
}

enum PendingRpc {
    Attach {
        term_id: String,
        epoch: u64,
    },
    ClaimSizeLeader {
        term_id: String,
        channel_id: u32,
        resize: Option<(u16, u16)>,
    },
    ReadScreen {
        term_id: String,
    },
    Ignore,
}

async fn client_supervisor_loop(
    endpoint: TermdEndpoint,
    role: ClientRole,
    mut cmd_rx: mpsc::UnboundedReceiver<TermdClientCommand>,
    event_tx: mpsc::UnboundedSender<TermdClientEvent>,
) {
    let mut desired_attach: Option<(String, bool, u64)> = None;
    let mut next_attach_epoch: u64 = 1;
    let mut pending_cmds: Vec<TermdClientCommand> = Vec::new();

    loop {
        // Wait until we either have an attach target or can connect cleanly.
        let connect_res = connect_platform(&endpoint).await;
        let stream = match connect_res {
            Ok(s) => s,
            Err(_) => {
                // Idle backoff while termd is not yet running; keep tracking latest desired attach.
                tokio::select! {
                    maybe_cmd = cmd_rx.recv() => {
                        match maybe_cmd {
                            Some(TermdClientCommand::Shutdown) | None => return,
                            Some(TermdClientCommand::Attach { term_id, size_leader_eligible }) => {
                                next_attach_epoch = next_attach_epoch.wrapping_add(1).max(1);
                                desired_attach = Some((term_id, size_leader_eligible, next_attach_epoch));
                            }
                            Some(TermdClientCommand::Detach { term_id }) => {
                                next_attach_epoch = next_attach_epoch.wrapping_add(1).max(1);
                                if desired_attach.as_ref().is_some_and(|(t, _, _)| t == &term_id) {
                                    desired_attach = None;
                                }
                            }
                            Some(_) => {}
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(600)) => {}
                }
                continue;
            }
        };

        let (stream, decoder, hello) = match perform_hello(stream, role).await {
            Ok(v) => v,
            Err(reason) => {
                let _ = event_tx.send(TermdClientEvent::Disconnected { reason });
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
        };

        let _ = event_tx.send(TermdClientEvent::Connected {
            server_instance_id: hello.server_instance_id.clone(),
        });

        let shutdown = run_connected_session(
            stream,
            decoder,
            role,
            &mut desired_attach,
            &mut next_attach_epoch,
            &mut pending_cmds,
            &mut cmd_rx,
            &event_tx,
        )
        .await;
        if shutdown {
            return;
        }
        let _ = event_tx.send(TermdClientEvent::Disconnected {
            reason: "connection lost; retrying".to_string(),
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_connected_session<S>(
    stream: S,
    mut decoder: FrameDecoder,
    role: ClientRole,
    desired_attach: &mut Option<(String, bool, u64)>,
    next_attach_epoch: &mut u64,
    pending_cmds: &mut Vec<TermdClientCommand>,
    cmd_rx: &mut mpsc::UnboundedReceiver<TermdClientCommand>,
    event_tx: &mpsc::UnboundedSender<TermdClientEvent>,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut read_half, mut write_half) = tokio::io::split(stream);
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Frame>();
    let (write_done_tx, mut write_done_rx) = oneshot::channel::<()>();

    let write_task = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let Ok(encoded) = frame.encode() else {
                break;
            };
            if write_half.write_all(&encoded).await.is_err() {
                break;
            }
            if write_half.flush().await.is_err() {
                break;
            }
        }
        let _ = write_done_tx.send(());
    });

    let next_rpc_id = AtomicU64::new(10);
    let mut pending_rpcs: BTreeMap<u64, PendingRpc> = BTreeMap::new();
    let mut term_to_ch: BTreeMap<String, u32> = BTreeMap::new();
    let mut ch_to_term: BTreeMap<u32, String> = BTreeMap::new();
    let mut credit_states: BTreeMap<u32, ChannelCreditState> = BTreeMap::new();
    let mut subthreshold_flush_at: Option<Instant> = None;

    if let Some((ref tid, eligible, epoch)) = *desired_attach {
        send_attach_rpc(
            &next_rpc_id,
            &mut pending_rpcs,
            &out_tx,
            tid,
            epoch,
            role != ClientRole::Observer && eligible,
        );
    }
    for cmd in pending_cmds.drain(..) {
        handle_cmd(
            cmd,
            role,
            desired_attach,
            next_attach_epoch,
            &next_rpc_id,
            &mut pending_rpcs,
            &mut term_to_ch,
            &mut ch_to_term,
            &mut credit_states,
            &out_tx,
        );
    }

    let mut read_buf = [0u8; 16_384];
    let mut should_shutdown = false;

    loop {
        while let Ok(Some(frame)) = decoder.next_frame() {
            handle_incoming_frame(
                frame,
                desired_attach,
                &next_rpc_id,
                &mut pending_rpcs,
                &mut term_to_ch,
                &mut ch_to_term,
                &mut credit_states,
                &out_tx,
                event_tx,
            );
        }

        if credit_states
            .values()
            .any(ChannelCreditState::has_subthreshold_pending)
        {
            subthreshold_flush_at
                .get_or_insert_with(|| Instant::now() + SUBTHRESHOLD_CREDIT_FLUSH_DELAY);
        } else {
            subthreshold_flush_at = None;
        }

        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(TermdClientCommand::Shutdown) | None => {
                        should_shutdown = true;
                        break;
                    }
                    Some(cmd) => {
                        handle_cmd(
                            cmd,
                            role,
                            desired_attach,
                            next_attach_epoch,
                            &next_rpc_id,
                            &mut pending_rpcs,
                            &mut term_to_ch,
                            &mut ch_to_term,
                            &mut credit_states,
                            &out_tx,
                        );
                    }
                }
            }
            read_res = read_half.read(&mut read_buf) => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if decoder.try_push(&read_buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            _ = async {
                if let Some(deadline) = subthreshold_flush_at {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
            }, if subthreshold_flush_at.is_some() => {
                subthreshold_flush_at = None;
                for (&ch, st) in &mut credit_states {
                    maybe_flush_credit(ch, st, &out_tx, true);
                }
            }
            _ = &mut write_done_rx => {
                break;
            }
        }
    }

    drop(out_tx);
    let _ = write_task.await;
    should_shutdown
}

fn send_detach_rpc(
    next_rpc_id: &AtomicU64,
    pending_rpcs: &mut BTreeMap<u64, PendingRpc>,
    out_tx: &mpsc::UnboundedSender<Frame>,
    channel_id: u32,
) {
    let id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
    let req = RpcRequest::new(
        id,
        METHOD_SESSION_DETACH,
        Some(json!({ "channel_id": channel_id })),
    );
    if let Ok(frame) = Frame::control_json(&req) {
        pending_rpcs.insert(id, PendingRpc::Ignore);
        let _ = out_tx.send(frame);
    }
}

fn send_attach_rpc(
    next_rpc_id: &AtomicU64,
    pending_rpcs: &mut BTreeMap<u64, PendingRpc>,
    out_tx: &mpsc::UnboundedSender<Frame>,
    term_id: &str,
    epoch: u64,
    size_leader_eligible: bool,
) {
    let id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
    let params = SessionAttachParams {
        term_id: term_id.to_string(),
        snapshot: SnapshotMode::VtRender,
        initial_credit_bytes: DEFAULT_ATTACH_CREDIT_BYTES,
        size_leader_eligible,
    };
    let req = RpcRequest::new(id, METHOD_SESSION_ATTACH, serde_json::to_value(params).ok());
    if let Ok(frame) = Frame::control_json(&req) {
        pending_rpcs.insert(
            id,
            PendingRpc::Attach {
                term_id: term_id.to_string(),
                epoch,
            },
        );
        let _ = out_tx.send(frame);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_cmd(
    cmd: TermdClientCommand,
    role: ClientRole,
    desired_attach: &mut Option<(String, bool, u64)>,
    next_attach_epoch: &mut u64,
    next_rpc_id: &AtomicU64,
    pending_rpcs: &mut BTreeMap<u64, PendingRpc>,
    term_to_ch: &mut BTreeMap<String, u32>,
    ch_to_term: &mut BTreeMap<u32, String>,
    credit_states: &mut BTreeMap<u32, ChannelCreditState>,
    out_tx: &mpsc::UnboundedSender<Frame>,
) {
    match cmd {
        TermdClientCommand::Attach {
            term_id,
            size_leader_eligible,
        } => {
            *next_attach_epoch = next_attach_epoch.wrapping_add(1).max(1);
            let epoch = *next_attach_epoch;
            // Detach any previously attached seat so non-selected seats don't stream DATA_OUT.
            let prev_terms: Vec<(String, u32)> = term_to_ch
                .iter()
                .filter(|(t, _)| *t != &term_id)
                .map(|(t, &c)| (t.clone(), c))
                .collect();
            for (old_tid, old_ch) in prev_terms {
                term_to_ch.remove(&old_tid);
                ch_to_term.remove(&old_ch);
                credit_states.remove(&old_ch);
                send_detach_rpc(next_rpc_id, pending_rpcs, out_tx, old_ch);
            }
            *desired_attach = Some((term_id.clone(), size_leader_eligible, epoch));
            if !term_to_ch.contains_key(&term_id) {
                send_attach_rpc(
                    next_rpc_id,
                    pending_rpcs,
                    out_tx,
                    &term_id,
                    epoch,
                    role != ClientRole::Observer && size_leader_eligible,
                );
            }
        }
        TermdClientCommand::Detach { term_id } => {
            *next_attach_epoch = next_attach_epoch.wrapping_add(1).max(1);
            if desired_attach
                .as_ref()
                .is_some_and(|(t, _, _)| t == &term_id)
            {
                *desired_attach = None;
            }
            if let Some(ch) = term_to_ch.remove(&term_id) {
                ch_to_term.remove(&ch);
                credit_states.remove(&ch);
                send_detach_rpc(next_rpc_id, pending_rpcs, out_tx, ch);
            }
        }
        TermdClientCommand::DataIn { term_id, bytes } => {
            if role == ClientRole::Observer {
                return;
            }
            if let Some(&ch) = term_to_ch.get(&term_id)
                && let Ok(frame) = Frame::data_in(ch, bytes)
            {
                let _ = out_tx.send(frame);
            }
        }
        TermdClientCommand::Resize {
            term_id,
            cols,
            rows,
        } => {
            if role == ClientRole::Observer {
                return;
            }
            if let Some(&ch) = term_to_ch.get(&term_id) {
                // If a `session.claim_size_leader` RPC is already in flight for this channel,
                // supersede its pending post-Grant resize target with the latest size intent
                // instead of racing a pre-Grant resize against a stale post-Grant resize.
                let mut superseded_pending_claim = false;
                for pending in pending_rpcs.values_mut() {
                    if let PendingRpc::ClaimSizeLeader {
                        term_id: pending_tid,
                        channel_id: pending_ch,
                        resize,
                    } = pending
                        && *pending_tid == term_id
                        && *pending_ch == ch
                    {
                        if resize.is_some() {
                            *resize = Some((cols, rows));
                        }
                        superseded_pending_claim = true;
                    }
                }
                if superseded_pending_claim {
                    return;
                }
                if let Ok(frame) = Frame::resize(
                    ch,
                    ResizePayload {
                        cols,
                        rows,
                        pixel_w: cols.saturating_mul(8),
                        pixel_h: rows.saturating_mul(16),
                    },
                ) {
                    let _ = out_tx.send(frame);
                }
            }
        }
        TermdClientCommand::ClaimSizeLeader {
            term_id,
            cols,
            rows,
        } => {
            if role == ClientRole::Observer {
                return;
            }
            if let Some(&ch) = term_to_ch.get(&term_id) {
                // Supersede any earlier in-flight claim's resize target so stale dimensions
                // can never overwrite a newer claim.
                for pending in pending_rpcs.values_mut() {
                    if let PendingRpc::ClaimSizeLeader {
                        term_id: pending_tid,
                        channel_id: pending_ch,
                        resize,
                    } = pending
                        && *pending_tid == term_id
                        && *pending_ch == ch
                    {
                        *resize = None;
                    }
                }
                let id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
                let req = RpcRequest::new(
                    id,
                    METHOD_SESSION_CLAIM_SIZE_LEADER,
                    Some(json!({ "channel_id": ch })),
                );
                if let Ok(frame) = Frame::control_json(&req) {
                    pending_rpcs.insert(
                        id,
                        PendingRpc::ClaimSizeLeader {
                            term_id,
                            channel_id: ch,
                            resize: Some((cols, rows)),
                        },
                    );
                    let _ = out_tx.send(frame);
                }
            }
        }
        TermdClientCommand::Focus { term_id, focused } => {
            if let Some(&ch) = term_to_ch.get(&term_id)
                && let Ok(frame) = Frame::focus(ch, focused)
            {
                let _ = out_tx.send(frame);
            }
        }
        TermdClientCommand::ReadScreen {
            term_id,
            start_abs_line,
            rows,
        } => {
            let id = next_rpc_id.fetch_add(1, Ordering::Relaxed);
            let params = SessionReadScreenParams {
                term_id: term_id.clone(),
                start_abs_line,
                rows,
            };
            let req = RpcRequest::new(
                id,
                METHOD_SESSION_READ_SCREEN,
                serde_json::to_value(params).ok(),
            );
            if let Ok(frame) = Frame::control_json(&req) {
                pending_rpcs.insert(id, PendingRpc::ReadScreen { term_id });
                let _ = out_tx.send(frame);
            }
        }
        TermdClientCommand::AckBytes { term_id, bytes } => {
            if let Some(&ch) = term_to_ch.get(&term_id)
                && let Some(st) = credit_states.get_mut(&ch)
            {
                st.in_flight_unacked = st.in_flight_unacked.saturating_sub(bytes);
                st.acked_since_flush = st.acked_since_flush.saturating_add(bytes);
                maybe_flush_credit(ch, st, out_tx, false);
            }
        }
        TermdClientCommand::WakeConnect | TermdClientCommand::Shutdown => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_incoming_frame(
    frame: Frame,
    desired_attach: &Option<(String, bool, u64)>,
    next_rpc_id: &AtomicU64,
    pending_rpcs: &mut BTreeMap<u64, PendingRpc>,
    term_to_ch: &mut BTreeMap<String, u32>,
    ch_to_term: &mut BTreeMap<u32, String>,
    credit_states: &mut BTreeMap<u32, ChannelCreditState>,
    out_tx: &mpsc::UnboundedSender<Frame>,
    event_tx: &mpsc::UnboundedSender<TermdClientEvent>,
) {
    match frame.kind {
        FrameKind::ControlJson => {
            if let Ok(resp) = frame.decode_json::<RpcResponse>()
                && let Some(id) = resp.id.as_u64()
                && let Some(pending) = pending_rpcs.remove(&id)
            {
                if let Some(err) = resp.error {
                    if let PendingRpc::Attach { term_id, epoch } = pending
                        && desired_attach
                            .as_ref()
                            .is_some_and(|(t, _, ep)| t == &term_id && *ep == epoch)
                    {
                        let _ = event_tx.send(TermdClientEvent::ChannelClosed {
                            term_id,
                            reason: format!("attach failed ({}): {}", err.code, err.message),
                        });
                    }
                    return;
                }
                match pending {
                    PendingRpc::Attach { term_id, epoch } => {
                        if let Some(val) = resp.result
                            && let Ok(attached) = serde_json::from_value::<SessionAttachResult>(val)
                        {
                            let still_desired = desired_attach
                                .as_ref()
                                .is_some_and(|(t, _, ep)| t == &term_id && *ep == epoch);
                            if !still_desired {
                                // Detach obsolete/superseded attach immediately so hidden seats
                                // never keep size-leader or stream duplicate DATA_OUT.
                                send_detach_rpc(
                                    next_rpc_id,
                                    pending_rpcs,
                                    out_tx,
                                    attached.channel_id,
                                );
                                return;
                            }
                            if let Some(old_ch) =
                                term_to_ch.insert(term_id.clone(), attached.channel_id)
                                && old_ch != attached.channel_id
                            {
                                ch_to_term.remove(&old_ch);
                                credit_states.remove(&old_ch);
                                send_detach_rpc(next_rpc_id, pending_rpcs, out_tx, old_ch);
                            }
                            ch_to_term.insert(attached.channel_id, term_id.clone());
                            let mut st = ChannelCreditState::new(attached.required_credit_bytes);
                            maybe_flush_credit(attached.channel_id, &mut st, out_tx, false);
                            credit_states.insert(attached.channel_id, st);
                            let _ = event_tx.send(TermdClientEvent::Attached {
                                term_id,
                                channel_id: attached.channel_id,
                                generation: attached.generation,
                                history_end_line: attached.history_end_line,
                                modes: attached.modes,
                                facts: attached.facts,
                                size_control: attached.size_control,
                            });
                        }
                    }
                    PendingRpc::ClaimSizeLeader {
                        term_id,
                        channel_id,
                        resize,
                    } => {
                        if term_to_ch.get(&term_id) != Some(&channel_id) {
                            return;
                        }
                        if let Some(val) = resp.result
                            && let Ok(ctrl) = serde_json::from_value::<SizeControlPayload>(val)
                        {
                            let need_resize = resize
                                .filter(|&(cols, rows)| ctrl.cols != cols || ctrl.rows != rows);
                            let _ = event_tx.send(TermdClientEvent::SizeLeaderClaimed {
                                term_id,
                                payload: ctrl,
                            });
                            if let Some((cols, rows)) = need_resize
                                && let Ok(frame) = Frame::resize(
                                    channel_id,
                                    ResizePayload {
                                        cols,
                                        rows,
                                        pixel_w: cols.saturating_mul(8),
                                        pixel_h: rows.saturating_mul(16),
                                    },
                                )
                            {
                                let _ = out_tx.send(frame);
                            }
                        }
                    }
                    PendingRpc::ReadScreen { term_id } => {
                        if let Some(val) = resp.result
                            && let Ok(res) = serde_json::from_value::<SessionReadScreenResult>(val)
                        {
                            let _ = event_tx.send(TermdClientEvent::ScreenHistory {
                                term_id,
                                result: res,
                            });
                        }
                    }
                    PendingRpc::Ignore => {}
                }
                return;
            }
            if let Ok(notif) = frame.decode_json::<RpcNotification>()
                && let Some(params) = notif.params
            {
                match notif.method.as_str() {
                    EVENT_CREDIT_NEEDED => {
                        if let Some(ch) = params
                            .get("channel_id")
                            .and_then(Value::as_u64)
                            .and_then(|v| u32::try_from(v).ok())
                            && let Some(needed) = params
                                .get("required_credit_bytes")
                                .and_then(Value::as_u64)
                                .and_then(|v| u32::try_from(v).ok())
                            && let Some(st) = credit_states.get_mut(&ch)
                        {
                            st.pending_snapshot_deficit =
                                Some(needed.min(INITIAL_REPAINT_BURST_CAP_BYTES));
                            maybe_flush_credit(ch, st, out_tx, false);
                        }
                    }
                    EVENT_FACTS_CHANGED => {
                        if let Some(tid) = params.get("term_id").and_then(Value::as_str)
                            && let Some(facts_val) = params.get("facts")
                            && let Ok(facts) =
                                serde_json::from_value::<SessionFacts>(facts_val.clone())
                        {
                            let _ = event_tx.send(TermdClientEvent::FactsChanged {
                                term_id: tid.to_string(),
                                facts,
                            });
                        }
                    }
                    EVENT_SESSION_EXITED => {
                        if let Some(tid) = params.get("term_id").and_then(Value::as_str) {
                            let exit_code = params
                                .get("exit_code")
                                .and_then(Value::as_i64)
                                .map(|c| c as i32);
                            let signal = params
                                .get("signal")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            let _ = event_tx.send(TermdClientEvent::SessionExited {
                                term_id: tid.to_string(),
                                exit_code,
                                signal,
                            });
                        }
                    }
                    EVENT_SESSION_CREATED => {}
                    _ => {}
                }
            }
        }
        FrameKind::DataOut => {
            let ch = frame.channel_id;
            let len = u32::try_from(frame.payload.len()).unwrap_or(u32::MAX);
            if let Some(tid) = ch_to_term.get(&ch).cloned() {
                if let Some(st) = credit_states.get_mut(&ch) {
                    st.server_credit = st.server_credit.saturating_sub(len);
                    st.in_flight_unacked = st.in_flight_unacked.saturating_add(len);
                }
                // Do NOT replenish CREDIT on wire receipt; wait for consumer `AckBytes` after
                // the UI mirror actually drains these bytes so a stalled UI backpressures termd.
                let _ = event_tx.send(TermdClientEvent::DataOut {
                    term_id: tid,
                    bytes: frame.payload,
                });
            }
        }
        FrameKind::Resync => {
            let ch = frame.channel_id;
            if let Some(tid) = ch_to_term.get(&ch).cloned()
                && let Ok(payload) = frame.decode_json::<ResyncPayload>()
            {
                let _ = event_tx.send(TermdClientEvent::Resync {
                    term_id: tid,
                    payload,
                });
            }
        }
        FrameKind::Facts => {
            let ch = frame.channel_id;
            if let Some(tid) = ch_to_term.get(&ch).cloned()
                && let Ok(facts) = frame.decode_json::<SessionFacts>()
            {
                let _ = event_tx.send(TermdClientEvent::FactsChanged {
                    term_id: tid,
                    facts,
                });
            }
        }
        FrameKind::SizeControl => {
            let ch = frame.channel_id;
            if let Some(tid) = ch_to_term.get(&ch).cloned()
                && let Ok(payload) = frame.decode_json::<SizeControlPayload>()
            {
                let _ = event_tx.send(TermdClientEvent::SizeControl {
                    term_id: tid,
                    payload,
                });
            }
        }
        FrameKind::Close => {
            let ch = frame.channel_id;
            if let Some(tid) = ch_to_term.remove(&ch) {
                term_to_ch.remove(&tid);
                credit_states.remove(&ch);
                let reason = frame
                    .decode_json::<orbit_protocol::ClosePayload>()
                    .map(|c| c.reason)
                    .unwrap_or_else(|_| "channel closed".to_string());
                let _ = event_tx.send(TermdClientEvent::ChannelClosed {
                    term_id: tid,
                    reason,
                });
            }
        }
        _ => {}
    }
}
