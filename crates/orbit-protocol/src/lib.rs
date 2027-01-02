//! Pure-Rust Orbit Native Transport & Multi-Client Control Protocol (`crates/orbit-protocol`,
//! RFC 0004 & RFC 0008).
//!
//! Shared by `orbit-termd`, `orbitd`, `orbit-cli`, `orbit-tui`, and future `orbit-app`.
//! Strictly zero UI, PTY, storage, or async-runtime dependencies.

pub mod arbitration;
pub mod endpoint;
pub mod error;
pub mod frame;
pub mod handshake;
pub mod osc;
pub mod rpc;
pub mod screen_guard;
pub mod watch;

pub use arbitration::{
    AttachedClient, AutoInputContext, ClientSlotKey, CreditGrantOutcome, OutputDelivery,
    ReserveAutoInputDecision, ResizeDecision, SessionArbitrator,
};
pub use endpoint::{
    EndpointEnv, EndpointError, EndpointPlatform, LINUX_UNIX_SOCKET_MAX_BYTES,
    MACOS_UNIX_SOCKET_MAX_BYTES, TermdEndpoint, resolve_termd_endpoint,
};
pub use error::{
    ERR_CODE_OBSERVER_READONLY, ERR_CODE_ROLE_FORBIDDEN, ERR_CODE_WIRE_CAPABILITY_MISSING,
    ERR_CODE_WIRE_VERSION_MISMATCH, ProtocolError,
};
pub use frame::{
    AutomaticInputPayload, ClosePayload, DEFAULT_ATTACH_CREDIT_BYTES, DEFAULT_QUIET_WINDOW_MS,
    ExternalSeatStatus, FRAME_HEADER_LEN, Frame, FrameDecoder, FrameKind,
    INITIAL_REPAINT_BURST_CAP_BYTES, MAX_FRAME_PAYLOAD, OpOutcome, Osc7501StatusRecord,
    ResizePayload, ResyncPayload, SessionFacts, SizeControlAction, SizeControlPayload,
    TermLiveness, WireTermModes,
};
pub use handshake::{
    CAP_AUTOMATIC_INPUT, CAP_CREDIT_FLOW_CONTROL, CAP_FRAMED_MUX_V1, CAP_GRID_DELTA,
    CAP_INPUT_OWNER, CAP_NATIVE_TERMD, CAP_OBSERVER_MODE, CAP_OSC_7501_V04, CAP_OSC_7577,
    CAP_REMOTE_PTY, CAP_RESYNC_BARRIER_V1, CAP_SCROLL_VIEW, CAP_SEAT_STATUS_GUARD, CAP_TERM_MODES,
    ClientRole, HelloParams, HelloResult, MIN_TERMD_PROTOCOL_VERSION, PHASE1_MAX_LINE_BYTES,
    ProtocolCapabilities, TERMD_PROTOCOL_VERSION, WireCapabilities, decode_ndjson_line,
    encode_ndjson_line, negotiate_termd_hello, verify_server_hello,
};
pub use osc::{
    OSC_7501_CAPABILITY_REPLY, OSC_7501_MAX_RECORDS, OSC_7501_MAX_SEQ_BYTES, Osc7501BlockedKind,
    Osc7501Record, Osc7501State, OscPromptState, parse_osc_prompt_state,
};
pub use rpc::{
    EVENT_CREDIT_NEEDED, EVENT_FACTS_CHANGED, EVENT_LEADER_CHANGED, EVENT_SESSION_CREATED,
    EVENT_SESSION_EXITED, InjectWakeStatus, JSONRPC_VERSION, METHOD_HELLO, METHOD_PING,
    METHOD_SESSION_ATTACH, METHOD_SESSION_CLAIM_SIZE_LEADER, METHOD_SESSION_CREATE,
    METHOD_SESSION_DETACH, METHOD_SESSION_GET, METHOD_SESSION_GET_OP_RESULT,
    METHOD_SESSION_INJECT_WAKE, METHOD_SESSION_LIST, METHOD_SESSION_READ_SCREEN,
    METHOD_SESSION_TERMINATE, PingResult, RpcErrorObject, RpcNotification, RpcRequest, RpcResponse,
    SessionAttachParams, SessionAttachResult, SessionCreateParams, SessionCreateResult,
    SessionGetOpResultParams, SessionGetOpResultResult, SessionInjectWakeParams,
    SessionInjectWakeResult, SessionReadScreenParams, SessionReadScreenResult, SessionSummary,
    SnapshotMode, WireColor, WireHistoryRow, WireStyledSpan, role_allows_method,
};
pub use screen_guard::{
    HarnessInputProfile, harness_input_profile, has_empty_idle_prompt_at_bottom,
    has_interactive_modal_prompt, has_tui_busy_indicator, has_unsent_draft,
    has_unsent_draft_for_harness, normalize_harness_alias, normalize_screen_for_stability,
    prompt_contains_unsent_text, strip_ansi_sequences,
};
pub use watch::{SeatModel, WatchClientRole, WatchTarget};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frame_codec_round_trips_and_rejects_channel_and_size_violations() {
        let ctrl = Frame::control_json(&RpcRequest::new(1, METHOD_PING, None)).unwrap();
        let encoded = ctrl.encode().unwrap();
        assert_eq!(&encoded[0..4], &0u32.to_be_bytes());
        assert_eq!(encoded[4], 0x01);
        assert_eq!(Frame::decode_exact(&encoded).unwrap(), ctrl);

        let resync = Frame::resync(
            1,
            &ResyncPayload {
                history_end_line: 42,
                cols: 160,
                rows: 48,
                modes: WireTermModes::default(),
                generation: 2,
                snapshot_bytes: 1024,
            },
        )
        .unwrap();
        assert_eq!(resync.kind.as_u8(), 0x0B);
        assert_eq!(
            Frame::decode_exact(&resync.encode().unwrap()).unwrap(),
            resync
        );

        // Channel rules: CONTROL_JSON on channel 1 rejected; DATA_OUT on channel 0 rejected
        assert!(matches!(
            Frame::new(1, FrameKind::ControlJson, b"{}".to_vec()),
            Err(ProtocolError::InvalidChannel {
                kind: 0x01,
                channel_id: 1
            })
        ));
        assert!(matches!(
            Frame::new(0, FrameKind::DataOut, b"hi".to_vec()),
            Err(ProtocolError::InvalidChannel {
                kind: 0x02,
                channel_id: 0
            })
        ));

        // Oversized header fails closed immediately before reading payload
        let mut bad_hdr = Vec::new();
        bad_hdr.extend_from_slice(&1u32.to_be_bytes());
        bad_hdr.push(FrameKind::DataOut.as_u8());
        bad_hdr.extend_from_slice(&((MAX_FRAME_PAYLOAD as u32) + 1).to_be_bytes());
        let mut dec = FrameDecoder::new();
        dec.push(&bad_hdr);
        assert!(matches!(
            dec.next_frame(),
            Err(ProtocolError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn handshake_and_arbitration_enforce_fail_closed_and_observer_isolation() {
        let caps = ProtocolCapabilities::default();
        let req = HelloParams {
            client_name: "orbit-tui/0.4.0".to_string(),
            client_role: ClientRole::Observer,
            protocol_version: TERMD_PROTOCOL_VERSION,
            min_protocol_version: MIN_TERMD_PROTOCOL_VERSION,
            required_capabilities: vec![
                CAP_NATIVE_TERMD.to_string(),
                CAP_FRAMED_MUX_V1.to_string(),
                CAP_OSC_7501_V04.to_string(),
            ],
            remote_authority_required: true,
            framed: true,
        };
        let res = negotiate_termd_hello(&req, "orbit-termd/0.4.0", "trm_srv_1", &caps).unwrap();
        verify_server_hello(&req, &res).unwrap();
        assert!(res.framed);

        let mut arb = SessionArbitrator::new("term_1", 120, 40);
        arb.attach_client("app-1", 1, ClientRole::Interactive, 1024)
            .unwrap();
        arb.attach_client("tui-1", 2, ClientRole::Observer, 0)
            .unwrap();

        // Observer cannot send DATA_IN or claim Size Leader
        assert!(matches!(
            arb.handle_data_in(2, 1000),
            Err(ProtocolError::RoleForbidden {
                code: ERR_CODE_OBSERVER_READONLY,
                ..
            })
        ));
        assert!(matches!(
            arb.claim_size_leader(2),
            Err(ProtocolError::RoleForbidden {
                code: ERR_CODE_OBSERVER_READONLY,
                ..
            })
        ));

        // Stalled observer (0 credit) never blocks interactive leader output
        let outs = arb.enqueue_output(b"hello");
        assert_eq!(outs.len(), 2);
        assert!(matches!(outs[0], (1, OutputDelivery::Send { .. })));
        assert_eq!(outs[1], (2, OutputDelivery::CoalescedResyncPending));

        // Automatic input defers during human typing quiet window and delivers after
        arb.handle_data_in(1, 5000).unwrap();
        let wake = AutomaticInputPayload {
            ticket_id: "wake_1".to_string(),
            op_id: "op_1".to_string(),
            text: "[Orbit wake task=t1]".to_string(),
            submit_cr: true,
            require_idle: true,
            require_empty_draft: true,
            quiet_window_ms: 2500,
            seat_status: None,
        };
        assert_eq!(
            arb.evaluate_automatic_input(ClientRole::Orchestrator, &wake, 6000, false)
                .unwrap(),
            InjectWakeStatus::DraftWaitDeferred
        );
        assert_eq!(
            arb.evaluate_automatic_input(ClientRole::Orchestrator, &wake, 8000, false)
                .unwrap(),
            InjectWakeStatus::Delivered
        );
        // Never alters last_human_input_ms and deduplicates repeated op_id
        assert_eq!(arb.last_human_input_ms, Some(5000));
        assert_eq!(
            arb.evaluate_automatic_input(ClientRole::Orchestrator, &wake, 9000, false)
                .unwrap(),
            InjectWakeStatus::DuplicateOp
        );
        let _ = json!({ "ok": true });
    }
}
