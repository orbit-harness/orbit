use orbit_core::v4::{is_protected_path, resolve_workspace};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use crate::app::{AppState, FocusPane, ViewMode};

pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(area);

    render_context_strip(state, frame, split[0]);

    let border_style = if state.focus == FocusPane::Main {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    match state.active_mode {
        ViewMode::Board => {
            let doc_title = state
                .doc_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Board".to_string());
            let block = Block::default()
                .title(format!(" {doc_title} (s: cycle docs · w: wrap) "))
                .borders(Borders::ALL)
                .border_style(border_style);
            let rendered = render_markdown(&state.doc_content);
            let mut para = Paragraph::new(rendered)
                .block(block)
                .scroll((state.main_scroll, 0));
            if state.wrap_lines {
                para = para.wrap(Wrap { trim: false });
            }
            frame.render_widget(para, split[1]);
        }
        ViewMode::Files => {
            let block = Block::default()
                .title(" Files & Code (Slice 1C) ")
                .borders(Borders::ALL)
                .border_style(border_style);
            let para = Paragraph::new(
                "View 2 (Worktree-aware File Tree, fuzzy open `f`, lazy syntect viewer, grep `F`)\n\
                 lands in Slice 1C. Press `1` to return to Board.",
            )
            .style(Style::default().fg(Color::DarkGray))
            .block(block);
            frame.render_widget(para, split[1]);
        }
        ViewMode::Diff => {
            let block = Block::default()
                .title(" Git Diff (Slice 1C) ")
                .borders(Borders::ALL)
                .border_style(border_style);
            let para = Paragraph::new(
                "View 3 (Side-by-side / unified `git diff`, word-diff highlights, hunk nav `]c`/`[c`,\n\
                 and `V`+`h` Quote-to-Handoff) lands in Slice 1C. Press `1` to return to Board.",
            )
            .style(Style::default().fg(Color::DarkGray))
            .block(block);
            frame.render_widget(para, split[1]);
        }
    }
}

