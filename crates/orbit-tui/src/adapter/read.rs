use super::*;

pub fn is_v5_task(root: &Path, task_id: &str) -> bool {
    root.join(STATE_DIR)
        .join("tasks")
        .join(task_id)
        .join(V5_STATE_FILE)
        .is_file()
}

pub fn is_v5_repo(root: &Path) -> bool {
    if root.join(V5_CLAIMS_REL).is_file() {
        return true;
    }
    let tasks_dir = root.join(STATE_DIR).join("tasks");
    if let Ok(entries) = fs::read_dir(tasks_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && entry.file_name().to_str().is_some_and(is_valid_task_id)
                && path.join(V5_STATE_FILE).is_file()
            {
                return true;
            }
        }
    }
    false
}

/// Load `GlobalStatus` using v5 `JsonlDirStorage(ReadOnly)` when v5 is present,
/// falling back cleanly to the v4 Markdown reader on unmigrated repos.
pub fn load_status_auto(root: &Path) -> Result<GlobalStatus, OrbitError> {
    if is_v5_repo(root) {
        let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly)?;
        ro.global_status(true, false)
    } else {
        read_global_status(root, true, false)
    }
}

/// Load rich v5 task metadata (`cards`, `slices`, `seats`, `execution_mode`) strictly read-only.
pub fn load_v5_task_detail(root: &Path, task_id: &str) -> Option<TaskStateV5> {
    if !is_v5_task(root, task_id) {
        return None;
    }
    let ro = JsonlDirStorage::open(root, OpenMode::ReadOnly).ok()?;
    ro.get_task(task_id).ok()
}

/// Strictly read-only listing of bound `.orbit/sessions.json` seats for a task with live 3-valued liveness.
pub fn load_task_sessions(root: &Path, task_id: &str) -> Vec<SessionRecord> {
    if !is_v5_task(root, task_id) {
        return Vec::new();
    }
    list_sessions(root, Some(task_id)).unwrap_or_default()
}

/// Strictly read-only listing of all bound `.orbit/sessions.json` seats across tasks.
pub fn load_all_sessions(root: &Path) -> Vec<SessionRecord> {
    list_sessions(root, None).unwrap_or_default()
}

/// Live slice-backed progress summary for a numbered stage (`stages/NN_*.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageProgress {
    pub stage_num: u32,
    pub total: usize,
    pub done: usize,
    pub running_codes: Vec<String>,
    pub blocked_codes: Vec<String>,
    pub first_code: String,
    pub last_code: String,
}

impl StageProgress {
    pub fn is_all_done(&self) -> bool {
        self.total > 0 && self.done == self.total
    }

    pub fn short_ratio(&self) -> String {
        format!("{}/{}", self.done, self.total)
    }

    pub fn header_badge(&self, ascii: bool) -> String {
        let dash = if ascii { "-" } else { "–" };
        if !self.running_codes.is_empty() {
            format!(
                "Stage {:02}: {}/{} (running {})",
                self.stage_num,
                self.done,
                self.total,
                self.running_codes.join(",")
            )
        } else if !self.blocked_codes.is_empty() {
            format!(
                "Stage {:02}: {}/{} (blocked {})",
                self.stage_num,
                self.done,
                self.total,
                self.blocked_codes.join(",")
            )
        } else if self.done == self.total {
            let range = if self.first_code == self.last_code {
                self.first_code.clone()
            } else {
                format!("{}{dash}{}", self.first_code, self.last_code)
            };
            format!(
                "Stage {:02}: {}/{} done ({range})",
                self.stage_num, self.done, self.total
            )
        } else {
            format!(
                "Stage {:02}: {}/{} done",
                self.stage_num, self.done, self.total
            )
        }
    }
}

pub fn stage_number_from_stem(stem: &str) -> Option<u32> {
    let digits: String = stem
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok()
}

fn short_slice_code(slice_id: &str) -> String {
    let body = slice_id.strip_prefix("slice_").unwrap_or(slice_id);
    let head = body.split('_').next().unwrap_or(body);
    head.to_ascii_uppercase()
}

