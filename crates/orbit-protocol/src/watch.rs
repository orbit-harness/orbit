//! Pure watch/seat descriptor enums (moved from `orbitd::transport` in RFC 0006 PR 5).

use serde::{Deserialize, Serialize};

/// Classification distinguishing Interactive Terminal seats from Headless ACP/RPC seats
/// (RFC 0004 §5.1 — prevents expecting terminal-window attach on headless ACP seats).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SeatModel {
    InteractiveTerminal,
    HeadlessAcp,
    HeadlessRpc,
    ManualFallback,
}

impl SeatModel {
    pub fn display_label(self) -> &'static str {
        match self {
            Self::InteractiveTerminal => "Interactive Terminal seat",
            Self::HeadlessAcp => "Headless ACP seat",
            Self::HeadlessRpc => "Headless RPC seat",
            Self::ManualFallback => "Manual fallback seat",
        }
    }
}

/// Client role used for native `orbit-protocol` (`termd`) endpoints (RFC 0004 §3.2).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WatchClientRole {
    Observer,
    Interactive,
}

/// Standardized, strongly typed watch/attach descriptor consumed by CLI, `orbit-tui`,
/// and future `orbit-app` (RFC 0004 §5.1 — no free-form strings).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchTarget {
    NativeProtocolEndpoint {
        endpoint: String,
        term_id: String,
        role: WatchClientRole,
    },
    ExternalCommand {
        cmd: String,
        args: Vec<String>,
        label: String,
    },
    NotSupported {
        reason: String,
    },
}
