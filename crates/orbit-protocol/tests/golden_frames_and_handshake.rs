//! Golden binary frame, streaming decoder, Phase 1 NDJSON handshake (fail-closed),
//! and Channel-0 RPC role matrix contract tests for `crates/orbit-protocol`.
//!
//! Covers RFC 0004 §3.2–§3.4 wire contracts:
//! - Exact big-endian 9-byte header + payload golden bytes for all 10 frame kinds.
//! - Fragmented (byte-by-byte, 3+6 header split) and coalesced incremental decoding.
//! - Fail-closed bounds: oversized payload_len before payload arrives, unknown kinds,
//!   and channel allocation violations (`CONTROL_JSON` only on 0, session frames on >= 1).
//! - Phase 1 NDJSON 64 KiB bound and fail-closed `hello` negotiation / verification
//!   (`wire_version_mismatch`, `wire_capability_missing`, `fallback_allowed = false`).
//! - Exhaustive `role_allows_method` matrix across all 10 control methods + unknowns.

use orbit_protocol::frame::MAX_DECODER_BUFFER_BYTES;
use orbit_protocol::handshake::CAP_REMOTE_PTY;
use orbit_protocol::{
    AutomaticInputPayload, CAP_AUTOMATIC_INPUT, CAP_CREDIT_FLOW_CONTROL, CAP_FRAMED_MUX_V1,
    CAP_NATIVE_TERMD, CAP_OBSERVER_MODE, CAP_OSC_7501_V04, CAP_OSC_7577, ClientRole, ClosePayload,
    DEFAULT_QUIET_WINDOW_MS, ERR_CODE_OBSERVER_READONLY, ERR_CODE_ROLE_FORBIDDEN,
    ERR_CODE_WIRE_CAPABILITY_MISSING, ERR_CODE_WIRE_VERSION_MISMATCH, FRAME_HEADER_LEN, Frame,
    FrameDecoder, FrameKind, HelloParams, HelloResult, JSONRPC_VERSION, MAX_FRAME_PAYLOAD,
    METHOD_HELLO, METHOD_PING, METHOD_SESSION_ATTACH, METHOD_SESSION_CLAIM_SIZE_LEADER,
    METHOD_SESSION_CREATE, METHOD_SESSION_DETACH, METHOD_SESSION_GET, METHOD_SESSION_INJECT_WAKE,
    METHOD_SESSION_LIST, METHOD_SESSION_TERMINATE, MIN_TERMD_PROTOCOL_VERSION, Osc7501StatusRecord,
    PHASE1_MAX_LINE_BYTES, ProtocolCapabilities, ProtocolError, ResizePayload, RpcRequest,
    SessionFacts, SizeControlAction, SizeControlPayload, TERMD_PROTOCOL_VERSION, TermLiveness,
    WireCapabilities, decode_ndjson_line, encode_ndjson_line, negotiate_termd_hello,
    role_allows_method, verify_server_hello,
};
use serde_json::json;

fn golden_header(channel_id: u32, kind: u8, payload_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(FRAME_HEADER_LEN);
    out.extend_from_slice(&channel_id.to_be_bytes());
    out.push(kind);
    out.extend_from_slice(&(payload_len as u32).to_be_bytes());
    out
}

/// Assert exact 9-byte header + payload wire bytes, round-trip decode, and stable re-encode.
fn assert_golden_wire(frame: &Frame, expected_kind: u8, expected_payload: &[u8]) -> Vec<u8> {
    assert_eq!(frame.kind.as_u8(), expected_kind, "frame kind byte");
    assert_eq!(
        frame.payload, expected_payload,
        "payload bytes for kind 0x{expected_kind:02x}"
    );
    let encoded = frame.encode().expect("frame encode");
    let mut expected = golden_header(frame.channel_id, expected_kind, expected_payload.len());
    expected.extend_from_slice(expected_payload);
    assert_eq!(
        encoded, expected,
        "exact big-endian wire bytes mismatch for kind 0x{expected_kind:02x}"
    );
    assert_eq!(
        encoded.len(),
        FRAME_HEADER_LEN + expected_payload.len(),
        "encoded length must be 9 + payload_len"
    );
    // Header fields explicitly re-checked from the raw bytes.
    assert_eq!(
        u32::from_be_bytes([encoded[0], encoded[1], encoded[2], encoded[3]]),
        frame.channel_id
    );
    assert_eq!(
        u32::from_be_bytes([encoded[5], encoded[6], encoded[7], encoded[8]]) as usize,
        expected_payload.len()
    );
    let decoded = Frame::decode_exact(&encoded).expect("decode_exact round-trip");
    assert_eq!(&decoded, frame);
    assert_eq!(decoded.encode().expect("re-encode"), encoded);
    encoded
}

