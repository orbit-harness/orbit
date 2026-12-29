use super::*;

impl AppState {
    pub(super) fn open_diff_current_in_files(&mut self) {
        let Some((path, line)) = self.diff.current_file_and_line() else {
            self.set_toast(ToastLevel::Info, "No diff file selected");
            return;
        };
        self.ensure_files_loaded();
        self.active_mode = ViewMode::Files;
        self.focus = FocusPane::Main;
        self.clear_search();
        self.files.open_file(&path, line);
        self.files.focus_code = true;
        self.set_toast(ToastLevel::Info, format!("Opened {path} in Files"));
    }

    pub fn ensure_files_loaded(&mut self) {
        let ws = self.active_workspace_dir();
        if self.files.workspace_dir != ws || self.files.entries.is_empty() {
            self.files.load_workspace(ws);
        } else {
            self.files.git_status = crate::views::files::load_git_status(&ws);
        }
    }

    pub fn reload_diff(&mut self) {
        self.diff.sync_auto_layout(self.terminal_size.0);
        let ws = self.active_workspace_dir();
        self.diff.load(ws);
    }

    pub fn enter_diff_mode(&mut self) {
        self.active_mode = ViewMode::Diff;
        self.focus = FocusPane::Main;
        self.clear_search();
        self.diff.sync_auto_layout(self.terminal_size.0);
        let ws = self.active_workspace_dir();
        self.diff.load_smart(ws);
    }
}

pub(super) fn find_newest_log_file(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if matches!(ext, "log" | "txt" | "out" | "jsonl") {
                    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    if best.as_ref().is_none_or(|(b, _)| mtime > *b) {
                        best = Some((mtime, path));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

pub(super) fn read_doc_content_safe(path: &Path) -> String {
    const MAX_DOC_BYTES: u64 = 2 * 1024 * 1024;
    let Ok(meta) = fs::metadata(path) else {
        return format!(
            "# Missing file\n\n`{}` does not exist yet.\n",
            path.display()
        );
    };
    if meta.len() > MAX_DOC_BYTES {
        return format!(
            "# Large file\n\n`{}` ({:.1} MB) exceeds the 2 MB inline preview limit.\nPress `e` to open externally.\n",
            path.display(),
            meta.len() as f64 / (1024.0 * 1024.0)
        );
    }
    let Ok(bytes) = fs::read(path) else {
        return format!("# Unreadable file\n\nCannot read `{}`.\n", path.display());
    };
    let sample_len = bytes.len().min(4096);
    if bytes[..sample_len].contains(&0) {
        return format!(
            "# Binary asset\n\n`{}` ({} bytes) is a binary file.\n",
            path.display(),
            bytes.len()
        );
    }
    String::from_utf8(bytes).unwrap_or_else(|_| {
        format!(
            "# Non-UTF8 asset\n\n`{}` is not valid UTF-8.\n",
            path.display()
        )
    })
}