fn slice_belongs_to_stage(slice_id: &str, stage_num: u32) -> bool {
    let lower = slice_id.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("slice_") else {
        return false;
    };
    let prefix = stage_num.to_string();
    let Some(after) = rest.strip_prefix(&prefix) else {
        return false;
    };
    // Avoid `slice_10_...` matching Stage 1.
    after.chars().next().is_none_or(|c| !c.is_ascii_digit())
}

/// Derive live stage progress from `v5.slices` for a stage stem (e.g. `05_tui_live_acp_tab`).
pub fn compute_stage_progress(v5: &TaskStateV5, stage_stem: &str) -> Option<StageProgress> {
    compute_stage_progress_for_path(v5, None, stage_stem)
}

/// Parse optional `- **Status:** done|completed` and `- **Progress:** k/n` from the top
/// metadata lines of a stage Markdown file (`stages/NN_*.md`) as a clean fallback when
/// formal `v5.slices` records are absent for that stage.
pub fn parse_stage_file_header(path: &Path) -> (bool, Option<(usize, usize)>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return (false, None);
    };
    let mut header_done = false;
    let mut header_ratio: Option<(usize, usize)> = None;
    for line in raw.lines().take(24) {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("status:") {
            let after = lower
                .split_once("status:")
                .map(|(_, r)| r)
                .unwrap_or("")
                .replace(['*', '`'], " ");
            let first_word = after
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                .find(|w| !w.is_empty())
                .unwrap_or("");
            if matches!(first_word, "done" | "completed" | "complete" | "finished") {
                header_done = true;
            }
        }
        if header_ratio.is_none() && lower.contains("progress:") {
            let after = lower
                .split_once("progress:")
                .map(|(_, r)| r)
                .unwrap_or("")
                .replace(['*', '`'], " ");
            for tok in after.split(|c: char| !(c.is_ascii_digit() || c == '/')) {
                if let Some((a, b)) = tok.split_once('/')
                    && !a.is_empty()
                    && !b.is_empty()
                    && !b.contains('/')
                    && let (Ok(done), Ok(total)) = (a.parse::<usize>(), b.parse::<usize>())
                    && total > 0
                    && done <= total
                {
                    header_ratio = Some((done, total));
                    break;
                }
            }
        }
    }
    (header_done, header_ratio)
}

/// Derive live stage progress for a stage file (`stages/NN_*.md`).
///
/// Primary match: slices from `v5.slices` explicitly referenced by `slice_id` inside `stage_path`
/// (accurately handles track-named slices such as `slice_3b1_*` inside `04_acp_always_on.md`
/// without lumping them into Stage 03).
/// Fallback 1: numeric `slice_<stage_num>*` prefix matching when the file references no slice IDs.
/// Fallback 2: explicit `- **Progress:** k/n` header line inside `stage_path`.
pub fn compute_stage_progress_for_path(
    v5: &TaskStateV5,
    stage_path: Option<&Path>,
    stage_stem: &str,
) -> Option<StageProgress> {
    let stage_num = stage_number_from_stem(stage_stem)?;
    let mut matching: Vec<_> = if let Some(path) = stage_path
        && let Ok(content) = fs::read_to_string(path)
    {
        v5.slices
            .iter()
            .filter(|s| content.contains(&s.slice_id))
            .collect()
    } else {
        Vec::new()
    };
    if matching.is_empty() {
        matching = v5
            .slices
            .iter()
            .filter(|s| slice_belongs_to_stage(&s.slice_id, stage_num))
            .collect();
    }
    if matching.is_empty() {
        if let Some(path) = stage_path
            && let (_, Some((done, total))) = parse_stage_file_header(path)
        {
            return Some(StageProgress {
                stage_num,
                total,
                done,
                running_codes: Vec::new(),
                blocked_codes: Vec::new(),
                first_code: format!("{stage_num}"),
                last_code: format!("{stage_num}"),
            });
        }
        return None;
    }
    let total = matching.len();
    let done = matching
        .iter()
        .filter(|s| s.state == WorkState::Done)
        .count();
    let running_codes: Vec<String> = matching
        .iter()
        .filter(|s| s.state == WorkState::Running)
        .map(|s| short_slice_code(&s.slice_id))
        .collect();
    let blocked_codes: Vec<String> = matching
        .iter()
        .filter(|s| s.state == WorkState::Blocked)
        .map(|s| short_slice_code(&s.slice_id))
        .collect();
    let first_code = short_slice_code(&matching.first()?.slice_id);
    let last_code = short_slice_code(&matching.last()?.slice_id);
    Some(StageProgress {
        stage_num,
        total,
        done,
        running_codes,
        blocked_codes,
        first_code,
        last_code,
    })
}

