//! Global and per-repo settings, configuration loaders/savers, transport/ACP/live-display
//! resolvers, and declarative skill overrides (split out of `install.rs` in RFC 0006 PR 3).
//!
//! Re-exported as `orbit_core::install` for backwards compatibility.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::OrbitError;
use crate::root::{safe_relative_path, validate_canonical_root};
use crate::v5::now_board_timestamp;

#[derive(Debug, Clone)]
pub struct OrbitGlobalPaths {
    pub home_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub config_dir: PathBuf,
    pub share_dir: PathBuf,
    pub settings_file: PathBuf,
    pub repos_file: PathBuf,
    pub trust_file: PathBuf,
}

impl OrbitGlobalPaths {
    pub fn resolve(explicit_bin_dir: Option<&Path>) -> Self {
        let home_dir = std::env::var_os("ORBIT_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| PathBuf::from("."));

        let config_dir = std::env::var_os("ORBIT_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir.join(".config").join("orbit"));

        let bin_dir = explicit_bin_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home_dir.join(".local").join("bin"));

        let share_dir = config_dir.join("share");
        let settings_file = config_dir.join("settings.json");
        let repos_file = config_dir.join("repos.json");
        let trust_file = std::env::var_os("ORBIT_TRUST_FILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| config_dir.join("trust.json"));

        Self {
            home_dir,
            bin_dir,
            config_dir,
            share_dir,
            settings_file,
            repos_file,
            trust_file,
        }
    }

    pub fn installed_binary_path(&self) -> PathBuf {
        let name = if cfg!(windows) { "orbit.exe" } else { "orbit" };
        self.bin_dir.join(name)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpHarnessProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

impl AcpHarnessProfile {
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.thinking.is_none()
    }
}

/// Display preferences for the `Live` tab and `orbit acp logs`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveDisplayConfig {
    /// Maximum rendered lines retained in memory in the `Live` TUI tab (default `500`).
    pub history_lines: usize,
    /// Whether `[THOUGHT]` blocks are shown by default across all roles (default `true`).
    pub show_thoughts: bool,
}

pub const DEFAULT_LIVE_HISTORY_LINES: usize = 500;
pub const DEFAULT_LIVE_SHOW_THOUGHTS: bool = true;

impl Default for LiveDisplayConfig {
    fn default() -> Self {
        Self {
            history_lines: DEFAULT_LIVE_HISTORY_LINES,
            show_thoughts: DEFAULT_LIVE_SHOW_THOUGHTS,
        }
    }
}

/// Recommended default transport fallback priority (RFC 0004 §5.2):
/// `native_termd > herdr_pane > rex_block > tmux_pane > acp > external_card`.
pub const DEFAULT_TRANSPORT_FALLBACK_ORDER: [&str; 6] = [
    "native_termd",
    "herdr_pane",
    "rex_block",
    "tmux_pane",
    "acp",
    "external_card",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransportBackendOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
}

impl TransportBackendOverride {
    pub fn is_empty(&self) -> bool {
        self.enabled.is_none() && self.bin.is_none() && self.socket.is_none()
    }
}

/// Declarative wake transport configuration stored in `~/.config/orbit/settings.json`
/// and optionally overridden in `<root>/.orbit/settings.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransportSettingsV5 {
    /// Preferred default transport (`"auto"` or canonical transport name such as `"rex_block"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Ordered preference list consulted when `default == "auto"` (and by `orbit transport doctor`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_order: Vec<String>,
    /// Per-backend binary/socket/enabled overrides keyed by canonical transport name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub backends: BTreeMap<String, TransportBackendOverride>,
}

impl TransportSettingsV5 {
    pub fn is_empty(&self) -> bool {
        self.default.is_none() && self.fallback_order.is_empty() && self.backends.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EffectiveTransportSettings {
    pub default: String,
    pub default_source: String,
    pub fallback_order: Vec<String>,
    pub fallback_source: String,
    pub backends: BTreeMap<String, TransportBackendOverride>,
}

/// Normalize a transport preference (`"auto"` or any valid `TransportKind` alias).
pub fn normalize_transport_setting(raw: &str) -> Result<String, OrbitError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed == "auto" {
        return Ok("auto".to_string());
    }
    let kind = crate::v5::sessions::TransportKind::parse_str(&trimmed)?;
    Ok(kind.as_str().to_string())
}

/// Normalize and deduplicate a fallback priority list (rejects `"auto"`).
pub fn normalize_transport_fallback_order(raw: &[String]) -> Result<Vec<String>, OrbitError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in raw {
        for part in item.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.eq_ignore_ascii_case("auto") {
                return Err(OrbitError::invalid(
                    "fallback_order cannot contain 'auto'; list concrete backends such as native_termd,herdr_pane,rex_block,tmux_pane,acp,external_card",
                ));
            }
            let kind = crate::v5::sessions::TransportKind::parse_str(trimmed)?;
            let canon = kind.as_str().to_string();
            if seen.insert(canon.clone()) {
                out.push(canon);
            }
        }
    }
    if out.is_empty() {
        return Err(OrbitError::invalid(
            "fallback_order must include at least one valid transport backend",
        ));
    }
    Ok(out)
}

pub const DEFAULT_TUI_TERMINAL_PREFIX: &str = "ctrl+]";
pub const DEFAULT_TUI_NARROW_AUTO_COLLAPSE_COLS: u16 = 90;
pub const MIN_TUI_NARROW_AUTO_COLLAPSE_COLS: u16 = 40;
pub const MAX_TUI_NARROW_AUTO_COLLAPSE_COLS: u16 = 240;
pub const DEFAULT_TERMD_COLS: u16 = 160;
pub const DEFAULT_TERMD_ROWS: u16 = 48;
pub const GLOBAL_SETTINGS_EXAMPLE_FILENAME: &str = "settings.example.jsonc";

