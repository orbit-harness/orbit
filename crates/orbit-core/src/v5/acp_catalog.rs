//! Data-driven ACP (Agent Client Protocol v1) harness catalog & adapter command resolution.
//!
//! Remains 100% pure synchronous Rust (zero `tokio` / subprocess dependencies).
//! Loads defaults from the compile-time embedded `orbit/adapters/harnesses.json`
//! and merges optional user overrides from `~/.config/orbit/harnesses.json` and
//! `<root>/.orbit/harnesses.json`.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bundle::HARNESSES_JSON;
use crate::root::strip_windows_verbatim_prefix;
use crate::v5::local_hostname;

/// Parsed embedded `harnesses.json` (single source of truth for runtime harness metadata).
static EMBEDDED_HARNESSES: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(HARNESSES_JSON).unwrap_or(Value::Null));

/// Canonical installable harness ids derived from `harnesses.json` entries that declare both
/// `router_default` and `skills_dir`, ordered canonically (`pi`, `antigravity`, `codex`,
/// `claude-code`, then any extra installable entries sorted).
pub fn installable_harness_ids() -> Vec<String> {
    let Some(harnesses) = EMBEDDED_HARNESSES
        .get("harnesses")
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let present: Vec<&str> = harnesses
        .iter()
        .filter(|(_, entry)| {
            entry.get("router_default").is_some_and(|r| !r.is_null())
                && entry.get("skills_dir").is_some_and(|s| s.is_string())
        })
        .map(|(id, _)| id.as_str())
        .collect();
    let agent_present: Vec<&str> = EMBEDDED_HARNESSES
        .get("acp_agents")
        .and_then(Value::as_object)
        .map(|agents| agents.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for id in crate::bundle::SUPPORTED_HARNESSES {
        if present.contains(id) || agent_present.contains(id) {
            out.push((*id).to_string());
        }
    }
    let mut extras: Vec<String> = present
        .into_iter()
        .filter(|id| !out.iter().any(|o| o == id))
        .map(str::to_string)
        .collect();
    extras.sort();
    out.extend(extras);
    out
}

/// Canonicalize a user-supplied harness name/alias/binary to its `harnesses.json` id.
///
/// Matches case-insensitively against harness ids, `wake_capabilities.acp_aliases`,
/// `acp_adapter_bin`, the first `cold_resume_cmd` token, and `acp_agents` ids / `bin` / `aliases`.
pub fn canonicalize_harness_id(raw: &str) -> Option<String> {
    let needle = raw.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    let root = &*EMBEDDED_HARNESSES;

    if let Some(harnesses) = root.get("harnesses").and_then(Value::as_object) {
        if let Some((id, _)) = harnesses
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(&needle))
        {
            return Some(id.clone());
        }
        for (id, entry) in harnesses {
            let Some(wake) = entry.get("wake_capabilities") else {
                continue;
            };
            if wake
                .get("acp_adapter_bin")
                .and_then(Value::as_str)
                .is_some_and(|b| b.eq_ignore_ascii_case(&needle))
            {
                return Some(id.clone());
            }
            if wake
                .get("acp_aliases")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .any(|a| a.eq_ignore_ascii_case(&needle))
                })
            {
                return Some(id.clone());
            }
            if wake
                .get("cold_resume_cmd")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_str)
                .is_some_and(|first| first.eq_ignore_ascii_case(&needle))
            {
                return Some(id.clone());
            }
        }
    }

    if let Some(agents) = root.get("acp_agents").and_then(Value::as_object) {
        if let Some((id, _)) = agents
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(&needle))
        {
            return Some(id.clone());
        }
        for (id, entry) in agents {
            if entry
                .get("bin")
                .and_then(Value::as_str)
                .is_some_and(|b| b.eq_ignore_ascii_case(&needle))
            {
                return Some(id.clone());
            }
            if entry
                .get("aliases")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .any(|a| a.eq_ignore_ascii_case(&needle))
                })
            {
                return Some(id.clone());
            }
        }
    }
    None
}

/// Returns true when `raw` resolves to a known harness/agent id, alias, or CLI binary in
/// `harnesses.json` (preserves every legacy `tmux::is_known_agent_harness` token).
pub fn is_known_harness_id(raw: &str) -> bool {
    canonicalize_harness_id(raw).is_some()
}

