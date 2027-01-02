use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ignore::WalkBuilder;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, FocusPane};
use crate::highlight;
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
use crate::views::shell::{
    render_main_frame, render_main_header, render_sidebar_frame, selection_bar_span,
    split_main_header,
};
use crate::views::{render_scrollbar_track, truncate_display};

pub const MAX_WALK_FILES: usize = 5000;
pub const MAX_GREP_HITS: usize = 200;
pub const MAX_OPEN_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepHit {
    pub rel_path: String,
    pub line_num: usize,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTreeRow {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
}

#[derive(Debug, Clone, Default)]
pub struct FilesState {
    pub workspace_dir: PathBuf,
    pub entries: Vec<String>,
    pub git_status: BTreeMap<String, char>,
    pub tree_rows: Vec<FileTreeRow>,
    pub collapsed_dirs: BTreeSet<String>,
    pub tree_cursor: usize,
    pub tree_row_cursor: usize,
    pub tree_selected_dir: Option<String>,
    pub tree_scroll: usize,
    pub open_rel_path: Option<String>,
    pub open_content: String,
    pub raw_markdown: bool,
    pub code_cursor: usize, // 0-based line index
    pub code_scroll: usize,
    pub visual_anchor: Option<usize>,
    pub focus_code: bool,
}

impl FilesState {
    pub fn load_workspace(&mut self, workspace_dir: PathBuf) {
        self.workspace_dir = workspace_dir.clone();
        self.entries = collect_workspace_files(&workspace_dir);
        self.git_status = load_git_status(&workspace_dir);
        self.collapsed_dirs = collect_all_dirs(&self.entries);
        self.rebuild_tree_rows();
        self.tree_cursor = self.tree_cursor.min(self.entries.len().saturating_sub(1));
        if self.open_rel_path.is_none()
            && let Some(first) = self.entries.first().cloned()
        {
            let initial = self
                .entries
                .iter()
                .find(|entry| !entry.contains('/'))
                .cloned()
                .unwrap_or(first);
            self.open_file_with_expand(&initial, 0, false);
        } else if let Some(ref open) = self.open_rel_path.clone() {
            self.sync_tree_to_path(open);
        }
    }

    pub fn open_file(&mut self, rel_path: &str, line_idx: usize) {
        self.open_file_with_expand(rel_path, line_idx, true);
    }

    fn open_file_with_expand(&mut self, rel_path: &str, line_idx: usize, expand: bool) {
        let full = self.workspace_dir.join(rel_path);
        self.open_rel_path = Some(rel_path.to_string());
        self.visual_anchor = None;
        if let Some(pos) = self.entries.iter().position(|e| e == rel_path) {
            self.tree_cursor = pos;
        }
        if expand && self.expand_ancestors(rel_path) {
            self.rebuild_tree_rows();
        }
        self.sync_tree_to_path(rel_path);

        let size = fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
        if size > MAX_OPEN_FILE_BYTES {
            let mb = size as f64 / (1024.0 * 1024.0);
            self.open_content = format!("Large file ({mb:.1} MB) — press e to open externally");
            self.code_cursor = 0;
            self.code_scroll = 0;
            return;
        }
        let bytes = match fs::read(&full) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.open_content = format!("(cannot read {}: {e})", full.display());
                self.code_cursor = 0;
                self.code_scroll = 0;
                return;
            }
        };
        let is_binary =
            bytes.iter().take(8192).any(|&b| b == 0) || std::str::from_utf8(&bytes).is_err();
        if is_binary {
            let mb = bytes.len() as f64 / (1024.0 * 1024.0);
            self.open_content = format!("Binary file ({mb:.1} MB) — press e to open externally");
            self.code_cursor = 0;
            self.code_scroll = 0;
            return;
        }
        let content = String::from_utf8(bytes).unwrap_or_default();
        let total = content.lines().count();
        self.open_content = content;
        self.code_cursor = line_idx.min(total.saturating_sub(1));
        self.code_scroll = self.code_cursor.saturating_sub(5);
    }

    pub fn rebuild_tree_rows(&mut self) {
        let mut root = TreeNode::default();
        for entry in &self.entries {
            let parts: Vec<&str> = entry.split('/').filter(|p| !p.is_empty()).collect();
            if parts.is_empty() {
                continue;
            }
            let mut node = &mut root;
            for dir in &parts[..parts.len() - 1] {
                node = node.dirs.entry((*dir).to_string()).or_default();
            }
            let name = parts[parts.len() - 1].to_string();
            node.files.push((name, entry.clone()));
        }
        let mut rows = Vec::new();
        flatten_tree(&root, "", 0, &self.collapsed_dirs, &mut rows);
        self.tree_rows = rows;
        if self.tree_rows.is_empty() {
            self.tree_row_cursor = 0;
            self.tree_scroll = 0;
            self.tree_selected_dir = None;
        } else {
            self.tree_row_cursor = self.tree_row_cursor.min(self.tree_rows.len() - 1);
        }
    }

    fn sync_tree_to_path(&mut self, rel_path: &str) {
        if let Some(pos) = self.tree_rows.iter().position(|r| r.path == rel_path) {
            self.tree_row_cursor = pos;
        }
        self.tree_selected_dir = None;
    }

    pub fn select_tree_row(&mut self, index: usize) -> Option<FileTreeRow> {
        if index >= self.tree_rows.len() {
            return None;
        }
        self.tree_row_cursor = index;
        let row = self.tree_rows[index].clone();
        if row.is_dir {
            self.tree_selected_dir = Some(row.path.clone());
        } else {
            self.tree_selected_dir = None;
            if let Some(pos) = self.entries.iter().position(|e| e == &row.path) {
                self.tree_cursor = pos;
            }
        }
        Some(row)
    }

    pub fn move_tree_cursor(&mut self, delta: isize) {
        if self.tree_rows.is_empty() {
            return;
        }
        let next = if delta >= 0 {
            (self.tree_row_cursor + delta as usize).min(self.tree_rows.len() - 1)
        } else {
            self.tree_row_cursor.saturating_sub((-delta) as usize)
        };
        self.select_tree_row(next);
    }

    pub fn toggle_selected_dir(&mut self) {
        let Some(dir) = self.tree_selected_dir.clone() else {
            return;
        };
        if !self.collapsed_dirs.remove(&dir) {
            self.collapsed_dirs.insert(dir.clone());
        }
        self.rebuild_tree_rows();
        if let Some(pos) = self.tree_rows.iter().position(|r| r.path == dir) {
            self.tree_row_cursor = pos;
        }
        self.tree_selected_dir = Some(dir);
    }

    pub fn expand_ancestors(&mut self, rel_path: &str) -> bool {
        let parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() <= 1 {
            return false;
        }
        let mut changed = false;
        let mut prefix = String::new();
        for part in &parts[..parts.len() - 1] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            if self.collapsed_dirs.remove(&prefix) {
                changed = true;
            }
        }
        changed
    }

    pub fn expand_all_dirs(&mut self) {
        self.collapsed_dirs.clear();
        self.rebuild_tree_rows();
        if let Some(ref open) = self.open_rel_path.clone() {
            self.sync_tree_to_path(open);
        }
    }

    pub fn collapse_all_dirs(&mut self) {
        self.collapsed_dirs = collect_all_dirs(&self.entries);
        self.rebuild_tree_rows();
    }

    pub fn is_rendered_markdown(&self) -> bool {
        let is_md = self
            .open_rel_path
            .as_deref()
            .is_some_and(|rel| rel.to_ascii_lowercase().ends_with(".md"));
        is_md && !self.raw_markdown
    }

    pub fn clamp_code_scroll(&mut self, wrap_lines: bool, content_width: usize, viewport_h: usize) {
        let lines: Vec<&str> = self.open_content.lines().collect();
        if lines.is_empty() {
            self.code_scroll = 0;
            self.code_cursor = 0;
            return;
        }
        self.code_cursor = self.code_cursor.min(lines.len() - 1);
        let viewport = viewport_h.max(1);
        let counts: Vec<usize> = if !wrap_lines {
            vec![1; lines.len()]
        } else {
            let text_width = content_width.saturating_sub(8).max(1);
            lines
                .iter()
                .map(|line| {
                    let w = UnicodeWidthStr::width(*line);
                    if w == 0 { 1 } else { w.div_ceil(text_width) }
                })
                .collect()
        };
        let total: usize = counts.iter().sum();
        let max_start = if total <= viewport {
            0
        } else {
            let mut suffix = 0usize;
            let mut best = 0usize;
            for (idx, count) in counts.iter().enumerate().rev() {
                suffix += *count;
                if suffix >= viewport {
                    best = idx;
                }
            }
            best
        };
        if self.code_scroll > max_start {
            self.code_scroll = max_start;
        }
    }

    pub fn effective_tree_scroll(&self, viewport_h: usize) -> usize {
        if viewport_h == 0 || self.tree_rows.is_empty() {
            return 0;
        }
        let max_scroll = self.tree_rows.len().saturating_sub(viewport_h);
        let cur = self.tree_scroll.min(max_scroll);
        if self.tree_row_cursor < cur {
            self.tree_row_cursor
        } else if self.tree_row_cursor >= cur + viewport_h {
            (self.tree_row_cursor + 1 - viewport_h).min(max_scroll)
        } else {
            cur
        }
    }

    pub fn open_abs_path(&self) -> Option<PathBuf> {
        self.open_rel_path
            .as_ref()
            .map(|rel| self.workspace_dir.join(rel))
    }

    pub fn selected_line_range(&self) -> Option<(String, usize, usize)> {
        let rel = self.open_rel_path.as_ref()?;
        let cur = self.code_cursor;
        let (a, b) = match self.visual_anchor {
            Some(anchor) => (anchor.min(cur), anchor.max(cur)),
            None => (cur, cur),
        };
        Some((rel.clone(), a + 1, b + 1))
    }

    pub fn quote_prefix(&self) -> Option<String> {
        let (rel, start, end) = self.selected_line_range()?;
        if start == end {
            Some(format!("{rel}:L{start} — "))
        } else {
            Some(format!("{rel}:L{start}-L{end} — "))
        }
    }
}

