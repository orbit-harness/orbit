//! Embedded, idempotent, non-destructive agent hook / extension adapters.
//!
//! Installed by `orbit install --global` (and refreshed by `orbit update`) for the five
//! supported harnesses:
//! - Antigravity (`agy`): keyed upsert of `"orbit-seat-status"` in `~/.gemini/config/hooks.json`
//! - Pi: managed extension file `~/.pi/agent/extensions/orbit-seat-status.ts`
//! - Codex CLI: marker-scoped hook merge in `~/.codex/hooks.json` (`config.toml` read-only)
//! - Claude Code: marker-scoped `hooks.<Event>` merge in `~/.claude/settings.json`
//! - OpenCode: managed plugin file `~/.config/opencode/plugins/orbit-seat-status.js`
//!
//! Hard safety invariants:
//! - Corrupt / non-object shared JSON is warned about and skipped, never overwritten.
//! - Skip-if-unchanged + atomic temp + `sync_all` + rename writes.
//! - Only Orbit-owned entries/files are ever added or removed.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use orbit_core::install::{OrbitGlobalPaths, write_atomic_str};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub(crate) const MANAGED_HEADER: &str = "// managed by orbit";
const ORBIT_BIN_PLACEHOLDER: &str = "__ORBIT_BIN_JSON__";

pub(crate) const PI_EXTENSION_TEMPLATE: &str =
    include_str!("../../../../orbit/adapters/hooks/pi/orbit-seat-status.ts");
pub(crate) const OPENCODE_PLUGIN_TEMPLATE: &str =
    include_str!("../../../../orbit/adapters/hooks/opencode/orbit-seat-status.js");

pub(crate) const HOOK_HARNESSES: &[&str] =
    &["antigravity", "pi", "codex", "claude-code", "opencode"];

const ANTIGRAVITY_EVENTS: &[&str] = &["SessionStart", "PreInvocation", "PreToolUse", "Stop"];
const CODEX_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Interrupt",
    "PreCompact",
    "PostCompact",
    "Stop",
    "SessionEnd",
];
const CLAUDE_CODE_MATCHER_EVENTS: &[&str] = &[
    "PermissionRequest",
    "Notification",
    "PreToolUse",
    "PostToolUse",
];
const CLAUDE_CODE_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Notification",
    "PreCompact",
    "PostCompact",
    "Stop",
    "SessionEnd",
];

