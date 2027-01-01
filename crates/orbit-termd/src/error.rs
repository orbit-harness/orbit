//! Structured errors for `crates/orbit-termd`.

use orbit_protocol::{EndpointError, ProtocolError};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TermdError {
    #[error("endpoint error: {0}")]
    Endpoint(#[from] EndpointError),

    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("PTY error: {0}")]
    Pty(String),

    #[error("RPC error ({code}): {message}")]
    Rpc { code: i64, message: String },

    #[error("session not found: {0}")]
    SessionNotFound(String),

    #[error("termd server error: {0}")]
    Server(String),
}
