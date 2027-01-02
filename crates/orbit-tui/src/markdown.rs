//! Width-budgeted GFM Markdown renderer for `orbit-tui`.
//!
//! Sourced strictly from [`Theme`] and [`SymbolSet`] (zero hardcoded colors) with:
//! - styled inline spans (`bold`, `italic`, inline code, strikethrough) inside cells
//! - natural width, longest-word minimum, and grapheme hard-floor table layout
//! - proportional wrapping when `wrap_lines` is enabled, natural widths otherwise
//! - box-drawing table borders from `SymbolSet::for_ascii(ascii).table`
//! - fenced code blocks with a language header and lazy `syntect` highlighting
//! - a small render cache keyed on content/width/wrap/theme/ascii/syntect readiness

use std::sync::{Mutex, OnceLock};

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::highlight;
use crate::symbols::SymbolSet;
use crate::theme::{Theme, ThemeKind};

#[derive(Debug, Clone, PartialEq, Eq)]
struct RenderKey {
    content_hash: u64,
    viewport_width: usize,
    wrap_lines: bool,
    theme_kind: ThemeKind,
    ascii: bool,
    syntect_ready: bool,
}

struct RenderEntry {
    key: RenderKey,
    text: Text<'static>,
}

fn cache_cell() -> &'static Mutex<Option<RenderEntry>> {
    static CACHE: OnceLock<Mutex<Option<RenderEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Clear the single-entry Markdown render cache (useful in tests).
pub fn clear_render_cache() {
    if let Ok(mut guard) = cache_cell().lock() {
        *guard = None;
    }
}

fn content_hash(content: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in content.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Backward-compatible default renderer (dark theme, wide viewport, wrapping enabled).
pub fn render_markdown(md: &str) -> Text<'static> {
    let theme = Theme::dark();
    render_markdown_themed(md, &theme, false)
}

/// Theme-aware renderer with a comfortable wide viewport and wrapping enabled.
pub fn render_markdown_themed(md: &str, theme: &Theme, ascii: bool) -> Text<'static> {
    render_markdown_internal(md, theme, ascii, 120, true, highlight::is_ready())
}

/// Render Markdown through the bounded render cache.
///
/// Cache key: `(content_hash, viewport_width, wrap_lines, theme_kind, ascii, syntect_ready)`.
pub fn render_markdown_cached(
    md: &str,
    viewport_width: usize,
    wrap_lines: bool,
    theme: &Theme,
    ascii: bool,
    syntect_ready: bool,
) -> Text<'static> {
    let key = RenderKey {
        content_hash: content_hash(md),
        viewport_width,
        wrap_lines,
        theme_kind: theme.kind,
        ascii,
        syntect_ready,
    };
    if let Ok(guard) = cache_cell().lock()
        && let Some(entry) = guard.as_ref()
        && entry.key == key
    {
        return entry.text.clone();
    }
    let text =
        render_markdown_internal(md, theme, ascii, viewport_width, wrap_lines, syntect_ready);
    if let Ok(mut guard) = cache_cell().lock() {
        *guard = Some(RenderEntry {
            key,
            text: text.clone(),
        });
    }
    text
}

#[derive(Debug, Clone)]
struct Cluster {
    text: String,
    style: Style,
    width: usize,
    whitespace: bool,
}

#[derive(Debug, Default)]
struct TableCollect {
    alignments: Vec<Alignment>,
    header: Vec<Vec<Span<'static>>>,
    rows: Vec<Vec<Vec<Span<'static>>>>,
    current_row: Vec<Vec<Span<'static>>>,
    current_cell: Vec<Span<'static>>,
    in_head: bool,
    in_cell: bool,
}

struct MarkdownRenderer<'a> {
    theme: &'a Theme,
    sym: SymbolSet,
    viewport_width: usize,
    wrap_lines: bool,
    syntect_ready: bool,
    lines: Vec<Line<'static>>,
    current: Vec<Span<'static>>,
    style_stack: Vec<Style>,
    in_code_block: bool,
    code_lang: Option<String>,
    code_buf: String,
    in_blockquote: bool,
    pending_bullet: bool,
    in_heading: bool,
    heading_buf: String,
    in_link: bool,
    current_section: String,
    table: Option<TableCollect>,
}

