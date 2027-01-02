use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const GIT_CMD_TIMEOUT: Duration = Duration::from_secs(4);
const GIT_MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const GIT_META_MAX_BYTES: usize = 2 * 1024 * 1024;
const UNTRACKED_FILE_MAX_BYTES: usize = 512 * 1024;
const UNTRACKED_TOTAL_MAX_BYTES: usize = 4 * 1024 * 1024;
const UNTRACKED_MAX_ROWS: usize = 20_000;
const MAX_WORD_DIFF_COMBINED_BYTES: usize = 1024;
const MAX_HIGHLIGHT_LINE_BYTES: usize = 1024;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};
use similar::{ChangeTag, TextDiff};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{AppState, FocusPane, SearchPane};
use crate::highlight;
use crate::layout::{ScrollbarHit, UiLayout, diff_header_scope_pills};
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::views::shell::{
    render_main_frame, render_main_header, render_sidebar_frame, selection_bar_span,
    split_main_header,
};
use crate::views::{
    apply_search_highlight_line, render_scrollbar_track, render_search_bar, truncate_display,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffScope {
    #[default]
    Unstaged,
    Staged,
    Head,
    Unpushed,
    Branch,
    History,
}

impl DiffScope {
    pub fn next(self) -> Self {
        match self {
            Self::Unstaged => Self::Staged,
            Self::Staged => Self::Head,
            Self::Head => Self::Unpushed,
            Self::Unpushed => Self::Branch,
            Self::Branch => Self::History,
            Self::History => Self::Unstaged,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unstaged => "Unstaged",
            Self::Staged => "Staged",
            Self::Head => "HEAD",
            Self::Unpushed => "Unpushed",
            Self::Branch => "Branch",
            Self::History => "History",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffRowKind {
    FileHeader,
    HunkHeader,
    Context,
    Removed,
    Added,
    ModifiedPair,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub kind: DiffRowKind,
    pub file_path: String,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub old_text: String,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFileStat {
    pub path: String,
    pub status: char,
    pub added: usize,
    pub deleted: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffCommitStat {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffPanelEntry {
    pub label: String,
    pub file_path: Option<String>,
    pub commit: Option<String>,
    pub status: Option<char>,
    pub added: usize,
    pub deleted: usize,
}

#[derive(Debug, Clone)]
pub struct DiffState {
    pub workspace_dir: PathBuf,
    pub scope: DiffScope,
    pub branch_base: Option<String>,
    pub branch_head: Option<String>,
    pub side_by_side: bool,
    pub side_by_side_auto: bool,
    pub wrap_lines: bool,
    pub full_context: bool,
    pub sidebar_visible: bool,
    pub focus_sidebar: bool,
    pub panel: Vec<DiffPanelEntry>,
    pub changed_files: Vec<DiffFileStat>,
    pub commits: Vec<DiffCommitStat>,
    pub panel_cursor: usize,
    pub panel_scroll: usize,
    pub selected_file: Option<String>,
    pub selected_commit: Option<String>,
    pub all_rows: Vec<DiffRow>,
    pub rows: Vec<DiffRow>,
    pub hunk_indices: Vec<usize>,
    pub cursor: usize,
    pub scroll: usize,
    pub visual_anchor: Option<usize>,
    pub notice: Option<String>,
    pub diff_truncated: bool,
}

impl Default for DiffState {
    fn default() -> Self {
        Self {
            workspace_dir: PathBuf::new(),
            scope: DiffScope::Unstaged,
            branch_base: None,
            branch_head: None,
            side_by_side: false,
            side_by_side_auto: true,
            wrap_lines: true,
            full_context: false,
            sidebar_visible: true,
            focus_sidebar: false,
            panel: Vec::new(),
            changed_files: Vec::new(),
            commits: Vec::new(),
            panel_cursor: 0,
            panel_scroll: 0,
            selected_file: None,
            selected_commit: None,
            all_rows: Vec::new(),
            rows: Vec::new(),
            hunk_indices: Vec::new(),
            cursor: 0,
            scroll: 0,
            visual_anchor: None,
            notice: None,
            diff_truncated: false,
        }
    }
}

impl DiffState {
    pub fn sync_auto_layout(&mut self, cols: u16) {
        if self.side_by_side_auto {
            self.side_by_side = cols >= 88;
        }
    }

    fn context_arg(&self) -> String {
        if self.full_context {
            "-U9999".to_string()
        } else {
            "-U3".to_string()
        }
    }

    pub fn load(&mut self, workspace: PathBuf) {
        self.workspace_dir = workspace.clone();
        self.sync_auto_layout_fields();
        if let Err(msg) = self.try_load_scope(&workspace, self.scope) {
            self.rows.clear();
            self.all_rows.clear();
            self.hunk_indices.clear();
            self.panel.clear();
            self.changed_files.clear();
            self.commits.clear();
            self.notice = Some(msg);
        }
    }

    /// Smart fallback used when entering `3 Diff`: try Unstaged -> Staged -> Unpushed ->
    /// Branch -> History until a non-empty diff/commit list is found.
    pub fn load_smart(&mut self, workspace: PathBuf) {
        self.workspace_dir = workspace.clone();
        self.selected_file = None;
        self.selected_commit = None;
        for scope in [
            DiffScope::Unstaged,
            DiffScope::Staged,
            DiffScope::Unpushed,
            DiffScope::Branch,
            DiffScope::History,
        ] {
            if self.try_load_scope(&workspace, scope).is_ok() {
                let has_changes = if scope == DiffScope::History {
                    !self.commits.is_empty()
                } else {
                    !self.all_rows.is_empty()
                };
                if has_changes {
                    return;
                }
            }
        }
        self.scope = DiffScope::History;
        self.rows.clear();
        self.all_rows.clear();
        self.hunk_indices.clear();
        self.panel.clear();
        self.changed_files.clear();
        self.commits.clear();
        self.notice =
            Some("No changes in Unstaged / Staged / Unpushed / Branch / History".to_string());
    }

    /// Search diff scopes in priority order (`Unstaged -> Staged -> Head -> Unpushed -> Branch`)
    /// for a scope containing `rel_path`. Selects and filters to `rel_path` when found (`true`);
    /// otherwise falls back to `load_smart` and returns `false`.
    pub fn load_for_file(&mut self, workspace: PathBuf, rel_path: &str) -> bool {
        self.workspace_dir = workspace.clone();
        self.selected_file = None;
        self.selected_commit = None;
        for scope in [
            DiffScope::Unstaged,
            DiffScope::Staged,
            DiffScope::Head,
            DiffScope::Unpushed,
            DiffScope::Branch,
        ] {
            if self.try_load_scope(&workspace, scope).is_ok()
                && self.changed_files.iter().any(|f| f.path == rel_path)
            {
                self.selected_file = Some(rel_path.to_string());
                self.apply_filter();
                if let Some(pos) = self
                    .panel
                    .iter()
                    .position(|e| e.file_path.as_deref() == Some(rel_path))
                {
                    self.panel_cursor = pos;
                }
                return true;
            }
        }
        self.load_smart(workspace);
        false
    }

    fn sync_auto_layout_fields(&mut self) {
        // terminal width is synchronized by AppState; this keeps direct callers safe.
    }

    pub fn branch_range_label(&self) -> Option<String> {
        if self.scope != DiffScope::Branch {
            return None;
        }
        let base = self.branch_base.as_deref()?;
        let head = self.branch_head.as_deref().unwrap_or("HEAD");
        Some(format!("{base}...{head}"))
    }

    pub fn reload_current(&mut self) {
        let ws = self.workspace_dir.clone();
        self.load(ws);
    }

    fn try_load_scope(&mut self, workspace: &Path, scope: DiffScope) -> Result<(), String> {
        self.scope = scope;
        self.branch_base = None;
        self.branch_head = None;
        self.notice = None;
        self.diff_truncated = false;
        self.visual_anchor = None;
        self.cursor = 0;
        self.scroll = 0;
        self.panel.clear();
        self.changed_files.clear();
        self.commits.clear();
        self.all_rows.clear();
        self.rows.clear();
        self.hunk_indices.clear();
        self.panel_cursor = 0;
        self.panel_scroll = 0;

        if !workspace.join(".git").exists() {
            return Err("Workspace is not a Git repository (non-Git folder)".to_string());
        }

        if scope == DiffScope::History {
            let log_raw = git_output(
                workspace,
                &["log", "-n", "30", "--pretty=format:%H%x09%h%x09%s"],
            )?;
            let commits: Vec<DiffCommitStat> = log_raw
                .lines()
                .filter_map(|line| {
                    let mut parts = line.splitn(3, '\t');
                    let sha = parts.next()?.trim().to_string();
                    let short_sha = parts.next()?.trim().to_string();
                    let subject = parts.next().unwrap_or("").trim().to_string();
                    if sha.is_empty() {
                        return None;
                    }
                    Some(DiffCommitStat {
                        sha,
                        short_sha,
                        subject,
                    })
                })
                .collect();
            if commits.is_empty() {
                return Err("No commits in History".to_string());
            }
            let selected_sha = self
                .selected_commit
                .clone()
                .filter(|sha| commits.iter().any(|c| &c.sha == sha))
                .unwrap_or_else(|| commits[0].sha.clone());
            self.selected_commit = Some(selected_sha.clone());
            self.commits = commits;
            self.panel = self
                .commits
                .iter()
                .map(|c| DiffPanelEntry {
                    label: format!("{} {}", c.short_sha, c.subject),
                    file_path: None,
                    commit: Some(c.sha.clone()),
                    status: None,
                    added: 0,
                    deleted: 0,
                })
                .collect();
            self.panel_cursor = self
                .panel
                .iter()
                .position(|e| e.commit.as_deref() == Some(selected_sha.as_str()))
                .unwrap_or(0);
            let context = self.context_arg();
            let (raw, show_truncated) = git_output_bounded(
                workspace,
                &[
                    "show",
                    "--format=",
                    "--no-color",
                    "--no-ext-diff",
                    "--patch",
                    &context,
                    &selected_sha,
                ],
                GIT_CMD_TIMEOUT,
                GIT_MAX_OUTPUT_BYTES,
            )?;
            let (mut rows, _) = parse_unified_diff(&raw);
            self.diff_truncated = show_truncated;
            if show_truncated {
                rows.push(DiffRow {
                    kind: DiffRowKind::HunkHeader,
                    file_path: String::new(),
                    old_line: None,
                    new_line: None,
                    old_text: "@@ Commit diff truncated at 8 MiB to keep TUI responsive — run git show for full patch @@".to_string(),
                    new_text: "@@ Commit diff truncated at 8 MiB to keep TUI responsive — run git show for full patch @@".to_string(),
                });
            }
            self.changed_files = stats_from_rows(&rows);
            self.all_rows = rows;
            self.selected_file = None;
            self.apply_filter();
            if self.rows.is_empty() {
                self.notice = Some(format!(
                    "No changes in commit {} (press g to cycle scopes)",
                    &selected_sha[..selected_sha.len().min(8)]
                ));
            }
            return Ok(());
        }

        if scope == DiffScope::Branch {
            let base = resolve_branch_base(workspace)?;
            self.branch_base = Some(base.to_string());
            self.branch_head = Some(resolve_head_branch(workspace));
        }

        let rev_args = scope_rev_args(workspace, scope)?;
        let mut diff_args: Vec<String> = vec![
            "diff".to_string(),
            "--no-color".to_string(),
            "--no-ext-diff".to_string(),
            self.context_arg(),
        ];
        diff_args.extend(rev_args.clone());
        let (raw, diff_truncated) = git_output_strings_bounded(
            workspace,
            &diff_args,
            GIT_CMD_TIMEOUT,
            GIT_MAX_OUTPUT_BYTES,
        )?;
        let (mut rows, _) = parse_unified_diff(&raw);
        self.diff_truncated = diff_truncated;
        if diff_truncated {
            rows.push(DiffRow {
                kind: DiffRowKind::HunkHeader,
                file_path: String::new(),
                old_line: None,
                new_line: None,
                old_text: "@@ Diff output truncated at 8 MiB to keep TUI responsive — select a file or run git diff @@".to_string(),
                new_text: "@@ Diff output truncated at 8 MiB to keep TUI responsive — select a file or run git diff @@".to_string(),
            });
        }

        // Gather per-file stats + status glyphs.
        let mut status_map: BTreeMap<String, char> = BTreeMap::new();
        let mut meta_args: Vec<String> = vec!["diff".to_string(), "--name-status".to_string()];
        meta_args.extend(rev_args.clone());
        if let Ok(status_raw) = git_output_strings(workspace, &meta_args) {
            for line in status_raw.lines() {
                let mut parts = line.split('\t');
                let Some(code) = parts.next() else { continue };
                let path = if code.starts_with('R') || code.starts_with('C') {
                    parts.nth(1).unwrap_or("").to_string()
                } else {
                    parts.next().unwrap_or("").to_string()
                };
                let trimmed = path.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let ch = match code.chars().next().unwrap_or('M') {
                    'A' => 'A',
                    'D' => 'D',
                    '?' => '?',
                    _ => 'M',
                };
                status_map.insert(trimmed.to_string(), ch);
            }
        }
        let mut num_map: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        let mut num_args: Vec<String> = vec!["diff".to_string(), "--numstat".to_string()];
        num_args.extend(rev_args);
        if let Ok(num_raw) = git_output_strings(workspace, &num_args) {
            for line in num_raw.lines() {
                let mut parts = line.split('\t');
                let added = parts.next().unwrap_or("0").trim();
                let deleted = parts.next().unwrap_or("0").trim();
                let path = parts.next().unwrap_or("").trim();
                if path.is_empty() {
                    continue;
                }
                let a = added.parse::<usize>().unwrap_or(0);
                let d = deleted.parse::<usize>().unwrap_or(0);
                num_map.insert(path.to_string(), (a, d));
            }
        }

        let mut untracked: Vec<String> = Vec::new();
        if scope == DiffScope::Unstaged {
            if let Ok(list) = git_output(workspace, &["ls-files", "--others", "--exclude-standard"])
            {
                for line in list.lines() {
                    let p = line.trim();
                    if !p.is_empty() {
                        untracked.push(p.to_string());
                    }
                }
            }
            let untracked_truncated = append_untracked_batch_bounded(
                &mut rows,
                workspace,
                &untracked,
                &mut status_map,
                &mut num_map,
                UNTRACKED_FILE_MAX_BYTES,
                UNTRACKED_TOTAL_MAX_BYTES,
                UNTRACKED_MAX_ROWS,
            );
            if untracked_truncated {
                self.diff_truncated = true;
            }
        }

        let mut stats: Vec<DiffFileStat> = Vec::new();
        for (path, status) in &status_map {
            let (added, deleted) = num_map.get(path).copied().unwrap_or((0, 0));
            stats.push(DiffFileStat {
                path: path.clone(),
                status: *status,
                added,
                deleted,
            });
        }
        let total_added: usize = stats.iter().map(|s| s.added).sum();
        let total_deleted: usize = stats.iter().map(|s| s.deleted).sum();
        self.changed_files = stats.clone();
        self.panel.push(DiffPanelEntry {
            label: "All files".to_string(),
            file_path: None,
            commit: None,
            status: None,
            added: total_added,
            deleted: total_deleted,
        });
        for s in &stats {
            self.panel.push(DiffPanelEntry {
                label: s.path.clone(),
                file_path: Some(s.path.clone()),
                commit: None,
                status: Some(s.status),
                added: s.added,
                deleted: s.deleted,
            });
        }
        if let Some(ref selected) = self.selected_file
            && !stats.iter().any(|s| &s.path == selected)
        {
            self.selected_file = None;
        }
        self.panel_cursor = self
            .selected_file
            .as_ref()
            .and_then(|p| {
                self.panel
                    .iter()
                    .position(|e| e.file_path.as_deref() == Some(p.as_str()))
            })
            .unwrap_or(0);
        self.all_rows = rows;
        self.apply_filter();
        if self.all_rows.is_empty() {
            self.notice = Some(if let Some(range) = self.branch_range_label() {
                format!("No Branch changes ({range}) (press g to cycle scopes · H history)")
            } else {
                format!(
                    "No {} changes (press g to cycle scopes · H history)",
                    self.scope.label()
                )
            });
        }
        Ok(())
    }

    pub fn apply_filter(&mut self) {
        self.rows = if let Some(ref path) = self.selected_file {
            if self.diff_truncated && self.scope != DiffScope::History {
                self.load_scoped_file_rows(path)
            } else {
                let mut filtered: Vec<DiffRow> = self
                    .all_rows
                    .iter()
                    .filter(|r| r.file_path == *path)
                    .cloned()
                    .collect();
                if self.diff_truncated {
                    filtered.push(DiffRow {
                        kind: DiffRowKind::HunkHeader,
                        file_path: path.clone(),
                        old_line: None,
                        new_line: None,
                        old_text: "@@ Diff output was truncated at 8 MiB — file patch may be partial; run git show/diff for full output @@".to_string(),
                        new_text: "@@ Diff output was truncated at 8 MiB — file patch may be partial; run git show/diff for full output @@".to_string(),
                    });
                }
                filtered
            }
        } else {
            self.all_rows.clone()
        };
        self.hunk_indices = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.kind == DiffRowKind::HunkHeader)
            .map(|(i, _)| i)
            .collect();
        self.cursor = 0;
        self.scroll = 0;
        self.visual_anchor = None;
    }

    fn load_scoped_file_rows(&self, rel_path: &str) -> Vec<DiffRow> {
        let ws = &self.workspace_dir;
        let is_untracked = self
            .changed_files
            .iter()
            .any(|f| f.path == rel_path && f.status == '?');
        if is_untracked && self.scope == DiffScope::Unstaged {
            let mut rows = Vec::new();
            let _ = append_untracked_rows_bounded(
                &mut rows,
                ws,
                rel_path,
                GIT_MAX_OUTPUT_BYTES,
                UNTRACKED_MAX_ROWS,
            );
            return rows;
        }
        if let Ok(rev_args) = scope_rev_args(ws, self.scope) {
            let mut diff_args: Vec<String> = vec![
                "diff".to_string(),
                "--no-color".to_string(),
                "--no-ext-diff".to_string(),
                self.context_arg(),
            ];
            diff_args.extend(rev_args);
            diff_args.push("--".to_string());
            diff_args.push(rel_path.to_string());
            if let Ok((raw, truncated)) =
                git_output_strings_bounded(ws, &diff_args, GIT_CMD_TIMEOUT, GIT_MAX_OUTPUT_BYTES)
            {
                let (mut rows, _) = parse_unified_diff(&raw);
                if truncated {
                    rows.push(DiffRow {
                        kind: DiffRowKind::HunkHeader,
                        file_path: rel_path.to_string(),
                        old_line: None,
                        new_line: None,
                        old_text:
                            "@@ File diff truncated at 8 MiB — run git diff for full patch @@"
                                .to_string(),
                        new_text:
                            "@@ File diff truncated at 8 MiB — run git diff for full patch @@"
                                .to_string(),
                    });
                }
                return rows;
            }
        }
        // Fallback: retain any rows already parsed plus an explicit truncation warning.
        let mut rows: Vec<DiffRow> = self
            .all_rows
            .iter()
            .filter(|r| r.file_path == rel_path)
            .cloned()
            .collect();
        rows.push(DiffRow {
            kind: DiffRowKind::HunkHeader,
            file_path: rel_path.to_string(),
            old_line: None,
            new_line: None,
            old_text: "@@ Diff output was truncated at 8 MiB — scoped file reload unavailable; run git diff @@".to_string(),
            new_text: "@@ Diff output was truncated at 8 MiB — scoped file reload unavailable; run git diff @@".to_string(),
        });
        rows
    }

    pub fn move_panel_cursor(&mut self, delta: isize) {
        if self.panel.is_empty() {
            self.panel_cursor = 0;
            return;
        }
        let next = if delta >= 0 {
            (self.panel_cursor + delta as usize).min(self.panel.len() - 1)
        } else {
            self.panel_cursor.saturating_sub((-delta) as usize)
        };
        self.panel_cursor = next;
    }

    pub fn activate_panel_selection(&mut self) {
        let idx = self.panel_cursor;
        if idx >= self.panel.len() {
            return;
        }
        let entry = self.panel[idx].clone();
        if self.scope == DiffScope::History {
            if let Some(sha) = entry.commit {
                self.selected_commit = Some(sha);
                let ws = self.workspace_dir.clone();
                if let Err(msg) = self.try_load_scope(&ws, DiffScope::History) {
                    self.notice = Some(msg);
                }
            }
        } else {
            self.selected_file = entry.file_path;
            self.apply_filter();
        }
    }

    pub fn effective_panel_scroll(&self, viewport_h: usize) -> usize {
        if viewport_h == 0 || self.panel.is_empty() {
            return 0;
        }
        let max_scroll = self.panel.len().saturating_sub(viewport_h);
        let cur = self.panel_scroll.min(max_scroll);
        if self.panel_cursor < cur {
            self.panel_cursor
        } else if self.panel_cursor >= cur + viewport_h {
            (self.panel_cursor + 1 - viewport_h).min(max_scroll)
        } else {
            cur
        }
    }

    pub fn jump_next_hunk(&mut self) {
        if self.hunk_indices.is_empty() {
            return;
        }
        let target = self
            .hunk_indices
            .iter()
            .copied()
            .find(|&idx| idx > self.cursor)
            .unwrap_or(self.hunk_indices[0]);
        self.cursor = target;
        self.scroll = target.saturating_sub(2);
    }

    pub fn jump_prev_hunk(&mut self) {
        if self.hunk_indices.is_empty() {
            return;
        }
        let target = self
            .hunk_indices
            .iter()
            .rev()
            .copied()
            .find(|&idx| idx < self.cursor)
            .unwrap_or(*self.hunk_indices.last().unwrap());
        self.cursor = target;
        self.scroll = target.saturating_sub(2);
    }

    pub fn current_abs_file(&self) -> Option<PathBuf> {
        if let Some(row) = self.rows.get(self.cursor)
            && !row.file_path.is_empty()
        {
            return Some(self.workspace_dir.join(&row.file_path));
        }
        self.selected_file
            .as_ref()
            .map(|p| self.workspace_dir.join(p))
    }

    pub fn current_file_and_line(&self) -> Option<(String, usize)> {
        if let Some(row) = self.rows.get(self.cursor)
            && !row.file_path.is_empty()
        {
            let line = row.new_line.or(row.old_line).unwrap_or(1).saturating_sub(1);
            return Some((row.file_path.clone(), line));
        }
        self.selected_file.as_ref().map(|p| (p.clone(), 0))
    }

    pub fn quote_prefix(&self) -> Option<String> {
        let cur = self.cursor.min(self.rows.len().saturating_sub(1));
        let (a, b) = match self.visual_anchor {
            Some(anchor) => (anchor.min(cur), anchor.max(cur)),
            None => (cur, cur),
        };
        let row_a = self.rows.get(a)?;
        if row_a.file_path.is_empty() {
            return None;
        }
        let file = row_a.file_path.clone();
        let mut min_line: Option<usize> = None;
        let mut max_line: Option<usize> = None;
        for row in &self.rows[a..=b] {
            if row.file_path != file {
                break;
            }
            if let Some(ln) = row.new_line.or(row.old_line) {
                min_line = Some(min_line.map_or(ln, |m| m.min(ln)));
                max_line = Some(max_line.map_or(ln, |m| m.max(ln)));
            }
        }
        match (min_line, max_line) {
            (Some(s), Some(e)) if s == e => Some(format!("{file}:L{s} — ")),
            (Some(s), Some(e)) => Some(format!("{file}:L{s}-L{e} — ")),
            _ => Some(format!("{file} — ")),
        }
    }
}

fn read_bounded<R: Read>(mut reader: R, max_bytes: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let take = (max_bytes - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                        break;
                    }
                } else {
                    truncated = true;
                    break;
                }
            }
            Err(_) => break,
        }
    }
    (buf, truncated)
}

fn run_command_bounded(
    mut cmd: Command,
    label: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to invoke {label}: {e}"))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_truncated_flag = Arc::new(AtomicBool::new(false));
    let flag_for_reader = Arc::clone(&stdout_truncated_flag);
    let (tx_out, rx_out) = mpsc::channel();
    let (tx_err, rx_err) = mpsc::channel();

    let _ = std::thread::spawn(move || {
        let res = match stdout_pipe {
            Some(r) => {
                let (buf, truncated) = read_bounded(r, max_bytes);
                if truncated {
                    flag_for_reader.store(true, Ordering::Release);
                }
                (buf, truncated)
            }
            None => (Vec::new(), false),
        };
        let _ = tx_out.send(res);
    });
    let _ = std::thread::spawn(move || {
        let res = match stderr_pipe {
            Some(r) => read_bounded(r, 64 * 1024).0,
            None => Vec::new(),
        };
        let _ = tx_err.send(res);
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if stdout_truncated_flag.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            break Ok(None);
        }
        match child.try_wait() {
            Ok(Some(st)) => break Ok(Some(st)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(format!("{label} timed out after {}s", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("failed waiting on {label}: {e}"));
            }
        }
    };

    // Never block unconditionally on reader threads after kill/exit: a grandchild process
    // that inherited stdout/stderr could otherwise hold the pipe open past `timeout`.
    let maybe_st = status?;
    let ok_exit = maybe_st.is_some_and(|st| st.success());
    let pipe_wait = if stdout_truncated_flag.load(Ordering::Acquire) {
        Duration::from_millis(200)
    } else {
        deadline
            .saturating_duration_since(Instant::now())
            .clamp(Duration::from_millis(50), Duration::from_millis(500))
    };
    let (stdout_bytes, truncated) = rx_out
        .recv_timeout(pipe_wait)
        .map_err(|_| format!("{label} output pipe timed out or disconnected"))?;

    if ok_exit || truncated {
        let mut text = String::from_utf8_lossy(&stdout_bytes).to_string();
        if truncated && let Some(last_nl) = text.rfind('\n') {
            text.truncate(last_nl);
        }
        Ok((text, truncated))
    } else {
        let stderr_bytes = rx_err
            .recv_timeout(Duration::from_millis(50))
            .unwrap_or_default();
        let err = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
        Err(if err.is_empty() {
            format!("{label} failed")
        } else {
            err
        })
    }
}

fn git_output_bounded(
    workspace: &Path,
    args: &[&str],
    timeout: Duration,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(workspace)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    let label = format!("git {}", args.first().copied().unwrap_or("command"));
    run_command_bounded(cmd, &label, timeout, max_bytes)
}

fn git_output(workspace: &Path, args: &[&str]) -> Result<String, String> {
    git_output_bounded(workspace, args, GIT_CMD_TIMEOUT, GIT_META_MAX_BYTES).map(|(s, _)| s)
}

fn git_output_strings(workspace: &Path, args: &[String]) -> Result<String, String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    git_output(workspace, &refs)
}

fn git_output_strings_bounded(
    workspace: &Path,
    args: &[String],
    timeout: Duration,
    max_bytes: usize,
) -> Result<(String, bool), String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    git_output_bounded(workspace, &refs, timeout, max_bytes)
}

fn git_ok(workspace: &Path, args: &[&str]) -> bool {
    git_output_bounded(workspace, args, GIT_CMD_TIMEOUT, 64 * 1024).is_ok()
}

fn resolve_branch_base(workspace: &Path) -> Result<&'static str, String> {
    if git_ok(workspace, &["rev-parse", "--verify", "--quiet", "main"]) {
        Ok("main")
    } else if git_ok(workspace, &["rev-parse", "--verify", "--quiet", "master"]) {
        Ok("master")
    } else {
        Err("No main/master branch for Branch diff".to_string())
    }
}

