//! Contract, parity, and negative tests for the Stage 02 `orbit-protocol` `termd`
//! wire extensions: `RESYNC (0x0B)`, `(conn_id, channel_id)` multi-connection
//! arbitration, non-Size-Leader interactive clients, credit-sufficiency resync
//! invariants, two-phase `Reserve`/`Finalize` automatic input, endpoint resolution,
//! and role/method authorization.

use std::path::PathBuf;

use orbit_protocol::{
    AutoInputContext, AutomaticInputPayload, ClientRole, ClientSlotKey, ERR_CODE_OBSERVER_READONLY,
    ERR_CODE_ROLE_FORBIDDEN, EndpointEnv, EndpointError, EndpointPlatform, ExternalSeatStatus,
    FRAME_HEADER_LEN, Frame, FrameKind, INITIAL_REPAINT_BURST_CAP_BYTES, InjectWakeStatus,
    METHOD_HELLO, METHOD_PING, METHOD_SESSION_ATTACH, METHOD_SESSION_CLAIM_SIZE_LEADER,
    METHOD_SESSION_CREATE, METHOD_SESSION_DETACH, METHOD_SESSION_GET, METHOD_SESSION_GET_OP_RESULT,
    METHOD_SESSION_INJECT_WAKE, METHOD_SESSION_LIST, METHOD_SESSION_READ_SCREEN,
    METHOD_SESSION_TERMINATE, OpOutcome, OutputDelivery, ProtocolError, ReserveAutoInputDecision,
    ResizeDecision, ResizePayload, ResyncPayload, SessionArbitrator, SizeControlAction,
    SizeControlPayload, TermLiveness, TermdEndpoint, WireTermModes, resolve_termd_endpoint,
    role_allows_method,
};

fn resize(cols: u16, rows: u16) -> ResizePayload {
    ResizePayload {
        cols,
        rows,
        pixel_w: cols.saturating_mul(8),
        pixel_h: rows.saturating_mul(16),
    }
}

fn wake(op_id: &str, seat_status: Option<ExternalSeatStatus>) -> AutomaticInputPayload {
    AutomaticInputPayload {
        ticket_id: "wake_t1".to_string(),
        op_id: op_id.to_string(),
        text: "[Orbit wake task=t1 role=executor]".to_string(),
        submit_cr: true,
        require_idle: true,
        require_empty_draft: true,
        quiet_window_ms: 0,
        seat_status,
    }
}

fn rejected(
    result: Result<ReserveAutoInputDecision, ProtocolError>,
) -> (InjectWakeStatus, Option<OpOutcome>) {
    match result {
        Ok(ReserveAutoInputDecision::Rejected {
            status,
            recorded_status,
        }) => (status, recorded_status),
        other => panic!("expected Rejected, got {other:?}"),
    }
}

