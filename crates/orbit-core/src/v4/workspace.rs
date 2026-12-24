use std::fs;
use std::path::{Path, PathBuf};

use crate::model::{TaskSummary, WorkspaceResolution};
use crate::root::STATE_DIR;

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
    format!(
        "Work on task {}: read ORBIT.md and {board}{stage_part}{rev_part}, then pick up Next ({next_text}).",
        task.task
    )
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
    fn parses_stage_prefixes() {
        assert_eq!(parse_stage_key("02_foo.md"), Some((2, "foo".to_string())));
        assert_eq!(parse_stage_key("stage_2_foo"), Some((2, "foo".to_string())));
        assert_eq!(parse_stage_key("stage-02"), Some((2, String::new())));
        assert_eq!(parse_stage_key("single_stage"), None);
    }
}
