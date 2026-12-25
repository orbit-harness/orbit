use orbit_core::v4::{is_protected_path, resolve_workspace};
use orbit_core::v5::dag::unresolved_blockers_for_slice;
use orbit_core::v5::schema::{ExecutionMode, LivenessState, TaskStateV5};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, FocusPane, ViewMode};
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::views::{hairline_rule_line, themed_pane_block};

pub fn render(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    match state.active_mode {
        ViewMode::Board => {
            render_board_view(state, frame, ui);
        }
        ViewMode::Files => {
            crate::views::files::render(state, frame, ui.main_area);
        }
        ViewMode::Diff => {
            crate::views::diff::render(state, frame, ui.main_area);
        }
    }
}

fn render_board_view(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let focused = state.focus == FocusPane::Main;
    let header_title = build_context_title(state);
    let outer = themed_pane_block(state, header_title, focused);
    frame.render_widget(outer, ui.main_area);

    if let Some(tab_area) = ui.doc_tab_bar {
        render_doc_tab_bar(state, frame, tab_area);
    }

    if let Some(seats_area) = ui.seats_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_role_roster_strip(state, v5, frame, seats_area);
    }

    if let Some(cards_area) = ui.cards_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_pending_cards_strip(state, v5, frame, cards_area);
    }

    if let Some(slices_area) = ui.slices_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_slices_strip(state, v5, frame, slices_area);
    }

    render_document_body(state, frame, ui.board_body);
}

