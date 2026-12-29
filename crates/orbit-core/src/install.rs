//! Pure-Rust global install (`orbit install --global`), 1-second per-repo init
//! (`orbit init [--vendor]`), declarative `.orbit/settings.json` skill scoping,
//! and SHA-256 verified self-update (`orbit update --dry-run | --apply`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use crate::OrbitError;
use crate::bundle::{
    EMBEDDED_SHARE_FILES, EMBEDDED_VENDOR_TOOLS, GLOBAL_ROUTER_SNIPPET, LEGACY_SKILL_NAMES,
    ORBIT_TEMPLATE_MD, ROUTER_PROJECT_MD, SHARED_TEMPLATE_MD, SUPPORTED_HARNESSES,
    TASKS_INDEX_TEMPLATE_MD, TMUX_POPUP_SNIPPET, WORKFLOW_MD, find_skill, skills_for_profile,
};
use crate::root::{safe_relative_path, validate_canonical_root};
use crate::v4::reader::sha256_hex;
use crate::v5::now_board_timestamp;
use crate::v5::policy::TrustRegistry;

const ROUTER_START: &str = "<!-- orbit:router:start -->";
const ROUTER_END: &str = "<!-- orbit:router:end -->";
const GLOBAL_ROUTER_START: &str = "<!-- orbit:global-router:start -->";
const GLOBAL_ROUTER_END: &str = "<!-- orbit:global-router:end -->";
const EXCLUDE_START: &str = "# orbit:exclude:start";
const EXCLUDE_END: &str = "# orbit:exclude:end";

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

/// Auto-detect which supported harnesses exist in `home_dir`.
pub fn detect_harnesses(home_dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    if home_dir.join(".pi").exists() {
        found.push("pi".to_string());
    }
    if home_dir.join(".gemini").exists() || home_dir.join(".agents").exists() {
        found.push("antigravity".to_string());
    }
    if home_dir.join(".codex").exists() {
        found.push("codex".to_string());
    }
    if home_dir.join(".claude").exists() {
        found.push("claude-code".to_string());
    }
    if found.is_empty() {
        found.push("pi".to_string());
        found.push("antigravity".to_string());
    }
    found
}

pub fn normalize_harnesses(raw: &[String]) -> Result<Vec<String>, OrbitError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in raw {
        for part in item.split(',') {
            let norm = match part.trim().to_ascii_lowercase().as_str() {
                "" => continue,
                "pi" => "pi",
                "antigravity" | "agy" => "antigravity",
                "codex" => "codex",
                "claude-code" | "claude" => "claude-code",
                other => {
                    return Err(OrbitError::invalid(format!(
                        "unsupported harness '{other}'; expected one of: {}",
                        SUPPORTED_HARNESSES.join(", ")
                    )));
                }
            };
            if seen.insert(norm.to_string()) {
                out.push(norm.to_string());
            }
        }
    }
    Ok(out)
}

/// Migrate legacy saved skill names from older `settings.json` files during update/refresh:
/// - `bind-role` -> `create-task` + `bind-task`
/// - `update-orbit` / `task` -> dropped (superseded by `orbit update` and `create-task`/`bind-task`)
pub fn migrate_saved_skills(saved: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in saved {
        match item.trim() {
            "bind-role" => {
                for next in ["create-task", "bind-task"] {
                    if seen.insert(next.to_string()) {
                        out.push(next.to_string());
                    }
                }
            }
            "update-orbit" | "task" | "" => {}
            other if find_skill(other).is_some() => {
                if seen.insert(other.to_string()) {
                    out.push(other.to_string());
                }
            }
            _ => {}
        }
    }
    out
}

pub fn normalize_skills(raw: &[String]) -> Result<Vec<String>, OrbitError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in raw {
        for part in item.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            if find_skill(trimmed).is_none() {
                return Err(OrbitError::invalid(format!(
                    "unknown Orbit skill '{trimmed}'"
                )));
            }
            if seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        }
    }
    Ok(out)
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
            live_history_lines: None,
            live_show_thoughts: None,
            language: None,
            default_execution_mode: None,
            daemon_auto_start: None,
            skills: Vec::new(),
            enable_tui_popup: false,
            enable_global_router: false,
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

/// Resolve active UI/guide language: `ORBIT_LANG` env -> repo `settings.json` -> global `settings.json` -> `"en"`.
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

