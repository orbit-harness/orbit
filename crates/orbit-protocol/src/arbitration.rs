//! Deterministic multi-client arbitration, credit flow control, and atomic `draft_wait`
//! evaluation for `termd` sessions (RFC 0004 §4.1–§4.2, RFC 0008 §5.2).
//!
//! Pure synchronous state machine with zero PTY or async dependencies so contract tests
//! and `orbit-termd` execute the exact same authoritative rules.

use std::collections::{BTreeMap, VecDeque};

use crate::error::{ERR_CODE_OBSERVER_READONLY, ERR_CODE_ROLE_FORBIDDEN, ProtocolError};
use crate::frame::{
    AutomaticInputPayload, ExternalSeatStatus, INITIAL_REPAINT_BURST_CAP_BYTES, OpOutcome,
    ResizePayload, SessionFacts, SizeControlAction, SizeControlPayload, TermLiveness,
};
use crate::handshake::ClientRole;
use crate::rpc::InjectWakeStatus;

/// Bounded FIFO cap for recorded `op_id` outcomes so long-running `termd` sessions never leak memory.
pub const MAX_DELIVERED_OP_IDS: usize = 4_096;
/// Maximum accepted byte length for an `AUTOMATIC_INPUT` `op_id`.
pub const MAX_OP_ID_LEN: usize = 256;

/// Composite multi-connection client slot key so two connections can both allocate `channel_id = 1`
/// for the same `term_id` without colliding (RFC 0008 §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientSlotKey {
    pub conn_id: u64,
    pub channel_id: u32,
}