#[test]
fn resync_frame_golden_wire_bytes_roundtrip_and_channel_rejection() {
    assert_eq!(FrameKind::from_u8(0x0B).unwrap(), FrameKind::Resync);
    assert_eq!(FrameKind::Resync.as_u8(), 0x0B);
    assert!(matches!(
        FrameKind::from_u8(0x0C),
        Err(ProtocolError::UnknownFrameKind(0x0C))
    ));

    let modes = WireTermModes {
        alt_screen: true,
        bracketed_paste: true,
        sgr_mouse: true,
        kitty_keyboard_flags: 5,
        show_cursor: false,
        ..WireTermModes::default()
    };
    let payload = ResyncPayload {
        history_end_line: 42,
        cols: 160,
        rows: 48,
        modes,
        generation: 2,
        snapshot_bytes: 1024,
    };
    let frame = Frame::resync(1, &payload).unwrap();
    assert_eq!(frame.channel_id, 1);
    assert_eq!(frame.kind, FrameKind::Resync);

    let golden_payload = concat!(
        r#"{"history_end_line":42,"cols":160,"rows":48,"modes":{"alt_screen":true,"#,
        r#""application_cursor":false,"application_keypad":false,"bracketed_paste":true,"#,
        r#""focus_events":false,"mouse_report_click":false,"mouse_drag":false,"#,
        r#""mouse_motion":false,"sgr_mouse":true,"kitty_keyboard_flags":5,"#,
        r#""synchronized_output":false,"show_cursor":false},"generation":2,"snapshot_bytes":1024}"#
    );
    let encoded = frame.encode().unwrap();
    assert_eq!(encoded.len(), FRAME_HEADER_LEN + golden_payload.len());
    // Golden header: channel_id=1 (BE u32), kind=0x0B, payload_len=BE u32.
    assert_eq!(&encoded[0..4], &1u32.to_be_bytes());
    assert_eq!(encoded[4], 0x0B);
    assert_eq!(
        u32::from_be_bytes(encoded[5..9].try_into().unwrap()) as usize,
        golden_payload.len()
    );
    assert_eq!(
        std::str::from_utf8(&encoded[FRAME_HEADER_LEN..]).unwrap(),
        golden_payload
    );

    let decoded = Frame::decode_exact(&encoded).unwrap();
    assert_eq!(decoded, frame);
    assert_eq!(decoded.decode_json::<ResyncPayload>().unwrap(), payload);

    // Omitting `modes`/`generation`/`snapshot_bytes` uses wire defaults.
    let minimal: ResyncPayload = serde_json::from_str(
        r#"{"history_end_line":7,"cols":80,"rows":24,"modes":{"alt_screen":true}}"#,
    )
    .unwrap();
    assert_eq!(minimal.generation, 0);
    assert_eq!(minimal.snapshot_bytes, 0);
    assert!(minimal.modes.alt_screen);
    assert!(minimal.modes.show_cursor);
    let default_modes: ResyncPayload =
        serde_json::from_str(r#"{"history_end_line":0,"cols":80,"rows":24}"#).unwrap();
    assert_eq!(default_modes.modes, WireTermModes::default());
    assert!(default_modes.modes.show_cursor);

    // RESYNC is a session frame and MUST be rejected on control channel 0.
    assert!(matches!(
        Frame::resync(0, &payload),
        Err(ProtocolError::InvalidChannel {
            kind: 0x0B,
            channel_id: 0
        })
    ));
    assert!(matches!(
        Frame::new(0, FrameKind::Resync, b"{}".to_vec()),
        Err(ProtocolError::InvalidChannel {
            kind: 0x0B,
            channel_id: 0
        })
    ));
}

#[test]
fn multi_connection_same_channel_id_arbitration_is_isolated() {
    let mut arb = SessionArbitrator::new("term_multi", 100, 30);
    let slot_a = ClientSlotKey::new(1, 1);
    let slot_b = ClientSlotKey::new(2, 1);

    // Two connections both attach channel_id = 1 without collision.
    let attach_a = arb
        .attach_slot(slot_a, "conn1-tui", ClientRole::Interactive, 100, true)
        .unwrap();
    assert_eq!(
        attach_a,
        SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some("conn1-tui".to_string()),
            cols: 100,
            rows: 30,
        }
    );
    let attach_b = arb
        .attach_slot(slot_b, "conn2-tui", ClientRole::Interactive, 100, true)
        .unwrap();
    assert_eq!(attach_b.action, SizeControlAction::Status);
    assert_eq!(attach_b.leader_client_id.as_deref(), Some("conn1-tui"));
    assert_eq!(arb.client_slot(slot_a).unwrap().client_id, "conn1-tui");
    assert_eq!(arb.client_slot(slot_b).unwrap().client_id, "conn2-tui");
    assert_eq!(arb.attached_clients().count(), 2);
    assert!(matches!(
        arb.attach_slot(slot_b, "dup", ClientRole::Observer, 0, false),
        Err(ProtocolError::InvalidChannel {
            kind: 0x02,
            channel_id: 1
        })
    ));

    // Independent focus.
    arb.handle_focus_slot(slot_a, true).unwrap();
    assert!(arb.client_slot(slot_a).unwrap().focused);
    assert!(!arb.client_slot(slot_b).unwrap().focused);
    arb.handle_focus_slot(slot_b, true).unwrap();
    assert!(arb.client_slot(slot_a).unwrap().focused);
    assert!(arb.client_slot(slot_b).unwrap().focused);

    // Independent human DATA_IN timestamps (max monotonic).
    arb.handle_data_in_slot(slot_b, 2000).unwrap();
    assert_eq!(arb.last_human_input_ms, Some(2000));
    arb.handle_data_in_slot(slot_a, 1000).unwrap();
    assert_eq!(arb.last_human_input_ms, Some(2000));

    // Non-leader resize is ignored; leader resize applies.
    match arb.handle_resize_slot(slot_b, resize(80, 20)).unwrap() {
        ResizeDecision::IgnoredNonLeader { reminder } => {
            assert_eq!(reminder.leader_client_id.as_deref(), Some("conn1-tui"));
            assert_eq!((reminder.cols, reminder.rows), (100, 30));
        }
        other => panic!("expected IgnoredNonLeader, got {other:?}"),
    }
    assert_eq!((arb.cols, arb.rows), (100, 30));
    assert_eq!(
        arb.handle_resize_slot(slot_a, resize(120, 40)).unwrap(),
        ResizeDecision::Applied {
            cols: 120,
            rows: 40
        }
    );
    assert_eq!((arb.cols, arb.rows), (120, 40));

    // Independent credit / resync state per slot.
    let outs = arb.enqueue_output_slots(b"abc");
    assert_eq!(outs.len(), 2);
    for (slot, delivery) in &outs {
        match delivery {
            OutputDelivery::Send {
                bytes,
                remaining_credit,
            } => {
                assert_eq!(bytes, b"abc");
                assert_eq!(*remaining_credit, 97);
                assert!(!arb.client_slot(*slot).unwrap().resync_required);
            }
            other => panic!("expected Send, got {other:?}"),
        }
    }

    // Stall both, then only slot A replenishes credit and completes resync.
    let stall = vec![0u8; 200];
    let stalled = arb.enqueue_output_slots(&stall);
    for (_, delivery) in &stalled {
        assert_eq!(*delivery, OutputDelivery::CoalescedResyncPending);
    }
    assert!(arb.client_slot(slot_a).unwrap().resync_required);
    assert!(arb.client_slot(slot_b).unwrap().resync_required);

    let grant = arb.grant_credit_slot(slot_a, 4096).unwrap();
    assert!(grant.needs_resync_snapshot);
    assert_eq!(grant.new_credit, 4096 + 97);
    assert!(arb.client_slot(slot_a).unwrap().resync_required);
    assert_eq!(arb.client_slot(slot_b).unwrap().credit_bytes, 97);
    assert!(arb.client_slot(slot_b).unwrap().resync_required);

    assert!(arb.try_begin_resync_slot(slot_a, 100).unwrap());
    assert!(!arb.client_slot(slot_a).unwrap().resync_required);
    assert_eq!(
        arb.client_slot(slot_a).unwrap().credit_bytes,
        4096 + 97 - 100
    );
    assert!(arb.client_slot(slot_b).unwrap().resync_required);
    assert_eq!(arb.client_slot(slot_b).unwrap().credit_bytes, 97);

    let next = arb.enqueue_output_slots(b"x");
    assert_eq!(next[0].0, slot_a);
    assert!(matches!(next[0].1, OutputDelivery::Send { .. }));
    assert_eq!(next[1].0, slot_b);
    assert_eq!(next[1].1, OutputDelivery::CoalescedResyncPending);

    // Detach isolation: removing conn 2's slot never touches conn 1's slot.
    assert!(arb.detach_slot(slot_b).is_none());
    assert!(arb.client_slot(slot_b).is_none());
    assert!(arb.client_slot(slot_a).is_some());
    assert_eq!(arb.attached_clients().count(), 1);

    // Detaching conn 1's leader slot revokes leadership (no eligible clients remain).
    let revoked = arb.detach_slot(slot_a).unwrap();
    assert_eq!(
        revoked,
        SizeControlPayload {
            action: SizeControlAction::Revoke,
            leader_client_id: None,
            cols: 120,
            rows: 40,
        }
    );
    assert!(arb.leader_slot().is_none());
    assert_eq!(arb.attached_clients().count(), 0);
}

