//! Multi-client arbitration, credit-backed backpressure, observer isolation, and atomic
//! `draft_wait` / `AUTOMATIC_INPUT` contract tests for `crates/orbit-protocol`.
//!
//! Covers RFC 0004 §4.1–§4.2 session rules:
//! - Single `interactive` Size Leader controls `RESIZE`; non-leaders get ignored with a
//!   `SIZE_CONTROL` reminder; `claim_size_leader` and detach re-election semantics.
//! - `observer` read-only isolation and independent per-client `CREDIT` flow control so
//!   a stalled observer with zero credit never blocks the interactive leader.
//! - 5-step atomic `draft_wait` evaluation: role gate, exited liveness, OSC 7501
//!   working/blocked busy deferral, quiet window, OSC 7577 draft, screen draft, and
//!   `op_id` idempotency without mutating human input timestamps or focus state.

use orbit_protocol::arbitration::{MAX_DELIVERED_OP_IDS, MAX_OP_ID_LEN};
use orbit_protocol::{
    AttachedClient, AutomaticInputPayload, ClientRole, CreditGrantOutcome,
    DEFAULT_ATTACH_CREDIT_BYTES, DEFAULT_QUIET_WINDOW_MS, ERR_CODE_OBSERVER_READONLY,
    ERR_CODE_ROLE_FORBIDDEN, INITIAL_REPAINT_BURST_CAP_BYTES, InjectWakeStatus,
    Osc7501StatusRecord, OutputDelivery, ProtocolError, ResizeDecision, ResizePayload,
    SessionArbitrator, SizeControlAction, SizeControlPayload, TermLiveness,
};

fn resize(cols: u16, rows: u16) -> ResizePayload {
    ResizePayload {
        cols,
        rows,
        pixel_w: cols.saturating_mul(8),
        pixel_h: rows.saturating_mul(16),
    }
}

fn status(leader: Option<&str>, cols: u16, rows: u16) -> SizeControlPayload {
    SizeControlPayload {
        action: SizeControlAction::Status,
        leader_client_id: leader.map(str::to_string),
        cols,
        rows,
    }
}

fn grant(leader: &str, cols: u16, rows: u16) -> SizeControlPayload {
    SizeControlPayload {
        action: SizeControlAction::Grant,
        leader_client_id: Some(leader.to_string()),
        cols,
        rows,
    }
}

fn osc_record(id: &str, state: &str) -> Osc7501StatusRecord {
    Osc7501StatusRecord {
        id: id.to_string(),
        state: state.to_string(),
        app: Some("pi".to_string()),
        kind: None,
        progress: None,
        msg: None,
        title: None,
    }
}

fn auto_payload(
    op_id: &str,
    require_idle: bool,
    require_empty_draft: bool,
) -> AutomaticInputPayload {
    AutomaticInputPayload {
        ticket_id: "wake_1".to_string(),
        op_id: op_id.to_string(),
        text: "[Orbit wake task=t1 role=executor]".to_string(),
        submit_cr: true,
        require_idle,
        require_empty_draft,
        quiet_window_ms: DEFAULT_QUIET_WINDOW_MS,
        seat_status: None,
    }
}