#[derive(Debug, Clone)]
pub struct InstallGlobalRequest {
    pub binary_source: Option<PathBuf>,
    pub bin_dir: Option<PathBuf>,
    pub harnesses: Vec<String>,
    pub skills: Vec<String>,
    pub enable_tui_popup: bool,
    pub enable_global_router: bool,
    /// When `true`, saves the chosen harnesses as default `acp_harnesses` in global `settings.json`.
    pub save_acp_harnesses: bool,
    /// Optional preferred UI/guide language (`"en"` or `"zh"`).
    pub language: Option<String>,
    /// Optional preferred default wake transport (`"auto"` or concrete backend name).
    pub default_transport: Option<String>,
    pub orbit_version: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallGlobalReport {
    pub dry_run: bool,
    pub home_dir: String,
    pub binary_path: String,
    pub config_dir: String,
    pub harnesses: Vec<String>,
    pub skills: Vec<String>,
    pub enable_tui_popup: bool,
    pub enable_global_router: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_transport: Option<String>,
    #[serde(default)]
    pub default_execution_mode: crate::v5::schema::ExecutionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux_popup_snippet: Option<String>,
    pub written_paths: Vec<String>,
}

pub fn install_global(req: InstallGlobalRequest) -> Result<InstallGlobalReport, OrbitError> {
    let paths = OrbitGlobalPaths::resolve(req.bin_dir.as_deref());
    let harnesses = if req.harnesses.is_empty() {
        detect_harnesses(&paths.home_dir)
    } else {
        normalize_harnesses(&req.harnesses)?
    };
    let skills = normalize_skills(&req.skills)?;
    let bin_dest = paths.installed_binary_path();
    let mut written_paths = Vec::new();

    if let Some(src) = req.binary_source.as_deref()
        && src.is_file()
    {
        if !req.dry_run {
            copy_binary_atomic(src, &bin_dest)?;
        }
        written_paths.push(bin_dest.display().to_string());
    }

    // 1. Global share files (WORKFLOW.md, templates, harnesses.json, manifest.json)
    for f in EMBEDDED_SHARE_FILES {
        let dest = paths.share_dir.join(f.rel_path);
        if !req.dry_run {
            write_atomic_str(&dest, f.content)?;
        }
        written_paths.push(dest.display().to_string());
    }

    // 2. Global skills per selected harness (deduplicating shared `~/.agents/skills`)
    let mut skill_roots: BTreeSet<PathBuf> = BTreeSet::new();
    for h in &harnesses {
        match h.as_str() {
            "pi" => {
                skill_roots.insert(paths.home_dir.join(".agents").join("skills"));
                skill_roots.insert(paths.home_dir.join(".pi").join("agent").join("skills"));
            }
            "antigravity" | "codex" => {
                skill_roots.insert(paths.home_dir.join(".agents").join("skills"));
            }
            "claude-code" => {
                skill_roots.insert(paths.home_dir.join(".claude").join("skills"));
            }
            _ => {}
        }
    }

    // Auto-clean deprecated legacy skill dirs (`task`, `bind-role`, `update-orbit`) & `~/.pi/agent/prompts/task.md`
    if !req.dry_run {
        for skill_root in &skill_roots {
            for legacy in LEGACY_SKILL_NAMES {
                let legacy_dir = skill_root.join(legacy);
                if legacy_dir.exists() {
                    let _ = fs::remove_dir_all(&legacy_dir);
                }
            }
        }
        let legacy_pi_prompt = paths
            .home_dir
            .join(".pi")
            .join("agent")
            .join("prompts")
            .join("task.md");
        if legacy_pi_prompt.is_file() {
            let _ = fs::remove_file(&legacy_pi_prompt);
        }
    }

    for skill_root in &skill_roots {
        for skill_name in &skills {
            if let Some(sk) = find_skill(skill_name) {
                let md_path = skill_root.join(sk.name).join("SKILL.md");
                let yaml_path = skill_root.join(sk.name).join("agents").join("openai.yaml");
                if !req.dry_run {
                    write_atomic_str(&md_path, sk.skill_md)?;
                    write_atomic_str(&yaml_path, sk.openai_yaml)?;
                }
                written_paths.push(md_path.display().to_string());
            }
        }
    }

    // 3. Optional global conditional router (~28 words, active only when ORBIT.md exists)
    if req.enable_global_router {
        let global_agents = paths.home_dir.join(".agents").join("AGENTS.md");
        if !req.dry_run {
            upsert_marked_block(
                &global_agents,
                GLOBAL_ROUTER_START,
                GLOBAL_ROUTER_END,
                GLOBAL_ROUTER_SNIPPET,
            )?;
        }
        written_paths.push(global_agents.display().to_string());
    }

    // 4. Optional tmux popup snippet saved under config dir
    let tmux_popup_snippet = if req.enable_tui_popup {
        let tmux_conf = paths.config_dir.join("tmux-popup.conf");
        if !req.dry_run {
            write_atomic_str(&tmux_conf, &format!("{TMUX_POPUP_SNIPPET}\n"))?;
        }
        written_paths.push(tmux_conf.display().to_string());
        Some(TMUX_POPUP_SNIPPET.to_string())
    } else {
        None
    };

    // 5. Initialize ~/.config/orbit/{settings.json,repos.json,trust.json} without wiping existing trust/repos
    let existing_global = load_global_settings();
    let acp_harnesses = if req.save_acp_harnesses {
        harnesses.clone()
    } else {
        existing_global
            .as_ref()
            .map(|g| g.acp_harnesses.clone())
            .unwrap_or_default()
    };
    let preserved_acp_profiles = existing_global
        .as_ref()
        .map(|g| g.acp_profiles.clone())
        .unwrap_or_default();
    let mut resolved_transport = existing_global
        .as_ref()
        .map(|g| g.transport.clone())
        .unwrap_or_default();
    if let Some(ref raw_tr) = req.default_transport {
        resolved_transport.default = Some(normalize_transport_setting(raw_tr)?);
    }
    let effective_default_transport = resolved_transport.default.clone();
    let preserved_live_history = existing_global.as_ref().and_then(|g| g.live_history_lines);
    let preserved_live_thoughts = existing_global.as_ref().and_then(|g| g.live_show_thoughts);
    let resolved_exec_mode = existing_global
        .as_ref()
        .and_then(|g| g.default_execution_mode)
        .unwrap_or_default();
    let preserved_daemon_auto_start = existing_global.as_ref().and_then(|g| g.daemon_auto_start);
    let resolved_lang = match req.language.as_deref() {
        Some(l) => Some(normalize_language(l)?),
        None => existing_global.and_then(|g| g.language),
    };
    let settings = GlobalSettingsV5 {
        schema_version: 1,
        orbit_version: req.orbit_version.clone(),
        harnesses: harnesses.clone(),
        acp_harnesses,
        acp_profiles: preserved_acp_profiles,
        transport: resolved_transport,
        live_history_lines: preserved_live_history,
        live_show_thoughts: preserved_live_thoughts,
        language: resolved_lang.clone(),
        default_execution_mode: Some(resolved_exec_mode),
        daemon_auto_start: preserved_daemon_auto_start,
        skills: skills.clone(),
        enable_tui_popup: req.enable_tui_popup,
        enable_global_router: req.enable_global_router,
        updated_at: now_board_timestamp(),
    };
    if !req.dry_run {
        write_atomic_json(&paths.settings_file, &settings)?;
        if !paths.repos_file.exists() {
            write_atomic_json(&paths.repos_file, &ReposRegistryV5::default())?;
        }
        if !paths.trust_file.exists() {
            write_atomic_json(&paths.trust_file, &TrustRegistry::default())?;
        }
    }
    written_paths.push(paths.settings_file.display().to_string());
    written_paths.push(paths.repos_file.display().to_string());
    written_paths.push(paths.trust_file.display().to_string());

    Ok(InstallGlobalReport {
        dry_run: req.dry_run,
        home_dir: paths.home_dir.display().to_string(),
        binary_path: bin_dest.display().to_string(),
        config_dir: paths.config_dir.display().to_string(),
        harnesses,
        skills,
        enable_tui_popup: req.enable_tui_popup,
        enable_global_router: req.enable_global_router,
        language: resolved_lang,
        default_transport: effective_default_transport,
        default_execution_mode: resolved_exec_mode,
        tmux_popup_snippet,
        written_paths,
    })
}

#[derive(Debug, Clone)]
pub struct InitRepoRequest {
    pub target_dir: PathBuf,
    pub harnesses: Vec<String>,
    pub profile: String,
    pub vendor: bool,
    pub force: bool,
    pub dry_run: bool,
    pub orbit_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitRepoReport {
    pub dry_run: bool,
    pub canonical_root: String,
    pub is_git_repo: bool,
    pub is_linked_worktree: bool,
    pub harnesses: Vec<String>,
    pub profile: String,
    pub vendored: bool,
    pub created_or_updated: Vec<String>,
    pub git_exclude_updated: bool,
}

/// Resolve canonical project root for `orbit init`:
/// - In a regular Git repo or linked `git worktree`: returns the main repo root (zero duplication in worktrees!).
/// - Outside Git: returns the canonicalized `target_dir` cleanly (non-Git fallback).
pub fn resolve_init_canonical_root(target_dir: &Path) -> Result<(PathBuf, bool, bool), OrbitError> {
    let start = validate_canonical_root(target_dir)?;
    let top_out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&start)
        .output();
    let Ok(top_out) = top_out else {
        return Ok((start, false, false));
    };
    if !top_out.status.success() {
        return Ok((start, false, false));
    }
    let toplevel = PathBuf::from(String::from_utf8_lossy(&top_out.stdout).trim());
    let common_out = Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(&start)
        .output()?;
    let git_dir_out = Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .current_dir(&start)
        .output()?;

