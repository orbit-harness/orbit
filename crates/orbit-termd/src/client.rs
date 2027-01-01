//! Reusable async `orbit-protocol` client for `orbit-termd` (`orbit termd` CLI & tests).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use orbit_protocol::{
    CAP_AUTOMATIC_INPUT, CAP_CREDIT_FLOW_CONTROL, CAP_FRAMED_MUX_V1, CAP_NATIVE_TERMD,
    CAP_OBSERVER_MODE, CAP_OSC_7501_V04, CAP_RESYNC_BARRIER_V1, CAP_SCROLL_VIEW,
    CAP_SEAT_STATUS_GUARD, CAP_TERM_MODES, ClientRole, Frame, FrameDecoder, FrameKind, HelloParams,
    HelloResult, METHOD_HELLO, METHOD_PING, METHOD_SESSION_ATTACH,
    METHOD_SESSION_CLAIM_SIZE_LEADER, METHOD_SESSION_CREATE, METHOD_SESSION_DETACH,
    METHOD_SESSION_GET, METHOD_SESSION_GET_OP_RESULT, METHOD_SESSION_INJECT_WAKE,
    METHOD_SESSION_LIST, METHOD_SESSION_READ_SCREEN, METHOD_SESSION_TERMINATE,
    MIN_TERMD_PROTOCOL_VERSION, PHASE1_MAX_LINE_BYTES, PingResult, ProtocolError, ResizePayload,
    RpcRequest, RpcResponse, SessionAttachParams, SessionAttachResult, SessionCreateParams,
    SessionCreateResult, SessionGetOpResultParams, SessionGetOpResultResult,
    SessionInjectWakeParams, SessionInjectWakeResult, SessionReadScreenParams,
    SessionReadScreenResult, SessionSummary, SizeControlPayload, TERMD_PROTOCOL_VERSION,
    TermdEndpoint, decode_ndjson_line, encode_ndjson_line, verify_server_hello,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::error::TermdError;
use crate::platform::{self, IpcStream};
use crate::server::METHOD_SERVER_STOP;

pub struct TermdClient<S = IpcStream> {
    stream: S,
    decoder: FrameDecoder,
    queued_frames: VecDeque<Frame>,
    next_id: AtomicU64,
    pub hello: HelloResult,
}

impl TermdClient<IpcStream> {
    pub async fn connect(
        endpoint: &TermdEndpoint,
        client_name: &str,
        role: ClientRole,
    ) -> Result<Self, TermdError> {
        let stream = platform::connect_stream(endpoint).await?;
        Self::connect_stream(stream, client_name, role).await
    }
}

