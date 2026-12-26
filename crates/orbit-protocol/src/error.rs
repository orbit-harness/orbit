//! Protocol error definitions for `crates/orbit-protocol` (RFC 0004).

use thiserror::Error;

pub const ERR_CODE_OBSERVER_READONLY: &str = "E_OBSERVER_READONLY";
pub const ERR_CODE_ROLE_FORBIDDEN: &str = "E_ROLE_FORBIDDEN";
pub const ERR_CODE_WIRE_VERSION_MISMATCH: &str = "wire_version_mismatch";
pub const ERR_CODE_WIRE_CAPABILITY_MISSING: &str = "wire_capability_missing";

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid binary frame header: {0}")]
    InvalidFrameHeader(String),

    #[error("unknown binary frame kind: 0x{0:02x}")]
    UnknownFrameKind(u8),

    #[error("binary frame payload too large ({len} bytes > max {max} bytes)")]
    FrameTooLarge { len: usize, max: usize },

    #[error("invalid channel_id {channel_id} for frame kind 0x{kind:02x}")]
    InvalidChannel { kind: u8, channel_id: u32 },

    #[error("invalid frame payload: {0}")]
    InvalidPayload(String),

    #[error("phase 1 NDJSON line exceeds limit ({len} bytes > max {max} bytes)")]
    Phase1LineTooLong { len: usize, max: usize },

    #[error("JSON serialization/deserialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("handshake rejected ({code}, fallback_allowed={fallback_allowed}): {message}")]
    HandshakeRejected {
        code: String,
        message: String,
        fallback_allowed: bool,
    },

    #[error("role '{role}' forbidden for '{action}' ({code})")]
    RoleForbidden {
        role: String,
        action: String,
        code: &'static str,
    },
}