#[derive(Debug, Clone, Default)]
pub(crate) struct HookInstallOutcome {
    pub written_paths: Vec<String>,
    pub warnings: Vec<String>,
    pub installed_harnesses: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct HookUninstallOutcome {
    pub removed_paths: Vec<String>,
    pub updated_paths: Vec<String>,
    pub warnings: Vec<String>,
}

/// Read-only hook health entry for `orbit doctor`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HarnessHookHealth {
    pub harness: String,
    pub path: String,
    /// `installed` | `missing` | `unmanaged` | `invalid`
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

fn canonical(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    orbit_core::v5::acp_catalog::canonicalize_harness_id(trimmed)
        .filter(|id| HOOK_HARNESSES.contains(&id.as_str()))
}

fn marker_for(harness: &str) -> String {
    format!("hook report --harness {harness}")
}

fn shell_quote(raw: &str) -> String {
    if !raw.is_empty()
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':'))
    {
        raw.to_string()
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

/// Command string installed into shared JSON hook arrays (codex / claude-code / antigravity).
pub(crate) fn hook_command(harness: &str, orbit_bin: &Path) -> String {
    hook_command_for_platform(harness, orbit_bin, cfg!(windows))
}

pub(crate) fn hook_command_for_platform(
    harness: &str,
    orbit_bin: &Path,
    is_windows: bool,
) -> String {
    if is_windows {
        let fallback = if harness == "antigravity" {
            "echo {}"
        } else {
            "ver >NUL"
        };
        return format!(
            "\"{}\" hook report --harness {harness} 2>NUL || {fallback}",
            orbit_bin.display()
        );
    }
    let bin = shell_quote(&orbit_bin.display().to_string());
    match harness {
        "antigravity" => format!(
            "({bin} hook report --harness antigravity --pid \"$PPID\" 2>/dev/null) || printf '{{}}'"
        ),
        h => format!("{bin} hook report --harness {h} --pid \"$PPID\" 2>/dev/null || true"),
    }
}

fn shared_json_path(paths: &OrbitGlobalPaths, harness: &str) -> Option<PathBuf> {
    match harness {
        "antigravity" => Some(
            paths
                .home_dir
                .join(".gemini")
                .join("config")
                .join("hooks.json"),
        ),
        "codex" => Some(paths.home_dir.join(".codex").join("hooks.json")),
        "claude-code" => Some(paths.home_dir.join(".claude").join("settings.json")),
        _ => None,
    }
}

fn pi_agent_dir() -> Option<String> {
    // Unit tests pass explicit overrides so they cannot modify a user's Pi install.
    if cfg!(test) {
        None
    } else {
        std::env::var("PI_CODING_AGENT_DIR").ok()
    }
}

fn managed_file_path_with_pi_dir(
    paths: &OrbitGlobalPaths,
    harness: &str,
    pi_dir: Option<&str>,
) -> Option<PathBuf> {
    match harness {
        "pi" => {
            let dir = match pi_dir.map(str::trim).filter(|dir| !dir.is_empty()) {
                Some("~") => paths.home_dir.clone(),
                Some(dir) => dir
                    .strip_prefix("~/")
                    .or_else(|| dir.strip_prefix("~\\"))
                    .map(|rel| paths.home_dir.join(rel))
                    .unwrap_or_else(|| PathBuf::from(dir)),
                None => paths.home_dir.join(".pi/agent"),
            };
            Some(dir.join("extensions/orbit-seat-status.ts"))
        }
        "opencode" => Some(
            paths
                .home_dir
                .join(".config")
                .join("opencode")
                .join("plugins")
                .join("orbit-seat-status.js"),
        ),
        _ => None,
    }
}

enum LoadedObject {
    Missing,
    Parsed(Map<String, Value>),
    Skip,
}

fn load_existing_object(path: &Path, warnings: &mut Vec<String>) -> LoadedObject {
    match fs::read_to_string(path) {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(map)) => LoadedObject::Parsed(map),
            Ok(_) => {
                warnings.push(format!(
                    "skipping {}: existing file is not a JSON object (left unchanged)",
                    path.display()
                ));
                LoadedObject::Skip
            }
            Err(err) => {
                warnings.push(format!(
                    "skipping {}: existing file is not valid JSON ({err}); left unchanged",
                    path.display()
                ));
                LoadedObject::Skip
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => LoadedObject::Missing,
        Err(err) => {
            warnings.push(format!(
                "skipping {}: cannot read existing file ({err}); left unchanged",
                path.display()
            ));
            LoadedObject::Skip
        }
    }
}

fn write_json_file(path: &Path, value: &Value, dry_run: bool, warnings: &mut Vec<String>) -> bool {
    if dry_run {
        return true;
    }
    let text = match serde_json::to_string_pretty(value) {
        Ok(text) => format!("{text}\n"),
        Err(err) => {
            warnings.push(format!("failed to serialize {}: {err}", path.display()));
            return false;
        }
    };
    if let Err(err) = write_atomic_str(path, &text) {
        warnings.push(format!("failed to write {}: {err}", path.display()));
        return false;
    }
    true
}

fn value_contains_marker(value: &Value, marker: &str) -> bool {
    match value {
        Value::String(s) => s.contains(marker) && s.to_ascii_lowercase().contains("orbit"),
        Value::Array(arr) => arr.iter().any(|v| value_contains_marker(v, marker)),
        Value::Object(map) => map.values().any(|v| value_contains_marker(v, marker)),
        _ => false,
    }
}

fn shared_events(harness: &str) -> &'static [&'static str] {
    match harness {
        "codex" => CODEX_EVENTS,
        "claude-code" => CLAUDE_CODE_EVENTS,
        "antigravity" => ANTIGRAVITY_EVENTS,
        _ => &[],
    }
}

fn desired_shared_hook_group(harness: &str, event: &str, command: &str) -> Value {
    let handler = json!({
        "type": "command",
        "command": command,
        "timeout": 10,
    });
    if harness == "claude-code" && CLAUDE_CODE_MATCHER_EVENTS.contains(&event) {
        json!({
            "matcher": "*",
            "hooks": [handler],
        })
    } else {
        json!({
            "hooks": [handler],
        })
    }
}

/// Remove ONLY Orbit-tagged commands from an event array. If an outer matcher group holds
/// both foreign sub-hooks and an Orbit sub-hook, preserve the foreign sub-hooks intact.
fn strip_marker_from_event_array(arr: &mut Vec<Value>, marker: &str) -> bool {
    let mut changed = false;
    let mut next = Vec::with_capacity(arr.len());
    for mut entry in arr.drain(..) {
        if !value_contains_marker(&entry, marker) {
            next.push(entry);
            continue;
        }
        if let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) {
            let before = inner.len();
            inner.retain(|sub| !value_contains_marker(sub, marker));
            if inner.len() != before {
                changed = true;
            }
            if !inner.is_empty() {
                next.push(entry);
            }
        } else {
            // Flat Orbit entry (e.g. legacy format): remove it completely.
            changed = true;
        }
    }
    *arr = next;
    changed
}