#[test]
fn size_leader_eligible_false_interactive_client_is_never_size_leader() {
    let mut arb = SessionArbitrator::new("term_viewer", 120, 40);
    let ineligible = ClientSlotKey::new(1, 1);
    let eligible = ClientSlotKey::new(2, 1);

    // Attach never auto-elects the ineligible interactive client.
    let attach = arb
        .attach_slot(ineligible, "viewer", ClientRole::Interactive, 512, false)
        .unwrap();
    assert_eq!(
        attach,
        SizeControlPayload {
            action: SizeControlAction::Status,
            leader_client_id: None,
            cols: 120,
            rows: 40,
        }
    );
    assert!(arb.leader_slot().is_none());
    let client = arb.client_slot(ineligible).unwrap();
    assert!(!client.size_leader_eligible);
    assert!(!client.can_lead_size());

    // Allowed to send DATA_IN and update last_human_input_ms.
    arb.handle_data_in_slot(ineligible, 5000).unwrap();
    assert_eq!(arb.last_human_input_ms, Some(5000));
    arb.handle_data_in_slot(ineligible, 4000).unwrap();
    assert_eq!(arb.last_human_input_ms, Some(5000));

    // Explicit claim is rejected.
    match arb.claim_size_leader_slot(ineligible) {
        Err(ProtocolError::RoleForbidden { role, action, code }) => {
            assert_eq!(role, "interactive");
            assert!(action.contains("size_leader_eligible=false"));
            assert_eq!(code, ERR_CODE_ROLE_FORBIDDEN);
        }
        other => panic!("expected RoleForbidden, got {other:?}"),
    }
    assert!(arb.leader_slot().is_none());

    // RESIZE from the ineligible client is ignored without shrinking the PTY.
    match arb.handle_resize_slot(ineligible, resize(70, 20)).unwrap() {
        ResizeDecision::IgnoredNonLeader { reminder } => {
            assert_eq!(reminder.action, SizeControlAction::Status);
            assert_eq!(reminder.leader_client_id, None);
            assert_eq!((reminder.cols, reminder.rows), (120, 40));
        }
        other => panic!("expected IgnoredNonLeader, got {other:?}"),
    }
    assert_eq!((arb.cols, arb.rows), (120, 40));

    // An eligible client attaches and becomes leader; detaching it must NOT
    // promote the ineligible interactive client.
    let grant = arb
        .attach_slot(eligible, "editor", ClientRole::Interactive, 512, true)
        .unwrap();
    assert_eq!(grant.action, SizeControlAction::Grant);
    assert_eq!(grant.leader_client_id.as_deref(), Some("editor"));
    assert_eq!(arb.leader_slot(), Some(eligible));

    let revoke = arb.detach_slot(eligible).unwrap();
    assert_eq!(
        revoke,
        SizeControlPayload {
            action: SizeControlAction::Revoke,
            leader_client_id: None,
            cols: 120,
            rows: 40,
        }
    );
    assert!(arb.leader_slot().is_none());
    assert!(arb.client_slot(ineligible).is_some());
    assert!(arb.claim_size_leader_slot(ineligible).is_err());
    assert_eq!((arb.cols, arb.rows), (120, 40));
}

