//! Pluggable 4-layer `ROLE.md` registry, built-in standard roles, and `<role>:<slot>` `SeatKey`
//! addressing (RFC 0007).
//!
//! Remains 100% pure synchronous Rust with zero extra crate dependencies.
//!
//! Precedence (highest wins on matching `id`):
//! 1. Task-local: `<root>/.orbit/tasks/<task_id>/roles/<id>/ROLE.md`
//! 2. Repo:       `<root>/.orbit/roles/<id>/ROLE.md` (with `.orbit/reviewer.md` fallback for `reviewer`)
//! 3. Global:     `~/.config/orbit/roles/<id>/ROLE.md`
//! 4. Built-in:   `planner`, `executor`, `reviewer`, `tracker`, `solo`

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use crate::OrbitError;
use crate::common::check_task;
use crate::root::{safe_relative_path, validate_canonical_root};
use crate::settings::OrbitGlobalPaths;

/// Canonical filename for a role definition inside `<roles_dir>/<id>/ROLE.md`.
pub const ROLE_FILE_NAME: &str = "ROLE.md";

/// Maximum allowed length (in Unicode scalar values) for a 1-line role description.
pub const MAX_ROLE_DESCRIPTION_CHARS: usize = 120;

/// Maximum bounded read size for a `ROLE.md` file (32 KiB).
pub const MAX_ROLE_FILE_BYTES: u64 = 32 * 1024;

/// Reserved identifiers that cannot be registered as task roles.
pub const RESERVED_ROLE_IDS: &[&str] = &["human", "user", "all", "system"];

/// Canonical display order for built-in roles.
pub const BUILTIN_ROLE_ORDER: &[&str] = &["planner", "executor", "reviewer", "tracker", "solo"];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RoleStatus {
    #[default]
    Active,
    Retired,
}