/// Collect every directory path implied by the flat file entry list.
pub fn collect_all_dirs(entries: &[String]) -> BTreeSet<String> {
    let mut dirs = BTreeSet::new();
    for entry in entries {
        let parts: Vec<&str> = entry.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() <= 1 {
            continue;
        }
        let mut prefix = String::new();
        for part in &parts[..parts.len() - 1] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            dirs.insert(prefix.clone());
        }
    }
    dirs
}

/// Load a path -> single-char git status map from `git status --porcelain`.
pub fn load_git_status(workspace: &Path) -> BTreeMap<String, char> {
    let mut map = BTreeMap::new();
    if !workspace.join(".git").exists() {
        return map;
    }
    let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(["status", "--porcelain"])
        .output()
    else {
        return map;
    };
    if !out.status.success() {
        return map;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if line.len() < 4 {
            continue;
        }
        let code = &line[..2];
        let raw_path = line[3..].trim();
        let path = raw_path
            .rsplit(" -> ")
            .next()
            .unwrap_or(raw_path)
            .trim()
            .trim_matches('"');
        if path.is_empty() {
            continue;
        }
        let ch = if code.contains('?') {
            '?'
        } else if code.contains('A') {
            'A'
        } else if code.contains('D') {
            'D'
        } else {
            'M'
        };
        map.insert(path.to_string(), ch);
    }
    map
}

