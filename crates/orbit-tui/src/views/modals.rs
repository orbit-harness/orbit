use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{
    AppState, ComposerField, DECIDE_KINDS, HANDOFF_STATES, MAX_MSG_CHARS, ModalState, SET_STATES,
    TextComposer,
};
use crate::views::files::fuzzy_filter_files;

pub fn render(state: &AppState, modal: &ModalState, frame: &mut Frame, area: Rect) {
    match modal {
        ModalState::Handoff {
            task,
            state_idx,
            next_input,
            msg,
            active_field,
            error,
            ..
        } => render_handoff_modal(
            frame,
            area,
            &format!(" Handoff: {task} "),
            HANDOFF_STATES[*state_idx],
            next_input,
            msg,
            *active_field,
            error.as_deref(),
        ),
        ModalState::SetState {
            task,
            state_idx,
            next_input,
            msg,
            active_field,
            error,
            ..
        } => render_handoff_modal(
            frame,
            area,
            &format!(" Set State: {task} "),
            SET_STATES[*state_idx],
            next_input,
            msg,
            *active_field,
            error.as_deref(),
        ),
        ModalState::Decide {
            task,
            kind_idx,
            msg,
            active_field,
            error,
            ..
        } => render_decide_modal(
            frame,
            area,
            task,
            DECIDE_KINDS[*kind_idx],
            msg,
            *active_field,
            error.as_deref(),
        ),
        ModalState::ConfirmRelease { claim } => {
            let popup = centered_rect(64, 11, area);
            frame.render_widget(Clear, popup);
            let lines = vec![
                Line::styled(
                    "Release this active resource claim?",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
                Line::raw(format!("  Task:      {}", claim.task)),
                Line::raw(format!("  Session:   {}", claim.session)),
                Line::raw(format!("  Resources: {}", claim.resources.join(", "))),
                Line::raw(format!("  Job:       {}", claim.job)),
                Line::default(),
                Line::styled(
                    "  [y / Enter] Confirm release   [n / Esc] Cancel",
                    Style::default().fg(Color::Cyan),
                ),
            ];
            let p = Paragraph::new(lines).block(
                Block::default()
                    .title(" Confirm Claim Release ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Red)),
            );
            frame.render_widget(p, popup);
        }
        ModalState::CommandPalette { query, selected } => {
            let popup = centered_rect(64, 16, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .title(" Command Palette (Enter: run · Esc: close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)])
                .split(inner);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("> ", Style::default().fg(Color::Cyan)),
                    Span::raw(query.as_str()),
                ])),
                chunks[0],
            );

            let items = state.palette_items(query);
            let list_items: Vec<ListItem> = items
                .iter()
                .map(|it| {
                    ListItem::new(Line::from(vec![
                        Span::raw(format!(" {} ", it.label)),
                        Span::styled(
                            format!("[{}]", it.hint),
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]))
                })
                .collect();
            let mut ls = ListState::default();
            if !items.is_empty() {
                ls.select(Some((*selected).min(items.len() - 1)));
            }
            let list = List::new(list_items).highlight_style(
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            );
            frame.render_stateful_widget(list, chunks[1], &mut ls);
        }
        ModalState::FuzzyFiles { query, selected } => {
            let popup = centered_rect(72, 18, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .title(" Fuzzy Find Files (Enter: open · Esc: close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)])
                .split(inner);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("f> ", Style::default().fg(Color::Cyan)),
                    Span::raw(query.as_str()),
                ])),
                chunks[0],
            );

            let matches = fuzzy_filter_files(&state.files.entries, query);
            let list_items: Vec<ListItem> = if matches.is_empty() {
                vec![ListItem::new(Line::styled(
                    " (no matching files)",
                    Style::default().fg(Color::DarkGray),
                ))]
            } else {
                matches
                    .iter()
                    .map(|p| ListItem::new(Line::raw(format!(" {p}"))))
                    .collect()
            };
            let mut ls = ListState::default();
            if !matches.is_empty() {
                ls.select(Some((*selected).min(matches.len() - 1)));
            }
            let list = List::new(list_items).highlight_style(
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            );
            frame.render_stateful_widget(list, chunks[1], &mut ls);
        }
        ModalState::LiveGrep {
            query,
            hits,
            selected,
            executed,
        } => {
            let popup = centered_rect(80, 20, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .title(" Live Grep (Enter: search / open hit · Esc: close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)])
                .split(inner);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("grep> ", Style::default().fg(Color::Yellow)),
                    Span::raw(query.as_str()),
                ])),
                chunks[0],
            );

            let list_items: Vec<ListItem> = if !*executed {
                vec![ListItem::new(Line::styled(
                    " Type pattern and press Enter to search workspace",
                    Style::default().fg(Color::DarkGray),
                ))]
            } else if hits.is_empty() {
                vec![ListItem::new(Line::styled(
                    " (no matches)",
                    Style::default().fg(Color::DarkGray),
                ))]
            } else {
                hits.iter()
                    .map(|h| {
                        ListItem::new(Line::from(vec![
                            Span::styled(
                                format!(" {}:{}: ", h.rel_path, h.line_num),
                                Style::default().fg(Color::Cyan),
                            ),
                            Span::raw(h.snippet.as_str()),
                        ]))
                    })
                    .collect()
            };
            let mut ls = ListState::default();
            if !hits.is_empty() {
                ls.select(Some((*selected).min(hits.len() - 1)));
            }
            let list = List::new(list_items).highlight_style(
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            );
            frame.render_stateful_widget(list, chunks[1], &mut ls);
        }
        ModalState::Help { scroll } => {
            let popup = centered_rect(72, 20, area);
            frame.render_widget(Clear, popup);
            let help_text = vec![
                Line::styled(
                    "Orbit TUI Cockpit — Keymap Reference",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
                Line::raw("  1 / 2 / 3        Switch Board / Files / Diff mode"),
                Line::raw("  Tab / Shift-Tab  Cycle focus pane / cycle open task tabs"),
                Line::raw("  j / k / ↑ / ↓    Move cursor or scroll focused pane"),
                Line::raw("  Enter / Space    Select task / fold or unfold section"),
                Line::raw("  b                Toggle left rail visibility"),
                Line::raw("  c / C            Toggle CLOSED tasks / CLAIMS sections"),
                Line::raw("  s / w            Cycle task docs / toggle line wrap"),
                Line::raw("  l                Toggle live runs/*.log tail split"),
                Line::raw("  h / D / S        Floating Handoff / Decide / Set-State modal"),
                Line::raw("  x                Confirm release of selected claim"),
                Line::raw("  p                Copy canonical pickup prompt (OSC 52)"),
                Line::raw("  e                Open editable doc in $EDITOR (guards protected)"),
                Line::raw("  r                Force refresh board"),
                Line::raw("  Ctrl-P           Command Palette"),
                Line::raw("  f / F            Fuzzy find files / live workspace grep"),
                Line::raw("  v / g / ]c / [c  Diff: Side-by-Side / scope / next & prev hunk"),
                Line::raw("  V then h         Visual line-range Quote -> Handoff (Views 2 & 3)"),
                Line::raw("  ? / Esc / q / Q  Help / close modal / quit cockpit"),
            ];
            let p = Paragraph::new(help_text).scroll((*scroll, 0)).block(
                Block::default()
                    .title(" Help (? / Esc / q to close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan)),
            );
            frame.render_widget(p, popup);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_handoff_modal(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    state_label: &str,
    next_input: &str,
    msg: &TextComposer,
    active: ComposerField,
    error: Option<&str>,
) {
    let popup = centered_rect(74, 15, area);
    frame.render_widget(Clear, popup);
    let count = msg.normalized_char_count();
    let counter_style = if count > MAX_MSG_CHARS {
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(2),
        ])
        .split(inner);

    let st_style = field_style(active == ComposerField::StateOrKind);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("State (←/→): ", st_style),
            Span::styled(
                format!("[{state_label}]"),
                st_style.add_modifier(Modifier::BOLD),
            ),
        ])),
        chunks[0],
    );

    let nxt_style = field_style(active == ComposerField::Next);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Next: ", nxt_style),
            Span::raw(next_input),
        ])),
        chunks[1],
    );

    let msg_border = field_style(active == ComposerField::Message);
    let msg_lines: Vec<Line> = msg.lines.iter().map(|l| Line::raw(l.as_str())).collect();
    frame.render_widget(
        Paragraph::new(msg_lines).wrap(Wrap { trim: false }).block(
            Block::default()
                .title(Line::from(vec![
                    Span::raw(" Message "),
                    Span::styled(format!("({count}/{MAX_MSG_CHARS}) "), counter_style),
                ]))
                .borders(Borders::ALL)
                .border_style(msg_border),
        ),
        chunks[2],
    );

    let footer = if let Some(err) = error {
        Line::styled(
            err,
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )
    } else {
        Line::styled(
            "Tab: switch field · Ctrl-S: submit (CAS) · Esc: cancel",
            Style::default().fg(Color::DarkGray),
        )
    };
    frame.render_widget(Paragraph::new(footer).wrap(Wrap { trim: true }), chunks[3]);
}

