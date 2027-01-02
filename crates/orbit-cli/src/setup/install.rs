//! Global install, per-repo init, and uninstall engines (moved from `orbit-core::install`
//! into `orbit-cli` in RFC 0006 PR 3).

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use orbit_core::OrbitError;
use orbit_core::bundle::{
    EMBEDDED_SHARE_FILES, EMBEDDED_VENDOR_TOOLS, GLOBAL_ROUTER_SNIPPET, LEGACY_SKILL_NAMES,
    ORBIT_TEMPLATE_MD, ROUTER_PROJECT_MD, SHARED_TEMPLATE_MD, TASKS_INDEX_TEMPLATE_MD,
    TMUX_POPUP_SNIPPET, WORKFLOW_MD, find_skill, skills_for_profile,
};
use orbit_core::install::{
    GlobalSettingsV5, OrbitGlobalPaths, RegisteredRepo, ReposRegistryV5, load_global_settings,
    normalize_transport_setting,
};
use orbit_core::install::{
    RepoSettingsV5, normalize_language, write_atomic_json, write_atomic_str,
};
use orbit_core::root::validate_canonical_root;
use orbit_core::v5::now_board_timestamp;
use orbit_core::v5::policy::TrustRegistry;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub(crate) const ROUTER_START: &str = "<!-- orbit:router:start -->";
pub(crate) const ROUTER_END: &str = "<!-- orbit:router:end -->";
pub(crate) const GLOBAL_ROUTER_START: &str = "<!-- orbit:global-router:start -->";
pub(crate) const GLOBAL_ROUTER_END: &str = "<!-- orbit:global-router:end -->";
pub(crate) const EXCLUDE_START: &str = "# orbit:exclude:start";
pub(crate) const EXCLUDE_END: &str = "# orbit:exclude:end";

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
    if home_dir.join(".config").join("opencode").exists() {
        found.push("opencode".to_string());
    }
    if found.is_empty() {
        found.push("pi".to_string());
        found.push("antigravity".to_string());
    }
    found
}