#[test]
fn golden_all_ten_frame_kinds_round_trip_and_wire_bytes() {
    assert_eq!(FrameKind::ControlJson.as_u8(), 0x01);
    assert_eq!(FrameKind::DataOut.as_u8(), 0x02);
    assert_eq!(FrameKind::DataIn.as_u8(), 0x03);
    assert_eq!(FrameKind::AutomaticInput.as_u8(), 0x04);
    assert_eq!(FrameKind::Credit.as_u8(), 0x05);
    assert_eq!(FrameKind::Resize.as_u8(), 0x06);
    assert_eq!(FrameKind::Focus.as_u8(), 0x07);
    assert_eq!(FrameKind::Facts.as_u8(), 0x08);
    assert_eq!(FrameKind::SizeControl.as_u8(), 0x09);
    assert_eq!(FrameKind::Close.as_u8(), 0x0A);

    // 0x01 CONTROL_JSON on channel 0.
    let rpc = RpcRequest::new(7, METHOD_PING, Some(json!({"nonce": 42})));
    let control_payload = serde_json::to_vec(&rpc).expect("rpc json");
    let control = Frame::control_json(&rpc).expect("control frame");
    assert_eq!(control.channel_id, 0);
    let control_bytes = assert_golden_wire(&control, 0x01, &control_payload);
    assert_eq!(
        Frame::decode_exact(&control_bytes)
            .expect("decode control")
            .decode_json::<RpcRequest>()
            .expect("rpc decode"),
        rpc
    );

    // 0x02 DATA_OUT on channel >= 1.
    let out_payload = b"hello from pty\n".to_vec();
    let data_out = Frame::data_out(5, out_payload.clone()).expect("data_out frame");
    assert_golden_wire(&data_out, 0x02, &out_payload);

    // 0x03 DATA_IN on channel >= 1.
    let in_payload = b"ls -la\r".to_vec();
    let data_in = Frame::data_in(5, in_payload.clone()).expect("data_in frame");
    assert_golden_wire(&data_in, 0x03, &in_payload);

    // 0x04 AUTOMATIC_INPUT on channel 2.
    let auto_input = AutomaticInputPayload {
        ticket_id: "wake_1".to_string(),
        op_id: "op_1".to_string(),
        text: "[Orbit wake task=t1 role=executor]".to_string(),
        submit_cr: true,
        require_idle: true,
        require_empty_draft: true,
        quiet_window_ms: DEFAULT_QUIET_WINDOW_MS,
        seat_status: None,
    };
    let auto_payload = serde_json::to_vec(&auto_input).expect("auto input json");
    let auto_frame = Frame::automatic_input(2, &auto_input).expect("automatic_input frame");
    assert_golden_wire(&auto_frame, 0x04, &auto_payload);
    assert_eq!(
        Frame::decode_exact(&auto_frame.encode().expect("encode"))
            .expect("decode")
            .decode_json::<AutomaticInputPayload>()
            .expect("auto input decode"),
        auto_input
    );

    // 0x05 CREDIT: exactly 4-byte big-endian.
    let credit = Frame::credit(1, 0x0102_0304).expect("credit frame");
    assert_golden_wire(&credit, 0x05, &[0x01, 0x02, 0x03, 0x04]);
    assert_eq!(credit.decode_credit().expect("credit decode"), 0x0102_0304);
    let zero_credit = Frame::credit(1, 0).expect("zero credit frame");
    assert_golden_wire(&zero_credit, 0x05, &[0, 0, 0, 0]);
    assert_eq!(zero_credit.decode_credit().expect("zero credit decode"), 0);

    // 0x06 RESIZE: exactly 8-byte big-endian cols/rows/pixel_w/pixel_h.
    let resize = ResizePayload {
        cols: 140,
        rows: 45,
        pixel_w: 1680,
        pixel_h: 1050,
    };
    let expected_resize_bytes = [0x00, 0x8C, 0x00, 0x2D, 0x06, 0x90, 0x04, 0x1A];
    assert_eq!(resize.encode(), expected_resize_bytes);
    let resize_frame = Frame::resize(1, resize).expect("resize frame");
    assert_golden_wire(&resize_frame, 0x06, &expected_resize_bytes);
    assert_eq!(resize_frame.decode_resize().expect("resize decode"), resize);
    assert!(matches!(
        ResizePayload::decode(&[0u8; 7]),
        Err(ProtocolError::InvalidPayload(_))
    ));

    // 0x07 FOCUS: strictly [0] / [1], rejecting [2] and [].
    let focus_on = Frame::focus(1, true).expect("focus true frame");
    assert_golden_wire(&focus_on, 0x07, &[1]);
    assert!(focus_on.decode_focus().expect("focus true decode"));
    let focus_off = Frame::focus(1, false).expect("focus false frame");
    assert_golden_wire(&focus_off, 0x07, &[0]);
    assert!(!focus_off.decode_focus().expect("focus false decode"));
    for invalid_payload in [vec![2u8], vec![], vec![0, 1]] {
        let bad = Frame::new(1, FrameKind::Focus, invalid_payload.clone()).expect("raw focus");
        assert!(
            matches!(bad.decode_focus(), Err(ProtocolError::InvalidPayload(_))),
            "FOCUS payload {invalid_payload:?} must be rejected"
        );
    }

    // 0x08 FACTS on channel 3.
    let mut osc_records = std::collections::BTreeMap::new();
    osc_records.insert(
        "task/1".to_string(),
        Osc7501StatusRecord {
            id: "task/1".to_string(),
            state: "working".to_string(),
            app: Some("pi".to_string()),
            kind: None,
            progress: Some(40),
            msg: Some("Running tests".to_string()),
            title: Some("Pi Agent".to_string()),
        },
    );
    let facts = SessionFacts {
        term_id: "term_1".to_string(),
        liveness: TermLiveness::Live,
        exit_code: None,
        signal: None,
        osc_7501_records: osc_records,
        draft_non_empty: true,
        draft_wait: true,
        title: Some("dev".to_string()),
        cwd: Some("/tmp/repo".to_string()),
        updated_at_ms: 1_700_000_000_000,
        extra: Some(json!({"rows": 45, "cols": 140})),
    };
    let facts_payload = serde_json::to_vec(&facts).expect("facts json");
    let facts_frame = Frame::facts(3, &facts).expect("facts frame");
    assert_golden_wire(&facts_frame, 0x08, &facts_payload);
    let decoded_facts = Frame::decode_exact(&facts_frame.encode().expect("encode "))
        .expect("decode facts")
        .decode_json::<SessionFacts>()
        .expect("facts decode");
    assert_eq!(decoded_facts, facts);
    assert!(decoded_facts.has_busy_osc7501());

    let mut exited_facts = facts.clone();
    exited_facts.liveness = TermLiveness::Exited;
    exited_facts.exit_code = Some(0);
    exited_facts.signal = Some("SIGTERM".to_string());
    exited_facts
        .osc_7501_records
        .get_mut("task/1")
        .expect("record")
        .state = "done".to_string();
    assert!(!exited_facts.has_busy_osc7501());
    let exited_frame = Frame::facts(3, &exited_facts).expect("exited facts frame");
    let decoded_exited = exited_frame
        .decode_json::<SessionFacts>()
        .expect("exited facts decode");
    assert_eq!(decoded_exited.liveness, TermLiveness::Exited);
    assert_eq!(decoded_exited.exit_code, Some(0));
    assert_eq!(decoded_exited.signal.as_deref(), Some("SIGTERM"));

    // 0x09 SIZE_CONTROL on channel 1.
    let size_ctrl = SizeControlPayload {
        action: SizeControlAction::Grant,
        leader_client_id: Some("app-1".to_string()),
        cols: 140,
        rows: 45,
    };
    let size_payload = serde_json::to_vec(&size_ctrl).expect("size control json");
    let size_frame = Frame::size_control(1, &size_ctrl).expect("size_control frame");
    assert_golden_wire(&size_frame, 0x09, &size_payload);
    assert_eq!(
        Frame::decode_exact(&size_frame.encode().expect("encode"))
            .expect("decode size")
            .decode_json::<SizeControlPayload>()
            .expect("size decode"),
        size_ctrl
    );

    // 0x0A CLOSE on channel 2.
    let close = ClosePayload {
        code: "normal".to_string(),
        reason: "client detached".to_string(),
    };
    let close_payload = serde_json::to_vec(&close).expect("close json");
    let close_frame = Frame::close(2, &close).expect("close frame");
    assert_golden_wire(&close_frame, 0x0A, &close_payload);
    assert_eq!(
        Frame::decode_exact(&close_frame.encode().expect("encode"))
            .expect("decode close")
            .decode_json::<ClosePayload>()
            .expect("close decode"),
        close
    );

    // Construction beyond MAX_FRAME_PAYLOAD fails closed.
    let huge = Frame::new(1, FrameKind::DataOut, vec![0u8; MAX_FRAME_PAYLOAD + 1]);
    assert!(matches!(
        huge,
        Err(ProtocolError::FrameTooLarge { len, max })
            if len == MAX_FRAME_PAYLOAD + 1 && max == MAX_FRAME_PAYLOAD
    ));
}

