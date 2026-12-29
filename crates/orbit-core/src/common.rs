//! Shared helpers used across `v4`, `v5`, `storage`, and `install`.
//!
//! Moved out of `v4` in RFC 0006 PR 2; the original `v4` modules re-export them so every
//! existing `orbit_core::v4::...` caller path keeps compiling unchanged.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::OrbitError;
use crate::model::{TaskSummary, WorkspaceResolution};
use crate::root::{ROOT_INDEX, STATE_DIR};
use crate::v4::reader::SHARED_REL;

pub(crate) const VALID_ROLES: &[&str] = &["planner", "executor", "reviewer", "solo"];

pub fn is_valid_task_id(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    let bytes = value.as_bytes();
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    if bytes.ends_with(b"_") {
        return false;
    }
    let mut prev_underscore = false;
    for &b in bytes {
        if b == b'_' {
            if prev_underscore {
                return false;
            }
            prev_underscore = true;
        } else if b.is_ascii_lowercase() || b.is_ascii_digit() {
            prev_underscore = false;
        } else {
            return false;
        }
    }
    true
}

pub fn check_task(value: &str) -> Result<(), OrbitError> {
    if !is_valid_task_id(value) {
        return Err(OrbitError::invalid(
            "task must be snake_case, start with a letter, and be <=64 characters",
        ));
    }
    Ok(())
}

pub fn is_valid_session(value: &str) -> bool {
    if value.is_empty() || value.len() > 140 {
        return false;
    }
    let rest = if let Some((role, rem)) = value.split_once('/') {
        if !VALID_ROLES.contains(&role) {
            return false;
        }
        rem
    } else {
        value
    };
    if rest.is_empty() || rest.len() > 128 {
        return false;
    }
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn sanitize_line(value: &str, max_len: usize) -> String {
    if value.is_empty() {
        return String::new();
    }
    let mut cleaned = String::with_capacity(value.len());
    for ch in value.chars() {
        let code = ch as u32;
        if matches!(ch, '\r' | '\n' | '\t') {
            cleaned.push(' ');
        } else if code < 32
            || code == 127
            || (0x80..0xA0).contains(&code)
            || ch == '\u{2028}'
            || ch == '\u{2029}'
        {
            continue;
        } else {
            cleaned.push(ch);
        }
    }
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let char_count = collapsed.chars().count();
    if char_count > max_len && max_len > 0 {
        let mut out: String = collapsed.chars().take(max_len - 1).collect();
        out.push('…');
        out
    } else {
        collapsed
    }
}

// --- Shared helpers moved from `v4/workspace.rs` ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageFileResolution {
    pub rel: String,
    pub path: String,
    pub exists: bool,
}

fn parse_stage_key(name: &str) -> Option<(u64, String)> {
    let mut clean = name.trim().to_ascii_lowercase();
    if let Some(stripped) = clean.strip_suffix(".md") {
        clean = stripped.to_string();
    }
    let rest = if let Some(r) = clean.strip_prefix("stage_") {
        r
    } else if let Some(r) = clean.strip_prefix("stage-") {
        r
    } else if let Some(r) = clean.strip_prefix("stage") {
        if r.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            r
        } else {
            return None;
        }
    } else {
        clean.as_str()
    };

    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    let num: u64 = rest[..digits_len].parse().ok()?;
    let after = &rest[digits_len..];
    let slug = if after.is_empty() {
        String::new()
    } else {
        let s = after
            .strip_prefix('_')
            .or_else(|| after.strip_prefix('-'))?;
        s.replace('-', "_").trim_matches('_').to_string()
    };
    Some((num, slug))
}

fn is_valid_stage_token(token: &str) -> bool {
    if token.is_empty() || token.len() > 64 {
        return false;
    }
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Resolve a `- Stage:` value to a concrete `.orbit/tasks/<task>/stages/*.md` file.
///
/// Supports exact stems (`02_foo`), paths (`stages/02_foo.md`), and `stage_N` / `stage_N_slug`
/// prefix variants matching `0N_slug.md` (mirroring `coord_lib/tasks.py::_resolve_stage_file`).
pub fn resolve_stage_file(root: &Path, task: &str, stage_val: &str) -> Option<StageFileResolution> {
    let raw = stage_val.trim_matches(|c: char| c == '`' || c.is_whitespace());
    if raw.is_empty() || raw.eq_ignore_ascii_case("single_stage") {
        return None;
    }
    let norm = raw.replace('\\', "/");
    let leaf = norm.rsplit('/').next().unwrap_or(norm.as_str());
    if !is_valid_stage_token(leaf) {
        return None;
    }

    let fname = if leaf.ends_with(".md") {
        leaf.to_string()
    } else {
        format!("{leaf}.md")
    };
    let direct_rel = format!("{STATE_DIR}/tasks/{task}/stages/{fname}");
    let direct_path = root.join(&direct_rel);
    if let Ok(meta) = fs::symlink_metadata(&direct_path)
        && !meta.file_type().is_symlink()
        && meta.is_file()
    {
        return Some(StageFileResolution {
            rel: direct_rel,
            path: direct_path.to_string_lossy().to_string(),
            exists: true,
        });
    }

    if let Some((t_num, t_slug)) = parse_stage_key(leaf) {
        let stages_dir = root.join(format!("{STATE_DIR}/tasks/{task}/stages"));
        if let Ok(dmeta) = fs::symlink_metadata(&stages_dir)
            && !dmeta.file_type().is_symlink()
            && dmeta.is_dir()
            && let Ok(entries) = fs::read_dir(&stages_dir)
        {
            let mut names: Vec<String> = entries
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') || !name.ends_with(".md") {
                        return None;
                    }
                    let meta = fs::symlink_metadata(e.path()).ok()?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return None;
                    }
                    Some(name)
                })
                .collect();
            names.sort();

            let mut matches = Vec::new();
            for cand in names {
                if let Some((c_num, c_slug)) = parse_stage_key(&cand)
                    && c_num == t_num
                    && (t_slug.is_empty() || t_slug == c_slug)
                {
                    matches.push(cand);
                }
            }
            if matches.len() == 1 {
                let matched = &matches[0];
                let rel = format!("{STATE_DIR}/tasks/{task}/stages/{matched}");
                let path = stages_dir.join(matched);
                return Some(StageFileResolution {
                    rel,
                    path: path.to_string_lossy().to_string(),
                    exists: true,
                });
            }
        }
    }

    Some(StageFileResolution {
        rel: direct_rel,
        path: direct_path.to_string_lossy().to_string(),
        exists: false,
    })
}