/// Insert / refresh Orbit-tagged hook entries in `hooks.<Event>` arrays while preserving all
/// other top-level keys and all pre-existing user/Herdr/Orca hook entries.
fn upsert_shared_hooks_json(
    path: &Path,
    harness: &str,
    command: &str,
    dry_run: bool,
    warnings: &mut Vec<String>,
) -> bool {
    let mut root = match load_existing_object(path, warnings) {
        LoadedObject::Missing => Map::new(),
        LoadedObject::Parsed(map) => map,
        LoadedObject::Skip => return false,
    };
    let events = shared_events(harness);
    // Validate existing structure before mutating anything.
    if let Some(hooks_val) = root.get("hooks") {
        let Some(hooks_obj) = hooks_val.as_object() else {
            warnings.push(format!(
                "skipping {}: existing `hooks` is not a JSON object (left unchanged)",
                path.display()
            ));
            return false;
        };
        for event in events {
            if let Some(existing) = hooks_obj.get(*event)
                && !existing.is_array()
            {
                warnings.push(format!(
                    "skipping {}: existing `hooks.{event}` is not an array (left unchanged)",
                    path.display()
                ));
                return false;
            }
        }
    }
    let before = Value::Object(root.clone());
    let marker = marker_for(harness);
    let hooks = root
        .entry("hooks".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .expect("validated hooks object");
    for event in events {
        let desired = desired_shared_hook_group(harness, event, command);
        let arr = hooks
            .entry((*event).to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .expect("validated event array");
        let has_desired = arr.iter().any(|entry| entry == &desired);
        let orbit_entries = arr
            .iter()
            .filter(|entry| value_contains_marker(entry, &marker))
            .count();
        if has_desired && orbit_entries == 1 {
            continue;
        }
        strip_marker_from_event_array(arr, &marker);
        arr.push(desired);
    }
    let updated = Value::Object(root);
    if updated == before {
        return false;
    }
    write_json_file(path, &updated, dry_run, warnings)
}

/// Keyed upsert of only the `"orbit-seat-status"` top-level key in Antigravity's hooks.json.
fn upsert_antigravity_hooks_json(
    path: &Path,
    command: &str,
    dry_run: bool,
    warnings: &mut Vec<String>,
) -> bool {
    let mut root = match load_existing_object(path, warnings) {
        LoadedObject::Missing => Map::new(),
        LoadedObject::Parsed(map) => map,
        LoadedObject::Skip => return false,
    };
    let before = Value::Object(root.clone());
    let mut entry = Map::new();
    for event in ANTIGRAVITY_EVENTS {
        let hooks = json!([{"type":"command","command":command,"timeout":10}]);
        entry.insert(
            (*event).to_string(),
            if *event == "PreToolUse" {
                json!([{"matcher":"*","hooks":hooks}])
            } else {
                hooks
            },
        );
    }
    root.insert("orbit-seat-status".to_string(), Value::Object(entry));
    let updated = Value::Object(root);
    if updated == before {
        return false;
    }
    write_json_file(path, &updated, dry_run, warnings)
}

fn render_managed_template(template: &str, orbit_bin: &Path) -> String {
    let bin = orbit_bin.display().to_string();
    let literal = serde_json::to_string(&bin).unwrap_or_else(|_| "\"orbit\"".to_string());
    template.replace(ORBIT_BIN_PLACEHOLDER, &literal)
}

fn upsert_managed_file(
    path: &Path,
    desired: &str,
    dry_run: bool,
    warnings: &mut Vec<String>,
) -> bool {
    match fs::read_to_string(path) {
        Ok(existing) => {
            if existing == desired {
                return false;
            }
            if !existing.trim_start().starts_with(MANAGED_HEADER) {
                warnings.push(format!(
                    "skipping {}: existing file is not managed by orbit (left unchanged)",
                    path.display()
                ));
                return false;
            }
            if dry_run {
                return true;
            }
            if let Err(err) = write_atomic_str(path, desired) {
                warnings.push(format!("failed to write {}: {err}", path.display()));
                return false;
            }
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if dry_run {
                return true;
            }
            if let Err(err) = write_atomic_str(path, desired) {
                warnings.push(format!("failed to write {}: {err}", path.display()));
                return false;
            }
            true
        }
        Err(err) => {
            warnings.push(format!(
                "skipping {}: cannot read existing file ({err}); left unchanged",
                path.display()
            ));
            false
        }
    }
}

/// Read-only inspection of `~/.codex/config.toml`; never rewrites it.
pub(crate) fn codex_config_hints(home_dir: &Path) -> Vec<String> {
    let path = home_dir.join(".codex").join("config.toml");
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut hints = Vec::new();
    let mut section = String::new();
    for line in text.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .to_ascii_lowercase();
            continue;
        }
        let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        let in_features_or_root = section.is_empty() || section == "features";
        if in_features_or_root
            && (compact.starts_with("hooks=false")
                || compact.starts_with("codex_hooks=false")
                || compact.starts_with("enable_hooks=false"))
        {
            hints.push(format!(
                "Codex CLI hooks are disabled (`hooks = false` in {}); Orbit leaves config.toml untouched — enable hooks manually to receive seat status.",
                path.display()
            ));
        }
        let in_hooks_section = section.is_empty() || section.contains("hook");
        if compact.starts_with("hooks_trusted=false")
            || compact.starts_with("trust_hooks=false")
            || (in_hooks_section && compact.starts_with("trusted=false"))
        {
            hints.push(format!(
                "Codex CLI `/hooks` trust may be pending ({}); run `/hooks` inside Codex CLI to review and trust the Orbit hook entries.",
                path.display()
            ));
        }
    }
    hints.sort();
    hints.dedup();
    hints
}

/// Install Orbit hook adapters for the selected harnesses into `paths.home_dir`.
pub(crate) fn install_hooks(
    paths: &OrbitGlobalPaths,
    harnesses: &[String],
    dry_run: bool,
) -> HookInstallOutcome {
    install_hooks_with_pi_dir(paths, harnesses, dry_run, pi_agent_dir().as_deref())
}