fn render_context_strip(state: &AppState, frame: &mut Frame, area: Rect) {
    let Some(t) = state.selected_task_summary() else {
        frame.render_widget(
            Paragraph::new(" No task selected ").style(Style::default().fg(Color::DarkGray)),
            area,
        );
        return;
    };
    let ws = resolve_workspace(&state.root, &t.workspace);
    let rev: String = t.board_revision.chars().take(8).collect();
    let rev_str = if rev.is_empty() {
        "archived".to_string()
    } else {
        format!("rev:{rev}")
    };
    let protected = state
        .doc_path
        .as_ref()
        .is_some_and(|p| is_protected_path(&state.root, p));
    let mode_badge = if state.readonly {
        "[READONLY]"
    } else if protected {
        "[PROTECTED]"
    } else {
        "[EDIT: e]"
    };

    let state_color = match t.state.trim().to_ascii_lowercase().as_str() {
        "blocked" => Color::Red,
        "review" => Color::Yellow,
        "running" => Color::Green,
        "ready" => Color::Cyan,
        _ => Color::DarkGray,
    };

    let line = Line::from(vec![
        Span::styled(
            format!(" {} ", t.task),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("[{}] ", t.state.to_uppercase()),
            Style::default()
                .fg(state_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("stage={} ", t.stage),
            Style::default().fg(Color::Gray),
        ),
        Span::styled(
            format!("| {rev_str} "),
            Style::default().fg(Color::DarkGray),
        ),
        Span::styled(
            format!("| ws={} ", short_path(&ws.path)),
            Style::default().fg(Color::DarkGray),
        ),
        Span::styled(mode_badge, Style::default().fg(Color::Magenta)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn short_path(p: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
        && let Some(rest) = p.strip_prefix(&home)
    {
        return format!("~{rest}");
    }
    p.to_string()
}

/// Convert GFM Markdown (`state.md`, `stages/*.md`, `README.md`) into styled Ratatui lines.
pub fn render_markdown(md: &str) -> Text<'static> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_STRIKETHROUGH);

    let parser = Parser::new_ext(md, opts);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut style_stack: Vec<Style> = vec![Style::default()];
    let mut in_code_block = false;
    let mut in_blockquote = false;
    let mut in_table_row = false;
    let mut table_cells: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut in_table_head = false;
    let mut pending_bullet = false;

    let flush_line = |lines: &mut Vec<Line<'static>>, current: &mut Vec<Span<'static>>| {
        if !current.is_empty() {
            lines.push(Line::from(std::mem::take(current)));
        }
    };

    for ev in parser {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_line(&mut lines, &mut current);
                    if !lines.is_empty() {
                        lines.push(Line::default());
                    }
                    let (prefix, color) = match level {
                        HeadingLevel::H1 => ("# ", Color::Cyan),
                        HeadingLevel::H2 => ("## ", Color::Yellow),
                        _ => ("### ", Color::Green),
                    };
                    let st = Style::default().fg(color).add_modifier(Modifier::BOLD);
                    style_stack.push(st);
                    current.push(Span::styled(prefix.to_string(), st));
                }
                Tag::Strong => {
                    let st = style_stack
                        .last()
                        .copied()
                        .unwrap_or_default()
                        .add_modifier(Modifier::BOLD);
                    style_stack.push(st);
                }
                Tag::Emphasis => {
                    let st = style_stack
                        .last()
                        .copied()
                        .unwrap_or_default()
                        .add_modifier(Modifier::ITALIC);
                    style_stack.push(st);
                }
                Tag::CodeBlock(_) => {
                    flush_line(&mut lines, &mut current);
                    in_code_block = true;
                }
                Tag::BlockQuote(_) => {
                    flush_line(&mut lines, &mut current);
                    in_blockquote = true;
                }
                Tag::Item => {
                    flush_line(&mut lines, &mut current);
                    pending_bullet = true;
                }
                Tag::TableHead => {
                    in_table_head = true;
                    in_table_row = true;
                    table_cells.clear();
                }
                Tag::TableRow => {
                    in_table_row = true;
                    table_cells.clear();
                }
                Tag::TableCell => {
                    cur_cell.clear();
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Heading(_) => {
                    style_stack.pop();
                    flush_line(&mut lines, &mut current);
                }
                TagEnd::Strong | TagEnd::Emphasis => {
                    style_stack.pop();
                }
                TagEnd::Paragraph => {
                    flush_line(&mut lines, &mut current);
                    lines.push(Line::default());
                }
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    lines.push(Line::default());
                }
                TagEnd::BlockQuote(_) => {
                    flush_line(&mut lines, &mut current);
                    in_blockquote = false;
                }
                TagEnd::Item => {
                    pending_bullet = false;
                    flush_line(&mut lines, &mut current);
                }
                TagEnd::TableCell => {
                    table_cells.push(std::mem::take(&mut cur_cell));
                }
                TagEnd::TableHead => {
                    in_table_row = false;
                    let row_str = format!("| {} |", table_cells.join(" | "));
                    lines.push(Line::from(Span::styled(
                        row_str,
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )));
                    let sep = format!(
                        "|{}|",
                        table_cells
                            .iter()
                            .map(|_| "---")
                            .collect::<Vec<_>>()
                            .join("|")
                    );
                    lines.push(Line::from(Span::styled(
                        sep,
                        Style::default().fg(Color::DarkGray),
                    )));
                    in_table_head = false;
                    table_cells.clear();
                }
                TagEnd::TableRow => {
                    in_table_row = false;
                    let row_str = format!("| {} |", table_cells.join(" | "));
                    let st = if in_table_head {
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    lines.push(Line::from(Span::styled(row_str, st)));
                    table_cells.clear();
                }
                TagEnd::Table => {
                    lines.push(Line::default());
                }
                _ => {}
            },
            Event::TaskListMarker(checked) => {
                pending_bullet = false;
                let marker = if checked { "  [x] " } else { "  [ ] " };
                let color = if checked { Color::Green } else { Color::Yellow };
                current.push(Span::styled(
                    marker.to_string(),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ));
            }
            Event::Text(txt) => {
                if in_table_row {
                    cur_cell.push_str(&txt);
                } else if in_code_block {
                    for code_line in txt.lines() {
                        lines.push(Line::from(Span::styled(
                            format!("    {code_line}"),
                            Style::default().fg(Color::LightGreen),
                        )));
                    }
                } else {
                    if pending_bullet {
                        pending_bullet = false;
                        current.push(Span::styled(
                            "  • ".to_string(),
                            Style::default().fg(Color::Cyan),
                        ));
                    }
                    if in_blockquote && current.is_empty() {
                        current.push(Span::styled(
                            "▎ ".to_string(),
                            Style::default().fg(Color::Yellow),
                        ));
                    }
                    let st = style_stack.last().copied().unwrap_or_default();
                    current.push(Span::styled(txt.into_string(), st));
                }
            }
            Event::Code(code) => {
                if in_table_row {
                    cur_cell.push('`');
                    cur_cell.push_str(&code);
                    cur_cell.push('`');
                } else {
                    if pending_bullet {
                        pending_bullet = false;
                        current.push(Span::styled(
                            "  • ".to_string(),
                            Style::default().fg(Color::Cyan),
                        ));
                    }
                    current.push(Span::styled(
                        format!("`{code}`"),
                        Style::default().fg(Color::LightMagenta),
                    ));
                }
            }
            Event::SoftBreak => {
                if in_table_row {
                    cur_cell.push(' ');
                } else {
                    current.push(Span::raw(" "));
                }
            }
            Event::HardBreak => {
                if in_table_row {
                    cur_cell.push(' ');
                } else {
                    flush_line(&mut lines, &mut current);
                }
            }
            Event::Rule => {
                flush_line(&mut lines, &mut current);
                lines.push(Line::from(Span::styled(
                    "────────────────────────────────────────".to_string(),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            _ => {}
        }
    }
    flush_line(&mut lines, &mut current);
    Text::from(lines)
}