fn build_context_title(state: &AppState) -> String {
    let Some(t) = state.selected_task_summary() else {
        return " Board (no task selected) ".to_string();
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
    let storage_badge = if state.selected_v5_task.is_some() || state.v5_active {
        "[v5]"
    } else {
        "[v4]"
    };
    let sym = SymbolSet::for_ascii(state.ascii);
    let sep = sym.separator;

    let mut seat_summary = String::new();
    if let Some(v5) = state.selected_v5_task.as_ref()
        && !v5.seats.is_empty()
    {
        seat_summary.push_str(&format!(" {sep} "));
        for (role, seat) in &v5.seats {
            let badge = match seat.liveness {
                LivenessState::Live => "[live]",
                LivenessState::Unverifiable => "[unverif]",
                LivenessState::Exited => "[exited]",
            };
            seat_summary.push_str(&format!("{role}:{badge} "));
        }
    }

    format!(
        " {} [{}] {storage_badge} stage={} {sep} {rev_str} {mode_badge}{seat_summary}{sep} ws={} ",
        t.task,
        t.state.to_uppercase(),
        t.stage,
        short_path(&ws.path)
    )
}

fn render_doc_tab_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let docs = state.selected_task_docs();
    let mut spans: Vec<Span> = vec![Span::styled(" ", theme.surface_style())];

    if docs.is_empty() {
        let doc_title = state
            .doc_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Board".to_string());
        spans.push(Span::styled(
            format!(" {doc_title} "),
            theme.accent_pill_style(),
        ));
    } else {
        for (label, doc_kind) in &docs {
            let active = &state.active_doc == doc_kind;
            let st = if active {
                theme.accent_pill_style()
            } else {
                Style::default().fg(theme.muted).bg(theme.surface_bg)
            };
            spans.push(Span::styled(format!(" {label} "), st));
            spans.push(Span::styled(" ", theme.surface_style()));
        }
    }

    let wrap_lbl = if state.wrap_lines {
        "wrap:on"
    } else {
        "wrap:off"
    };
    let right_hint = format!("s: docs · w: {wrap_lbl} ");
    let left_w: usize = spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let right_w = UnicodeWidthStr::width(right_hint.as_str());
    let pad = (area.width as usize).saturating_sub(left_w + right_w);
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), theme.surface_style()));
    }
    if left_w + right_w <= area.width as usize {
        spans.push(Span::styled(
            right_hint,
            Style::default().fg(theme.muted).bg(theme.surface_bg),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(theme.surface_style()),
        area,
    );
}

fn render_role_roster_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);

    let header = hairline_rule_line(
        state,
        "Role Seat Roster",
        "[M] mode · [W] wake · [U] unbind",
        area.width as usize,
        false,
    );

    let mut spans: Vec<Span> = Vec::new();
    let (mode_txt, mode_color) = match v5.execution_mode {
        ExecutionMode::Manual => ("[manual]".to_string(), theme.muted),
        ExecutionMode::AlwaysOn => (
            format!("[always-on hops={}/{}]", v5.hop_count, v5.max_hops),
            theme.success,
        ),
    };
    spans.push(Span::styled(
        format!(" {mode_txt} "),
        Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
    ));
    let (trust_txt, trust_color) = if state.repo_trusted {
        ("[TRUSTED] ", theme.success)
    } else {
        ("[UNTRUSTED] ", theme.warning)
    };
    spans.push(Span::styled(trust_txt, Style::default().fg(trust_color)));
    spans.push(Span::styled(
        format!("{} ", sym.separator),
        Style::default().fg(theme.border),
    ));

    for role in ["planner", "executor", "reviewer", "solo"] {
        let live_rec = state.selected_task_sessions.iter().find(|s| s.role == role);
        let seat_fallback = v5.seats.get(role);
        if let Some(rec) = live_rec {
            let (badge, color) = match rec.liveness {
                LivenessState::Live => ("[live]", theme.success),
                LivenessState::Unverifiable => ("[unverif]", theme.warning),
                LivenessState::Exited => ("[exited]", theme.error),
            };
            let transport = rec.transport.as_str();
            spans.push(Span::styled(
                format!("{role}:{badge}({transport}) "),
                Style::default().fg(color),
            ));
        } else if let Some(seat) = seat_fallback {
            let (badge, color) = match seat.liveness {
                LivenessState::Live => ("[live]", theme.success),
                LivenessState::Unverifiable => ("[unverif]", theme.warning),
                LivenessState::Exited => ("[exited]", theme.error),
            };
            spans.push(Span::styled(
                format!("{role}:{badge} "),
                Style::default().fg(color),
            ));
        } else {
            spans.push(Span::styled(
                format!("{role}:[unbound] "),
                Style::default().fg(theme.muted),
            ));
        }
    }

    frame.render_widget(
        Paragraph::new(vec![header, Line::from(spans)]).style(theme.base_style()),
        area,
    );
}

fn render_pending_cards_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let pending_cards = v5.pending_cards();
    let header = hairline_rule_line(
        state,
        &format!("[!] Pending Decision Cards ({})", pending_cards.len()),
        "press a to answer",
        area.width as usize,
        true,
    );

    let mut lines = Vec::with_capacity(1 + pending_cards.len().min(3));
    lines.push(header);
    for c in pending_cards.iter().take(3) {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" [!] ({}) ", c.kind.kind_name()),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}: ", c.title),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(c.prompt.as_str(), Style::default().fg(theme.fg)),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).style(theme.base_style()), area);
}

fn render_slices_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let header = hairline_rule_line(
        state,
        &format!("Active Slices ({})", v5.slices.len()),
        "",
        area.width as usize,
        false,
    );

    let mut lines = Vec::with_capacity(1 + v5.slices.len().min(4));
    lines.push(header);
    for s in v5.slices.iter().take(4) {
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
        let st_color = theme.state_color(s.state.as_str());
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", s.slice_id),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("att#{} ", s.attempt_id),
                Style::default().fg(theme.muted),
            ),
            Span::styled(
                format!("[{}] ", s.state.as_str().to_uppercase()),
                Style::default().fg(st_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("owner={owner}"), Style::default().fg(theme.muted)),
            Span::styled(outcome_txt, Style::default().fg(theme.success)),
            Span::styled(blocker_txt, Style::default().fg(theme.error)),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).style(theme.base_style()), area);
}

