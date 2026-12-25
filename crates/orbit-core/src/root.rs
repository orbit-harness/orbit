use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::OrbitError;

pub const ROOT_INDEX: &str = "ORBIT.md";
pub const STATE_DIR: &str = ".orbit";

/// Resolve the canonical Orbit coordination root.
///
/// Priority:
/// 1. Explicit `--root` path
/// 2. `ORBIT_TARGET_ROOT` environment variable (if non-empty)
/// 3. Nearest ancestor of `cwd` containing `ORBIT.md` or `.orbit/` (supports non-Git folders!)
/// 4. `git -C <cwd> rev-parse --path-format=absolute --git-common-dir` (handles linked worktrees)
pub fn resolve_root(
    explicit_root: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<PathBuf, OrbitError> {
    if let Some(root) = explicit_root {
        return validate_canonical_root(root);
    }
    if let Ok(env_root) = std::env::var("ORBIT_TARGET_ROOT") {
        let trimmed = env_root.trim();
        if !trimmed.is_empty() {
            return validate_canonical_root(Path::new(trimmed));
        }
    }

    let base = match cwd {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir()
            .map_err(|e| OrbitError::invalid(format!("cannot determine cwd: {e}")))?,
    };
    let abs_base = fs::canonicalize(&base)
        .map_err(|e| OrbitError::invalid(format!("invalid working directory: {e}")))?;

    // Check Git common dir first when inside a linked worktree so we never bind to
    // a linked worktree copy instead of the canonical Git common root.
    if let Some(git_root) = detect_git_common_root(&abs_base)? {
        if git_root.join(ROOT_INDEX).is_file() || git_root.join(STATE_DIR).is_dir() {
            return validate_canonical_root(&git_root);
        }
        // If Git common root doesn't have Orbit yet, still check if an ancestor inside
        // or above has an explicit non-Git Orbit root; otherwise return git_root.
        if let Some(ancestor) = find_orbit_ancestor(&abs_base) {
            return validate_canonical_root(&ancestor);
        }
        return validate_canonical_root(&git_root);
    }

    // Non-Git workspace fallback: walk ancestors for ORBIT.md or .orbit/.
    if let Some(ancestor) = find_orbit_ancestor(&abs_base) {
        return validate_canonical_root(&ancestor);
    }

    Err(OrbitError::invalid(
        "not inside an Orbit workspace or Git worktree; run 'orbit init' in this directory first or pass --root <path>",
    ))
}

fn find_orbit_ancestor(start: &Path) -> Option<PathBuf> {
    for ancestor in start.ancestors() {
        let index = ancestor.join(ROOT_INDEX);
        let state = ancestor.join(STATE_DIR);
        if index.is_file() || state.is_dir() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn detect_git_common_root(base: &Path) -> Result<Option<PathBuf>, OrbitError> {
    let output = match Command::new("git")
        .arg("-C")
        .arg(base)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
    {
        Ok(out) => out,
        Err(_) => return Ok(None),
    };
    if !output.status.success() {
        return Ok(None);
    }
    let common_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if common_str.is_empty() {
        return Ok(None);
    }
    let common = PathBuf::from(common_str);
    if common.file_name().and_then(|s| s.to_str()) != Some(".git") {
        return Ok(None);
    }
    let parent = common
        .parent()
        .ok_or_else(|| OrbitError::invalid("cannot infer workspace root from Git common dir"))?;
    let resolved = fs::canonicalize(parent)
        .map_err(|e| OrbitError::invalid(format!("cannot canonicalize Git root: {e}")))?;
    Ok(Some(resolved))
}

/// Validate that `root` is a real, canonical directory with no symlink segments.
pub fn validate_canonical_root(root: &Path) -> Result<PathBuf, OrbitError> {
    let expanded = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()?.join(root)
    };

    // Reject dot segments (`..` or `.`) explicitly matching `coord_lib/store.py`.
    for comp in expanded.components() {
        if matches!(comp, Component::ParentDir | Component::CurDir) {
            return Err(OrbitError::invalid(
                "use the real canonical root, without symlinks or dot segments",
            ));
        }
    }

    let canonical = fs::canonicalize(&expanded).map_err(|_| {
        OrbitError::invalid("coordination root and its parents must be real directories")
    })?;

    if canonical != expanded {
        return Err(OrbitError::invalid(
            "use the real canonical root, without symlinks or dot segments",
        ));
    }

    let meta = fs::symlink_metadata(&canonical)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(OrbitError::invalid(
            "coordination root and its parents must be real directories",
        ));
    }

    for ancestor in canonical.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let ameta = fs::symlink_metadata(ancestor)?;
        if ameta.file_type().is_symlink() || !ameta.is_dir() {
            return Err(OrbitError::invalid(
                "coordination root and its parents must be real directories",
            ));
        }
    }

    Ok(canonical)
}

/// Safely resolve a relative path inside `root`, rejecting `..`, absolute paths,
/// symlinks, cross-mount jumps (Unix), and hardlinked regular files (Unix).
pub fn safe_relative_path(
    root: &Path,
    relative: &str,
    create_parents: bool,
) -> Result<PathBuf, OrbitError> {
    let rel = Path::new(relative);
    if rel.is_absolute() {
        return Err(OrbitError::invalid("unsafe relative path"));
    }
    let parts: Vec<&std::ffi::OsStr> = rel
        .components()
        .map(|c| match c {
            Component::Normal(p) => Ok(p),
            _ => Err(OrbitError::invalid("unsafe relative path")),
        })
        .collect::<Result<_, _>>()?;
    if parts.is_empty() {
        return Err(OrbitError::invalid("unsafe relative path"));
    }

    #[cfg(unix)]
    let root_dev = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(root)?.dev()
    };

    let mut current = root.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        current.push(part);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(OrbitError::invalid(
                        "symlink destinations and parents are not supported",
                    ));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if meta.dev() != root_dev {
                        return Err(OrbitError::invalid(
                            "coordination paths cannot cross mounts",
                        ));
                    }
                    if is_last && (!meta.is_file() || meta.nlink() != 1) {
                        return Err(OrbitError::invalid(
                            "target must be a regular, non-hardlinked file",
                        ));
                    }
                }
                if !is_last && !meta.is_dir() {
                    return Err(OrbitError::invalid("non-directory parent"));
                }
                #[cfg(not(unix))]
                if is_last && !meta.is_file() {
                    return Err(OrbitError::invalid(
                        "target must be a regular, non-hardlinked file",
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if create_parents && !is_last {
                    fs::create_dir(&current)?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&current, fs::Permissions::from_mode(0o700));
                    }
                }
            }
            Err(err) => return Err(OrbitError::from(err)),
        }
    }

    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("orbit-root-test-{tag}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn resolves_non_git_ancestor_root() {
        let base = temp_dir("nongit");
        fs::write(base.join(ROOT_INDEX), "# ORBIT\n").unwrap();
        let nested = base.join("docs").join("sub");
        fs::create_dir_all(&nested).unwrap();

        let resolved = resolve_root(None, Some(&nested)).unwrap();
        assert_eq!(resolved, base);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_dot_segments_in_explicit_root() {
        let base = temp_dir("dotseg");
        let bad = base.join("sub").join("..");
        let err = validate_canonical_root(&bad).unwrap_err();
        assert_eq!(err.code, 2);

        let _ = fs::remove_dir_all(&base);
    }
}