#[test]
fn size_leader_single_control_non_leader_resize_ignored_and_re_election() {
    let mut arb = SessionArbitrator::new("term_1", 120, 40);
    assert_eq!(arb.leader_client_id, None);
    assert_eq!(arb.cols, 120);
    assert_eq!(arb.rows, 40);
    assert_eq!(arb.size_control_status(), status(None, 120, 40));

    // First interactive client automatically becomes Size Leader.
    let first = arb
        .attach_client(
            "app-1",
            1,
            ClientRole::Interactive,
            DEFAULT_ATTACH_CREDIT_BYTES,
        )
        .expect("attach app-1");
    assert_eq!(first, grant("app-1", 120, 40));
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-1"));

    // Second interactive client and an observer do not steal leadership.
    let second = arb
        .attach_client(
            "app-2",
            2,
            ClientRole::Interactive,
            DEFAULT_ATTACH_CREDIT_BYTES,
        )
        .expect("attach app-2");
    assert_eq!(second, status(Some("app-1"), 120, 40));
    let observer = arb
        .attach_client("tui-1", 3, ClientRole::Observer, 0)
        .expect("attach observer");
    assert_eq!(observer, status(Some("app-1"), 120, 40));
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-1"));
    assert_eq!(arb.attached_clients().count(), 3);

    // Leader RESIZE applies.
    let applied = arb
        .handle_resize(1, resize(140, 45))
        .expect("leader resize");
    assert_eq!(
        applied,
        ResizeDecision::Applied {
            cols: 140,
            rows: 45
        }
    );
    assert_eq!((arb.cols, arb.rows), (140, 45));

    // Non-leader interactive + observer RESIZE are ignored with a SIZE_CONTROL reminder
    // pointing at the leader and its dimensions, without mutating (cols, rows).
    for ch in [2u32, 3] {
        let decision = arb
            .handle_resize(ch, resize(80, 24))
            .expect("non-leader resize");
        assert_eq!(
            decision,
            ResizeDecision::IgnoredNonLeader {
                reminder: status(Some("app-1"), 140, 45),
            },
            "channel {ch} resize must be ignored with leader reminder"
        );
    }
    assert_eq!(
        (arb.cols, arb.rows),
        (140, 45),
        "non-leader resizes must not mutate dimensions"
    );

    // Observer cannot claim Size Leader (`E_OBSERVER_READONLY`).
    match arb.claim_size_leader(3) {
        Err(ProtocolError::RoleForbidden { role, action, code }) => {
            assert_eq!(role, "observer");
            assert_eq!(action, "session.claim_size_leader");
            assert_eq!(code, ERR_CODE_OBSERVER_READONLY);
        }
        other => panic!("observer claim_size_leader must be rejected, got {other:?}"),
    }
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-1"));

    // Second interactive client claims leadership; its RESIZE now applies and the
    // previous leader's RESIZE is ignored.
    let claimed = arb.claim_size_leader(2).expect("app-2 claim leader");
    assert_eq!(claimed, grant("app-2", 140, 45));
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-2"));
    assert_eq!(
        arb.handle_resize(2, resize(100, 30))
            .expect("new leader resize"),
        ResizeDecision::Applied {
            cols: 100,
            rows: 30
        }
    );
    assert_eq!((arb.cols, arb.rows), (100, 30));
    assert_eq!(
        arb.handle_resize(1, resize(111, 33))
            .expect("old leader resize"),
        ResizeDecision::IgnoredNonLeader {
            reminder: status(Some("app-2"), 100, 30),
        }
    );
    assert_eq!((arb.cols, arb.rows), (100, 30));

    // Detaching the current leader elects the remaining interactive client.
    let election = arb.detach_client(2).expect("leader detach payload");
    assert_eq!(election, grant("app-1", 100, 30));
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-1"));
    assert!(arb.client(2).is_none());

    // Re-election prefers a focused interactive client when multiple remain.
    arb.attach_client(
        "app-3",
        4,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach app-3");
    arb.attach_client(
        "app-4",
        5,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach app-4");
    arb.handle_focus(4, true).expect("focus app-3");
    arb.handle_focus(1, false).expect("unfocus app-1");
    arb.handle_focus(5, false).expect("unfocus app-4");
    let focused_election = arb.detach_client(1).expect("leader detach payload");
    assert_eq!(
        focused_election,
        grant("app-3", 100, 30),
        "focused interactive client must win re-election"
    );
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-3"));

    // Detach leader app-3 -> only unfocused interactive app-4 remains.
    let unfocused_election = arb.detach_client(4).expect("leader detach payload");
    assert_eq!(unfocused_election, grant("app-4", 100, 30));
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-4"));

    // Detach last interactive client -> leadership revoked (observer still attached).
    let revoke = arb.detach_client(5).expect("last leader detach payload");
    assert_eq!(
        revoke,
        SizeControlPayload {
            action: SizeControlAction::Revoke,
            leader_client_id: None,
            cols: 100,
            rows: 30,
        }
    );
    assert_eq!(arb.leader_client_id, None);
    assert_eq!(arb.attached_clients().count(), 1);

    // Detaching non-leaders / unknown channels returns None.
    assert!(arb.detach_client(3).is_none(), "observer is not leader");
    assert!(arb.detach_client(99).is_none(), "unknown channel");
    assert!(
        arb.client(3).is_none(),
        "observer channel removed after detach"
    );
    assert!(arb.attached_clients().next().is_none());
}

#[test]
fn observer_isolation_and_stalled_observer_zero_credit_never_blocks_leader() {
    assert_eq!(DEFAULT_ATTACH_CREDIT_BYTES, 262_144);
    assert_eq!(INITIAL_REPAINT_BURST_CAP_BYTES, 4 * 1024 * 1024);

    let mut arb = SessionArbitrator::new("term_2", 120, 40);
    arb.attach_client(
        "app-1",
        1,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach interactive leader");
    arb.attach_client("tui-1", 2, ClientRole::Observer, 0)
        .expect("attach stalled observer");
    arb.attach_client("orch-1", 3, ClientRole::Orchestrator, 0)
        .expect("attach orchestrator");

    let leader: &AttachedClient = arb.client(1).expect("leader client");
    assert_eq!(leader.role, ClientRole::Interactive);
    assert_eq!(leader.credit_bytes, DEFAULT_ATTACH_CREDIT_BYTES);
    let observer = arb.client(2).expect("observer client");
    assert_eq!(observer.role, ClientRole::Observer);
    assert_eq!(observer.credit_bytes, 0);

    // Observer and orchestrator DATA_IN are rejected and never update last_human_input_ms.
    match arb.handle_data_in(2, 1000) {
        Err(ProtocolError::RoleForbidden { role, action, code }) => {
            assert_eq!(role, "observer");
            assert_eq!(action, "DATA_IN");
            assert_eq!(code, ERR_CODE_OBSERVER_READONLY);
        }
        other => panic!("observer DATA_IN must be rejected, got {other:?}"),
    }
    assert_eq!(arb.last_human_input_ms, None);
    match arb.handle_data_in(3, 2000) {
        Err(ProtocolError::RoleForbidden { role, action, code }) => {
            assert_eq!(role, "orchestrator");
            assert_eq!(action, "DATA_IN");
            assert_eq!(code, ERR_CODE_ROLE_FORBIDDEN);
        }
        other => panic!("orchestrator DATA_IN must be rejected, got {other:?}"),
    }
    assert_eq!(
        arb.last_human_input_ms, None,
        "rejected non-interactive DATA_IN must never update last_human_input_ms"
    );

    // Interactive leader DATA_IN updates last_human_input_ms.
    arb.handle_data_in(1, 5000).expect("interactive DATA_IN");
    assert_eq!(arb.last_human_input_ms, Some(5000));

    // Repeated output fan-out: leader always gets Send bytes; zero-credit observer and
    // orchestrator are coalesced without blocking the leader at all.
    let chunk = vec![b'x'; 4096];
    for round in 1..=3u32 {
        let decisions = arb.enqueue_output(&chunk);
        assert_eq!(decisions.len(), 3, "one decision per attached client");
        let leader_decision = decisions
            .iter()
            .find(|(ch, _)| *ch == 1)
            .expect("leader decision");
        match &leader_decision.1 {
            OutputDelivery::Send {
                bytes,
                remaining_credit,
            } => {
                assert_eq!(bytes, &chunk, "leader must receive full output bytes");
                assert_eq!(
                    *remaining_credit,
                    DEFAULT_ATTACH_CREDIT_BYTES - 4096 * round,
                    "leader independent credit accounting (round {round})"
                );
            }
            other => panic!("leader must always receive Send, got {other:?}"),
        }
        let observer_decision = decisions
            .iter()
            .find(|(ch, _)| *ch == 2)
            .expect("observer decision");
        assert_eq!(
            observer_decision.1,
            OutputDelivery::CoalescedResyncPending,
            "zero-credit observer must be coalesced, never block leader"
        );
        let orch_decision = decisions
            .iter()
            .find(|(ch, _)| *ch == 3)
            .expect("orchestrator decision");
        assert_eq!(orch_decision.1, OutputDelivery::CoalescedResyncPending);
    }
    assert!(arb.client(2).expect("observer").resync_required);

    // Replenishing the observer credit signals a required resync snapshot and resumes Send.
    let replenished = arb.grant_credit(2, 1024).expect("grant observer credit");
    assert_eq!(
        replenished,
        CreditGrantOutcome {
            new_credit: 1024,
            needs_resync_snapshot: true,
        }
    );
    assert!(!arb.client(2).expect("observer").resync_required);
    let small = b"resume".to_vec();
    let decisions = arb.enqueue_output(&small);
    let observer_decision = decisions
        .iter()
        .find(|(ch, _)| *ch == 2)
        .expect("observer decision");
    assert_eq!(
        observer_decision.1,
        OutputDelivery::Send {
            bytes: small.clone(),
            remaining_credit: 1024 - small.len() as u32,
        },
        "observer must resume normal Send delivery after credit replenishment"
    );
    // Leader still receives output independently.
    let leader_decision = decisions
        .iter()
        .find(|(ch, _)| *ch == 1)
        .expect("leader decision");
    assert!(matches!(leader_decision.1, OutputDelivery::Send { .. }));

    // Granting beyond the burst cap saturates at INITIAL_REPAINT_BURST_CAP_BYTES and does
    // not request another resync snapshot (already cleared).
    let capped = arb
        .grant_credit(2, INITIAL_REPAINT_BURST_CAP_BYTES.saturating_add(10_000))
        .expect("grant beyond burst cap");
    assert_eq!(
        capped,
        CreditGrantOutcome {
            new_credit: INITIAL_REPAINT_BURST_CAP_BYTES,
            needs_resync_snapshot: false,
        }
    );

    // Attach-time credit is also capped at the burst cap.
    arb.attach_client(
        "tui-2",
        4,
        ClientRole::Observer,
        INITIAL_REPAINT_BURST_CAP_BYTES.saturating_add(500),
    )
    .expect("attach observer with huge credit");
    assert_eq!(
        arb.client(4).expect("tui-2").credit_bytes,
        INITIAL_REPAINT_BURST_CAP_BYTES
    );
}

#[test]
fn automatic_input_atomic_draft_wait_osc7501_idempotency_and_liveness() {
    let mut arb = SessionArbitrator::new("term_3", 120, 40);
    arb.attach_client(
        "app-1",
        1,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach interactive");
    arb.attach_client("tui-1", 2, ClientRole::Observer, 0)
        .expect("attach observer");
    arb.attach_client(
        "orch-1",
        3,
        ClientRole::Orchestrator,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach orchestrator");
    arb.handle_focus(1, true).expect("focus app-1");
    arb.handle_focus(3, false).expect("unfocus orch-1");

    let clean_payload = auto_payload("op_1", true, true);

    // Non-orchestrator callers are rejected with role-specific error codes.
    match arb.evaluate_automatic_input(ClientRole::Interactive, &clean_payload, 1000, false) {
        Err(ProtocolError::RoleForbidden { role, action, code }) => {
            assert_eq!(role, "interactive");
            assert_eq!(action, "AUTOMATIC_INPUT");
            assert_eq!(code, ERR_CODE_ROLE_FORBIDDEN);
        }
        other => panic!("interactive automatic input must be rejected, got {other:?}"),
    }
    match arb.evaluate_automatic_input(ClientRole::Observer, &clean_payload, 1000, false) {
        Err(ProtocolError::RoleForbidden { role, action, code }) => {
            assert_eq!(role, "observer");
            assert_eq!(action, "AUTOMATIC_INPUT");
            assert_eq!(code, ERR_CODE_OBSERVER_READONLY);
        }
        other => panic!("observer automatic input must be rejected, got {other:?}"),
    }
    assert_eq!(
        arb.last_human_input_ms, None,
        "rejected callers must not mutate human input timestamp"
    );

    // 1. Exited session wins over every other deferral condition.
    arb.facts.liveness = TermLiveness::Exited;
    arb.facts
        .osc_7501_records
        .insert("task/1".to_string(), osc_record("task/1", "working"));
    arb.facts.draft_non_empty = true;
    arb.last_human_input_ms = Some(1000);
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_exited", true, true),
            1100,
            true
        )
        .expect("exited evaluation"),
        InjectWakeStatus::Exited
    );
    // Reset to a live, clean session for the remaining priority checks.
    arb.facts.liveness = TermLiveness::Live;
    arb.facts.osc_7501_records.clear();
    arb.facts.draft_non_empty = false;
    arb.last_human_input_ms = None;

    // 2. Active OSC 7501 `working` / `blocked` record with require_idle=true -> BusyDeferred.
    arb.facts
        .osc_7501_records
        .insert("task/1".to_string(), osc_record("task/1", "working"));
    assert!(arb.facts.has_busy_osc7501());
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_busy_working", true, true),
            10_000,
            false
        )
        .expect("working busy evaluation"),
        InjectWakeStatus::BusyDeferred
    );
    arb.facts
        .osc_7501_records
        .insert("task/1".to_string(), osc_record("task/1", "blocked"));
    assert!(arb.facts.has_busy_osc7501());
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_busy_blocked", true, true),
            10_000,
            false
        )
        .expect("blocked busy evaluation"),
        InjectWakeStatus::BusyDeferred
    );

    // Busy beats draft / quiet-window / screen draft conditions (strict priority).
    arb.facts
        .osc_7501_records
        .insert("task/1".to_string(), osc_record("task/1", "working"));
    arb.facts.draft_non_empty = true;
    arb.last_human_input_ms = Some(9_000);
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_busy_priority", true, true),
            10_000,
            true
        )
        .expect("busy priority evaluation"),
        InjectWakeStatus::BusyDeferred,
        "OSC 7501 busy must take precedence over draft/quiet/screen deferral"
    );
    arb.facts.draft_non_empty = false;
    arb.last_human_input_ms = None;

    // Clearing to `done` unblocks (same op_id can now deliver).
    arb.facts
        .osc_7501_records
        .insert("task/1".to_string(), osc_record("task/1", "done"));
    assert!(!arb.facts.has_busy_osc7501());
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_busy_working", true, true),
            10_000,
            false
        )
        .expect("done unblock evaluation"),
        InjectWakeStatus::Delivered
    );

    // Clearing to `idle` also unblocks.
    arb.facts
        .osc_7501_records
        .insert("task/1".to_string(), osc_record("task/1", "working"));
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_busy_idle", true, true),
            20_000,
            false
        )
        .expect("idle busy evaluation"),
        InjectWakeStatus::BusyDeferred
    );
    arb.facts
        .osc_7501_records
        .insert("task/1".to_string(), osc_record("task/1", "idle"));
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_busy_idle", true, true),
            20_000,
            false
        )
        .expect("idle unblock evaluation"),
        InjectWakeStatus::Delivered
    );

    // require_idle=false bypasses the OSC 7501 busy gate.
    arb.facts
        .osc_7501_records
        .insert("task/1".to_string(), osc_record("task/1", "working"));
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_bypass_idle", false, true),
            25_000,
            false
        )
        .expect("require_idle=false evaluation"),
        InjectWakeStatus::Delivered
    );
    arb.facts.osc_7501_records.clear();

    // 3. Active DATA_IN quiet window -> DraftWaitDeferred until window elapses.
    arb.handle_data_in(1, 5000).expect("human DATA_IN");
    assert_eq!(arb.last_human_input_ms, Some(5000));
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_quiet", true, true),
            5_001,
            false
        )
        .expect("quiet window early"),
        InjectWakeStatus::DraftWaitDeferred
    );
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_quiet", true, true),
            7_499,
            false
        )
        .expect("quiet window boundary minus 1"),
        InjectWakeStatus::DraftWaitDeferred
    );
    // Non-interactive DATA_IN attempts during the quiet window are rejected without
    // extending or clearing the timestamp.
    assert!(arb.handle_data_in(2, 6_000).is_err());
    assert!(arb.handle_data_in(3, 6_500).is_err());
    assert_eq!(arb.last_human_input_ms, Some(5000));
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_quiet", true, true),
            7_500,
            false
        )
        .expect("quiet window elapsed at exact boundary"),
        InjectWakeStatus::Delivered,
        "quiet window is strictly `< quiet_window_ms`"
    );

    // 4. OSC 7577 `draft_non_empty == true` -> DraftWaitDeferred.
    arb.facts.draft_non_empty = true;
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_draft_7577", true, true),
            100_000,
            false
        )
        .expect("draft_non_empty evaluation"),
        InjectWakeStatus::DraftWaitDeferred
    );
    arb.facts.draft_non_empty = false;

    // 5. Screen heuristic `screen_has_unsent_draft == true` -> DraftWaitDeferred.
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_screen_draft", true, true),
            100_000,
            true
        )
        .expect("screen draft evaluation"),
        InjectWakeStatus::DraftWaitDeferred
    );

    // 6. Clean idle session -> Delivered, without mutating last_human_input_ms or focus;
    //    repeating the same op_id is idempotent (DuplicateOp).
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_screen_draft", true, true),
            100_000,
            false
        )
        .expect("clean delivery after screen clears"),
        InjectWakeStatus::Delivered
    );
    assert_eq!(
        arb.last_human_input_ms,
        Some(5000),
        "Delivered automatic input must not alter last_human_input_ms"
    );
    assert!(
        arb.client(1).expect("app-1").focused,
        "app-1 focus unchanged"
    );
    assert!(
        !arb.client(3).expect("orch-1").focused,
        "orchestrator focus unchanged"
    );
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_screen_draft", true, true),
            100_001,
            false
        )
        .expect("duplicate op evaluation"),
        InjectWakeStatus::DuplicateOp
    );
    // A fresh op_id still delivers on a clean idle session.
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_clean_fresh", true, true),
            100_002,
            false
        )
        .expect("fresh op delivery"),
        InjectWakeStatus::Delivered
    );
}