fn render_markdown_internal(
    md: &str,
    theme: &Theme,
    ascii: bool,
    viewport_width: usize,
    wrap_lines: bool,
    syntect_ready: bool,
) -> Text<'static> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_STRIKETHROUGH);

    let mut renderer = MarkdownRenderer {
        theme,
        sym: SymbolSet::for_ascii(ascii),
        viewport_width,
        wrap_lines,
        syntect_ready,
        lines: Vec::new(),
        current: Vec::new(),
        style_stack: vec![Style::default().fg(theme.fg)],
        in_code_block: false,
        code_lang: None,
        code_buf: String::new(),
        in_blockquote: false,
        pending_bullet: false,
        in_heading: false,
        heading_buf: String::new(),
        in_link: false,
        current_section: String::new(),
        table: None,
    };

    for ev in Parser::new_ext(md, opts) {
        renderer.handle_event(ev);
    }
    renderer.flush_line();
    Text::from(renderer.lines)
}

impl<'a> MarkdownRenderer<'a> {
    fn flush_line(&mut self) {
        if !self.current.is_empty() {
            self.lines
                .push(Line::from(std::mem::take(&mut self.current)));
        }
    }

    fn base_style(&self) -> Style {
        Style::default().fg(self.theme.fg)
    }

    fn cell_base_style(&self, in_head: bool) -> Style {
        if in_head {
            Style::default()
                .fg(self.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            self.base_style()
        }
    }

    fn push_bullet_if_pending(&mut self) {
        if self.pending_bullet {
            self.pending_bullet = false;
            self.current.push(Span::styled(
                format!("  {} ", self.sym.bullet),
                Style::default().fg(self.theme.accent),
            ));
        }
    }

    fn handle_event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.handle_start(tag),
            Event::End(tag) => self.handle_end(tag),
            Event::Text(txt) => self.handle_text(&txt),
            Event::Code(code) => self.handle_code(&code),
            Event::SoftBreak => {
                if self.table.as_ref().is_some_and(|t| t.in_cell) {
                    self.push_cell_text(" ", self.current_style());
                } else {
                    self.current.push(Span::raw(" "));
                }
            }
            Event::HardBreak => {
                if self.table.as_ref().is_some_and(|t| t.in_cell) {
                    self.push_cell_text(" ", self.current_style());
                } else {
                    self.flush_line();
                }
            }
            Event::Rule => {
                self.flush_line();
                self.lines.push(Line::from(Span::styled(
                    self.sym.h_rule.repeat(40),
                    Style::default().fg(self.theme.border),
                )));
            }
            Event::TaskListMarker(checked) => {
                self.pending_bullet = false;
                let marker = if checked { "  [x] " } else { "  [ ] " };
                let color = if checked {
                    self.theme.success
                } else {
                    self.theme.warning
                };
                self.push_span(Span::styled(
                    marker.to_string(),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ));
            }
            _ => {}
        }
    }

    fn handle_start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Heading { level, .. } => {
                self.flush_line();
                if !self.lines.is_empty() && self.lines.last().is_some_and(|l| !l.spans.is_empty())
                {
                    self.lines.push(Line::default());
                }
                self.in_heading = true;
                self.heading_buf.clear();
                let (prefix, color) = match level {
                    HeadingLevel::H1 => ("# ", self.theme.heading_h1),
                    HeadingLevel::H2 => ("## ", self.theme.heading_h2),
                    _ => ("### ", self.theme.heading_h3),
                };
                let st = Style::default().fg(color).add_modifier(Modifier::BOLD);
                self.style_stack.push(st);
                self.current.push(Span::styled(prefix.to_string(), st));
            }
            Tag::Strong => {
                let base = self.current_style();
                self.style_stack.push(base.add_modifier(Modifier::BOLD));
            }
            Tag::Emphasis => {
                let base = self.current_style();
                self.style_stack.push(base.add_modifier(Modifier::ITALIC));
            }
            Tag::Strikethrough => {
                let base = self.current_style();
                self.style_stack
                    .push(base.add_modifier(Modifier::CROSSED_OUT));
            }
            Tag::Link { .. } => {
                let base = self.current_style();
                self.style_stack
                    .push(base.fg(self.theme.info).add_modifier(Modifier::UNDERLINED));
                self.in_link = true;
            }
            Tag::CodeBlock(kind) => {
                self.flush_line();
                self.in_code_block = true;
                self.code_buf.clear();
                self.code_lang = match kind {
                    CodeBlockKind::Fenced(lang) => {
                        let trimmed = lang.trim().to_string();
                        if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed)
                        }
                    }
                    CodeBlockKind::Indented => None,
                };
            }
            Tag::BlockQuote(_) => {
                self.flush_line();
                self.in_blockquote = true;
            }
            Tag::Item => {
                self.flush_line();
                self.pending_bullet = true;
            }
            Tag::Table(alignments) => {
                self.flush_line();
                self.table = Some(TableCollect {
                    alignments,
                    ..TableCollect::default()
                });
            }
            Tag::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    table.in_head = true;
                    table.current_row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    table.current_row.clear();
                }
            }
            Tag::TableCell => {
                let in_head = self.table.as_ref().is_some_and(|t| t.in_head);
                if let Some(table) = self.table.as_mut() {
                    table.in_cell = true;
                    table.current_cell.clear();
                }
                let base = self.cell_base_style(in_head);
                self.style_stack = vec![base];
            }
            _ => {}
        }
    }

    fn handle_end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Heading(_) => {
                self.in_heading = false;
                self.current_section = self.heading_buf.trim().to_ascii_lowercase();
                self.style_stack.pop();
                self.flush_line();
                self.lines.push(Line::default());
            }
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                self.style_stack.pop();
            }
            TagEnd::Link => {
                self.style_stack.pop();
                self.in_link = false;
            }
            TagEnd::Paragraph => {
                self.flush_line();
                self.lines.push(Line::default());
            }
            TagEnd::CodeBlock => {
                self.in_code_block = false;
                let code = std::mem::take(&mut self.code_buf);
                let lang = self.code_lang.take();
                self.render_code_block(&code, lang.as_deref());
                self.lines.push(Line::default());
            }
            TagEnd::BlockQuote(_) => {
                self.flush_line();
                self.in_blockquote = false;
            }
            TagEnd::Item => {
                self.pending_bullet = false;
                if self.current_section == "current state" {
                    let (styled, space_before, space_after) = self.restyle_current_state_item();
                    if !styled.spans.is_empty() {
                        if space_before && self.lines.last().is_some_and(|l| !l.spans.is_empty()) {
                            self.lines.push(Line::default());
                        }
                        self.lines.push(styled);
                        if space_after {
                            self.lines.push(Line::default());
                        }
                    }
                } else {
                    self.flush_line();
                    if matches!(
                        self.current_section.as_str(),
                        "handoffs" | "decisions" | "notices"
                    ) {
                        self.lines.push(Line::default());
                    }
                }
            }
            TagEnd::TableCell => {
                if let Some(table) = self.table.as_mut() {
                    table.in_cell = false;
                    let cell = std::mem::take(&mut table.current_cell);
                    table.current_row.push(cell);
                }
                self.style_stack = vec![self.base_style()];
            }
            TagEnd::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    table.header = std::mem::take(&mut table.current_row);
                    table.in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    let row = std::mem::take(&mut table.current_row);
                    table.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.render_table(table);
                    self.lines.push(Line::default());
                }
            }
            _ => {}
        }
    }

    fn handle_text(&mut self, txt: &str) {
        if self.in_code_block {
            self.code_buf.push_str(txt);
            return;
        }
        if self.table.as_ref().is_some_and(|t| t.in_cell) {
            let cleaned = txt.replace(['\n', '\r'], " ");
            self.push_cell_text(&cleaned, self.current_style());
            return;
        }
        self.push_bullet_if_pending();
        if self.in_blockquote && self.current.is_empty() {
            self.current.push(Span::styled(
                format!("{} ", self.sym.quote_bar),
                Style::default().fg(self.theme.warning),
            ));
        }
        if self.in_heading {
            self.heading_buf.push_str(txt);
        }
        let st = self.current_style();
        let display = if self.in_link && txt.starts_with("file://") {
            let stripped = txt.trim_start_matches("file://");
            stripped.rsplit('/').next().unwrap_or(stripped).to_string()
        } else {
            txt.to_string()
        };
        self.current.push(Span::styled(display, st));
    }

    /// Apply distinct semantic colors from `Theme` to `## Current state` key-value items
    /// (`State`, `Next`, `Stage`, `Mode`, `Goal`, `Planner`, `Executors`, etc.) while preserving
    /// any rich inline markdown styling (`**bold**`, `` `code` ``) inside the value.
    fn restyle_current_state_item(&mut self) -> (Line<'static>, bool, bool) {
        let raw_spans = std::mem::take(&mut self.current);
        if raw_spans.len() < 2 {
            return (Line::from(raw_spans), false, false);
        }
        // Span 0 is the bullet (`  • `), Span 1 starts with `Key: value`
        let first_text = raw_spans[1].content.as_ref();
        let Some((key, rest)) = first_text.split_once(':') else {
            return (Line::from(raw_spans), false, false);
        };
        let key_trim = key.trim();
        let val_head = rest.trim_start();
        let key_lower = key_trim.to_ascii_lowercase();
        let default_style = self.base_style();

        let (val_style, state_icon): (Style, Option<&'static str>) = match key_lower.as_str() {
            "state" => {
                let col = self.theme.state_color(val_head);
                (
                    Style::default().fg(col).add_modifier(Modifier::BOLD),
                    Some(self.sym.state_icon(val_head)),
                )
            }
            "next" => (
                Style::default()
                    .fg(self.theme.warning)
                    .add_modifier(Modifier::BOLD),
                None,
            ),
            "stage" => (
                Style::default()
                    .fg(self.theme.info)
                    .add_modifier(Modifier::BOLD),
                None,
            ),
            "mode" => (
                Style::default()
                    .fg(self.theme.badge_protected)
                    .add_modifier(Modifier::BOLD),
                None,
            ),
            "goal" => (
                Style::default()
                    .fg(self.theme.fg)
                    .add_modifier(Modifier::BOLD),
                None,
            ),
            "planner" | "executors" | "executor" | "reviewer" | "tracker" | "extra roles" => {
                let empty = val_head.is_empty() || val_head == "-" || val_head.starts_with('(');
                let col = if empty {
                    self.theme.muted
                } else {
                    self.theme.success
                };
                (Style::default().fg(col), None)
            }
            "workspace" | "records" | "plan" => (Style::default().fg(self.theme.muted), None),
            _ => (default_style, None),
        };

        let mut out = Vec::with_capacity(raw_spans.len() + 2);
        out.push(raw_spans[0].clone());
        out.push(Span::styled(
            format!("{key_trim}: "),
            Style::default().fg(self.theme.muted),
        ));
        if let Some(ic) = state_icon {
            out.push(Span::styled(format!("{ic} "), val_style));
        }
        if !val_head.is_empty() {
            out.push(Span::styled(val_head.to_string(), val_style));
        }
        for s in raw_spans.into_iter().skip(2) {
            if s.style == default_style {
                out.push(Span::styled(s.content.into_owned(), val_style));
            } else {
                out.push(s);
            }
        }
        let is_next = key_lower == "next";
        (Line::from(out), is_next, is_next)
    }

    fn handle_code(&mut self, code: &str) {
        if self.table.as_ref().is_some_and(|t| t.in_cell) {
            let base = self.current_style();
            let st = base.fg(self.theme.code_fg).bg(self.theme.code_bg);
            self.push_cell_text(code, st);
            return;
        }
        self.push_bullet_if_pending();
        self.current.push(Span::styled(
            format!("`{code}`"),
            Style::default()
                .fg(self.theme.code_fg)
                .bg(self.theme.code_bg),
        ));
    }

    fn current_style(&self) -> Style {
        self.style_stack
            .last()
            .copied()
            .unwrap_or_else(|| self.base_style())
    }

    fn push_span(&mut self, span: Span<'static>) {
        if self.table.as_ref().is_some_and(|t| t.in_cell) {
            if let Some(table) = self.table.as_mut() {
                table.current_cell.push(span);
            }
        } else {
            self.current.push(span);
        }
    }

    fn push_cell_text(&mut self, text: &str, style: Style) {
        if let Some(table) = self.table.as_mut()
            && table.in_cell
        {
            table
                .current_cell
                .push(Span::styled(text.to_string(), style));
        }
    }

    fn render_code_block(&mut self, code: &str, lang: Option<&str>) {
        let label = lang.map(str::trim).filter(|s| !s.is_empty());
        let header_label = label.unwrap_or("text");
        let header = format!(
            "{}{} {} {}{}",
            self.sym.h_rule, self.sym.h_rule, header_label, self.sym.h_rule, self.sym.h_rule
        );
        self.lines.push(Line::from(Span::styled(
            header,
            Style::default().fg(self.theme.muted),
        )));

        let content = code.strip_suffix('\n').unwrap_or(code);
        let mut rendered: Vec<Line<'static>> = Vec::new();
        if self.syntect_ready
            && let Some(lang) = label
        {
            let hint = format!("snippet.{lang}");
            rendered = highlight::highlight_lines_if_ready(&hint, content);
        }
        if rendered.is_empty() && !content.is_empty() {
            rendered = content.lines().map(|l| Line::raw(l.to_string())).collect();
        }

        let base_code = Style::default()
            .fg(self.theme.success)
            .bg(self.theme.code_bg);
        let prefix = Span::styled("  ", base_code.fg(self.theme.muted));
        for line in rendered {
            let mut spans = vec![prefix.clone()];
            if line.spans.is_empty() {
                spans.push(Span::styled(String::new(), base_code));
            } else {
                for span in line.spans {
                    let mut style = span.style.bg(self.theme.code_bg);
                    if style.fg.is_none() {
                        style = style.fg(self.theme.success);
                    }
                    spans.push(Span::styled(span.content.into_owned(), style));
                }
            }
            self.lines.push(Line::from(spans));
        }
    }

    fn render_table(&mut self, table: TableCollect) {
        let ncols = table
            .alignments
            .len()
            .max(table.header.len())
            .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
        if ncols == 0 {
            return;
        }
        let alignments: Vec<Alignment> = (0..ncols)
            .map(|i| table.alignments.get(i).copied().unwrap_or(Alignment::Left))
            .collect();

        let header_cells: Vec<Vec<Cluster>> = (0..ncols)
            .map(|c| tokenize_spans(table.header.get(c).map(Vec::as_slice).unwrap_or(&[])))
            .collect();
        let body_cells: Vec<Vec<Vec<Cluster>>> = table
            .rows
            .iter()
            .map(|row| {
                (0..ncols)
                    .map(|c| tokenize_spans(row.get(c).map(Vec::as_slice).unwrap_or(&[])))
                    .collect()
            })
            .collect();

        let mut natural = vec![1usize; ncols];
        let mut min_word = vec![1usize; ncols];
        let mut hard_floor = vec![1usize; ncols];
        let mut measure = |cells: &[Vec<Cluster>]| {
            for (col, clusters) in cells.iter().enumerate() {
                let total: usize = clusters.iter().map(|c| c.width).sum();
                natural[col] = natural[col].max(total.max(1));
                let word = longest_word_width(clusters);
                min_word[col] = min_word[col].max(word.max(1));
                let cluster = clusters.iter().map(|c| c.width).max().unwrap_or(1);
                hard_floor[col] = hard_floor[col].max(cluster.max(1));
            }
        };
        measure(&header_cells);
        for row in &body_cells {
            measure(row);
        }

        let widths = compute_table_widths(
            &natural,
            &min_word,
            &hard_floor,
            self.viewport_width,
            self.wrap_lines,
        );

        let border_style = Style::default().fg(self.theme.border);
        let top = border_line(
            self.sym.table.tl,
            self.sym.table.tm,
            self.sym.table.tr,
            &widths,
            &self.sym,
            border_style,
        );
        self.lines.push(top);

        let header_lines: Vec<Vec<Vec<Cluster>>> = header_cells
            .iter()
            .enumerate()
            .map(|(col, clusters)| wrap_clusters(clusters, widths[col]))
            .collect();
        self.push_table_row(&header_lines, &widths, &alignments, border_style, true);

        let sep = border_line(
            self.sym.table.ml,
            self.sym.table.mm,
            self.sym.table.mr,
            &widths,
            &self.sym,
            border_style,
        );
        self.lines.push(sep);

        for row in &body_cells {
            let wrapped: Vec<Vec<Vec<Cluster>>> = row
                .iter()
                .enumerate()
                .map(|(col, clusters)| wrap_clusters(clusters, widths[col]))
                .collect();
            self.push_table_row(&wrapped, &widths, &alignments, border_style, false);
        }

        let bottom = border_line(
            self.sym.table.bl,
            self.sym.table.bm,
            self.sym.table.br,
            &widths,
            &self.sym,
            border_style,
        );
        self.lines.push(bottom);
    }

    fn push_table_row(
        &mut self,
        cell_lines: &[Vec<Vec<Cluster>>],
        widths: &[usize],
        alignments: &[Alignment],
        border_style: Style,
        _header: bool,
    ) {
        let height = cell_lines
            .iter()
            .map(|lines| lines.len().max(1))
            .max()
            .unwrap_or(1);
        let empty: Vec<Cluster> = Vec::new();
        for row_idx in 0..height {
            let mut spans: Vec<Span<'static>> = Vec::new();
            spans.push(Span::styled(self.sym.table.v.to_string(), border_style));
            for col in 0..widths.len() {
                let line = cell_lines
                    .get(col)
                    .and_then(|lines| lines.get(row_idx))
                    .unwrap_or(&empty);
                let content_w: usize = line.iter().map(|c| c.width).sum();
                let pad = widths[col].saturating_sub(content_w);
                let (left_pad, right_pad) = match alignments[col] {
                    Alignment::Center => (pad / 2, pad - pad / 2),
                    Alignment::Right => (pad, 0),
                    _ => (0, pad),
                };
                spans.push(Span::raw(" ".to_string()));
                if left_pad > 0 {
                    spans.push(Span::raw(" ".repeat(left_pad)));
                }
                spans.extend(clusters_to_spans(line));
                if right_pad > 0 {
                    spans.push(Span::raw(" ".repeat(right_pad)));
                }
                spans.push(Span::raw(" ".to_string()));
                spans.push(Span::styled(self.sym.table.v.to_string(), border_style));
            }
            self.lines.push(Line::from(spans));
        }
    }
}