fn render_decide_modal(
    frame: &mut Frame,
    area: Rect,
    task: &str,
    kind_label: &str,
    msg: &TextComposer,
    active: ComposerField,
    error: Option<&str>,
) {
    let popup = centered_rect(74, 14, area);
    frame.render_widget(Clear, popup);
    let count = msg.normalized_char_count();
    let block = Block::default()
        .title(format!(" Decide: {task} "))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(2),
        ])
        .split(inner);

    let k_style = field_style(active == ComposerField::StateOrKind);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Kind (←/→): ", k_style),
            Span::styled(
                format!("[{kind_label}]"),
                k_style.add_modifier(Modifier::BOLD),
            ),
        ])),
        chunks[0],
    );

    let msg_border = field_style(active == ComposerField::Message);
    let msg_lines: Vec<Line> = msg.lines.iter().map(|l| Line::raw(l.as_str())).collect();
    frame.render_widget(
        Paragraph::new(msg_lines).wrap(Wrap { trim: false }).block(
            Block::default()
                .title(format!(" Decision; rationale ({count}/{MAX_MSG_CHARS}) "))
                .borders(Borders::ALL)
                .border_style(msg_border),
        ),
        chunks[1],
    );

    let footer = if let Some(err) = error {
        Line::styled(
            err,
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )
    } else {
        Line::styled(
            "Tab: switch field · Ctrl-S: submit (CAS) · Esc: cancel",
            Style::default().fg(Color::DarkGray),
        )
    };
    frame.render_widget(Paragraph::new(footer).wrap(Wrap { trim: true }), chunks[2]);
}

fn field_style(focused: bool) -> Style {
    if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn centered_rect(max_w: u16, max_h: u16, area: Rect) -> Rect {
    let w = max_w
        .min(area.width.saturating_sub(2))
        .max(20.min(area.width));
    let h = max_h
        .min(area.height.saturating_sub(2))
        .max(6.min(area.height));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}
