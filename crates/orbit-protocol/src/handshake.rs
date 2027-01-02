//! Phase 1 NDJSON bootstrap & fail-closed handshake negotiation (RFC 0004 §3.2).
//!
//! Keeps `WireCapabilities` wire-compatible with `orbit_core::v5::wire::WireCapabilities`
//! without depending on `orbit-core`, so mixed-version clients and remote SSH/WSL sessions
//! negotiate explicit protocol versions and capabilities without ever silently downgrading
//! remote authority to local execution (`fallback_allowed: false`).

use serde::{Deserialize, Serialize};

use crate::error::{
    ERR_CODE_WIRE_CAPABILITY_MISSING, ERR_CODE_WIRE_VERSION_MISMATCH, ProtocolError,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WireCapabilities {
    pub transports: Vec<String>,
    pub supports_decision_cards: bool,
    pub supports_remote_pty: bool,
    pub supports_draft_wait: bool,
    pub supports_hooks: bool,
}

impl Default for WireCapabilities {
    fn default() -> Self {
        Self {
            transports: vec![
                "pi_rpc".to_string(),
                "acp".to_string(),
                "orbit_pty".to_string(),
                "tmux_pane".to_string(),
                "cold_resume".to_string(),
                "external_card".to_string(),
            ],
            supports_decision_cards: true,
            supports_remote_pty: true,
            supports_draft_wait: true,
            supports_hooks: true,
        }
    }
}

impl WireCapabilities {
    pub fn has_capability(&self, name: &str) -> bool {
        match name {
            "decision_cards" => self.supports_decision_cards,
            "remote_pty" => self.supports_remote_pty,
            "draft_wait" => self.supports_draft_wait,
            "hooks" => self.supports_hooks,
            other => self.transports.iter().any(|t| t == other),
        }
    }
}

pub const TERMD_PROTOCOL_VERSION: u32 = 2;
pub const MIN_TERMD_PROTOCOL_VERSION: u32 = 2;
pub const PHASE1_MAX_LINE_BYTES: usize = 65_536;

pub const CAP_NATIVE_TERMD: &str = "native_termd";
pub const CAP_FRAMED_MUX_V1: &str = "framed_mux_v1";
pub const CAP_OSC_7501_V04: &str = "osc_7501_v04";
pub const CAP_OSC_7577: &str = "osc_7577";
pub const CAP_OBSERVER_MODE: &str = "observer_mode";
pub const CAP_AUTOMATIC_INPUT: &str = "automatic_input";
pub const CAP_CREDIT_FLOW_CONTROL: &str = "credit_flow_control";
pub const CAP_REMOTE_PTY: &str = "remote_pty";
pub const CAP_SEAT_STATUS_GUARD: &str = "seat_status_guard";
pub const CAP_SCROLL_VIEW: &str = "scroll_view";
pub const CAP_TERM_MODES: &str = "term_modes";
pub const CAP_RESYNC_BARRIER_V1: &str = "resync_barrier_v1";
pub const CAP_INPUT_OWNER: &str = "input_owner";
pub const CAP_GRID_DELTA: &str = "grid_delta";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientRole {
    Interactive,
    Observer,
    Orchestrator,
}

impl ClientRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Observer => "observer",
            Self::Orchestrator => "orchestrator",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolCapabilities {
    #[serde(flatten)]
    pub base: WireCapabilities,
    #[serde(default)]
    pub protocol_features: Vec<String>,
}

impl Default for ProtocolCapabilities {
    fn default() -> Self {
        let mut base = WireCapabilities::default();
        for extra in ["native_termd", "herdr_pane", "rex_block"] {
            if !base.transports.iter().any(|t| t == extra) {
                base.transports.insert(0, extra.to_string());
            }
        }
        Self {
            base,
            protocol_features: vec![
                CAP_NATIVE_TERMD.to_string(),
                CAP_FRAMED_MUX_V1.to_string(),
                CAP_OSC_7501_V04.to_string(),
                CAP_OSC_7577.to_string(),
                CAP_OBSERVER_MODE.to_string(),
                CAP_AUTOMATIC_INPUT.to_string(),
                CAP_CREDIT_FLOW_CONTROL.to_string(),
                CAP_SEAT_STATUS_GUARD.to_string(),
                CAP_SCROLL_VIEW.to_string(),
                CAP_TERM_MODES.to_string(),
                CAP_RESYNC_BARRIER_V1.to_string(),
            ],
        }
    }
}

impl ProtocolCapabilities {
    pub fn has_capability(&self, name: &str) -> bool {
        self.base.has_capability(name) || self.protocol_features.iter().any(|f| f == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloParams {
    pub client_name: String,
    pub client_role: ClientRole,
    pub protocol_version: u32,
    pub min_protocol_version: u32,
    #[serde(default)]
    pub required_capabilities: Vec<String>,
    #[serde(default)]
    pub remote_authority_required: bool,
    #[serde(default)]
    pub framed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResult {
    pub accepted: bool,
    pub server_name: String,
    pub server_instance_id: String,
    pub negotiated_version: u32,
    pub framed: bool,
    pub capabilities: ProtocolCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
}

/// Server-side Phase 1 `hello` negotiation.
///
/// Fails closed on protocol version mismatch or missing required capability with
/// `fallback_allowed: false` (never silently downgrades remote authority).
pub fn negotiate_termd_hello(
    req: &HelloParams,
    server_name: &str,
    server_instance_id: &str,
    server_caps: &ProtocolCapabilities,
) -> Result<HelloResult, ProtocolError> {
    if req.min_protocol_version > req.protocol_version || req.protocol_version == 0 {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_VERSION_MISMATCH.to_string(),
            message: "invalid handshake protocol version range".to_string(),
            fallback_allowed: false,
        });
    }

    let low = req.min_protocol_version.max(MIN_TERMD_PROTOCOL_VERSION);
    let high = req.protocol_version.min(TERMD_PROTOCOL_VERSION);
    if low > high {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_VERSION_MISMATCH.to_string(),
            message: format!(
                "incompatible orbit-protocol version (client {}..={}, server {}..={}); refusing silent fallback",
                req.min_protocol_version,
                req.protocol_version,
                MIN_TERMD_PROTOCOL_VERSION,
                TERMD_PROTOCOL_VERSION
            ),
            fallback_allowed: false,
        });
    }

    let mut missing: Vec<String> = req
        .required_capabilities
        .iter()
        .filter(|cap| !server_caps.has_capability(cap))
        .cloned()
        .collect();
    if req.remote_authority_required
        && !server_caps.has_capability(CAP_REMOTE_PTY)
        && !missing.iter().any(|m| m == CAP_REMOTE_PTY)
    {
        missing.push(CAP_REMOTE_PTY.to_string());
    }
    let role_cap = match req.client_role {
        ClientRole::Observer => Some(CAP_OBSERVER_MODE),
        ClientRole::Orchestrator => Some(CAP_AUTOMATIC_INPUT),
        ClientRole::Interactive => None,
    };
    if let Some(cap) = role_cap
        && !server_caps.has_capability(cap)
        && !missing.iter().any(|m| m == cap)
    {
        missing.push(cap.to_string());
    }
    if !missing.is_empty() {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_CAPABILITY_MISSING.to_string(),
            message: format!(
                "server missing required capabilities: {} (remote_authority_required={}); refusing silent local fallback",
                missing.join(", "),
                req.remote_authority_required
            ),
            fallback_allowed: false,
        });
    }

    let framed = req.framed && server_caps.has_capability(CAP_FRAMED_MUX_V1);
    if req.framed && !framed {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_CAPABILITY_MISSING.to_string(),
            message: format!("client requested framed=true but server lacks '{CAP_FRAMED_MUX_V1}'"),
            fallback_allowed: false,
        });
    }

    Ok(HelloResult {
        accepted: true,
        server_name: server_name.to_string(),
        server_instance_id: server_instance_id.to_string(),
        negotiated_version: high,
        framed,
        capabilities: server_caps.clone(),
        rejection_reason: None,
    })
}

