//! Wire compatibility parity test ensuring `orbit_protocol::WireCapabilities` stays
//! structurally and behaviorally identical to `orbit_core::v5::wire::WireCapabilities`
//! after decoupling `orbit-protocol` from `orbit-core` (RFC 0006).

use orbit_core::v5::wire::WireCapabilities as CoreWireCapabilities;
use orbit_protocol::WireCapabilities as ProtocolWireCapabilities;
use serde_json::json;

#[test]
fn wire_capabilities_default_serialization_matches_orbit_core() {
    let core_default = CoreWireCapabilities::default();
    let proto_default = ProtocolWireCapabilities::default();

    let core_json = serde_json::to_value(&core_default).expect("serialize core WireCapabilities");
    let proto_json =
        serde_json::to_value(&proto_default).expect("serialize protocol WireCapabilities");
    assert_eq!(
        core_json, proto_json,
        "orbit_protocol::WireCapabilities default JSON drifted from orbit_core::v5::wire::WireCapabilities"
    );

    // Cross-deserialize in both directions.
    let proto_from_core: ProtocolWireCapabilities =
        serde_json::from_value(core_json.clone()).expect("deserialize protocol from core JSON");
    let core_from_proto: CoreWireCapabilities =
        serde_json::from_value(proto_json.clone()).expect("deserialize core from protocol JSON");
    assert_eq!(proto_from_core, proto_default);
    assert_eq!(core_from_proto, core_default);

    // Verify capability lookup parity across known flags and transports.
    for cap in [
        "decision_cards",
        "remote_pty",
        "draft_wait",
        "hooks",
        "pi_rpc",
        "acp",
        "orbit_pty",
        "tmux_pane",
        "cold_resume",
        "external_card",
        "unknown_cap",
    ] {
        assert_eq!(
            core_default.has_capability(cap),
            proto_default.has_capability(cap),
            "has_capability mismatch for '{cap}'"
        );
    }

    // Verify custom non-default payload round-trips identically.
    let custom = json!({
        "transports": ["native_termd", "rex_block"],
        "supports_decision_cards": false,
        "supports_remote_pty": true,
        "supports_draft_wait": false,
        "supports_hooks": true
    });
    let core_custom: CoreWireCapabilities = serde_json::from_value(custom.clone()).unwrap();
    let proto_custom: ProtocolWireCapabilities = serde_json::from_value(custom).unwrap();
    assert_eq!(
        serde_json::to_value(&core_custom).unwrap(),
        serde_json::to_value(&proto_custom).unwrap()
    );
    for cap in [
        "decision_cards",
        "remote_pty",
        "draft_wait",
        "hooks",
        "native_termd",
        "rex_block",
        "tmux_pane",
    ] {
        assert_eq!(
            core_custom.has_capability(cap),
            proto_custom.has_capability(cap),
            "custom has_capability mismatch for '{cap}'"
        );
    }
}