fn render_document_body(state: &AppState, frame: &mut Frame, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = &state.theme;
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(area);

    let doc_title = state
        .doc_path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Board".to_string());
    let rule = hairline_rule_line(
        state,
        &doc_title,
        "s: cycle docs · w: wrap",
        split[0].width as usize,
        false,
    );
    frame.render_widget(Paragraph::new(rule).style(theme.base_style()), split[0]);

    let rendered = render_markdown_themed(&state.doc_content, theme, state.ascii);
    let mut para = Paragraph::new(rendered)
        .style(theme.base_style())
        .scroll((state.main_scroll, state.main_h_scroll));
    if state.wrap_lines {
        para = para.wrap(Wrap { trim: false });
    }
    frame.render_widget(para, split[1]);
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

/// Convert GFM Markdown (`state.md`, `stages/*.md`, `README.md`) into styled Ratatui lines
/// using the default dark theme (backward-compatible entrypoint).
pub fn render_markdown(md: &str) -> Text<'static> {
    let theme = Theme::dark();
    render_markdown_themed(md, &theme, false)
}

/// Convert GFM Markdown into styled Ratatui lines sourced strictly from [`Theme`] and [`SymbolSet`].
pub fn render_markdown_themed(md: &str, theme: &Theme, ascii: bool) -> Text<'static> {
    let sym = SymbolSet::for_ascii(ascii);
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_STRIKETHROUGH);

    let parser = Parser::new_ext(md, opts);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut style_stack: Vec<Style> = vec![Style::default().fg(theme.fg)];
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
                        HeadingLevel::H1 => ("# ", theme.heading_h1),
                        HeadingLevel::H2 => ("## ", theme.heading_h2),
                        _ => ("### ", theme.heading_h3),
                    };
                    let st = Style::default().fg(color).add_modifier(Modifier::BOLD);
                    style_stack.push(st);
                    current.push(Span::styled(prefix.to_string(), st));
                }
                Tag::Strong => {
                    let st = style_stack
                        .last()
                        .copied()
                        .unwrap_or_else(|| Style::default().fg(theme.fg))
                        .add_modifier(Modifier::BOLD);
                    style_stack.push(st);
                }
                Tag::Emphasis => {
                    let st = style_stack
                        .last()
                        .copied()
                        .unwrap_or_else(|| Style::default().fg(theme.fg))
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
                            .fg(theme.accent)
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
                        Style::default().fg(theme.border),
                    )));
                    in_table_head = false;
                    table_cells.clear();
                }
                TagEnd::TableRow => {
                    in_table_row = false;
                    let row_str = format!("| {} |", table_cells.join(" | "));
                    let st = if in_table_head {
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.fg)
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
                let color = if checked {
                    theme.success
                } else {
                    theme.warning
                };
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
                            Style::default().fg(theme.success).bg(theme.code_bg),
                        )));
                    }
                } else {
                    if pending_bullet {
                        pending_bullet = false;
                        current.push(Span::styled(
                            format!("  {} ", sym.bullet),
                            Style::default().fg(theme.accent),
                        ));
                    }
                    if in_blockquote && current.is_empty() {
                        current.push(Span::styled(
                            format!("{} ", sym.quote_bar),
                            Style::default().fg(theme.warning),
                        ));
                    }
                    let st = style_stack
                        .last()
                        .copied()
                        .unwrap_or_else(|| Style::default().fg(theme.fg));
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
                            format!("  {} ", sym.bullet),
                            Style::default().fg(theme.accent),
                        ));
                    }
                    current.push(Span::styled(
                        format!("`{code}`"),
                        Style::default().fg(theme.code_fg).bg(theme.code_bg),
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
                    sym.h_rule.repeat(40),
                    Style::default().fg(theme.border),
                )));
            }
            _ => {}
        }
    }
    flush_line(&mut lines, &mut current);
    Text::from(lines)
}
