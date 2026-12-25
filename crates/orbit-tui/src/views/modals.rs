use orbit_core::v5::schema::DecisionCardKind;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{
    AnswerCardModal, AppState, ComposerField, DECIDE_KINDS, HANDOFF_STATES, MAX_MSG_CHARS,
    ModalState, SET_STATES, TextComposer,
};
use crate::layout::centered_rect;
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::views::files::fuzzy_filter_files;

fn modal_block<'a>(
    title: String,
    border_style: Style,
    theme: &Theme,
    sym: &SymbolSet,
) -> Block<'a> {
    Block::default()
        .title(Span::styled(
            title,
            border_style.add_modifier(Modifier::BOLD),
        ))
        .title_top(
            Line::from(Span::styled(
                format!(" [{}] ", sym.close),
                Style::default().fg(theme.muted),
            ))
            .right_aligned(),
        )
        .borders(Borders::ALL)
        .border_set(sym.border_set)
        .border_style(border_style)
        .style(theme.surface_style())
}

pub fn render(state: &AppState, modal: &ModalState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);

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
            theme,
            &sym,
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
            theme,
            &sym,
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
            theme,
            &sym,
        ),
        ModalState::ConfirmRelease { claim } => {
            let popup = centered_rect(64, 11, area);
            frame.render_widget(Clear, popup);
            let lines = vec![
                Line::styled(
                    "Release this active resource claim?",
                    Style::default()
                        .fg(theme.warning)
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
                    Style::default().fg(theme.accent),
                ),
            ];
            let p = Paragraph::new(lines).block(modal_block(
                " Confirm Claim Release ".to_string(),
                Style::default().fg(theme.error),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
        }
        ModalState::CommandPalette { query, selected } => {
            let popup = centered_rect(64, 16, area);
            frame.render_widget(Clear, popup);
            let block = modal_block(
                " Command Palette (Enter: run · Esc: close) ".to_string(),
                Style::default().fg(theme.accent),
                theme,
                &sym,
            );
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)])
                .split(inner);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("> ", Style::default().fg(theme.accent)),
                    Span::styled(query.as_str(), Style::default().fg(theme.fg)),
                ]))
                .style(theme.surface_style()),
                chunks[0],
            );

            let items = state.palette_items(query);
            let list_items: Vec<ListItem> = items
                .iter()
                .map(|it| {
                    ListItem::new(Line::from(vec![
                        Span::styled(format!(" {} ", it.label), Style::default().fg(theme.fg)),
                        Span::styled(format!("[{}]", it.hint), Style::default().fg(theme.muted)),
                    ]))
                })
                .collect();
            let mut ls = ListState::default();
            if !items.is_empty() {
                ls.select(Some((*selected).min(items.len() - 1)));
            }
            let list = List::new(list_items)
                .style(theme.surface_style())
                .highlight_style(theme.selected_row_style());
            frame.render_stateful_widget(list, chunks[1], &mut ls);
            render_modal_scrollbar(frame, chunks[1], state, items.len(), *selected);
        }
        ModalState::FuzzyFiles { query, selected } => {
            let popup = centered_rect(72, 18, area);
            frame.render_widget(Clear, popup);
            let block = modal_block(
                " Fuzzy Find Files (Enter: open · Esc: close) ".to_string(),
                Style::default().fg(theme.accent),
                theme,
                &sym,
            );
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)])
                .split(inner);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("f> ", Style::default().fg(theme.accent)),
                    Span::styled(query.as_str(), Style::default().fg(theme.fg)),
                ]))
                .style(theme.surface_style()),
                chunks[0],
            );

            let matches = fuzzy_filter_files(&state.files.entries, query);
            let list_items: Vec<ListItem> = if matches.is_empty() {
                vec![ListItem::new(Line::styled(
                    " (no matching files)",
                    Style::default().fg(theme.muted),
                ))]
            } else {
                matches
                    .iter()
                    .map(|p| {
                        ListItem::new(Line::styled(format!(" {p}"), Style::default().fg(theme.fg)))
                    })
                    .collect()
            };
            let mut ls = ListState::default();
            if !matches.is_empty() {
                ls.select(Some((*selected).min(matches.len() - 1)));
            }
            let list = List::new(list_items)
                .style(theme.surface_style())
                .highlight_style(theme.selected_row_style());
            frame.render_stateful_widget(list, chunks[1], &mut ls);
            render_modal_scrollbar(frame, chunks[1], state, matches.len(), *selected);
        }
        ModalState::LiveGrep {
            query,
            hits,
            selected,
            executed,
        } => {
            let popup = centered_rect(80, 20, area);
            frame.render_widget(Clear, popup);
            let block = modal_block(
                " Live Grep (Enter: search / open hit · Esc: close) ".to_string(),
                Style::default().fg(theme.warning),
                theme,
                &sym,
            );
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)])
                .split(inner);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("grep> ", Style::default().fg(theme.warning)),
                    Span::styled(query.as_str(), Style::default().fg(theme.fg)),
                ]))
                .style(theme.surface_style()),
                chunks[0],
            );

            let list_items: Vec<ListItem> = if !*executed {
                vec![ListItem::new(Line::styled(
                    " Type pattern and press Enter to search workspace",
                    Style::default().fg(theme.muted),
                ))]
            } else if hits.is_empty() {
                vec![ListItem::new(Line::styled(
                    " (no matches)",
                    Style::default().fg(theme.muted),
                ))]
            } else {
                hits.iter()
                    .map(|h| {
                        ListItem::new(Line::from(vec![
                            Span::styled(
                                format!(" {}:{}: ", h.rel_path, h.line_num),
                                Style::default().fg(theme.accent),
                            ),
                            Span::styled(h.snippet.as_str(), Style::default().fg(theme.fg)),
                        ]))
                    })
                    .collect()
            };
            let mut ls = ListState::default();
            if !hits.is_empty() {
                ls.select(Some((*selected).min(hits.len() - 1)));
            }
            let list = List::new(list_items)
                .style(theme.surface_style())
                .highlight_style(theme.selected_row_style());
            frame.render_stateful_widget(list, chunks[1], &mut ls);
            if *executed {
                render_modal_scrollbar(frame, chunks[1], state, hits.len(), *selected);
            }
        }
        ModalState::Help { scroll } => {
            let popup = centered_rect(74, 22, area);
            frame.render_widget(Clear, popup);
            let help_text = vec![
                Line::styled(
                    "Orbit TUI Cockpit — Keymap Reference",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
                Line::raw("  1 / 2 / 3 / 4    Switch Board / Live / Files / Diff mode"),
                Line::raw("  Tab / Shift-Tab  Cycle focus pane / cycle open task tabs"),
                Line::raw("  j / k / ↑ / ↓    Move cursor or scroll focused pane"),
                Line::raw("  Enter / Space    Select task / fold or unfold section"),
                Line::raw("  b                Toggle left rail visibility"),
                Line::raw("  c / C            Toggle CLOSED tasks / CLAIMS sections"),
                Line::raw("  s / w            Cycle task docs / toggle line wrap"),
                Line::raw("  l                Toggle live runs/*.log tail split"),
                Line::raw(
                    "  T / m            Cycle theme / toggle mouse capture (Live: Single/Merged)",
                ),
                Line::raw("  Live: m / v / t  Single/Merged · show/hide [THOUGHT] · fold tools"),
                Line::raw("  Live: f / End / R  Auto-scroll · bottom · Merged role filter"),
                Line::raw("  Live: a / y / n  Inline [PERM] choose / allow once / cancel"),
                Line::raw("  h / D / S        Floating Handoff / Decide / Set-State modal"),
                Line::raw("  a                Answer pending Decision Card (v5)"),
                Line::raw(
                    "  M / W / U        Toggle manual/always-on · Confirm & Wake · Unbind seat",
                ),
                Line::raw("  x                Confirm release of selected claim"),
                Line::raw("  p                Copy canonical pickup prompt (OSC 52)"),
                Line::raw("  e                Open editable doc in $EDITOR (guards protected)"),
                Line::raw("  r                Force refresh board (Live: reload stream)"),
                Line::raw("  Ctrl-P           Command Palette"),
                Line::raw("  f / F            Fuzzy find files / live workspace grep"),
                Line::raw("  v / g / ]c / [c  Diff: Side-by-Side / scope / next & prev hunk"),
                Line::raw("  V then h         Visual line-range Quote -> Handoff (Files & Diff)"),
                Line::raw("  ? / Esc / q / Q  Help / close modal / quit cockpit"),
            ];
            let help_len = help_text.len();
            let p = Paragraph::new(help_text)
                .scroll((*scroll, 0))
                .block(modal_block(
                    " Help (? / Esc / q to close) ".to_string(),
                    Style::default().fg(theme.accent),
                    theme,
                    &sym,
                ));
            frame.render_widget(p, popup);
            let inner = crate::layout::inner_rect(popup);
            render_modal_scrollbar(frame, inner, state, help_len, *scroll as usize);
        }
        ModalState::AnswerCard(cm) => render_answer_card_modal(frame, area, state, cm),
        ModalState::ConfirmWake {
            task_id,
            roles,
            selected_idx,
            summary,
        } => {
            let popup = centered_rect(68, 13, area);
            frame.render_widget(Clear, popup);
            let mut lines = vec![
                Line::styled(
                    format!("Confirm & Wake bound role on task '{task_id}' (never spawns):"),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
            ];
            for (idx, role) in roles.iter().enumerate() {
                let marker = if idx == *selected_idx { ">" } else { " " };
                let seat_desc = state
                    .selected_task_sessions
                    .iter()
                    .find(|s| &s.role == role)
                    .map(|s| {
                        format!(
                            "{} [{}] ({})",
                            s.session_id,
                            s.liveness.as_str(),
                            s.transport.as_str()
                        )
                    })
                    .unwrap_or_else(|| "[unbound]".to_string());
                let style = if idx == *selected_idx {
                    theme.selected_row_style()
                } else {
                    Style::default().fg(theme.fg)
                };
                lines.push(Line::styled(
                    format!("  {marker} {role:<10} {seat_desc}"),
                    style,
                ));
            }
            lines.push(Line::default());
            lines.push(Line::raw(format!("  Summary: {summary}")));
            lines.push(Line::styled(
                "  [↑/↓] select role · type summary · [Enter] enqueue wake · [Esc] cancel",
                Style::default().fg(theme.muted),
            ));
            let p = Paragraph::new(lines).block(modal_block(
                " Confirm & Wake ".to_string(),
                Style::default().fg(theme.success),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
        }
        ModalState::ConfirmUnbind {
            task_id,
            seats,
            selected_idx,
        } => {
            let popup = centered_rect(68, 12, area);
            frame.render_widget(Clear, popup);
            let mut lines = vec![
                Line::styled(
                    format!("Unbind a bound role seat from task '{task_id}'?"),
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
            ];
            for (idx, seat) in seats.iter().enumerate() {
                let marker = if idx == *selected_idx { ">" } else { " " };
                let style = if idx == *selected_idx {
                    Style::default()
                        .fg(theme.error)
                        .bg(theme.selected_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg)
                };
                lines.push(Line::styled(
                    format!(
                        "  {marker} {:<10} {} [{}] ({})",
                        seat.role,
                        seat.session_id,
                        seat.liveness.as_str(),
                        seat.transport.as_str()
                    ),
                    style,
                ));
            }
            lines.push(Line::default());
            lines.push(Line::styled(
                "  [↑/↓] select seat · [y / Enter] confirm unbind · [n / Esc] cancel",
                Style::default().fg(theme.accent),
            ));
            let p = Paragraph::new(lines).block(modal_block(
                " Confirm Seat Unbind ".to_string(),
                Style::default().fg(theme.error),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
        }
    }
}

fn render_modal_scrollbar(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    total: usize,
    offset: usize,
) {
    if total <= area.height as usize || area.width == 0 || area.height == 0 {
        return;
    }
    let track = Rect::new(area.right().saturating_sub(1), area.y, 1, area.height);
    crate::views::render_scrollbar_track(
        frame,
        track,
        state,
        total,
        area.height as usize,
        offset,
        false,
    );
}

fn render_answer_card_modal(frame: &mut Frame, area: Rect, state: &AppState, cm: &AnswerCardModal) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let popup = centered_rect(76, 18, area);
    frame.render_widget(Clear, popup);
    let block = modal_block(
        format!(
            " Decision Card [{}] ({}) ",
            cm.card.id,
            cm.card.kind.kind_name()
        ),
        Style::default().fg(theme.warning),
        theme,
        &sym,
    );
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(2),
        ])
        .split(inner);

    let mut header_lines = vec![
        Line::styled(
            cm.card.title.as_str(),
            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
        ),
        Line::styled(cm.card.prompt.as_str(), Style::default().fg(theme.fg)),
    ];
    if !cm.card.context_refs.is_empty() {
        header_lines.push(Line::styled(
            format!("Refs: {}", cm.card.context_refs.join(", ")),
            Style::default().fg(theme.muted),
        ));
    }
    frame.render_widget(
        Paragraph::new(header_lines)
            .style(theme.surface_style())
            .wrap(Wrap { trim: true }),
        chunks[0],
    );

    match &cm.card.kind {
        DecisionCardKind::Select {
            options,
            recommended,
            multi,
        } => {
            let items: Vec<ListItem> = options
                .iter()
                .map(|opt| {
                    let rec = if recommended.as_deref() == Some(opt.id.as_str()) {
                        " *"
                    } else {
                        ""
                    };
                    let check = if *multi {
                        if cm.multi_selected.iter().any(|id| id == &opt.id) {
                            "[x] "
                        } else {
                            "[ ] "
                        }
                    } else {
                        ""
                    };
                    ListItem::new(Line::styled(
                        format!(" {check}{} ({}){rec}", opt.label, opt.id),
                        Style::default().fg(theme.fg),
                    ))
                })
                .collect();
            let mut ls = ListState::default();
            if !options.is_empty() {
                ls.select(Some(cm.selected_idx.min(options.len() - 1)));
            }
            let list = List::new(items)
                .block(
                    Block::default()
                        .title(if *multi {
                            " Options (Space: toggle · Enter: submit) "
                        } else {
                            " Options (↑/↓ · Enter: submit) "
                        })
                        .borders(Borders::ALL)
                        .border_set(sym.border_set)
                        .border_style(Style::default().fg(theme.accent))
                        .style(theme.surface_style()),
                )
                .highlight_style(theme.selected_row_style());
            frame.render_stateful_widget(list, chunks[1], &mut ls);
            let opt_inner = crate::layout::inner_rect(chunks[1]);
            render_modal_scrollbar(frame, opt_inner, state, options.len(), cm.selected_idx);
        }
        DecisionCardKind::Confirm {
            confirm_label,
            cancel_label,
            ..
        } => {
            let yes_txt = confirm_label.as_deref().unwrap_or("Yes");
            let no_txt = cancel_label.as_deref().unwrap_or("No");
            let yes_style = if cm.confirm_value {
                Style::default()
                    .bg(theme.success)
                    .fg(theme.accent_fg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted)
            };
            let no_style = if !cm.confirm_value {
                Style::default()
                    .bg(theme.error)
                    .fg(theme.selected_fg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted)
            };
            let line = Line::from(vec![
                Span::raw("  "),
                Span::styled(format!(" [ {yes_txt} ] "), yes_style),
                Span::raw("    "),
                Span::styled(format!(" [ {no_txt} ] "), no_style),
            ]);
            frame.render_widget(
                Paragraph::new(vec![Line::default(), line])
                    .style(theme.surface_style())
                    .block(
                        Block::default()
                            .title(" Confirm (←/→ / y / n · Enter: submit) ")
                            .borders(Borders::ALL)
                            .border_set(sym.border_set)
                            .border_style(Style::default().fg(theme.accent))
                            .style(theme.surface_style()),
                    ),
                chunks[1],
            );
        }
        DecisionCardKind::Input {
            placeholder,
            max_len,
            ..
        } => {
            let len = cm.input_text.chars().count();
            let title = match max_len {
                Some(max) => format!(" Input ({len}/{max}) "),
                None => format!(" Input ({len}) "),
            };
            let display = if cm.input_text.is_empty() {
                Span::styled(
                    placeholder.as_deref().unwrap_or("Type response..."),
                    Style::default().fg(theme.muted),
                )
            } else {
                Span::styled(cm.input_text.as_str(), Style::default().fg(theme.fg))
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![Span::raw(" "), display]))
                    .style(theme.surface_style())
                    .block(
                        Block::default()
                            .title(title)
                            .borders(Borders::ALL)
                            .border_set(sym.border_set)
                            .border_style(Style::default().fg(theme.accent))
                            .style(theme.surface_style()),
                    ),
                chunks[1],
            );
        }
        DecisionCardKind::Editor { language_hint, .. } => {
            let lang = language_hint.as_deref().unwrap_or("text");
            let lines: Vec<Line> = cm
                .editor
                .lines
                .iter()
                .map(|l| Line::styled(l.as_str(), Style::default().fg(theme.fg)))
                .collect();
            frame.render_widget(
                Paragraph::new(lines)
                    .style(theme.surface_style())
                    .wrap(Wrap { trim: false })
                    .block(
                        Block::default()
                            .title(format!(" Editor ({lang}) — Ctrl-S: submit "))
                            .borders(Borders::ALL)
                            .border_set(sym.border_set)
                            .border_style(Style::default().fg(theme.accent))
                            .style(theme.surface_style()),
                    ),
                chunks[1],
            );
        }
    }

    let footer = if let Some(err) = cm.error.as_deref() {
        Line::styled(
            err,
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Line::styled(
            "Enter / Ctrl-S: submit · Ctrl-D: dismiss · Esc: cancel",
            Style::default().fg(theme.muted),
        )
    };
    frame.render_widget(
        Paragraph::new(footer)
            .style(theme.surface_style())
            .wrap(Wrap { trim: true }),
        chunks[2],
    );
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
    theme: &Theme,
    sym: &SymbolSet,
) {
    let popup = centered_rect(74, 15, area);
    frame.render_widget(Clear, popup);
    let count = msg.normalized_char_count();
    let counter_style = if count > MAX_MSG_CHARS {
        Style::default()
            .fg(theme.error)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };

    let block = modal_block(
        title.to_string(),
        Style::default().fg(theme.accent),
        theme,
        sym,
    );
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

    let st_style = field_style(active == ComposerField::StateOrKind, theme);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("State (←/→): ", st_style),
            Span::styled(
                format!("[{state_label}]"),
                st_style.add_modifier(Modifier::BOLD),
            ),
        ]))
        .style(theme.surface_style()),
        chunks[0],
    );

    let nxt_style = field_style(active == ComposerField::Next, theme);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Next: ", nxt_style),
            Span::styled(next_input, Style::default().fg(theme.fg)),
        ]))
        .style(theme.surface_style()),
        chunks[1],
    );

    let msg_border = field_style(active == ComposerField::Message, theme);
    let msg_lines: Vec<Line> = msg
        .lines
        .iter()
        .map(|l| Line::styled(l.as_str(), Style::default().fg(theme.fg)))
        .collect();
    frame.render_widget(
        Paragraph::new(msg_lines)
            .style(theme.surface_style())
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(Line::from(vec![
                        Span::raw(" Message "),
                        Span::styled(format!("({count}/{MAX_MSG_CHARS}) "), counter_style),
                    ]))
                    .borders(Borders::ALL)
                    .border_set(sym.border_set)
                    .border_style(msg_border)
                    .style(theme.surface_style()),
            ),
        chunks[2],
    );

    let footer = if let Some(err) = error {
        Line::styled(
            err,
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Line::styled(
            "Tab: switch field · Ctrl-S: submit (CAS) · Esc: cancel",
            Style::default().fg(theme.muted),
        )
    };
    frame.render_widget(
        Paragraph::new(footer)
            .style(theme.surface_style())
            .wrap(Wrap { trim: true }),
        chunks[3],
    );
}