impl RoleStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Retired => "retired",
        }
    }

    pub fn parse_str(raw: &str) -> Result<Self, OrbitError> {
        match raw.trim() {
            "active" => Ok(Self::Active),
            "retired" => Ok(Self::Retired),
            other => Err(OrbitError::invalid(format!(
                "invalid role status '{other}'; expected 'active' or 'retired'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RoleScope {
    Builtin,
    Global,
    Repo,
    Task,
}

impl RoleScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Global => "global",
            Self::Repo => "repo",
            Self::Task => "task",
        }
    }

    pub fn parse_writable(raw: &str) -> Result<Self, OrbitError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "global" => Ok(Self::Global),
            "repo" => Ok(Self::Repo),
            "task" => Ok(Self::Task),
            other => Err(OrbitError::invalid(format!(
                "invalid role scope '{other}'; expected global, repo, or task"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoleSpec {
    pub id: String,
    pub description: String,
    #[serde(default)]
    pub status: RoleStatus,
    #[serde(default)]
    pub brief: String,
    pub scope: RoleScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
}

/// Unique address of a seat within a task: `<role>` (default slot) or `<role>:<slot>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeatKey {
    pub role: String,
    pub slot: Option<String>,
}

impl SeatKey {
    pub fn new(role: &str, slot: Option<&str>) -> Result<Self, OrbitError> {
        let norm_role = check_role_id(role)?;
        let norm_slot = match slot {
            Some(s) if !s.trim().is_empty() => Some(check_slot_name(s)?),
            _ => None,
        };
        Ok(Self {
            role: norm_role,
            slot: norm_slot,
        })
    }

    /// Parse `<role>` or `<role>:<slot>`.
    pub fn parse(raw: &str) -> Result<Self, OrbitError> {
        let trimmed = raw.trim();
        if let Some((role_part, slot_part)) = trimmed.split_once(':') {
            if slot_part.contains(':') || slot_part.trim().is_empty() {
                return Err(OrbitError::invalid(format!(
                    "invalid seat key '{trimmed}'; expected <role> or <role>:<slot>"
                )));
            }
            Self::new(role_part, Some(slot_part))
        } else {
            Self::new(trimmed, None)
        }
    }

    /// Combine a `role` (which may itself be `<role>:<slot>`) with an optional explicit `slot`.
    pub fn from_parts(role: &str, slot: Option<&str>) -> Result<Self, OrbitError> {
        let parsed = Self::parse(role)?;
        let explicit_slot = match slot {
            Some(s) if !s.trim().is_empty() => Some(check_slot_name(s)?),
            _ => None,
        };
        match (parsed.slot, explicit_slot) {
            (Some(inline), Some(extra)) if inline != extra => Err(OrbitError::invalid(format!(
                "conflicting slot '{extra}' for seat key '{}:{inline}'",
                parsed.role
            ))),
            (Some(inline), _) => Ok(Self {
                role: parsed.role,
                slot: Some(inline),
            }),
            (None, extra) => Ok(Self {
                role: parsed.role,
                slot: extra,
            }),
        }
    }

    pub fn as_key(&self) -> String {
        match &self.slot {
            Some(slot) => format!("{}:{slot}", self.role),
            None => self.role.clone(),
        }
    }
}

impl fmt::Display for SeatKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_key())
    }
}

/// Format check for role slugs: `^[a-z][a-z0-9_]{0,31}$`.
pub fn is_valid_role_slug(value: &str) -> bool {
    if value.is_empty() || value.len() > 32 {
        return false;
    }
    let bytes = value.as_bytes();
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Validate and normalize a role ID (rejects reserved IDs `human`, `user`, `all`, `system`).
pub fn check_role_id(value: &str) -> Result<String, OrbitError> {
    let lower = value.trim().to_ascii_lowercase();
    if !is_valid_role_slug(&lower) {
        return Err(OrbitError::invalid(format!(
            "invalid role id '{value}'; expected lowercase slug [a-z][a-z0-9_]{{0,31}}"
        )));
    }
    if RESERVED_ROLE_IDS.contains(&lower.as_str()) {
        return Err(OrbitError::invalid(format!(
            "role id '{lower}' is reserved and cannot be used as a task role"
        )));
    }
    Ok(lower)
}

/// Format check for multi-seat slot names: `^[a-z0-9][a-z0-9_-]{0,23}$`.
pub fn is_valid_slot_name(value: &str) -> bool {
    if value.is_empty() || value.len() > 24 {
        return false;
    }
    let bytes = value.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Validate and normalize a multi-seat slot name.
pub fn check_slot_name(value: &str) -> Result<String, OrbitError> {
    let lower = value.trim().to_ascii_lowercase();
    if !is_valid_slot_name(&lower) {
        return Err(OrbitError::invalid(format!(
            "invalid slot name '{value}'; expected [a-z0-9][a-z0-9_-]{{0,23}}"
        )));
    }
    Ok(lower)
}

/// Validate an inbox role filename token (any non-reserved role slug, plus `"human"`).
pub fn is_valid_inbox_role(value: &str) -> bool {
    value == "human" || (is_valid_role_slug(value) && !RESERVED_ROLE_IDS.contains(&value))
}

/// Validate a 1-line role description (non-empty, single line, ≤ 120 chars).
pub fn check_role_description(value: &str) -> Result<String, OrbitError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(OrbitError::invalid("role description must not be empty"));
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(OrbitError::invalid(
            "role description must be a single line",
        ));
    }
    if trimmed.chars().count() > MAX_ROLE_DESCRIPTION_CHARS {
        return Err(OrbitError::invalid(format!(
            "role description exceeds {MAX_ROLE_DESCRIPTION_CHARS} characters"
        )));
    }
    Ok(trimmed.to_string())
}

/// Embedded built-in standard roles (`planner`, `executor`, `reviewer`, `tracker`, `solo`).
pub fn builtin_roles() -> Vec<RoleSpec> {
    vec![
        RoleSpec {
            id: "planner".to_string(),
            description: "Scope, design, plans, core code, task splits, or final acceptance"
                .to_string(),
            status: RoleStatus::Active,
            brief: "Before splitting or assigning work, read ## Team in state.md. In cowork mode, prefer delegating matching work to bound seats in ## Team over doing it solo. Use `orbit handoff --to <seat>` to transfer ownership; use `orbit notify --to <seat>` for parallel or advisory work while you remain the owner. If you intentionally skip a matching seat, state why in one line. If an existing unbound role in `orbit role list` fits the work, suggest binding it to the human (never spawn seats yourself). Own scope, core code, plans, and verify actual diffs and raw test outputs before accepting."
                .to_string(),
            scope: RoleScope::Builtin,
            source_path: None,
        },
        RoleSpec {
            id: "executor".to_string(),
            description: "Bounded implementation slices, test runs, benchmarks, or raw evidence"
                .to_string(),
            status: RoleStatus::Active,
            brief: "Execute only your assigned slice or handoff within its write scope. Never weaken acceptance checks without planner approval; stop on invalidating findings and report raw command evidence back to planner."
                .to_string(),
            scope: RoleScope::Builtin,
            source_path: None,
        },
        RoleSpec {
            id: "reviewer".to_string(),
            description: "Independent read-only audit of diffs, tests, security, or edge cases"
                .to_string(),
            status: RoleStatus::Active,
            brief: "Do not edit source code. Independently inspect actual diffs, test assertions, negative cases, and raw command outputs against acceptance criteria. Return PASS | WARN | BLOCK with file:line evidence."
                .to_string(),
            scope: RoleScope::Builtin,
            source_path: None,
        },
        RoleSpec {
            id: "tracker".to_string(),
            description: "Monitoring issues, PRs, CI runs, stale claims, or run logs".to_string(),
            status: RoleStatus::Active,
            brief: "Do not edit source code. Monitor external issues, pull requests, CI runs, stale claims, and task logs; report concise status updates via `orbit notify` or open Decision Cards when human attention is needed."
                .to_string(),
            scope: RoleScope::Builtin,
            source_path: None,
        },
        RoleSpec {
            id: "solo".to_string(),
            description: "Single-session end-to-end ownership of planning, code, and checks"
                .to_string(),
            status: RoleStatus::Active,
            brief: "Own planning, implementation, verification, claims, and board updates end-to-end in a single session; label self-checks clearly and escalate human gates explicitly."
                .to_string(),
            scope: RoleScope::Builtin,
            source_path: None,
        },
    ]
}

fn unquote_yaml_scalar(raw: &str) -> Result<String, OrbitError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let Some(inner) = rest.strip_suffix('"') else {
            return Err(OrbitError::invalid(
                "unterminated double-quoted string in ROLE.md frontmatter",
            ));
        };
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => {
                        return Err(OrbitError::invalid(
                            "trailing backslash in double-quoted string in ROLE.md frontmatter",
                        ));
                    }
                }
            } else {
                out.push(c);
            }
        }
        return Ok(out);
    }
    if let Some(rest) = trimmed.strip_prefix('\'') {
        let Some(inner) = rest.strip_suffix('\'') else {
            return Err(OrbitError::invalid(
                "unterminated single-quoted string in ROLE.md frontmatter",
            ));
        };
        return Ok(inner.replace("''", "'"));
    }
    // Unquoted scalar: strip trailing inline comment preceded by whitespace.
    let without_comment = if let Some(idx) = trimmed.find(" #") {
        trimmed[..idx].trim_end()
    } else if let Some(idx) = trimmed.find("\t#") {
        trimmed[..idx].trim_end()
    } else {
        trimmed
    };
    Ok(without_comment.to_string())
}