#[test]
fn resync_credit_sufficiency_invariant_prevents_blank_screen_deadlock() {
    let mut arb = SessionArbitrator::new("term_resync", 80, 24);
    let slot = ClientSlotKey::new(1, 1);
    arb.attach_slot(slot, "tui", ClientRole::Interactive, 0, true)
        .unwrap();
    assert_eq!(arb.client_slot(slot).unwrap().credit_bytes, 0);

    // Output with zero credit coalesces and requires RESYNC without dropping frames.
    assert_eq!(
        arb.enqueue_output_slots(b"output-data"),
        vec![(slot, OutputDelivery::CoalescedResyncPending)]
    );
    assert!(arb.client_slot(slot).unwrap().resync_required);

    // A small CREDIT(4096) against a 40960-byte snapshot must NOT clear resync_required
    // (no blank-screen deadlock where RESYNC is emitted then snapshot is dropped).
    let small = arb.grant_credit_slot(slot, 4096).unwrap();
    assert_eq!(small.new_credit, 4096);
    assert!(small.needs_resync_snapshot);
    assert!(arb.client_slot(slot).unwrap().resync_required);
    assert!(!arb.try_begin_resync_slot(slot, 40960).unwrap());
    assert!(arb.client_slot(slot).unwrap().resync_required);
    assert_eq!(arb.client_slot(slot).unwrap().credit_bytes, 4096);
    assert_eq!(
        arb.enqueue_output_slots(b"x"),
        vec![(slot, OutputDelivery::CoalescedResyncPending)]
    );

    // Granting sufficient credit succeeds, deducts the snapshot bytes, and resumes output.
    let top_up = arb.grant_credit_slot(slot, 38_912).unwrap();
    assert_eq!(top_up.new_credit, 43_008);
    assert!(top_up.needs_resync_snapshot);
    assert!(arb.client_slot(slot).unwrap().resync_required);
    assert!(arb.try_begin_resync_slot(slot, 40960).unwrap());
    assert!(!arb.client_slot(slot).unwrap().resync_required);
    assert_eq!(arb.client_slot(slot).unwrap().credit_bytes, 2_048);

    let resumed = arb.enqueue_output_slots(b"fresh-frame");
    assert_eq!(
        resumed,
        vec![(
            slot,
            OutputDelivery::Send {
                bytes: b"fresh-frame".to_vec(),
                remaining_credit: 2_048 - 11,
            }
        )]
    );

    // try_begin_resync_slot returns false (not error) when no resync is pending.
    assert!(!arb.try_begin_resync_slot(slot, 10).unwrap());

    // Oversized snapshot (> INITIAL_REPAINT_BURST_CAP_BYTES) fails closed with FrameTooLarge
    // and leaves resync_required intact.
    let big = vec![0u8; 4_096];
    assert_eq!(
        arb.enqueue_output_slots(&big),
        vec![(slot, OutputDelivery::CoalescedResyncPending)]
    );
    assert!(arb.client_slot(slot).unwrap().resync_required);
    let oversized = INITIAL_REPAINT_BURST_CAP_BYTES as usize + 1;
    assert!(matches!(
        arb.try_begin_resync_slot(slot, oversized),
        Err(ProtocolError::FrameTooLarge { len, max })
            if len == oversized && max == INITIAL_REPAINT_BURST_CAP_BYTES as usize
    ));
    assert!(arb.client_slot(slot).unwrap().resync_required);

    // Single-connection `grant_credit` legacy wrapper clears resync_required immediately.
    let mut legacy = SessionArbitrator::new("term_legacy", 80, 24);
    legacy
        .attach_client("app", 1, ClientRole::Interactive, 0)
        .unwrap();
    assert_eq!(
        legacy.enqueue_output(b"data"),
        vec![(1, OutputDelivery::CoalescedResyncPending)]
    );
    let outcome = legacy.grant_credit(1, 1024).unwrap();
    assert!(outcome.needs_resync_snapshot);
    assert!(!legacy.client(1).unwrap().resync_required);
}