    let common_raw = PathBuf::from(String::from_utf8_lossy(&common_out.stdout).trim());
    let common_abs = if common_raw.is_absolute() {
        common_raw
    } else {
        start.join(common_raw)
    };
    let common_canon = fs::canonicalize(&common_abs).unwrap_or(common_abs);

    let git_dir_raw = PathBuf::from(String::from_utf8_lossy(&git_dir_out.stdout).trim());
    let git_dir_abs = if git_dir_raw.is_absolute() {
        git_dir_raw
    } else {
        start.join(git_dir_raw)
    };
    let git_dir_canon = fs::canonicalize(&git_dir_abs).unwrap_or(git_dir_abs);

    let is_linked_worktree = common_canon != git_dir_canon;
    let canonical_root = if common_canon.file_name().and_then(|n| n.to_str()) == Some(".git") {
        common_canon
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or(toplevel)
    } else {
        toplevel
    };
    let canonical_root = fs::canonicalize(&canonical_root).unwrap_or(canonical_root);
    Ok((canonical_root, true, is_linked_worktree))
}

pub fn init_repo(req: InitRepoRequest) -> Result<InitRepoReport, OrbitError> {
    let (canonical_root, is_git_repo, is_linked_worktree) =
        resolve_init_canonical_root(&req.target_dir)?;
    let paths = OrbitGlobalPaths::resolve(None);
    let harnesses = if req.harnesses.is_empty() {
        if let Ok(raw) = fs::read(&paths.settings_file)
            && let Ok(gs) = serde_json::from_slice::<GlobalSettingsV5>(&raw)
            && !gs.harnesses.is_empty()
        {
            gs.harnesses
        } else {
            detect_harnesses(&paths.home_dir)
        }
    } else {
        normalize_harnesses(&req.harnesses)?
    };

    let mut created_or_updated = Vec::new();
    let now = now_board_timestamp();

    // 1. Data root files: ORBIT.md, .orbit/shared/README.md, .orbit/tasks/README.md, .orbit/WORKFLOW.md
    let orbit_md = canonical_root.join("ORBIT.md");
    if req.force || !orbit_md.exists() {
        let provenance = format!(
            "Orbit v{} via `orbit init` ({}) at {}; harness(es): {}; assets: ORBIT.md, AGENTS.md, .orbit/WORKFLOW.md, .orbit/shared/README.md, .orbit/tasks/README.md, .orbit/install-manifest.json",
            req.orbit_version,
            if req.vendor { "vendor" } else { "global" },
            now,
            if harnesses.is_empty() {
                "(none)".to_string()
            } else {
                harnesses.join(", ")
            }
        );
        let rendered = ORBIT_TEMPLATE_MD
            .replace("<canonical-root>", &canonical_root.display().to_string())
            .replace("<setup-provenance>", &provenance);
        if !req.dry_run {
            write_atomic_str(&orbit_md, &rendered)?;
        }
        created_or_updated.push("ORBIT.md".to_string());
    }

    let shared_md = canonical_root.join(".orbit/shared/README.md");
    if req.force || !shared_md.exists() {
        if !req.dry_run {
            write_atomic_str(&shared_md, SHARED_TEMPLATE_MD)?;
        }
        created_or_updated.push(".orbit/shared/README.md".to_string());
    }

    let tasks_md = canonical_root.join(".orbit/tasks/README.md");
    if req.force || !tasks_md.exists() {
        if !req.dry_run {
            write_atomic_str(&tasks_md, TASKS_INDEX_TEMPLATE_MD)?;
        }
        created_or_updated.push(".orbit/tasks/README.md".to_string());
    }

    let workflow_md = canonical_root.join(".orbit/WORKFLOW.md");
    if req.force || !workflow_md.exists() {
        if !req.dry_run {
            write_atomic_str(&workflow_md, WORKFLOW_MD)?;
        }
        created_or_updated.push(".orbit/WORKFLOW.md".to_string());
    }

    let repo_settings_path = canonical_root.join(".orbit/settings.json");
    if !repo_settings_path.exists() {
        if !req.dry_run {
            write_atomic_json(&repo_settings_path, &RepoSettingsV5::default())?;
        }
        created_or_updated.push(".orbit/settings.json".to_string());
    }

    // 2. Per-repo router blocks (preserving existing user prose in AGENTS.md / .claude/rules/orbit.md)
    let agents_md = canonical_root.join("AGENTS.md");
    if !req.dry_run {
        upsert_marked_block(&agents_md, ROUTER_START, ROUTER_END, ROUTER_PROJECT_MD)?;
    }
    created_or_updated.push("AGENTS.md".to_string());

    if harnesses.iter().any(|h| h == "claude-code") {
        let claude_rule = canonical_root.join(".claude/rules/orbit.md");
        if !req.dry_run {
            upsert_marked_block(&claude_rule, ROUTER_START, ROUTER_END, ROUTER_PROJECT_MD)?;
        }
        created_or_updated.push(".claude/rules/orbit.md".to_string());
    }

    // 3. Optional `--vendor` fallback bundling standalone Python `coord.py` + `coord_lib/`
    if req.vendor {
        for f in EMBEDDED_VENDOR_TOOLS {
            let dest = canonical_root.join(f.rel_path);
            if !req.dry_run {
                write_atomic_str(&dest, f.content)?;
                #[cfg(unix)]
                if f.rel_path.ends_with("coord.py") {
                    use std::os::unix::fs::PermissionsExt;
                    let mut perms = fs::metadata(&dest)?.permissions();
                    perms.set_mode(0o755);
                    fs::set_permissions(&dest, perms)?;
                }
            }
            created_or_updated.push(f.rel_path.to_string());
        }
    }

    // 4. Extended `.orbit/install-manifest.json`
    let manifest_path = canonical_root.join(".orbit/install-manifest.json");
    let manifest = json!({
        "schema_version": 3,
        "orbit_version": req.orbit_version,
        "install_method": if req.vendor { "vendor" } else { "global" },
        "profile": req.profile,
        "harnesses": harnesses,
        "skills": skills_for_profile(&req.profile),
        "updated_at": now,
    });
    if !req.dry_run {
        write_atomic_json(&manifest_path, &manifest)?;
    }
    created_or_updated.push(".orbit/install-manifest.json".to_string());

    // 5. Selective `.git/info/exclude` (never mutates tracked `.gitignore`)
    let mut git_exclude_updated = false;
    if is_git_repo {
        let exclude_path = canonical_root.join(".git/info/exclude");
        let block = "/.orbit/\n/ORBIT.md";
        if !req.dry_run {
            upsert_marked_block(&exclude_path, EXCLUDE_START, EXCLUDE_END, block)?;
        }
        git_exclude_updated = true;
        created_or_updated.push(".git/info/exclude".to_string());
    }

    // 6. Register canonical root in ~/.config/orbit/repos.json
    if !req.dry_run {
        let mut reg: ReposRegistryV5 = fs::read(&paths.repos_file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let root_str = canonical_root.display().to_string();
        reg.repos.retain(|r| r.root != root_str);
        reg.repos.push(RegisteredRepo {
            root: root_str,
            harnesses: harnesses.clone(),
            vendored: req.vendor,
            initialized_at: now,
        });
        reg.repos.sort_by(|a, b| a.root.cmp(&b.root));
        write_atomic_json(&paths.repos_file, &reg)?;
    }

    Ok(InitRepoReport {
        dry_run: req.dry_run,
        canonical_root: canonical_root.display().to_string(),
        is_git_repo,
        is_linked_worktree,
        harnesses,
        profile: req.profile,
        vendored: req.vendor,
        created_or_updated,
        git_exclude_updated,
    })
}

/// Verify `<sha256>  <filename>` entry in a `SHA256SUMS` manifest using pure-Rust SHA-256.
/// Fails closed with exit `3` (`code: "checksum_mismatch"`) on missing or mismatched hash!
pub fn verify_sha256sums(
    checksums_text: &str,
    filename: &str,
    file_bytes: &[u8],
) -> Result<String, OrbitError> {
    let expected = checksums_text
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let mut parts = trimmed.split_whitespace();
            let hash = parts.next()?.to_ascii_lowercase();
            let name = parts.next()?.trim_start_matches('*');
            Some((hash, name.to_string()))
        })
        .find(|(_, name)| name == filename || name.ends_with(&format!("/{filename}")))
        .map(|(h, _)| h);