/// Strictly parse a `ROLE.md` file (YAML frontmatter with `deny_unknown_fields` + Markdown body).
///
/// Allowed frontmatter keys (v1): `id` (required), `description` (required), `status` (optional).
pub fn parse_role_markdown(
    content: &str,
    scope: RoleScope,
    source_path: Option<String>,
    expected_dir_id: Option<&str>,
) -> Result<RoleSpec, OrbitError> {
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = text.split('\n');
    let first = lines.next().map(|l| l.trim_end_matches('\r')).unwrap_or("");
    if first.trim() != "---" {
        return Err(OrbitError::invalid(
            "ROLE.md must begin with YAML frontmatter delimited by '---'",
        ));
    }

    let mut fm_lines = Vec::new();
    let mut closed = false;
    for raw_line in &mut lines {
        let line = raw_line.trim_end_matches('\r');
        if line.trim() == "---" {
            closed = true;
            break;
        }
        fm_lines.push(line);
    }
    if !closed {
        return Err(OrbitError::invalid(
            "ROLE.md YAML frontmatter is missing closing '---'",
        ));
    }

    let mut id: Option<String> = None;
    let mut description: Option<String> = None;
    let mut status: Option<RoleStatus> = None;

    for (idx, line) in fm_lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            return Err(OrbitError::invalid(format!(
                "invalid ROLE.md frontmatter line {}: expected 'key: value'",
                idx + 2
            )));
        };
        let key = raw_key.trim();
        let val = unquote_yaml_scalar(raw_val)?;
        match key {
            "id" => {
                if id.is_some() {
                    return Err(OrbitError::invalid(
                        "duplicate frontmatter key 'id' in ROLE.md",
                    ));
                }
                id = Some(check_role_id(&val)?);
            }
            "description" => {
                if description.is_some() {
                    return Err(OrbitError::invalid(
                        "duplicate frontmatter key 'description' in ROLE.md",
                    ));
                }
                description = Some(check_role_description(&val)?);
            }
            "status" => {
                if status.is_some() {
                    return Err(OrbitError::invalid(
                        "duplicate frontmatter key 'status' in ROLE.md",
                    ));
                }
                status = Some(RoleStatus::parse_str(&val)?);
            }
            other => {
                return Err(OrbitError::invalid(format!(
                    "unknown frontmatter key '{other}' in ROLE.md (expected only: id, description, status)"
                )));
            }
        }
    }

    let id = id
        .ok_or_else(|| OrbitError::invalid("ROLE.md frontmatter is missing required field 'id'"))?;
    let description = description.ok_or_else(|| {
        OrbitError::invalid("ROLE.md frontmatter is missing required field 'description'")
    })?;

    if let Some(dir_id) = expected_dir_id
        && dir_id != id
    {
        return Err(OrbitError::invalid(format!(
            "ROLE.md frontmatter id '{id}' does not match parent directory '{dir_id}'"
        )));
    }

    let body: String = lines
        .map(|l| l.trim_end_matches('\r'))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();

    Ok(RoleSpec {
        id,
        description,
        status: status.unwrap_or(RoleStatus::Active),
        brief: body,
        scope,
        source_path,
    })
}

fn format_yaml_scalar(val: &str) -> String {
    let needs_quotes = val.is_empty()
        || val.starts_with(' ')
        || val.ends_with(' ')
        || val.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%',
            '@', '`',
        ])
        || val.contains(": ")
        || val.contains(" #")
        || val.contains("\t#")
        || val.contains('"');
    if needs_quotes {
        let escaped = val.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        val.to_string()
    }
}