#[test]
fn duplicate_channel_and_shared_client_id_leadership_hardening() {
    // Duplicate channel_id fails closed without evicting the existing Size Leader.
    let mut arb = SessionArbitrator::new("term_dup", 120, 40);
    arb.attach_client(
        "app-1",
        1,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach original leader");
    assert_eq!(arb.leader_channel_id(), Some(1));
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-1"));
    match arb.attach_client(
        "intruder",
        1,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    ) {
        Err(ProtocolError::InvalidChannel { channel_id, .. }) => {
            assert_eq!(
                channel_id, 1,
                "duplicate attach must name the colliding channel"
            );
        }
        other => panic!("duplicate channel_id must fail closed with InvalidChannel, got {other:?}"),
    }
    assert_eq!(
        arb.leader_channel_id(),
        Some(1),
        "failed duplicate attach must not evict existing Size Leader"
    );
    assert_eq!(arb.leader_client_id.as_deref(), Some("app-1"));
    assert_eq!(
        arb.client(1).expect("leader client").client_id,
        "app-1",
        "existing client record must remain intact"
    );
    assert_eq!(
        arb.attached_clients().count(),
        1,
        "failed duplicate attach must not add or evict clients"
    );

    // Two channels sharing the same client_id string: only `leader_channel_id` passes
    // handle_resize, and detaching the non-leader same-client-id channel keeps leadership.
    let mut arb = SessionArbitrator::new("term_shared_client_id", 120, 40);
    arb.attach_client(
        "shared-id",
        1,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach channel 1");
    assert_eq!(arb.leader_channel_id(), Some(1));
    let second = arb
        .attach_client(
            "shared-id",
            2,
            ClientRole::Interactive,
            DEFAULT_ATTACH_CREDIT_BYTES,
        )
        .expect("attach channel 2 with shared client_id");
    assert_eq!(second, status(Some("shared-id"), 120, 40));
    assert_eq!(arb.leader_channel_id(), Some(1));

    match arb.handle_resize(2, resize(90, 30)).expect("resize ch2") {
        ResizeDecision::IgnoredNonLeader { reminder } => {
            assert_eq!(reminder, status(Some("shared-id"), 120, 40));
        }
        other => {
            panic!("non-leader channel sharing client_id must be ignored for resize, got {other:?}")
        }
    }
    assert_eq!((arb.cols, arb.rows), (120, 40));
    assert_eq!(
        arb.handle_resize(1, resize(140, 45))
            .expect("leader resize"),
        ResizeDecision::Applied {
            cols: 140,
            rows: 45
        }
    );

    // Detaching channel 2 (same client_id, not the true leader channel) must NOT revoke
    // or re-elect leadership away from channel 1.
    assert!(
        arb.detach_client(2).is_none(),
        "detaching a non-leader channel emits no leader-change payload"
    );
    assert!(arb.client(2).is_none());
    assert_eq!(
        arb.leader_channel_id(),
        Some(1),
        "detaching a same-client-id non-leader must keep leader_channel_id"
    );
    assert_eq!(arb.leader_client_id.as_deref(), Some("shared-id"));
    assert_eq!(
        arb.handle_resize(1, resize(150, 50))
            .expect("leader still controls size"),
        ResizeDecision::Applied {
            cols: 150,
            rows: 50
        }
    );
}

#[test]
fn credit_zero_resync_backward_clock_and_op_id_fifo_bounds() {
    // CREDIT(0) on a resync_required client with remaining credit: no snapshot signal and
    // resync_required stays true; positive replenishment signals once.
    let mut arb = SessionArbitrator::new("term_credit", 120, 40);
    arb.attach_client(
        "leader",
        1,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach leader");
    arb.attach_client("obs", 2, ClientRole::Observer, 100)
        .expect("attach observer with partial credit");
    let decisions = arb.enqueue_output(&[b'x'; 200]);
    let obs_decision = decisions
        .iter()
        .find(|(ch, _)| *ch == 2)
        .expect("observer decision");
    assert_eq!(obs_decision.1, OutputDelivery::CoalescedResyncPending);
    assert_eq!(arb.client(2).expect("obs").credit_bytes, 100);
    assert!(arb.client(2).expect("obs").resync_required);

    let zero = arb.grant_credit(2, 0).expect("zero credit");
    assert_eq!(
        zero,
        CreditGrantOutcome {
            new_credit: 100,
            needs_resync_snapshot: false,
        },
        "CREDIT(0) must not signal a resync snapshot"
    );
    assert!(
        arb.client(2).expect("obs").resync_required,
        "CREDIT(0) must keep resync_required=true"
    );
    assert_eq!(
        arb.grant_credit(2, 0).expect("second zero credit"),
        CreditGrantOutcome {
            new_credit: 100,
            needs_resync_snapshot: false,
        }
    );
    assert!(arb.client(2).expect("obs").resync_required);

    let positive = arb.grant_credit(2, 50).expect("positive credit");
    assert_eq!(
        positive,
        CreditGrantOutcome {
            new_credit: 150,
            needs_resync_snapshot: true,
        },
        "positive grant on resync_required client must request snapshot once"
    );
    assert!(!arb.client(2).expect("obs").resync_required);
    assert_eq!(
        arb.grant_credit(2, 50).expect("subsequent positive credit"),
        CreditGrantOutcome {
            new_credit: 200,
            needs_resync_snapshot: false,
        },
        "resync snapshot must not repeat after flag cleared"
    );
    let decisions = arb.enqueue_output(b"hi");
    let obs_decision = decisions
        .iter()
        .find(|(ch, _)| *ch == 2)
        .expect("observer decision after resync");
    assert_eq!(
        obs_decision.1,
        OutputDelivery::Send {
            bytes: b"hi".to_vec(),
            remaining_credit: 198,
        }
    );

    // Backward wall clock fails closed (DraftWaitDeferred) and DATA_IN keeps
    // last_human_input_ms monotonic via max(prev, now).
    let mut arb = SessionArbitrator::new("term_clock", 120, 40);
    arb.attach_client(
        "app",
        1,
        ClientRole::Interactive,
        DEFAULT_ATTACH_CREDIT_BYTES,
    )
    .expect("attach interactive");
    arb.attach_client("orch", 2, ClientRole::Orchestrator, 0)
        .expect("attach orchestrator");
    arb.handle_data_in(1, 5000).expect("data_in 5000");
    assert_eq!(arb.last_human_input_ms, Some(5000));
    arb.handle_data_in(1, 1000)
        .expect("backward timestamp DATA_IN accepted");
    assert_eq!(
        arb.last_human_input_ms,
        Some(5000),
        "last_human_input_ms must stay monotonic max under backward clock"
    );
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_back_clock_1", true, true),
            1000,
            false
        )
        .expect("backward clock evaluation"),
        InjectWakeStatus::DraftWaitDeferred,
        "wall clock stepping backward must fail closed as draft_wait deferral"
    );
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_back_clock_2", true, true),
            5000 + DEFAULT_QUIET_WINDOW_MS,
            false
        )
        .expect("quiet window elapsed"),
        InjectWakeStatus::Delivered
    );

    // op_id length bound: > MAX_OP_ID_LEN returns InvalidPayload; length == max accepted.
    let mut arb = SessionArbitrator::new("term_ops", 120, 40);
    arb.attach_client("orch", 1, ClientRole::Orchestrator, 0)
        .expect("attach orchestrator");
    let too_long = "x".repeat(MAX_OP_ID_LEN + 1);
    match arb.evaluate_automatic_input(
        ClientRole::Orchestrator,
        &auto_payload(&too_long, false, false),
        1000,
        false,
    ) {
        Err(ProtocolError::InvalidPayload(msg)) => {
            assert!(
                msg.contains("op_id exceeds maximum length"),
                "unexpected InvalidPayload message: {msg}"
            );
        }
        other => panic!("overlong op_id must fail closed with InvalidPayload, got {other:?}"),
    }
    let max_len_id = "y".repeat(MAX_OP_ID_LEN);
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload(&max_len_id, false, false),
            1000,
            false
        )
        .expect("max-length op_id"),
        InjectWakeStatus::Delivered
    );
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload(&max_len_id, false, false),
            1001,
            false
        )
        .expect("max-length op_id replay"),
        InjectWakeStatus::DuplicateOp
    );

    // Bounded FIFO retention: insert MAX_DELIVERED_OP_IDS + 5 distinct op_ids and verify
    // the oldest 5 were evicted while the retained tail still deduplicates.
    let mut arb = SessionArbitrator::new("term_fifo", 120, 40);
    arb.attach_client("orch", 1, ClientRole::Orchestrator, 0)
        .expect("attach orchestrator");
    let total = MAX_DELIVERED_OP_IDS + 5;
    for i in 0..total {
        let op = format!("op_{i:05}");
        assert_eq!(
            arb.evaluate_automatic_input(
                ClientRole::Orchestrator,
                &auto_payload(&op, false, false),
                10_000 + i as u64,
                false
            )
            .expect("FIFO op insert"),
            InjectWakeStatus::Delivered,
            "distinct op_id {op} must deliver"
        );
    }
    // Oldest 5 entries (indices 0..5) were evicted; op_00005 is the oldest retained entry.
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_00005", false, false),
            20_000,
            false
        )
        .expect("retained oldest op"),
        InjectWakeStatus::DuplicateOp,
        "oldest retained op_id must still deduplicate"
    );
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_00004", false, false),
            20_001,
            false
        )
        .expect("evicted op 4"),
        InjectWakeStatus::Delivered,
        "evicted FIFO op_id must be forgettable (bounded memory)"
    );
    assert_eq!(
        arb.evaluate_automatic_input(
            ClientRole::Orchestrator,
            &auto_payload("op_00000", false, false),
            20_002,
            false
        )
        .expect("evicted op 0"),
        InjectWakeStatus::Delivered
    );
}
