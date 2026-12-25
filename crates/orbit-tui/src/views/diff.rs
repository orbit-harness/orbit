use std::path::{Path, PathBuf};
use std::process::Command;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use similar::{ChangeTag, TextDiff};

use crate::app::{AppState, FocusPane};
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::views::{themed_pane_block, truncate_display};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffScope {
    #[default]
    Unstaged,
    Staged,
    Head,
}

impl DiffScope {
    pub fn next(self) -> Self {
        match self {
            Self::Unstaged => Self::Staged,
            Self::Staged => Self::Head,
            Self::Head => Self::Unstaged,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unstaged => "Unstaged",
            Self::Staged => "Staged",
            Self::Head => "HEAD",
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

#[derive(Debug, Clone, Default)]
pub struct DiffState {
    pub workspace_dir: PathBuf,
    pub scope: DiffScope,
    pub side_by_side: bool,
    pub rows: Vec<DiffRow>,
    pub hunk_indices: Vec<usize>,
    pub cursor: usize,
    pub scroll: usize,
    pub visual_anchor: Option<usize>,
    pub notice: Option<String>,
}

impl DiffState {
    pub fn load(&mut self, workspace: PathBuf) {
        self.workspace_dir = workspace.clone();
        self.cursor = 0;
        self.scroll = 0;
        self.visual_anchor = None;
        self.rows.clear();
        self.hunk_indices.clear();
        self.notice = None;

        if !workspace.join(".git").exists() {
            self.notice = Some("Workspace is not a Git repository (non-Git folder)".to_string());
            return;
        }

        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(&workspace)
            .args(["diff", "--no-color", "--no-ext-diff"]);
        match self.scope {
            DiffScope::Unstaged => {}
            DiffScope::Staged => {
                cmd.arg("--cached");
            }
            DiffScope::Head => {
                cmd.arg("HEAD");
            }
        }

        match cmd.output() {
            Ok(out) if out.status.success() => {
                let raw = String::from_utf8_lossy(&out.stdout);
                let (rows, hunks) = parse_unified_diff(&raw);
                if rows.is_empty() {
                    self.notice = Some(format!(
                        "No {} changes (press g to cycle Unstaged / Staged / HEAD)",
                        self.scope.label()
                    ));
                }
                self.rows = rows;
                self.hunk_indices = hunks;
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                self.notice = Some(if err.is_empty() {
                    "git diff failed".to_string()
                } else {
                    err
                });
            }
            Err(e) => {
                self.notice = Some(format!("failed to invoke git: {e}"));
            }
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
        let row = self.rows.get(self.cursor)?;
        if row.file_path.is_empty() {
            return None;
        }
        Some(self.workspace_dir.join(&row.file_path))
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
    // Format: @@ -old_start,old_len +new_start,new_len @@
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

fn word_diff_spans(old: &str, new: &str, for_new: bool, theme: &Theme) -> Vec<Span<'static>> {
    let diff = TextDiff::from_words(old, new);
    let mut spans = Vec::new();
    for change in diff.iter_all_changes() {
        match (for_new, change.tag()) {
            (false, ChangeTag::Equal) => {
                spans.push(Span::styled(
                    change.value().to_string(),
                    Style::default().fg(theme.diff_del_fg),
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
                    Style::default().fg(theme.diff_add_fg),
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

pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let focused = state.focus == FocusPane::Main;
    let mode_lbl = if state.diff.side_by_side {
        "Side-by-Side"
    } else {
        "Unified"
    };
    let vis_lbl = if state.diff.visual_anchor.is_some() {
        " [VISUAL · h: quote]"
    } else {
        ""
    };
    let title = format!(
        " Diff [{} · {} · {} hunks]{vis_lbl} (v: layout · g: scope · ]/[: hunks · V+h: quote) ",
        state.diff.scope.label(),
        mode_lbl,
        state.diff.hunk_indices.len()
    );
    let block = themed_pane_block(state, title, focused);

    if let Some(ref notice) = state.diff.notice {
        let p = Paragraph::new(notice.as_str())
            .style(Style::default().fg(theme.muted).bg(theme.bg))
            .block(block);
        frame.render_widget(p, area);
        return;
    }

    let inner = block.inner(area);
    frame.render_widget(block, area);
    let inner_h = inner.height as usize;
    let total = state.diff.rows.len();
    let start = state.diff.scroll.min(total.saturating_sub(1));
    let end = (start + inner_h).min(total);
    let sel_range = state.diff.visual_anchor.map(|a| {
        let c = state.diff.cursor;
        (a.min(c), a.max(c))
    });

    if state.diff.side_by_side && inner.width >= 44 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(inner);
        let left_w = cols[0].width.saturating_sub(7) as usize;
        let right_w = cols[1].width.saturating_sub(7) as usize;
        let mut left_lines = Vec::new();
        let mut right_lines = Vec::new();

        for (offset, row) in state.diff.rows[start..end].iter().enumerate() {
            let idx = start + offset;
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

            match row.kind {
                DiffRowKind::FileHeader => {
                    let st = Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD);
                    left_lines.push(Line::styled(
                        truncate_display(&row.old_text, cols[0].width as usize, state.ascii),
                        st,
                    ));
                    right_lines.push(Line::styled(
                        truncate_display(&row.new_text, cols[1].width as usize, state.ascii),
                        st,
                    ));
                }
                DiffRowKind::HunkHeader => {
                    let st = Style::default().fg(theme.warning);
                    left_lines.push(Line::styled(
                        truncate_display(&row.old_text, cols[0].width as usize, state.ascii),
                        st,
                    ));
                    right_lines.push(Line::styled(
                        truncate_display(&row.new_text, cols[1].width as usize, state.ascii),
                        st,
                    ));
                }
                DiffRowKind::Context => {
                    left_lines.push(Line::from(vec![
                        Span::styled(format!("{ol} {} ", sym.separator), num_style),
                        Span::styled(
                            truncate_display(&row.old_text, left_w, state.ascii),
                            Style::default().fg(theme.fg),
                        ),
                    ]));
                    right_lines.push(Line::from(vec![
                        Span::styled(format!("{nl} {} ", sym.separator), num_style),
                        Span::styled(
                            truncate_display(&row.new_text, right_w, state.ascii),
                            Style::default().fg(theme.fg),
                        ),
                    ]));
                }
                DiffRowKind::Removed => {
                    left_lines.push(Line::from(vec![
                        Span::styled(format!("{ol} - "), num_style),
                        Span::styled(
                            truncate_display(&row.old_text, left_w, state.ascii),
                            Style::default().fg(theme.diff_del_fg),
                        ),
                    ]));
                    right_lines.push(Line::from(Span::styled(
                        format!("     {}", sym.separator),
                        Style::default().fg(theme.muted),
                    )));
                }
                DiffRowKind::Added => {
                    left_lines.push(Line::from(Span::styled(
                        format!("     {}", sym.separator),
                        Style::default().fg(theme.muted),
                    )));
                    right_lines.push(Line::from(vec![
                        Span::styled(format!("{nl} + "), num_style),
                        Span::styled(
                            truncate_display(&row.new_text, right_w, state.ascii),
                            Style::default().fg(theme.diff_add_fg),
                        ),
                    ]));
                }
                DiffRowKind::ModifiedPair => {
                    let mut l_spans = vec![Span::styled(format!("{ol} - "), num_style)];
                    l_spans.extend(word_diff_spans(&row.old_text, &row.new_text, false, theme));
                    left_lines.push(Line::from(l_spans));

                    let mut r_spans = vec![Span::styled(format!("{nl} + "), num_style)];
                    r_spans.extend(word_diff_spans(&row.old_text, &row.new_text, true, theme));
                    right_lines.push(Line::from(r_spans));
                }
            }
        }
        frame.render_widget(
            Paragraph::new(left_lines).style(theme.base_style()),
            cols[0],
        );
        frame.render_widget(
            Paragraph::new(right_lines).style(theme.base_style()),
            cols[1],
        );
    } else {
        let mut unified = Vec::new();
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
                            .add_modifier(Modifier::BOLD),
                    ),
                ])),
                DiffRowKind::HunkHeader => unified.push(Line::from(vec![
                    marker,
                    Span::styled(row.old_text.clone(), Style::default().fg(theme.warning)),
                ])),
                DiffRowKind::Context => {
                    let ln = row.new_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    unified.push(Line::from(vec![
                        marker,
                        Span::styled(format!("{ln}   "), Style::default().fg(theme.muted)),
                        Span::styled(row.new_text.clone(), Style::default().fg(theme.fg)),
                    ]));
                }
                DiffRowKind::Removed => {
                    let ln = row.old_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    unified.push(Line::from(vec![
                        marker,
                        Span::styled(format!("{ln} - "), Style::default().fg(theme.diff_del_fg)),
                        Span::styled(row.old_text.clone(), Style::default().fg(theme.diff_del_fg)),
                    ]));
                }
                DiffRowKind::Added => {
                    let ln = row.new_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    unified.push(Line::from(vec![
                        marker,
                        Span::styled(format!("{ln} + "), Style::default().fg(theme.diff_add_fg)),
                        Span::styled(row.new_text.clone(), Style::default().fg(theme.diff_add_fg)),
                    ]));
                }
                DiffRowKind::ModifiedPair => {
                    let ol = row.old_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    let nl = row.new_line.map_or("    ".into(), |n| format!("{n:>4}"));
                    let mut del_spans = vec![
                        marker.clone(),
                        Span::styled(format!("{ol} - "), Style::default().fg(theme.diff_del_fg)),
                    ];
                    del_spans.extend(word_diff_spans(&row.old_text, &row.new_text, false, theme));
                    unified.push(Line::from(del_spans));

                    let mut add_spans = vec![
                        marker,
                        Span::styled(format!("{nl} + "), Style::default().fg(theme.diff_add_fg)),
                    ];
                    add_spans.extend(word_diff_spans(&row.old_text, &row.new_text, true, theme));
                    unified.push(Line::from(add_spans));
                }
            }
        }
        frame.render_widget(Paragraph::new(unified).style(theme.base_style()), inner);
    }
    if let Some(hit) = crate::layout::ScrollbarHit::from_inner(inner) {
        crate::views::render_scrollbar_track(
            frame, hit.track, state, total, inner_h, start, focused,
        );
    }
}

/// Resolve workspace directory for a diff/files refresh helper.
pub fn workspace_path_for(root: &Path, raw_ws: &str) -> PathBuf {
    PathBuf::from(orbit_core::v4::resolve_workspace(root, raw_ws).path)
}