impl<S> TermdClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    pub async fn connect_stream(
        stream: S,
        client_name: &str,
        role: ClientRole,
    ) -> Result<Self, TermdError> {
        let mut reader = BufReader::new(stream);
        let mut required_caps = vec![
            CAP_NATIVE_TERMD.to_string(),
            CAP_FRAMED_MUX_V1.to_string(),
            CAP_OSC_7501_V04.to_string(),
            CAP_CREDIT_FLOW_CONTROL.to_string(),
            CAP_SEAT_STATUS_GUARD.to_string(),
            CAP_SCROLL_VIEW.to_string(),
            CAP_TERM_MODES.to_string(),
            CAP_RESYNC_BARRIER_V1.to_string(),
        ];
        match role {
            ClientRole::Observer => required_caps.push(CAP_OBSERVER_MODE.to_string()),
            ClientRole::Orchestrator => required_caps.push(CAP_AUTOMATIC_INPUT.to_string()),
            ClientRole::Interactive => {}
        }

        let hello_params = HelloParams {
            client_name: client_name.to_string(),
            client_role: role,
            protocol_version: TERMD_PROTOCOL_VERSION,
            min_protocol_version: MIN_TERMD_PROTOCOL_VERSION,
            required_capabilities: required_caps,
            remote_authority_required: false,
            framed: true,
        };
        let req = RpcRequest::new(1, METHOD_HELLO, Some(serde_json::to_value(&hello_params)?));
        let wire = encode_ndjson_line(&req)?;
        reader.get_mut().write_all(&wire).await?;
        reader.get_mut().flush().await?;

        let mut line = Vec::new();
        let n = read_bounded_line(&mut reader, &mut line, PHASE1_MAX_LINE_BYTES).await?;
        if n == 0 {
            return Err(TermdError::Server(
                "termd closed connection during hello handshake".to_string(),
            ));
        }
        let resp: RpcResponse = decode_ndjson_line(&line)?;
        if let Some(err) = resp.error {
            return Err(TermdError::Rpc {
                code: err.code,
                message: err.message,
            });
        }
        let hello_res: HelloResult = serde_json::from_value(
            resp.result
                .ok_or_else(|| TermdError::Server("empty hello result".to_string()))?,
        )?;
        verify_server_hello(&hello_params, &hello_res)?;

        let mut decoder = FrameDecoder::new();
        let leftover = reader.buffer().to_vec();
        if !leftover.is_empty() {
            let len = leftover.len();
            reader.consume(len);
            decoder.try_push(&leftover)?;
        }

        Ok(Self {
            stream: reader.into_inner(),
            decoder,
            queued_frames: VecDeque::new(),
            next_id: AtomicU64::new(2),
            hello: hello_res,
        })
    }

    pub async fn send_frame(&mut self, frame: &Frame) -> Result<(), TermdError> {
        let encoded = frame.encode()?;
        self.stream.write_all(&encoded).await?;
        self.stream.flush().await?;
        Ok(())
    }

    pub async fn next_frame(&mut self) -> Result<Frame, TermdError> {
        if let Some(frame) = self.queued_frames.pop_front() {
            return Ok(frame);
        }
        self.read_wire_frame().await
    }

    async fn read_wire_frame(&mut self) -> Result<Frame, TermdError> {
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(frame);
            }
            let mut buf = [0u8; 16_384];
            let n = self.stream.read(&mut buf).await?;
            if n == 0 {
                return Err(TermdError::Server("termd connection closed".to_string()));
            }
            self.decoder.try_push(&buf[..n])?;
        }
    }

    /// Issue a Channel-0 RPC and await its matching response; any session frames or
    /// server notifications arriving while waiting are preserved in `queued_frames`.
    pub async fn rpc<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Option<Value>,
    ) -> Result<T, TermdError> {
        let (val, skipped) = self.rpc_collect(method, params).await?;
        for f in skipped {
            self.queued_frames.push_back(f);
        }
        Ok(val)
    }

    pub async fn rpc_collect<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Option<Value>,
    ) -> Result<(T, Vec<Frame>), TermdError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = RpcRequest::new(id, method, params);
        let frame = Frame::control_json(&req)?;
        self.send_frame(&frame).await?;

        let mut other_frames = Vec::new();
        loop {
            let f = self.read_wire_frame().await?;
            if f.kind == FrameKind::ControlJson
                && f.channel_id == 0
                && let Ok(resp) = f.decode_json::<RpcResponse>()
                && resp.id == json!(id)
            {
                if let Some(err) = resp.error {
                    return Err(TermdError::Rpc {
                        code: err.code,
                        message: err.message,
                    });
                }
                let val = resp.result.unwrap_or(Value::Null);
                let parsed: T = serde_json::from_value(val)?;
                return Ok((parsed, other_frames));
            }
            other_frames.push(f);
        }
    }

    pub async fn ping(&mut self) -> Result<PingResult, TermdError> {
        self.rpc(METHOD_PING, None).await
    }

    pub async fn list_sessions(&mut self) -> Result<Vec<SessionSummary>, TermdError> {
        let v: Value = self.rpc(METHOD_SESSION_LIST, None).await?;
        let sessions = v
            .get("sessions")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        Ok(serde_json::from_value(sessions)?)
    }

    pub async fn get_session(&mut self, term_id: &str) -> Result<SessionSummary, TermdError> {
        self.rpc(METHOD_SESSION_GET, Some(json!({ "term_id": term_id })))
            .await
    }

    pub async fn create_session(
        &mut self,
        params: &SessionCreateParams,
    ) -> Result<SessionCreateResult, TermdError> {
        self.rpc(METHOD_SESSION_CREATE, Some(serde_json::to_value(params)?))
            .await
    }

    pub async fn attach_session(
        &mut self,
        params: &SessionAttachParams,
    ) -> Result<SessionAttachResult, TermdError> {
        self.rpc(METHOD_SESSION_ATTACH, Some(serde_json::to_value(params)?))
            .await
    }

    pub async fn detach_channel(&mut self, channel_id: u32) -> Result<bool, TermdError> {
        let v: Value = self
            .rpc(
                METHOD_SESSION_DETACH,
                Some(json!({ "channel_id": channel_id })),
            )
            .await?;
        Ok(v.get("detached").and_then(Value::as_bool).unwrap_or(false))
    }

    pub async fn claim_size_leader(
        &mut self,
        channel_id: u32,
    ) -> Result<SizeControlPayload, TermdError> {
        self.rpc(
            METHOD_SESSION_CLAIM_SIZE_LEADER,
            Some(json!({ "channel_id": channel_id })),
        )
        .await
    }

    pub async fn inject_wake(
        &mut self,
        params: &SessionInjectWakeParams,
    ) -> Result<SessionInjectWakeResult, TermdError> {
        self.rpc(
            METHOD_SESSION_INJECT_WAKE,
            Some(serde_json::to_value(params)?),
        )
        .await
    }

    pub async fn read_screen(
        &mut self,
        params: &SessionReadScreenParams,
    ) -> Result<SessionReadScreenResult, TermdError> {
        self.rpc(
            METHOD_SESSION_READ_SCREEN,
            Some(serde_json::to_value(params)?),
        )
        .await
    }

    pub async fn get_op_result(
        &mut self,
        params: &SessionGetOpResultParams,
    ) -> Result<SessionGetOpResultResult, TermdError> {
        self.rpc(
            METHOD_SESSION_GET_OP_RESULT,
            Some(serde_json::to_value(params)?),
        )
        .await
    }

    pub async fn terminate_session(&mut self, term_id: &str) -> Result<SessionSummary, TermdError> {
        self.rpc(
            METHOD_SESSION_TERMINATE,
            Some(json!({ "term_id": term_id })),
        )
        .await
    }

    pub async fn stop_server(&mut self) -> Result<bool, TermdError> {
        let v: Value = self.rpc(METHOD_SERVER_STOP, None).await?;
        Ok(v.get("stopping").and_then(Value::as_bool).unwrap_or(false))
    }

    pub async fn send_data_in(
        &mut self,
        channel_id: u32,
        bytes: Vec<u8>,
    ) -> Result<(), TermdError> {
        let frame = Frame::data_in(channel_id, bytes)?;
        self.send_frame(&frame).await
    }

    pub async fn send_credit(&mut self, channel_id: u32, bytes: u32) -> Result<(), TermdError> {
        let frame = Frame::credit(channel_id, bytes)?;
        self.send_frame(&frame).await
    }

    pub async fn send_resize(
        &mut self,
        channel_id: u32,
        resize: ResizePayload,
    ) -> Result<(), TermdError> {
        let frame = Frame::resize(channel_id, resize)?;
        self.send_frame(&frame).await
    }

    pub async fn send_focus(&mut self, channel_id: u32, focused: bool) -> Result<(), TermdError> {
        let frame = Frame::focus(channel_id, focused)?;
        self.send_frame(&frame).await
    }
}

async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<usize, TermdError> {
    out.clear();
    let mut total = 0usize;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take > max_bytes {
                return Err(TermdError::Protocol(ProtocolError::Phase1LineTooLong {
                    len: total + take,
                    max: max_bytes,
                }));
            }
            out.extend_from_slice(&buf[..take]);
            reader.consume(take);
            total += take;
            return Ok(total);
        }
        let len = buf.len();
        if total + len > max_bytes {
            return Err(TermdError::Protocol(ProtocolError::Phase1LineTooLong {
                len: total + len,
                max: max_bytes,
            }));
        }
        out.extend_from_slice(buf);
        reader.consume(len);
        total += len;
    }
}