fn border_line(
    left: &'static str,
    mid: &'static str,
    right: &'static str,
    widths: &[usize],
    sym: &SymbolSet,
    style: Style,
) -> Line<'static> {
    let mut spans = vec![Span::styled(left.to_string(), style)];
    for (i, width) in widths.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(mid.to_string(), style));
        }
        spans.push(Span::styled(sym.table.h.repeat(width + 2), style));
    }
    spans.push(Span::styled(right.to_string(), style));
    Line::from(spans)
}

fn compute_table_widths(
    natural: &[usize],
    min_word: &[usize],
    hard_floor: &[usize],
    viewport_width: usize,
    wrap_lines: bool,
) -> Vec<usize> {
    let ncols = natural.len();
    let overhead = ncols.saturating_mul(3).saturating_add(1);
    let natural_total = natural.iter().sum::<usize>().saturating_add(overhead);
    if !wrap_lines || viewport_width == 0 || natural_total <= viewport_width {
        return natural.to_vec();
    }
    let budget = viewport_width.saturating_sub(overhead);
    let hard_total: usize = hard_floor.iter().sum();
    if budget <= hard_total {
        return hard_floor.to_vec();
    }
    let min_total: usize = min_word.iter().sum();
    let lower: Vec<usize> = if budget >= min_total {
        min_word.to_vec()
    } else {
        hard_floor.to_vec()
    };
    let lower_total: usize = lower.iter().sum();
    if budget <= lower_total {
        return lower;
    }

    let capacities: Vec<usize> = natural
        .iter()
        .zip(&lower)
        .map(|(n, l)| n.saturating_sub(*l))
        .collect();
    let capacity_total: usize = capacities.iter().sum();
    if capacity_total == 0 {
        return lower;
    }
    let remaining = budget - lower_total;
    let mut extra = vec![0usize; ncols];
    for i in 0..ncols {
        extra[i] = ((remaining as u64 * capacities[i] as u64) / capacity_total as u64) as usize;
        extra[i] = extra[i].min(capacities[i]);
    }
    let mut leftover = remaining.saturating_sub(extra.iter().sum::<usize>());
    while leftover > 0 {
        let mut best: Option<usize> = None;
        for i in 0..ncols {
            if extra[i] < capacities[i] {
                let unmet = capacities[i] - extra[i];
                if best.is_none_or(|b| unmet > capacities[b] - extra[b]) {
                    best = Some(i);
                }
            }
        }
        let Some(i) = best else { break };
        extra[i] += 1;
        leftover -= 1;
    }
    lower
        .iter()
        .zip(extra)
        .map(|(base, add)| base + add)
        .collect()
}