#[test]
fn reserve_finalize_two_phase_automatic_input_negative_matrix() {
    let mut arb = SessionArbitrator::with_generation("term_auto", 7, 100, 30);

    // Role gate happens before any state inspection.
    assert!(matches!(
        arb.reserve_automatic_input(
            ClientRole::Observer,
            &wake("op_role", None),
            1000,
            &AutoInputContext::default()
        ),
        Err(ProtocolError::RoleForbidden { code, .. }) if code == ERR_CODE_OBSERVER_READONLY
    ));
    assert!(matches!(
        arb.reserve_automatic_input(
            ClientRole::Interactive,
            &wake("op_role", None),
            1000,
            &AutoInputContext::default()
        ),
        Err(ProtocolError::RoleForbidden { code, .. }) if code == ERR_CODE_ROLE_FORBIDDEN
    ));

    // Pre-record an op_id so precedence vs DuplicateOp/busy/draft is observable.
    arb.finalize_automatic_input("dup_1", OpOutcome::Written);
    assert_eq!(arb.op_result("dup_1"), Some(OpOutcome::Written));

    let everything_blocking = AutoInputContext {
        screen_has_unsent_draft: true,
        screen_has_modal_prompt: true,
        seat_agent_exited: true,
        seat_status: Some(ExternalSeatStatus::Working),
        injection_in_progress: true,
        expected_generation: Some(arb.generation + 1),
    };
    assert_eq!(
        rejected(arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &wake("dup_1", None),
            1000,
            &everything_blocking
        )),
        (InjectWakeStatus::SeatAgentExited, None)
    );

    // GenerationMismatch also fails closed before DuplicateOp/busy/draft.
    let mismatch = AutoInputContext {
        seat_agent_exited: false,
        ..everything_blocking.clone()
    };
    assert_eq!(
        rejected(arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &wake("dup_1", None),
            1000,
            &mismatch
        )),
        (InjectWakeStatus::GenerationMismatch, None)
    );

    // Exited term liveness also rejects before duplicate checks.
    arb.facts.liveness = TermLiveness::Exited;
    assert_eq!(
        rejected(arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &wake("dup_1", None),
            1000,
            &AutoInputContext::default()
        )),
        (InjectWakeStatus::Exited, None)
    );
    arb.facts.liveness = TermLiveness::Live;

    // Recorded op_id is returned as DuplicateOp with recorded_status.
    assert_eq!(
        rejected(arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &wake("dup_1", None),
            1000,
            &AutoInputContext::default()
        )),
        (InjectWakeStatus::DuplicateOp, Some(OpOutcome::Written))
    );

    // CanceledBeforeWrite does NOT poison op_id: immediate retry reserves again.
    let canceled = wake("cancel_1", None);
    assert_eq!(
        arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &canceled,
            1000,
            &AutoInputContext::default()
        )
        .unwrap(),
        ReserveAutoInputDecision::Reserved
    );
    arb.finalize_automatic_input("cancel_1", OpOutcome::CanceledBeforeWrite);
    assert_eq!(arb.op_result("cancel_1"), None);
    assert_eq!(
        arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &canceled,
            1000,
            &AutoInputContext::default()
        )
        .unwrap(),
        ReserveAutoInputDecision::Reserved
    );

    // Aborted, Uncertain, and Written ARE retained and deduplicated.
    for (op_id, outcome) in [
        ("op_written", OpOutcome::Written),
        ("op_aborted", OpOutcome::Aborted),
        ("op_uncertain", OpOutcome::Uncertain),
    ] {
        let input = wake(op_id, None);
        assert_eq!(
            arb.reserve_automatic_input(
                ClientRole::Orchestrator,
                &input,
                1000,
                &AutoInputContext::default()
            )
            .unwrap(),
            ReserveAutoInputDecision::Reserved
        );
        assert_eq!(arb.op_result(op_id), None);
        arb.finalize_automatic_input(op_id, outcome);
        assert_eq!(arb.op_result(op_id), Some(outcome));
        assert_eq!(
            rejected(arb.reserve_automatic_input(
                ClientRole::Orchestrator,
                &input,
                1000,
                &AutoInputContext::default()
            )),
            (InjectWakeStatus::DuplicateOp, Some(outcome))
        );
    }

    // injection_in_progress returns BusyDeferred WITHOUT recording op_id.
    let inject_ctx = AutoInputContext {
        injection_in_progress: true,
        ..AutoInputContext::default()
    };
    let inject_wake = wake("busy_inject", None);
    assert_eq!(
        rejected(arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &inject_wake,
            1000,
            &inject_ctx
        )),
        (InjectWakeStatus::BusyDeferred, None)
    );
    assert_eq!(arb.op_result("busy_inject"), None);
    assert_eq!(
        arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &inject_wake,
            1000,
            &AutoInputContext::default()
        )
        .unwrap(),
        ReserveAutoInputDecision::Reserved
    );

    // Working | Blocked seat status beats draft_wait.
    for status in [ExternalSeatStatus::Working, ExternalSeatStatus::Blocked] {
        let ctx = AutoInputContext {
            seat_status: Some(status),
            screen_has_unsent_draft: true,
            screen_has_modal_prompt: true,
            ..AutoInputContext::default()
        };
        assert_eq!(
            rejected(arb.reserve_automatic_input(
                ClientRole::Orchestrator,
                &wake("busy_ctx", Some(status)),
                1000,
                &ctx
            )),
            (InjectWakeStatus::BusyDeferred, None)
        );
    }
    // Payload seat_status is used as fallback when ctx.seat_status is None.
    assert_eq!(
        rejected(arb.reserve_automatic_input(
            ClientRole::Orchestrator,
            &wake("busy_payload", Some(ExternalSeatStatus::Working)),
            1000,
            &AutoInputContext {
                screen_has_unsent_draft: true,
                ..AutoInputContext::default()
            }
        )),
        (InjectWakeStatus::BusyDeferred, None)
    );

    // Modal prompt or unsent draft yields DraftWaitDeferred.
    for ctx in [
        AutoInputContext {
            screen_has_modal_prompt: true,
            ..AutoInputContext::default()
        },
        AutoInputContext {
            screen_has_unsent_draft: true,
            ..AutoInputContext::default()
        },
    ] {
        assert_eq!(
            rejected(arb.reserve_automatic_input(
                ClientRole::Orchestrator,
                &wake("draft_wait", None),
                1000,
                &ctx
            )),
            (InjectWakeStatus::DraftWaitDeferred, None)
        );
    }
    assert_eq!(arb.op_result("draft_wait"), None);
}