/// Render a validated canonical `ROLE.md` file.
pub fn render_role_markdown(
    id: &str,
    description: &str,
    status: RoleStatus,
    brief: &str,
) -> Result<String, OrbitError> {
    let norm_id = check_role_id(id)?;
    let norm_desc = check_role_description(description)?;
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("id: {norm_id}\n"));
    out.push_str(&format!(
        "description: {}\n",
        format_yaml_scalar(&norm_desc)
    ));
    if status != RoleStatus::Active {
        out.push_str(&format!("status: {}\n", status.as_str()));
    }
    out.push_str("---\n");
    let body = brief.trim();
    if !body.is_empty() {
        out.push_str(body);
        out.push('\n');
    }
    if out.len() as u64 > MAX_ROLE_FILE_BYTES {
        return Err(OrbitError::invalid(format!(
            "rendered ROLE.md exceeds {MAX_ROLE_FILE_BYTES} bytes ({} bytes); keep role brief concise",
            out.len()
        )));
    }
    Ok(out)
}

fn read_bounded_regular_file(path: &Path) -> Result<String, OrbitError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(OrbitError::invalid(format!(
            "role file must be a regular non-symlink file: {}",
            path.display()
        )));
    }
    if meta.len() > MAX_ROLE_FILE_BYTES {
        return Err(OrbitError::invalid(format!(
            "role file exceeds {MAX_ROLE_FILE_BYTES} bytes: {}",
            path.display()
        )));
    }
    let bytes = fs::read(path)?;
    String::from_utf8(bytes).map_err(|_| {
        OrbitError::invalid(format!("role file is not valid UTF-8: {}", path.display()))
    })
}

/// Layered Role Registry (`builtin < global < repo < task-local`).
#[derive(Debug, Clone)]
pub struct RoleRegistry {
    roles: BTreeMap<String, RoleSpec>,
}

impl Default for RoleRegistry {
    fn default() -> Self {
        Self::builtins_only()
    }
}

impl RoleRegistry {
    pub fn builtins_only() -> Self {
        let mut roles = BTreeMap::new();
        for spec in builtin_roles() {
            roles.insert(spec.id.clone(), spec);
        }
        Self { roles }
    }

    /// Load the 4-layer role registry using the default global config path (`~/.config/orbit/roles/`).
    pub fn load(root: &Path, task_id: Option<&str>) -> Result<Self, OrbitError> {
        let global_dir = OrbitGlobalPaths::resolve(None).config_dir.join("roles");
        Self::load_with_global_dir(root, task_id, Some(&global_dir))
    }

    /// Load the 4-layer role registry with an explicit global roles directory (ideal for tests).
    pub fn load_with_global_dir(
        root: &Path,
        task_id: Option<&str>,
        global_roles_dir: Option<&Path>,
    ) -> Result<Self, OrbitError> {
        if let Some(tid) = task_id {
            check_task(tid)?;
        }
        let mut reg = Self::builtins_only();

        // Layer 2: Global (`~/.config/orbit/roles/<id>/ROLE.md`)
        if let Some(gdir) = global_roles_dir {
            reg.merge_roles_dir(gdir, RoleScope::Global)?;
        }

        // Layer 3: Repo (`<root>/.orbit/roles/<id>/ROLE.md`, plus legacy `.orbit/reviewer.md` fallback)
        let repo_roles_dir = root.join(".orbit").join("roles");
        let repo_had_reviewer = repo_roles_dir
            .join("reviewer")
            .join(ROLE_FILE_NAME)
            .exists();
        reg.merge_roles_dir(&repo_roles_dir, RoleScope::Repo)?;
        if !repo_had_reviewer {
            let legacy_reviewer = root.join(".orbit").join("reviewer.md");
            if let Ok(meta) = fs::symlink_metadata(&legacy_reviewer)
                && !meta.file_type().is_symlink()
                && meta.is_file()
            {
                let content = read_bounded_regular_file(&legacy_reviewer)?;
                let trimmed = content.trim();
                if !trimmed.is_empty()
                    && let Some(rev) = reg.roles.get_mut("reviewer")
                {
                    rev.brief = trimmed.to_string();
                    rev.scope = RoleScope::Repo;
                    rev.source_path = Some(legacy_reviewer.to_string_lossy().into_owned());
                }
            }
        }

        // Layer 4: Task-local (`<root>/.orbit/tasks/<task_id>/roles/<id>/ROLE.md`)
        if let Some(tid) = task_id {
            let task_roles_dir = root.join(".orbit").join("tasks").join(tid).join("roles");
            reg.merge_roles_dir(&task_roles_dir, RoleScope::Task)?;
        }

        Ok(reg)
    }