fn install_hooks_with_pi_dir(
    paths: &OrbitGlobalPaths,
    harnesses: &[String],
    dry_run: bool,
    pi_dir: Option<&str>,
) -> HookInstallOutcome {
    let mut outcome = HookInstallOutcome::default();
    let orbit_bin = paths.installed_binary_path();
    let mut seen = BTreeSet::new();
    for raw in harnesses {
        let Some(harness) = canonical(raw) else {
            continue;
        };
        if !seen.insert(harness.clone()) {
            continue;
        }
        match harness.as_str() {
            "antigravity" | "codex" | "claude-code" => {
                let Some(path) = shared_json_path(paths, &harness) else {
                    continue;
                };
                let command = hook_command(&harness, &orbit_bin);
                let changed = if harness == "antigravity" {
                    upsert_antigravity_hooks_json(&path, &command, dry_run, &mut outcome.warnings)
                } else {
                    upsert_shared_hooks_json(
                        &path,
                        &harness,
                        &command,
                        dry_run,
                        &mut outcome.warnings,
                    )
                };
                if changed {
                    outcome.written_paths.push(path.display().to_string());
                    outcome.installed_harnesses.push(harness.clone());
                }
            }
            "pi" | "opencode" => {
                let Some(path) = managed_file_path_with_pi_dir(paths, &harness, pi_dir) else {
                    continue;
                };
                let template = if harness == "pi" {
                    PI_EXTENSION_TEMPLATE
                } else {
                    OPENCODE_PLUGIN_TEMPLATE
                };
                let desired = render_managed_template(template, &orbit_bin);
                if upsert_managed_file(&path, &desired, dry_run, &mut outcome.warnings) {
                    outcome.written_paths.push(path.display().to_string());
                    outcome.installed_harnesses.push(harness.clone());
                }
            }
            _ => {}
        }
    }
    if seen.contains("codex") {
        outcome.warnings.extend(codex_config_hints(&paths.home_dir));
    }
    outcome
}

fn strip_shared_entries(root: &mut Map<String, Value>, marker: &str) -> Result<bool, String> {
    let Some(hooks_val) = root.get_mut("hooks") else {
        return Ok(false);
    };
    let Some(hooks) = hooks_val.as_object_mut() else {
        return Err("existing `hooks` is not a JSON object".to_string());
    };
    let mut changed = false;
    let mut empty_events = Vec::new();
    let keys: Vec<String> = hooks.keys().cloned().collect();
    for key in keys {
        if let Some(Value::Array(arr)) = hooks.get_mut(&key)
            && strip_marker_from_event_array(arr, marker)
        {
            changed = true;
            if arr.is_empty() {
                empty_events.push(key);
            }
        }
    }
    for key in empty_events {
        hooks.remove(&key);
    }
    if changed && hooks.is_empty() {
        root.remove("hooks");
    }
    Ok(changed)
}

fn strip_shared_hooks_json(
    path: &Path,
    marker: &str,
    dry_run: bool,
    warnings: &mut Vec<String>,
) -> (bool, bool) {
    // Returns (changed, removed_file)
    let mut root = match load_existing_object(path, warnings) {
        LoadedObject::Missing => return (false, false),
        LoadedObject::Parsed(map) => map,
        LoadedObject::Skip => return (false, false),
    };
    match strip_shared_entries(&mut root, marker) {
        Ok(false) => (false, false),
        Err(note) => {
            warnings.push(format!(
                "skipping {}: {note} (left unchanged)",
                path.display()
            ));
            (false, false)
        }
        Ok(true) => {
            if root.is_empty() {
                if !dry_run && let Err(err) = fs::remove_file(path) {
                    warnings.push(format!("failed to remove {}: {err}", path.display()));
                    return (false, false);
                }
                (true, true)
            } else {
                let updated = Value::Object(root);
                if write_json_file(path, &updated, dry_run, warnings) {
                    (true, false)
                } else {
                    (false, false)
                }
            }
        }
    }
}

fn strip_antigravity_hooks_json(
    path: &Path,
    dry_run: bool,
    warnings: &mut Vec<String>,
) -> (bool, bool) {
    let mut root = match load_existing_object(path, warnings) {
        LoadedObject::Missing => return (false, false),
        LoadedObject::Parsed(map) => map,
        LoadedObject::Skip => return (false, false),
    };
    if root.remove("orbit-seat-status").is_none() {
        return (false, false);
    }
    if root.is_empty() {
        if !dry_run && let Err(err) = fs::remove_file(path) {
            warnings.push(format!("failed to remove {}: {err}", path.display()));
            return (false, false);
        }
        (true, true)
    } else {
        let updated = Value::Object(root);
        if write_json_file(path, &updated, dry_run, warnings) {
            (true, false)
        } else {
            (false, false)
        }
    }
}