#[test]
fn streaming_decoder_fragmented_and_coalesced_reads_and_fail_closed_bounds() {
    let frames = vec![
        Frame::control_json(&RpcRequest::new(1, METHOD_PING, None)).expect("control"),
        Frame::data_out(1, b"line one\nline two\n".to_vec()).expect("data out"),
        Frame::credit(1, 4096).expect("credit"),
        Frame::resize(
            2,
            ResizePayload {
                cols: 120,
                rows: 40,
                pixel_w: 1440,
                pixel_h: 900,
            },
        )
        .expect("resize"),
        Frame::focus(1, true).expect("focus"),
        Frame::close(
            2,
            &ClosePayload {
                code: "normal".to_string(),
                reason: "done".to_string(),
            },
        )
        .expect("close"),
    ];
    let encoded_frames: Vec<Vec<u8>> = frames
        .iter()
        .map(|f| f.encode().expect("encode frame"))
        .collect();
    let mut stream = Vec::new();
    for enc in &encoded_frames {
        assert!(enc.len() > FRAME_HEADER_LEN, "payload must be non-empty");
        stream.extend_from_slice(enc);
    }

    // 1. Byte-by-byte feeding (1-byte chunks).
    let mut dec = FrameDecoder::new();
    let mut got = Vec::new();
    for byte in &stream {
        dec.push(std::slice::from_ref(byte));
        while let Some(frame) = dec.next_frame().expect("byte-by-byte decode") {
            got.push(frame);
        }
    }
    assert_eq!(got, frames, "byte-by-byte sequence mismatch");
    assert_eq!(dec.buffered_len(), 0, "decoder buffer must drain to empty");

    // 2. Mid-header splits (3 bytes + 6 bytes header remainder, then payload).
    for (frame, enc) in frames.iter().zip(encoded_frames.iter()) {
        let mut dec = FrameDecoder::new();
        dec.push(&enc[..3]);
        assert!(
            dec.next_frame().expect("partial 3-byte header").is_none(),
            "3-byte header prefix must not produce a frame"
        );
        assert_eq!(dec.buffered_len(), 3);
        dec.push(&enc[3..FRAME_HEADER_LEN]);
        assert!(
            dec.next_frame().expect("complete header").is_none(),
            "complete header without payload must not produce a frame"
        );
        assert_eq!(dec.buffered_len(), FRAME_HEADER_LEN);
        dec.push(&enc[FRAME_HEADER_LEN..]);
        let decoded = dec
            .next_frame()
            .expect("payload complete")
            .expect("one frame after payload arrives");
        assert_eq!(&decoded, frame);
        assert!(dec.next_frame().expect("no trailing frame").is_none());
        assert_eq!(dec.buffered_len(), 0);
    }

    // 3. Coalesced burst read.
    let mut dec = FrameDecoder::new();
    dec.push(&stream);
    let mut burst_got = Vec::new();
    while let Some(frame) = dec.next_frame().expect("coalesced decode") {
        burst_got.push(frame);
    }
    assert_eq!(burst_got, frames);
    assert_eq!(dec.buffered_len(), 0);

    // 4. Oversized payload_len rejected from the 9-byte header BEFORE payload arrives.
    let oversized_len = (MAX_FRAME_PAYLOAD as u32) + 1;
    let huge_header = golden_header(1, 0x02, oversized_len as usize);
    let mut dec = FrameDecoder::new();
    dec.push(&huge_header);
    assert!(matches!(
        dec.next_frame(),
        Err(ProtocolError::FrameTooLarge { len, max })
            if len == oversized_len as usize && max == MAX_FRAME_PAYLOAD
    ));

    // 5. Unknown frame kinds rejected from the header alone.
    for unknown in [0x00u8, 0x0C, 0xFF] {
        let hdr = golden_header(1, unknown, 0);
        let mut dec = FrameDecoder::new();
        dec.push(&hdr);
        assert!(
            matches!(dec.next_frame(), Err(ProtocolError::UnknownFrameKind(k)) if k == unknown),
            "unknown frame kind 0x{unknown:02x} must fail closed"
        );
    }

    // 6. Channel allocation violations fail closed.
    let control_on_channel_one = golden_header(1, 0x01, 0);
    let mut dec = FrameDecoder::new();
    dec.push(&control_on_channel_one);
    assert!(matches!(
        dec.next_frame(),
        Err(ProtocolError::InvalidChannel {
            kind: 0x01,
            channel_id: 1
        })
    ));
    for session_kind in [0x02u8, 0x03] {
        let on_control_channel = golden_header(0, session_kind, 0);
        let mut dec = FrameDecoder::new();
        dec.push(&on_control_channel);
        assert!(
            matches!(
                dec.next_frame(),
                Err(ProtocolError::InvalidChannel {
                    kind: k,
                    channel_id: 0
                }) if k == session_kind
            ),
            "session frame kind 0x{session_kind:02x} on channel 0 must fail closed"
        );
    }

    // 7. `decode_exact` rejects trailing bytes after a valid frame.
    let mut with_trailing = frames[1].encode().expect("encode data_out");
    with_trailing.extend_from_slice(b"trailing");
    assert!(matches!(
        Frame::decode_exact(&with_trailing),
        Err(ProtocolError::InvalidFrameHeader(_))
    ));
}