fn resolve_head_branch(workspace: &Path) -> String {
    if let Ok(branch) = git_output(workspace, &["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        let trimmed = branch.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(sha) = git_output(workspace, &["rev-parse", "--short", "HEAD"]) {
        let trimmed = sha.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "HEAD".to_string()
}

fn scope_rev_args(workspace: &Path, scope: DiffScope) -> Result<Vec<String>, String> {
    match scope {
        DiffScope::Unstaged => Ok(Vec::new()),
        DiffScope::Staged => Ok(vec!["--cached".to_string()]),
        DiffScope::Head => Ok(vec!["HEAD".to_string()]),
        DiffScope::Unpushed => {
            if git_ok(workspace, &["rev-parse", "--verify", "--quiet", "@{u}"]) {
                Ok(vec!["@{u}..HEAD".to_string()])
            } else {
                Err("No upstream configured for Unpushed (@{u}..HEAD)".to_string())
            }
        }
        DiffScope::Branch => {
            let base = resolve_branch_base(workspace)?;
            Ok(vec![format!("{base}...HEAD")])
        }
        DiffScope::History => Ok(Vec::new()),
    }
}

fn stats_from_rows(rows: &[DiffRow]) -> Vec<DiffFileStat> {
    let mut stats: BTreeMap<String, DiffFileStat> = BTreeMap::new();
    for row in rows {
        if row.file_path.is_empty() {
            continue;
        }
        let entry = stats
            .entry(row.file_path.clone())
            .or_insert_with(|| DiffFileStat {
                path: row.file_path.clone(),
                status: 'M',
                added: 0,
                deleted: 0,
            });
        match row.kind {
            DiffRowKind::Added => {
                entry.added += 1;
                if entry.status == 'M' {
                    entry.status = 'A';
                }
            }
            DiffRowKind::Removed => {
                entry.deleted += 1;
                if entry.status == 'M' {
                    entry.status = 'D';
                }
            }
            DiffRowKind::ModifiedPair => {
                entry.added += 1;
                entry.deleted += 1;
            }
            _ => {}
        }
    }
    stats.into_values().collect()
}

#[allow(clippy::too_many_arguments)]
fn append_untracked_batch_bounded(
    rows: &mut Vec<DiffRow>,
    workspace: &Path,
    untracked: &[String],
    status_map: &mut BTreeMap<String, char>,
    num_map: &mut BTreeMap<String, (usize, usize)>,
    per_file_bytes: usize,
    total_bytes: usize,
    max_total_rows: usize,
) -> bool {
    let mut remaining_bytes = total_bytes;
    // Always reserve 1 row for the omission summary banner so total emitted rows never exceed `max_total_rows`.
    let mut remaining_rows = max_total_rows.saturating_sub(1);
    let mut omitted_untracked = 0usize;
    let mut any_truncated = false;
    for path in untracked {
        status_map.insert(path.clone(), '?');
        if remaining_bytes == 0 || remaining_rows < 2 {
            any_truncated = true;
            omitted_untracked += 1;
            num_map.insert(path.clone(), (0, 0));
            continue;
        }
        let file_budget = remaining_bytes.min(per_file_bytes);
        let (added, rows_emitted, bytes_used, truncated) =
            append_untracked_rows_bounded(rows, workspace, path, file_budget, remaining_rows);
        remaining_bytes = remaining_bytes.saturating_sub(bytes_used);
        remaining_rows = remaining_rows.saturating_sub(rows_emitted);
        if truncated {
            any_truncated = true;
        }
        num_map.insert(path.clone(), (added, 0));
    }
    if omitted_untracked > 0 && max_total_rows > 0 {
        let msg = format!(
            "@@ {omitted_untracked} additional untracked file(s) omitted to stay within budget — select a file in sidebar to view @@"
        );
        rows.push(DiffRow {
            kind: DiffRowKind::HunkHeader,
            file_path: String::new(),
            old_line: None,
            new_line: None,
            old_text: msg.clone(),
            new_text: msg,
        });
    }
    any_truncated
}

fn append_untracked_rows_bounded(
    rows: &mut Vec<DiffRow>,
    workspace: &Path,
    path: &str,
    max_bytes: usize,
    max_rows: usize,
) -> (usize, usize, usize, bool) {
    if max_rows < 2 {
        return (0, 0, 0, true);
    }
    let abs = workspace.join(path);
    let Ok(file) = fs::File::open(&abs) else {
        return (0, 0, 0, false);
    };
    let start_len = rows.len();
    let (buf, bytes_truncated) = read_bounded(file, max_bytes);
    let bytes_read = buf.len();
    rows.push(DiffRow {
        kind: DiffRowKind::FileHeader,
        file_path: path.to_string(),
        old_line: None,
        new_line: None,
        old_text: format!("=== {path} ==="),
        new_text: format!("=== {path} ==="),
    });
    if buf.contains(&0) {
        let size_note = fs::metadata(&abs)
            .map(|m| m.len())
            .unwrap_or(bytes_read as u64);
        rows.push(DiffRow {
            kind: DiffRowKind::HunkHeader,
            file_path: path.to_string(),
            old_line: None,
            new_line: None,
            old_text: format!("@@ Binary untracked file ({size_note} bytes) — skipped @@"),
            new_text: format!("@@ Binary untracked file ({size_note} bytes) — skipped @@"),
        });
        return (0, rows.len() - start_len, bytes_read, false);
    }
    let mut text = String::from_utf8_lossy(&buf).to_string();
    if bytes_truncated && let Some(last_nl) = text.rfind('\n') {
        text.truncate(last_nl);
    }
    let all_lines: Vec<&str> = text.lines().collect();
    let header_rows = 2usize; // FileHeader + HunkHeader
    let avail_after_headers = max_rows.saturating_sub(header_rows);
    let rows_truncated = all_lines.len() > avail_after_headers;
    let truncated = bytes_truncated || rows_truncated;
    let emit_trunc_notice = truncated && avail_after_headers >= 1;
    let line_cap = if emit_trunc_notice {
        avail_after_headers.saturating_sub(1)
    } else {
        avail_after_headers
    };
    let take_lines = all_lines.len().min(line_cap);
    rows.push(DiffRow {
        kind: DiffRowKind::HunkHeader,
        file_path: path.to_string(),
        old_line: None,
        new_line: None,
        old_text: format!("@@ -0,0 +1,{take_lines} @@"),
        new_text: format!("@@ -0,0 +1,{take_lines} @@"),
    });
    for (idx, line) in all_lines.iter().take(take_lines).enumerate() {
        rows.push(DiffRow {
            kind: DiffRowKind::Added,
            file_path: path.to_string(),
            old_line: None,
            new_line: Some(idx + 1),
            old_text: String::new(),
            new_text: (*line).to_string(),
        });
    }
    if emit_trunc_notice {
        rows.push(DiffRow {
            kind: DiffRowKind::HunkHeader,
            file_path: path.to_string(),
            old_line: None,
            new_line: None,
            old_text: "@@ Untracked file truncated to keep TUI responsive — open file directly for full content @@".to_string(),
            new_text: "@@ Untracked file truncated to keep TUI responsive — open file directly for full content @@".to_string(),
        });
    }
    (take_lines, rows.len() - start_len, bytes_read, truncated)
}

/// Parse unified `git diff` output into aligned rows (pairing adjacent removals/additions
/// for clean side-by-side and inline word-diff rendering) plus hunk start indices.
pub fn parse_unified_diff(raw: &str) -> (Vec<DiffRow>, Vec<usize>) {
    let mut rows = Vec::new();
    let mut hunks = Vec::new();
    let mut current_file = String::new();
    let mut old_ln = 0usize;
    let mut new_ln = 0usize;

    let lines: Vec<&str> = raw.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest
                .split_whitespace()
                .nth(1)
                .map(|p| p.strip_prefix("b/").unwrap_or(p))
                .unwrap_or("")
                .to_string();
            current_file = path.clone();
            rows.push(DiffRow {
                kind: DiffRowKind::FileHeader,
                file_path: current_file.clone(),
                old_line: None,
                new_line: None,
                old_text: format!("=== {path} ==="),
                new_text: format!("=== {path} ==="),
            });
            i += 1;
            continue;
        }
        if line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("new file ")
            || line.starts_with("deleted file ")
        {
            i += 1;
            continue;
        }
        if line.starts_with("@@ ") {
            let (o, n) = parse_hunk_header(line);
            old_ln = o;
            new_ln = n;
            hunks.push(rows.len());
            rows.push(DiffRow {
                kind: DiffRowKind::HunkHeader,
                file_path: current_file.clone(),
                old_line: None,
                new_line: None,
                old_text: line.to_string(),
                new_text: line.to_string(),
            });
            i += 1;
            continue;
        }
        if let Some(ctx) = line.strip_prefix(' ') {
            rows.push(DiffRow {
                kind: DiffRowKind::Context,
                file_path: current_file.clone(),
                old_line: Some(old_ln),
                new_line: Some(new_ln),
                old_text: ctx.to_string(),
                new_text: ctx.to_string(),
            });
            old_ln += 1;
            new_ln += 1;
            i += 1;
            continue;
        }
        if line.starts_with('-') || line.starts_with('+') {
            let mut removed = Vec::new();
            let mut added = Vec::new();
            while i < lines.len() && lines[i].starts_with('-') && !lines[i].starts_with("--- ") {
                removed.push((old_ln, lines[i][1..].to_string()));
                old_ln += 1;
                i += 1;
            }
            while i < lines.len() && lines[i].starts_with('+') && !lines[i].starts_with("+++ ") {
                added.push((new_ln, lines[i][1..].to_string()));
                new_ln += 1;
                i += 1;
            }
            let pairs = removed.len().max(added.len());
            for k in 0..pairs {
                match (removed.get(k), added.get(k)) {
                    (Some((ol, ot)), Some((nl, nt))) => {
                        rows.push(DiffRow {
                            kind: DiffRowKind::ModifiedPair,
                            file_path: current_file.clone(),
                            old_line: Some(*ol),
                            new_line: Some(*nl),
                            old_text: ot.clone(),
                            new_text: nt.clone(),
                        });
                    }
                    (Some((ol, ot)), None) => {
                        rows.push(DiffRow {
                            kind: DiffRowKind::Removed,
                            file_path: current_file.clone(),
                            old_line: Some(*ol),
                            new_line: None,
                            old_text: ot.clone(),
                            new_text: String::new(),
                        });
                    }
                    (None, Some((nl, nt))) => {
                        rows.push(DiffRow {
                            kind: DiffRowKind::Added,
                            file_path: current_file.clone(),
                            old_line: None,
                            new_line: Some(*nl),
                            old_text: String::new(),
                            new_text: nt.clone(),
                        });
                    }
                    (None, None) => {}
                }
            }
            continue;
        }
        i += 1;
    }

    (rows, hunks)
}