/// Whether a stage file (`stages/NN_*.md`) should show a completed `✓` mark in Rail/Board.
pub fn stage_is_completed(v5: &TaskStateV5, stage_stem: &str) -> bool {
    stage_is_completed_for_path(v5, None, stage_stem)
}

/// Path-aware completion check matching [`compute_stage_progress_for_path`].
pub fn stage_is_completed_for_path(
    v5: &TaskStateV5,
    stage_path: Option<&Path>,
    stage_stem: &str,
) -> bool {
    let prog = compute_stage_progress_for_path(v5, stage_path, stage_stem);
    let header_done = stage_path.is_some_and(|p| parse_stage_file_header(p).0);
    stage_is_completed_with_progress_and_header(v5, stage_stem, prog.as_ref(), header_done)
}

/// Zero-I/O completion check reusing an already-computed [`StageProgress`].
pub fn stage_is_completed_with_progress(
    v5: &TaskStateV5,
    stage_stem: &str,
    prog: Option<&StageProgress>,
) -> bool {
    stage_is_completed_with_progress_and_header(v5, stage_stem, prog, false)
}

/// Completion check combining live slice progress, active stage number, and optional stage header `Status: done|completed`.
pub fn stage_is_completed_with_progress_and_header(
    v5: &TaskStateV5,
    stage_stem: &str,
    prog: Option<&StageProgress>,
    header_done: bool,
) -> bool {
    let Some(num) = stage_number_from_stem(stage_stem) else {
        return false;
    };
    if let Some(prog) = prog {
        if !prog.is_all_done() {
            return false;
        }
        // Completed if all slices are done AND either it's an earlier stage, header marks done, or task is done/review.
        let active_num = stage_number_from_stem(&v5.stage);
        return header_done
            || active_num.is_none_or(|a| num < a)
            || matches!(v5.state, WorkState::Done | WorkState::Review);
    }
    header_done || stage_number_from_stem(&v5.stage).is_some_and(|active_num| num < active_num)
}

/// Deprecated compatibility helper (`trust.json` has been sunset; `always-on` is enabled directly).
pub fn load_repo_trusted(_root: &Path) -> bool {
    true
}

/// GPFS/NFS-safe mtime/size signature covering both v4 Markdown, v5 JSON SSOT, daemon & inbox files.
pub fn compute_watch_signature(root: &Path) -> String {
    let v4_sig = orbit_core::v4::compute_signature(root);
    if !is_v5_repo(root) {
        return v4_sig;
    }
    let mut parts = vec![v4_sig];
    for rel in [
        V5_CLAIMS_REL,
        V5_SESSIONS_REL,
        ".orbit/daemon/pid.json",
        ".orbit/daemon/effects.jsonl",
        ".orbit/inbox/planner.jsonl",
        ".orbit/inbox/executor.jsonl",
        ".orbit/inbox/reviewer.jsonl",
        ".orbit/inbox/solo.jsonl",
    ] {
        let p = root.join(rel);
        if let Ok(meta) = fs::metadata(&p) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            parts.push(format!("{rel}:{}:{}", meta.len(), mtime));
        }
    }
    let tasks_dir = root.join(STATE_DIR).join("tasks");
    if let Ok(entries) = fs::read_dir(tasks_dir) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| is_valid_task_id(n))
            .collect();
        names.sort();
        for tid in names {
            let sj = root
                .join(STATE_DIR)
                .join("tasks")
                .join(&tid)
                .join(V5_STATE_FILE);
            if let Ok(meta) = fs::metadata(&sj) {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                parts.push(format!("{tid}/state.json:{}:{}", meta.len(), mtime));
            }
        }
    }
    sha256_hex(parts.join("|").as_bytes())
}