    let Some(expected_hash) = expected else {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("checksum_missing"));
        details.insert("filename".to_string(), json!(filename));
        return Err(OrbitError::conflict(format!(
            "SHA256SUMS does not contain an entry for '{filename}'; refusing unverified update"
        ))
        .with_details(details));
    };

    let actual_hash = sha256_hex(file_bytes);
    if actual_hash != expected_hash {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("checksum_mismatch"));
        details.insert("filename".to_string(), json!(filename));
        details.insert("expected".to_string(), json!(expected_hash));
        details.insert("actual".to_string(), json!(actual_hash));
        return Err(OrbitError::conflict(format!(
            "SHA-256 checksum mismatch for '{filename}' (expected {expected_hash}, got {actual_hash}); aborting update"
        ))
        .with_details(details));
    }

    Ok(actual_hash)
}

/// Extract only `CHANGELOG.md` release sections strictly newer than `since_version`.
pub fn extract_changelog_delta(changelog: &str, since_version: &str) -> String {
    let needle = since_version.trim().trim_start_matches('v');
    let mut out = Vec::new();
    let mut started = false;
    for line in changelog.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let heading_ver = rest
                .trim()
                .trim_start_matches('[')
                .split([']', ' '])
                .next()
                .unwrap_or("")
                .trim_start_matches('v');
            if !needle.is_empty() && heading_ver == needle {
                break;
            }
            started = true;
        }
        if started {
            out.push(line);
        }
    }
    out.join("\n").trim().to_string()
}

