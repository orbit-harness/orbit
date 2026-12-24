use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ignore::WalkBuilder;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{AppState, FocusPane};
use crate::highlight;
use crate::views::truncate_display;

pub const MAX_WALK_FILES: usize = 5000;
pub const MAX_GREP_HITS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepHit {
    pub rel_path: String,
    pub line_num: usize,
    pub snippet: String,
}

#[derive(Debug, Clone, Default)]
pub struct FilesState {
    pub workspace_dir: PathBuf,
    pub entries: Vec<String>,
    pub tree_cursor: usize,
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
        self.tree_cursor = self.tree_cursor.min(self.entries.len().saturating_sub(1));
        if self.open_rel_path.is_none()
            && let Some(first) = self.entries.first().cloned()
        {
            self.open_file(&first, 0);
        }
    }

    pub fn open_file(&mut self, rel_path: &str, line_idx: usize) {
        let full = self.workspace_dir.join(rel_path);
        let content = fs::read_to_string(&full)
            .unwrap_or_else(|e| format!("(cannot read {}: {e})", full.display()));
        let total = content.lines().count();
        self.open_rel_path = Some(rel_path.to_string());
        self.open_content = content;
        self.code_cursor = line_idx.min(total.saturating_sub(1));
        self.code_scroll = self.code_cursor.saturating_sub(5);
        self.visual_anchor = None;
        if let Some(pos) = self.entries.iter().position(|e| e == rel_path) {
            self.tree_cursor = pos;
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

pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    let tree_w = ((area.width as usize * 30) / 100).clamp(20, 38) as u16;
    let split = if area.width >= 56 {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(tree_w), Constraint::Min(20)])
            .split(area)
    } else {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(0), Constraint::Min(10)])
            .split(area)
    };

    let main_focused = state.focus == FocusPane::Main;
    if split[0].width > 0 {
        let tree_border = if main_focused && !state.files.focus_code {
            Style::default().fg(Color::Cyan)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let inner_w = split[0].width.saturating_sub(2) as usize;
        let items: Vec<ListItem> = state
            .files
            .entries
            .iter()
            .map(|p| {
                let active = state.files.open_rel_path.as_deref() == Some(p.as_str());
                let st = if active {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Gray)
                };
                ListItem::new(Line::from(Span::styled(
                    truncate_display(p, inner_w, state.ascii),
                    st,
                )))
            })
            .collect();
        let mut ls = ListState::default();
        if !state.files.entries.is_empty() {
            ls.select(Some(
                state.files.tree_cursor.min(state.files.entries.len() - 1),
            ));
        }
        let list = List::new(items)
            .block(
                Block::default()
                    .title(format!(
                        " Files ({}) f:find F:grep ",
                        state.files.entries.len()
                    ))
                    .borders(Borders::ALL)
                    .border_style(tree_border),
            )
            .highlight_style(
                Style::default()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            );
        frame.render_stateful_widget(list, split[0], &mut ls);
    }

    let code_border = if main_focused && state.files.focus_code {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let title = match &state.files.open_rel_path {
        Some(rel) => {
            let vis = if let Some((_, a, b)) = state.files.selected_line_range()
                && state.files.visual_anchor.is_some()
            {
                format!(" [VISUAL L{a}-L{b} · h: quote] ")
            } else {
                " [V: visual · h: quote · e: $EDITOR] ".to_string()
            };
            format!(" {rel}{vis}")
        }
        None => " Code Viewer (press f to open a file) ".to_string(),
    };

    let inner_h = split[1].height.saturating_sub(2) as usize;
    let raw_lines = highlight::highlight_lines_if_ready(
        state.files.open_rel_path.as_deref().unwrap_or(""),
        &state.files.open_content,
    );
    let total = raw_lines.len();
    let start = state.files.code_scroll.min(total.saturating_sub(1));
    let end = (start + inner_h).min(total);

    let sel_range = state.files.visual_anchor.map(|a| {
        let c = state.files.code_cursor;
        (a.min(c), a.max(c))
    });

    let rendered: Vec<Line<'static>> = if total == 0 {
        vec![Line::styled(
            "(empty file or no workspace files found)",
            Style::default().fg(Color::DarkGray),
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
                        .fg(Color::Black)
                        .bg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else if is_cursor {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                let mut spans = vec![Span::styled(format!("{:>4} │ ", idx + 1), gutter_style)];
                if in_visual {
                    for s in &line.spans {
                        spans.push(Span::styled(
                            s.content.to_string(),
                            s.style.bg(Color::Rgb(55, 55, 25)),
                        ));
                    }
                } else {
                    spans.extend(line.spans.iter().cloned());
                }
                Line::from(spans)
            })
            .collect()
    };

    let mut para = Paragraph::new(rendered).block(
        Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(code_border),
    );
    if state.wrap_lines {
        para = para.wrap(Wrap { trim: false });
    }
    frame.render_widget(para, split[1]);
}
