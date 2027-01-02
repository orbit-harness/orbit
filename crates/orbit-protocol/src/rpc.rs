//! Channel 0 JSON-RPC 2.0 control-plane message schemas and role authorization
//! (RFC 0004 §3.4, RFC 0008 §5.2).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{ERR_CODE_OBSERVER_READONLY, ERR_CODE_ROLE_FORBIDDEN, ProtocolError};
use crate::frame::{
    AutomaticInputPayload, DEFAULT_ATTACH_CREDIT_BYTES, OpOutcome, SessionFacts,
    SizeControlPayload, TermLiveness, WireTermModes,
};
use crate::handshake::ClientRole;

pub const JSONRPC_VERSION: &str = "2.0";

pub const METHOD_HELLO: &str = "hello";
pub const METHOD_PING: &str = "ping";
pub const METHOD_SESSION_LIST: &str = "session.list";
pub const METHOD_SESSION_GET: &str = "session.get";
pub const METHOD_SESSION_CREATE: &str = "session.create";
pub const METHOD_SESSION_ATTACH: &str = "session.attach";
pub const METHOD_SESSION_DETACH: &str = "session.detach";
pub const METHOD_SESSION_CLAIM_SIZE_LEADER: &str = "session.claim_size_leader";
pub const METHOD_SESSION_INJECT_WAKE: &str = "session.inject_wake";
pub const METHOD_SESSION_TERMINATE: &str = "session.terminate";
pub const METHOD_SESSION_READ_SCREEN: &str = "session.read_screen";
pub const METHOD_SESSION_GET_OP_RESULT: &str = "session.get_op_result";

pub const EVENT_SESSION_CREATED: &str = "event.session_created";
pub const EVENT_SESSION_EXITED: &str = "event.session_exited";
pub const EVENT_FACTS_CHANGED: &str = "event.facts_changed";
pub const EVENT_LEADER_CHANGED: &str = "event.leader_changed";
pub const EVENT_CREDIT_NEEDED: &str = "event.credit_needed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: Value,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl RpcRequest {
    pub fn new(id: impl Into<Value>, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: id.into(),
            method: method.into(),
            params,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcErrorObject {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcErrorObject>,
}

impl RpcResponse {
    pub fn ok(id: impl Into<Value>, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: id.into(),
            result: Some(result),
            error: None,
        }
    }

    pub fn err(
        id: impl Into<Value>,
        code: i64,
        message: impl Into<String>,
        data: Option<Value>,
    ) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            id: id.into(),
            result: None,
            error: Some(RpcErrorObject {
                code,
                message: message.into(),
                data,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl RpcNotification {
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_string(),
            method: method.into(),
            params,
        }
    }
}

/// Enforce RFC 0004 §3.4 & RFC 0008 §5.2 role permissions for Channel-0 control RPC methods.
pub fn role_allows_method(role: ClientRole, method: &str) -> Result<(), ProtocolError> {
    match method {
        METHOD_HELLO
        | METHOD_PING
        | METHOD_SESSION_LIST
        | METHOD_SESSION_GET
        | METHOD_SESSION_ATTACH
        | METHOD_SESSION_DETACH => Ok(()),
        METHOD_SESSION_READ_SCREEN => {
            if matches!(role, ClientRole::Interactive | ClientRole::Observer) {
                Ok(())
            } else {
                Err(ProtocolError::RoleForbidden {
                    role: role.as_str().to_string(),
                    action: method.to_string(),
                    code: ERR_CODE_ROLE_FORBIDDEN,
                })
            }
        }
        METHOD_SESSION_CREATE | METHOD_SESSION_CLAIM_SIZE_LEADER | METHOD_SESSION_TERMINATE => {
            if role == ClientRole::Interactive {
                Ok(())
            } else {
                let code = if role == ClientRole::Observer {
                    ERR_CODE_OBSERVER_READONLY
                } else {
                    ERR_CODE_ROLE_FORBIDDEN
                };
                Err(ProtocolError::RoleForbidden {
                    role: role.as_str().to_string(),
                    action: method.to_string(),
                    code,
                })
            }
        }
        METHOD_SESSION_INJECT_WAKE | METHOD_SESSION_GET_OP_RESULT => {
            if role == ClientRole::Orchestrator {
                Ok(())
            } else {
                Err(ProtocolError::RoleForbidden {
                    role: role.as_str().to_string(),
                    action: method.to_string(),
                    code: ERR_CODE_ROLE_FORBIDDEN,
                })
            }
        }
        other => Err(ProtocolError::RoleForbidden {
            role: role.as_str().to_string(),
            action: other.to_string(),
            code: ERR_CODE_ROLE_FORBIDDEN,
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingResult {
    pub server_time_ms: u64,
    pub server_instance_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub term_id: String,
    #[serde(default)]
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_pid: Option<u32>,
    pub cols: u16,
    pub rows: u16,
    pub liveness: TermLiveness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc_7501_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc_7501_updated_at_ms: Option<u64>,
    #[serde(default)]
    pub draft_non_empty: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub attached_clients: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCreateParams {
    pub cwd: String,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCreateResult {
    pub term_id: String,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_pid: Option<u32>,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotMode {
    #[default]
    VtRender,
    RawTail,
    None,
}

fn default_attach_credit() -> u32 {
    DEFAULT_ATTACH_CREDIT_BYTES
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAttachParams {
    pub term_id: String,
    #[serde(default)]
    pub snapshot: SnapshotMode,
    #[serde(default = "default_attach_credit")]
    pub initial_credit_bytes: u32,
    #[serde(default = "default_true")]
    pub size_leader_eligible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAttachResult {
    pub term_id: String,
    pub channel_id: u32,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub history_end_line: u64,
    #[serde(default)]
    pub modes: WireTermModes,
    pub facts: SessionFacts,
    pub size_control: SizeControlPayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_credit_bytes: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectWakeStatus {
    Delivered,
    DraftWaitDeferred,
    BusyDeferred,
    Exited,
    SeatAgentExited,
    DuplicateOp,
    Uncertain,
    Aborted,
    CanceledBeforeWrite,
    GenerationMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInjectWakeParams {
    pub term_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_generation: Option<u64>,
    #[serde(flatten)]
    pub input: AutomaticInputPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInjectWakeResult {
    pub status: InjectWakeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_status: Option<OpOutcome>,
    pub facts: SessionFacts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGetOpResultParams {
    pub term_id: String,
    pub op_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_generation: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGetOpResultResult {
    pub term_id: String,
    pub generation: u64,
    pub op_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<OpOutcome>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl WireColor {
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireStyledSpan {
    pub text: String,
    #[serde(default, skip_serializing_if = "WireColor::is_default")]
    pub fg: WireColor,
    #[serde(default, skip_serializing_if = "WireColor::is_default")]
    pub bg: WireColor,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub attrs: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHistoryRow {
    pub abs_line: u64,
    pub spans: Vec<WireStyledSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReadScreenParams {
    pub term_id: String,
    pub start_abs_line: u64,
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReadScreenResult {
    pub term_id: String,
    pub rows: Vec<WireHistoryRow>,
    pub earliest_available_line: u64,
    pub history_end_line: u64,
    pub truncated: bool,
}