#[derive(Debug, Clone)]
pub struct UpdateGlobalRequest {
    pub source_dir: PathBuf,
    pub checksums_path: Option<PathBuf>,
    pub changelog_path: Option<PathBuf>,
    pub bin_dir: Option<PathBuf>,
    pub binary_name: String,
    pub target_version: String,
    pub apply: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGlobalReport {
    pub applied: bool,
    pub previous_version: String,
    pub target_version: String,
    pub verified_sha256: String,
    pub binary_path: String,
    pub refreshed_skills: Vec<String>,
    pub changelog_delta: String,
}

pub fn update_global(req: UpdateGlobalRequest) -> Result<UpdateGlobalReport, OrbitError> {
    let paths = OrbitGlobalPaths::resolve(req.bin_dir.as_deref());
    let prev_settings: Option<GlobalSettingsV5> = fs::read(&paths.settings_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let previous_version = prev_settings
        .as_ref()
        .map(|s| s.orbit_version.clone())
        .unwrap_or_else(|| "0.0.0".to_string());

    let candidate_bin = req.source_dir.join(&req.binary_name);
    if !candidate_bin.is_file() {
        return Err(OrbitError::invalid(format!(
            "update binary '{}' not found in {}",
            req.binary_name,
            req.source_dir.display()
        )));
    }
    let checksums_path = req
        .checksums_path
        .unwrap_or_else(|| req.source_dir.join("SHA256SUMS"));
    let checksums_text = fs::read_to_string(&checksums_path).map_err(|e| {
        OrbitError::invalid(format!(
            "failed to read SHA256SUMS at {}: {e}",
            checksums_path.display()
        ))
    })?;
    let bin_bytes = fs::read(&candidate_bin)?;
    let verified_sha256 = verify_sha256sums(&checksums_text, &req.binary_name, &bin_bytes)?;

    let changelog_path = req
        .changelog_path
        .unwrap_or_else(|| req.source_dir.join("CHANGELOG.md"));
    let changelog_delta = if changelog_path.is_file() {
        let raw = fs::read_to_string(&changelog_path).unwrap_or_default();
        extract_changelog_delta(&raw, &previous_version)
    } else {
        String::new()
    };

    let harnesses = prev_settings
        .as_ref()
        .map(|s| s.harnesses.clone())
        .unwrap_or_else(|| detect_harnesses(&paths.home_dir));
    let skills = prev_settings
        .as_ref()
        .map(|s| migrate_saved_skills(&s.skills))
        .unwrap_or_else(|| skills_for_profile("core"));
    let enable_tui_popup = prev_settings.as_ref().is_some_and(|s| s.enable_tui_popup);
    let enable_global_router = prev_settings
        .as_ref()
        .is_some_and(|s| s.enable_global_router);
    let prev_lang = prev_settings.and_then(|s| s.language);

    let install_report = install_global(InstallGlobalRequest {
        binary_source: Some(candidate_bin),
        bin_dir: req.bin_dir,
        harnesses,
        skills: skills.clone(),
        enable_tui_popup,
        enable_global_router,
        save_acp_harnesses: false,
        language: prev_lang,
        default_transport: None,
        orbit_version: req.target_version.clone(),
        dry_run: !req.apply,
    })?;

    Ok(UpdateGlobalReport {
        applied: req.apply,
        previous_version,
        target_version: req.target_version,
        verified_sha256,
        binary_path: install_report.binary_path,
        refreshed_skills: skills,
        changelog_delta,
    })
}

#[derive(Debug, Clone)]
pub struct UninstallGlobalRequest {
    pub bin_dir: Option<PathBuf>,
    pub purge: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UninstallGlobalReport {
    pub dry_run: bool,
    pub purge: bool,
    pub home_dir: String,
    pub binary_path: String,
    pub config_dir: String,
    pub removed_paths: Vec<String>,
    pub updated_paths: Vec<String>,
    pub preserved_paths: Vec<String>,
}

/// Safe-by-default global uninstaller (`orbit uninstall [--purge] [--dry-run]`).
///
/// Always preserves user's own rules outside Orbit markers, non-Orbit skills,
/// project `.orbit/` boards, and (unless `--purge`) `~/.config/orbit/{settings,repos,trust}.json`.
pub fn uninstall_global(req: UninstallGlobalRequest) -> Result<UninstallGlobalReport, OrbitError> {
    let paths = OrbitGlobalPaths::resolve(req.bin_dir.as_deref());
    let bin_dest = paths.installed_binary_path();
    let cache_dir = std::env::var_os("ORBIT_CACHE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| paths.home_dir.join(".cache").join("orbit"));

    let mut removed_paths = Vec::new();
    let mut updated_paths = Vec::new();
    let mut preserved_paths = Vec::new();

    // 1. Remove installed Orbit binary.
    if bin_dest.exists() {
        if !req.dry_run {
            let _ = fs::remove_file(&bin_dest);
        }
        removed_paths.push(bin_dest.display().to_string());
    }

    // 2. Remove ONLY Orbit-owned global skills (EMBEDDED_SKILLS + legacy names) across harness dirs.
    let mut orbit_skill_names: Vec<&str> = LEGACY_SKILL_NAMES.to_vec();
    for sk in crate::bundle::EMBEDDED_SKILLS {
        orbit_skill_names.push(sk.name);
    }
    let skill_roots = [
        paths.home_dir.join(".agents").join("skills"),
        paths.home_dir.join(".pi").join("agent").join("skills"),
        paths.home_dir.join(".claude").join("skills"),
    ];
    for root in &skill_roots {
        for name in &orbit_skill_names {
            let skill_dir = root.join(name);
            if skill_dir.exists() {
                if !req.dry_run {
                    let _ = fs::remove_dir_all(&skill_dir);
                }
                removed_paths.push(skill_dir.display().to_string());
            }
        }
    }
    let pi_task_prompt = paths
        .home_dir
        .join(".pi")
        .join("agent")
        .join("prompts")
        .join("task.md");
    if pi_task_prompt.is_file() {
        if !req.dry_run {
            let _ = fs::remove_file(&pi_task_prompt);
        }
        removed_paths.push(pi_task_prompt.display().to_string());
    }

    // 3. Strip ONLY Orbit's global router marked block from `~/.agents/AGENTS.md`.
    let global_agents = paths.home_dir.join(".agents").join("AGENTS.md");
    if global_agents.is_file() {
        match remove_marked_block(
            &global_agents,
            GLOBAL_ROUTER_START,
            GLOBAL_ROUTER_END,
            req.dry_run,
        )? {
            MarkedRemoval::RemovedFile => {
                removed_paths.push(global_agents.display().to_string());
            }
            MarkedRemoval::UpdatedFile => {
                updated_paths.push(global_agents.display().to_string());
            }
            MarkedRemoval::Unchanged => {}
        }
    }

    // 4. Remove disposable local cache dir (`~/.cache/orbit`).
    if cache_dir.exists() {
        if !req.dry_run {
            let _ = fs::remove_dir_all(&cache_dir);
        }
        removed_paths.push(cache_dir.display().to_string());
    }

    // 5. Remove Orbit share assets & tmux snippet; preserve user config JSONs unless `--purge`.
    if req.purge {
        if paths.config_dir.exists() {
            if !req.dry_run {
                let _ = fs::remove_dir_all(&paths.config_dir);
            }
            removed_paths.push(paths.config_dir.display().to_string());
        }
        if paths.trust_file.exists() && !paths.trust_file.starts_with(&paths.config_dir) {
            if !req.dry_run {
                let _ = fs::remove_file(&paths.trust_file);
            }
            removed_paths.push(paths.trust_file.display().to_string());
        }
    } else {
        if paths.share_dir.exists() {
            if !req.dry_run {
                let _ = fs::remove_dir_all(&paths.share_dir);
            }
            removed_paths.push(paths.share_dir.display().to_string());
        }
        let tmux_conf = paths.config_dir.join("tmux-popup.conf");
        if tmux_conf.exists() {
            if !req.dry_run {
                let _ = fs::remove_file(&tmux_conf);
            }
            removed_paths.push(tmux_conf.display().to_string());
        }
        for keep in [&paths.settings_file, &paths.repos_file, &paths.trust_file] {
            if keep.exists() {
                preserved_paths.push(keep.display().to_string());
            }
        }
    }

    Ok(UninstallGlobalReport {
        dry_run: req.dry_run,
        purge: req.purge,
        home_dir: paths.home_dir.display().to_string(),
        binary_path: bin_dest.display().to_string(),
        config_dir: paths.config_dir.display().to_string(),
        removed_paths,
        updated_paths,
        preserved_paths,
    })
}

#[derive(Debug, Clone)]
pub struct UninstallRepoRequest {
    pub target_dir: PathBuf,
    pub purge_tasks: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UninstallRepoReport {
    pub dry_run: bool,
    pub purge_tasks: bool,
    pub canonical_root: String,
    pub removed_paths: Vec<String>,
    pub updated_paths: Vec<String>,
    pub preserved_paths: Vec<String>,
}

/// Remove Orbit repo scaffolding cleanly while preserving `.orbit/tasks/` and `ORBIT.md`
/// unless `purge_tasks` is explicitly enabled.
pub fn uninstall_repo(req: UninstallRepoRequest) -> Result<UninstallRepoReport, OrbitError> {
    let (canonical_root, is_git_repo, _) = resolve_init_canonical_root(&req.target_dir)?;
    let mut removed_paths = Vec::new();
    let mut updated_paths = Vec::new();
    let mut preserved_paths = Vec::new();

    // 1. Strip Orbit router block from AGENTS.md and .claude/rules/orbit.md.
    let agents_md = canonical_root.join("AGENTS.md");
    if agents_md.is_file() {
        match remove_marked_block(&agents_md, ROUTER_START, ROUTER_END, req.dry_run)? {
            MarkedRemoval::RemovedFile => removed_paths.push(agents_md.display().to_string()),
            MarkedRemoval::UpdatedFile => updated_paths.push(agents_md.display().to_string()),
            MarkedRemoval::Unchanged => {}
        }
    }
    let claude_rule = canonical_root
        .join(".claude")
        .join("rules")
        .join("orbit.md");
    if claude_rule.is_file() {
        match remove_marked_block(&claude_rule, ROUTER_START, ROUTER_END, req.dry_run)? {
            MarkedRemoval::RemovedFile => removed_paths.push(claude_rule.display().to_string()),
            MarkedRemoval::UpdatedFile => updated_paths.push(claude_rule.display().to_string()),
            MarkedRemoval::Unchanged => {}
        }
    }

    // 2. Strip `# orbit:exclude:start..end` from `.git/info/exclude`.
    if is_git_repo {
        let exclude = canonical_root.join(".git").join("info").join("exclude");
        if exclude.is_file() {
            match remove_marked_block(&exclude, EXCLUDE_START, EXCLUDE_END, req.dry_run)? {
                MarkedRemoval::RemovedFile => removed_paths.push(exclude.display().to_string()),
                MarkedRemoval::UpdatedFile => updated_paths.push(exclude.display().to_string()),
                MarkedRemoval::Unchanged => {}
            }
        }
    }

    // 3. Remove scaffolding files; keep `.orbit/tasks/` and `ORBIT.md` unless `purge_tasks`.
    let orbit_dir = canonical_root.join(".orbit");
    let orbit_md = canonical_root.join("ORBIT.md");
    if req.purge_tasks {
        if orbit_dir.exists() {
            if !req.dry_run {
                let _ = fs::remove_dir_all(&orbit_dir);
            }
            removed_paths.push(orbit_dir.display().to_string());
        }
        if orbit_md.is_file() {
            if !req.dry_run {
                let _ = fs::remove_file(&orbit_md);
            }
            removed_paths.push(orbit_md.display().to_string());
        }
    } else {
        for rel in ["WORKFLOW.md", "install-manifest.json", "settings.json"] {
            let p = orbit_dir.join(rel);
            if p.is_file() {
                if !req.dry_run {
                    let _ = fs::remove_file(&p);
                }
                removed_paths.push(p.display().to_string());
            }
        }
        let tools_dir = orbit_dir.join("tools");
        if tools_dir.exists() {
            if !req.dry_run {
                let _ = fs::remove_dir_all(&tools_dir);
            }
            removed_paths.push(tools_dir.display().to_string());
        }
        for keep in [orbit_md, orbit_dir.join("tasks"), orbit_dir.join("shared")] {
            if keep.exists() {
                preserved_paths.push(keep.display().to_string());
            }
        }
    }

    // 4. Unregister repo from `~/.config/orbit/repos.json` if present.
    let paths = OrbitGlobalPaths::resolve(None);
    if paths.repos_file.is_file()
        && let Ok(raw) = fs::read(&paths.repos_file)
        && let Ok(mut reg) = serde_json::from_slice::<ReposRegistryV5>(&raw)
    {
        let root_str = canonical_root.display().to_string();
        let before = reg.repos.len();
        reg.repos.retain(|r| r.root != root_str);
        if reg.repos.len() != before {
            if !req.dry_run {
                let _ = write_atomic_json(&paths.repos_file, &reg);
            }
            updated_paths.push(paths.repos_file.display().to_string());
        }
    }

    Ok(UninstallRepoReport {
        dry_run: req.dry_run,
        purge_tasks: req.purge_tasks,
        canonical_root: canonical_root.display().to_string(),
        removed_paths,
        updated_paths,
        preserved_paths,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkedRemoval {
    Unchanged,
    UpdatedFile,
    RemovedFile,
}

fn remove_marked_block(
    path: &Path,
    start_marker: &str,
    end_marker: &str,
    dry_run: bool,
) -> Result<MarkedRemoval, OrbitError> {
    let existing = fs::read_to_string(path)?;
    let Some(s_idx) = existing.find(start_marker) else {
        return Ok(MarkedRemoval::Unchanged);
    };
    let Some(e_rel) = existing[s_idx..].find(end_marker) else {
        return Ok(MarkedRemoval::Unchanged);
    };
    let e_end = s_idx + e_rel + end_marker.len();
    let before = existing[..s_idx].trim_end();
    let after = existing[e_end..].trim_start();
    let remaining = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format!("{before}\n"),
        (true, false) => format!("{after}\n"),
        (false, false) => format!("{before}\n\n{after}\n"),
    };
    if remaining.trim().is_empty() {
        if !dry_run {
            let _ = fs::remove_file(path);
        }
        Ok(MarkedRemoval::RemovedFile)
    } else {
        if !dry_run {
            write_atomic_str(path, &remaining)?;
        }
        Ok(MarkedRemoval::UpdatedFile)
    }
}

fn upsert_marked_block(
    path: &Path,
    start_marker: &str,
    end_marker: &str,
    body: &str,
) -> Result<(), OrbitError> {
    let existing = if path.exists() {
        fs::read_to_string(path)?
    } else {
        String::new()
    };
    let block = format!("{start_marker}\n{}\n{end_marker}", body.trim_end());
    let updated = if let (Some(s_idx), Some(e_idx)) =
        (existing.find(start_marker), existing.find(end_marker))
        && e_idx > s_idx
    {
        let before = &existing[..s_idx];
        let after = &existing[e_idx + end_marker.len()..];
        format!("{before}{block}{after}")
    } else if existing.trim().is_empty() {
        format!("{block}\n")
    } else {
        format!("{}\n\n{block}\n", existing.trim_end())
    };
    write_atomic_str(path, &updated)
}

fn write_atomic_json<T: Serialize>(path: &Path, value: &T) -> Result<(), OrbitError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| OrbitError::invalid(format!("serialize JSON: {e}")))?;
    write_atomic_str(path, &format!("{text}\n"))
}

fn write_atomic_str(path: &Path, content: &str) -> Result<(), OrbitError> {
    write_atomic_bytes(path, content.as_bytes())
}

fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), OrbitError> {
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

fn copy_binary_atomic(src: &Path, dest: &Path) -> Result<(), OrbitError> {
    if let (Ok(src_canon), Ok(dest_canon)) = (fs::canonicalize(src), fs::canonicalize(dest))
        && src_canon == dest_canon
    {
        return Ok(());
    }
    let bytes = fs::read(src)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".orbit-bin.tmp.{}", std::process::id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    drop(f);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&tmp)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&tmp, perms)?;
    }
    fs::rename(&tmp, dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_verification_and_changelog_delta_and_skill_overrides() {
        let data = b"fake-orbit-binary-v0.3.1";
        let hash = sha256_hex(data);
        let sums = format!("{hash}  orbit\n");
        assert_eq!(verify_sha256sums(&sums, "orbit", data).unwrap(), hash);
        let bad = verify_sha256sums(&sums, "orbit", b"tampered").unwrap_err();
        assert_eq!(bad.code, 3);
        assert_eq!(
            bad.details.get("code").and_then(|v| v.as_str()),
            Some("checksum_mismatch")
        );

        let log = "# Changelog\n\n## [0.3.1] - 2026-12-25\n- Added feature X\n\n## [0.3.0] - 2026-12-24\n- Initial v0.3\n";
        let delta = extract_changelog_delta(log, "0.3.0");
        assert!(delta.contains("0.3.1"));
        assert!(delta.contains("Added feature X"));
        assert!(!delta.contains("Initial v0.3"));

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
        assert_eq!(
            migrate_saved_skills(&[
                "bind-role".to_string(),
                "fork-task".to_string(),
                "update-orbit".to_string()
            ]),
            vec![
                "create-task".to_string(),
                "bind-task".to_string(),
                "fork-task".to_string()
            ]
        );
    }
}