fn longest_word_width(clusters: &[Cluster]) -> usize {
    let mut best = 0usize;
    let mut current = 0usize;
    for cluster in clusters {
        if cluster.whitespace {
            best = best.max(current);
            current = 0;
        } else {
            current += cluster.width;
        }
    }
    best.max(current)
}

fn tokenize_spans(spans: &[Span<'static>]) -> Vec<Cluster> {
    let mut out = Vec::new();
    for span in spans {
        for text in grapheme_clusters(&span.content) {
            let width = UnicodeWidthStr::width(text);
            let whitespace = text.chars().all(char::is_whitespace);
            out.push(Cluster {
                text: text.to_string(),
                style: span.style,
                width,
                whitespace,
            });
        }
    }
    out
}

fn wrap_clusters(clusters: &[Cluster], width: usize) -> Vec<Vec<Cluster>> {
    let width = width.max(1);
    let mut lines: Vec<Vec<Cluster>> = Vec::new();
    let mut current: Vec<Cluster> = Vec::new();
    let mut current_w = 0usize;
    let mut i = 0usize;

    while i < clusters.len() {
        let cluster = &clusters[i];
        if cluster.whitespace {
            if current_w > 0 {
                if current_w + cluster.width <= width {
                    current.push(cluster.clone());
                    current_w += cluster.width;
                } else {
                    trim_trailing_spaces(&mut current);
                    lines.push(std::mem::take(&mut current));
                    current_w = 0;
                }
            }
            i += 1;
            continue;
        }
        let start = i;
        while i < clusters.len() && !clusters[i].whitespace {
            i += 1;
        }
        let word = &clusters[start..i];
        let word_w: usize = word.iter().map(|c| c.width).sum();
        if current_w > 0 && current_w + word_w > width {
            trim_trailing_spaces(&mut current);
            lines.push(std::mem::take(&mut current));
            current_w = 0;
        }
        if word_w <= width {
            if current_w + word_w <= width {
                current.extend(word.iter().cloned());
                current_w += word_w;
            } else {
                trim_trailing_spaces(&mut current);
                lines.push(std::mem::take(&mut current));
                current.extend(word.iter().cloned());
                current_w = word_w;
            }
        } else {
            for cluster in word {
                if current_w > 0 && current_w + cluster.width > width {
                    trim_trailing_spaces(&mut current);
                    lines.push(std::mem::take(&mut current));
                    current_w = 0;
                }
                current.push(cluster.clone());
                current_w += cluster.width;
            }
        }
    }
    trim_trailing_spaces(&mut current);
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

fn trim_trailing_spaces(line: &mut Vec<Cluster>) {
    while line.last().is_some_and(|c| c.whitespace) {
        line.pop();
    }
}

fn clusters_to_spans(clusters: &[Cluster]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for cluster in clusters {
        if let Some(last) = spans.last_mut()
            && last.style == cluster.style
        {
            last.content.to_mut().push_str(&cluster.text);
        } else {
            spans.push(Span::styled(cluster.text.clone(), cluster.style));
        }
    }
    spans
}

fn grapheme_clusters(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut prev_zwj = false;
    let mut regional_count = 0usize;
    for (idx, ch) in input.char_indices() {
        let regional = matches!(ch as u32, 0x1F1E6..=0x1F1FF);
        let zero_width = UnicodeWidthChar::width(ch) == Some(0)
            || matches!(ch, '\u{fe0e}' | '\u{fe0f}' | '\u{200d}')
            || is_combining_mark(ch);
        let extend = idx > start
            && (prev_zwj
                || zero_width
                || (regional && regional_count == 1 && matches!(ch as u32, 0x1F1E6..=0x1F1FF)));
        if idx > start && !extend {
            out.push(&input[start..idx]);
            start = idx;
            regional_count = 0;
        }
        if regional {
            regional_count += 1;
        } else if !zero_width {
            regional_count = 0;
        }
        prev_zwj = ch == '\u{200d}';
    }
    if start < input.len() {
        out.push(&input[start..]);
    }
    out
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_clusters_keep_cjk_emoji_and_combining_marks_together() {
        let clusters = grapheme_clusters("你好👩‍💻e\u{0301}");
        assert!(clusters.len() >= 3);
        assert_eq!(clusters[0], "你");
        assert_eq!(clusters[1], "好");
        assert_eq!(clusters[2], "👩‍💻");
        assert_eq!(clusters[3], "e\u{0301}");
        assert!(clusters.iter().any(|c| c.contains('👩')));
    }

    #[test]
    fn table_width_distribution_respects_min_words_and_hard_floor() {
        let natural = vec![20, 20];
        let min_word = vec![8, 8];
        let hard_floor = vec![2, 2];
        // viewport 31 => overhead 7, budget 24, lower 8+8=16, extras proportional.
        let widths = compute_table_widths(&natural, &min_word, &hard_floor, 31, true);
        assert_eq!(widths.iter().sum::<usize>(), 24);
        assert!(widths[0] >= 8 && widths[1] >= 8);
        assert!(widths.iter().all(|w| *w <= 20));

        // Extremely narrow viewport falls back to grapheme hard floors.
        let hard = compute_table_widths(&natural, &min_word, &hard_floor, 10, true);
        assert_eq!(hard, hard_floor);

        // Disabling wrap keeps natural widths.
        let natural_widths = compute_table_widths(&natural, &min_word, &hard_floor, 31, false);
        assert_eq!(natural_widths, natural);
    }

    #[test]
    fn cache_key_changes_invalidate_render() {
        clear_render_cache();
        let theme = Theme::dark();
        let md = "| A | B |\n|---|---|\n| long value here | other text |\n";
        let wide = render_markdown_cached(md, 120, true, &theme, false, false);
        let narrow = render_markdown_cached(md, 24, true, &theme, false, false);
        assert_ne!(format!("{wide:?}"), format!("{narrow:?}"));
        let ascii = render_markdown_cached(md, 120, true, &theme, true, false);
        assert_ne!(format!("{wide:?}"), format!("{ascii:?}"));
    }

    #[test]
    fn notices_section_inserts_blank_line_between_items() {
        let theme = Theme::dark();
        let md = "## Notices\n\n- 2027-01-02 10:00 planner -> reviewer — First notice\n- 2027-01-02 10:05 reviewer -> planner — Second notice\n";
        let rendered = render_markdown_cached(md, 100, true, &theme, false, false);
        let texts: Vec<String> = rendered
            .lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        let first_idx = texts
            .iter()
            .position(|t| t.contains("First notice"))
            .expect("first notice rendered");
        let second_idx = texts
            .iter()
            .position(|t| t.contains("Second notice"))
            .expect("second notice rendered");
        assert!(
            second_idx >= first_idx + 2,
            "expected blank spacer line between Notices items, got lines={texts:?}"
        );
        assert!(
            texts[first_idx + 1].trim().is_empty(),
            "line immediately after first notice must be blank spacer, got {:?}",
            texts[first_idx + 1]
        );
    }
}
