use orbit_core::v4::{is_protected_path, resolve_workspace};
use orbit_core::v5::dag::unresolved_blockers_for_slice;
use orbit_core::v5::schema::{LivenessState, TaskStateV5};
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
            render_board_body(state, frame, split[1], border_style);
        }
        ViewMode::Files => {
            crate::views::files::render(state, frame, split[1]);
        }
        ViewMode::Diff => {
            crate::views::diff::render(state, frame, split[1]);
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

    let storage_badge = if state.selected_v5_task.is_some() || state.v5_active {
        "[v5] "
    } else {
        "[v4] "
    };

    let mut spans = vec![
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
        Span::styled(storage_badge, Style::default().fg(Color::Cyan)),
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
    ];

    if let Some(v5) = state.selected_v5_task.as_ref()
        && !v5.seats.is_empty()
    {
        spans.push(Span::styled(" | ", Style::default().fg(Color::DarkGray)));
        for (role, seat) in &v5.seats {
            let (badge, color) = match seat.liveness {
                LivenessState::Live => ("[live]", Color::Green),
                LivenessState::Unverifiable => ("[unverif]", Color::Yellow),
                LivenessState::Exited => ("[exited]", Color::Red),
            };
            spans.push(Span::styled(
                format!("{role}:{badge} "),
                Style::default().fg(color),
            ));
        }
    }

    let line = Line::from(spans);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_role_roster_strip(
    state: &AppState,
    v5: &orbit_core::v5::schema::TaskStateV5,
    frame: &mut Frame,
    area: Rect,
) {
    let mut spans: Vec<Span> = Vec::new();
    let (mode_txt, mode_color) = match v5.execution_mode {
        orbit_core::v5::schema::ExecutionMode::Manual => ("[manual]".to_string(), Color::Gray),
        orbit_core::v5::schema::ExecutionMode::AlwaysOn => (
            format!("[always-on hops={}/{}]", v5.hop_count, v5.max_hops),
            Color::Green,
        ),
    };
    spans.push(Span::styled(
        format!(" {mode_txt} "),
        Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
    ));
    let (trust_txt, trust_color) = if state.repo_trusted {
        ("[TRUSTED] ", Color::Green)
    } else {
        ("[UNTRUSTED] ", Color::Yellow)
    };
    spans.push(Span::styled(trust_txt, Style::default().fg(trust_color)));
    spans.push(Span::styled("| ", Style::default().fg(Color::DarkGray)));

    for role in ["planner", "executor", "reviewer", "solo"] {
        let live_rec = state.selected_task_sessions.iter().find(|s| s.role == role);
        let seat_fallback = v5.seats.get(role);
        if let Some(rec) = live_rec {
            let (badge, color) = match rec.liveness {
                LivenessState::Live => ("[live]", Color::Green),
                LivenessState::Unverifiable => ("[unverif]", Color::Yellow),
                LivenessState::Exited => ("[exited]", Color::Red),
            };
            let transport = rec.transport.as_str();
            spans.push(Span::styled(
                format!("{role}:{badge}({transport}) "),
                Style::default().fg(color),
            ));
        } else if let Some(seat) = seat_fallback {
            let (badge, color) = match seat.liveness {
                LivenessState::Live => ("[live]", Color::Green),
                LivenessState::Unverifiable => ("[unverif]", Color::Yellow),
                LivenessState::Exited => ("[exited]", Color::Red),
            };
            spans.push(Span::styled(
                format!("{role}:{badge} "),
                Style::default().fg(color),
            ));
        } else {
            spans.push(Span::styled(
                format!("{role}:[unbound] "),
                Style::default().fg(Color::DarkGray),
            ));
        }
    }

    let box_widget = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .title(" Role Seat Roster — [M] mode · [W] wake · [U] unbind ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan)),
    );
    frame.render_widget(box_widget, area);
}

fn render_board_body(state: &AppState, frame: &mut Frame, area: Rect, border_style: Style) {
    let pending_cards = state
        .selected_v5_task
        .as_ref()
        .map(|v5| v5.pending_cards())
        .unwrap_or_default();
    let has_slices = state
        .selected_v5_task
        .as_ref()
        .is_some_and(|v5| !v5.slices.is_empty());
    let has_roster = state.selected_v5_task.as_ref().is_some_and(|v5| {
        !v5.seats.is_empty()
            || !state.selected_task_sessions.is_empty()
            || v5.execution_mode == orbit_core::v5::schema::ExecutionMode::AlwaysOn
    });

    let mut constraints = Vec::new();
    if has_roster {
        constraints.push(Constraint::Length(3));
    }
    if !pending_cards.is_empty() {
        let card_h = (pending_cards.len().min(3) as u16) + 2;
        constraints.push(Constraint::Length(card_h));
    }
    if has_slices {
        let slice_count = state
            .selected_v5_task
            .as_ref()
            .map(|v5| v5.slices.len())
            .unwrap_or(0);
        let slice_h = (slice_count.min(4) as u16) + 2;
        constraints.push(Constraint::Length(slice_h));
    }
    constraints.push(Constraint::Min(3));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let mut idx = 0usize;
    if has_roster && let Some(v5) = state.selected_v5_task.as_ref() {
        render_role_roster_strip(state, v5, frame, chunks[idx]);
        idx += 1;
    }
    if !pending_cards.is_empty() {
        let lines: Vec<Line> = pending_cards
            .iter()
            .take(3)
            .map(|c| {
                Line::from(vec![
                    Span::styled(
                        format!(" [!] ({}) ", c.kind.kind_name()),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{}: ", c.title),
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(c.prompt.as_str()),
                ])
            })
            .collect();
        let card_box = Paragraph::new(lines).block(
            Block::default()
                .title(format!(
                    " [!] Pending Decision Cards ({}) — press a to answer ",
                    pending_cards.len()
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow)),
        );
        frame.render_widget(card_box, chunks[idx]);
        idx += 1;
    }

    if has_slices && let Some(v5) = state.selected_v5_task.as_ref() {
        render_slices_strip(v5, frame, chunks[idx]);
        idx += 1;
    }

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
    frame.render_widget(para, chunks[idx]);
}

fn render_slices_strip(v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let lines: Vec<Line> = v5
        .slices
        .iter()
        .take(4)
        .map(|s| {
            let blockers = unresolved_blockers_for_slice(v5, s);
            let blocker_txt = if blockers.is_empty() {
                String::new()
            } else {
                format!(" blocked_by:[{}]", blockers.join(","))
            };
            let outcome_txt = s
                .outcome
                .map(|o| format!(" outcome:{}", o.as_str()))
                .unwrap_or_default();
            let owner = s.owner.as_deref().unwrap_or("-");
            let st_color = match s.state.as_str() {
                "done" => Color::Green,
                "blocked" => Color::Red,
                "review" => Color::Yellow,
                "running" => Color::Cyan,
                _ => Color::White,
            };
            Line::from(vec![
                Span::styled(
                    format!(" {} ", s.slice_id),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("att#{} ", s.attempt_id),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("[{}] ", s.state.as_str().to_uppercase()),
                    Style::default().fg(st_color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("owner={owner}"), Style::default().fg(Color::Gray)),
                Span::styled(outcome_txt, Style::default().fg(Color::Green)),
                Span::styled(blocker_txt, Style::default().fg(Color::Red)),
            ])
        })
        .collect();
    let box_w = Paragraph::new(lines).block(
        Block::default()
            .title(format!(" Active Slices ({}) ", v5.slices.len()))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan)),
    );
    frame.render_widget(box_w, area);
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