pub fn normalize_harnesses(raw: &[String]) -> Result<Vec<String>, OrbitError> {
    let installable = orbit_core::v5::acp_catalog::installable_harness_ids();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in raw {
        for part in item.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = orbit_core::v5::acp_catalog::canonicalize_harness_id(trimmed)
                .filter(|id| installable.contains(id))
                .ok_or_else(|| {
                    OrbitError::invalid(format!(
                        "unsupported harness '{}'; expected one of: {}",
                        trimmed.to_ascii_lowercase(),
                        installable.join(", ")
                    ))
                })?;
            if seen.insert(norm.clone()) {
                out.push(norm);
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

#[derive(Debug, Clone)]
pub struct InstallGlobalRequest {
    pub binary_source: Option<PathBuf>,
    pub bin_dir: Option<PathBuf>,
    pub harnesses: Vec<String>,
    pub skills: Vec<String>,
    pub enable_tui_popup: bool,
    pub enable_global_router: bool,
    /// Install agent hook/extension adapters (default `true`; `Some(false)` via `--no-hooks`).
    pub enable_agent_hooks: Option<bool>,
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
    pub enable_agent_hooks: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed_hooks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hook_warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_transport: Option<String>,
    #[serde(default)]
    pub default_execution_mode: orbit_core::v5::schema::ExecutionMode,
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

    // 1. Global share files (WORKFLOW.md, templates, harnesses.json, manifest.json, settings.example.jsonc)
    for f in EMBEDDED_SHARE_FILES {
        let dest = paths.share_dir.join(f.rel_path);
        if !req.dry_run {
            write_atomic_str(&dest, f.content)?;
        }
        written_paths.push(dest.display().to_string());
    }
    let example_cfg = paths
        .share_dir
        .join(orbit_core::settings::GLOBAL_SETTINGS_EXAMPLE_FILENAME);
    if !req.dry_run {
        write_atomic_str(
            &example_cfg,
            orbit_core::settings::render_global_settings_template(),
        )?;
    }
    written_paths.push(example_cfg.display().to_string());

    // 2. Global skills per selected harness (deduplicating shared `~/.agents/skills`)
    let mut skill_roots: BTreeSet<PathBuf> = BTreeSet::new();
    for h in &harnesses {
        if let Some(rel) = orbit_core::v5::acp_catalog::harness_skills_dir(h) {
            skill_roots.insert(paths.home_dir.join(rel));
        }
        if h == "pi" {
            skill_roots.insert(paths.home_dir.join(".pi").join("agent").join("skills"));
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
    let preserved_tui = existing_global
        .as_ref()
        .map(|g| g.tui.clone())
        .unwrap_or_default();
    let preserved_termd = existing_global
        .as_ref()
        .map(|g| g.termd.clone())
        .unwrap_or_default();
    let preserved_theme = existing_global.as_ref().and_then(|g| g.theme.clone());
    let preserved_general = existing_global
        .as_ref()
        .map(|g| g.general.clone())
        .unwrap_or_default();
    let preserved_hooks = existing_global
        .as_ref()
        .map(|g| g.hooks.clone())
        .unwrap_or_default();
    let preserved_live_history = existing_global.as_ref().and_then(|g| g.live_history_lines);
    let preserved_live_thoughts = existing_global.as_ref().and_then(|g| g.live_show_thoughts);
    let resolved_exec_mode = existing_global
        .as_ref()
        .and_then(|g| g.default_execution_mode)
        .unwrap_or_default();
    let preserved_daemon_auto_start = existing_global.as_ref().and_then(|g| g.daemon_auto_start);
    let existing_enable_agent_hooks = existing_global
        .as_ref()
        .and_then(GlobalSettingsV5::effective_enable_agent_hooks);
    let enable_agent_hooks = req
        .enable_agent_hooks
        .or(existing_enable_agent_hooks)
        .unwrap_or(true);
    let resolved_lang = match req.language.as_deref() {
        Some(l) => Some(normalize_language(l)?),
        None => existing_global
            .as_ref()
            .and_then(GlobalSettingsV5::effective_language)
            .map(str::to_string),
    };
    let settings = GlobalSettingsV5 {
        schema_version: 1,
        orbit_version: req.orbit_version.clone(),
        harnesses: harnesses.clone(),
        acp_harnesses,
        acp_profiles: preserved_acp_profiles,
        transport: resolved_transport,
        tui: preserved_tui,
        termd: preserved_termd,
        theme: preserved_theme,
        general: preserved_general,
        hooks: preserved_hooks,
        live_history_lines: preserved_live_history,
        live_show_thoughts: preserved_live_thoughts,
        language: resolved_lang.clone(),
        default_execution_mode: Some(resolved_exec_mode),
        daemon_auto_start: preserved_daemon_auto_start,
        skills: skills.clone(),
        enable_tui_popup: req.enable_tui_popup,
        enable_global_router: req.enable_global_router,
        enable_agent_hooks: Some(enable_agent_hooks),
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

    // 6. Non-destructive harness hook / extension adapters (idempotent, opt-out respected).
    let mut installed_hooks = Vec::new();
    let mut hook_warnings = Vec::new();
    if enable_agent_hooks {
        let hook_outcome = crate::setup::hooks::install_hooks(&paths, &harnesses, req.dry_run);
        written_paths.extend(hook_outcome.written_paths);
        installed_hooks = hook_outcome.installed_harnesses;
        hook_warnings = hook_outcome.warnings;
    }

    Ok(InstallGlobalReport {
        dry_run: req.dry_run,
        home_dir: paths.home_dir.display().to_string(),
        binary_path: bin_dest.display().to_string(),
        config_dir: paths.config_dir.display().to_string(),
        harnesses,
        skills,
        enable_tui_popup: req.enable_tui_popup,
        enable_global_router: req.enable_global_router,
        enable_agent_hooks: Some(enable_agent_hooks),
        installed_hooks,
        hook_warnings,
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
        if let Some(gs) = load_global_settings()
            && !gs.effective_harnesses().is_empty()
        {
            gs.effective_harnesses().to_vec()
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hook_warnings: Vec<String>,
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
    for sk in orbit_core::bundle::EMBEDDED_SKILLS {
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

    // 4. Remove ONLY Orbit-owned harness hook entries / managed extension files.
    let hook_outcome = crate::setup::hooks::uninstall_hooks(&paths, req.dry_run);
    removed_paths.extend(hook_outcome.removed_paths);
    updated_paths.extend(hook_outcome.updated_paths);
    let hook_warnings = hook_outcome.warnings;

    // 4b. Remove disposable local cache dir (`~/.cache/orbit`).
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
        hook_warnings,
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
pub(crate) enum MarkedRemoval {
    Unchanged,
    UpdatedFile,
    RemovedFile,
}

pub(crate) fn remove_marked_block(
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