/// Client-side fail-closed re-verification of a server's `hello` response (RFC 0004 §3.2).
pub fn verify_server_hello(req: &HelloParams, res: &HelloResult) -> Result<(), ProtocolError> {
    if !res.accepted {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_VERSION_MISMATCH.to_string(),
            message: res
                .rejection_reason
                .clone()
                .unwrap_or_else(|| "server rejected handshake".to_string()),
            fallback_allowed: false,
        });
    }
    if res.negotiated_version < MIN_TERMD_PROTOCOL_VERSION
        || res.negotiated_version < req.min_protocol_version
        || res.negotiated_version > req.protocol_version
    {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_VERSION_MISMATCH.to_string(),
            message: format!(
                "server returned out-of-range negotiated_version {} (expected {}..={})",
                res.negotiated_version,
                req.min_protocol_version.max(MIN_TERMD_PROTOCOL_VERSION),
                req.protocol_version
            ),
            fallback_allowed: false,
        });
    }
    let mut missing: Vec<String> = req
        .required_capabilities
        .iter()
        .filter(|cap| !res.capabilities.has_capability(cap))
        .cloned()
        .collect();
    if req.remote_authority_required
        && !res.capabilities.has_capability(CAP_REMOTE_PTY)
        && !missing.iter().any(|m| m == CAP_REMOTE_PTY)
    {
        missing.push(CAP_REMOTE_PTY.to_string());
    }
    if !missing.is_empty() {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_CAPABILITY_MISSING.to_string(),
            message: format!(
                "server hello omitted required capabilities: {}",
                missing.join(", ")
            ),
            fallback_allowed: false,
        });
    }
    if req.framed != res.framed {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_CAPABILITY_MISSING.to_string(),
            message: if req.framed {
                "server declined framed binary upgrade".to_string()
            } else {
                "server returned unsolicited framed=true upgrade".to_string()
            },
            fallback_allowed: false,
        });
    }
    if res.framed && !res.capabilities.has_capability(CAP_FRAMED_MUX_V1) {
        return Err(ProtocolError::HandshakeRejected {
            code: ERR_CODE_WIRE_CAPABILITY_MISSING.to_string(),
            message: format!(
                "server accepted framed=true without advertising '{CAP_FRAMED_MUX_V1}'"
            ),
            fallback_allowed: false,
        });
    }
    Ok(())
}

/// Encode a Phase 1 NDJSON line (`\n`-terminated, bounded to `PHASE1_MAX_LINE_BYTES`).
pub fn encode_ndjson_line<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtocolError> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    if bytes.len() > PHASE1_MAX_LINE_BYTES {
        return Err(ProtocolError::Phase1LineTooLong {
            len: bytes.len(),
            max: PHASE1_MAX_LINE_BYTES,
        });
    }
    Ok(bytes)
}

/// Decode a Phase 1 NDJSON line (bounded to `PHASE1_MAX_LINE_BYTES`).
pub fn decode_ndjson_line<T: for<'de> Deserialize<'de>>(line: &[u8]) -> Result<T, ProtocolError> {
    if line.len() > PHASE1_MAX_LINE_BYTES {
        return Err(ProtocolError::Phase1LineTooLong {
            len: line.len(),
            max: PHASE1_MAX_LINE_BYTES,
        });
    }
    Ok(serde_json::from_slice(line)?)
}