/// Strip JSONC comments (`// ...`, `/* ... */`) and trailing commas outside JSON string literals
/// while preserving line breaks so `serde_json` error line numbers remain accurate.
pub fn strip_jsonc(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut no_comments = Vec::with_capacity(len);
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    while i < len {
        let b = bytes[i];
        if in_string {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i < len {
                if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                if bytes[i] == b'\n' {
                    no_comments.push(b'\n');
                }
                i += 1;
            }
            continue;
        }
        no_comments.push(b);
        i += 1;
    }

    // Second pass: remove trailing commas directly preceding `}` or `]` outside strings.
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0usize;
    let n = no_comments.len();
    in_string = false;
    escaped = false;
    while j < n {
        let b = no_comments[j];
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < n && matches!(no_comments[k], b' ' | b'\t' | b'\r' | b'\n') {
                k += 1;
            }
            if k < n && matches!(no_comments[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

/// Deserialize a JSON or JSONC (`//`, `/* */`, trailing commas) UTF-8 string.
pub fn parse_jsonc_str<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, serde_json::Error> {
    let stripped = strip_jsonc(raw);
    serde_json::from_str(&stripped)
}

/// Deserialize a JSON or JSONC byte slice.
pub fn parse_jsonc_slice<T: serde::de::DeserializeOwned>(
    raw: &[u8],
) -> Result<T, serde_json::Error> {
    match std::str::from_utf8(raw) {
        Ok(s) => parse_jsonc_str(s),
        Err(_) => serde_json::from_slice(raw),
    }
}

/// User-customizable high-frequency TUI keybindings (stored under `tui.keybindings`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TuiKeybindingsV5 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle_sidebar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_seat: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle_logs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_palette: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_4: Option<String>,
}

impl TuiKeybindingsV5 {
    pub fn is_empty(&self) -> bool {
        self.terminal_prefix.is_none()
            && self.toggle_sidebar.is_none()
            && self.spawn_seat.is_none()
            && self.new_task.is_none()
            && self.focus_terminal.is_none()
            && self.exit_terminal.is_none()
            && self.cycle_theme.is_none()
            && self.open_diff.is_none()
            && self.open_help.is_none()
            && self.toggle_logs.is_none()
            && self.command_palette.is_none()
            && self.tab_1.is_none()
            && self.tab_2.is_none()
            && self.tab_3.is_none()
            && self.tab_4.is_none()
    }

    pub fn merge_from(&mut self, over: &Self) {
        macro_rules! merge_opt {
            ($field:ident) => {
                if let Some(val) = over
                    .$field
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.$field = Some(val.to_string());
                }
            };
        }
        merge_opt!(terminal_prefix);
        merge_opt!(toggle_sidebar);
        merge_opt!(spawn_seat);
        merge_opt!(new_task);
        merge_opt!(focus_terminal);
        merge_opt!(exit_terminal);
        merge_opt!(cycle_theme);
        merge_opt!(open_diff);
        merge_opt!(open_help);
        merge_opt!(toggle_logs);
        merge_opt!(command_palette);
        merge_opt!(tab_1);
        merge_opt!(tab_2);
        merge_opt!(tab_3);
        merge_opt!(tab_4);
    }
}

/// Terminal cockpit TUI preferences (stored under `"tui"` in global/repo `settings.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TuiSettingsV5 {
    /// Theme preset (`"obsidian"` | `"slate"` | `"light"` | `"terminal"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Border mode (`"auto"` | `"box"` | `"none"`). Accepts `"border_mode"` alias on read.
    #[serde(
        default,
        alias = "border_mode",
        skip_serializing_if = "Option::is_none"
    )]
    pub borders: Option<String>,
    /// Prefix key sequence used to toggle `Agents` terminal passthrough (default `"ctrl+]"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_prefix: Option<String>,
    /// Terminal width (columns) below which the sidebar auto-collapses across all tabs (default `90`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrow_auto_collapse_cols: Option<u16>,
    /// Whether clicking a live `native_termd` seat in `Board` enters `TERMINAL` mode directly (default `false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_click_enters_terminal: Option<bool>,
    /// Optional max lines retained in the `Agents` ACP transcript viewport (default `500`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_history_lines: Option<usize>,
    /// Optional toggle for showing `[THOUGHT]` blocks in `Agents` ACP streams (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_show_thoughts: Option<bool>,
    /// User-customizable TUI keybinding overrides.
    #[serde(default, skip_serializing_if = "TuiKeybindingsV5::is_empty")]
    pub keybindings: TuiKeybindingsV5,
}

impl TuiSettingsV5 {
    pub fn is_empty(&self) -> bool {
        self.theme.is_none()
            && self.borders.is_none()
            && self.terminal_prefix.is_none()
            && self.narrow_auto_collapse_cols.is_none()
            && self.board_click_enters_terminal.is_none()
            && self.live_history_lines.is_none()
            && self.live_show_thoughts.is_none()
            && self.keybindings.is_empty()
    }
}

/// Optional grouped `"general"` alias block supported on read in global `settings.json`
/// (falls back cleanly when flat top-level fields are omitted).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GeneralSettingsAlias {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harnesses: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_global_router: Option<bool>,
}

impl GeneralSettingsAlias {
    pub fn is_empty(&self) -> bool {
        self.language.is_none()
            && self.harnesses.is_empty()
            && self.skills.is_empty()
            && self.enable_global_router.is_none()
    }
}

/// Optional grouped `"hooks"` alias block supported on read in global `settings.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HooksSettingsAlias {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_agent_hooks: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_secs: Option<u64>,
}

impl HooksSettingsAlias {
    pub fn is_empty(&self) -> bool {
        self.enable_agent_hooks.is_none()
            && self.heartbeat_secs.is_none()
            && self.stale_secs.is_none()
    }
}

/// Native `termd` runtime defaults (stored under `"termd"` in global/repo `settings.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TermdSettingsV5 {
    /// Default headless PTY columns when no Size Leader is attached (default `160`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_cols: Option<u16>,
    /// Default headless PTY rows when no Size Leader is attached (default `48`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_rows: Option<u16>,
}