fn parse_hunk_header(header: &str) -> (usize, usize) {
    let mut old_start = 1usize;
    let mut new_start = 1usize;
    for tok in header.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('-')
            && let Some(num) = rest.split(',').next()
            && let Ok(n) = num.parse::<usize>()
        {
            old_start = n;
        } else if let Some(rest) = tok.strip_prefix('+')
            && let Some(num) = rest.split(',').next()
            && let Ok(n) = num.parse::<usize>()
        {
            new_start = n;
        }
    }
    (old_start, new_start)
}

fn word_diff_spans(
    old: &str,
    new: &str,
    for_new: bool,
    theme: &Theme,
    line_bg: Color,
) -> Vec<Span<'static>> {
    if old.len().saturating_add(new.len()) > MAX_WORD_DIFF_COMBINED_BYTES {
        let (text, fg) = if for_new {
            (new, theme.diff_add_fg)
        } else {
            (old, theme.diff_del_fg)
        };
        return vec![Span::styled(
            text.to_string(),
            Style::default().fg(fg).bg(line_bg),
        )];
    }
    let diff = TextDiff::from_words(old, new);
    let mut spans = Vec::new();
    for change in diff.iter_all_changes() {
        match (for_new, change.tag()) {
            (false, ChangeTag::Equal) => {
                spans.push(Span::styled(
                    change.value().to_string(),
                    Style::default().fg(theme.diff_del_fg).bg(line_bg),
                ));
            }
            (false, ChangeTag::Delete) => {
                spans.push(Span::styled(
                    change.value().to_string(),
                    Style::default()
                        .fg(theme.selected_fg)
                        .bg(theme.diff_del_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            (true, ChangeTag::Equal) => {
                spans.push(Span::styled(
                    change.value().to_string(),
                    Style::default().fg(theme.diff_add_fg).bg(line_bg),
                ));
            }
            (true, ChangeTag::Insert) => {
                spans.push(Span::styled(
                    change.value().to_string(),
                    Style::default()
                        .fg(theme.selected_fg)
                        .bg(theme.diff_add_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            _ => {}
        }
    }
    spans
}

fn highlighted_line_spans(path_hint: &str, text: &str, fallback_fg: Color) -> Vec<Span<'static>> {
    if text.is_empty() {
        return Vec::new();
    }
    if text.len() > MAX_HIGHLIGHT_LINE_BYTES {
        return vec![Span::styled(
            text.to_string(),
            Style::default().fg(fallback_fg),
        )];
    }
    let lines = highlight::highlight_lines_if_ready(path_hint, text);
    if let Some(line) = lines.first()
        && !line.spans.is_empty()
    {
        return line
            .spans
            .iter()
            .map(|span| {
                let mut style = span.style;
                if style.fg.is_none() {
                    style = style.fg(fallback_fg);
                }
                Span::styled(span.content.clone(), style)
            })
            .collect();
    }
    vec![Span::styled(
        text.to_string(),
        Style::default().fg(fallback_fg),
    )]
}

fn recolor_cell(spans: Vec<Span<'static>>, bg: Color, fallback_fg: Color) -> Vec<Span<'static>> {
    spans
        .into_iter()
        .map(|span| {
            let mut style = span.style.bg(bg);
            if style.fg.is_none() {
                style = style.fg(fallback_fg);
            }
            Span::styled(span.content, style)
        })
        .collect()
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum()
}

fn truncate_spans(spans: &[Span<'static>], max_width: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let mut content = String::new();
        for ch in span.content.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + w > max_width {
                break;
            }
            content.push(ch);
            used += w;
        }
        if !content.is_empty() {
            out.push(Span::styled(content, span.style));
        }
        if used >= max_width {
            break;
        }
    }
    out
}

fn wrap_spans(spans: &[Span<'static>], max_width: usize) -> Vec<Vec<Span<'static>>> {
    let max_width = max_width.max(1);
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let mut chunk = String::new();
        let style = span.style;
        for ch in span.content.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + w > max_width && used > 0 {
                if !chunk.is_empty() {
                    current.push(Span::styled(std::mem::take(&mut chunk), style));
                }
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            chunk.push(ch);
            used += w;
        }
        if !chunk.is_empty() {
            current.push(Span::styled(chunk, style));
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

fn pad_spans(
    mut spans: Vec<Span<'static>>,
    target_width: usize,
    pad_style: Style,
) -> Vec<Span<'static>> {
    let used = spans_width(&spans);
    if used < target_width {
        spans.push(Span::styled(" ".repeat(target_width - used), pad_style));
    }
    spans
}

fn filler_cell(sym: &SymbolSet, width: usize, style: Style) -> Vec<Span<'static>> {
    let glyph = sym.diff_filler;
    let gw = UnicodeWidthStr::width(glyph).max(1);
    let count = width / gw;
    let mut text = glyph.repeat(count);
    let remainder = width.saturating_sub(count * gw);
    if remainder > 0 {
        text.push_str(&" ".repeat(remainder));
    }
    vec![Span::styled(text, style)]
}

pub fn render_layout(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    if let Some(sidebar) = ui.diff_files_area {
        render_sidebar(state, frame, sidebar, ui);
    }
    let viewer = ui.diff_area.unwrap_or(ui.main_area);
    render_viewer(state, frame, viewer);
}

/// Legacy viewer-only entrypoint (kept for compatibility).
pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    render_viewer(state, frame, area);
}

fn render_sidebar(state: &AppState, frame: &mut Frame, area: Rect, ui: &UiLayout) {
    let theme = &state.theme;
    let focused = state.focus == FocusPane::Main && state.diff.focus_sidebar;
    let title = if state.diff.scope == DiffScope::History {
        format!("Commits ({})", state.diff.commits.len())
    } else {
        format!("Changes ({})", state.diff.panel.len().saturating_sub(1))
    };
    let inner = render_sidebar_frame(state, frame, area, &title, "", focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let inner_w = inner.width as usize;
    let inner_h = inner.height as usize;
    let start = state
        .diff
        .effective_panel_scroll(inner_h)
        .min(state.diff.panel.len().saturating_sub(1));
    let end = (start + inner_h).min(state.diff.panel.len());
    let items: Vec<ListItem> = state.diff.panel[start..end]
        .iter()
        .enumerate()
        .map(|(rel_i, entry)| {
            let abs_i = start + rel_i;
            let is_cursor = abs_i == state.diff.panel_cursor;
            let row_bg = if is_cursor {
                theme.surface_2
            } else {
                theme.surface_1
            };
            let bar = selection_bar_span(is_cursor, theme.accent, row_bg, state.ascii);
            let mut spans: Vec<Span<'static>> = vec![bar];
            if state.diff.scope == DiffScope::History {
                spans.push(Span::styled(
                    truncate_display(
                        &format!(" {}", entry.label),
                        inner_w.saturating_sub(1),
                        state.ascii,
                    ),
                    Style::default().fg(theme.fg).bg(row_bg),
                ));
            } else {
                let stats_txt = format!(" +{} -{}", entry.added, entry.deleted);
                let stats_w = UnicodeWidthStr::width(stats_txt.as_str());
                if entry.file_path.is_none() {
                    let lbl = truncate_display(
                        &format!(" {}", entry.label),
                        inner_w.saturating_sub(1 + stats_w).max(4),
                        state.ascii,
                    );
                    let pad =
                        inner_w.saturating_sub(1 + UnicodeWidthStr::width(lbl.as_str()) + stats_w);
                    spans.push(Span::styled(
                        lbl,
                        Style::default()
                            .fg(theme.accent)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    if pad > 0 {
                        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
                    }
                    spans.push(Span::styled(
                        format!(" +{}", entry.added),
                        Style::default().fg(theme.diff_add_fg).bg(row_bg),
                    ));
                    spans.push(Span::styled(
                        format!(" -{}", entry.deleted),
                        Style::default().fg(theme.diff_del_fg).bg(row_bg),
                    ));
                } else {
                    let status = entry.status.unwrap_or('M');
                    let status_color = match status {
                        'A' => theme.success,
                        'D' => theme.error,
                        '?' => theme.info,
                        _ => theme.warning,
                    };
                    let lbl_budget = inner_w.saturating_sub(4 + stats_w).max(4);
                    let lbl = truncate_display(&entry.label, lbl_budget, state.ascii);
                    let pad =
                        inner_w.saturating_sub(4 + UnicodeWidthStr::width(lbl.as_str()) + stats_w);
                    spans.push(Span::styled(
                        format!(" {status} "),
                        Style::default()
                            .fg(status_color)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled(
                        lbl,
                        Style::default()
                            .fg(if is_cursor {
                                theme.selected_fg
                            } else {
                                theme.fg
                            })
                            .bg(row_bg),
                    ));
                    if pad > 0 {
                        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
                    }
                    spans.push(Span::styled(
                        format!(" +{}", entry.added),
                        Style::default().fg(theme.diff_add_fg).bg(row_bg),
                    ));
                    spans.push(Span::styled(
                        format!(" -{}", entry.deleted),
                        Style::default().fg(theme.diff_del_fg).bg(row_bg),
                    ));
                }
            }
            ListItem::new(Line::from(spans)).style(Style::default().bg(row_bg))
        })
        .collect();
    let mut ls = ListState::default();
    if !state.diff.panel.is_empty()
        && state.diff.panel_cursor >= start
        && state.diff.panel_cursor < end
    {
        ls.select(Some(state.diff.panel_cursor - start));
    }
    let list = List::new(items)
        .style(theme.surface_1_style())
        .highlight_style(theme.selected_row_style());
    frame.render_stateful_widget(list, inner, &mut ls);
    if let Some(hit) = ui.diff_files_scrollbar {
        render_scrollbar_track(
            frame,
            hit.track,
            state,
            state.diff.panel.len(),
            inner_h,
            start,
            focused,
        );
    }
}

fn render_viewer(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let focused = state.focus == FocusPane::Main && !state.diff.focus_sidebar;
    let outer_inner = render_main_frame(state, frame, area, focused);
    let (header_opt, inner) = split_main_header(outer_inner);

    if let Some(hdr) = header_opt {
        let sep = if state.ascii { " | " } else { " · " };
        let (path_label, added, deleted) = if let Some(ref sel) = state.diff.selected_file {
            let st = state.diff.changed_files.iter().find(|f| &f.path == sel);
            (
                sel.clone(),
                st.map(|s| s.added).unwrap_or(0),
                st.map(|s| s.deleted).unwrap_or(0),
            )
        } else if state.diff.scope == DiffScope::History {
            let commit_lbl = state
                .diff
                .selected_commit
                .as_deref()
                .map(|s| &s[..s.len().min(8)])
                .unwrap_or("History");
            let a: usize = state.diff.changed_files.iter().map(|f| f.added).sum();
            let d: usize = state.diff.changed_files.iter().map(|f| f.deleted).sum();
            (format!("commit {commit_lbl}"), a, d)
        } else {
            let a: usize = state.diff.changed_files.iter().map(|f| f.added).sum();
            let d: usize = state.diff.changed_files.iter().map(|f| f.deleted).sum();
            (
                format!("All files ({})", state.diff.changed_files.len()),
                a,
                d,
            )
        };
        let branch_range = state.diff.branch_range_label();
        let pills = diff_header_scope_pills(
            hdr.width,
            state.diff.scope,
            branch_range.as_deref(),
            state.ascii,
        );
        let single_pill = pills.len() == 1;
        let mut right_spans: Vec<Span<'static>> = Vec::with_capacity(pills.len() + 1);
        for (scope, lbl) in pills {
            let is_active = single_pill || scope == state.diff.scope;
            let style = if is_active {
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.surface_2)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted).bg(theme.surface_1)
            };
            right_spans.push(Span::styled(format!(" {lbl} "), style));
        }
        right_spans.push(Span::styled(" ", Style::default().bg(theme.surface_1)));

        let right_w: usize = right_spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let left_budget = (hdr.width as usize).saturating_sub(right_w.saturating_add(1));

        let mut left_spans: Vec<Span<'static>> = Vec::new();
        if let Some(ref range) = branch_range
            && !single_pill
            && left_budget >= 5
        {
            let badge_budget = left_budget.saturating_sub(3).clamp(1, 36);
            let badge = truncate_display(range, badge_budget, state.ascii);
            left_spans.push(Span::styled(
                format!(" [{badge}]"),
                Style::default()
                    .fg(theme.info)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        left_spans.extend([
            Span::styled(
                format!(" {path_label}"),
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  +{added}"),
                Style::default()
                    .fg(theme.diff_add_fg)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" -{deleted}"),
                Style::default()
                    .fg(theme.diff_del_fg)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{sep}{} hunks", state.diff.hunk_indices.len()),
                Style::default().fg(theme.muted).bg(theme.surface_1),
            ),
        ]);
        if state.diff.visual_anchor.is_some() {
            left_spans.push(Span::styled(
                format!("{sep}VISUAL"),
                Style::default()
                    .fg(theme.warning)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        render_main_header(frame, hdr, left_spans, right_spans, theme);
    }

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let search_active = state.search.open && state.search.pane == Some(SearchPane::Diff);
    let (content, search_area) = if search_active {
        if inner.height > 1 {
            (
                Rect::new(inner.x, inner.y, inner.width, inner.height - 1),
                Some(Rect::new(inner.x, inner.bottom() - 1, inner.width, 1)),
            )
        } else {
            (inner, None)
        }
    } else {
        (inner, None)
    };
    let query = state.search_query_for(SearchPane::Diff);

    if let Some(ref notice) = state.diff.notice {
        let p = Paragraph::new(notice.as_str())
            .style(Style::default().fg(theme.muted).bg(theme.surface_0));
        frame.render_widget(p, content);
        if let Some(sa) = search_area {
            render_search_bar(state, frame, sa, SearchPane::Diff);
        }
        return;
    }

    let side_by_side = state.diff.side_by_side && content.width >= 44;
    let inner_h = content.height as usize;
    let total = state.diff.rows.len();
    let start = state.diff.scroll.min(total.saturating_sub(1));
    let sel_range = state.diff.visual_anchor.map(|a| {
        let c = state.diff.cursor;
        (a.min(c), a.max(c))
    });

    if side_by_side {
        let content_rows = inner_h.saturating_sub(1);
        let end = (start + content_rows).min(total);
        let lines = build_side_by_side_lines(
            state,
            &sym,
            theme,
            state.diff.rows[start..end]
                .iter()
                .enumerate()
                .map(|(o, r)| (start + o, r)),
            start,
            &sel_range,
            content.width as usize,
            query,
        );
        frame.render_widget(
            Paragraph::new(lines).style(theme.surface_0_style()),
            content,
        );
    } else {
        let end = (start + inner_h).min(total);
        let mut unified: Vec<Line<'static>> = Vec::new();
        for (offset, row) in state.diff.rows[start..end].iter().enumerate() {
            let idx = start + offset;
            let in_vis = sel_range.is_some_and(|(a, b)| idx >= a && idx <= b);
            let is_cur = idx == state.diff.cursor;
            let marker = if in_vis {
                Span::styled(
                    sym.cursor,
                    Style::default().fg(theme.visual_fg).bg(theme.visual_bg),
                )
            } else if is_cur {
                Span::styled(
                    sym.cursor,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::raw(" ")
            };
            match row.kind {
                DiffRowKind::FileHeader => unified.push(Line::from(vec![
                    marker,
                    Span::styled(
                        row.old_text.clone(),
                        Style::default()
                            .fg(theme.accent)
                            .bg(theme.diff_change_line_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])),
                DiffRowKind::HunkHeader => unified.push(Line::from(vec![
                    marker,
                    Span::styled(
                        row.old_text.clone(),
                        Style::default()
                            .fg(theme.warning)
                            .bg(theme.diff_change_line_bg),
                    ),
                ])),
                DiffRowKind::Context => {
                    let ln = row.new_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    let mut spans = vec![
                        marker,
                        Span::styled(format!("{ln}   "), Style::default().fg(theme.muted)),
                    ];
                    spans.extend(highlighted_line_spans(
                        &row.file_path,
                        &row.new_text,
                        theme.fg,
                    ));
                    unified.push(Line::from(spans));
                }
                DiffRowKind::Removed => {
                    let ln = row.old_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    let mut spans = vec![
                        marker,
                        Span::styled(
                            format!("{ln} - "),
                            Style::default()
                                .fg(theme.diff_del_fg)
                                .bg(theme.diff_del_line_bg),
                        ),
                    ];
                    let content =
                        highlighted_line_spans(&row.file_path, &row.old_text, theme.diff_del_fg);
                    spans.extend(recolor_cell(
                        content,
                        theme.diff_del_line_bg,
                        theme.diff_del_fg,
                    ));
                    unified.push(Line::from(spans));
                }
                DiffRowKind::Added => {
                    let ln = row.new_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    let mut spans = vec![
                        marker,
                        Span::styled(
                            format!("{ln} + "),
                            Style::default()
                                .fg(theme.diff_add_fg)
                                .bg(theme.diff_add_line_bg),
                        ),
                    ];
                    let content =
                        highlighted_line_spans(&row.file_path, &row.new_text, theme.diff_add_fg);
                    spans.extend(recolor_cell(
                        content,
                        theme.diff_add_line_bg,
                        theme.diff_add_fg,
                    ));
                    unified.push(Line::from(spans));
                }
                DiffRowKind::ModifiedPair => {
                    let ol = row.old_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    let nl = row.new_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    let mut del_spans = vec![
                        marker.clone(),
                        Span::styled(
                            format!("{ol} - "),
                            Style::default()
                                .fg(theme.diff_del_fg)
                                .bg(theme.diff_del_line_bg),
                        ),
                    ];
                    del_spans.extend(word_diff_spans(
                        &row.old_text,
                        &row.new_text,
                        false,
                        theme,
                        theme.diff_del_line_bg,
                    ));
                    unified.push(Line::from(del_spans));

                    let mut add_spans = vec![
                        marker,
                        Span::styled(
                            format!("{nl} + "),
                            Style::default()
                                .fg(theme.diff_add_fg)
                                .bg(theme.diff_add_line_bg),
                        ),
                    ];
                    add_spans.extend(word_diff_spans(
                        &row.old_text,
                        &row.new_text,
                        true,
                        theme,
                        theme.diff_add_line_bg,
                    ));
                    unified.push(Line::from(add_spans));
                }
            }
        }
        if let Some(q) = query {
            for line in &mut unified {
                *line = apply_search_highlight_line(line, Some(q), theme);
            }
        }
        let mut para = Paragraph::new(unified).style(theme.surface_0_style());
        if state.diff.wrap_lines {
            para = para.wrap(Wrap { trim: false });
        }
        frame.render_widget(para, content);
    }

    if let Some(sa) = search_area {
        render_search_bar(state, frame, sa, SearchPane::Diff);
    }
    if let Some(hit) = ScrollbarHit::from_inner(content) {
        render_scrollbar_track(
            frame,
            hit.track,
            state,
            total,
            content.height as usize,
            start,
            focused,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn build_side_by_side_lines<'a>(
    state: &AppState,
    sym: &SymbolSet,
    theme: &Theme,
    rows: impl Iterator<Item = (usize, &'a DiffRow)>,
    _start: usize,
    sel_range: &Option<(usize, usize)>,
    width: usize,
    query: Option<&str>,
) -> Vec<Line<'static>> {
    let left_w = width.saturating_sub(1) / 2;
    let right_w = width.saturating_sub(1).saturating_sub(left_w);
    let center_style = Style::default().fg(theme.border_subtle).bg(theme.surface_0);
    let header_left = " Old";
    let header_right = " New";
    let header_bg = theme.surface_1;
    let header_pad = Style::default().fg(theme.muted).bg(header_bg);
    let mut header_spans = vec![Span::styled(
        format!(
            "{:<width$}",
            truncate_display(header_left, left_w, state.ascii),
            width = left_w
        ),
        header_pad,
    )];
    header_spans.push(Span::styled(sym.separator.to_string(), center_style));
    header_spans.push(Span::styled(
        format!(
            "{:<width$}",
            truncate_display(header_right, right_w, state.ascii),
            width = right_w
        ),
        header_pad,
    ));
    let mut lines = vec![Line::from(header_spans)];

    for (idx, row) in rows {
        let in_vis = sel_range.is_some_and(|(a, b)| idx >= a && idx <= b);
        let is_cur = idx == state.diff.cursor;
        let num_style = if in_vis {
            Style::default().fg(theme.visual_fg).bg(theme.visual_bg)
        } else if is_cur {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted)
        };
        let ol = row.old_line.map_or("    ".into(), |n| format!("{n:>4}"));
        let nl = row.new_line.map_or("    ".into(), |n| format!("{n:>4}"));

        let (left_raw, right_raw, left_bg, right_bg): (
            Vec<Span<'static>>,
            Vec<Span<'static>>,
            Option<Color>,
            Option<Color>,
        ) = match row.kind {
            DiffRowKind::FileHeader => {
                let st = Style::default()
                    .fg(theme.accent)
                    .bg(theme.diff_change_line_bg)
                    .add_modifier(Modifier::BOLD);
                (
                    vec![Span::styled(row.old_text.clone(), st)],
                    vec![Span::styled(row.new_text.clone(), st)],
                    Some(theme.diff_change_line_bg),
                    Some(theme.diff_change_line_bg),
                )
            }
            DiffRowKind::HunkHeader => {
                let st = Style::default()
                    .fg(theme.warning)
                    .bg(theme.diff_change_line_bg);
                (
                    vec![Span::styled(row.old_text.clone(), st)],
                    vec![Span::styled(row.new_text.clone(), st)],
                    Some(theme.diff_change_line_bg),
                    Some(theme.diff_change_line_bg),
                )
            }
            DiffRowKind::Context => {
                let mut spans = vec![Span::styled(format!("{ol}   "), num_style)];
                spans.extend(highlighted_line_spans(
                    &row.file_path,
                    &row.old_text,
                    theme.fg,
                ));
                (spans.clone(), spans, None, None)
            }
            DiffRowKind::Removed => {
                let bg = theme.diff_del_line_bg;
                let mut spans = vec![Span::styled(
                    format!("{ol} - "),
                    Style::default().fg(theme.diff_del_fg).bg(bg),
                )];
                let content =
                    highlighted_line_spans(&row.file_path, &row.old_text, theme.diff_del_fg);
                spans.extend(recolor_cell(content, bg, theme.diff_del_fg));
                (
                    spans,
                    filler_cell(sym, right_w, Style::default().fg(theme.muted).bg(bg)),
                    Some(bg),
                    Some(bg),
                )
            }
            DiffRowKind::Added => {
                let bg = theme.diff_add_line_bg;
                let mut spans = vec![Span::styled(
                    format!("{nl} + "),
                    Style::default().fg(theme.diff_add_fg).bg(bg),
                )];
                let content =
                    highlighted_line_spans(&row.file_path, &row.new_text, theme.diff_add_fg);
                spans.extend(recolor_cell(content, bg, theme.diff_add_fg));
                (
                    filler_cell(sym, left_w, Style::default().fg(theme.muted).bg(bg)),
                    spans,
                    Some(bg),
                    Some(bg),
                )
            }
            DiffRowKind::ModifiedPair => {
                let del_bg = theme.diff_del_line_bg;
                let add_bg = theme.diff_add_line_bg;
                let mut l_spans = vec![Span::styled(
                    format!("{ol} - "),
                    Style::default().fg(theme.diff_del_fg).bg(del_bg),
                )];
                l_spans.extend(word_diff_spans(
                    &row.old_text,
                    &row.new_text,
                    false,
                    theme,
                    del_bg,
                ));
                let mut r_spans = vec![Span::styled(
                    format!("{nl} + "),
                    Style::default().fg(theme.diff_add_fg).bg(add_bg),
                )];
                r_spans.extend(word_diff_spans(
                    &row.old_text,
                    &row.new_text,
                    true,
                    theme,
                    add_bg,
                ));
                (l_spans, r_spans, Some(del_bg), Some(add_bg))
            }
        };

        let wrap = state.diff.wrap_lines;
        let left_wrapped = if wrap {
            wrap_spans(&truncate_spans(&left_raw, usize::MAX), left_w)
        } else {
            vec![truncate_spans(&left_raw, left_w)]
        };
        let right_wrapped = if wrap {
            wrap_spans(&truncate_spans(&right_raw, usize::MAX), right_w)
        } else {
            vec![truncate_spans(&right_raw, right_w)]
        };
        let height = left_wrapped.len().max(right_wrapped.len()).max(1);
        let empty_left_bg = left_bg.unwrap_or(theme.surface_0);
        let empty_right_bg = right_bg.unwrap_or(theme.surface_0);
        for line_idx in 0..height {
            let l_raw = left_wrapped.get(line_idx).cloned().unwrap_or_default();
            let r_raw = right_wrapped.get(line_idx).cloned().unwrap_or_default();
            let l_style = Style::default().bg(empty_left_bg);
            let r_style = Style::default().bg(empty_right_bg);
            let l_line = pad_spans(l_raw, left_w, l_style);
            let r_line = pad_spans(r_raw, right_w, r_style);
            let mut spans = l_line;
            spans.push(Span::styled(sym.separator.to_string(), center_style));
            spans.extend(r_line);
            let mut line = Line::from(spans);
            if let Some(q) = query {
                line = apply_search_highlight_line(&line, Some(q), theme);
            }
            lines.push(line);
        }
    }
    lines
}

/// Resolve workspace directory for a diff/files refresh helper.
pub fn workspace_path_for(root: &Path, raw_ws: &str) -> PathBuf {
    PathBuf::from(orbit_core::v4::resolve_workspace(root, raw_ws).path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_scope_next_cycles_extended_scopes() {
        assert_eq!(DiffScope::Unstaged.next(), DiffScope::Staged);
        assert_eq!(DiffScope::Staged.next(), DiffScope::Head);
        assert_eq!(DiffScope::Head.next(), DiffScope::Unpushed);
        assert_eq!(DiffScope::Unpushed.next(), DiffScope::Branch);
        assert_eq!(DiffScope::Branch.next(), DiffScope::History);
        assert_eq!(DiffScope::History.next(), DiffScope::Unstaged);
    }

    #[test]
    fn long_lines_bypass_word_diff_and_syntect_guards() {
        let theme = Theme::default();
        let long_old = "a ".repeat(MAX_WORD_DIFF_COMBINED_BYTES);
        let long_new = "b ".repeat(MAX_WORD_DIFF_COMBINED_BYTES);
        let del_spans =
            word_diff_spans(&long_old, &long_new, false, &theme, theme.diff_del_line_bg);
        assert_eq!(del_spans.len(), 1);
        assert_eq!(del_spans[0].content.as_ref(), long_old);
        let add_spans = word_diff_spans(&long_old, &long_new, true, &theme, theme.diff_add_line_bg);
        assert_eq!(add_spans.len(), 1);
        assert_eq!(add_spans[0].content.as_ref(), long_new);

        let long_code = "let x = 1; ".repeat(MAX_HIGHLIGHT_LINE_BYTES);
        let hl_spans = highlighted_line_spans("main.rs", &long_code, theme.fg);
        assert_eq!(hl_spans.len(), 1);
        assert_eq!(hl_spans[0].content.as_ref(), long_code);
    }

    #[test]
    fn read_bounded_truncates_cleanly_at_limit() {
        let payload = b"line1\nline2\nline3\n";
        let (buf, truncated) = read_bounded(&payload[..], 10);
        assert!(truncated);
        assert_eq!(buf, b"line1\nline");
    }

    #[test]
    fn apply_filter_retains_truncation_notice_when_scoped_reload_unavailable() {
        let mut diff = DiffState {
            workspace_dir: PathBuf::from("/nonexistent/orbit-diff-test"),
            scope: DiffScope::Unpushed,
            diff_truncated: true,
            selected_file: Some("late_file.rs".to_string()),
            ..Default::default()
        };
        diff.apply_filter();
        assert_eq!(diff.rows.len(), 1);
        assert_eq!(diff.rows[0].file_path, "late_file.rs");
        assert!(
            diff.rows[0].old_text.contains("truncated at 8 MiB"),
            "expected truncation notice for late file, got {:?}",
            diff.rows[0].old_text
        );
    }

    #[test]
    fn untracked_bounded_caps_large_text_skips_binary_and_bounds_empty_file_headers() {
        let td = std::env::temp_dir().join(format!("orbit-diff-untracked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&td);
        fs::create_dir_all(&td).expect("mkdir");
        fs::write(td.join("big.txt"), "hello world\n".repeat(200)).expect("write big.txt");
        fs::write(td.join("bin.dat"), b"abc\0def\x01").expect("write bin.dat");

        let mut rows = Vec::new();
        let (added, rows_emitted, bytes_read, truncated) =
            append_untracked_rows_bounded(&mut rows, &td, "big.txt", 128, 8);
        assert!(truncated);
        assert_eq!(bytes_read, 128);
        assert_eq!(rows_emitted, rows.len());
        assert!(
            rows.len() <= 8,
            "rows must never exceed budget: {}",
            rows.len()
        );
        assert!(added <= 5);
        assert!(
            rows.iter()
                .any(|r| r.old_text.contains("Untracked file truncated"))
        );

        let mut bin_rows = Vec::new();
        let (bin_added, bin_emitted, _, bin_trunc) =
            append_untracked_rows_bounded(&mut bin_rows, &td, "bin.dat", 128, 10);
        assert_eq!(bin_added, 0);
        assert_eq!(bin_emitted, 2);
        assert!(!bin_trunc);
        assert!(
            bin_rows
                .iter()
                .any(|r| r.old_text.contains("Binary untracked file"))
        );

        // Aggregate cap MUST count headers of empty untracked files and reserve the omission banner.
        let mut empty_names = Vec::new();
        for i in 0..25 {
            let name = format!("empty_{i:02}.txt");
            fs::write(td.join(&name), "").expect("write empty file");
            empty_names.push(name);
        }
        let mut batch_rows = Vec::new();
        let mut status_map = BTreeMap::new();
        let mut num_map = BTreeMap::new();
        let batch_trunc = append_untracked_batch_bounded(
            &mut batch_rows,
            &td,
            &empty_names,
            &mut status_map,
            &mut num_map,
            1024,
            1024 * 1024,
            11,
        );
        assert!(batch_trunc);
        assert!(
            batch_rows.len() <= 11,
            "aggregate rows across empty files must stay <= budget (11), got {}",
            batch_rows.len()
        );
        assert!(
            batch_rows
                .iter()
                .any(|r| r.old_text.contains("additional untracked file(s) omitted")),
            "expected omission notice row"
        );
        assert_eq!(status_map.len(), 25);

        let _ = fs::remove_dir_all(&td);
    }

    #[cfg(unix)]
    #[test]
    fn run_command_bounded_errors_on_grandchild_held_pipe_instead_of_empty_ok() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "(sleep 5) & sleep 5"]);
        let start = Instant::now();
        let res = run_command_bounded(cmd, "sh-timeout", Duration::from_millis(150), 1024);
        let elapsed = start.elapsed();
        assert!(res.is_err(), "expected timeout error, got {res:?}");
        assert!(
            elapsed < Duration::from_secs(2),
            "timeout must not block waiting on inherited grandchild pipe: elapsed={elapsed:?}"
        );

        // Even when the direct child exits 0, a grandchild holding stdout open past the pipe wait
        // MUST return Err instead of silently returning Ok(("", false)).
        let mut cmd2 = Command::new("sh");
        cmd2.args(["-c", "printf patch; sleep 2 & exit 0"]);
        let start2 = Instant::now();
        let res2 = run_command_bounded(cmd2, "sh-leaked-pipe", Duration::from_millis(150), 1024);
        let elapsed2 = start2.elapsed();
        assert!(
            res2.is_err(),
            "leaked grandchild pipe after exit 0 must error instead of silent empty Ok, got {res2:?}"
        );
        assert!(
            elapsed2 < Duration::from_secs(2),
            "leaked pipe error must return promptly, elapsed={elapsed2:?}"
        );
    }
}