/// Read the `skills_dir` for a harness id (or alias) from `harnesses.json`.
pub fn harness_skills_dir(harness_id: &str) -> Option<String> {
    let canonical = canonicalize_harness_id(harness_id)?;
    if let Some(dir) = EMBEDDED_HARNESSES
        .get("harnesses")
        .and_then(|h| h.get(&canonical))
        .and_then(|e| e.get("skills_dir"))
        .and_then(Value::as_str)
    {
        return Some(dir.to_string());
    }
    EMBEDDED_HARNESSES
        .get("acp_agents")
        .and_then(|a| a.get(&canonical))
        .and_then(|e| e.get("skills_dir"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Format the catalog `wake_capabilities.cold_resume_cmd` for `harness`, substituting
/// `{session_id}` in each argument token.
pub fn format_cold_resume_command(harness: &str, session_id: &str) -> Option<String> {
    let canonical = canonicalize_harness_id(harness)?;
    let cmd = EMBEDDED_HARNESSES
        .get("harnesses")?
        .get(&canonical)?
        .get("wake_capabilities")?
        .get("cold_resume_cmd")?
        .as_array()?;
    let parts: Vec<String> = cmd
        .iter()
        .filter_map(Value::as_str)
        .map(|arg| arg.replace("{session_id}", session_id))
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(parts.join(" "))
}

/// Resolve the interactive TUI launch command (`interactive_cmd`) for a known harness id or alias
/// from `orbit/adapters/harnesses.json` (used when spawning native `termd` seats).
pub fn resolve_interactive_command(harness: &str) -> Option<Vec<String>> {
    let canonical = canonicalize_harness_id(harness)?;
    let arr = EMBEDDED_HARNESSES
        .get("harnesses")
        .and_then(|h| h.get(&canonical))
        .and_then(|e| e.get("wake_capabilities"))
        .and_then(|w| w.get("interactive_cmd"))
        .and_then(Value::as_array)
        .or_else(|| {
            EMBEDDED_HARNESSES
                .get("acp_agents")
                .and_then(|a| a.get(&canonical))
                .and_then(|e| e.get("interactive_cmd"))
                .and_then(Value::as_array)
        })?;
    let parts: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    (!parts.is_empty()).then_some(parts)
}

/// Return canonical harness ids that declare an `interactive_cmd` for spawning inside `termd`.
pub fn interactive_harness_ids() -> Vec<String> {
    let mut out = Vec::new();
    for id in installable_harness_ids() {
        if resolve_interactive_command(&id).is_some() {
            out.push(id);
        }
    }
    if let Some(agents) = EMBEDDED_HARNESSES
        .get("acp_agents")
        .and_then(Value::as_object)
    {
        for id in agents.keys() {
            if !out.iter().any(|existing| existing == id)
                && resolve_interactive_command(id).is_some()
            {
                out.push(id.clone());
            }
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AcpHarnessSpec {
    pub id: String,
    pub name: String,
    /// Priority tier: 1 = primary (Claude/Codex/Gemini/Antigravity), 2 = secondary, 3 = community/custom.
    pub tier: u8,
    /// `"native"` (agent binary speaks ACP directly) or `"adapter"` (separate ACP wrapper process).
    pub kind: String,
    /// Whether maintained officially by the vendor or ACP project.
    pub official: bool,
    /// Primary local executable name (or path) to try on `PATH`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin: Option<String>,
    /// Arguments passed to `bin` when launching the ACP stdio server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Optional `npx -y <package>` fallback when `bin` is not installed on `PATH`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub npx_package: Option<String>,
    /// Extra arguments passed after `<npx_package>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub npx_args: Vec<String>,
    /// Canonical ACP protocol major version (default `1`).
    pub protocol_version: u32,
    /// Alternate harness names that resolve to this entry (e.g. `claude` -> `claude-code`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedAcpCommand {
    pub harness: String,
    pub argv: Vec<String>,
    /// `"explicit_handle"` | `"binary"` | `"npx"` | `"fallback"`
    pub source: String,
    pub available: bool,
}

/// Split simple whitespace-separated shell words with single/double quote support.
pub fn split_shell_words(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for ch in input.chars() {
        if escape {
            cur.push(ch);
            escape = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escape = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Returns true when `host` is `None`, empty, `"localhost"`, `"127.0.0.1"`, or matches local hostname.
pub fn is_local_host(host: Option<&str>) -> bool {
    let Some(raw) = host else {
        return true;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "localhost" || trimmed == "127.0.0.1" || trimmed == "::1" {
        return true;
    }
    local_hostname().is_some_and(|local| local.eq_ignore_ascii_case(trimmed))
}

fn find_program_in_dir(dir: &Path, trimmed: &str, windows_mode: bool) -> Option<PathBuf> {
    if windows_mode {
        if Path::new(trimmed).extension().is_none() {
            // On Windows, Node/npm installs BOTH an extensionless POSIX `/bin/sh` shim
            // (e.g. `npx`, `pi-acp`) and a runnable `.cmd` wrapper (`npx.cmd`, `pi-acp.cmd`).
            // Always prefer real Windows executable extensions before bare extensionless files.
            for ext in ["exe", "cmd", "bat", "com"] {
                let with_ext = dir.join(format!("{trimmed}.{ext}"));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
        return None;
    }
    let candidate = dir.join(trimmed);
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Pure-std `PATH` lookup for an executable name (or explicit path).
///
/// On Windows, resolves `.exe` / `.cmd` / `.bat` / `.com` ahead of extensionless POSIX shims
/// so `npx` and npm-installed ACP adapters (`pi-acp`, `claude-agent-acp`, `codex-acp`, ...)
/// resolve to their runnable Windows shims.
pub fn find_executable_in_path(program: &str) -> Option<PathBuf> {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.components().count() > 1 {
        #[cfg(windows)]
        if direct.extension().is_none() {
            for ext in ["exe", "cmd", "bat", "com"] {
                let with_ext = direct.with_extension(ext);
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
        return if direct.is_file() {
            Some(direct.to_path_buf())
        } else {
            None
        };
    }
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        if let Some(found) = find_program_in_dir(&dir, trimmed, cfg!(windows)) {
            return Some(found);
        }
    }
    None
}

/// Resolve the concrete binary/shim path to pass to `Command::new(...)` when spawning an ACP
/// adapter or external CLI. On Windows this ensures `.cmd`/`.bat` shims (such as `npx.cmd` or
/// `pi-acp.cmd`) are passed with their explicit extension so Rust executes them reliably.
pub fn resolve_spawn_program(program: &str) -> PathBuf {
    find_executable_in_path(program).unwrap_or_else(|| PathBuf::from(program.trim()))
}

/// Normalize a workspace `cwd` for passing to external child processes (`cmd.exe` / Node.js)
/// and ACP JSON-RPC `"cwd"` payloads by stripping Windows `\\?\` verbatim prefixes.
pub fn normalize_acp_cwd(cwd: &Path) -> PathBuf {
    PathBuf::from(strip_windows_verbatim_prefix(&cwd.display().to_string()))
}

fn global_harnesses_path() -> Option<PathBuf> {
    if let Ok(dir) = env::var("ORBIT_CONFIG_DIR")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir).join("harnesses.json"));
    }
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return Some(PathBuf::from(xdg).join("orbit").join("harnesses.json"));
    }
    env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .or_else(|| {
            env::var("USERPROFILE")
                .ok()
                .filter(|h| !h.trim().is_empty())
        })
        .map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join("orbit")
                .join("harnesses.json")
        })
}

fn string_vec(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn merge_catalog_from_json(raw: &str, out: &mut BTreeMap<String, AcpHarnessSpec>) {
    let Ok(root_val) = serde_json::from_str::<Value>(raw) else {
        return;
    };

    // 1. Parse `harnesses.<id>.wake_capabilities` entries (base Orbit harnesses)
    if let Some(harnesses) = root_val.get("harnesses").and_then(Value::as_object) {
        for (id, entry) in harnesses {
            let Some(wake) = entry.get("wake_capabilities").and_then(Value::as_object) else {
                continue;
            };
            if wake.get("supports_acp_adapter").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let bin = wake
                .get("acp_adapter_bin")
                .and_then(Value::as_str)
                .map(str::to_string);
            let args = string_vec(wake.get("acp_adapter_args"));
            let npx_package = wake
                .get("acp_npx_package")
                .and_then(Value::as_str)
                .map(str::to_string);
            let npx_args = string_vec(wake.get("acp_npx_args"));
            let tier = wake
                .get("acp_tier")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or(2);
            let kind = wake
                .get("acp_kind")
                .and_then(Value::as_str)
                .unwrap_or("adapter")
                .to_string();
            let official = wake
                .get("acp_official")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let protocol_version = wake
                .get("acp_protocol_version")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(1);
            let aliases = string_vec(wake.get("acp_aliases"));
            out.insert(
                id.clone(),
                AcpHarnessSpec {
                    id: id.clone(),
                    name,
                    tier,
                    kind,
                    official,
                    bin,
                    args,
                    npx_package,
                    npx_args,
                    protocol_version,
                    aliases,
                },
            );
        }
    }

    // 2. Parse dedicated `acp_agents.<id>` entries (full official ACP catalog + user overrides)
    if let Some(agents) = root_val.get("acp_agents").and_then(Value::as_object) {
        for (id, entry) in agents {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let tier = obj
                .get("tier")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or(2);
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("native")
                .to_string();
            let official = obj.get("official").and_then(Value::as_bool).unwrap_or(true);
            let bin = obj.get("bin").and_then(Value::as_str).map(str::to_string);
            let args = string_vec(obj.get("args"));
            let npx_package = obj
                .get("npx_package")
                .and_then(Value::as_str)
                .map(str::to_string);
            let npx_args = string_vec(obj.get("npx_args"));
            let protocol_version = obj
                .get("protocol_version")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(1);
            let aliases = string_vec(obj.get("aliases"));
            out.insert(
                id.clone(),
                AcpHarnessSpec {
                    id: id.clone(),
                    name,
                    tier,
                    kind,
                    official,
                    bin,
                    args,
                    npx_package,
                    npx_args,
                    protocol_version,
                    aliases,
                },
            );
        }
    }
}

/// Load the merged ACP harness catalog sorted by `(tier, id)`.
/// Precedence: embedded `harnesses.json` < `~/.config/orbit/harnesses.json` < `<root>/.orbit/harnesses.json`.
pub fn load_acp_catalog(root: Option<&Path>) -> Vec<AcpHarnessSpec> {
    let mut map: BTreeMap<String, AcpHarnessSpec> = BTreeMap::new();
    merge_catalog_from_json(HARNESSES_JSON, &mut map);

    if let Some(global_path) = global_harnesses_path()
        && let Ok(raw) = fs::read_to_string(&global_path)
    {
        merge_catalog_from_json(&raw, &mut map);
    }
    if let Some(repo_root) = root {
        let local_path = repo_root.join(".orbit").join("harnesses.json");
        if let Ok(raw) = fs::read_to_string(&local_path) {
            merge_catalog_from_json(&raw, &mut map);
        }
    }

    let mut list: Vec<AcpHarnessSpec> = map.into_values().collect();
    list.sort_by(|a, b| (a.tier, a.id.as_str()).cmp(&(b.tier, b.id.as_str())));
    list
}

/// Find a harness spec by canonical id or alias (case-insensitive).
pub fn find_acp_harness(name: &str, root: Option<&Path>) -> Option<AcpHarnessSpec> {
    let needle = name.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    let catalog = load_acp_catalog(root);
    catalog.into_iter().find(|spec| {
        spec.id.eq_ignore_ascii_case(&needle)
            || spec
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(&needle))
    })
}

/// Resolve the ACP adapter command argv for a bound seat or CLI invocation.
///
/// Resolution order:
/// 1. Explicit `handle` starting with `"cmd:"` (custom adapter command, e.g. mock scripts or custom paths).
/// 2. Catalog lookup by `harness` (or alias):
///    a. Primary `bin` if found on `PATH` (or explicit existing path).
///    b. `npx -y <npx_package> <npx_args...>` fallback if `npx` is on `PATH`.
///    c. Configured `bin` + `args` (marked `available: false` so spawn/doctor reports clearly).
/// 3. Unknown harness fallback: `<harness>-acp`.
pub fn resolve_acp_command(
    harness: Option<&str>,
    handle: Option<&str>,
    root: Option<&Path>,
) -> Result<ResolvedAcpCommand, String> {
    if let Some(h) = handle
        && let Some(cmd_str) = h.strip_prefix("cmd:")
    {
        let argv = split_shell_words(cmd_str);
        if argv.is_empty() {
            return Err("empty cmd: handle for ACP adapter".to_string());
        }
        let available = find_executable_in_path(&argv[0]).is_some();
        return Ok(ResolvedAcpCommand {
            harness: harness.unwrap_or("custom").to_string(),
            argv,
            source: "explicit_handle".to_string(),
            available,
        });
    }

    let raw_harness = harness.map(str::trim).filter(|s| !s.is_empty());
    let Some(h_name) = raw_harness else {
        return Err("missing harness or cmd: handle for ACP adapter".to_string());
    };

    if let Some(spec) = find_acp_harness(h_name, root) {
        // Prefer directly installed binary when available on PATH.
        if let Some(ref bin) = spec.bin
            && find_executable_in_path(bin).is_some()
        {
            let mut argv = vec![bin.clone()];
            argv.extend(spec.args.clone());
            return Ok(ResolvedAcpCommand {
                harness: spec.id,
                argv,
                source: "binary".to_string(),
                available: true,
            });
        }
        // Fallback to `npx -y <package>` when configured and `npx` is installed.
        if let Some(ref pkg) = spec.npx_package
            && find_executable_in_path("npx").is_some()
        {
            let mut argv = vec!["npx".to_string(), "-y".to_string(), pkg.clone()];
            argv.extend(spec.npx_args.clone());
            return Ok(ResolvedAcpCommand {
                harness: spec.id,
                argv,
                source: "npx".to_string(),
                available: true,
            });
        }
        // Neither binary nor npx found: return primary configured command marked unavailable.
        if let Some(ref bin) = spec.bin {
            let mut argv = vec![bin.clone()];
            argv.extend(spec.args.clone());
            return Ok(ResolvedAcpCommand {
                harness: spec.id,
                argv,
                source: "binary".to_string(),
                available: false,
            });
        }
        if let Some(ref pkg) = spec.npx_package {
            let mut argv = vec!["npx".to_string(), "-y".to_string(), pkg.clone()];
            argv.extend(spec.npx_args.clone());
            return Ok(ResolvedAcpCommand {
                harness: spec.id,
                argv,
                source: "npx".to_string(),
                available: false,
            });
        }
        return Err(format!(
            "ACP harness '{}' has neither bin nor npx_package configured",
            spec.id
        ));
    }

    let fallback_bin = format!("{}-acp", h_name.to_ascii_lowercase());
    let available = find_executable_in_path(&fallback_bin).is_some();
    Ok(ResolvedAcpCommand {
        harness: h_name.to_string(),
        argv: vec![fallback_bin],
        source: "fallback".to_string(),
        available,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_loads_official_priority_tiers_and_aliases() {
        let catalog = load_acp_catalog(None);
        assert!(
            catalog.len() >= 14,
            "expected >=14 ACP agents, got {}",
            catalog.len()
        );

        let claude = find_acp_harness("claude", None).expect("claude alias");
        assert_eq!(claude.id, "claude-code");
        assert_eq!(claude.tier, 1);
        assert_eq!(claude.bin.as_deref(), Some("claude-agent-acp"));
        assert_eq!(
            claude.npx_package.as_deref(),
            Some("@agentclientprotocol/claude-agent-acp")
        );

        let agy = find_acp_harness("agy", None).expect("agy alias");
        assert_eq!(agy.id, "antigravity");
        assert_eq!(agy.tier, 1);
        assert_eq!(agy.bin.as_deref(), Some("agy"));
        assert_eq!(agy.args, vec!["acp", "--stdio"]);

        let gemini = find_acp_harness("gemini", None).expect("gemini");
        assert_eq!(gemini.tier, 1);
        assert_eq!(gemini.bin.as_deref(), Some("gemini"));
        assert_eq!(gemini.args, vec!["--acp"]);

        let codex = find_acp_harness("codex", None).expect("codex");
        assert_eq!(codex.tier, 1);
        assert_eq!(
            codex.npx_package.as_deref(),
            Some("@agentclientprotocol/codex-acp")
        );

        let pi = find_acp_harness("pi", None).expect("pi");
        assert_eq!(pi.npx_package.as_deref(), Some("pi-acp"));
    }

    #[test]
    fn catalog_helpers_drive_harness_ids_aliases_skills_and_resume_commands() {
        assert_eq!(
            installable_harness_ids(),
            crate::bundle::SUPPORTED_HARNESSES
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            canonicalize_harness_id("agy").as_deref(),
            Some("antigravity")
        );
        assert_eq!(
            canonicalize_harness_id("AgY").as_deref(),
            Some("antigravity")
        );
        assert_eq!(
            canonicalize_harness_id("claude").as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            canonicalize_harness_id("claude-agent-acp").as_deref(),
            Some("claude-code")
        );
        assert_eq!(canonicalize_harness_id("pi-acp").as_deref(), Some("pi"));
        assert_eq!(
            canonicalize_harness_id("codex-acp").as_deref(),
            Some("codex")
        );
        assert_eq!(canonicalize_harness_id("gemini").as_deref(), Some("gemini"));
        assert_eq!(
            canonicalize_harness_id("cursor-agent").as_deref(),
            Some("cursor")
        );
        assert_eq!(canonicalize_harness_id("unknown-harness"), None);

        for legacy in [
            "pi",
            "antigravity",
            "agy",
            "claude",
            "claude-code",
            "codex",
            "gemini",
            "opencode",
            "cursor",
            "goose",
            "amp",
            "cline",
            "kimi-code",
            "qwen-code",
        ] {
            assert!(
                is_known_harness_id(legacy),
                "legacy token {legacy} must stay known"
            );
        }
        assert!(!is_known_harness_id("not-a-real-harness"));

        assert_eq!(harness_skills_dir("pi").as_deref(), Some(".agents/skills"));
        assert_eq!(harness_skills_dir("agy").as_deref(), Some(".agents/skills"));
        assert_eq!(
            harness_skills_dir("claude").as_deref(),
            Some(".claude/skills")
        );
        assert_eq!(harness_skills_dir("unknown"), None);

        assert_eq!(
            format_cold_resume_command("agy", "sess_1").as_deref(),
            Some("agy --resume sess_1")
        );
        assert_eq!(
            format_cold_resume_command("claude", "sess_1").as_deref(),
            Some("claude --resume sess_1")
        );
        assert_eq!(
            format_cold_resume_command("pi", "sess_1").as_deref(),
            Some("pi --session sess_1")
        );
        assert_eq!(
            format_cold_resume_command("codex", "sess_1").as_deref(),
            Some("codex exec resume sess_1")
        );
        assert_eq!(format_cold_resume_command("gemini", "sess_1"), None);
        assert_eq!(format_cold_resume_command("unknown", "sess_1"), None);
    }

    #[test]
    fn explicit_cmd_handle_and_local_override_take_precedence() {
        let res = resolve_acp_command(
            Some("claude-code"),
            Some("cmd:python3 /tmp/mock_acp.py --flag"),
            None,
        )
        .expect("explicit cmd");
        assert_eq!(res.source, "explicit_handle");
        assert_eq!(res.argv, vec!["python3", "/tmp/mock_acp.py", "--flag"]);

        let tmp = std::env::temp_dir().join(format!("orbit_acp_cat_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join(".orbit")).unwrap();
        fs::write(
            tmp.join(".orbit/harnesses.json"),
            r#"{"acp_agents":{"my-agent":{"name":"My Agent","tier":1,"kind":"native","official":false,"bin":"my-agent","args":["--acp"],"protocol_version":1}}}"#,
        )
        .unwrap();
        let custom = find_acp_harness("my-agent", Some(&tmp)).expect("custom agent");
        assert_eq!(custom.bin.as_deref(), Some("my-agent"));
        assert_eq!(custom.args, vec!["--acp"]);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn windows_program_lookup_prefers_cmd_over_extensionless_posix_shim() {
        let tmp = std::env::temp_dir().join(format!("orbit_win_shim_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        // Mimic Node/npm layout on Windows: both extensionless POSIX shim and runnable .cmd wrapper.
        fs::write(tmp.join("npx"), "#!/bin/sh\necho posix\n").unwrap();
        fs::write(tmp.join("npx.cmd"), "@echo off\r\necho win\r\n").unwrap();
        fs::write(tmp.join("pi-acp"), "#!/bin/sh\necho posix\n").unwrap();
        fs::write(tmp.join("pi-acp.cmd"), "@echo off\r\necho win\r\n").unwrap();

        let win_npx = find_program_in_dir(&tmp, "npx", true).expect("win npx.cmd");
        assert_eq!(
            win_npx.file_name().and_then(|s| s.to_str()),
            Some("npx.cmd")
        );
        let win_pi = find_program_in_dir(&tmp, "pi-acp", true).expect("win pi-acp.cmd");
        assert_eq!(
            win_pi.file_name().and_then(|s| s.to_str()),
            Some("pi-acp.cmd")
        );

        let unix_npx = find_program_in_dir(&tmp, "npx", false).expect("unix npx");
        assert_eq!(unix_npx.file_name().and_then(|s| s.to_str()), Some("npx"));

        assert_eq!(
            normalize_acp_cwd(Path::new(r"\\?\C:\Users\dev\repo")),
            PathBuf::from(r"C:\Users\dev\repo")
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