#[test]
fn termd_endpoint_precedence_stripping_and_overflow_contract() {
    // Precedence: ORBIT_TERMD_SOCKET > global settings_socket > platform default.
    let env = EndpointEnv {
        orbit_termd_socket: Some("unix:///tmp/override.sock".into()),
        settings_socket: Some("/tmp/settings.sock".into()),
        home: Some("/Users/alice".into()),
        uid: Some(501),
        ..EndpointEnv::default()
    };
    for platform in [EndpointPlatform::MacOs, EndpointPlatform::Linux] {
        let resolved = resolve_termd_endpoint(platform, &env).unwrap();
        assert_eq!(
            resolved,
            TermdEndpoint::UnixSocket {
                path: PathBuf::from("/tmp/override.sock"),
            }
        );
        assert_eq!(resolved.to_uri(), "unix:///tmp/override.sock");
        assert_eq!(resolved.display_path(), "/tmp/override.sock");
    }

    let settings_only = EndpointEnv {
        orbit_termd_socket: Some("   ".into()),
        settings_socket: Some("unix:///tmp/from-settings.sock".into()),
        ..env.clone()
    };
    assert_eq!(
        resolve_termd_endpoint(EndpointPlatform::MacOs, &settings_only).unwrap(),
        TermdEndpoint::UnixSocket {
            path: PathBuf::from("/tmp/from-settings.sock"),
        }
    );

    // Windows Named Pipe explicit override with pipe:// stripping + to_uri().
    let win_env = EndpointEnv {
        orbit_termd_socket: Some("pipe://orbit-termd-custom".into()),
        settings_socket: Some("settings-pipe".into()),
        windows_user_id: Some("S-1-5-21-123".into()),
        ..EndpointEnv::default()
    };
    let win = resolve_termd_endpoint(EndpointPlatform::Windows, &win_env).unwrap();
    assert_eq!(
        win,
        TermdEndpoint::NamedPipe {
            name: "orbit-termd-custom".to_string(),
        }
    );
    assert_eq!(win.to_uri(), "pipe://orbit-termd-custom");
    assert_eq!(win.display_path(), "orbit-termd-custom");

    let win_settings = EndpointEnv {
        orbit_termd_socket: None,
        settings_socket: Some("pipe://from-settings".into()),
        ..EndpointEnv::default()
    };
    assert_eq!(
        resolve_termd_endpoint(EndpointPlatform::Windows, &win_settings).unwrap(),
        TermdEndpoint::NamedPipe {
            name: "from-settings".to_string(),
        }
    );

    // Empty explicit endpoints fail closed; whitespace-only override falls through.
    assert!(matches!(
        resolve_termd_endpoint(
            EndpointPlatform::Linux,
            &EndpointEnv {
                orbit_termd_socket: Some("unix://".into()),
                ..EndpointEnv::default()
            }
        ),
        Err(EndpointError::InvalidEndpoint(_))
    ));
    assert!(matches!(
        resolve_termd_endpoint(
            EndpointPlatform::Windows,
            &EndpointEnv {
                orbit_termd_socket: Some("pipe://".into()),
                ..EndpointEnv::default()
            }
        ),
        Err(EndpointError::InvalidEndpoint(_))
    ));

    // Platform defaults.
    let linux_xdg = resolve_termd_endpoint(
        EndpointPlatform::Linux,
        &EndpointEnv {
            xdg_runtime_dir: Some("/run/user/1000".into()),
            home: Some("/home/alice".into()),
            uid: Some(1000),
            ..EndpointEnv::default()
        },
    )
    .unwrap();
    assert_eq!(
        linux_xdg,
        TermdEndpoint::UnixSocket {
            path: PathBuf::from("/run/user/1000/orbit/termd.sock"),
        }
    );
    assert_eq!(linux_xdg.to_uri(), "unix:///run/user/1000/orbit/termd.sock");

    let linux_home = resolve_termd_endpoint(
        EndpointPlatform::Linux,
        &EndpointEnv {
            orbit_home: Some("/opt/orbit-home".into()),
            home: Some("/home/alice".into()),
            uid: Some(1000),
            ..EndpointEnv::default()
        },
    )
    .unwrap();
    assert_eq!(
        linux_home,
        TermdEndpoint::UnixSocket {
            path: PathBuf::from("/opt/orbit-home/.cache/orbit/run/termd.sock"),
        }
    );
    assert!(matches!(
        resolve_termd_endpoint(EndpointPlatform::Linux, &EndpointEnv::default()),
        Err(EndpointError::MissingHomeOrRuntimeDir)
    ));

    let mac_default = resolve_termd_endpoint(
        EndpointPlatform::MacOs,
        &EndpointEnv {
            orbit_home: Some("/Users/alice".into()),
            home: Some("/Users/fallback".into()),
            uid: Some(501),
            ..EndpointEnv::default()
        },
    )
    .unwrap();
    assert_eq!(
        mac_default,
        TermdEndpoint::UnixSocket {
            path: PathBuf::from("/Users/alice/Library/Application Support/orbit/termd.sock"),
        }
    );
    assert!(matches!(
        resolve_termd_endpoint(EndpointPlatform::MacOs, &EndpointEnv::default()),
        Err(EndpointError::MissingHomeOrRuntimeDir)
    ));

    let win_default = resolve_termd_endpoint(
        EndpointPlatform::Windows,
        &EndpointEnv {
            windows_user_id: Some("Alice Smith".into()),
            ..EndpointEnv::default()
        },
    )
    .unwrap();
    assert_eq!(
        win_default,
        TermdEndpoint::NamedPipe {
            name: r"\\.\pipe\orbit-termd-AliceSmith".to_string(),
        }
    );
    assert_eq!(
        win_default.to_uri(),
        r"pipe://\\.\pipe\orbit-termd-AliceSmith"
    );
    let win_no_user =
        resolve_termd_endpoint(EndpointPlatform::Windows, &EndpointEnv::default()).unwrap();
    assert_eq!(
        win_no_user,
        TermdEndpoint::NamedPipe {
            name: r"\\.\pipe\orbit-termd-user".to_string(),
        }
    );

    // SUN_LEN overflow: defaults fall back to /tmp/orbit-<uid>/termd.sock...
    let long_home = format!("/Users/{}", "a".repeat(80));
    let mac_fallback = resolve_termd_endpoint(
        EndpointPlatform::MacOs,
        &EndpointEnv {
            home: Some(long_home.clone()),
            uid: Some(501),
            ..EndpointEnv::default()
        },
    )
    .unwrap();
    assert_eq!(
        mac_fallback,
        TermdEndpoint::UnixSocket {
            path: PathBuf::from("/tmp/orbit-501/termd.sock"),
        }
    );
    let long_xdg = format!("/run/{}", "x".repeat(120));
    let linux_fallback = resolve_termd_endpoint(
        EndpointPlatform::Linux,
        &EndpointEnv {
            xdg_runtime_dir: Some(long_xdg),
            uid: Some(1000),
            ..EndpointEnv::default()
        },
    )
    .unwrap();
    assert_eq!(
        linux_fallback,
        TermdEndpoint::UnixSocket {
            path: PathBuf::from("/tmp/orbit-1000/termd.sock"),
        }
    );

    // ...while explicit overrides fail closed with PathTooLong at max+1 and accept exact max.
    let mac_max = orbit_protocol::MACOS_UNIX_SOCKET_MAX_BYTES;
    let mac_exact = format!("/{}", "a".repeat(mac_max - 1));
    assert_eq!(mac_exact.len(), mac_max);
    assert!(
        resolve_termd_endpoint(
            EndpointPlatform::MacOs,
            &EndpointEnv {
                orbit_termd_socket: Some(mac_exact),
                ..EndpointEnv::default()
            }
        )
        .is_ok()
    );
    let mac_too_long = format!("/{}", "a".repeat(mac_max));
    assert!(matches!(
        resolve_termd_endpoint(
            EndpointPlatform::MacOs,
            &EndpointEnv {
                orbit_termd_socket: Some(mac_too_long),
                ..EndpointEnv::default()
            }
        ),
        Err(EndpointError::PathTooLong { len, max, .. }) if len == mac_max + 1 && max == mac_max
    ));

    let linux_max = orbit_protocol::LINUX_UNIX_SOCKET_MAX_BYTES;
    let linux_exact = format!("/{}", "b".repeat(linux_max - 1));
    assert_eq!(linux_exact.len(), linux_max);
    assert!(
        resolve_termd_endpoint(
            EndpointPlatform::Linux,
            &EndpointEnv {
                orbit_termd_socket: Some(linux_exact),
                ..EndpointEnv::default()
            }
        )
        .is_ok()
    );
    let linux_too_long = format!("/{}", "b".repeat(linux_max));
    assert!(matches!(
        resolve_termd_endpoint(
            EndpointPlatform::Linux,
            &EndpointEnv {
                orbit_termd_socket: Some(linux_too_long),
                ..EndpointEnv::default()
            }
        ),
        Err(EndpointError::PathTooLong { len, max, .. }) if len == linux_max + 1 && max == linux_max
    ));
    // Global settings socket overflow also fails closed.
    assert!(matches!(
        resolve_termd_endpoint(
            EndpointPlatform::Linux,
            &EndpointEnv {
                settings_socket: Some(format!("/{}", "c".repeat(linux_max))),
                ..EndpointEnv::default()
            }
        ),
        Err(EndpointError::PathTooLong { max, .. }) if max == linux_max
    ));
}

