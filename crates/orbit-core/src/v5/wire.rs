//! Versioned capability-gated wire protocol for local and remote SSH/WSL `orbitd`
//! clients (RFC 0002 §2.3 & §3 Slice 3).
//!
//! Guarantee: mixed-version clients and remote hosts negotiate explicit `protocol_version`
//! and required capabilities; unproven remote authority NEVER silently falls back to local.

use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use crate::OrbitError;

pub const WIRE_PROTOCOL_VERSION: u32 = 1;
pub const MIN_SUPPORTED_WIRE_VERSION: u32 = 1;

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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandshakeRequest {
    pub client_name: String,
    pub protocol_version: u32,
    pub min_protocol_version: u32,
    #[serde(default)]
    pub required_capabilities: Vec<String>,
    /// Explicitly records whether the caller requested remote authority (never silently downgrade).
    #[serde(default)]
    pub remote_authority_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandshakeResponse {
    pub accepted: bool,
    pub server_name: String,
    pub negotiated_version: u32,
    pub capabilities: WireCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
}

/// Negotiate version and capabilities between a client and an `orbitd` instance.
///
/// Fails closed on version mismatch or missing required capability — NEVER silently
/// downgrading remote authority to local execution.
pub fn negotiate_handshake(
    req: &HandshakeRequest,
    server_name: &str,
    server_caps: &WireCapabilities,
) -> Result<HandshakeResponse, OrbitError> {
    if req.min_protocol_version > req.protocol_version || req.protocol_version == 0 {
        return Err(OrbitError::invalid(
            "invalid handshake protocol version range",
        ));
    }

    let low = req.min_protocol_version.max(MIN_SUPPORTED_WIRE_VERSION);
    let high = req.protocol_version.min(WIRE_PROTOCOL_VERSION);
    if low > high {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("wire_version_mismatch"));
        details.insert("client_min".to_string(), json!(req.min_protocol_version));
        details.insert("client_max".to_string(), json!(req.protocol_version));
        details.insert("server_min".to_string(), json!(MIN_SUPPORTED_WIRE_VERSION));
        details.insert("server_max".to_string(), json!(WIRE_PROTOCOL_VERSION));
        details.insert("fallback_allowed".to_string(), json!(false));
        return Err(OrbitError::conflict(format!(
            "incompatible wire protocol version (client {}..={}, server {}..={}); refusing silent fallback",
            req.min_protocol_version,
            req.protocol_version,
            MIN_SUPPORTED_WIRE_VERSION,
            WIRE_PROTOCOL_VERSION
        ))
        .with_details(details));
    }

    let missing: Vec<String> = req
        .required_capabilities
        .iter()
        .filter(|cap| !server_caps.has_capability(cap))
        .cloned()
        .collect();
    if !missing.is_empty() {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("wire_capability_missing"));
        details.insert("missing_capabilities".to_string(), json!(missing));
        details.insert(
            "remote_authority_required".to_string(),
            json!(req.remote_authority_required),
        );
        details.insert("fallback_allowed".to_string(), json!(false));
        return Err(OrbitError::conflict(format!(
            "remote/server missing required capabilities: {}; refusing silent local fallback",
            missing.join(", ")
        ))
        .with_details(details));
    }

    Ok(HandshakeResponse {
        accepted: true,
        server_name: server_name.to_string(),
        negotiated_version: high,
        capabilities: server_caps.clone(),
        rejection_reason: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_accepts_compatible_and_rejects_mismatch_without_fallback() {
        let caps = WireCapabilities::default();
        let ok_req = HandshakeRequest {
            client_name: "orbit-cli".to_string(),
            protocol_version: 1,
            min_protocol_version: 1,
            required_capabilities: vec!["pi_rpc".to_string(), "draft_wait".to_string()],
            remote_authority_required: true,
        };
        let resp = negotiate_handshake(&ok_req, "orbitd-remote", &caps).unwrap();
        assert!(resp.accepted);
        assert_eq!(resp.negotiated_version, 1);

        let bad_ver = HandshakeRequest {
            protocol_version: 9,
            min_protocol_version: 9,
            ..ok_req.clone()
        };
        let err = negotiate_handshake(&bad_ver, "orbitd-remote", &caps).unwrap_err();
        assert_eq!(err.code, 3);
        assert_eq!(
            err.details.get("code").and_then(|v| v.as_str()),
            Some("wire_version_mismatch")
        );
        assert_eq!(
            err.details
                .get("fallback_allowed")
                .and_then(|v| v.as_bool()),
            Some(false)
        );

        let bad_cap = HandshakeRequest {
            required_capabilities: vec!["nonexistent_transport".to_string()],
            ..ok_req
        };
        let err2 = negotiate_handshake(&bad_cap, "orbitd-remote", &caps).unwrap_err();
        assert_eq!(err2.code, 3);
        assert_eq!(
            err2.details.get("code").and_then(|v| v.as_str()),
            Some("wire_capability_missing")
        );
    }
}