fn tree_row_status(state: &AppState, row: &FileTreeRow) -> Option<char> {
    if row.is_dir {
        let prefix = format!("{}/", row.path);
        for (path, ch) in &state.files.git_status {
            if path.starts_with(&prefix) {
                return Some(*ch);
            }
        }
        None
    } else {
        state.files.git_status.get(&row.path).copied()
    }
}

/// Walk workspace files respecting `.gitignore`, skipping `.git/` and `.orbit/`.
pub fn collect_workspace_files(workspace: &Path) -> Vec<String> {
    if !workspace.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    let walker = WalkBuilder::new(workspace)
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            name != ".git" && name != ".orbit" && name != "target" && name != "node_modules"
        })
        .build();

    for entry in walker.flatten() {
        if files.len() >= MAX_WALK_FILES {
            break;
        }
        if entry.file_type().is_some_and(|ft| ft.is_file())
            && let Ok(rel) = entry.path().strip_prefix(workspace)
        {
            files.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    files.sort();
    files
}

/// Fuzzy-rank workspace files using `nucleo-matcher`.
pub fn fuzzy_filter_files(files: &[String], query: &str) -> Vec<String> {
    let q = query.trim();
    if q.is_empty() {
        return files.iter().take(100).cloned().collect();
    }
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let pattern = Pattern::parse(q, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let mut scored: Vec<(u32, &String)> = files
        .iter()
        .filter_map(|path| {
            let hay = Utf32Str::new(path, &mut buf);
            pattern.score(hay, &mut matcher).map(|score| (score, path))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored
        .into_iter()
        .take(100)
        .map(|(_, p)| p.clone())
        .collect()
}

/// Search `query` in `workspace`, preferring `git grep` inside Git repos and
/// falling back to a pure-Rust `ignore` walk for non-Git workspaces.
pub fn grep_workspace(workspace: &Path, query: &str) -> Vec<GrepHit> {
    let q = query.trim();
    if q.is_empty() || !workspace.is_dir() {
        return Vec::new();
    }

    if workspace.join(".git").exists()
        && let Ok(out) = Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(["grep", "-n", "--no-color", "-I", "-F", "--", q])
            .output()
        && (out.status.success() || out.status.code() == Some(1))
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut hits = Vec::new();
        for line in stdout.lines().take(MAX_GREP_HITS) {
            let mut parts = line.splitn(3, ':');
            if let (Some(rel), Some(lnum_s), Some(snip)) =
                (parts.next(), parts.next(), parts.next())
                && let Ok(line_num) = lnum_s.parse::<usize>()
            {
                hits.push(GrepHit {
                    rel_path: rel.to_string(),
                    line_num,
                    snippet: snip.trim().to_string(),
                });
            }
        }
        return hits;
    }

    // Pure-Rust fallback for non-Git workspaces.
    let needle_low = q.to_ascii_lowercase();
    let mut hits = Vec::new();
    for rel in collect_workspace_files(workspace) {
        if hits.len() >= MAX_GREP_HITS {
            break;
        }
        let full = workspace.join(&rel);
        let Ok(content) = fs::read_to_string(&full) else {
            continue;
        };
        for (idx, line) in content.lines().enumerate() {
            if line.to_ascii_lowercase().contains(&needle_low) {
                hits.push(GrepHit {
                    rel_path: rel.clone(),
                    line_num: idx + 1,
                    snippet: line.trim().to_string(),
                });
                if hits.len() >= MAX_GREP_HITS {
                    break;
                }
            }
        }
    }
    hits
}

#[derive(Debug, Default)]
struct TreeNode {
    dirs: BTreeMap<String, TreeNode>,
    files: Vec<(String, String)>,
}

fn flatten_tree(
    node: &TreeNode,
    prefix: &str,
    depth: usize,
    collapsed: &BTreeSet<String>,
    out: &mut Vec<FileTreeRow>,
) {
    for (dir_name, child) in &node.dirs {
        let path = if prefix.is_empty() {
            dir_name.clone()
        } else {
            format!("{prefix}/{dir_name}")
        };
        let is_collapsed = collapsed.contains(&path);
        out.push(FileTreeRow {
            path: path.clone(),
            name: dir_name.clone(),
            is_dir: true,
            depth,
        });
        if !is_collapsed {
            flatten_tree(child, &path, depth + 1, collapsed, out);
        }
    }
    let mut files = node.files.clone();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path) in files {
        out.push(FileTreeRow {
            path,
            name,
            is_dir: false,
            depth,
        });
    }
}

fn language_hint_for_path(rel_path: &str) -> &'static str {
    let ext = rel_path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "Rust",
        "py" => "Python",
        "ts" | "tsx" => "TypeScript",
        "js" | "jsx" => "JavaScript",
        "md" | "markdown" => "Markdown",
        "toml" => "TOML",
        "json" | "jsonl" => "JSON",
        "yaml" | "yml" => "YAML",
        "sh" | "zsh" | "bash" => "Shell",
        "go" => "Go",
        "c" | "h" => "C",
        "cpp" | "cc" | "hpp" => "C++",
        "html" => "HTML",
        "css" => "CSS",
        "sql" => "SQL",
        _ => "Text",
    }
}