fn base_hello(role: ClientRole) -> HelloParams {
    HelloParams {
        client_name: "orbit-tui/0.4.0".to_string(),
        client_role: role,
        protocol_version: TERMD_PROTOCOL_VERSION,
        min_protocol_version: MIN_TERMD_PROTOCOL_VERSION,
        required_capabilities: vec![
            CAP_NATIVE_TERMD.to_string(),
            CAP_FRAMED_MUX_V1.to_string(),
            CAP_OSC_7501_V04.to_string(),
        ],
        remote_authority_required: true,
        framed: true,
    }
}

fn assert_handshake_rejected(result: Result<HelloResult, ProtocolError>, expected_code: &str) {
    match result {
        Err(ProtocolError::HandshakeRejected {
            code,
            fallback_allowed,
            ..
        }) => {
            assert_eq!(code, expected_code, "unexpected handshake rejection code");
            assert!(
                !fallback_allowed,
                "handshake rejection must set fallback_allowed=false"
            );
        }
        other => panic!("expected HandshakeRejected({expected_code}), got {other:?}"),
    }
}

fn assert_verify_rejected(result: Result<(), ProtocolError>, expected_code: &str) {
    match result {
        Err(ProtocolError::HandshakeRejected {
            code,
            fallback_allowed,
            ..
        }) => {
            assert_eq!(code, expected_code, "unexpected verify rejection code");
            assert!(
                !fallback_allowed,
                "server hello rejection must set fallback_allowed=false"
            );
        }
        other => panic!("expected HandshakeRejected({expected_code}), got {other:?}"),
    }
}