#[test]
fn role_allows_method_matrix_for_screen_read_and_op_result() {
    // session.read_screen: Interactive + Observer only; Orchestrator rejected.
    for role in [ClientRole::Interactive, ClientRole::Observer] {
        assert!(role_allows_method(role, METHOD_SESSION_READ_SCREEN).is_ok());
    }
    match role_allows_method(ClientRole::Orchestrator, METHOD_SESSION_READ_SCREEN) {
        Err(ProtocolError::RoleForbidden { role, action, code }) => {
            assert_eq!(role, "orchestrator");
            assert_eq!(action, METHOD_SESSION_READ_SCREEN);
            assert_eq!(code, ERR_CODE_ROLE_FORBIDDEN);
        }
        other => panic!("expected RoleForbidden, got {other:?}"),
    }

    // session.get_op_result: Orchestrator only.
    assert!(role_allows_method(ClientRole::Orchestrator, METHOD_SESSION_GET_OP_RESULT).is_ok());
    for role in [ClientRole::Interactive, ClientRole::Observer] {
        match role_allows_method(role, METHOD_SESSION_GET_OP_RESULT) {
            Err(ProtocolError::RoleForbidden { action, code, .. }) => {
                assert_eq!(action, METHOD_SESSION_GET_OP_RESULT);
                assert_eq!(code, ERR_CODE_ROLE_FORBIDDEN);
            }
            other => panic!("expected RoleForbidden for {role:?}, got {other:?}"),
        }
    }

    // Common read-only/attach methods stay open to every role.
    for role in [
        ClientRole::Interactive,
        ClientRole::Observer,
        ClientRole::Orchestrator,
    ] {
        for method in [
            METHOD_HELLO,
            METHOD_PING,
            METHOD_SESSION_LIST,
            METHOD_SESSION_GET,
            METHOD_SESSION_ATTACH,
            METHOD_SESSION_DETACH,
        ] {
            assert!(
                role_allows_method(role, method).is_ok(),
                "role {role:?} should be allowed {method}"
            );
        }
    }

    // Wake injection is Orchestrator-only; interactive mutations reject Observer with readonly code.
    assert!(role_allows_method(ClientRole::Orchestrator, METHOD_SESSION_INJECT_WAKE).is_ok());
    assert!(matches!(
        role_allows_method(ClientRole::Interactive, METHOD_SESSION_INJECT_WAKE),
        Err(ProtocolError::RoleForbidden { code, .. }) if code == ERR_CODE_ROLE_FORBIDDEN
    ));
    assert!(matches!(
        role_allows_method(ClientRole::Observer, METHOD_SESSION_CREATE),
        Err(ProtocolError::RoleForbidden { code, .. }) if code == ERR_CODE_OBSERVER_READONLY
    ));
    assert!(matches!(
        role_allows_method(ClientRole::Observer, METHOD_SESSION_CLAIM_SIZE_LEADER),
        Err(ProtocolError::RoleForbidden { code, .. }) if code == ERR_CODE_OBSERVER_READONLY
    ));
    assert!(matches!(
        role_allows_method(ClientRole::Orchestrator, METHOD_SESSION_TERMINATE),
        Err(ProtocolError::RoleForbidden { code, .. }) if code == ERR_CODE_ROLE_FORBIDDEN
    ));
    assert!(matches!(
        role_allows_method(ClientRole::Interactive, "session.unknown"),
        Err(ProtocolError::RoleForbidden { code, .. }) if code == ERR_CODE_ROLE_FORBIDDEN
    ));
}