    fn merge_roles_dir(&mut self, dir: &Path, scope: RoleScope) -> Result<(), OrbitError> {
        let Ok(dmeta) = fs::symlink_metadata(dir) else {
            return Ok(());
        };
        if dmeta.file_type().is_symlink() || !dmeta.is_dir() {
            return Ok(());
        }
        let mut entries: Vec<(String, PathBuf)> = fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    return None;
                }
                let path = e.path();
                let meta = fs::symlink_metadata(&path).ok()?;
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return None;
                }
                Some((name, path))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (dir_name, subdir) in entries {
            let role_file = subdir.join(ROLE_FILE_NAME);
            if !role_file.exists() {
                continue;
            }
            let raw = read_bounded_regular_file(&role_file)?;
            let spec = parse_role_markdown(
                &raw,
                scope,
                Some(role_file.to_string_lossy().into_owned()),
                Some(&dir_name),
            )?;
            self.roles.insert(spec.id.clone(), spec);
        }
        Ok(())
    }

    pub fn get(&self, role_id: &str) -> Option<&RoleSpec> {
        let key = role_id.trim().to_ascii_lowercase();
        self.roles.get(&key)
    }

    /// Return roles ordered canonically: built-ins first (`BUILTIN_ROLE_ORDER`), then custom roles
    /// alphabetically.
    pub fn list(&self, include_retired: bool) -> Vec<&RoleSpec> {
        let mut out = Vec::new();
        for &builtin_id in BUILTIN_ROLE_ORDER {
            if let Some(spec) = self.roles.get(builtin_id)
                && (include_retired || spec.status == RoleStatus::Active)
            {
                out.push(spec);
            }
        }
        for (id, spec) in &self.roles {
            if BUILTIN_ROLE_ORDER.contains(&id.as_str()) {
                continue;
            }
            if include_retired || spec.status == RoleStatus::Active {
                out.push(spec);
            }
        }
        out
    }

    /// Validate that `seat_or_role` refers to a registered, active role and return `(SeatKey, &RoleSpec)`.
    pub fn resolve_bindable(&self, seat_or_role: &str) -> Result<(SeatKey, &RoleSpec), OrbitError> {
        let seat_key = SeatKey::parse(seat_or_role)?;
        let Some(spec) = self.roles.get(&seat_key.role) else {
            let active_ids: Vec<&str> = self
                .list(false)
                .into_iter()
                .map(|r| r.id.as_str())
                .collect();
            let mut details = Map::new();
            details.insert("code".to_string(), json!("role_not_registered"));
            details.insert("role".to_string(), json!(seat_key.role));
            details.insert("available_roles".to_string(), json!(active_ids));
            return Err(OrbitError::invalid(format!(
                "role '{}' is not registered (active roles: {})",
                seat_key.role,
                active_ids.join(", ")
            ))
            .with_details(details));
        };
        if spec.status == RoleStatus::Retired {
            let mut details = Map::new();
            details.insert("code".to_string(), json!("role_retired"));
            details.insert("role".to_string(), json!(seat_key.role));
            return Err(OrbitError::invalid(format!(
                "role '{}' is retired; run `orbit role restore {}` before binding",
                seat_key.role, seat_key.role
            ))
            .with_details(details));
        }
        Ok((seat_key, spec))
    }

    /// Targeted role guidance lines for `orbit status --task <id> --role <r>` (progressive disclosure).
    pub fn role_guidance_for(&self, seat_or_role: &str) -> Vec<String> {
        let base_role = match SeatKey::parse(seat_or_role) {
            Ok(sk) => sk.role,
            Err(_) => seat_or_role.trim().to_ascii_lowercase(),
        };
        let Some(spec) = self.roles.get(&base_role) else {
            return Vec::new();
        };
        let mut lines = vec![format!("Role '{}': {}", spec.id, spec.description)];
        if !spec.brief.trim().is_empty() {
            lines.push(spec.brief.trim().to_string());
        }
        lines
    }

    /// Compact 1-line-per-peer capability summary for seats currently bound on a task
    /// (excluding the caller's own seat/role) so Planner and peers immediately know who is
    /// on the task and each peer's 1-line `ROLE.md` purpose without loading unused roles.
    pub fn bound_peers_guidance(
        &self,
        seats: &BTreeMap<String, crate::v5::schema::RoleSeat>,
        caller_seat_or_role: Option<&str>,
    ) -> Vec<String> {
        let caller_key = caller_seat_or_role
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let caller_has_slot = caller_key.as_deref().is_some_and(|k| k.contains(':'));
        let mut lines = Vec::new();
        for seat in seats.values() {
            let sk = seat.seat_key();
            if let Some(ref caller) = caller_key
                && (sk == *caller || (!caller_has_slot && seat.role == *caller))
            {
                continue;
            }
            let desc = self
                .roles
                .get(&seat.role)
                .map(|r| r.description.as_str())
                .unwrap_or("custom role");
            lines.push(format!(
                "Bound peer {} ({}, {}): {}",
                sk,
                seat.session_id,
                seat.liveness.as_str(),
                desc
            ));
        }
        lines
    }
}

fn resolve_role_file_path(
    root: &Path,
    scope: RoleScope,
    task_id: Option<&str>,
    global_roles_dir: Option<&Path>,
    role_id: &str,
) -> Result<PathBuf, OrbitError> {
    let norm_id = check_role_id(role_id)?;
    match scope {
        RoleScope::Builtin => Err(OrbitError::invalid(
            "cannot write directly to builtin scope; choose global, repo, or task",
        )),
        RoleScope::Global => {
            let base = global_roles_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| OrbitGlobalPaths::resolve(None).config_dir.join("roles"));
            Ok(base.join(&norm_id).join(ROLE_FILE_NAME))
        }
        RoleScope::Repo => {
            let canonical = validate_canonical_root(root)?;
            safe_relative_path(
                &canonical,
                &format!(".orbit/roles/{norm_id}/{ROLE_FILE_NAME}"),
                true,
            )
        }
        RoleScope::Task => {
            let tid = task_id
                .ok_or_else(|| OrbitError::invalid("--task is required when scope is 'task'"))?;
            check_task(tid)?;
            let canonical = validate_canonical_root(root)?;
            safe_relative_path(
                &canonical,
                &format!(".orbit/tasks/{tid}/roles/{norm_id}/{ROLE_FILE_NAME}"),
                true,
            )
        }
    }
}