#[test]
fn phase1_ndjson_and_fail_closed_handshake_negotiation() {
    // NDJSON round-trip (with and without trailing newline).
    let req = base_hello(ClientRole::Observer);
    let line = encode_ndjson_line(&req).expect("encode ndjson");
    assert_eq!(line.last().copied(), Some(b'\n'), "NDJSON line ends in \\n");
    assert_eq!(
        decode_ndjson_line::<HelloParams>(&line).expect("decode ndjson with newline"),
        req
    );
    assert_eq!(
        decode_ndjson_line::<HelloParams>(&line[..line.len() - 1])
            .expect("decode ndjson without newline"),
        req
    );

    // > 64 KiB Phase 1 line rejected on encode and decode.
    let mut oversized = base_hello(ClientRole::Observer);
    oversized.client_name = "x".repeat(PHASE1_MAX_LINE_BYTES);
    assert!(matches!(
        encode_ndjson_line(&oversized),
        Err(ProtocolError::Phase1LineTooLong { len, max })
            if len > PHASE1_MAX_LINE_BYTES && max == PHASE1_MAX_LINE_BYTES
    ));
    let big_line = vec![b' '; PHASE1_MAX_LINE_BYTES + 1];
    assert!(matches!(
        decode_ndjson_line::<HelloParams>(&big_line),
        Err(ProtocolError::Phase1LineTooLong { len, max })
            if len == PHASE1_MAX_LINE_BYTES + 1 && max == PHASE1_MAX_LINE_BYTES
    ));

    // Compatible v2 + required capabilities + framed=true succeeds and verifies.
    let caps = ProtocolCapabilities::default();
    for role in [
        ClientRole::Interactive,
        ClientRole::Observer,
        ClientRole::Orchestrator,
    ] {
        let req = base_hello(role);
        let res = negotiate_termd_hello(&req, "orbit-termd/0.4.0", "trm_srv_1", &caps)
            .expect("compatible handshake must succeed");
        assert!(res.accepted);
        assert_eq!(res.server_name, "orbit-termd/0.4.0");
        assert_eq!(res.server_instance_id, "trm_srv_1");
        assert_eq!(res.negotiated_version, TERMD_PROTOCOL_VERSION);
        assert_eq!(res.negotiated_version, 2);
        assert!(res.framed);
        assert!(res.rejection_reason.is_none());
        assert_eq!(res.capabilities, caps);
        verify_server_hello(&req, &res).expect("compatible server hello must verify");
    }

    // Version mismatch cases: min=3/max=3, min=1/max=1, and min > max.
    for (min_v, max_v) in [(3u32, 3u32), (1, 1), (5, 3)] {
        let mut req = base_hello(ClientRole::Observer);
        req.min_protocol_version = min_v;
        req.protocol_version = max_v;
        let result = negotiate_termd_hello(&req, "orbit-termd/0.4.0", "trm_srv_1", &caps);
        assert_handshake_rejected(result, ERR_CODE_WIRE_VERSION_MISMATCH);
    }

    // Missing required capability with remote_authority_required=true fails closed.
    let mut missing_req = base_hello(ClientRole::Observer);
    missing_req
        .required_capabilities
        .push("cap_that_does_not_exist_v9".to_string());
    missing_req.remote_authority_required = true;
    match negotiate_termd_hello(&missing_req, "orbit-termd/0.4.0", "trm_srv_1", &caps) {
        Err(ProtocolError::HandshakeRejected {
            code,
            message,
            fallback_allowed,
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_CAPABILITY_MISSING);
            assert!(!fallback_allowed);
            assert!(
                message.contains("cap_that_does_not_exist_v9"),
                "rejection message must name the missing capability: {message}"
            );
            assert!(
                message.contains("remote_authority_required=true"),
                "rejection message must surface remote authority requirement: {message}"
            );
        }
        other => panic!("expected capability-missing rejection, got {other:?}"),
    }

    // Server lacking framed_mux_v1 when client requests framed=true fails closed.
    let caps_no_framed = ProtocolCapabilities {
        base: WireCapabilities::default(),
        protocol_features: vec![
            CAP_NATIVE_TERMD.to_string(),
            CAP_OSC_7501_V04.to_string(),
            CAP_OSC_7577.to_string(),
            CAP_OBSERVER_MODE.to_string(),
            CAP_AUTOMATIC_INPUT.to_string(),
            CAP_CREDIT_FLOW_CONTROL.to_string(),
        ],
    };
    assert!(!caps_no_framed.has_capability(CAP_FRAMED_MUX_V1));
    let mut framed_req = base_hello(ClientRole::Interactive);
    framed_req.required_capabilities =
        vec![CAP_NATIVE_TERMD.to_string(), CAP_OSC_7501_V04.to_string()];
    framed_req.framed = true;
    match negotiate_termd_hello(
        &framed_req,
        "orbit-termd/0.4.0",
        "trm_srv_1",
        &caps_no_framed,
    ) {
        Err(ProtocolError::HandshakeRejected {
            code,
            message,
            fallback_allowed,
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_CAPABILITY_MISSING);
            assert!(!fallback_allowed);
            assert!(
                message.contains(CAP_FRAMED_MUX_V1),
                "rejection message must mention framed_mux_v1: {message}"
            );
        }
        other => panic!("expected framed capability rejection, got {other:?}"),
    }

    // Tampered server HelloResult fails client-side verification fail-closed.
    let req = base_hello(ClientRole::Observer);
    let valid = negotiate_termd_hello(&req, "orbit-termd/0.4.0", "trm_srv_1", &caps)
        .expect("valid handshake");

    let mut out_of_range_high = valid.clone();
    out_of_range_high.negotiated_version = 9;
    assert_verify_rejected(
        verify_server_hello(&req, &out_of_range_high),
        ERR_CODE_WIRE_VERSION_MISMATCH,
    );
    let mut out_of_range_low = valid.clone();
    out_of_range_low.negotiated_version = 1;
    assert_verify_rejected(
        verify_server_hello(&req, &out_of_range_low),
        ERR_CODE_WIRE_VERSION_MISMATCH,
    );

    let mut omitted_cap = valid.clone();
    omitted_cap
        .capabilities
        .protocol_features
        .retain(|c| c != CAP_OSC_7501_V04);
    assert!(!omitted_cap.capabilities.has_capability(CAP_OSC_7501_V04));
    assert_verify_rejected(
        verify_server_hello(&req, &omitted_cap),
        ERR_CODE_WIRE_CAPABILITY_MISSING,
    );

    let mut declined_framed = valid.clone();
    declined_framed.framed = false;
    assert_verify_rejected(
        verify_server_hello(&req, &declined_framed),
        ERR_CODE_WIRE_CAPABILITY_MISSING,
    );

    let mut rejected = valid.clone();
    rejected.accepted = false;
    rejected.rejection_reason = Some("policy_rejected".to_string());
    assert_verify_rejected(
        verify_server_hello(&req, &rejected),
        ERR_CODE_WIRE_VERSION_MISMATCH,
    );
}

