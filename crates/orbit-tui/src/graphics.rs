//! Optional, strictly opt-in terminal inline graphics protocol detection.
//!
//! Disabled by default (`enabled = false`) and hard-disabled whenever ASCII mode
//! is active. Uses purely passive environment inspection (zero blocking terminal
//! escape queries) so startup latency and SSH/tmux sessions are never impacted.

use std::fs;
use std::path::Path;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphicsProtocol {
    #[default]
    None,
    Kitty,
    ITerm2,
}

impl GraphicsProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Kitty => "kitty",
            Self::ITerm2 => "iterm2",
        }
    }

    pub fn supports_inline_images(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GraphicsConfig {
    /// Opt-in flag (defaults to `false`; set via `ORBIT_TUI_GRAPHICS=1` or `settings.json`).
    pub enabled: bool,
}

impl GraphicsConfig {
    /// Load opt-in graphics flag from `ORBIT_TUI_GRAPHICS` or `.orbit/settings.json` (`tui.graphics`).
    pub fn load(root: &Path) -> Self {
        if let Ok(val) = std::env::var("ORBIT_TUI_GRAPHICS") {
            let low = val.trim().to_ascii_lowercase();
            if matches!(low.as_str(), "1" | "true" | "yes" | "on") {
                return Self { enabled: true };
            }
            if matches!(low.as_str(), "0" | "false" | "no" | "off") {
                return Self { enabled: false };
            }
        }
        if let Ok(raw) = fs::read_to_string(root.join(".orbit").join("settings.json"))
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
            && let Some(flag) = val
                .get("tui")
                .and_then(|t| t.get("graphics"))
                .and_then(Value::as_bool)
        {
            return Self { enabled: flag };
        }
        Self { enabled: false }
    }
}

/// Detect supported terminal inline graphics protocol without blocking I/O.
/// Silently returns [`GraphicsProtocol::None`] when disabled, in ASCII mode, or unsupported.
pub fn detect_protocol(config: GraphicsConfig, ascii: bool) -> GraphicsProtocol {
    let kitty_window = std::env::var("KITTY_WINDOW_ID").ok();
    let ghostty_dir = std::env::var("GHOSTTY_RESOURCES_DIR").ok();
    let term = std::env::var("TERM").ok();
    let term_program = std::env::var("TERM_PROGRAM").ok();
    let in_tmux = std::env::var_os("TMUX").is_some();
    detect_protocol_from_env(
        config,
        ascii,
        kitty_window.as_deref(),
        ghostty_dir.as_deref(),
        term.as_deref(),
        term_program.as_deref(),
        in_tmux,
    )
}

pub fn detect_protocol_from_env(
    config: GraphicsConfig,
    ascii: bool,
    kitty_window_id: Option<&str>,
    ghostty_resources_dir: Option<&str>,
    term: Option<&str>,
    term_program: Option<&str>,
    in_tmux: bool,
) -> GraphicsProtocol {
    if !config.enabled || ascii || in_tmux {
        return GraphicsProtocol::None;
    }
    if kitty_window_id.is_some_and(|s| !s.trim().is_empty())
        || ghostty_resources_dir.is_some_and(|s| !s.trim().is_empty())
        || term.is_some_and(|t| t.to_ascii_lowercase().contains("kitty"))
        || term_program.is_some_and(|p| p.eq_ignore_ascii_case("ghostty"))
    {
        return GraphicsProtocol::Kitty;
    }
    if term_program
        .is_some_and(|p| p.eq_ignore_ascii_case("iTerm.app") || p.eq_ignore_ascii_case("WezTerm"))
    {
        return GraphicsProtocol::ITerm2;
    }
    GraphicsProtocol::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default_and_disabled_in_ascii() {
        let off = GraphicsConfig::default();
        assert!(!off.enabled);
        assert_eq!(
            detect_protocol_from_env(
                off,
                false,
                Some("1"),
                None,
                Some("xterm-kitty"),
                None,
                false
            ),
            GraphicsProtocol::None
        );

        let on = GraphicsConfig { enabled: true };
        assert_eq!(
            detect_protocol_from_env(on, true, Some("1"), None, Some("xterm-kitty"), None, false),
            GraphicsProtocol::None
        );
        assert_eq!(
            detect_protocol_from_env(on, false, Some("1"), None, Some("xterm-kitty"), None, true),
            GraphicsProtocol::None
        );
        assert_eq!(
            detect_protocol_from_env(on, false, Some("1"), None, None, None, false),
            GraphicsProtocol::Kitty
        );
        assert_eq!(
            detect_protocol_from_env(on, false, None, None, None, Some("iTerm.app"), false),
            GraphicsProtocol::ITerm2
        );
    }
}