impl TermdSettingsV5 {
    pub fn is_empty(&self) -> bool {
        self.default_cols.is_none() && self.default_rows.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlobalSettingsV5 {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub orbit_version: String,
    #[serde(default)]
    pub harnesses: Vec<String>,
    /// Explicitly chosen ACP harnesses (e.g. `["antigravity", "pi"]`) scoped by `orbit acp doctor`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acp_harnesses: Vec<String>,
    /// Optional per-harness default ACP model & thinking profiles.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub acp_profiles: BTreeMap<String, AcpHarnessProfile>,
    /// Optional global wake transport defaults, fallback order, and per-backend overrides.
    #[serde(default, skip_serializing_if = "TransportSettingsV5::is_empty")]
    pub transport: TransportSettingsV5,
    /// Optional TUI terminal-view preferences (`theme`, `borders`, `terminal_prefix`, `keybindings`, etc.).
    #[serde(default, skip_serializing_if = "TuiSettingsV5::is_empty")]
    pub tui: TuiSettingsV5,
    /// Optional native `termd` runtime defaults (`default_cols`, `default_rows`).
    #[serde(default, skip_serializing_if = "TermdSettingsV5::is_empty")]
    pub termd: TermdSettingsV5,
    /// Optional legacy top-level theme alias (prefer `tui.theme`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Optional grouped `"general"` alias block (read fallback when top-level fields are omitted).
    #[serde(default, skip_serializing_if = "GeneralSettingsAlias::is_empty")]
    pub general: GeneralSettingsAlias,
    /// Optional grouped `"hooks"` alias block (read fallback for `enable_agent_hooks` & thresholds).
    #[serde(default, skip_serializing_if = "HooksSettingsAlias::is_empty")]
    pub hooks: HooksSettingsAlias,
    /// Optional max lines retained in the `Live` TUI viewport (default `500`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_history_lines: Option<usize>,
    /// Optional toggle for showing `[THOUGHT]` blocks across roles in `Live` / `acp logs` (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_show_thoughts: Option<bool>,
    /// Optional preferred UI/guide language (`"en"` or `"zh"`, default `"en"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Global default wake execution mode for new tasks (`auto-wake` / `always_on` by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_execution_mode: Option<crate::v5::schema::ExecutionMode>,
    /// Explicit human consent to auto-start `orbitd` when launching `orbit tui` (default `None` / ask).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_auto_start: Option<bool>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub enable_tui_popup: bool,
    #[serde(default)]
    pub enable_global_router: bool,
    /// Install non-destructive agent hook/extension adapters during `orbit install` / `orbit update`
    /// (default `true`; opt out with `--no-hooks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_agent_hooks: Option<bool>,
    #[serde(default)]
    pub updated_at: String,
}

fn default_schema_version() -> u32 {
    1
}

impl GlobalSettingsV5 {
    fn empty() -> Self {
        Self {
            schema_version: 1,
            orbit_version: env!("CARGO_PKG_VERSION").to_string(),
            harnesses: Vec::new(),
            acp_harnesses: Vec::new(),
            acp_profiles: BTreeMap::new(),
            transport: TransportSettingsV5::default(),
            tui: TuiSettingsV5::default(),
            termd: TermdSettingsV5::default(),
            theme: None,
            general: GeneralSettingsAlias::default(),
            hooks: HooksSettingsAlias::default(),
            live_history_lines: None,
            live_show_thoughts: None,
            language: None,
            default_execution_mode: None,
            daemon_auto_start: None,
            skills: Vec::new(),
            enable_tui_popup: false,
            enable_global_router: false,
            enable_agent_hooks: None,
            updated_at: now_board_timestamp(),
        }
    }

    pub fn effective_language(&self) -> Option<&str> {
        self.language
            .as_deref()
            .or(self.general.language.as_deref())
    }

    pub fn effective_harnesses(&self) -> &[String] {
        if !self.harnesses.is_empty() {
            &self.harnesses
        } else {
            &self.general.harnesses
        }
    }

    pub fn effective_skills(&self) -> &[String] {
        if !self.skills.is_empty() {
            &self.skills
        } else {
            &self.general.skills
        }
    }

    pub fn effective_enable_global_router(&self) -> bool {
        self.enable_global_router || self.general.enable_global_router.unwrap_or(false)
    }

    pub fn effective_enable_agent_hooks(&self) -> Option<bool> {
        self.enable_agent_hooks.or(self.hooks.enable_agent_hooks)
    }
}

/// Effective startup policy for `orbitd` when opening `orbit tui` in an initialized workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonStartupPolicy {
    /// Prompt the user via the `orbitd Health Check` modal (default; never starts without consent).
    Ask,
    /// User previously consented to always start `orbitd` automatically.
    Always,
    /// User opted out of startup prompts for this project.
    Never,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegisteredRepo {
    pub root: String,
    pub harnesses: Vec<String>,
    pub vendored: bool,
    pub initialized_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReposRegistryV5 {
    pub schema_version: u32,
    #[serde(default)]
    pub repos: Vec<RegisteredRepo>,
}

impl Default for ReposRegistryV5 {
    fn default() -> Self {
        Self {
            schema_version: 1,
            repos: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoSettingsV5 {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Declarative overrides relative to global skills, e.g. `["-dream-reflect", "+fork-task"]`.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Optional repo-local ACP harness override (takes precedence over global `acp_harnesses`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acp_harnesses: Vec<String>,
    /// Optional repo-local per-harness ACP model & thinking overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub acp_profiles: BTreeMap<String, AcpHarnessProfile>,
    /// Optional repo-local wake transport overrides (takes precedence over global `transport`).
    #[serde(default, skip_serializing_if = "TransportSettingsV5::is_empty")]
    pub transport: TransportSettingsV5,
    /// Optional repo-local TUI preferences override.
    #[serde(default, skip_serializing_if = "TuiSettingsV5::is_empty")]
    pub tui: TuiSettingsV5,
    /// Optional repo-local native `termd` defaults override.
    #[serde(default, skip_serializing_if = "TermdSettingsV5::is_empty")]
    pub termd: TermdSettingsV5,
    /// Optional legacy top-level theme alias (prefer `tui.theme`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Optional repo-local `Live` history line cap override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_history_lines: Option<usize>,
    /// Optional repo-local `[THOUGHT]` visibility override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_show_thoughts: Option<bool>,
    /// Optional repo-local UI/guide language override (`"en"` or `"zh"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Optional repo-local default wake execution mode override (`auto-wake` / `manual`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_execution_mode: Option<crate::v5::schema::ExecutionMode>,
    /// Optional per-project `orbitd` startup prompt policy (`"ask"` | `"always"` | `"never"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_prompt: Option<String>,
    #[serde(default = "default_true")]
    pub autoload: bool,
}

impl Default for RepoSettingsV5 {
    fn default() -> Self {
        Self {
            schema_version: 1,
            skills: Vec::new(),
            acp_harnesses: Vec::new(),
            acp_profiles: BTreeMap::new(),
            transport: TransportSettingsV5::default(),
            tui: TuiSettingsV5::default(),
            termd: TermdSettingsV5::default(),
            theme: None,
            live_history_lines: None,
            live_show_thoughts: None,
            language: None,
            default_execution_mode: None,
            daemon_prompt: None,
            autoload: true,
        }
    }
}

/// Resolve default wake execution mode for new tasks and startup checks:
/// repo `.orbit/settings.json` -> global `~/.config/orbit/settings.json` -> `AlwaysOn` (`auto-wake`).
pub fn resolve_default_execution_mode(root: Option<&Path>) -> crate::v5::schema::ExecutionMode {
    if let Some(root) = root
        && let Some(repo) = load_repo_settings(root)
        && let Some(mode) = repo.default_execution_mode
    {
        return mode;
    }
    if let Some(global) = load_global_settings()
        && let Some(mode) = global.default_execution_mode
    {
        return mode;
    }
    crate::v5::schema::ExecutionMode::default()
}

/// Resolve the `orbitd` startup policy for `root`:
/// per-repo `daemon_prompt` (`"never"` / `"always"` / `"ask"`) -> global `daemon_auto_start` -> `Ask`.
pub fn resolve_daemon_startup_policy(root: &Path) -> DaemonStartupPolicy {
    if let Some(repo) = load_repo_settings(root)
        && let Some(raw) = repo.daemon_prompt.as_deref()
    {
        match raw.trim().to_ascii_lowercase().as_str() {
            "never" | "off" | "false" | "no" => return DaemonStartupPolicy::Never,
            "always" | "auto" | "true" | "yes" => return DaemonStartupPolicy::Always,
            "ask" | "prompt" => return DaemonStartupPolicy::Ask,
            _ => {}
        }
    }
    if let Some(global) = load_global_settings()
        && global.daemon_auto_start == Some(true)
    {
        return DaemonStartupPolicy::Always;
    }
    DaemonStartupPolicy::Ask
}

/// Persist explicit global consent to auto-start `orbitd` when launching `orbit tui`.
pub fn save_global_daemon_auto_start(always: bool) -> Result<PathBuf, OrbitError> {
    let paths = OrbitGlobalPaths::resolve(None);
    let mut settings = load_global_settings().unwrap_or_else(GlobalSettingsV5::empty);
    settings.daemon_auto_start = Some(always);
    settings.updated_at = now_board_timestamp();
    write_atomic_json(&paths.settings_file, &settings)?;
    Ok(paths.settings_file)
}

/// Persist per-project `orbitd` startup prompt preference (`"ask"` | `"always"` | `"never"`)
/// into `<root>/.orbit/settings.json`.
pub fn save_repo_daemon_prompt(root: &Path, policy: &str) -> Result<PathBuf, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let path = safe_relative_path(&canonical, ".orbit/settings.json", true)?;
    let mut settings = load_repo_settings(&canonical).unwrap_or_default();
    let norm = match policy.trim().to_ascii_lowercase().as_str() {
        "never" | "off" | "false" | "no" => "never",
        "always" | "auto" | "true" | "yes" => "always",
        "ask" | "prompt" => "ask",
        other => {
            return Err(OrbitError::invalid(format!(
                "unsupported daemon_prompt '{other}'; expected ask, always, or never"
            )));
        }
    };
    settings.daemon_prompt = Some(norm.to_string());
    write_atomic_json(&path, &settings)?;
    Ok(path)
}

/// Normalize UI/guide language code (`en` or `zh`).
pub fn normalize_language(raw: &str) -> Result<String, OrbitError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "en" | "en-us" | "en_us" | "english" => Ok("en".to_string()),
        "zh" | "zh-cn" | "zh_cn" | "zh-hans" | "chinese" | "中文" => Ok("zh".to_string()),
        other => Err(OrbitError::invalid(format!(
            "unsupported language '{other}'; expected en or zh"
        ))),
    }
}

/// Parse a POSIX/BCP-47 system locale (e.g. `zh_CN.UTF-8`, `zh-Hans`, `en_US.UTF-8`)
/// into a supported UI language. Returns `None` for `C`, `POSIX`, empty, or unsupported locales.
fn locale_to_language(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let base = trimmed.split(['.', '@']).next().unwrap_or("").trim();
    if base.is_empty() {
        return None;
    }
    let lower = base.to_ascii_lowercase();
    if lower == "c" || lower == "posix" || lower.starts_with("c_") || lower.starts_with("posix_") {
        return None;
    }
    match lower.split(['_', '-']).next().unwrap_or("") {
        "zh" => Some("zh"),
        _ => Some("en"),
    }
}

fn detect_system_language_from(
    lc_all: Option<&str>,
    lc_messages: Option<&str>,
    lang: Option<&str>,
) -> Option<&'static str> {
    [lc_all, lc_messages, lang]
        .into_iter()
        .flatten()
        .find_map(locale_to_language)
}

#[cfg(windows)]
fn windows_user_default_locale_name() -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(lplocale: *mut u16, cchlocale: i32) -> i32;
    }
    // LOCALE_NAME_MAX_LENGTH is 85 on Windows.
    let mut buf = [0u16; 85];
    // SAFETY: `buf` is writable for its full length and the API writes at most that many UTF-16 units.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 || len as usize > buf.len() {
        return None;
    }
    let len = len as usize;
    let slice = if buf[len - 1] == 0 {
        &buf[..len - 1]
    } else {
        &buf[..len]
    };
    Some(String::from_utf16_lossy(slice))
}

