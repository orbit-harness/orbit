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
pub const DEFAULT_TERMD_COLS: u16 = 160;
pub const DEFAULT_TERMD_ROWS: u16 = 48;

/// Terminal-view TUI settings (stored under `"tui"` in global/repo `settings.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TuiSettingsV5 {
    /// Prefix key sequence used to toggle `Agents` terminal passthrough (default `"ctrl+]"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_prefix: Option<String>,
}

impl TuiSettingsV5 {
    pub fn is_empty(&self) -> bool {
        self.terminal_prefix.is_none()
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
    pub schema_version: u32,
    pub orbit_version: String,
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
    /// Optional TUI terminal-view preferences (`terminal_prefix`, etc.).
    #[serde(default, skip_serializing_if = "TuiSettingsV5::is_empty")]
    pub tui: TuiSettingsV5,
    /// Optional native `termd` runtime defaults (`default_cols`, `default_rows`).
    #[serde(default, skip_serializing_if = "TermdSettingsV5::is_empty")]
    pub termd: TermdSettingsV5,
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
    pub skills: Vec<String>,
    #[serde(default)]
    pub enable_tui_popup: bool,
    #[serde(default)]
    pub enable_global_router: bool,
    /// Install non-destructive agent hook/extension adapters during `orbit install` / `orbit update`
    /// (default `true`; opt out with `--no-hooks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_agent_hooks: Option<bool>,
    pub updated_at: String,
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
        && let Some(lang) = global.language.as_deref()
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
        && let Some(lang) = global.language.as_deref()
        && let Ok(norm) = normalize_language(lang)
    {
        return norm;
    }
    "en".to_string()
}

/// Load global Orbit settings from `~/.config/orbit/settings.json` (respecting `ORBIT_CONFIG_DIR`).
pub fn load_global_settings() -> Option<GlobalSettingsV5> {
    let paths = OrbitGlobalPaths::resolve(None);
    let raw = fs::read(&paths.settings_file).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Strictly load global settings: returns `Ok(None)` only when the file does not exist,
/// failing closed on malformed JSON so mutators never wipe a user's hand-edited config.
pub fn load_global_settings_strict() -> Result<Option<GlobalSettingsV5>, OrbitError> {
    let paths = OrbitGlobalPaths::resolve(None);
    match fs::read(&paths.settings_file) {
        Ok(raw) => serde_json::from_slice(&raw).map(Some).map_err(|e| {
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
        Ok(raw) => serde_json::from_slice(&raw).map(Some).map_err(|e| {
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
pub fn load_repo_settings(root: &Path) -> Option<RepoSettingsV5> {
    let canonical = validate_canonical_root(root).ok()?;
    let path = safe_relative_path(&canonical, ".orbit/settings.json", false).ok()?;
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Resolve the configured `Agents` tab terminal passthrough prefix key (repo > global > `"ctrl+]"`).
pub fn resolve_tui_terminal_prefix(root: Option<&Path>) -> String {
    if let Some(r) = root
        && let Some(repo) = load_repo_settings(r)
        && let Some(prefix) = repo
            .tui
            .terminal_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return prefix.to_string();
    }
    if let Some(global) = load_global_settings()
        && let Some(prefix) = global
            .tui
            .terminal_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return prefix.to_string();
    }
    DEFAULT_TUI_TERMINAL_PREFIX.to_string()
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
        if let Some(n) = g.live_history_lines {
            cfg.history_lines = n.clamp(50, 10_000);
        }
        if let Some(show) = g.live_show_thoughts {
            cfg.show_thoughts = show;
        }
    }
    if let Some(root) = root
        && let Some(r) = load_repo_settings(root)
    {
        if let Some(n) = r.live_history_lines {
            cfg.history_lines = n.clamp(50, 10_000);
        }
        if let Some(show) = r.live_show_thoughts {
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
            settings.live_history_lines = h.map(|n| n.clamp(50, 10_000));
        }
        if let Some(s) = show_thoughts {
            settings.live_show_thoughts = s;
        }
        write_atomic_json(&path, &settings)?;
        return Ok(path);
    }
    let paths = OrbitGlobalPaths::resolve(None);
    let mut settings = load_global_settings().unwrap_or_else(GlobalSettingsV5::empty);
    if let Some(h) = history_lines {
        settings.live_history_lines = h.map(|n| n.clamp(50, 10_000));
    }
    if let Some(s) = show_thoughts {
        settings.live_show_thoughts = s;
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
}