/// Defensively resolve `- Workspace:` from `state.md` to a real directory.
/// Supports both Git worktrees and non-Git directories, falling back to `root`
/// with a soft warning if missing.
pub fn resolve_workspace(root: &Path, raw_workspace: &str) -> WorkspaceResolution {
    let norm_root = root.to_string_lossy().trim_end_matches('/').to_string();
    let raw = raw_workspace.trim();
    if raw.is_empty() || raw == "(current workspace)" || raw == "-" {
        return WorkspaceResolution {
            path: norm_root,
            is_worktree: false,
            warning: None,
        };
    }

    let mut cleaned = raw.trim_matches('`').trim();
    // Strip trailing parenthetical note like " (branch feat/x)".
    if cleaned.ends_with(')')
        && let Some(idx) = cleaned.rfind(" (")
    {
        cleaned = cleaned[..idx].trim();
    }
    if cleaned.is_empty() || cleaned == "(current workspace)" {
        return WorkspaceResolution {
            path: norm_root,
            is_worktree: false,
            warning: None,
        };
    }

    let candidate = if let Some(rest) = cleaned.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join(rest)
        } else {
            PathBuf::from(cleaned)
        }
    } else {
        let p = PathBuf::from(cleaned);
        if p.is_absolute() { p } else { root.join(p) }
    };

    match fs::canonicalize(&candidate) {
        Ok(canon) if canon.is_dir() => {
            let path_str = canon.to_string_lossy().trim_end_matches('/').to_string();
            let is_worktree = path_str != norm_root;
            WorkspaceResolution {
                path: path_str,
                is_worktree,
                warning: None,
            }
        }
        _ => WorkspaceResolution {
            path: norm_root,
            is_worktree: false,
            warning: Some(format!(
                "workspace directory missing ({raw}); using repo root"
            )),
        },
    }
}

pub const PICKUP_PROMPT_TEMPLATE: &str = include_str!("prompts/pickup_prompt.txt");

/// Build the canonical 1-line pickup prompt matching `coord.py handoff --print-prompt`.
pub fn build_pickup_prompt(task: &TaskSummary, root: &Path) -> String {
    let board = format!("{STATE_DIR}/tasks/{}/state.md", task.task);
    let stage_part = match resolve_stage_file(root, &task.task, &task.stage) {
        Some(res) if res.exists => format!(" and {}", res.rel),
        _ => String::new(),
    };
    let rev_short: String = task.board_revision.chars().take(12).collect();
    let rev_part = if rev_short.is_empty() {
        String::new()
    } else {
        format!(" (rev={rev_short})")
    };
    let next_text = if task.next.trim().is_empty() {
        "continue task"
    } else {
        task.next.trim()
    };
    PICKUP_PROMPT_TEMPLATE
        .replace("{task}", &task.task)
        .replace("{board}", &board)
        .replace("{stage_part}", &stage_part)
        .replace("{rev_part}", &rev_part)
        .replace("{next_text}", next_text)
}

// --- Helpers moved from `v4/watch.rs` ---

fn stat_token(path: &Path) -> String {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return "-".to_string();
    };
    let (secs, nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    format!("{secs}.{nanos}:{}", meta.len())
}