#[test]
fn channel0_rpc_role_matrix_matches_rfc0004() {
    assert_eq!(JSONRPC_VERSION, "2.0");
    let all_methods = [
        METHOD_HELLO,
        METHOD_PING,
        METHOD_SESSION_LIST,
        METHOD_SESSION_GET,
        METHOD_SESSION_CREATE,
        METHOD_SESSION_ATTACH,
        METHOD_SESSION_DETACH,
        METHOD_SESSION_CLAIM_SIZE_LEADER,
        METHOD_SESSION_INJECT_WAKE,
        METHOD_SESSION_TERMINATE,
    ];
    assert_eq!(all_methods.len(), 10, "expected exactly 10 control methods");
    let unique: std::collections::BTreeSet<&str> = all_methods.iter().copied().collect();
    assert_eq!(unique.len(), 10, "control method names must be unique");

    let read_shared = [
        METHOD_HELLO,
        METHOD_PING,
        METHOD_SESSION_LIST,
        METHOD_SESSION_GET,
        METHOD_SESSION_ATTACH,
        METHOD_SESSION_DETACH,
    ];
    let interactive_only = [
        METHOD_SESSION_CREATE,
        METHOD_SESSION_CLAIM_SIZE_LEADER,
        METHOD_SESSION_TERMINATE,
    ];

    for role in [
        ClientRole::Interactive,
        ClientRole::Observer,
        ClientRole::Orchestrator,
    ] {
        for method in all_methods {
            let expected_allowed = read_shared.contains(&method)
                || (method == METHOD_SESSION_INJECT_WAKE && role == ClientRole::Orchestrator)
                || (interactive_only.contains(&method) && role == ClientRole::Interactive);
            let result = role_allows_method(role, method);
            if expected_allowed {
                assert!(
                    result.is_ok(),
                    "role {:?} should be allowed to call {method}: {result:?}",
                    role
                );
            } else {
                // Observer hitting interactive-only methods uses E_OBSERVER_READONLY;
                // all other denials use E_ROLE_FORBIDDEN.
                let expected_code =
                    if role == ClientRole::Observer && interactive_only.contains(&method) {
                        ERR_CODE_OBSERVER_READONLY
                    } else {
                        ERR_CODE_ROLE_FORBIDDEN
                    };
                match result {
                    Err(ProtocolError::RoleForbidden {
                        role: got_role,
                        action,
                        code,
                    }) => {
                        assert_eq!(got_role, role.as_str(), "role string in error");
                        assert_eq!(action, method, "action string in error");
                        assert_eq!(
                            code, expected_code,
                            "unexpected error code for {:?} calling {method}",
                            role
                        );
                    }
                    other => panic!(
                        "role {:?} calling {method} must be rejected, got {other:?}",
                        role
                    ),
                }
            }
        }

        // Unknown methods are always rejected with E_ROLE_FORBIDDEN.
        match role_allows_method(role, "session.not_a_real_method") {
            Err(ProtocolError::RoleForbidden {
                role: got_role,
                action,
                code,
            }) => {
                assert_eq!(got_role, role.as_str());
                assert_eq!(action, "session.not_a_real_method");
                assert_eq!(code, ERR_CODE_ROLE_FORBIDDEN);
            }
            other => panic!("unknown method must be rejected for {role:?}, got {other:?}"),
        }
    }
}

