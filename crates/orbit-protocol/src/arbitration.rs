//! Deterministic multi-client arbitration, credit flow control, and atomic `draft_wait`
//! evaluation for `termd` sessions (RFC 0004 §4.1–§4.2).
//!
//! Pure synchronous state machine with zero PTY or async dependencies so both Stage 03
//! contract tests and Stage 04 `termd` run the exact same authoritative rules.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{ERR_CODE_OBSERVER_READONLY, ERR_CODE_ROLE_FORBIDDEN, ProtocolError};
use crate::frame::{
    AutomaticInputPayload, INITIAL_REPAINT_BURST_CAP_BYTES, ResizePayload, SessionFacts,
    SizeControlAction, SizeControlPayload, TermLiveness,
};
use crate::handshake::ClientRole;
use crate::rpc::InjectWakeStatus;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedClient {
    pub client_id: String,
    pub channel_id: u32,
    pub role: ClientRole,
    pub focused: bool,
    pub credit_bytes: u32,
    pub resync_required: bool,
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
    /// delaying any other attached client and sends a fresh snapshot once credit resumes.
    CoalescedResyncPending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditGrantOutcome {
    pub new_credit: u32,
    pub needs_resync_snapshot: bool,
}

/// Authoritative per-session multi-client arbitration state for one `term_id`.
#[derive(Debug, Clone)]
pub struct SessionArbitrator {
    pub term_id: String,
    pub cols: u16,
    pub rows: u16,
    pub leader_client_id: Option<String>,
    pub last_human_input_ms: Option<u64>,
    pub facts: SessionFacts,
    clients: BTreeMap<u32, AttachedClient>,
    delivered_op_ids: BTreeSet<String>,
}

impl SessionArbitrator {
    pub fn new(term_id: impl Into<String>, cols: u16, rows: u16) -> Self {
        let tid = term_id.into();
        Self {
            facts: SessionFacts {
                term_id: tid.clone(),
                liveness: TermLiveness::Live,
                ..SessionFacts::default()
            },
            term_id: tid,
            cols,
            rows,
            leader_client_id: None,
            last_human_input_ms: None,
            clients: BTreeMap::new(),
            delivered_op_ids: BTreeSet::new(),
        }
    }

    pub fn attached_clients(&self) -> impl Iterator<Item = &AttachedClient> {
        self.clients.values()
    }

    pub fn client(&self, channel_id: u32) -> Option<&AttachedClient> {
        self.clients.get(&channel_id)
    }

    pub fn size_control_status(&self) -> SizeControlPayload {
        SizeControlPayload {
            action: SizeControlAction::Status,
            leader_client_id: self.leader_client_id.clone(),
            cols: self.cols,
            rows: self.rows,
        }
    }

    /// Attach a client channel; the first `interactive` client automatically becomes Size Leader.
    pub fn attach_client(
        &mut self,
        client_id: impl Into<String>,
        channel_id: u32,
        role: ClientRole,
        initial_credit_bytes: u32,
    ) -> Result<SizeControlPayload, ProtocolError> {
        if channel_id == 0 {
            return Err(ProtocolError::InvalidChannel {
                kind: 0x02,
                channel_id,
            });
        }
        let cid = client_id.into();
        let credit = initial_credit_bytes.min(INITIAL_REPAINT_BURST_CAP_BYTES);
        self.clients.insert(
            channel_id,
            AttachedClient {
                client_id: cid.clone(),
                channel_id,
                role,
                focused: false,
                credit_bytes: credit,
                resync_required: false,
            },
        );
        if role == ClientRole::Interactive && self.leader_client_id.is_none() {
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

    /// Detach a client channel; if it was Size Leader, elect another interactive client
    /// (preferring a focused interactive client) or clear leadership.
    pub fn detach_client(&mut self, channel_id: u32) -> Option<SizeControlPayload> {
        let removed = self.clients.remove(&channel_id)?;
        if self.leader_client_id.as_deref() == Some(removed.client_id.as_str()) {
            let next_leader = self
                .clients
                .values()
                .filter(|c| c.role == ClientRole::Interactive)
                .max_by_key(|c| (c.focused, std::cmp::Reverse(c.channel_id)))
                .map(|c| c.client_id.clone());
            self.leader_client_id = next_leader.clone();
            return Some(SizeControlPayload {
                action: if next_leader.is_some() {
                    SizeControlAction::Grant
                } else {
                    SizeControlAction::Revoke
                },
                leader_client_id: next_leader,
                cols: self.cols,
                rows: self.rows,
            });
        }
        None
    }

    /// Handle explicit `session.claim_size_leader`: only `interactive` clients may hold leadership.
    pub fn claim_size_leader(
        &mut self,
        channel_id: u32,
    ) -> Result<SizeControlPayload, ProtocolError> {
        let client = self.clients.get(&channel_id).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!("unknown channel {channel_id}"))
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
        let cid = client.client_id.clone();
        self.leader_client_id = Some(cid.clone());
        Ok(SizeControlPayload {
            action: SizeControlAction::Grant,
            leader_client_id: Some(cid),
            cols: self.cols,
            rows: self.rows,
        })
    }

    /// Handle `FOCUS` frame (`0x07`) from an attached client.
    pub fn handle_focus(&mut self, channel_id: u32, focused: bool) -> Result<(), ProtocolError> {
        let client = self.clients.get_mut(&channel_id).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!("unknown channel {channel_id}"))
        })?;
        client.focused = focused;
        Ok(())
    }

    /// Handle `RESIZE` frame (`0x06`): honored ONLY for the current Size Leader; ignored with a
    /// `SIZE_CONTROL` reminder for all non-leaders without mutating `(cols, rows)`.
    pub fn handle_resize(
        &mut self,
        channel_id: u32,
        resize: ResizePayload,
    ) -> Result<ResizeDecision, ProtocolError> {
        let client = self.clients.get(&channel_id).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!("unknown channel {channel_id}"))
        })?;
        if client.role == ClientRole::Interactive
            && self.leader_client_id.as_deref() == Some(client.client_id.as_str())
        {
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

    /// Handle interactive human `DATA_IN` (`0x03`):
    /// - Rejected (`E_OBSERVER_READONLY` / `E_ROLE_FORBIDDEN`) for `observer` & `orchestrator`.
    /// - Updates `last_human_input_ms` for atomic `draft_wait` protection.
    pub fn handle_data_in(&mut self, channel_id: u32, now_ms: u64) -> Result<(), ProtocolError> {
        let client = self.clients.get(&channel_id).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!("unknown channel {channel_id}"))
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
        self.last_human_input_ms = Some(now_ms);
        Ok(())
    }

    /// Replenish a client channel's `CREDIT` budget (saturating at `INITIAL_REPAINT_BURST_CAP_BYTES`).
    pub fn grant_credit(
        &mut self,
        channel_id: u32,
        delta_bytes: u32,
    ) -> Result<CreditGrantOutcome, ProtocolError> {
        let client = self.clients.get_mut(&channel_id).ok_or_else(|| {
            ProtocolError::InvalidPayload(format!("unknown channel {channel_id}"))
        })?;
        client.credit_bytes = client
            .credit_bytes
            .saturating_add(delta_bytes)
            .min(INITIAL_REPAINT_BURST_CAP_BYTES);
        let needs_resync_snapshot = client.resync_required && client.credit_bytes > 0;
        if needs_resync_snapshot {
            client.resync_required = false;
        }
        Ok(CreditGrantOutcome {
            new_credit: client.credit_bytes,
            needs_resync_snapshot,
        })
    }

    /// Fan-out PTY `DATA_OUT` bytes across all attached clients independently.
    ///
    /// Guarantee (RFC 0004 §4.1): A stalled `observer` with `0` credit NEVER blocks or delays
    /// `DATA_OUT` delivery to an active `interactive` leader.
    pub fn enqueue_output(&mut self, bytes: &[u8]) -> Vec<(u32, OutputDelivery)> {
        let chunk_len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        let mut decisions = Vec::with_capacity(self.clients.len());
        for (&channel_id, client) in &mut self.clients {
            if client.resync_required || client.credit_bytes < chunk_len {
                client.resync_required = true;
                decisions.push((channel_id, OutputDelivery::CoalescedResyncPending));
            } else {
                client.credit_bytes -= chunk_len;
                decisions.push((
                    channel_id,
                    OutputDelivery::Send {
                        bytes: bytes.to_vec(),
                        remaining_credit: client.credit_bytes,
                    },
                ));
            }
        }
        decisions
    }

    /// Atomic `draft_wait` & safety evaluation for `AUTOMATIC_INPUT` / `session.inject_wake`
    /// (RFC 0004 §4.2):
    /// 1. Only `orchestrator` role is permitted.
    /// 2. Exited session -> `Exited`.
    /// 3. Seen `op_id` -> `DuplicateOp`.
    /// 4. `require_idle` + active OSC 7501 `working`/`blocked` -> `BusyDeferred`.
    /// 5. `require_empty_draft` + (OSC 7577 `draft_non_empty` OR active `DATA_IN` quiet window
    ///    OR `screen_has_unsent_draft`) -> `DraftWaitDeferred`.
    /// 6. Otherwise -> `Delivered` (records `op_id`; NEVER mutates `last_human_input_ms` or `FOCUS`).
    pub fn evaluate_automatic_input(
        &mut self,
        role: ClientRole,
        input: &AutomaticInputPayload,
        now_ms: u64,
        screen_has_unsent_draft: bool,
    ) -> Result<InjectWakeStatus, ProtocolError> {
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
            return Ok(InjectWakeStatus::Exited);
        }

        if !input.op_id.trim().is_empty() && self.delivered_op_ids.contains(&input.op_id) {
            return Ok(InjectWakeStatus::DuplicateOp);
        }

        if input.require_idle && self.facts.has_busy_osc7501() {
            return Ok(InjectWakeStatus::BusyDeferred);
        }

        if input.require_empty_draft {
            let within_quiet_window = self.last_human_input_ms.is_some_and(|last_ms| {
                now_ms >= last_ms && (now_ms - last_ms) < input.quiet_window_ms
            });
            if self.facts.draft_non_empty || within_quiet_window || screen_has_unsent_draft {
                return Ok(InjectWakeStatus::DraftWaitDeferred);
            }
        }

        if !input.op_id.trim().is_empty() {
            self.delivered_op_ids.insert(input.op_id.clone());
        }
        Ok(InjectWakeStatus::Delivered)
    }
}