/// Detect the operating-system UI language: `"zh"` for Chinese (`zh*`) locales, `"en"` otherwise.
///
/// Checks `LC_ALL`, `LC_MESSAGES`, and `LANG` (ignoring `C` / `POSIX`), then on Windows falls back
/// to `kernel32!GetUserDefaultLocaleName` when the locale environment variables are absent.
pub fn detect_system_language() -> &'static str {
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_messages = std::env::var("LC_MESSAGES").ok();
    let lang = std::env::var("LANG").ok();
    if let Some(detected) =
        detect_system_language_from(lc_all.as_deref(), lc_messages.as_deref(), lang.as_deref())
    {
        return detected;
    }
    #[cfg(windows)]
    if let Some(locale) = windows_user_default_locale_name()
        && let Some(detected) = locale_to_language(&locale)
    {
        return detected;
    }
    "en"
}

/// Resolve default language for initial interactive setup (`orbit install --global`):
/// `ORBIT_LANG` env -> global `settings.json` -> OS system locale (`detect_system_language()`).
pub fn resolve_install_default_language() -> String {
    if let Ok(env_val) = std::env::var("ORBIT_LANG")
        && let Ok(norm) = normalize_language(&env_val)
    {
        return norm;
    }
    if let Some(global) = load_global_settings()
        && let Some(lang) = global.effective_language()
        && let Ok(norm) = normalize_language(lang)
    {
        return norm;
    }
    detect_system_language().to_string()
}

/// Resolve active UI/guide language:
/// `ORBIT_LANG` env -> repo `settings.json` -> global `settings.json` -> `"en"`.
///
/// Initial language auto-detection from the OS locale runs in `resolve_install_default_language()`
/// during `orbit install --global` (which persists the user's chosen language to `settings.json`).
pub fn resolve_ui_language(root: Option<&Path>) -> String {
    if let Ok(env_val) = std::env::var("ORBIT_LANG")
        && let Ok(norm) = normalize_language(&env_val)
    {
        return norm;
    }
    if let Some(root) = root
        && let Some(repo) = load_repo_settings(root)
        && let Some(lang) = repo.language.as_deref()
        && let Ok(norm) = normalize_language(lang)
    {
        return norm;
    }
    if let Some(global) = load_global_settings()
        && let Some(lang) = global.effective_language()
        && let Ok(norm) = normalize_language(lang)
    {
        return norm;
    }
    "en".to_string()
}

/// Load global Orbit settings from `~/.config/orbit/settings.json` (respecting `ORBIT_CONFIG_DIR`).
/// Supports both plain JSON and JSONC (`//`, `/* */` comments and trailing commas).
pub fn load_global_settings() -> Option<GlobalSettingsV5> {
    let paths = OrbitGlobalPaths::resolve(None);
    let raw = fs::read(&paths.settings_file).ok()?;
    parse_jsonc_slice(&raw).ok()
}

