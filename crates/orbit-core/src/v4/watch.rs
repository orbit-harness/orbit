use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::root::{ROOT_INDEX, STATE_DIR};
use crate::v4::reader::SHARED_REL;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn signature_changes_when_task_board_changes() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("orbit-watch-test-{nanos}"));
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
}