fn remove_managed_file(path: &Path, dry_run: bool, warnings: &mut Vec<String>) -> bool {
    match fs::read_to_string(path) {
        Ok(existing) => {
            if !existing.trim_start().starts_with(MANAGED_HEADER) {
                warnings.push(format!(
                    "preserving {}: file is not managed by orbit",
                    path.display()
                ));
                return false;
            }
            if dry_run {
                return true;
            }
            match fs::remove_file(path) {
                Ok(()) => true,
                Err(err) => {
                    warnings.push(format!("failed to remove {}: {err}", path.display()));
                    false
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            warnings.push(format!(
                "skipping {}: cannot read existing file ({err})",
                path.display()
            ));
            false
        }
    }
}

/// Remove ONLY Orbit-owned hook entries / managed files across all five harnesses.
pub(crate) fn uninstall_hooks(paths: &OrbitGlobalPaths, dry_run: bool) -> HookUninstallOutcome {
    uninstall_hooks_with_pi_dir(paths, dry_run, pi_agent_dir().as_deref())
}

fn uninstall_hooks_with_pi_dir(
    paths: &OrbitGlobalPaths,
    dry_run: bool,
    pi_dir: Option<&str>,
) -> HookUninstallOutcome {
    let mut outcome = HookUninstallOutcome::default();
    for harness in HOOK_HARNESSES {
        if let Some(path) = shared_json_path(paths, harness) {
            let (changed, removed_file) = if *harness == "antigravity" {
                strip_antigravity_hooks_json(&path, dry_run, &mut outcome.warnings)
            } else {
                strip_shared_hooks_json(&path, &marker_for(harness), dry_run, &mut outcome.warnings)
            };
            if changed {
                if removed_file {
                    outcome.removed_paths.push(path.display().to_string());
                } else {
                    outcome.updated_paths.push(path.display().to_string());
                }
            }
        } else if let Some(path) = managed_file_path_with_pi_dir(paths, harness, pi_dir)
            && remove_managed_file(&path, dry_run, &mut outcome.warnings)
        {
            outcome.removed_paths.push(path.display().to_string());
        }
    }
    outcome
}

fn inspect_shared_json(
    path: &Path,
    marker: &str,
    antigravity: bool,
    warnings: &mut Vec<String>,
) -> HarnessHookHealth {
    let harness = if antigravity {
        "antigravity"
    } else if marker.contains("claude-code") {
        "claude-code"
    } else {
        "codex"
    };
    let file_exists = path.is_file();
    if !file_exists {
        return HarnessHookHealth {
            harness: harness.to_string(),
            path: path.display().to_string(),
            status: "missing".to_string(),
            notes: vec!["hook file not found".to_string()],
        };
    }
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) => {
            warnings.push(format!("cannot read {}: {err}", path.display()));
            return HarnessHookHealth {
                harness: harness.to_string(),
                path: path.display().to_string(),
                status: "invalid".to_string(),
                notes: vec![format!("unreadable: {err}")],
            };
        }
    };
    let parsed: Result<Value, _> = serde_json::from_str(&raw);
    let value = match parsed {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(_) => {
            warnings.push(format!(
                "{}: existing file is not a JSON object (left unchanged)",
                path.display()
            ));
            return HarnessHookHealth {
                harness: harness.to_string(),
                path: path.display().to_string(),
                status: "invalid".to_string(),
                notes: vec!["existing file is not a JSON object".to_string()],
            };
        }
        Err(err) => {
            warnings.push(format!(
                "{}: existing file is not valid JSON ({err}); left unchanged",
                path.display()
            ));
            return HarnessHookHealth {
                harness: harness.to_string(),
                path: path.display().to_string(),
                status: "invalid".to_string(),
                notes: vec![format!("invalid JSON: {err}")],
            };
        }
    };
    let installed = if antigravity {
        value
            .get("orbit-seat-status")
            .is_some_and(|v| value_contains_marker(v, marker))
    } else {
        value
            .get("hooks")
            .and_then(Value::as_object)
            .is_some_and(|hooks| hooks.values().any(|v| value_contains_marker(v, marker)))
    };
    HarnessHookHealth {
        harness: harness.to_string(),
        path: path.display().to_string(),
        status: if installed { "installed" } else { "missing" }.to_string(),
        notes: if installed {
            Vec::new()
        } else {
            vec!["Orbit hook entries not present".to_string()]
        },
    }
}

fn inspect_managed_file(path: &Path, harness: &str) -> HarnessHookHealth {
    if !path.is_file() {
        return HarnessHookHealth {
            harness: harness.to_string(),
            path: path.display().to_string(),
            status: "missing".to_string(),
            notes: vec!["managed extension file not found".to_string()],
        };
    }
    let managed = fs::read_to_string(path)
        .map(|text| text.trim_start().starts_with(MANAGED_HEADER))
        .unwrap_or(false);
    HarnessHookHealth {
        harness: harness.to_string(),
        path: path.display().to_string(),
        status: if managed { "installed" } else { "unmanaged" }.to_string(),
        notes: if managed {
            Vec::new()
        } else {
            vec!["existing file is not managed by orbit".to_string()]
        },
    }
}

/// Read-only hook health diagnostics for `orbit doctor`.
pub(crate) fn diagnose_hooks(
    paths: &OrbitGlobalPaths,
    configured: &[String],
) -> (Vec<HarnessHookHealth>, Vec<String>) {
    diagnose_hooks_with_pi_dir(paths, configured, pi_agent_dir().as_deref())
}