#[test]
fn handshake_and_verify_server_hello_fail_closed_on_capability_and_framing_hardening() {
    // 1. `negotiate_termd_hello`: remote_authority_required without CAP_REMOTE_PTY fails closed.
    let req = base_hello(ClientRole::Interactive);
    assert!(req.remote_authority_required);
    let mut caps_no_remote = ProtocolCapabilities::default();
    caps_no_remote.base.supports_remote_pty = false;
    caps_no_remote
        .protocol_features
        .retain(|c| c != CAP_REMOTE_PTY);
    assert!(!caps_no_remote.has_capability(CAP_REMOTE_PTY));
    match negotiate_termd_hello(&req, "termd", "inst-1", &caps_no_remote) {
        Err(ProtocolError::HandshakeRejected {
            code,
            message,
            fallback_allowed,
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_CAPABILITY_MISSING);
            assert!(
                !fallback_allowed,
                "must fail closed without silent fallback"
            );
            assert!(
                message.contains(CAP_REMOTE_PTY),
                "rejection message must name remote_pty: {message}"
            );
        }
        other => panic!("missing remote_pty must be rejected, got {other:?}"),
    }

    // 2. Observer role requires CAP_OBSERVER_MODE on the server.
    let observer_req = base_hello(ClientRole::Observer);
    let mut caps_no_observer = ProtocolCapabilities::default();
    caps_no_observer
        .protocol_features
        .retain(|c| c != CAP_OBSERVER_MODE);
    assert!(!caps_no_observer.has_capability(CAP_OBSERVER_MODE));
    match negotiate_termd_hello(&observer_req, "termd", "inst-1", &caps_no_observer) {
        Err(ProtocolError::HandshakeRejected {
            code,
            message,
            fallback_allowed,
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_CAPABILITY_MISSING);
            assert!(!fallback_allowed);
            assert!(
                message.contains(CAP_OBSERVER_MODE),
                "rejection message must name observer_mode: {message}"
            );
        }
        other => panic!("observer without observer_mode cap must be rejected, got {other:?}"),
    }

    // 3. Orchestrator role requires CAP_AUTOMATIC_INPUT on the server.
    let orchestrator_req = base_hello(ClientRole::Orchestrator);
    let mut caps_no_automatic = ProtocolCapabilities::default();
    caps_no_automatic
        .protocol_features
        .retain(|c| c != CAP_AUTOMATIC_INPUT);
    assert!(!caps_no_automatic.has_capability(CAP_AUTOMATIC_INPUT));
    match negotiate_termd_hello(&orchestrator_req, "termd", "inst-1", &caps_no_automatic) {
        Err(ProtocolError::HandshakeRejected {
            code,
            message,
            fallback_allowed,
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_CAPABILITY_MISSING);
            assert!(!fallback_allowed);
            assert!(
                message.contains(CAP_AUTOMATIC_INPUT),
                "rejection message must name automatic_input: {message}"
            );
        }
        other => panic!("orchestrator without automatic_input cap must be rejected, got {other:?}"),
    }

    // Positive control: default server capabilities satisfy every role capability.
    let server_caps = ProtocolCapabilities::default();
    assert!(negotiate_termd_hello(&observer_req, "termd", "inst-1", &server_caps).is_ok());
    assert!(negotiate_termd_hello(&orchestrator_req, "termd", "inst-1", &server_caps).is_ok());
    let valid_res = negotiate_termd_hello(&req, "termd", "inst-1", &server_caps)
        .expect("valid baseline negotiation");
    assert!(verify_server_hello(&req, &valid_res).is_ok());

    // 4. verify_server_hello: client framed=false but server returns unsolicited framed=true.
    let mut req_unframed = base_hello(ClientRole::Interactive);
    req_unframed.framed = false;
    let mut tampered = valid_res.clone();
    tampered.framed = true;
    match verify_server_hello(&req_unframed, &tampered) {
        Err(ProtocolError::HandshakeRejected {
            code,
            message,
            fallback_allowed,
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_CAPABILITY_MISSING);
            assert!(!fallback_allowed);
            assert!(
                message.contains("unsolicited framed=true"),
                "unexpected message: {message}"
            );
        }
        other => panic!("unsolicited framed=true must fail closed, got {other:?}"),
    }

    // 5. verify_server_hello: framed=true without CAP_FRAMED_MUX_V1 fails closed.
    let mut req_no_framed_cap = base_hello(ClientRole::Interactive);
    req_no_framed_cap
        .required_capabilities
        .retain(|c| c != CAP_FRAMED_MUX_V1);
    let mut tampered = valid_res.clone();
    tampered.framed = true;
    tampered
        .capabilities
        .protocol_features
        .retain(|c| c != CAP_FRAMED_MUX_V1);
    assert!(!tampered.capabilities.has_capability(CAP_FRAMED_MUX_V1));
    match verify_server_hello(&req_no_framed_cap, &tampered) {
        Err(ProtocolError::HandshakeRejected {
            code,
            message,
            fallback_allowed,
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_CAPABILITY_MISSING);
            assert!(!fallback_allowed);
            assert!(
                message.contains("without advertising") && message.contains(CAP_FRAMED_MUX_V1),
                "unexpected message: {message}"
            );
        }
        other => panic!("framed=true without framed_mux_v1 must fail closed, got {other:?}"),
    }

    // 6. verify_server_hello: negotiated_version below MIN_TERMD_PROTOCOL_VERSION fails closed
    //    even when the client passed a permissive min_protocol_version=1.
    let mut req_min_one = base_hello(ClientRole::Interactive);
    req_min_one.min_protocol_version = 1;
    let mut tampered = valid_res.clone();
    tampered.negotiated_version = MIN_TERMD_PROTOCOL_VERSION - 1;
    match verify_server_hello(&req_min_one, &tampered) {
        Err(ProtocolError::HandshakeRejected {
            code,
            fallback_allowed,
            ..
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_VERSION_MISMATCH);
            assert!(!fallback_allowed);
        }
        other => panic!("sub-minimum negotiated version must fail closed, got {other:?}"),
    }

    // 7. verify_server_hello: remote_authority_required + server omits CAP_REMOTE_PTY.
    let req_remote = base_hello(ClientRole::Interactive);
    let mut tampered = valid_res.clone();
    tampered.capabilities.base.supports_remote_pty = false;
    tampered
        .capabilities
        .protocol_features
        .retain(|c| c != CAP_REMOTE_PTY);
    assert!(!tampered.capabilities.has_capability(CAP_REMOTE_PTY));
    match verify_server_hello(&req_remote, &tampered) {
        Err(ProtocolError::HandshakeRejected {
            code,
            message,
            fallback_allowed,
        }) => {
            assert_eq!(code, ERR_CODE_WIRE_CAPABILITY_MISSING);
            assert!(!fallback_allowed);
            assert!(
                message.contains(CAP_REMOTE_PTY),
                "rejection message must name remote_pty: {message}"
            );
        }
        other => panic!("missing remote_pty in server hello must fail closed, got {other:?}"),
    }
}