/// Compute a cheap GPFS/NFS-safe mtime+size signature covering `ORBIT.md`,
/// `.orbit/shared/README.md`, `.orbit/tasks/`, and each task's dir, `state.md`,
/// and `stages/` directory (mirroring `ui/orbit-ui/nvim/lua/orbit/watch.lua`).
pub fn compute_signature(root: &Path) -> String {
    let mut parts = vec![
        format!("cw:{}", stat_token(&root.join(ROOT_INDEX))),
        format!("sh:{}", stat_token(&root.join(SHARED_REL))),
        format!(
            "td:{}",
            stat_token(&root.join(format!("{STATE_DIR}/tasks")))
        ),
    ];

    let tasks_dir = root.join(format!("{STATE_DIR}/tasks"));
    if let Ok(entries) = fs::read_dir(&tasks_dir) {
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let meta = fs::symlink_metadata(e.path()).ok()?;
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    Some(e.file_name().to_string_lossy().to_string())
                } else {
                    None
                }
            })
            .collect();
        names.sort();

        for name in names {
            let tdir = tasks_dir.join(&name);
            let dtok = stat_token(&tdir);
            if dtok != "-" {
                parts.push(format!("{name}/d:{dtok}"));
            }
            let board_tok = stat_token(&tdir.join("state.md"));
            if board_tok != "-" {
                parts.push(format!("{name}:{board_tok}"));
            }
            let stages_tok = stat_token(&tdir.join("stages"));
            if stages_tok != "-" {
                parts.push(format!("{name}/st:{stages_tok}"));
            }
        }
    }

    parts.join("|")
}

/// Return `true` if `path` is an Orbit-managed read-only protected file (`orbit/PROTOCOL.md` §2.2).
///
/// Protected files: `ORBIT.md`, `.orbit/shared/README.md`, `.orbit/tasks/README.md`,
/// `.orbit/tasks/*/state.md`, and `.orbit/tasks/*/runs/**`.
pub fn is_protected_path(root: &Path, path: &Path) -> bool {
    let rel = match path.strip_prefix(root) {
        Ok(r) => r.to_string_lossy().replace('\\', "/"),
        Err(_) => return false,
    };
    if rel == "ORBIT.md" || rel == ".orbit/shared/README.md" || rel == ".orbit/tasks/README.md" {
        return true;
    }
    if let Some(rest) = rel.strip_prefix(".orbit/tasks/") {
        let mut parts = rest.split('/');
        let _task_id = parts.next();
        match parts.next() {
            Some("state.md") => return parts.next().is_none(),
            Some("runs") => return true,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TaskSummary;

    #[test]
    fn parses_stage_prefixes() {
        assert_eq!(parse_stage_key("02_foo.md"), Some((2, "foo".to_string())));
        assert_eq!(parse_stage_key("stage_2_foo"), Some((2, "foo".to_string())));
        assert_eq!(parse_stage_key("stage-02"), Some((2, String::new())));
        assert_eq!(parse_stage_key("single_stage"), None);
    }

    #[test]
    fn protected_paths_match_protocol_contract() {
        let root = Path::new("/repo");
        assert!(is_protected_path(root, Path::new("/repo/ORBIT.md")));
        assert!(is_protected_path(
            root,
            Path::new("/repo/.orbit/shared/README.md")
        ));
        assert!(is_protected_path(
            root,
            Path::new("/repo/.orbit/tasks/README.md")
        ));
        assert!(is_protected_path(
            root,
            Path::new("/repo/.orbit/tasks/demo/state.md")
        ));
        assert!(is_protected_path(
            root,
            Path::new("/repo/.orbit/tasks/demo/runs/r1/out.log")
        ));
        assert!(!is_protected_path(
            root,
            Path::new("/repo/.orbit/tasks/demo/stages/01_plan.md")
        ));
        assert!(!is_protected_path(
            root,
            Path::new("/repo/.orbit/tasks/demo/README.md")
        ));
        assert!(!is_protected_path(root, Path::new("/repo/src/main.rs")));
    }

    #[test]
    fn compute_signature_changes_when_task_board_changes() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("orbit-common-watch-test-{nanos}"));
        let tdir = dir.join(".orbit/tasks/demo");
        fs::create_dir_all(&tdir).unwrap();
        let board = tdir.join("state.md");
        fs::write(&board, "# Task: demo\n").unwrap();
        let sig1 = compute_signature(&dir);
        fs::write(&board, "# Task: demo\n- State: running\n").unwrap();
        let sig2 = compute_signature(&dir);
        assert_ne!(sig1, sig2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pickup_prompt_template_is_byte_identical_to_legacy_format() {
        let root = std::env::temp_dir().join("orbit-common-pickup-test");
        let task = TaskSummary {
            task: "demo".to_string(),
            mode: "cowork".to_string(),
            state: "ready".to_string(),
            stage: "single_stage".to_string(),
            workspace: "(current workspace)".to_string(),
            board_revision: "de94020b194595a0b46f3845".to_string(),
            next: "executor — run checks".to_string(),
            owner: String::new(),
            planner: "planner/p1".to_string(),
            executors: String::new(),
            blocked: String::new(),
            handoff_count: None,
            decision_count: None,
            archived_only: None,
            attention_reasons: Vec::new(),
        };
        let prompt = build_pickup_prompt(&task, &root);
        assert_eq!(
            prompt,
            "Work on task demo: read ORBIT.md and .orbit/tasks/demo/state.md (rev=de94020b1945), then pick up Next (executor — run checks)."
        );
    }
}
