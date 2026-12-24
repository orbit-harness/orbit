//! Capability-gated remote SSH/WSL wake protocol client & handshake wrapper
//! built on `orbit_core::v5::wire` (RFC 0002 §2.3 & §3 Slice 3).
//!
//! Guarantee: incompatible protocol versions or missing remote capabilities ALWAYS
//! fail closed (`fallback_allowed = false`) — NEVER silently falling back to local.

use std::time::Duration;

use orbit_core::OrbitError;
use orbit_core::v5::wire::{
    HandshakeRequest, HandshakeResponse, WIRE_PROTOCOL_VERSION, WireCapabilities,
    negotiate_handshake,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteWakePayload {
    pub ticket_id: String,
    pub task_id: String,
    pub target_role: String,
    pub session_id: String,
    pub prompt_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteWakeResponse {
    pub accepted: bool,
    pub delivered: bool,
    pub host: String,
    pub negotiated_version: u32,
    pub detail: String,
}

/// Server-side helper delegating strictly to `orbit_core::v5::wire::negotiate_handshake`.
pub fn serve_remote_handshake(
    req: &HandshakeRequest,
    server_name: &str,
    caps: &WireCapabilities,
) -> Result<HandshakeResponse, OrbitError> {
    negotiate_handshake(req, server_name, caps)
}

/// Execute a versioned, capability-gated remote wake over an explicit stdio transport
/// command (e.g., `ssh host orbit-remote` or a deterministic test responder).
///
/// Protocol (line-delimited JSON over stdio):
/// 1. Client writes `HandshakeRequest` JSON line.
/// 2. Remote replies with `HandshakeResponse` JSON line.
/// 3. Client verifies `accepted == true`, compatible version, and ALL required capabilities;
///    any failure returns `Err(OrbitError::conflict)` with `fallback_allowed: false`.
/// 4. Client writes `RemoteWakePayload` JSON line and reads `RemoteWakeResponse` JSON line.
pub async fn execute_remote_wake(
    command_argv: &[String],
    host: &str,
    required_capabilities: Vec<String>,
    payload: &RemoteWakePayload,
    timeout_secs: f64,
) -> Result<RemoteWakeResponse, OrbitError> {
    let Some((program, args)) = command_argv.split_first() else {
        return Err(OrbitError::invalid(
            "remote wake endpoint command must not be empty",
        ));
    };

    let mut child = Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| {
            let mut details = Map::new();
            details.insert("code".to_string(), json!("remote_spawn_failed"));
            details.insert("host".to_string(), json!(host));
            details.insert("fallback_allowed".to_string(), json!(false));
            OrbitError::conflict(format!(
                "failed to spawn remote transport for host '{host}': {e}; refusing silent local fallback"
            ))
            .with_details(details)
        })?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| OrbitError::invalid("remote process stdin unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| OrbitError::invalid("remote process stdout unavailable"))?;
    let mut reader = BufReader::new(stdout);
    let dur = Duration::from_secs_f64(timeout_secs.clamp(0.5, 30.0));

    let handshake = HandshakeRequest {
        client_name: format!("orbitd/{}", env!("CARGO_PKG_VERSION")),
        protocol_version: WIRE_PROTOCOL_VERSION,
        min_protocol_version: WIRE_PROTOCOL_VERSION,
        required_capabilities: required_capabilities.clone(),
        remote_authority_required: true,
    };
    let hs_line = format!(
        "{}\n",
        serde_json::to_string(&handshake)
            .map_err(|e| OrbitError::invalid(format!("serialize handshake: {e}")))?
    );
    stdin.write_all(hs_line.as_bytes()).await?;
    stdin.flush().await?;

    let mut resp_line = String::new();
    let n = tokio::time::timeout(dur, reader.read_line(&mut resp_line))
        .await
        .map_err(|_| {
            let _ = child.start_kill();
            let mut details = Map::new();
            details.insert("code".to_string(), json!("remote_handshake_timeout"));
            details.insert("host".to_string(), json!(host));
            details.insert("fallback_allowed".to_string(), json!(false));
            OrbitError::conflict(format!(
                "remote handshake timed out for host '{host}'; refusing silent local fallback"
            ))
            .with_details(details)
        })??;
    if n == 0 {
        let _ = child.start_kill();
        let mut details = Map::new();
        details.insert("code".to_string(), json!("remote_handshake_eof"));
        details.insert("host".to_string(), json!(host));
        details.insert("fallback_allowed".to_string(), json!(false));
        return Err(OrbitError::conflict(format!(
            "remote host '{host}' closed connection before handshake; refusing silent local fallback"
        ))
        .with_details(details));
    }

    let hs_resp: HandshakeResponse = serde_json::from_str(resp_line.trim()).map_err(|e| {
        let _ = child.start_kill();
        let mut details = Map::new();
        details.insert("code".to_string(), json!("remote_handshake_invalid"));
        details.insert("fallback_allowed".to_string(), json!(false));
        OrbitError::conflict(format!(
            "invalid remote handshake JSON from '{host}': {e}; refusing silent local fallback"
        ))
        .with_details(details)
    })?;

    if !hs_resp.accepted {
        let _ = child.start_kill();
        let mut details = Map::new();
        details.insert("code".to_string(), json!("remote_handshake_rejected"));
        details.insert("host".to_string(), json!(host));
        details.insert("reason".to_string(), json!(hs_resp.rejection_reason));
        details.insert("fallback_allowed".to_string(), json!(false));
        return Err(OrbitError::conflict(format!(
            "remote host '{host}' rejected handshake: {}; refusing silent local fallback",
            hs_resp.rejection_reason.as_deref().unwrap_or("unaccepted")
        ))
        .with_details(details));
    }

    // Re-validate version and required capabilities locally (never blindly trust remote).
    if hs_resp.negotiated_version != WIRE_PROTOCOL_VERSION {
        let _ = child.start_kill();
        let mut details = Map::new();
        details.insert("code".to_string(), json!("wire_version_mismatch"));
        details.insert(
            "negotiated_version".to_string(),
            json!(hs_resp.negotiated_version),
        );
        details.insert("expected_version".to_string(), json!(WIRE_PROTOCOL_VERSION));
        details.insert("fallback_allowed".to_string(), json!(false));
        return Err(OrbitError::conflict(format!(
            "remote host '{host}' negotiated unsupported wire version {}; refusing silent local fallback",
            hs_resp.negotiated_version
        ))
        .with_details(details));
    }
    negotiate_handshake(&handshake, &hs_resp.server_name, &hs_resp.capabilities)?;

    // Handshake verified! Send remote wake payload and await ack.
    let wake_line = format!(
        "{}\n",
        serde_json::to_string(payload)
            .map_err(|e| OrbitError::invalid(format!("serialize remote wake payload: {e}")))?
    );
    stdin.write_all(wake_line.as_bytes()).await?;
    stdin.flush().await?;
    drop(stdin);

    let mut ack_line = String::new();
    let n2 = tokio::time::timeout(dur, reader.read_line(&mut ack_line))
        .await
        .map_err(|_| {
            let _ = child.start_kill();
            OrbitError::conflict(format!("remote wake ack timed out for host '{host}'"))
        })??;
    let _ = child.wait().await;
    if n2 == 0 {
        return Err(OrbitError::conflict(format!(
            "remote host '{host}' closed stream before wake ack"
        )));
    }
    let wake_resp: RemoteWakeResponse = serde_json::from_str(ack_line.trim()).map_err(|e| {
        OrbitError::conflict(format!(
            "invalid remote wake response JSON from '{host}': {e}"
        ))
    })?;
    if !wake_resp.accepted || !wake_resp.delivered {
        return Err(OrbitError::conflict(format!(
            "remote host '{host}' did not deliver wake: {}",
            wake_resp.detail
        )));
    }
    Ok(wake_resp)
}
