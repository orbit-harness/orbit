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
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{AppState, FocusPane};
use crate::highlight;
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
use crate::views::{render_pane_frame, render_scrollbar_track, truncate_display};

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
        self.collapsed_dirs.clear();
        self.rebuild_tree_rows();
        self.tree_cursor = self.tree_cursor.min(self.entries.len().saturating_sub(1));
        if self.open_rel_path.is_none()
            && let Some(first) = self.entries.first().cloned()
        {
            self.open_file(&first, 0);
        } else if let Some(ref open) = self.open_rel_path.clone() {
            self.sync_tree_to_path(open);
        }
    }

    pub fn open_file(&mut self, rel_path: &str, line_idx: usize) {
        let full = self.workspace_dir.join(rel_path);
        self.open_rel_path = Some(rel_path.to_string());
        self.visual_anchor = None;
        if let Some(pos) = self.entries.iter().position(|e| e == rel_path) {
            self.tree_cursor = pos;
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

pub fn render(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let main_focused = state.focus == FocusPane::Main;

    if let Some(tree_area) = ui.files_tree_area {
        let tree_focused = main_focused && !state.files.focus_code;
        let tree_title = format!("Files ({})  f find · F grep", state.files.entries.len());
        let inner = render_pane_frame(state, frame, tree_area, &tree_title, tree_focused);
        let inner_w = inner.width as usize;
        let inner_h = inner.height as usize;
        let start = state
            .files
            .effective_tree_scroll(inner_h)
            .min(state.files.tree_rows.len().saturating_sub(1));
        let end = (start + inner_h).min(state.files.tree_rows.len());
        let items: Vec<ListItem> = state.files.tree_rows[start..end]
            .iter()
            .map(|row| {
                let active =
                    !row.is_dir && state.files.open_rel_path.as_deref() == Some(row.path.as_str());
                let st = if active {
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD)
                } else if row.is_dir {
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg)
                };
                let icon = if row.is_dir {
                    if state.files.collapsed_dirs.contains(&row.path) {
                        sym.fold_closed
                    } else {
                        sym.fold_open
                    }
                } else {
                    sym.bullet
                };
                let indent = "  ".repeat(row.depth);
                let status = tree_row_status(state, row);
                let marker = status.map(|c| format!(" {c}")).unwrap_or_default();
                let label = format!(" {indent}{icon} {}", row.name);
                let avail = inner_w.saturating_sub(marker.len());
                let mut spans = vec![Span::styled(
                    truncate_display(&label, avail, state.ascii),
                    st,
                )];
                if let Some(c) = status {
                    let color = match c {
                        'A' => theme.success,
                        'D' => theme.error,
                        '?' => theme.info,
                        _ => theme.warning,
                    };
                    spans.push(Span::styled(
                        format!(" {c}"),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ));
                }
                ListItem::new(Line::from(spans))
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
            .style(theme.panel_style())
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
    let title = match &state.files.open_rel_path {
        Some(rel) => {
            let vis = if let Some((_, a, b)) = state.files.selected_line_range()
                && state.files.visual_anchor.is_some()
            {
                format!(" · visual L{a}-L{b} · h quote")
            } else {
                " · V visual · h quote · e edit".to_string()
            };
            format!("{rel}{vis}")
        }
        None => "Code Viewer · f to open file".to_string(),
    };

    let inner = render_pane_frame(state, frame, code_area, &title, code_focused);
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
    let total = raw_lines.len();
    let start = state.files.code_scroll.min(total.saturating_sub(1));
    let end = (start + inner_h).min(total);
    let query = state.search_query_for(crate::app::SearchPane::Files);

    let sel_range = state.files.visual_anchor.map(|a| {
        let c = state.files.code_cursor;
        (a.min(c), a.max(c))
    });

    let rendered: Vec<Line<'static>> = if total == 0 {
        vec![Line::styled(
            "(empty file or no workspace files found)",
            Style::default().fg(theme.muted),
        )]
    } else {
        raw_lines[start..end]
            .iter()
            .enumerate()
            .map(|(offset, line)| {
                let idx = start + offset;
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
                let mut spans = vec![Span::styled(
                    format!("{:>4} {} ", idx + 1, sym.separator),
                    gutter_style,
                )];
                if in_visual {
                    for s in &line.spans {
                        spans.push(Span::styled(
                            s.content.to_string(),
                            s.style.bg(theme.visual_bg),
                        ));
                    }
                } else {
                    spans.extend(line.spans.iter().cloned());
                }
                let mut line = Line::from(spans);
                if let Some(q) = query {
                    line = crate::views::apply_search_highlight_line(&line, Some(q), theme);
                }
                line
            })
            .collect()
    };

    let mut para = Paragraph::new(rendered).style(theme.panel_style());
    if state.wrap_lines {
        para = para.wrap(Wrap { trim: false });
    }
    frame.render_widget(para, content_area);
    if let Some(sa) = search_area {
        crate::views::render_search_bar(state, frame, sa, crate::app::SearchPane::Files);
    }
    if let Some(hit) = crate::layout::ScrollbarHit::from_inner(content_area) {
        render_scrollbar_track(frame, hit.track, state, total, inner_h, start, code_focused);
    }
}