pub fn render(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let main_focused = state.focus == FocusPane::Main;

    if let Some(tree_area) = ui.files_tree_area {
        let tree_focused = main_focused && !state.files.focus_code;
        let tree_title = format!("Files ({})", state.files.entries.len());
        let inner = render_sidebar_frame(
            state,
            frame,
            tree_area,
            &tree_title,
            "/ search",
            tree_focused,
        );
        let inner_w = inner.width as usize;
        let inner_h = inner.height as usize;
        let start = state
            .files
            .effective_tree_scroll(inner_h)
            .min(state.files.tree_rows.len().saturating_sub(1));
        let end = (start + inner_h).min(state.files.tree_rows.len());
        let items: Vec<ListItem> = state.files.tree_rows[start..end]
            .iter()
            .enumerate()
            .map(|(rel_i, row)| {
                let abs_i = start + rel_i;
                let is_cursor = abs_i == state.files.tree_row_cursor;
                let active =
                    !row.is_dir && state.files.open_rel_path.as_deref() == Some(row.path.as_str());
                let row_bg = if is_cursor {
                    theme.surface_2
                } else {
                    theme.surface_1
                };
                let bar =
                    selection_bar_span(is_cursor || active, theme.accent, row_bg, state.ascii);
                let st = if active || is_cursor {
                    Style::default()
                        .fg(if is_cursor {
                            theme.selected_fg
                        } else {
                            theme.accent
                        })
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD)
                } else if row.is_dir {
                    Style::default()
                        .fg(theme.warning)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg).bg(row_bg)
                };
                let icon = if row.is_dir {
                    if state.files.collapsed_dirs.contains(&row.path) {
                        sym.fold_closed
                    } else {
                        sym.fold_open
                    }
                } else {
                    sym.idle_dot
                };
                let indent = "  ".repeat(row.depth);
                let status = tree_row_status(state, row);
                let marker_w = if status.is_some() { 2 } else { 0 };
                let label = format!(" {indent}{icon} {}", row.name);
                let avail = inner_w.saturating_sub(1 + marker_w);
                let trimmed = truncate_display(&label, avail, state.ascii);
                let pad =
                    inner_w.saturating_sub(1 + UnicodeWidthStr::width(trimmed.as_str()) + marker_w);
                let mut spans = vec![bar, Span::styled(trimmed, st)];
                if pad > 0 {
                    spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
                }
                if let Some(c) = status {
                    let color = match c {
                        'A' => theme.success,
                        'D' => theme.error,
                        '?' => theme.info,
                        _ => theme.warning,
                    };
                    spans.push(Span::styled(
                        format!("{c} "),
                        Style::default()
                            .fg(color)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                ListItem::new(Line::from(spans)).style(Style::default().bg(row_bg))
            })
            .collect();
        let mut ls = ListState::default();
        if !state.files.tree_rows.is_empty()
            && state.files.tree_row_cursor >= start
            && state.files.tree_row_cursor < end
        {
            ls.select(Some(state.files.tree_row_cursor - start));
        }
        let list = List::new(items)
            .style(theme.surface_1_style())
            .highlight_style(theme.selected_row_style());
        frame.render_stateful_widget(list, inner, &mut ls);
        if let Some(hit) = ui.files_tree_scrollbar {
            render_scrollbar_track(
                frame,
                hit.track,
                state,
                state.files.tree_rows.len(),
                inner_h,
                start,
                tree_focused,
            );
        }
    }

    let Some(code_area) = ui.files_code_area else {
        return;
    };
    let code_focused = main_focused && state.files.focus_code;
    let is_md = state
        .files
        .open_rel_path
        .as_deref()
        .is_some_and(|rel| rel.to_ascii_lowercase().ends_with(".md"));
    let sep = if state.ascii { " | " } else { " · " };
    let line_count = state.files.open_content.lines().count();

    let outer_inner = render_main_frame(state, frame, code_area, code_focused);
    let (header_opt, inner) = split_main_header(outer_inner);
    if let Some(hdr) = header_opt {
        let left_spans = match &state.files.open_rel_path {
            Some(rel) => {
                let lang = language_hint_for_path(rel);
                let mut sp = vec![
                    Span::styled(
                        format!(" {rel}"),
                        Style::default()
                            .fg(theme.fg)
                            .bg(theme.surface_1)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{sep}{lang}{sep}{line_count} lines"),
                        Style::default().fg(theme.muted).bg(theme.surface_1),
                    ),
                ];
                if is_md {
                    let md_lbl = if state.files.raw_markdown {
                        "raw"
                    } else {
                        "rendered"
                    };
                    sp.push(Span::styled(
                        format!("{sep}md:{md_lbl}"),
                        Style::default().fg(theme.info).bg(theme.surface_1),
                    ));
                }
                if let Some((_, a, b)) = state.files.selected_line_range()
                    && state.files.visual_anchor.is_some()
                {
                    sp.push(Span::styled(
                        format!("{sep}VISUAL L{a}-L{b}"),
                        Style::default()
                            .fg(theme.warning)
                            .bg(theme.surface_1)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                sp
            }
            None => vec![Span::styled(
                " Files · press f to find a file",
                Style::default().fg(theme.muted).bg(theme.surface_1),
            )],
        };
        let right_spans = vec![
            Span::styled(
                " [d] Diff ",
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.surface_2)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(theme.surface_1)),
        ];
        render_main_header(frame, hdr, left_spans, right_spans, theme);
    }

    let search_active =
        state.search.open && state.search.pane == Some(crate::app::SearchPane::Files);
    let (content_area, search_area) = if search_active && inner.height > 1 {
        (
            Rect::new(inner.x, inner.y, inner.width, inner.height - 1),
            Some(Rect::new(inner.x, inner.bottom() - 1, inner.width, 1)),
        )
    } else {
        (inner, None)
    };
    let inner_h = content_area.height as usize;
    let is_notice = state.files.open_content.starts_with("Binary file (")
        || state.files.open_content.starts_with("Large file (");
    let query = state.search_query_for(crate::app::SearchPane::Files);

    if is_md && !state.files.raw_markdown && !is_notice {
        let render_for_width = |width: usize| -> Vec<Line<'static>> {
            let text = crate::markdown::render_markdown_cached(
                &state.files.open_content,
                width.max(1),
                state.wrap_lines,
                theme,
                state.ascii,
                highlight::is_ready(),
            );
            let mut logical: Vec<Line<'static>> = text.lines;
            if let Some(q) = query {
                for line in &mut logical {
                    *line = crate::views::apply_search_highlight_line(line, Some(q), theme);
                }
            }
            if state.wrap_lines {
                let mut out = Vec::new();
                for line in logical {
                    for chunk in crate::views::wrap_styled_spans(&line.spans, width.max(1)) {
                        out.push(Line::from(chunk));
                    }
                }
                out
            } else {
                logical
            }
        };
        let mut width = content_area.width.max(1) as usize;
        let mut visual = render_for_width(width);
        let reserve = visual.len() > inner_h && width > 1;
        if reserve {
            width -= 1;
            visual = render_for_width(width);
        }
        let total = visual.len();
        let max_scroll = total.saturating_sub(inner_h);
        let start = state.files.code_scroll.min(max_scroll);
        let end = (start + inner_h).min(total);
        let slice: Vec<Line<'static>> = if total == 0 {
            vec![Line::styled(
                "(empty file or no workspace files found)",
                Style::default().fg(theme.muted),
            )]
        } else {
            visual[start..end].to_vec()
        };
        frame.render_widget(
            Paragraph::new(slice).style(theme.surface_0_style()),
            content_area,
        );
        if let Some(sa) = search_area {
            crate::views::render_search_bar(state, frame, sa, crate::app::SearchPane::Files);
        }
        if total > inner_h
            && let Some(hit) = crate::layout::ScrollbarHit::from_inner(content_area)
        {
            render_scrollbar_track(frame, hit.track, state, total, inner_h, start, code_focused);
        }
        return;
    }

    let raw_lines = if is_notice {
        vec![Line::from(Span::styled(
            state.files.open_content.clone(),
            Style::default().fg(theme.warning),
        ))]
    } else {
        highlight::highlight_lines_if_ready(
            state.files.open_rel_path.as_deref().unwrap_or(""),
            &state.files.open_content,
        )
    };
    let total_logical = raw_lines.len();
    if total_logical == 0 {
        frame.render_widget(
            Paragraph::new(Line::styled(
                "(empty file or no workspace files found)",
                Style::default().fg(theme.muted),
            ))
            .style(theme.surface_0_style()),
            content_area,
        );
        if let Some(sa) = search_area {
            crate::views::render_search_bar(state, frame, sa, crate::app::SearchPane::Files);
        }
        return;
    }

    let sel_range = state.files.visual_anchor.map(|a| {
        let c = state.files.code_cursor;
        (a.min(c), a.max(c))
    });
    let sep_w = UnicodeWidthStr::width(sym.separator).max(1);
    let digits = total_logical.max(1).to_string().len().max(4);
    let gutter_w = digits + 1 + sep_w + 1;

    let build_visual = |width: usize| -> (Vec<Line<'static>>, Vec<usize>) {
        let text_width = width.saturating_sub(gutter_w).max(1);
        let mut visual_lines: Vec<Line<'static>> = Vec::new();
        let mut first_indices: Vec<usize> = Vec::with_capacity(total_logical);
        for (idx, line) in raw_lines.iter().enumerate() {
            first_indices.push(visual_lines.len());
            let in_visual = sel_range.is_some_and(|(a, b)| idx >= a && idx <= b);
            let is_cursor = idx == state.files.code_cursor;
            let gutter_style = if in_visual {
                Style::default()
                    .fg(theme.visual_fg)
                    .bg(theme.visual_bg)
                    .add_modifier(Modifier::BOLD)
            } else if is_cursor {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted)
            };
            let content_spans: Vec<Span<'static>> = if in_visual {
                line.spans
                    .iter()
                    .map(|s| Span::styled(s.content.to_string(), s.style.bg(theme.visual_bg)))
                    .collect()
            } else {
                line.spans.clone()
            };
            let mut content_line = Line::from(content_spans);
            if let Some(q) = query {
                content_line =
                    crate::views::apply_search_highlight_line(&content_line, Some(q), theme);
            }
            let segments: Vec<Vec<Span<'static>>> = if state.wrap_lines {
                crate::views::wrap_styled_spans(&content_line.spans, text_width)
            } else {
                vec![crate::views::truncate_styled_spans(
                    &content_line.spans,
                    text_width,
                )]
            };
            for (seg_idx, seg) in segments.into_iter().enumerate() {
                let gutter = if seg_idx == 0 {
                    format!("{:>digits$} {} ", idx + 1, sym.separator)
                } else {
                    " ".repeat(gutter_w)
                };
                let gstyle = if seg_idx == 0 {
                    gutter_style
                } else {
                    Style::default().fg(theme.muted)
                };
                let mut spans = vec![Span::styled(gutter, gstyle)];
                spans.extend(seg);
                visual_lines.push(Line::from(spans));
            }
        }
        (visual_lines, first_indices)
    };

    let mut width = content_area.width.max(1) as usize;
    let (mut visual_lines, mut first_indices) = build_visual(width);
    let reserve = visual_lines.len() > inner_h && width > 1;
    if reserve {
        width -= 1;
        let (v, f) = build_visual(width);
        visual_lines = v;
        first_indices = f;
    }
    let total_visual = visual_lines.len();
    let max_visual = total_visual.saturating_sub(inner_h);
    let logical_start = state.files.code_scroll.min(total_logical.saturating_sub(1));
    let start_visual = first_indices
        .get(logical_start)
        .copied()
        .unwrap_or(0)
        .min(max_visual);
    let end_visual = (start_visual + inner_h).min(total_visual);
    let rendered: Vec<Line<'static>> = visual_lines[start_visual..end_visual].to_vec();

    frame.render_widget(
        Paragraph::new(rendered).style(theme.surface_0_style()),
        content_area,
    );
    if let Some(sa) = search_area {
        crate::views::render_search_bar(state, frame, sa, crate::app::SearchPane::Files);
    }
    if total_visual > inner_h
        && let Some(hit) = crate::layout::ScrollbarHit::from_inner(content_area)
    {
        render_scrollbar_track(
            frame,
            hit.track,
            state,
            total_visual,
            inner_h,
            start_visual,
            code_focused,
        );
    }
}