/// Strictly load global settings: returns `Ok(None)` only when the file does not exist,
/// failing closed on malformed JSON/JSONC so mutators never wipe a user's hand-edited config.
pub fn load_global_settings_strict() -> Result<Option<GlobalSettingsV5>, OrbitError> {
    let paths = OrbitGlobalPaths::resolve(None);
    match fs::read(&paths.settings_file) {
        Ok(raw) => parse_jsonc_slice(&raw).map(Some).map_err(|e| {
            OrbitError::invalid(format!(
                "malformed global settings JSON at {}: {e}",
                paths.settings_file.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Strictly load repo settings: returns `Ok(None)` only when `.orbit/settings.json` does not exist.
/// Uses `safe_relative_path` to reject symlink escapes outside the repository root.
pub fn load_repo_settings_strict(root: &Path) -> Result<Option<RepoSettingsV5>, OrbitError> {
    let canonical = validate_canonical_root(root)?;
    let path = safe_relative_path(&canonical, ".orbit/settings.json", false)?;
    match fs::read(&path) {
        Ok(raw) => parse_jsonc_slice(&raw).map(Some).map_err(|e| {
            OrbitError::invalid(format!(
                "malformed repo settings JSON at {}: {e}",
                path.display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Load repo-local Orbit settings from `<root>/.orbit/settings.json` (rejecting symlink escapes).
/// Supports both plain JSON and JSONC (`//`, `/* */` comments and trailing commas).
pub fn load_repo_settings(root: &Path) -> Option<RepoSettingsV5> {
    let canonical = validate_canonical_root(root).ok()?;
    let path = safe_relative_path(&canonical, ".orbit/settings.json", false).ok()?;
    let raw = fs::read(path).ok()?;
    parse_jsonc_slice(&raw).ok()
}

/// Resolve the configured `Agents` tab terminal passthrough prefix key
/// (`tui.keybindings.terminal_prefix` or `tui.terminal_prefix`; repo > global > `"ctrl+]"`).
pub fn resolve_tui_terminal_prefix(root: Option<&Path>) -> String {
    if let Some(r) = root
        && let Some(repo) = load_repo_settings(r)
        && let Some(prefix) = repo
            .tui
            .keybindings
            .terminal_prefix
            .as_deref()
            .or(repo.tui.terminal_prefix.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return prefix.to_string();
    }
    if let Some(global) = load_global_settings()
        && let Some(prefix) = global
            .tui
            .keybindings
            .terminal_prefix
            .as_deref()
            .or(global.tui.terminal_prefix.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return prefix.to_string();
    }
    DEFAULT_TUI_TERMINAL_PREFIX.to_string()
}

/// Resolve configured TUI theme name (repo `tui.theme`/`theme` > global `tui.theme`/`theme`).
pub fn resolve_tui_theme(root: Option<&Path>) -> Option<String> {
    if let Some(r) = root
        && let Some(repo) = load_repo_settings(r)
        && let Some(theme) = repo
            .tui
            .theme
            .as_deref()
            .or(repo.theme.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(theme.to_string());
    }
    if let Some(global) = load_global_settings()
        && let Some(theme) = global
            .tui
            .theme
            .as_deref()
            .or(global.theme.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(theme.to_string());
    }
    None
}

/// Resolve configured TUI border mode (repo `tui.borders` > global `tui.borders`).
pub fn resolve_tui_borders(root: Option<&Path>) -> Option<String> {
    if let Some(r) = root
        && let Some(repo) = load_repo_settings(r)
        && let Some(b) = repo
            .tui
            .borders
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(b.to_string());
    }
    if let Some(global) = load_global_settings()
        && let Some(b) = global
            .tui
            .borders
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(b.to_string());
    }
    None
}

/// Resolve narrow-terminal sidebar auto-collapse column threshold across all 4 TUI tabs
/// (repo > global > `90`, clamped to `40..=240`).
pub fn resolve_tui_narrow_auto_collapse_cols(root: Option<&Path>) -> u16 {
    let repo = root.and_then(load_repo_settings);
    let global = load_global_settings();
    repo.as_ref()
        .and_then(|r| r.tui.narrow_auto_collapse_cols)
        .or_else(|| {
            global
                .as_ref()
                .and_then(|g| g.tui.narrow_auto_collapse_cols)
        })
        .unwrap_or(DEFAULT_TUI_NARROW_AUTO_COLLAPSE_COLS)
        .clamp(
            MIN_TUI_NARROW_AUTO_COLLAPSE_COLS,
            MAX_TUI_NARROW_AUTO_COLLAPSE_COLS,
        )
}

/// Resolve whether clicking a live `native_termd` seat in `Board` enters `TERMINAL` mode directly
/// (repo > global > `false`).
pub fn resolve_tui_board_click_enters_terminal(root: Option<&Path>) -> bool {
    let repo = root.and_then(load_repo_settings);
    let global = load_global_settings();
    repo.as_ref()
        .and_then(|r| r.tui.board_click_enters_terminal)
        .or_else(|| {
            global
                .as_ref()
                .and_then(|g| g.tui.board_click_enters_terminal)
        })
        .unwrap_or(false)
}

/// Resolve merged `tui.keybindings` (global overlaid with repo per-field, syncing `tui.terminal_prefix`).
pub fn resolve_tui_keybindings(root: Option<&Path>) -> TuiKeybindingsV5 {
    let mut merged = TuiKeybindingsV5::default();
    if let Some(global) = load_global_settings() {
        if let Some(pfx) = global
            .tui
            .terminal_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            merged.terminal_prefix = Some(pfx.to_string());
        }
        merged.merge_from(&global.tui.keybindings);
    }
    if let Some(r) = root
        && let Some(repo) = load_repo_settings(r)
    {
        if let Some(pfx) = repo
            .tui
            .terminal_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            merged.terminal_prefix = Some(pfx.to_string());
        }
        merged.merge_from(&repo.tui.keybindings);
    }
    merged
}

/// Return the official richly commented, module-categorized global configuration template (JSONC).
///
/// Users can copy this file to `~/.config/orbit/settings.json` directly: Orbit's config loader
/// strips `//`, `/* */` comments and trailing commas automatically while remaining 100% compatible
/// with plain JSON.
pub fn render_global_settings_template() -> &'static str {
    r#"{
  // =========================================================================
  // Orbit Global Configuration Template (~/.config/orbit/settings.json)
  // Comments (// and /* */) and trailing commas are supported natively (JSONC).
  // Per-repo overrides live in <repo>/.orbit/settings.json (Note: executable
  // `bin` and `socket` paths are strictly global-only for security).
  // =========================================================================
  "schema_version": 1,

  // === General ===
  // Preferred UI/guide language: "en" or "zh" (overridden by ORBIT_LANG)
  "language": "en",
  // Installed coding-agent harnesses ("antigravity", "pi", "codex", "claude-code", "opencode")
  "harnesses": ["antigravity", "pi", "codex", "claude-code"],
  // Enabled global opt-in skills
  "skills": ["create-task", "bind-task", "fork-task", "task-cleaner"],
  // Default wake execution mode for new tasks: "always_on" (auto-wake) or "manual"
  "default_execution_mode": "always_on",
  // Optional global consent to auto-start orbitd on `orbit tui` launch (true/false; omit to ask)
  // "daemon_auto_start": true,
  // Install Orbit router block into global harness instructions
  "enable_global_router": false,
  // Enable tmux popup integration helpers
  "enable_tui_popup": false,

  // === Transport ===
  "transport": {
    // Preferred wake transport: "auto" | "native_termd" | "herdr_pane" | "rex_block" | "tmux_pane" | "acp" | "external_card"
    "default": "auto",
    // Ordered backend fallback when default is "auto"
    "fallback_order": [
      "native_termd",
      "herdr_pane",
      "rex_block",
      "tmux_pane",
      "acp",
      "external_card"
    ],
    // Per-backend toggles and global-only executable/socket overrides
    "backends": {
      "native_termd": {
        "enabled": true
        // "socket": "/tmp/orbit-termd.sock" // Global-only override (also ORBIT_TERMD_SOCKET)
      }
      // "tmux_pane":  { "enabled": true, "bin": "/usr/local/bin/tmux" },
      // "rex_block":  { "enabled": true, "bin": "/usr/local/bin/rex" },
      // "herdr_pane": { "enabled": true, "bin": "/usr/local/bin/herdr" }
    }
  },

  // === Native termd ===
  "termd": {
    // Default headless PTY dimensions when no TUI Size Leader is attached
    "default_cols": 160,
    "default_rows": 48
  },

  // === Hooks ===
  // Install non-destructive seat-status hooks during `orbit install` / `orbit update`
  // (Heartbeat/stale thresholds are tuned via env ORBIT_HOOK_HEARTBEAT_SECS / ORBIT_SEAT_STATUS_STALE_SECS)
  "enable_agent_hooks": true,

  // === TUI ===
  "tui": {
    // Theme preset: "obsidian" (default) | "slate" | "light" | "terminal"
    "theme": "obsidian",
    // Border style: "auto" (rounded) | "box" | "none"
    "borders": "auto",
    // Shorthand alias for tui.keybindings.terminal_prefix (set under keybindings below)
    // "terminal_prefix": "ctrl+]",
    // Auto-collapse sidebar across all 4 tabs when terminal width < N columns (40..240)
    "narrow_auto_collapse_cols": 90,
    // Click a live native_termd seat in Board -> enter TERMINAL mode directly (false = NAV mode)
    "board_click_enters_terminal": false,
    // Max lines retained in Agents ACP transcript ring buffer (50..10000)
    "live_history_lines": 500,
    // Show [THOUGHT] blocks in Agents ACP streams
    "live_show_thoughts": true,

    // User-customizable TUI keybindings (invalid or conflicting bindings fall back with a warning)
    "keybindings": {
      "terminal_prefix": "ctrl+]",
      "toggle_sidebar": "b",
      "spawn_seat": "n",
      "new_task": "N",
      "focus_terminal": "enter",
      "exit_terminal": "esc",
      "cycle_theme": "T",
      "open_diff": "d",
      "open_help": "?",
      "toggle_logs": "l",
      "command_palette": "ctrl+p",
      "tab_1": "1",
      "tab_2": "2",
      "tab_3": "3",
      "tab_4": "4"
    }
  },

  // === ACP ===
  // Optional explicit ACP harness list & per-harness model/thinking defaults
  // "acp_harnesses": ["pi", "codex"],
  "acp_profiles": {
    // "pi": { "model": "claude-sonnet-4-5", "thinking": "high" }
  }
}
"#
}

/// Resolve default headless `termd` PTY `(cols, rows)` (repo > global > `(160, 48)`),
/// clamped to safe bounds (`cols >= 20`, `rows >= 6`).
pub fn resolve_termd_default_size(root: Option<&Path>) -> (u16, u16) {
    let repo = root.and_then(load_repo_settings);
    let global = load_global_settings();
    let cols = repo
        .as_ref()
        .and_then(|r| r.termd.default_cols)
        .or_else(|| global.as_ref().and_then(|g| g.termd.default_cols))
        .unwrap_or(DEFAULT_TERMD_COLS)
        .max(20);
    let rows = repo
        .as_ref()
        .and_then(|r| r.termd.default_rows)
        .or_else(|| global.as_ref().and_then(|g| g.termd.default_rows))
        .unwrap_or(DEFAULT_TERMD_ROWS)
        .max(6);
    (cols, rows)
}

/// Resolve the active ACP harness list and its provenance scope:
/// 1. `<root>/.orbit/settings.json` -> `acp_harnesses` (`"repo_acp"`)
/// 2. `~/.config/orbit/settings.json` -> `acp_harnesses` (`"global_acp"`)
/// 3. `~/.config/orbit/settings.json` -> `harnesses` (`"global_harnesses"`)
/// 4. Otherwise empty (`"none"`).
pub fn resolve_configured_acp_harnesses(root: Option<&Path>) -> (Vec<String>, &'static str) {
    if let Some(root) = root
        && let Some(repo) = load_repo_settings(root)
        && !repo.acp_harnesses.is_empty()
    {
        return (repo.acp_harnesses, "repo_acp");
    }
    if let Some(global) = load_global_settings() {
        if !global.acp_harnesses.is_empty() {
            return (global.acp_harnesses, "global_acp");
        }
        if !global.harnesses.is_empty() {
            return (global.harnesses, "global_harnesses");
        }
    }
    (Vec::new(), "none")
}

/// Persist explicitly chosen `acp_harnesses` to `<root>/.orbit/settings.json` (when `repo_root` is
/// `Some`) or `~/.config/orbit/settings.json` (when `repo_root` is `None`), preserving all other
/// existing settings fields.
pub fn save_acp_harnesses(
    acp_harnesses: Vec<String>,
    repo_root: Option<&Path>,
) -> Result<PathBuf, OrbitError> {
    if let Some(root) = repo_root {
        let canonical = validate_canonical_root(root)?;
        let path = safe_relative_path(&canonical, ".orbit/settings.json", true)?;
        let mut settings = load_repo_settings(&canonical).unwrap_or_default();
        settings.acp_harnesses = acp_harnesses;
        write_atomic_json(&path, &settings)?;
        return Ok(path);
    }
    let paths = OrbitGlobalPaths::resolve(None);
    let mut settings = load_global_settings().unwrap_or_else(GlobalSettingsV5::empty);
    settings.acp_harnesses = acp_harnesses;
    settings.updated_at = now_board_timestamp();
    write_atomic_json(&paths.settings_file, &settings)?;
    Ok(paths.settings_file)
}

/// Resolve the merged ACP model/thinking profile for `harness` (repo overrides global per-field).
pub fn resolve_acp_profile(harness: &str, root: Option<&Path>) -> AcpHarnessProfile {
    let mut merged = load_global_settings()
        .and_then(|g| g.acp_profiles.get(harness).cloned())
        .unwrap_or_default();
    if let Some(root) = root
        && let Some(repo) = load_repo_settings(root)
        && let Some(over) = repo.acp_profiles.get(harness)
    {
        if over.model.is_some() {
            merged.model = over.model.clone();
        }
        if over.thinking.is_some() {
            merged.thinking = over.thinking.clone();
        }
    }
    merged
}

/// Resolve all configured ACP profiles merged across global + optional repo settings.
pub fn resolve_all_acp_profiles(root: Option<&Path>) -> BTreeMap<String, AcpHarnessProfile> {
    let mut merged = load_global_settings()
        .map(|g| g.acp_profiles)
        .unwrap_or_default();
    if let Some(root) = root
        && let Some(repo) = load_repo_settings(root)
    {
        for (k, over) in repo.acp_profiles {
            let entry = merged.entry(k).or_default();
            if over.model.is_some() {
                entry.model = over.model;
            }
            if over.thinking.is_some() {
                entry.thinking = over.thinking;
            }
        }
    }
    merged
}

/// Save or clear (`profile == None`) a per-harness ACP model/thinking profile in
/// `<root>/.orbit/settings.json` (`repo_root = Some`) or `~/.config/orbit/settings.json` (`None`).
pub fn save_acp_profile(
    harness: &str,
    profile: Option<AcpHarnessProfile>,
    repo_root: Option<&Path>,
) -> Result<PathBuf, OrbitError> {
    if let Some(root) = repo_root {
        let canonical = validate_canonical_root(root)?;
        let path = safe_relative_path(&canonical, ".orbit/settings.json", true)?;
        let mut settings = load_repo_settings(&canonical).unwrap_or_default();
        match profile {
            Some(p) if !p.is_empty() => {
                settings.acp_profiles.insert(harness.to_string(), p);
            }
            _ => {
                settings.acp_profiles.remove(harness);
            }
        }
        write_atomic_json(&path, &settings)?;
        return Ok(path);
    }
    let paths = OrbitGlobalPaths::resolve(None);
    let mut settings = load_global_settings().unwrap_or_else(GlobalSettingsV5::empty);
    match profile {
        Some(p) if !p.is_empty() => {
            settings.acp_profiles.insert(harness.to_string(), p);
        }
        _ => {
            settings.acp_profiles.remove(harness);
        }
    }
    settings.updated_at = now_board_timestamp();
    write_atomic_json(&paths.settings_file, &settings)?;
    Ok(paths.settings_file)
}

/// Resolve `Live` tab / `orbit acp logs` display config (env > repo > global > default).
pub fn resolve_live_display_config(root: Option<&Path>) -> LiveDisplayConfig {
    let mut cfg = LiveDisplayConfig::default();
    if let Some(g) = load_global_settings() {
        if let Some(n) = g.tui.live_history_lines.or(g.live_history_lines) {
            cfg.history_lines = n.clamp(50, 10_000);
        }
        if let Some(show) = g.tui.live_show_thoughts.or(g.live_show_thoughts) {
            cfg.show_thoughts = show;
        }
    }
    if let Some(root) = root
        && let Some(r) = load_repo_settings(root)
    {
        if let Some(n) = r.tui.live_history_lines.or(r.live_history_lines) {
            cfg.history_lines = n.clamp(50, 10_000);
        }
        if let Some(show) = r.tui.live_show_thoughts.or(r.live_show_thoughts) {
            cfg.show_thoughts = show;
        }
    }
    if let Ok(raw) = std::env::var("ORBIT_LIVE_HISTORY_LINES")
        && let Ok(n) = raw.trim().parse::<usize>()
    {
        cfg.history_lines = n.clamp(50, 10_000);
    }
    if let Ok(raw) = std::env::var("ORBIT_LIVE_SHOW_THOUGHTS") {
        let lower = raw.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "0" | "false" | "off" | "no") {
            cfg.show_thoughts = false;
        } else if matches!(lower.as_str(), "1" | "true" | "on" | "yes") {
            cfg.show_thoughts = true;
        }
    }
    cfg
}

/// Persist `live_history_lines` and/or `live_show_thoughts` into `<root>/.orbit/settings.json`
/// (`repo_root = Some`) or `~/.config/orbit/settings.json` (`None`).
pub fn save_live_display_config(
    history_lines: Option<Option<usize>>,
    show_thoughts: Option<Option<bool>>,
    repo_root: Option<&Path>,
) -> Result<PathBuf, OrbitError> {
    if let Some(root) = repo_root {
        let canonical = validate_canonical_root(root)?;
        let path = safe_relative_path(&canonical, ".orbit/settings.json", true)?;
        let mut settings = load_repo_settings(&canonical).unwrap_or_default();
        if let Some(h) = history_lines {
            let clamped = h.map(|n| n.clamp(50, 10_000));
            settings.tui.live_history_lines = clamped;
            settings.live_history_lines = None;
        }
        if let Some(s) = show_thoughts {
            settings.tui.live_show_thoughts = s;
            settings.live_show_thoughts = None;
        }
        write_atomic_json(&path, &settings)?;
        return Ok(path);
    }
    let paths = OrbitGlobalPaths::resolve(None);
    let mut settings = load_global_settings().unwrap_or_else(GlobalSettingsV5::empty);
    if let Some(h) = history_lines {
        let clamped = h.map(|n| n.clamp(50, 10_000));
        settings.tui.live_history_lines = clamped;
        settings.live_history_lines = None;
    }
    if let Some(s) = show_thoughts {
        settings.tui.live_show_thoughts = s;
        settings.live_show_thoughts = None;
    }
    settings.updated_at = now_board_timestamp();
    write_atomic_json(&paths.settings_file, &settings)?;
    Ok(paths.settings_file)
}

/// Resolve effective wake transport settings with precedence:
/// `env (ORBIT_TRANSPORT / ORBIT_*_BIN / ORBIT_TERMD_SOCKET) > .orbit/settings.json > ~/.config/orbit/settings.json > defaults`.
///
/// Repo-level `backends.*.bin` / `backends.*.socket` are NEVER honored from `.orbit/settings.json`;
/// executable and socket paths are global-only (`~/.config/orbit/settings.json` or env vars).
pub fn resolve_effective_transport_settings(root: Option<&Path>) -> EffectiveTransportSettings {
    let global = load_global_settings().map(|g| g.transport);
    let repo = root.and_then(load_repo_settings).map(|r| r.transport);

    let (default, default_source) = if let Ok(env_val) = std::env::var("ORBIT_TRANSPORT")
        && let Ok(norm) = normalize_transport_setting(&env_val)
    {
        (norm, "env:ORBIT_TRANSPORT".to_string())
    } else if let Some(ref r) = repo
        && let Some(ref d) = r.default
        && let Ok(norm) = normalize_transport_setting(d)
    {
        (norm, "repo:.orbit/settings.json".to_string())
    } else if let Some(ref g) = global
        && let Some(ref d) = g.default
        && let Ok(norm) = normalize_transport_setting(d)
    {
        (norm, "global:~/.config/orbit/settings.json".to_string())
    } else {
        ("auto".to_string(), "default".to_string())
    };

    let (fallback_order, fallback_source) = if let Some(ref r) = repo
        && !r.fallback_order.is_empty()
        && let Ok(norm) = normalize_transport_fallback_order(&r.fallback_order)
    {
        (norm, "repo:.orbit/settings.json".to_string())
    } else if let Some(ref g) = global
        && !g.fallback_order.is_empty()
        && let Ok(norm) = normalize_transport_fallback_order(&g.fallback_order)
    {
        (norm, "global:~/.config/orbit/settings.json".to_string())
    } else {
        (
            DEFAULT_TRANSPORT_FALLBACK_ORDER
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            "default".to_string(),
        )
    };

    let mut backends: BTreeMap<String, TransportBackendOverride> = BTreeMap::new();
    // Security: backend executable/socket paths (`bin`, `socket`) are strictly global-only
    // (`~/.config/orbit/settings.json` or explicit `ORBIT_*` env vars). A repo-local
    // `.orbit/settings.json` may configure `default`, `fallback_order`, and `enabled`,
    // but can NEVER redirect local executables or sockets.
    let merge_map = |dst: &mut BTreeMap<String, TransportBackendOverride>,
                     src: &BTreeMap<String, TransportBackendOverride>,
                     allow_exec_paths: bool| {
        let mut entries: Vec<(&String, &TransportBackendOverride)> = src.iter().collect();
        // Apply alias keys (e.g. `termd`, `rpc`) before canonical keys so a freshly saved
        // canonical value always wins over a stale hand-edited alias.
        entries.sort_by_key(|(raw_key, _)| {
            crate::v5::sessions::TransportKind::parse_str(raw_key)
                .map(|k| k.as_str() == raw_key.trim())
                .unwrap_or(false)
        });
        for (raw_key, over) in entries {
            let key = crate::v5::sessions::TransportKind::parse_str(raw_key)
                .map(|k| k.as_str().to_string())
                .unwrap_or_else(|_| raw_key.trim().to_ascii_lowercase());
            let entry = dst.entry(key).or_default();
            if over.enabled.is_some() {
                entry.enabled = over.enabled;
            }
            if allow_exec_paths && over.bin.is_some() {
                entry.bin = over.bin.clone();
            }
            if allow_exec_paths && over.socket.is_some() {
                entry.socket = over.socket.clone();
            }
        }
    };
    if let Some(ref g) = global {
        merge_map(&mut backends, &g.backends, true);
    }
    if let Some(ref r) = repo {
        merge_map(&mut backends, &r.backends, false);
    }

    for (key, var) in [
        ("tmux_pane", "ORBIT_TMUX_BIN"),
        ("rex_block", "ORBIT_REX_BIN"),
        ("herdr_pane", "ORBIT_HERDR_BIN"),
    ] {
        if let Ok(val) = std::env::var(var)
            && !val.trim().is_empty()
        {
            backends.entry(key.to_string()).or_default().bin = Some(val.trim().to_string());
        }
    }
    if let Ok(sock) = std::env::var("ORBIT_TERMD_SOCKET")
        && !sock.trim().is_empty()
    {
        backends
            .entry("native_termd".to_string())
            .or_default()
            .socket = Some(sock.trim().to_string());
    }

    EffectiveTransportSettings {
        default,
        default_source,
        fallback_order,
        fallback_source,
        backends,
    }
}

/// Update `transport.default` in `<root>/.orbit/settings.json` (`repo_root = Some`) or
/// `~/.config/orbit/settings.json` (`repo_root = None`), preserving all other settings.
pub fn save_transport_default(
    default_transport: Option<String>,
    repo_root: Option<&Path>,
) -> Result<PathBuf, OrbitError> {
    let normalized = match default_transport {
        Some(raw) => Some(normalize_transport_setting(&raw)?),
        None => None,
    };
    if let Some(root) = repo_root {
        let canonical = validate_canonical_root(root)?;
        let path = safe_relative_path(&canonical, ".orbit/settings.json", true)?;
        let mut settings = load_repo_settings_strict(&canonical)?.unwrap_or_default();
        settings.transport.default = normalized;
        write_atomic_json(&path, &settings)?;
        return Ok(path);
    }
    let paths = OrbitGlobalPaths::resolve(None);
    let mut settings = load_global_settings_strict()?.unwrap_or_else(GlobalSettingsV5::empty);
    settings.transport.default = normalized;
    settings.updated_at = now_board_timestamp();
    write_atomic_json(&paths.settings_file, &settings)?;
    Ok(paths.settings_file)
}

/// Persist full `TransportSettingsV5` into `<root>/.orbit/settings.json` (`repo_root = Some`)
/// or `~/.config/orbit/settings.json` (`repo_root = None`), preserving all other fields.
pub fn save_transport_settings(
    mut transport: TransportSettingsV5,
    repo_root: Option<&Path>,
) -> Result<PathBuf, OrbitError> {
    // Canonicalize backend keys before persisting so alias keys never shadow canonical keys.
    let mut canonical_backends: BTreeMap<String, TransportBackendOverride> = BTreeMap::new();
    let mut entries: Vec<(String, TransportBackendOverride)> =
        transport.backends.into_iter().collect();
    entries.sort_by_key(|(raw_key, _)| {
        crate::v5::sessions::TransportKind::parse_str(raw_key)
            .map(|k| k.as_str() == raw_key.trim())
            .unwrap_or(false)
    });
    for (raw_key, over) in entries {
        let key = crate::v5::sessions::TransportKind::parse_str(&raw_key)
            .map(|k| k.as_str().to_string())
            .unwrap_or_else(|_| raw_key.trim().to_ascii_lowercase());
        let entry = canonical_backends.entry(key).or_default();
        if over.enabled.is_some() {
            entry.enabled = over.enabled;
        }
        if over.bin.is_some() {
            entry.bin = over.bin;
        }
        if over.socket.is_some() {
            entry.socket = over.socket;
        }
    }
    canonical_backends.retain(|_, v| !v.is_empty());
    transport.backends = canonical_backends;

    if let Some(root) = repo_root {
        let canonical = validate_canonical_root(root)?;
        let path = safe_relative_path(&canonical, ".orbit/settings.json", true)?;
        let mut settings = load_repo_settings_strict(&canonical)?.unwrap_or_default();
        settings.transport = transport;
        write_atomic_json(&path, &settings)?;
        return Ok(path);
    }
    let paths = OrbitGlobalPaths::resolve(None);
    let mut settings = load_global_settings_strict()?.unwrap_or_else(GlobalSettingsV5::empty);
    settings.transport = transport;
    settings.updated_at = now_board_timestamp();
    write_atomic_json(&paths.settings_file, &settings)?;
    Ok(paths.settings_file)
}

/// Resolve effective skill list by applying `.orbit/settings.json` overrides
/// (`-skill` removes, `+skill` or `skill` adds, `autoload: false` starts from empty unless explicitly added).
pub fn resolve_effective_skills(
    global_skills: &[String],
    repo_settings: &RepoSettingsV5,
) -> Vec<String> {
    let mut active: BTreeSet<String> = if repo_settings.autoload {
        global_skills.iter().cloned().collect()
    } else {
        BTreeSet::new()
    };
    for rule in &repo_settings.skills {
        let trimmed = rule.trim();
        if let Some(rem) = trimmed.strip_prefix('-') {
            active.remove(rem.trim());
        } else if let Some(add) = trimmed.strip_prefix('+') {
            let name = add.trim();
            if !name.is_empty() {
                active.insert(name.to_string());
            }
        } else if !trimmed.is_empty() {
            active.insert(trimmed.to_string());
        }
    }
    active.into_iter().collect()
}

pub fn write_atomic_json<T: Serialize>(path: &Path, value: &T) -> Result<(), OrbitError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| OrbitError::invalid(format!("serialize JSON: {e}")))?;
    write_atomic_str(path, &format!("{text}\n"))
}

pub fn write_atomic_str(path: &Path, content: &str) -> Result<(), OrbitError> {
    write_atomic_bytes(path, content.as_bytes())
}

pub fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), OrbitError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(OrbitError::invalid(format!(
            "refusing to overwrite symlink target {}",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("orbit-tmp");
    let tmp = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{name}.tmp.{}", std::process::id()));
    if let Ok(meta) = fs::symlink_metadata(&tmp)
        && meta.file_type().is_symlink()
    {
        return Err(OrbitError::invalid(format!(
            "refusing to write through symlink temp path {}",
            tmp.display()
        )));
    }
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_skill_overrides_and_normalizers() {
        let global = vec![
            "bind-task".to_string(),
            "dream-reflect".to_string(),
            "fork-task".to_string(),
        ];
        let overrides = RepoSettingsV5 {
            schema_version: 1,
            skills: vec![
                "-dream-reflect".to_string(),
                "+learn-from-target".to_string(),
            ],
            ..RepoSettingsV5::default()
        };
        let eff = resolve_effective_skills(&global, &overrides);
        assert_eq!(
            eff,
            vec![
                "bind-task".to_string(),
                "fork-task".to_string(),
                "learn-from-target".to_string()
            ]
        );
    }

    #[test]
    fn system_language_detection_parses_locales_and_env_precedence() {
        assert_eq!(locale_to_language("zh_CN.UTF-8"), Some("zh"));
        assert_eq!(locale_to_language("zh-Hans"), Some("zh"));
        assert_eq!(locale_to_language("zh_TW.Big5@euro"), Some("zh"));
        assert_eq!(locale_to_language("en_US.UTF-8"), Some("en"));
        assert_eq!(locale_to_language("C"), None);
        assert_eq!(locale_to_language("POSIX"), None);
        assert_eq!(locale_to_language("C.UTF-8"), None);
        assert_eq!(locale_to_language(""), None);
        assert_eq!(locale_to_language("   "), None);
        assert_eq!(locale_to_language("fr_FR.UTF-8"), Some("en"));

        assert_eq!(
            detect_system_language_from(Some("C"), Some("POSIX"), Some("zh_CN.UTF-8")),
            Some("zh")
        );
        assert_eq!(
            detect_system_language_from(
                Some("zh_CN.UTF-8"),
                Some("en_US.UTF-8"),
                Some("en_US.UTF-8")
            ),
            Some("zh")
        );
        assert_eq!(
            detect_system_language_from(Some("en_US.UTF-8"), None, Some("zh_CN.UTF-8")),
            Some("en")
        );
        assert_eq!(detect_system_language_from(None, None, None), None);
    }

    #[test]
    fn jsonc_stripper_preserves_string_urls_and_parses_global_template() {
        let raw = r#"{
          // single line comment with "quotes"
          "schema_version": 1,
          /* multi-line
             block comment */
          "transport": {
            "backends": {
              "native_termd": { "socket": "termd://not-a-comment/*ok*/" },
            },
          },
          "general": { "language": "zh", "harnesses": ["pi",], },
          "hooks": { "enable_agent_hooks": false, },
          "tui": {
            "theme": "slate",
            "border_mode": "none",
            "narrow_auto_collapse_cols": 84,
            "board_click_enters_terminal": true,
            "keybindings": { "toggle_sidebar": "g", },
          },
        }"#;
        let parsed: GlobalSettingsV5 = parse_jsonc_str(raw).expect("parse JSONC");
        assert_eq!(
            parsed
                .transport
                .backends
                .get("native_termd")
                .and_then(|b| b.socket.as_deref()),
            Some("termd://not-a-comment/*ok*/")
        );
        assert_eq!(parsed.effective_language(), Some("zh"));
        assert_eq!(parsed.effective_harnesses(), &["pi".to_string()]);
        assert_eq!(parsed.effective_enable_agent_hooks(), Some(false));
        assert_eq!(parsed.tui.theme.as_deref(), Some("slate"));
        assert_eq!(parsed.tui.borders.as_deref(), Some("none"));
        assert_eq!(parsed.tui.narrow_auto_collapse_cols, Some(84));
        assert_eq!(parsed.tui.board_click_enters_terminal, Some(true));
        assert_eq!(parsed.tui.keybindings.toggle_sidebar.as_deref(), Some("g"));

        // Official commented global template MUST always parse cleanly as GlobalSettingsV5
        // without duplicate active `tui.terminal_prefix` or unused hooks timing keys.
        let tpl_str = render_global_settings_template();
        assert!(!tpl_str.contains("\"heartbeat_secs\""));
        assert!(!tpl_str.contains("\"stale_secs\""));
        let tpl: GlobalSettingsV5 = parse_jsonc_str(tpl_str).expect("template must parse");
        assert_eq!(tpl.schema_version, 1);
        assert_eq!(tpl.tui.theme.as_deref(), Some("obsidian"));
        assert_eq!(tpl.tui.terminal_prefix, None);
        assert_eq!(
            tpl.tui.keybindings.terminal_prefix.as_deref(),
            Some("ctrl+]")
        );
        assert_eq!(tpl.tui.narrow_auto_collapse_cols, Some(90));
        assert_eq!(tpl.tui.board_click_enters_terminal, Some(false));
        assert_eq!(tpl.tui.keybindings.toggle_sidebar.as_deref(), Some("b"));
        assert_eq!(tpl.termd.default_cols, Some(160));
        assert_eq!(tpl.termd.default_rows, Some(48));

        // Saving/clearing live display config must update nested `tui.live_*` fields so template-
        // seeded configs never shadow `orbit acp config --live-history / --live-thoughts`.
        let td_raw = std::env::temp_dir().join(format!("orbit-live-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&td_raw);
        fs::create_dir_all(td_raw.join(".orbit")).expect("mkdir .orbit");
        let td = fs::canonicalize(&td_raw).expect("canonicalize tempdir");
        fs::write(
            td.join(".orbit/settings.json"),
            r#"{"schema_version":1,"tui":{"live_history_lines":500,"live_show_thoughts":true}}"#,
        )
        .expect("write repo settings");
        save_live_display_config(Some(Some(777)), Some(Some(false)), Some(&td))
            .expect("save live display config");
        let after = resolve_live_display_config(Some(&td));
        assert_eq!(after.history_lines, 777);
        assert!(!after.show_thoughts);
        save_live_display_config(Some(None), Some(None), Some(&td))
            .expect("clear live display config");
        let cleared = load_repo_settings(&td).expect("reload repo settings");
        assert_eq!(cleared.tui.live_history_lines, None);
        assert_eq!(cleared.tui.live_show_thoughts, None);
        assert_eq!(cleared.live_history_lines, None);
        assert_eq!(cleared.live_show_thoughts, None);
        let _ = fs::remove_dir_all(&td);
    }
}