#[test]
fn frame_decoder_bounded_push_and_decode_exact_oversized_header_fail_closed() {
    // `try_push` rejects input exceeding MAX_DECODER_BUFFER_BYTES without growing the buffer.
    let mut dec = FrameDecoder::new();
    assert_eq!(dec.buffered_len(), 0);
    let oversized = vec![0u8; MAX_DECODER_BUFFER_BYTES + 1];
    match dec.try_push(&oversized) {
        Err(ProtocolError::FrameTooLarge { len, max }) => {
            assert_eq!(len, MAX_DECODER_BUFFER_BYTES + 1);
            assert_eq!(max, MAX_DECODER_BUFFER_BYTES);
        }
        other => panic!("expected FrameTooLarge for oversized try_push, got {other:?}"),
    }
    assert_eq!(
        dec.buffered_len(),
        0,
        "rejected try_push must leave the internal buffer untouched"
    );

    // Normal small frames still decode through try_push + next_frame.
    let small_frame = Frame::data_out(1, b"ok".to_vec()).expect("data_out frame");
    let encoded = small_frame.encode().expect("encode small frame");
    let mut dec = FrameDecoder::new();
    dec.try_push(&encoded).expect("small frame accepted");
    assert_eq!(dec.buffered_len(), encoded.len());
    assert_eq!(
        dec.next_frame().expect("decode small frame"),
        Some(small_frame)
    );
    assert_eq!(dec.buffered_len(), 0);

    // Exact buffer cap is accepted, and one extra byte then fails closed.
    let mut dec = FrameDecoder::new();
    let max_buf = vec![0u8; MAX_DECODER_BUFFER_BYTES];
    dec.try_push(&max_buf).expect("exact max buffer accepted");
    assert_eq!(dec.buffered_len(), MAX_DECODER_BUFFER_BYTES);
    match dec.try_push(&[0u8]) {
        Err(ProtocolError::FrameTooLarge { len, max }) => {
            assert_eq!(len, MAX_DECODER_BUFFER_BYTES + 1);
            assert_eq!(max, MAX_DECODER_BUFFER_BYTES);
        }
        other => panic!("extra byte beyond max buffer must fail closed, got {other:?}"),
    }
    assert_eq!(dec.buffered_len(), MAX_DECODER_BUFFER_BYTES);

    // `decode_exact` rejects payload_len = MAX_FRAME_PAYLOAD + 1 directly from a 9-byte header.
    let oversized_header = golden_header(1, FrameKind::DataOut.as_u8(), MAX_FRAME_PAYLOAD + 1);
    assert_eq!(oversized_header.len(), FRAME_HEADER_LEN);
    match Frame::decode_exact(&oversized_header) {
        Err(ProtocolError::FrameTooLarge { len, max }) => {
            assert_eq!(len, MAX_FRAME_PAYLOAD + 1);
            assert_eq!(max, MAX_FRAME_PAYLOAD);
        }
        other => panic!("expected FrameTooLarge from header-only decode_exact, got {other:?}"),
    }
}