fn diagnose_hooks_with_pi_dir(
    paths: &OrbitGlobalPaths,
    configured: &[String],
    pi_dir: Option<&str>,
) -> (Vec<HarnessHookHealth>, Vec<String>) {
    let mut health = Vec::new();
    let mut warnings = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in configured {
        let Some(harness) = canonical(raw) else {
            continue;
        };
        if !seen.insert(harness.clone()) {
            continue;
        }
        let entry = if let Some(path) = shared_json_path(paths, &harness) {
            inspect_shared_json(
                &path,
                &marker_for(&harness),
                harness == "antigravity",
                &mut warnings,
            )
        } else if let Some(path) = managed_file_path_with_pi_dir(paths, &harness, pi_dir) {
            inspect_managed_file(&path, &harness)
        } else {
            continue;
        };
        health.push(entry);
    }
    if seen.contains("codex") {
        warnings.extend(codex_config_hints(&paths.home_dir));
    }
    (health, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "orbit-hooks-unit-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn paths_for(home: &Path) -> OrbitGlobalPaths {
        OrbitGlobalPaths {
            home_dir: home.to_path_buf(),
            bin_dir: home.join(".local/bin"),
            config_dir: home.join(".config/orbit"),
            share_dir: home.join(".config/orbit/share"),
            settings_file: home.join(".config/orbit/settings.json"),
            repos_file: home.join(".config/orbit/repos.json"),
            trust_file: home.join(".config/orbit/trust.json"),
        }
    }

    #[test]
    fn embedded_templates_are_managed_and_reference_single_ssot() {
        for template in [PI_EXTENSION_TEMPLATE, OPENCODE_PLUGIN_TEMPLATE] {
            assert!(template.starts_with(MANAGED_HEADER));
            assert!(template.contains("hook\", \"report\""));
            assert!(template.contains("--pid"));
            assert!(template.contains(ORBIT_BIN_PLACEHOLDER));
        }
        assert!(PI_EXTENSION_TEMPLATE.contains("session_start"));
        assert!(PI_EXTENSION_TEMPLATE.contains("agent_start"));
        for event in ["message_start", "wake_ack", "heartbeat"] {
            assert!(PI_EXTENSION_TEMPLATE.contains(event));
        }
        assert!(PI_EXTENSION_TEMPLATE.contains("agent_end"));
        assert!(PI_EXTENSION_TEMPLATE.contains("session_before_compact"));
        assert!(PI_EXTENSION_TEMPLATE.contains("session_shutdown"));
        assert!(PI_EXTENSION_TEMPLATE.contains("reason !== \"quit\""));
        assert!(PI_EXTENSION_TEMPLATE.contains("hasUI"));
        assert!(PI_EXTENSION_TEMPLATE.contains("250"));
        assert!(PI_EXTENSION_TEMPLATE.contains("process.pid"));

        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("chat.message"));
        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("session.status"));
        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("session.idle"));
        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("session.compacted"));
        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("permission.asked"));
        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("question.rejected"));
        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("parentID"));
        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("childSessions"));
        assert!(OPENCODE_PLUGIN_TEMPLATE.contains("process.pid"));
    }

    #[test]
    fn shared_json_merge_is_idempotent_and_preserves_foreign_entries() {
        let home = temp_home("merge");
        let paths = paths_for(&home);
        let claude = home.join(".claude/settings.json");
        fs::create_dir_all(claude.parent().unwrap()).unwrap();
        fs::write(
            &claude,
            serde_json::to_string_pretty(&json!({
                "permissions": {"allow": ["Bash"]},
                "env": {"KEEP": "1"},
                "hooks": {
                    "SessionStart": [
                        {"matcher": "", "hooks": [{"type": "command", "command": "herdr hook"}]},
                        {"type": "command", "command": "orca hook"}
                    ],
                    "Stop": [{"type": "command", "command": "my-custom-stop"}]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let before: Value = serde_json::from_str(&fs::read_to_string(&claude).unwrap()).unwrap();
        let first = install_hooks(&paths, &["claude-code".to_string()], false);
        assert!(first.warnings.is_empty(), "{:?}", first.warnings);
        assert_eq!(first.written_paths.len(), 1);
        let once = fs::read_to_string(&claude).unwrap();
        let second = install_hooks(&paths, &["claude-code".to_string()], false);
        assert!(second.written_paths.is_empty(), "idempotent second run");
        assert_eq!(once, fs::read_to_string(&claude).unwrap());

        let after: Value = serde_json::from_str(&fs::read_to_string(&claude).unwrap()).unwrap();
        assert_eq!(after["permissions"], before["permissions"]);
        assert_eq!(after["env"], before["env"]);
        assert_eq!(
            after["hooks"]["SessionStart"][0],
            before["hooks"]["SessionStart"][0]
        );
        assert_eq!(
            after["hooks"]["SessionStart"][1],
            before["hooks"]["SessionStart"][1]
        );
        assert_eq!(after["hooks"]["Stop"][0], before["hooks"]["Stop"][0]);
        for event in CLAUDE_CODE_EVENTS {
            let arr = after["hooks"][event].as_array().unwrap();
            let orbit_entries: Vec<&Value> = arr
                .iter()
                .filter(|e| value_contains_marker(e, &marker_for("claude-code")))
                .collect();
            assert_eq!(
                orbit_entries.len(),
                1,
                "event {event} must have one orbit entry"
            );
            let group = orbit_entries[0];
            assert!(
                group["hooks"].as_array().is_some_and(|h| {
                    h.len() == 1
                        && h[0]["type"] == "command"
                        && h[0]["timeout"] == 10
                        && h[0]["command"]
                            .as_str()
                            .is_some_and(|c| c.contains(&marker_for("claude-code")))
                }),
                "event {event} must use matcher-group hooks wrapper: {group}"
            );
            if CLAUDE_CODE_MATCHER_EVENTS.contains(event) {
                assert_eq!(group["matcher"], "*");
            }
        }

        let removed = uninstall_hooks(&paths, false);
        assert!(removed.warnings.is_empty(), "{:?}", removed.warnings);
        let restored: Value = serde_json::from_str(&fs::read_to_string(&claude).unwrap()).unwrap();
        assert_eq!(restored, before);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn shared_group_removal_preserves_co_located_foreign_subhook() {
        let mut root: Map<String, Value> = json!({
            "hooks": {
                "Stop": [
                    {
                        "hooks": [
                            {"type": "command", "command": "user-stop-hook"},
                            {"type": "command", "command": "orbit hook report --harness codex || true"}
                        ]
                    }
                ]
            }
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(strip_shared_entries(&mut root, &marker_for("codex")).unwrap());
        assert_eq!(
            Value::Object(root),
            json!({
                "hooks": {
                    "Stop": [
                        {
                            "hooks": [
                                {"type": "command", "command": "user-stop-hook"}
                            ]
                        }
                    ]
                }
            })
        );
    }

    #[test]
    fn corrupt_json_is_left_byte_for_byte_untouched() {
        let home = temp_home("corrupt");
        let paths = paths_for(&home);
        for (rel, harness) in [
            (".claude/settings.json", "claude-code"),
            (".codex/hooks.json", "codex"),
            (".gemini/config/hooks.json", "antigravity"),
        ] {
            let path = home.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "{ not valid json").unwrap();
            let bytes = fs::read(&path).unwrap();
            let outcome = install_hooks(&paths, &[harness.to_string()], false);
            assert!(
                outcome
                    .warnings
                    .iter()
                    .any(|w| w.contains("not valid JSON")),
                "expected corrupt warning for {harness}: {:?}",
                outcome.warnings
            );
            assert_eq!(fs::read(&path).unwrap(), bytes, "must not overwrite {rel}");
            let removed = uninstall_hooks(&paths, false);
            assert_eq!(
                fs::read(&path).unwrap(),
                bytes,
                "uninstall must not touch {rel}"
            );
            assert!(
                removed
                    .warnings
                    .iter()
                    .any(|w| w.contains("not valid JSON"))
            );
        }
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn antigravity_keyed_upsert_and_opt_out_management_files() {
        let home = temp_home("agy");
        let paths = paths_for(&home);
        let agy = home.join(".gemini/config/hooks.json");
        fs::create_dir_all(agy.parent().unwrap()).unwrap();
        fs::write(&agy, r#"{"herdr-hooks": {"Stop": ["h"]}, "orca": true}"#).unwrap();
        let first = install_hooks(&paths, &["antigravity".to_string()], false);
        assert!(first.warnings.is_empty(), "{:?}", first.warnings);
        let installed: Value = serde_json::from_str(&fs::read_to_string(&agy).unwrap()).unwrap();
        assert_eq!(installed["herdr-hooks"], json!({"Stop": ["h"]}));
        assert_eq!(installed["orca"], json!(true));
        let group = &installed["orbit-seat-status"]["PreToolUse"][0];
        assert_eq!(group["matcher"], "*");
        assert_eq!(group["hooks"], installed["orbit-seat-status"]["Stop"]);
        let cmd = installed["orbit-seat-status"]["Stop"][0]["command"]
            .as_str()
            .unwrap();
        assert!(cmd.contains("orbit hook report --harness antigravity"));
        assert!(cmd.contains(if cfg!(windows) {
            "echo {}"
        } else {
            "printf '{}'"
        }));
        let _ = uninstall_hooks(&paths, false);
        let restored: Value = serde_json::from_str(&fs::read_to_string(&agy).unwrap()).unwrap();
        assert_eq!(
            restored,
            json!({"herdr-hooks": {"Stop": ["h"]}, "orca": true})
        );

        let pi = home.join(".pi/agent/extensions/orbit-seat-status.ts");
        fs::create_dir_all(pi.parent().unwrap()).unwrap();
        fs::write(&pi, "// user file\n").unwrap();
        let skipped = install_hooks(&paths, &["pi".to_string()], false);
        assert!(
            skipped
                .warnings
                .iter()
                .any(|w| w.contains("not managed by orbit"))
        );
        assert_eq!(fs::read_to_string(&pi).unwrap(), "// user file\n");
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn pi_custom_directory_round_trip() {
        let home = temp_home("custom-pi");
        let paths = paths_for(&home);
        let pi = ["pi".to_owned()];
        let custom = home.join("custom-pi");
        let file = custom.join("extensions/orbit-seat-status.ts");
        assert_eq!(
            managed_file_path_with_pi_dir(&paths, "pi", custom.to_str()),
            Some(file.clone())
        );
        assert_eq!(
            managed_file_path_with_pi_dir(&paths, "pi", Some(" ")),
            Some(home.join(".pi/agent/extensions/orbit-seat-status.ts"))
        );
        let dir = Some("~/custom-pi");
        assert!(
            install_hooks_with_pi_dir(&paths, &pi, false, dir)
                .warnings
                .is_empty()
        );
        assert!(file.is_file());
        assert_eq!(
            diagnose_hooks_with_pi_dir(&paths, &pi, dir).0[0].status,
            "installed"
        );
        assert!(
            uninstall_hooks_with_pi_dir(&paths, false, dir)
                .warnings
                .is_empty()
        );
        assert!(!file.exists());
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn platform_commands_and_event_catalog() {
        let catalog: Value =
            serde_json::from_str(include_str!("../../../../orbit/adapters/harnesses.json"))
                .unwrap();
        for h in ["codex", "claude-code", "antigravity"] {
            assert_eq!(
                catalog["harnesses"][h]["hook_adapter"]["events"],
                json!(shared_events(h))
            );
            let path = Path::new(r"C:\Program Files\Orbit\orbit.exe");
            for windows in [true, false] {
                let cmd = hook_command_for_platform(h, path, windows);
                if windows {
                    assert!(cmd.starts_with(r#""C:\Program Files\Orbit\orbit.exe" hook report"#));
                    assert!(
                        !cmd.contains('\'') && !cmd.contains("$PPID") && !cmd.contains("/dev/null")
                    );
                    assert!(cmd.ends_with(if h == "antigravity" {
                        "2>NUL || echo {}"
                    } else {
                        "2>NUL || ver >NUL"
                    }));
                } else {
                    assert!(cmd.contains("$PPID"));
                }
                assert!(value_contains_marker(&json!(cmd), &marker_for(h)));
            }
        }
        assert!(CODEX_EVENTS.contains(&"PostToolUse") && CODEX_EVENTS.contains(&"SessionEnd"));
        assert!(
            CLAUDE_CODE_EVENTS.contains(&"PostToolUse")
                && CLAUDE_CODE_MATCHER_EVENTS.contains(&"PostToolUse")
        );
    }

    #[test]
    fn codex_config_toml_is_only_read() {
        let home = temp_home("codex");
        let cfg = home.join(".codex/config.toml");
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        fs::write(
            &cfg,
            "[projects.\"/tmp/demo\"]\ntrusted = false\n\n[features]\nhooks = false\n",
        )
        .unwrap();
        let bytes = fs::read(&cfg).unwrap();
        let hints = codex_config_hints(&home);
        assert!(hints.iter().any(|h| h.contains("hooks = false")));
        assert!(
            !hints.iter().any(|h| h.contains("/hooks")),
            "unrelated [projects.*] trusted=false must not trigger /hooks warning: {hints:?}"
        );
        assert_eq!(fs::read(&cfg).unwrap(), bytes);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn spaced_home_and_windows_orbit_exe_markers_stay_idempotent() {
        // Spaced HOME forces shell_quote() around orbit_bin (`'.../orbit' hook report ...`).
        let base = temp_home("spaced");
        let home = base.join("John Doe Home");
        fs::create_dir_all(&home).unwrap();
        let paths = paths_for(&home);
        let harnesses = vec![
            "antigravity".to_string(),
            "codex".to_string(),
            "claude-code".to_string(),
        ];

        let first = install_hooks(&paths, &harnesses, false);
        assert!(first.warnings.is_empty(), "{:?}", first.warnings);
        assert_eq!(first.written_paths.len(), 3);

        // Second install must be a byte-identical no-op (no duplicate hook entries).
        let second = install_hooks(&paths, &harnesses, false);
        assert!(
            second.written_paths.is_empty(),
            "spaced HOME second install must be idempotent: {:?}",
            second.written_paths
        );

        // Doctor must report all 3 shared-JSON harnesses installed.
        let (health, warnings) = diagnose_hooks(&paths, &harnesses);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(health.len(), 3);
        for h in &health {
            assert_eq!(
                h.status, "installed",
                "spaced HOME doctor must see installed for {}: {h:?}",
                h.harness
            );
        }

        // Uninstall must cleanly remove all 3 Orbit-only hook files.
        let removed = uninstall_hooks(&paths, false);
        assert!(removed.warnings.is_empty(), "{:?}", removed.warnings);
        assert_eq!(removed.removed_paths.len(), 3);
        assert!(!home.join(".claude/settings.json").exists());
        assert!(!home.join(".codex/hooks.json").exists());
        assert!(!home.join(".gemini/config/hooks.json").exists());

        // Windows orbit.exe command string also matches marker cleanly.
        let win_cmd = hook_command(
            "codex",
            Path::new(r"C:\Users\John Doe\.local\bin\orbit.exe"),
        );
        assert!(value_contains_marker(
            &Value::String(win_cmd),
            &marker_for("codex")
        ));
        // Non-orbit command with similar flags is NOT matched.
        assert!(!value_contains_marker(
            &Value::String("custom-tool hook report --harness codex".to_string()),
            &marker_for("codex")
        ));

        let _ = fs::remove_dir_all(base);
    }
}