impl ClientSlotKey {
    pub const fn new(conn_id: u64, channel_id: u32) -> Self {
        Self {
            conn_id,
            channel_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedClient {
    pub conn_id: u64,
    pub client_id: String,
    pub channel_id: u32,
    pub role: ClientRole,
    pub size_leader_eligible: bool,
    pub focused: bool,
    pub credit_bytes: u32,
    pub resync_required: bool,
}

impl AttachedClient {
    pub const fn slot(&self) -> ClientSlotKey {
        ClientSlotKey {
            conn_id: self.conn_id,
            channel_id: self.channel_id,
        }
    }

    pub const fn can_lead_size(&self) -> bool {
        matches!(self.role, ClientRole::Interactive) && self.size_leader_eligible
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResizeDecision {
    Applied { cols: u16, rows: u16 },
    IgnoredNonLeader { reminder: SizeControlPayload },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputDelivery {
    Send {
        bytes: Vec<u8>,
        remaining_credit: u32,
    },
    /// Client had insufficient credit; `termd` coalesces updates in its VT buffer without
    /// delaying any other attached client and sends an ordered `RESYNC` + fresh snapshot once
    /// sufficient credit arrives.
    CoalescedResyncPending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditGrantOutcome {
    pub new_credit: u32,
    pub needs_resync_snapshot: bool,
}

/// Authoritative runtime context evaluated atomically by [`SessionArbitrator::reserve_automatic_input`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoInputContext {
    pub screen_has_unsent_draft: bool,
    pub screen_has_modal_prompt: bool,
    pub seat_agent_exited: bool,
    pub seat_status: Option<ExternalSeatStatus>,
    pub injection_in_progress: bool,
    pub expected_generation: Option<u64>,
}

/// Result of the pre-write atomic guard in [`SessionArbitrator::reserve_automatic_input`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReserveAutoInputDecision {
    /// Guard passed and `op_id` is reserved for writing; caller must call
    /// [`SessionArbitrator::finalize_automatic_input`] with the final [`OpOutcome`].
    Reserved,
    /// Guard rejected or deferred without writing to PTY.
    Rejected {
        status: InjectWakeStatus,
        recorded_status: Option<OpOutcome>,
    },
}

/// Authoritative per-session multi-client arbitration state for one `term_id`.
#[derive(Debug, Clone)]
pub struct SessionArbitrator {
    pub term_id: String,
    pub generation: u64,
    pub cols: u16,
    pub rows: u16,
    pub leader_client_id: Option<String>,
    leader_slot: Option<ClientSlotKey>,
    pub last_human_input_ms: Option<u64>,
    pub facts: SessionFacts,
    clients: BTreeMap<ClientSlotKey, AttachedClient>,
    op_results: BTreeMap<(u64, String), OpOutcome>,
    op_order: VecDeque<(u64, String)>,
}

impl SessionArbitrator {
    pub fn new(term_id: impl Into<String>, cols: u16, rows: u16) -> Self {
        Self::with_generation(term_id, 1, cols, rows)
    }

    pub fn with_generation(
        term_id: impl Into<String>,
        generation: u64,
        cols: u16,
        rows: u16,
    ) -> Self {
        let tid = term_id.into();
        Self {
            facts: SessionFacts {
                term_id: tid.clone(),
                liveness: TermLiveness::Live,
                ..SessionFacts::default()
            },
            term_id: tid,
            generation,
            cols,
            rows,
            leader_client_id: None,
            leader_slot: None,
            last_human_input_ms: None,
            clients: BTreeMap::new(),
            op_results: BTreeMap::new(),
            op_order: VecDeque::new(),
        }
    }

    pub fn leader_slot(&self) -> Option<ClientSlotKey> {
        self.leader_slot
    }

    pub fn leader_channel_id(&self) -> Option<u32> {
        self.leader_slot.map(|s| s.channel_id)
    }

    pub fn attached_clients(&self) -> impl Iterator<Item = &AttachedClient> {
        self.clients.values()
    }

    pub fn client_slot(&self, slot: ClientSlotKey) -> Option<&AttachedClient> {
        self.clients.get(&slot)
    }

    pub fn client(&self, channel_id: u32) -> Option<&AttachedClient> {
        self.client_slot(ClientSlotKey::new(0, channel_id))
    }

    pub fn size_control_status(&self) -> SizeControlPayload {
        SizeControlPayload {
            action: SizeControlAction::Status,
            leader_client_id: self.leader_client_id.clone(),
            cols: self.cols,
            rows: self.rows,
        }
    }

    /// Look up a finalized `op_id` outcome for the current generation.
    pub fn op_result(&self, op_id: &str) -> Option<OpOutcome> {
        self.op_results
            .get(&(self.generation, op_id.to_string()))
            .copied()
    }

    /// Attach a client keyed by `(conn_id, channel_id)`; the first `Interactive` client with
    /// `size_leader_eligible == true` automatically becomes Size Leader.
    pub fn attach_slot(
        &mut self,
        slot: ClientSlotKey,
        client_id: impl Into<String>,
        role: ClientRole,
        initial_credit_bytes: u32,
        size_leader_eligible: bool,
    ) -> Result<SizeControlPayload, ProtocolError> {
        if slot.channel_id == 0 || self.clients.contains_key(&slot) {
            return Err(ProtocolError::InvalidChannel {
                kind: 0x02,
                channel_id: slot.channel_id,
            });
        }
        let cid = client_id.into();
        let credit = initial_credit_bytes.min(INITIAL_REPAINT_BURST_CAP_BYTES);
        let client = AttachedClient {
            conn_id: slot.conn_id,
            client_id: cid.clone(),
            channel_id: slot.channel_id,
            role,
            size_leader_eligible,
            focused: false,
            credit_bytes: credit,
            resync_required: false,
        };
        let can_lead = client.can_lead_size();
        self.clients.insert(slot, client);
        if can_lead && self.leader_slot.is_none() {
            self.leader_slot = Some(slot);
            self.leader_client_id = Some(cid.clone());
            return Ok(SizeControlPayload {
                action: SizeControlAction::Grant,
                leader_client_id: Some(cid),
                cols: self.cols,
                rows: self.rows,
            });
        }
        Ok(self.size_control_status())
    }

    /// Single-connection compatibility wrapper (`conn_id = 0`, `size_leader_eligible = true`).
    pub fn attach_client(
        &mut self,
        client_id: impl Into<String>,
        channel_id: u32,
        role: ClientRole,
        initial_credit_bytes: u32,
    ) -> Result<SizeControlPayload, ProtocolError> {
        self.attach_slot(
            ClientSlotKey::new(0, channel_id),
            client_id,
            role,
            initial_credit_bytes,
            true,
        )
    }

    /// Detach a client slot; if it was Size Leader, re-elect another `size_leader_eligible`
    /// interactive client (preferring a focused client) or revoke leadership.
    pub fn detach_slot(&mut self, slot: ClientSlotKey) -> Option<SizeControlPayload> {
        let _removed = self.clients.remove(&slot)?;
        if self.leader_slot == Some(slot) {
            let next_leader = self
                .clients
                .values()
                .filter(|c| c.can_lead_size())
                .max_by_key(|c| (c.focused, std::cmp::Reverse(c.slot())))
                .map(|c| (c.slot(), c.client_id.clone()));
            self.leader_slot = next_leader.as_ref().map(|(s, _)| *s);
            self.leader_client_id = next_leader.as_ref().map(|(_, cid)| cid.clone());
            return Some(SizeControlPayload {
                action: if self.leader_slot.is_some() {
                    SizeControlAction::Grant
                } else {
                    SizeControlAction::Revoke
                },
                leader_client_id: self.leader_client_id.clone(),
                cols: self.cols,
                rows: self.rows,
            });
        }
        None
    }

    pub fn detach_client(&mut self, channel_id: u32) -> Option<SizeControlPayload> {
        self.detach_slot(ClientSlotKey::new(0, channel_id))
    }

    /// Handle explicit `session.claim_size_leader`: only `Interactive` clients with
    /// `size_leader_eligible == true` may hold leadership.
    pub fn claim_size_leader_slot(
        &mut self,
        slot: ClientSlotKey,
    ) -> Result<SizeControlPayload, ProtocolError> {
        let client = self.clients.get(&slot).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!(
                "unknown channel ({}, {})",
                slot.conn_id, slot.channel_id
            ))
        })?;
        if client.role != ClientRole::Interactive {
            let code = if client.role == ClientRole::Observer {
                ERR_CODE_OBSERVER_READONLY
            } else {
                ERR_CODE_ROLE_FORBIDDEN
            };
            return Err(ProtocolError::RoleForbidden {
                role: client.role.as_str().to_string(),
                action: "session.claim_size_leader".to_string(),
                code,
            });
        }
        if !client.size_leader_eligible {
            return Err(ProtocolError::RoleForbidden {
                role: client.role.as_str().to_string(),
                action: "session.claim_size_leader (size_leader_eligible=false)".to_string(),
                code: ERR_CODE_ROLE_FORBIDDEN,
            });
        }
        let cid = client.client_id.clone();
        self.leader_slot = Some(slot);
        self.leader_client_id = Some(cid.clone());
        Ok(SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some(cid),
            cols: self.cols,
            rows: self.rows,
        })
    }

    pub fn claim_size_leader(
        &mut self,
        channel_id: u32,
    ) -> Result<SizeControlPayload, ProtocolError> {
        self.claim_size_leader_slot(ClientSlotKey::new(0, channel_id))
    }

    pub fn handle_focus_slot(
        &mut self,
        slot: ClientSlotKey,
        focused: bool,
    ) -> Result<(), ProtocolError> {
        let client = self.clients.get_mut(&slot).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!(
                "unknown channel ({}, {})",
                slot.conn_id, slot.channel_id
            ))
        })?;
        client.focused = focused;
        Ok(())
    }

    pub fn handle_focus(&mut self, channel_id: u32, focused: bool) -> Result<(), ProtocolError> {
        self.handle_focus_slot(ClientSlotKey::new(0, channel_id), focused)
    }

    /// Handle `RESIZE` frame (`0x06`): honored ONLY for the current Size Leader.
    pub fn handle_resize_slot(
        &mut self,
        slot: ClientSlotKey,
        resize: ResizePayload,
    ) -> Result<ResizeDecision, ProtocolError> {
        let client = self.clients.get(&slot).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!(
                "unknown channel ({}, {})",
                slot.conn_id, slot.channel_id
            ))
        })?;
        if client.can_lead_size() && self.leader_slot == Some(slot) {
            if resize.cols > 0 && resize.rows > 0 {
                self.cols = resize.cols;
                self.rows = resize.rows;
            }
            Ok(ResizeDecision::Applied {
                cols: self.cols,
                rows: self.rows,
            })
        } else {
            Ok(ResizeDecision::IgnoredNonLeader {
                reminder: self.size_control_status(),
            })
        }
    }

    pub fn handle_resize(
        &mut self,
        channel_id: u32,
        resize: ResizePayload,
    ) -> Result<ResizeDecision, ProtocolError> {
        self.handle_resize_slot(ClientSlotKey::new(0, channel_id), resize)
    }

    /// Handle interactive human `DATA_IN` (`0x03`):
    /// - Allowed for any `Interactive` client (even when `size_leader_eligible == false`).
    /// - Rejected for `Observer` and `Orchestrator`.
    /// - Updates `last_human_input_ms` for atomic `draft_wait` protection.
    pub fn handle_data_in_slot(
        &mut self,
        slot: ClientSlotKey,
        now_ms: u64,
    ) -> Result<(), ProtocolError> {
        let client = self.clients.get(&slot).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!(
                "unknown channel ({}, {})",
                slot.conn_id, slot.channel_id
            ))
        })?;
        if client.role != ClientRole::Interactive {
            let code = if client.role == ClientRole::Observer {
                ERR_CODE_OBSERVER_READONLY
            } else {
                ERR_CODE_ROLE_FORBIDDEN
            };
            return Err(ProtocolError::RoleForbidden {
                role: client.role.as_str().to_string(),
                action: "DATA_IN".to_string(),
                code,
            });
        }
        self.last_human_input_ms = Some(
            self.last_human_input_ms
                .map_or(now_ms, |prev| prev.max(now_ms)),
        );
        Ok(())
    }

    pub fn handle_data_in(&mut self, channel_id: u32, now_ms: u64) -> Result<(), ProtocolError> {
        self.handle_data_in_slot(ClientSlotKey::new(0, channel_id), now_ms)
    }

    /// Replenish a client slot's `CREDIT` budget WITHOUT clearing `resync_required` yet.
    ///
    /// Call [`Self::try_begin_resync_slot`] with the actual `snapshot_bytes` before emitting
    /// `RESYNC (0x0B)` + `DATA_OUT` so a small `CREDIT` never clears the client's screen and
    /// immediately drops the resync snapshot.
    pub fn grant_credit_slot(
        &mut self,
        slot: ClientSlotKey,
        delta_bytes: u32,
    ) -> Result<CreditGrantOutcome, ProtocolError> {
        let client = self.clients.get_mut(&slot).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!(
                "unknown channel ({}, {})",
                slot.conn_id, slot.channel_id
            ))
        })?;
        client.credit_bytes = client
            .credit_bytes
            .saturating_add(delta_bytes)
            .min(INITIAL_REPAINT_BURST_CAP_BYTES);
        let needs_resync_snapshot =
            delta_bytes > 0 && client.resync_required && client.credit_bytes > 0;
        Ok(CreditGrantOutcome {
            new_credit: client.credit_bytes,
            needs_resync_snapshot,
        })
    }

    /// Atomically check whether `slot` has enough credit to accept a resync snapshot of
    /// `snapshot_bytes`, consuming the credit and clearing `resync_required` ONLY when sufficient.
    ///
    /// Returns `Ok(true)` when `termd` may emit `RESYNC (0x0B)` immediately followed by the
    /// snapshot `DATA_OUT` bytes; returns `Ok(false)` (leaving `resync_required == true`) when
    /// the client must replenish more `CREDIT` first.
    pub fn try_begin_resync_slot(
        &mut self,
        slot: ClientSlotKey,
        snapshot_bytes: usize,
    ) -> Result<bool, ProtocolError> {
        let client = self.clients.get_mut(&slot).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!(
                "unknown channel ({}, {})",
                slot.conn_id, slot.channel_id
            ))
        })?;
        if !client.resync_required {
            return Ok(false);
        }
        let needed = u32::try_from(snapshot_bytes).unwrap_or(u32::MAX);
        if needed > INITIAL_REPAINT_BURST_CAP_BYTES {
            return Err(ProtocolError::FrameTooLarge {
                len: snapshot_bytes,
                max: INITIAL_REPAINT_BURST_CAP_BYTES as usize,
            });
        }
        if client.credit_bytes < needed {
            return Ok(false);
        }
        client.credit_bytes -= needed;
        client.resync_required = false;
        Ok(true)
    }

    /// Consume `bytes` from a single client slot's credit (e.g., initial attach snapshot);
    /// if credit is insufficient, leaves credit untouched, marks `resync_required = true`,
    /// and returns `Ok(false)` without emitting partial ANSI data.
    pub fn consume_slot_credit_or_mark_resync(
        &mut self,
        slot: ClientSlotKey,
        bytes: usize,
    ) -> Result<bool, ProtocolError> {
        let client = self.clients.get_mut(&slot).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!(
                "unknown channel ({}, {})",
                slot.conn_id, slot.channel_id
            ))
        })?;
        let needed = u32::try_from(bytes).unwrap_or(u32::MAX);
        if client.credit_bytes < needed {
            client.resync_required = true;
            return Ok(false);
        }
        client.credit_bytes -= needed;
        Ok(true)
    }

    /// Force a client slot into `resync_required = true` (e.g. when its bounded outbound
    /// transport queue cannot accept a live `DATA_OUT` frame without blocking).
    pub fn mark_slot_resync_required(&mut self, slot: ClientSlotKey) {
        if let Some(client) = self.clients.get_mut(&slot) {
            client.resync_required = true;
        }
    }

    /// Refund credit for an unsent live `DATA_OUT` chunk whose outbox was full and mark the slot
    /// `resync_required = true` so capacity-driven retry can deliver an ordered `RESYNC` snapshot.
    pub fn refund_and_mark_resync_required(&mut self, slot: ClientSlotKey, unsent_bytes: usize) {
        if let Some(client) = self.clients.get_mut(&slot) {
            let refund = u32::try_from(unsent_bytes).unwrap_or(u32::MAX);
            client.credit_bytes = client.credit_bytes.saturating_add(refund);
            client.resync_required = true;
        }
    }

    /// Returns true if the slot currently needs a `RESYNC` snapshot and has positive credit.
    pub fn needs_resync_slot(&self, slot: ClientSlotKey) -> bool {
        self.clients
            .get(&slot)
            .is_some_and(|c| c.resync_required && c.credit_bytes > 0)
    }

    /// Returns the bounded credit deficit (`needed_bytes - client.credit_bytes`) if a snapshot
    /// within [`INITIAL_REPAINT_BURST_CAP_BYTES`] cannot currently be sent due to insufficient
    /// client credit.
    pub fn slot_credit_deficit(&self, slot: ClientSlotKey, needed_bytes: usize) -> Option<u32> {
        let client = self.clients.get(&slot)?;
        let needed = u32::try_from(needed_bytes).ok()?;
        if needed == 0 || needed > INITIAL_REPAINT_BURST_CAP_BYTES || client.credit_bytes >= needed
        {
            return None;
        }
        Some(needed - client.credit_bytes)
    }

    /// Single-connection compatibility wrapper that immediately clears `resync_required` when
    /// positive credit arrives (for legacy callers that do not use [`Self::try_begin_resync_slot`]).
    pub fn grant_credit(
        &mut self,
        channel_id: u32,
        delta_bytes: u32,
    ) -> Result<CreditGrantOutcome, ProtocolError> {
        let slot = ClientSlotKey::new(0, channel_id);
        let outcome = self.grant_credit_slot(slot, delta_bytes)?;
        if outcome.needs_resync_snapshot
            && let Some(client) = self.clients.get_mut(&slot)
        {
            client.resync_required = false;
        }
        Ok(outcome)
    }

    /// Fan-out PTY `DATA_OUT` bytes across all attached client slots independently.
    pub fn enqueue_output_slots(&mut self, bytes: &[u8]) -> Vec<(ClientSlotKey, OutputDelivery)> {
        let chunk_len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        let mut decisions = Vec::with_capacity(self.clients.len());
        for (&slot, client) in &mut self.clients {
            if client.resync_required || client.credit_bytes < chunk_len {
                client.resync_required = true;
                decisions.push((slot, OutputDelivery::CoalescedResyncPending));
            } else {
                client.credit_bytes -= chunk_len;
                decisions.push((
                    slot,
                    OutputDelivery::Send {
                        bytes: bytes.to_vec(),
                        remaining_credit: client.credit_bytes,
                    },
                ));
            }
        }
        decisions
    }

    pub fn enqueue_output(&mut self, bytes: &[u8]) -> Vec<(u32, OutputDelivery)> {
        self.enqueue_output_slots(bytes)
            .into_iter()
            .map(|(slot, delivery)| (slot.channel_id, delivery))
            .collect()
    }

    /// Phase 1 of the two-phase `Reserve`/`Finalize` auto-input transaction (RFC 0008 §5.2 & §8.1):
    ///
    /// Strict check order:
    /// 1. Role must be `Orchestrator`.
    /// 2. Liveness & generation: `Exited` -> `SeatAgentExited` -> `GenerationMismatch`.
    /// 3. `op_id` length & idempotency: recorded `(generation, op_id)` -> `DuplicateOp` + outcome.
    /// 4. Busy (prioritized over draft): `require_idle` + (`seat_status ∈ {Working, Blocked}` OR
    ///    OSC 7501 busy OR `injection_in_progress`) -> `BusyDeferred`.
    /// 5. Draft & modal: `require_empty_draft` + (OSC 7577 `draft_non_empty` OR quiet window OR
    ///    `screen_has_unsent_draft` OR `screen_has_modal_prompt`) -> `DraftWaitDeferred`.
    /// 6. Otherwise -> `Reserved` (does NOT record `op_id` as `Written` until
    ///    [`Self::finalize_automatic_input`] is called!).
    pub fn reserve_automatic_input(
        &self,
        role: ClientRole,
        input: &AutomaticInputPayload,
        now_ms: u64,
        ctx: &AutoInputContext,
    ) -> Result<ReserveAutoInputDecision, ProtocolError> {
        if role != ClientRole::Orchestrator {
            let code = if role == ClientRole::Observer {
                ERR_CODE_OBSERVER_READONLY
            } else {
                ERR_CODE_ROLE_FORBIDDEN
            };
            return Err(ProtocolError::RoleForbidden {
                role: role.as_str().to_string(),
                action: "AUTOMATIC_INPUT".to_string(),
                code,
            });
        }

        if self.facts.liveness == TermLiveness::Exited {
            return Ok(ReserveAutoInputDecision::Rejected {
                status: InjectWakeStatus::Exited,
                recorded_status: None,
            });
        }
        if ctx.seat_agent_exited {
            return Ok(ReserveAutoInputDecision::Rejected {
                status: InjectWakeStatus::SeatAgentExited,
                recorded_status: None,
            });
        }
        if let Some(expected_gen) = ctx.expected_generation
            && expected_gen != self.generation
        {
            return Ok(ReserveAutoInputDecision::Rejected {
                status: InjectWakeStatus::GenerationMismatch,
                recorded_status: None,
            });
        }

        if input.op_id.len() > MAX_OP_ID_LEN {
            return Err(ProtocolError::InvalidPayload(format!(
                "op_id exceeds maximum length ({} > {MAX_OP_ID_LEN})",
                input.op_id.len()
            )));
        }

        if !input.op_id.trim().is_empty()
            && let Some(&outcome) = self.op_results.get(&(self.generation, input.op_id.clone()))
        {
            return Ok(ReserveAutoInputDecision::Rejected {
                status: InjectWakeStatus::DuplicateOp,
                recorded_status: Some(outcome),
            });
        }

        if ctx.injection_in_progress {
            return Ok(ReserveAutoInputDecision::Rejected {
                status: InjectWakeStatus::BusyDeferred,
                recorded_status: None,
            });
        }

        let effective_seat_status = ctx.seat_status.or(input.seat_status);
        let seat_status_busy = matches!(
            effective_seat_status,
            Some(ExternalSeatStatus::Working | ExternalSeatStatus::Blocked)
        );
        if input.require_idle && (seat_status_busy || self.facts.has_busy_osc7501()) {
            return Ok(ReserveAutoInputDecision::Rejected {
                status: InjectWakeStatus::BusyDeferred,
                recorded_status: None,
            });
        }

        if input.require_empty_draft {
            // Saturating subtraction fails closed if the wall clock steps backward (`now_ms < last_ms`).
            let within_quiet_window = self
                .last_human_input_ms
                .is_some_and(|last_ms| now_ms.saturating_sub(last_ms) < input.quiet_window_ms);
            if self.facts.draft_non_empty
                || within_quiet_window
                || ctx.screen_has_unsent_draft
                || ctx.screen_has_modal_prompt
            {
                return Ok(ReserveAutoInputDecision::Rejected {
                    status: InjectWakeStatus::DraftWaitDeferred,
                    recorded_status: None,
                });
            }
        }

        Ok(ReserveAutoInputDecision::Reserved)
    }

    /// Phase 2 of `Reserve`/`Finalize`: record terminal outcome (`Written`, `Aborted`, `Uncertain`)
    /// in the bounded FIFO table. `CanceledBeforeWrite` intentionally does NOT poison `op_id`.
    pub fn finalize_automatic_input(&mut self, op_id: &str, outcome: OpOutcome) {
        if op_id.trim().is_empty() || outcome == OpOutcome::CanceledBeforeWrite {
            return;
        }
        let key = (self.generation, op_id.to_string());
        let is_new = !self.op_results.contains_key(&key);
        self.op_results.insert(key.clone(), outcome);
        if is_new {
            self.op_order.push_back(key);
            while self.op_order.len() > MAX_DELIVERED_OP_IDS {
                if let Some(evicted) = self.op_order.pop_front() {
                    self.op_results.remove(&evicted);
                }
            }
        }
    }

    /// Single-step compatibility wrapper (`reserve_automatic_input` + `finalize_automatic_input(Written)`).
    pub fn evaluate_automatic_input(
        &mut self,
        role: ClientRole,
        input: &AutomaticInputPayload,
        now_ms: u64,
        screen_has_unsent_draft: bool,
    ) -> Result<InjectWakeStatus, ProtocolError> {
        let ctx = AutoInputContext {
            screen_has_unsent_draft,
            ..AutoInputContext::default()
        };
        match self.reserve_automatic_input(role, input, now_ms, &ctx)? {
            ReserveAutoInputDecision::Reserved => {
                self.finalize_automatic_input(&input.op_id, OpOutcome::Written);
                Ok(InjectWakeStatus::Delivered)
            }
            ReserveAutoInputDecision::Rejected { status, .. } => Ok(status),
        }
    }
}