#[allow(clippy::too_many_arguments)]
fn render_decide_modal(
    frame: &mut Frame,
    area: Rect,
    task: &str,
    kind_label: &str,
    msg: &TextComposer,
    active: ComposerField,
    error: Option<&str>,
    theme: &Theme,
    sym: &SymbolSet,
) {
    let popup = centered_rect(74, 14, area);
    frame.render_widget(Clear, popup);
    let count = msg.normalized_char_count();
    let block = modal_block(
        format!(" Decide: {task} "),
        Style::default().fg(theme.warning),
        theme,
        sym,
    );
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

    let k_style = field_style(active == ComposerField::StateOrKind, theme);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Kind (←/→): ", k_style),
            Span::styled(
                format!("[{kind_label}]"),
                k_style.add_modifier(Modifier::BOLD),
            ),
        ]))
        .style(theme.surface_style()),
        chunks[0],
    );

    let msg_border = field_style(active == ComposerField::Message, theme);
    let msg_lines: Vec<Line> = msg
        .lines
        .iter()
        .map(|l| Line::styled(l.as_str(), Style::default().fg(theme.fg)))
        .collect();
    frame.render_widget(
        Paragraph::new(msg_lines)
            .style(theme.surface_style())
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(format!(" Decision; rationale ({count}/{MAX_MSG_CHARS}) "))
                    .borders(Borders::ALL)
                    .border_set(sym.border_set)
                    .border_style(msg_border)
                    .style(theme.surface_style()),
            ),
        chunks[1],
    );

    let footer = if let Some(err) = error {
        Line::styled(
            err,
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Line::styled(
            "Tab: switch field · Ctrl-S: submit (CAS) · Esc: cancel",
            Style::default().fg(theme.muted),
        )
    };
    frame.render_widget(
        Paragraph::new(footer)
            .style(theme.surface_style())
            .wrap(Wrap { trim: true }),
        chunks[2],
    );
}

fn field_style(focused: bool, theme: &Theme) -> Style {
    if focused {
        Style::default().fg(theme.accent)
    } else {
        Style::default().fg(theme.muted)
    }
}