/// Compute the exact rendered visual line count for the `Files` code/markdown viewer
/// so scrollbar hit-testing and drag offsets match the rendered viewport 1:1.
pub fn code_viewer_total_lines(
    state: &AppState,
    code_area: Rect,
    bordered: bool,
) -> (usize, usize) {
    let inner = crate::layout::main_body_rect(code_area, bordered);
    let search_active =
        state.search.open && state.search.pane == Some(crate::app::SearchPane::Files);
    let content_h = if search_active && inner.height > 1 {
        inner.height - 1
    } else {
        inner.height
    } as usize;
    let is_notice = state.files.open_content.starts_with("Binary file (")
        || state.files.open_content.starts_with("Large file (");
    let width = inner.width.saturating_sub(1).max(1) as usize;
    if state.files.is_rendered_markdown() && !is_notice {
        let text = crate::markdown::render_markdown_cached(
            &state.files.open_content,
            width,
            state.wrap_lines,
            &state.theme,
            state.ascii,
            highlight::is_ready(),
        );
        let total = if state.wrap_lines {
            text.lines
                .iter()
                .map(|l| crate::views::wrap_styled_spans(&l.spans, width).len())
                .sum()
        } else {
            text.lines.len()
        };
        return (total, content_h);
    }
    let logical: Vec<&str> = state.files.open_content.lines().collect();
    if logical.is_empty() {
        return (0, content_h);
    }
    if !state.wrap_lines {
        return (logical.len(), content_h);
    }
    let digits = logical.len().to_string().len().max(3);
    let gutter_w = digits + 3;
    let content_w = width.saturating_sub(gutter_w).max(1);
    let total: usize = logical
        .iter()
        .map(|l| {
            let w = unicode_width::UnicodeWidthStr::width(*l);
            if w == 0 { 1 } else { w.div_ceil(content_w) }
        })
        .sum();
    (total, content_h)
}