fn write_file_atomic(path: &Path, content: &str) -> Result<(), OrbitError> {
    let parent = path
        .parent()
        .ok_or_else(|| OrbitError::invalid("missing parent directory for ROLE.md"))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".{ROLE_FILE_NAME}.tmp.{}", std::process::id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(content.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Register or update a role's `ROLE.md` file in the chosen writable scope (`global | repo | task`).
pub fn register_role_file(
    root: &Path,
    scope: RoleScope,
    task_id: Option<&str>,
    global_roles_dir: Option<&Path>,
    id: &str,
    description: &str,
    brief: &str,
) -> Result<RoleSpec, OrbitError> {
    let norm_id = check_role_id(id)?;
    let rendered = render_role_markdown(&norm_id, description, RoleStatus::Active, brief)?;
    let path = resolve_role_file_path(root, scope, task_id, global_roles_dir, &norm_id)?;
    write_file_atomic(&path, &rendered)?;
    parse_role_markdown(
        &rendered,
        scope,
        Some(path.to_string_lossy().into_owned()),
        Some(&norm_id),
    )
}

/// Soft-retire or restore a role in the chosen writable scope (`global | repo | task`).
///
/// If retiring a built-in role (or a role inherited from a lower layer) that has no `ROLE.md` yet
/// in the target scope, writes a minimal override `ROLE.md` carrying its current description and
/// brief with the requested `status`.
pub fn set_role_status_file(
    root: &Path,
    scope: RoleScope,
    task_id: Option<&str>,
    global_roles_dir: Option<&Path>,
    id: &str,
    status: RoleStatus,
) -> Result<RoleSpec, OrbitError> {
    let norm_id = check_role_id(id)?;
    let path = resolve_role_file_path(root, scope, task_id, global_roles_dir, &norm_id)?;
    let existing_spec = if path.exists() {
        let raw = read_bounded_regular_file(&path)?;
        parse_role_markdown(
            &raw,
            scope,
            Some(path.to_string_lossy().into_owned()),
            Some(&norm_id),
        )?
    } else {
        // Resolve the inherited spec ONLY from layers strictly below `scope` so retiring
        // at a lower layer (e.g. `--scope global`) never leaks repo- or task-only briefs upward.
        let lower_reg = match scope {
            RoleScope::Global => RoleRegistry::builtins_only(),
            RoleScope::Repo => {
                let mut reg = RoleRegistry::builtins_only();
                if let Some(gdir) = global_roles_dir {
                    reg.merge_roles_dir(gdir, RoleScope::Global)?;
                } else {
                    let gdir = OrbitGlobalPaths::resolve(None).config_dir.join("roles");
                    reg.merge_roles_dir(&gdir, RoleScope::Global)?;
                }
                reg
            }
            RoleScope::Task => RoleRegistry::load_with_global_dir(root, None, global_roles_dir)?,
            RoleScope::Builtin => {
                return Err(OrbitError::invalid(
                    "cannot write directly to builtin scope; choose global, repo, or task",
                ));
            }
        };
        lower_reg.get(&norm_id).cloned().ok_or_else(|| {
            OrbitError::invalid(format!(
                "role '{norm_id}' does not exist in '{}' or lower layers; register it first",
                scope.as_str()
            ))
        })?
    };

    let rendered = render_role_markdown(
        &norm_id,
        &existing_spec.description,
        status,
        &existing_spec.brief,
    )?;
    write_file_atomic(&path, &rendered)?;
    parse_role_markdown(
        &rendered,
        scope,
        Some(path.to_string_lossy().into_owned()),
        Some(&norm_id),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("orbit-roles-test-{label}-{nanos}"));
        fs::create_dir_all(dir.join(".orbit")).unwrap();
        fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn seat_key_parsing_and_validation() {
        let sk = SeatKey::parse("executor").unwrap();
        assert_eq!(sk.role, "executor");
        assert_eq!(sk.slot, None);
        assert_eq!(sk.as_key(), "executor");

        let sk2 = SeatKey::parse("Reviewer:Security_1").unwrap();
        assert_eq!(sk2.role, "reviewer");
        assert_eq!(sk2.slot.as_deref(), Some("security_1"));
        assert_eq!(sk2.as_key(), "reviewer:security_1");

        let sk3 = SeatKey::from_parts("executor", Some("backend")).unwrap();
        assert_eq!(sk3.as_key(), "executor:backend");

        assert!(SeatKey::from_parts("executor:a", Some("b")).is_err());
        assert!(SeatKey::parse("human").is_err());
        assert!(SeatKey::parse("system").is_err());
        assert!(SeatKey::parse("executor:").is_err());
        assert!(SeatKey::parse("executor:a:b").is_err());
        assert!(SeatKey::parse("123role").is_err());
    }

    #[test]
    fn strict_frontmatter_rejects_unknown_keys_and_dir_mismatch() {
        let ok_md = "---\nid: security_reviewer\ndescription: Audit auth and secrets\n---\nCheck trust boundaries.\n";
        let spec =
            parse_role_markdown(ok_md, RoleScope::Repo, None, Some("security_reviewer")).unwrap();
        assert_eq!(spec.id, "security_reviewer");
        assert_eq!(spec.status, RoleStatus::Active);
        assert_eq!(spec.brief, "Check trust boundaries.");

        // Unknown frontmatter key fails loudly.
        let bad_key = "---\nid: qa\ndesc: typo key\n---\nBody\n";
        let err = parse_role_markdown(bad_key, RoleScope::Repo, None, Some("qa")).unwrap_err();
        assert!(err.to_string().contains("unknown frontmatter key 'desc'"));

        // Mismatched directory name fails.
        let mismatch =
            parse_role_markdown(ok_md, RoleScope::Repo, None, Some("other_dir")).unwrap_err();
        assert!(
            mismatch
                .to_string()
                .contains("does not match parent directory")
        );

        // Reserved id fails.
        let reserved = "---\nid: human\ndescription: Not allowed\n---\n";
        assert!(parse_role_markdown(reserved, RoleScope::Repo, None, Some("human")).is_err());
    }

    #[test]
    fn four_layer_precedence_and_legacy_reviewer_fallback() {
        let root = tmp_root("precedence");
        let global_dir = root.join("global-roles");
        fs::create_dir_all(&global_dir).unwrap();

        // Global custom role + global override of reviewer
        register_role_file(
            &root,
            RoleScope::Global,
            None,
            Some(&global_dir),
            "qa",
            "Global QA",
            "Global QA brief",
        )
        .unwrap();
        register_role_file(
            &root,
            RoleScope::Global,
            None,
            Some(&global_dir),
            "reviewer",
            "Global Reviewer",
            "Global reviewer brief",
        )
        .unwrap();

        // Legacy `.orbit/reviewer.md` overrides brief when `.orbit/roles/reviewer/ROLE.md` is absent
        fs::write(
            root.join(".orbit/reviewer.md"),
            "Repo legacy reviewer rules",
        )
        .unwrap();
        let reg_legacy =
            RoleRegistry::load_with_global_dir(&root, None, Some(&global_dir)).unwrap();
        assert_eq!(
            reg_legacy.get("reviewer").unwrap().brief,
            "Repo legacy reviewer rules"
        );
        assert_eq!(reg_legacy.get("qa").unwrap().scope, RoleScope::Global);
        assert!(reg_legacy.get("tracker").is_some());

        // Repo `.orbit/roles/reviewer/ROLE.md` wins over global and legacy `.orbit/reviewer.md`
        register_role_file(
            &root,
            RoleScope::Repo,
            None,
            Some(&global_dir),
            "reviewer",
            "Repo Reviewer",
            "Repo canonical reviewer brief",
        )
        .unwrap();

        // Task-local `.orbit/tasks/demo/roles/qa/ROLE.md` wins over global
        register_role_file(
            &root,
            RoleScope::Task,
            Some("demo"),
            Some(&global_dir),
            "qa",
            "Task QA",
            "Task-only QA brief",
        )
        .unwrap();

        let reg =
            RoleRegistry::load_with_global_dir(&root, Some("demo"), Some(&global_dir)).unwrap();
        assert_eq!(reg.get("reviewer").unwrap().description, "Repo Reviewer");
        assert_eq!(
            reg.get("reviewer").unwrap().brief,
            "Repo canonical reviewer brief"
        );
        assert_eq!(reg.get("qa").unwrap().description, "Task QA");
        assert_eq!(reg.get("qa").unwrap().scope, RoleScope::Task);

        // Without task_id, `qa` falls back to global.
        let reg_no_task =
            RoleRegistry::load_with_global_dir(&root, None, Some(&global_dir)).unwrap();
        assert_eq!(reg_no_task.get("qa").unwrap().description, "Global QA");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn retire_and_restore_blocks_binding_but_preserves_guidance() {
        let root = tmp_root("retire");
        let global_dir = root.join("global-roles");
        register_role_file(
            &root,
            RoleScope::Repo,
            None,
            Some(&global_dir),
            "scout",
            "Codebase scout",
            "Map modules before planning.",
        )
        .unwrap();

        set_role_status_file(
            &root,
            RoleScope::Repo,
            None,
            Some(&global_dir),
            "scout",
            RoleStatus::Retired,
        )
        .unwrap();

        let reg = RoleRegistry::load_with_global_dir(&root, None, Some(&global_dir)).unwrap();
        assert!(reg.list(false).iter().all(|r| r.id != "scout"));
        assert!(reg.list(true).iter().any(|r| r.id == "scout"));
        assert!(reg.resolve_bindable("scout").is_err());
        assert!(!reg.role_guidance_for("scout").is_empty());

        set_role_status_file(
            &root,
            RoleScope::Repo,
            None,
            Some(&global_dir),
            "scout",
            RoleStatus::Active,
        )
        .unwrap();
        let reg2 = RoleRegistry::load_with_global_dir(&root, None, Some(&global_dir)).unwrap();
        assert!(reg2.resolve_bindable("scout:1").is_ok());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn oversized_role_brief_rejected_before_writing_and_tab_hash_round_trips() {
        let root = tmp_root("bounds");
        let global_dir = root.join("global-roles");

        // Tab + '#' in description must survive YAML scalar round-trip losslessly.
        let desc = "Audit PRs\t#security checks";
        let spec = register_role_file(
            &root,
            RoleScope::Repo,
            None,
            Some(&global_dir),
            "sec_audit",
            desc,
            "Verify boundaries.",
        )
        .unwrap();
        assert_eq!(spec.description, desc);
        let reg = RoleRegistry::load_with_global_dir(&root, None, Some(&global_dir)).unwrap();
        assert_eq!(reg.get("sec_audit").unwrap().description, desc);

        // Oversized >32 KiB brief must fail BEFORE writing an unreadable ROLE.md.
        let huge_brief = "x".repeat((MAX_ROLE_FILE_BYTES as usize) + 64);
        let err = register_role_file(
            &root,
            RoleScope::Repo,
            None,
            Some(&global_dir),
            "oversized_role",
            "Too big",
            &huge_brief,
        )
        .unwrap_err();
        assert!(err.to_string().contains("exceeds"));
        assert!(!root.join(".orbit/roles/oversized_role/ROLE.md").exists());
        // Registry remains readable afterwards.
        assert!(RoleRegistry::load_with_global_dir(&root, None, Some(&global_dir)).is_ok());

        // Bound-peers guidance excludes caller seat while surfacing sibling slots & specialists.
        let make_seat =
            |role: &str, slot: Option<&str>, session_id: &str| crate::v5::schema::RoleSeat {
                role: role.to_string(),
                slot: slot.map(str::to_string),
                session_id: session_id.to_string(),
                harness: None,
                transport: None,
                liveness: crate::v5::schema::LivenessState::Live,
                host: None,
                pid: None,
                handle: None,
                termd_generation: None,
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                updated_at: String::new(),
            };
        let mut seats = BTreeMap::new();
        seats.insert(
            "planner".to_string(),
            make_seat("planner", None, "planner/p1"),
        );
        seats.insert(
            "reviewer".to_string(),
            make_seat("reviewer", None, "reviewer/pi-rex"),
        );
        seats.insert(
            "executor:backend".to_string(),
            make_seat("executor", Some("backend"), "executor:backend/e1"),
        );
        seats.insert(
            "executor:ui".to_string(),
            make_seat("executor", Some("ui"), "executor:ui/e2"),
        );
        let planner_peers = reg.bound_peers_guidance(&seats, Some("planner"));
        assert_eq!(planner_peers.len(), 3);
        assert!(planner_peers.iter().any(|l| {
            l.contains("Bound peer reviewer (reviewer/pi-rex, live): Independent read-only audit")
        }));
        let backend_peers = reg.bound_peers_guidance(&seats, Some("executor:backend"));
        assert!(
            backend_peers
                .iter()
                .any(|l| l.contains("Bound peer executor:ui (executor:ui/e2, live):"))
        );
        assert!(
            !backend_peers
                .iter()
                .any(|l| l.contains("Bound peer executor:backend"))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn retire_lower_scope_never_leaks_higher_layer_brief() {
        let root = tmp_root("retire_scope_isolation");
        let global_dir = root.join("global-roles");
        fs::create_dir_all(&global_dir).unwrap();

        // Register a repo-scoped override of `reviewer` containing repo-private text.
        register_role_file(
            &root,
            RoleScope::Repo,
            None,
            Some(&global_dir),
            "reviewer",
            "REPO ONLY reviewer desc",
            "REPO ONLY secret brief",
        )
        .unwrap();

        // Retiring `reviewer` in global scope must copy ONLY the builtin spec, never the repo override.
        let global_retired = set_role_status_file(
            &root,
            RoleScope::Global,
            None,
            Some(&global_dir),
            "reviewer",
            RoleStatus::Retired,
        )
        .unwrap();
        assert_eq!(global_retired.status, RoleStatus::Retired);
        assert!(!global_retired.description.contains("REPO ONLY"));
        assert!(!global_retired.brief.contains("REPO ONLY"));
        let raw_global =
            fs::read_to_string(global_dir.join("reviewer").join(ROLE_FILE_NAME)).unwrap();
        assert!(!raw_global.contains("REPO ONLY"), "{raw_global}");

        // Retiring a repo-only custom role in global scope must fail rather than leaking it globally.
        register_role_file(
            &root,
            RoleScope::Repo,
            None,
            Some(&global_dir),
            "repo_only_role",
            "Repo custom",
            "Private repo instructions",
        )
        .unwrap();
        assert!(
            set_role_status_file(
                &root,
                RoleScope::Global,
                None,
                Some(&global_dir),
                "repo_only_role",
                RoleStatus::Retired,
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&root);
    }
}
