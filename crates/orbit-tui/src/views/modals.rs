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

/// Shared option row index for `ModalState::DaemonHealthCheck` so mouse click
/// hit-testing in `app.rs` stays byte-for-byte aligned with `views::modals::render`.
pub const DAEMON_HEALTH_FIRST_OPT_ROW: u16 = 4;

/// Shared option row index for `ModalState::WorkspaceInit` so mouse click
/// hit-testing in `app/mouse.rs` stays byte-for-byte aligned with `views::modals::render`.
pub const WORKSPACE_INIT_FIRST_OPT_ROW: u16 = 5;

fn dim_modal_backdrop(frame: &mut Frame, area: Rect, theme: &Theme) {
    let buf = frame.buffer_mut();
    let area = area.intersection(buf.area);
    let backdrop_bg = match theme.kind {
        crate::theme::ThemeKind::Terminal => theme.bg,
        _ => theme.bar_bg,
    };
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let cell = &mut buf[(x, y)];
            cell.set_fg(theme.muted);
            cell.set_bg(backdrop_bg);
            cell.modifier.remove(Modifier::BOLD);
            cell.modifier.remove(Modifier::REVERSED);
            cell.modifier.remove(Modifier::UNDERLINED);
            cell.modifier.insert(Modifier::DIM);
        }
    }
}

fn modal_block<'a>(
    title: String,
    border_style: Style,
    theme: &Theme,
    sym: &SymbolSet,
) -> Block<'a> {
    let title_bg = border_style.fg.unwrap_or(theme.accent);
    let border_set = sym.border_set;
    let modal_bg = theme.modal_surface_style().bg.unwrap_or(theme.surface_2);
    Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.accent_fg)
                .bg(title_bg)
                .add_modifier(Modifier::BOLD),
        ))
        .title_top(
            Line::from(Span::styled(
                format!(" [{}] ", sym.close),
                Style::default().fg(theme.fg).bg(modal_bg),
            ))
            .right_aligned(),
        )
        .borders(Borders::ALL)
        .border_set(border_set)
        .border_style(border_style.add_modifier(Modifier::BOLD))
        .style(theme.modal_surface_style())
}

pub fn render(state: &AppState, modal: &ModalState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    dim_modal_backdrop(frame, area, theme);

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
                .style(theme.modal_surface_style()),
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
                .style(theme.modal_surface_style())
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
                .style(theme.modal_surface_style()),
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
                .style(theme.modal_surface_style())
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
                .style(theme.modal_surface_style()),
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
                .style(theme.modal_surface_style())
                .highlight_style(theme.selected_row_style());
            frame.render_stateful_widget(list, chunks[1], &mut ls);
            if *executed {
                render_modal_scrollbar(frame, chunks[1], state, hits.len(), *selected);
            }
        }
        ModalState::Help { scroll } => {
            let popup = centered_rect(76, 30, area);
            frame.render_widget(Clear, popup);
            let modal_bg = theme.modal_surface_style().bg.unwrap_or(theme.surface_2);
            let sec = |title: &'static str| {
                Line::styled(
                    format!("  {title}"),
                    Style::default()
                        .fg(theme.accent)
                        .bg(modal_bg)
                        .add_modifier(Modifier::BOLD),
                )
            };
            let cmd = |keys: String, desc: &'static str| {
                Line::from(vec![
                    Span::styled(
                        format!("    {keys:<18}"),
                        Style::default()
                            .fg(theme.fg)
                            .bg(modal_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(desc, Style::default().fg(theme.muted).bg(modal_bg)),
                ])
            };
            let km = &state.keymap;
            let tabs_lbl = format!(
                "{} / {} / {} / {}",
                km.tab_1.label, km.tab_2.label, km.tab_3.label, km.tab_4.label
            );
            let sidebar_lbl = format!(
                "{} / [ / {} {}",
                km.toggle_sidebar.label, km.terminal_prefix.label, km.toggle_sidebar.label
            );
            let theme_lbl = format!("{} / B / m", km.cycle_theme.label);
            let pal_help_lbl = format!("{} / {} / q", km.command_palette.label, km.open_help.label);
            let docs_logs_lbl = format!("s / w / {} / e", km.toggle_logs.label);
            let spawn_lbl = format!("{} / {}", km.spawn_seat.label, km.new_task.label);
            let focus_exit_lbl = format!(
                "{} / {} {}",
                km.focus_terminal.label, km.terminal_prefix.label, km.exit_terminal.label
            );
            let files_diff_lbl = format!("{} / r / E / C", km.open_diff.label);
            let help_text = vec![
                Line::styled(
                    "  Orbit TUI Cockpit — Keymap Reference",
                    Style::default()
                        .fg(theme.fg)
                        .bg(modal_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
                sec("1. Navigation & Shell"),
                cmd(tabs_lbl, "Switch Board / Agents / Files / Diff"),
                cmd(
                    "Tab / Shift-Tab".to_string(),
                    "Switch pane focus / cycle open tasks",
                ),
                cmd(
                    "j / k / ↑ / ↓".to_string(),
                    "Move cursor or scroll focused pane",
                ),
                cmd(
                    "Enter / Space".to_string(),
                    "Activate item / fold or unfold section",
                ),
                cmd(sidebar_lbl, "Collapse or expand left sidebar (all tabs)"),
                cmd(theme_lbl, "Cycle theme / border style / mouse capture"),
                cmd(
                    "/ / n / N".to_string(),
                    "In-pane search / next / prev match",
                ),
                cmd(pal_help_lbl, "Command palette / Help / Quit"),
                Line::default(),
                sec("2. Board & Task Coordination"),
                cmd("n".to_string(), "Create new task"),
                cmd(
                    "h / D / S / a".to_string(),
                    "Handoff / Decide / Set-State / Answer card",
                ),
                cmd(
                    "M / W / U".to_string(),
                    "Auto-wake toggle / Wake role / Unbind seat",
                ),
                cmd(docs_logs_lbl, "Cycle docs / wrap / logs split / $EDITOR"),
                cmd(
                    "c / C / x / p / r".to_string(),
                    "Closed / Claims / Release / Pickup / Refresh",
                ),
                Line::default(),
                sec("3. Agents (Native Terminal & ACP)"),
                cmd(spawn_lbl, "Spawn & bind agent / Create new task"),
                cmd(focus_exit_lbl, "Focus TERMINAL input / exit to NAV"),
                cmd(
                    "← / →".to_string(),
                    "Fold or unfold sidebar tree / switch pane",
                ),
                cmd(
                    "i / r / u".to_string(),
                    "Seat details / restart exited / retire seat",
                ),
                cmd(
                    "m / v / t / f / R".to_string(),
                    "Single-Merged / thoughts / tools / follow / filter",
                ),
                cmd(
                    "a / y / n".to_string(),
                    "Inline [PERM] choose / allow once / cancel",
                ),
                Line::default(),
                sec("4. Files & Diff"),
                cmd(
                    "f / F".to_string(),
                    "Fuzzy find files / Live workspace grep",
                ),
                cmd(
                    files_diff_lbl,
                    "Files: open Diff / raw md / expand-collapse dirs",
                ),
                cmd(
                    "g / m / H".to_string(),
                    "Diff: cycle 6 scopes / tree↔branch / History",
                ),
                cmd(
                    "v / z / ]c / [c".to_string(),
                    "Diff: side-by-side / full context / next-prev hunk",
                ),
                cmd(
                    "V then h".to_string(),
                    "Quote visual line range into Handoff",
                ),
            ];
            let help_len = help_text.len();
            let p = Paragraph::new(help_text)
                .scroll((*scroll, 0))
                .block(modal_block(
                    format!(" Help ({} / Esc / q to close) ", km.open_help.label),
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
            let popup = centered_rect(68, (roles.len() as u16 + 8).clamp(11, 22), area);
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
                    .find(|s| s.seat_key() == *role)
                    .or_else(|| {
                        if role.contains(':') {
                            return None;
                        }
                        let mut matches = state
                            .selected_task_sessions
                            .iter()
                            .filter(|s| s.role == *role);
                        let first = matches.next()?;
                        matches.next().is_none().then_some(first)
                    })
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
                    format!("  {marker} {role:<20} {seat_desc}"),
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
            let popup = centered_rect(78, (seats.len() as u16 + 8).clamp(12, 20), area);
            frame.render_widget(Clear, popup);
            let inner_h = crate::layout::inner_rect(popup).height;
            let (win_start, win_end) =
                confirm_unbind_scroll_window(seats.len(), *selected_idx, inner_h);
            let mut lines = vec![
                Line::styled(
                    format!("Retire & unbind a bound seat from task '{task_id}'?"),
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
            ];
            let task_runtime = state
                .task_live
                .get(task_id)
                .map(|snap| &snap.runtime)
                .or_else(|| {
                    (state.selected_task.as_deref() == Some(task_id.as_str()))
                        .then_some(&state.live_runtime)
                });
            for (idx, seat) in seats
                .iter()
                .enumerate()
                .skip(win_start)
                .take(win_end.saturating_sub(win_start))
            {
                let marker = if idx == *selected_idx { ">" } else { " " };
                let style = if idx == *selected_idx {
                    Style::default()
                        .fg(theme.error)
                        .bg(theme.selected_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg)
                };
                let seat_key = seat.seat_key();
                let status_label = task_runtime
                    .and_then(|rt| rt.role_activity.get(&seat_key).copied())
                    .filter(|a| {
                        matches!(
                            a,
                            crate::v5_adapter::RoleActivity::Crashed
                                | crate::v5_adapter::RoleActivity::Exited
                                | crate::v5_adapter::RoleActivity::Stalled
                        )
                    })
                    .map(crate::v5_adapter::RoleActivity::label)
                    .unwrap_or_else(|| seat.liveness.as_str());
                lines.push(Line::styled(
                    format!(
                        "  {marker} {:<10} {} [{}] ({})",
                        seat_key,
                        seat.session_id,
                        status_label,
                        seat.transport.as_str()
                    ),
                    style,
                ));
            }
            lines.push(Line::default());
            let selected_is_native = seats.get(*selected_idx).is_some_and(|s| {
                s.transport == orbit_core::v5::sessions::TransportKind::NativeTermd
            });
            let (note_text, note_color) = if selected_is_native {
                (
                    "  Stops native termd process; cancels wakes, releases claims, resets Next.",
                    theme.warning,
                )
            } else {
                (
                    "  Cancels queued wakes, releases claims, resets stale Next -> human.",
                    theme.muted,
                )
            };
            lines.push(Line::styled(note_text, Style::default().fg(note_color)));
            lines.push(Line::styled(
                "  [↑/↓] select seat · [y / Enter] confirm unbind/retire · [n / Esc] cancel",
                Style::default().fg(theme.accent),
            ));
            let title = if win_end.saturating_sub(win_start) < seats.len() {
                format!(
                    " Confirm Seat Unbind / Retire ({}/{}) ",
                    selected_idx.saturating_add(1).min(seats.len()),
                    seats.len()
                )
            } else {
                " Confirm Seat Unbind / Retire ".to_string()
            };
            let p = Paragraph::new(lines).block(modal_block(
                title,
                Style::default().fg(theme.error),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
            let visible_seats = win_end.saturating_sub(win_start);
            if visible_seats < seats.len() {
                let inner = crate::layout::inner_rect(popup);
                let list_area = Rect::new(
                    inner.x,
                    inner.y.saturating_add(2),
                    inner.width,
                    visible_seats as u16,
                );
                render_modal_scrollbar(frame, list_area, state, seats.len(), win_start);
            }
        }
        ModalState::WorkspaceInit {
            target_dir,
            is_git_repo,
            selected_idx,
        } => {
            let popup = centered_rect(68, 13, area);
            frame.render_widget(Clear, popup);
            let modal_bg = theme.modal_surface_style().bg.unwrap_or(theme.surface_bg);
            let sep = if state.ascii { " | " } else { " · " };
            let max_dir_len = popup.width.saturating_sub(14) as usize;
            let shown_dir = if target_dir.chars().count() > max_dir_len && max_dir_len > 6 {
                let tail: String = target_dir
                    .chars()
                    .rev()
                    .take(max_dir_len.saturating_sub(3))
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                format!("...{tail}")
            } else {
                target_dir.clone()
            };
            let kind_note = if *is_git_repo {
                "Creates ORBIT.md, .orbit/, AGENTS.md router (keeps .gitignore untouched)."
            } else {
                "Creates ORBIT.md, .orbit/, AGENTS.md router in this folder."
            };
            let options = [
                ("[1] Initialize Orbit here (`orbit init`)", true),
                ("[2] Quit without initializing", false),
            ];
            // Row 0: headline
            // Row 1: target dir
            // Row 2: blank
            // Row 3: concise note
            // Row 4: blank
            // Row 5..=6: options (WORKSPACE_INIT_FIRST_OPT_ROW = 5)
            let mut lines = vec![
                Line::styled(
                    format!(
                        "  {} No Orbit workspace found in this directory",
                        sym.blocked
                    ),
                    Style::default()
                        .fg(theme.accent)
                        .bg(modal_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::from(vec![
                    Span::styled(
                        "  Directory: ",
                        Style::default().fg(theme.muted).bg(modal_bg),
                    ),
                    Span::styled(
                        shown_dir,
                        Style::default()
                            .fg(theme.fg)
                            .bg(modal_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::default(),
                Line::styled(
                    format!("  {kind_note}"),
                    Style::default().fg(theme.muted).bg(modal_bg),
                ),
                Line::default(),
            ];
            for (idx, (label, is_primary)) in options.iter().enumerate() {
                let active = idx == *selected_idx;
                let marker = if active { sym.cursor } else { " " };
                let style = if active && *is_primary {
                    Style::default()
                        .fg(theme.accent_fg)
                        .bg(theme.success)
                        .add_modifier(Modifier::BOLD)
                } else if active {
                    Style::default()
                        .fg(theme.selected_fg)
                        .bg(theme.selected_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg).bg(modal_bg)
                };
                lines.push(Line::from(vec![
                    Span::styled("  ", Style::default().bg(modal_bg)),
                    Span::styled(format!(" {marker} {label:<44}"), style),
                ]));
            }
            lines.push(Line::default());
            lines.push(Line::styled(
                format!("  Up/Down or 1-2 select{sep}Enter confirm{sep}Esc quit"),
                Style::default().fg(theme.accent).bg(modal_bg),
            ));
            let p = Paragraph::new(lines).block(modal_block(
                " Initialize Orbit Workspace ".to_string(),
                Style::default().fg(theme.accent),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
        }
        ModalState::CreateTask {
            goal,
            task_id,
            mode_idx,
            exec_idx,
            active_field,
            error,
            ..
        } => {
            let popup = centered_rect(74, 15, area);
            frame.render_widget(Clear, popup);
            let modal_bg = theme.modal_surface_style().bg.unwrap_or(theme.surface_bg);
            let sep = if state.ascii { " | " } else { " · " };
            let f_style = |idx: usize| {
                if *active_field == idx {
                    Style::default()
                        .fg(theme.accent)
                        .bg(modal_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.muted).bg(modal_bg)
                }
            };
            let v_style = |idx: usize| {
                if *active_field == idx {
                    Style::default()
                        .fg(theme.selected_fg)
                        .bg(theme.selected_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg).bg(modal_bg)
                }
            };
            let mode_label = if *mode_idx == 1 {
                "solo (single owner)"
            } else {
                "cowork (Planner + Executor)"
            };
            let exec_label = if *exec_idx == 1 {
                "manual (explicit wake only)"
            } else {
                "auto-wake (Recommended)"
            };
            let goal_display = if goal.is_empty() && *active_field != 0 {
                "(describe what you want to accomplish)".to_string()
            } else if *active_field == 0 {
                format!("{goal}_")
            } else {
                goal.clone()
            };
            let id_display = if task_id.is_empty() && *active_field != 1 {
                "(auto-generated from goal)".to_string()
            } else if *active_field == 1 {
                format!("{task_id}_")
            } else {
                task_id.clone()
            };
            let mut lines = vec![
                Line::styled(
                    "  Create a new Orbit task (v5 JsonlDir board)",
                    Style::default()
                        .fg(theme.accent)
                        .bg(modal_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
                Line::from(vec![
                    Span::styled("  Goal:      ", f_style(0)),
                    Span::styled(format!(" {goal_display} "), v_style(0)),
                ]),
                Line::default(),
                Line::from(vec![
                    Span::styled("  Task ID:   ", f_style(1)),
                    Span::styled(format!(" {id_display} "), v_style(1)),
                ]),
                Line::default(),
                Line::from(vec![
                    Span::styled("  Mode:      ", f_style(2)),
                    Span::styled(format!(" < {mode_label} > "), v_style(2)),
                ]),
                Line::from(vec![
                    Span::styled("  Wake:      ", f_style(3)),
                    Span::styled(format!(" < {exec_label} > "), v_style(3)),
                ]),
                Line::default(),
            ];
            if let Some(err) = error {
                lines.push(Line::styled(
                    format!("  {} {err}", sym.blocked),
                    Style::default()
                        .fg(theme.error)
                        .bg(modal_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                lines.push(Line::styled(
                    "  Next: bind a live session with `orbit bind` or `/bind-task`.",
                    Style::default().fg(theme.muted).bg(modal_bg),
                ));
            }
            lines.push(Line::styled(
                format!(
                    "  Tab/Up/Down field{sep}Left/Right toggle{sep}Enter create{sep}Esc cancel"
                ),
                Style::default().fg(theme.accent).bg(modal_bg),
            ));
            let p = Paragraph::new(lines).block(modal_block(
                " New Task ".to_string(),
                Style::default().fg(theme.accent),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
        }
        ModalState::DaemonHealthCheck {
            orbitd_running,
            stale_pid,
            termd_running,
            offer_termd,
            always_on_tasks,
            queued_wakes,
            deferred_wakes,
            selected_idx,
        } => {
            let start_both = !*orbitd_running && *offer_termd && !*termd_running;
            let termd_only = *orbitd_running && *offer_termd && !*termd_running;
            let popup_h = if start_both { 14 } else { 13 };
            let popup = centered_rect(68, popup_h, area);
            frame.render_widget(Clear, popup);
            let modal_bg = theme.modal_surface_style().bg.unwrap_or(theme.surface_bg);
            let sep = if state.ascii { " | " } else { " · " };
            let headline = if termd_only {
                format!("{} orbitd running{sep}orbit-termd is stopped", sym.blocked)
            } else if start_both {
                match stale_pid {
                    Some(pid) => format!(
                        "{} orbitd is stale (dead PID {pid}){sep}termd is stopped",
                        sym.blocked
                    ),
                    None => format!("{} orbitd & orbit-termd are stopped", sym.blocked),
                }
            } else {
                match stale_pid {
                    Some(pid) => format!("{} orbitd is stale (dead PID {pid})", sym.blocked),
                    None => format!("{} orbitd daemon is stopped", sym.blocked),
                }
            };
            let options: Vec<(&str, bool)> = if start_both {
                vec![
                    ("[1] Start orbitd + termd (background)", true),
                    ("[2] Start orbitd only (background)", false),
                    ("[3] Always start automatically", false),
                    ("[4] Don't ask again for this project", false),
                ]
            } else if termd_only {
                vec![
                    ("[1] Start orbit-termd (background)", true),
                    ("[2] Always start automatically", false),
                    ("[3] Don't ask again for this project", false),
                ]
            } else {
                vec![
                    ("[1] Start orbitd (background)", true),
                    ("[2] Always start automatically", false),
                    ("[3] Don't ask again for this project", false),
                ]
            };
            let mut lines = vec![
                Line::styled(
                    format!("  {headline}"),
                    Style::default()
                        .fg(theme.warning)
                        .bg(modal_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Line::default(),
                Line::from(vec![
                    Span::styled(
                        "  Auto-wake tasks: ",
                        Style::default().fg(theme.muted).bg(modal_bg),
                    ),
                    Span::styled(
                        always_on_tasks.to_string(),
                        Style::default()
                            .fg(theme.fg)
                            .bg(modal_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{sep}Pending wakes: "),
                        Style::default().fg(theme.muted).bg(modal_bg),
                    ),
                    Span::styled(
                        format!("{queued_wakes} queued{sep}{deferred_wakes} deferred"),
                        Style::default()
                            .fg(if *queued_wakes + *deferred_wakes > 0 {
                                theme.warning
                            } else {
                                theme.fg
                            })
                            .bg(modal_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::default(),
            ];
            for (idx, (label, is_primary)) in options.iter().enumerate() {
                let active = idx == *selected_idx;
                let marker = if active { sym.cursor } else { " " };
                let style = if active && *is_primary {
                    Style::default()
                        .fg(theme.accent_fg)
                        .bg(theme.success)
                        .add_modifier(Modifier::BOLD)
                } else if active {
                    Style::default()
                        .fg(theme.selected_fg)
                        .bg(theme.selected_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.fg).bg(modal_bg)
                };
                lines.push(Line::from(vec![
                    Span::styled("  ", Style::default().bg(modal_bg)),
                    Span::styled(format!(" {marker} {label:<44}"), style),
                ]));
            }
            lines.push(Line::default());
            let footer_note = if termd_only {
                "  Native termd agent sessions require orbit-termd running."
            } else if start_both {
                "  Auto-wake uses orbitd; Agents tab terminals use orbit-termd."
            } else {
                "  Auto-wake handoffs require orbitd running."
            };
            lines.push(Line::styled(
                footer_note,
                Style::default().fg(theme.muted).bg(modal_bg),
            ));
            let key_range = if start_both { "1-4" } else { "1-3" };
            lines.push(Line::styled(
                format!("  Up/Down or {key_range} select{sep}Enter confirm{sep}Esc keep stopped"),
                Style::default().fg(theme.accent).bg(modal_bg),
            ));
            let title = if start_both || termd_only {
                " orbitd & termd Health Check "
            } else {
                " orbitd Health Check "
            };
            let p = Paragraph::new(lines).block(modal_block(
                title.to_string(),
                Style::default().fg(theme.warning),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
        }
        ModalState::SpawnAgent {
            tasks,
            task_idx,
            roles,
            role_idx,
            slot,
            role_occupied,
            harnesses,
            harness_idx,
            replace,
            active_field,
            error,
            ..
        } => {
            let popup = centered_rect(76, 19, area);
            frame.render_widget(Clear, popup);
            let modal_bg = theme.modal_surface_style().bg.unwrap_or(theme.surface_2);
            let sep = if sym.ascii { " | " } else { " · " };
            let arrows = if sym.ascii { "< / >" } else { "← / →" };
            let task_val = tasks.get(*task_idx).map(String::as_str).unwrap_or("(none)");
            let role_val = roles.get(*role_idx).map(String::as_str).unwrap_or("(none)");
            let role_col = theme.role_color(role_val);
            let seat_preview = if slot.is_empty() {
                role_val.to_string()
            } else {
                format!("{role_val}:{slot}")
            };
            let role_display = if *role_occupied && !*replace {
                format!("{role_val} (occupied)")
            } else {
                role_val.to_string()
            };
            let slot_display = if slot.is_empty() {
                "(default)".to_string()
            } else {
                slot.clone()
            };
            let replace_val = if *replace {
                "yes (replace existing seat)"
            } else {
                "no (add new seat)"
            };
            let mut lines = vec![
                Line::default(),
                Line::styled(
                    "  Spawn a native termd agent and bind it directly to the selected task.",
                    Style::default().fg(theme.muted).bg(modal_bg),
                ),
                Line::default(),
            ];

            // Task row
            let f0 = *active_field == 0;
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {} {:<10}", if f0 { sym.cursor } else { " " }, "Task"),
                    field_style(f0, theme).bg(modal_bg),
                ),
                Span::styled(
                    format!(" {task_val} "),
                    if f0 {
                        theme.accent_pill_style()
                    } else {
                        Style::default().fg(theme.fg).bg(theme.surface_1)
                    },
                ),
            ]));
            lines.push(Line::default());

            // Card-style Role chips row
            let f1 = *active_field == 1;
            let mut role_spans = vec![Span::styled(
                format!("  {} {:<10}", if f1 { sym.cursor } else { " " }, "Role"),
                field_style(f1, theme).bg(modal_bg),
            )];
            for (ri, r) in roles.iter().take(5).enumerate() {
                let selected = ri == *role_idx;
                let rc = theme.role_color(r);
                let st = if selected && f1 {
                    Style::default()
                        .fg(theme.accent_fg)
                        .bg(rc)
                        .add_modifier(Modifier::BOLD)
                } else if selected {
                    Style::default()
                        .fg(rc)
                        .bg(theme.surface_1)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.muted).bg(modal_bg)
                };
                role_spans.push(Span::styled(format!(" {r} "), st));
                role_spans.push(Span::styled(" ", Style::default().bg(modal_bg)));
            }
            if *role_occupied && !*replace {
                role_spans.push(Span::styled(
                    format!("({role_display})"),
                    Style::default().fg(theme.warning).bg(modal_bg),
                ));
            }
            lines.push(Line::from(role_spans));
            lines.push(Line::default());

            // Slot row
            let f2 = *active_field == 2;
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {} {:<10}", if f2 { sym.cursor } else { " " }, "Slot"),
                    field_style(f2, theme).bg(modal_bg),
                ),
                Span::styled(
                    format!(" [{slot_display} -> {seat_preview}] "),
                    if f2 {
                        Style::default()
                            .fg(theme.selected_fg)
                            .bg(theme.surface_1)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(role_col).bg(modal_bg)
                    },
                ),
            ]));
            lines.push(Line::default());

            // Card-style Harness chips row
            let f3 = *active_field == 3;
            let mut harness_spans = vec![Span::styled(
                format!("  {} {:<10}", if f3 { sym.cursor } else { " " }, "Harness"),
                field_style(f3, theme).bg(modal_bg),
            )];
            for (hi, h) in harnesses.iter().take(5).enumerate() {
                let selected = hi == *harness_idx;
                let st = if selected && f3 {
                    theme.accent_pill_style()
                } else if selected {
                    Style::default()
                        .fg(theme.accent)
                        .bg(theme.surface_1)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.muted).bg(modal_bg)
                };
                harness_spans.push(Span::styled(format!(" {h} "), st));
                harness_spans.push(Span::styled(" ", Style::default().bg(modal_bg)));
            }
            lines.push(Line::from(harness_spans));
            lines.push(Line::default());

            // Replace row
            let f4 = *active_field == 4;
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {} {:<10}", if f4 { sym.cursor } else { " " }, "Replace"),
                    field_style(f4, theme).bg(modal_bg),
                ),
                Span::styled(
                    format!(" [{replace_val}] "),
                    if f4 {
                        Style::default()
                            .fg(theme.selected_fg)
                            .bg(theme.surface_1)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.fg).bg(modal_bg)
                    },
                ),
            ]));

            lines.push(Line::default());
            if let Some(err) = error {
                lines.push(Line::styled(
                    format!("  {err}"),
                    Style::default()
                        .fg(theme.error)
                        .bg(modal_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                lines.push(Line::styled(
                    format!(
                        "  Tab/↑/↓ field{sep}{arrows} cycle{sep}Ctrl-N new task{sep}Enter spawn{sep}Esc"
                    ),
                    Style::default().fg(theme.accent).bg(modal_bg),
                ));
            }
            let p = Paragraph::new(lines).block(modal_block(
                " Spawn & Bind Agent ".to_string(),
                Style::default().fg(theme.border_focus),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
        }
        ModalState::SeatDetail {
            task_id,
            role,
            seat_id,
            harness,
            transport,
            handle,
            liveness,
            dimensions,
            generation,
            pid,
            cwd,
            size_leader,
            osc_summary,
        } => {
            let popup = centered_rect(72, 20, area);
            frame.render_widget(Clear, popup);
            let modal_bg = theme.modal_surface_style().bg.unwrap_or(theme.surface_2);
            let role_col = theme.role_color(role);
            let row = |k: &str, v: &str, val_color| {
                Line::from(vec![
                    Span::styled(
                        format!("  {k:<13} "),
                        Style::default().fg(theme.muted).bg(modal_bg),
                    ),
                    Span::styled(v.to_string(), Style::default().fg(val_color).bg(modal_bg)),
                ])
            };
            let lines = vec![
                Line::default(),
                row("Task", task_id, theme.fg),
                row("Seat", &format!("[{role}] {seat_id}"), role_col),
                row("Harness", harness, theme.fg),
                row("Transport", transport, theme.accent),
                row("Handle", handle, theme.info),
                Line::default(),
                row("Liveness", liveness, theme.state_color(liveness)),
                row("Dimensions", dimensions, theme.fg),
                row("Generation", generation, theme.fg),
                row("Size leader", size_leader, theme.fg),
                row("PID", pid, theme.fg),
                Line::default(),
                row("CWD", cwd, theme.muted),
                row("OSC 7501", osc_summary, theme.muted),
                Line::default(),
                Line::styled(
                    "  [Esc / q / i] Close",
                    Style::default().fg(theme.accent).bg(modal_bg),
                ),
            ];
            let p = Paragraph::new(lines).block(modal_block(
                format!(" Seat Details · {seat_id} "),
                Style::default().fg(role_col),
                theme,
                &sym,
            ));
            frame.render_widget(p, popup);
        }
    }
}

/// Compute the `[start, end)` visible seat slice for `ModalState::ConfirmUnbind` so the
/// selected seat, warning disclosure, and action footer always stay visible inside the popup.
pub(crate) fn confirm_unbind_scroll_window(
    total: usize,
    selected: usize,
    inner_height: u16,
) -> (usize, usize) {
    if total == 0 {
        return (0, 0);
    }
    // Fixed chrome inside ConfirmUnbind: header (1) + blank (1) + blank (1) + warning (1) + footer (1) = 5 rows.
    let visible = (inner_height as usize).saturating_sub(5).max(1);
    if total <= visible {
        return (0, total);
    }
    let clamped_sel = selected.min(total - 1);
    let half = visible / 2;
    let start = clamped_sel
        .saturating_sub(half)
        .min(total.saturating_sub(visible));
    let end = (start + visible).min(total);
    (start, end)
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
            .style(theme.modal_surface_style())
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
                        .style(theme.modal_surface_style()),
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
                    .style(theme.modal_surface_style())
                    .block(
                        Block::default()
                            .title(if state.ascii {
                                " Confirm (Left/Right / y / n | Enter: submit) "
                            } else {
                                " Confirm (←/→ / y / n · Enter: submit) "
                            })
                            .borders(Borders::ALL)
                            .border_set(sym.border_set)
                            .border_style(Style::default().fg(theme.accent))
                            .style(theme.modal_surface_style()),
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
                    .style(theme.modal_surface_style())
                    .block(
                        Block::default()
                            .title(title)
                            .borders(Borders::ALL)
                            .border_set(sym.border_set)
                            .border_style(Style::default().fg(theme.accent))
                            .style(theme.modal_surface_style()),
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
                    .style(theme.modal_surface_style())
                    .wrap(Wrap { trim: false })
                    .block(
                        Block::default()
                            .title(format!(" Editor ({lang}) — Ctrl-S: submit "))
                            .borders(Borders::ALL)
                            .border_set(sym.border_set)
                            .border_style(Style::default().fg(theme.accent))
                            .style(theme.modal_surface_style()),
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
            .style(theme.modal_surface_style())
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
            Span::styled(
                if sym.ascii {
                    "State (Left/Right): "
                } else {
                    "State (←/→): "
                },
                st_style,
            ),
            Span::styled(
                format!("[{state_label}]"),
                st_style.add_modifier(Modifier::BOLD),
            ),
        ]))
        .style(theme.modal_surface_style()),
        chunks[0],
    );

    let nxt_style = field_style(active == ComposerField::Next, theme);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Next: ", nxt_style),
            Span::styled(next_input, Style::default().fg(theme.fg)),
        ]))
        .style(theme.modal_surface_style()),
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
            .style(theme.modal_surface_style())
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
                    .style(theme.modal_surface_style()),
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
            .style(theme.modal_surface_style())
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
            Span::styled(
                if sym.ascii {
                    "Kind (Left/Right): "
                } else {
                    "Kind (←/→): "
                },
                k_style,
            ),
            Span::styled(
                format!("[{kind_label}]"),
                k_style.add_modifier(Modifier::BOLD),
            ),
        ]))
        .style(theme.modal_surface_style()),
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
            .style(theme.modal_surface_style())
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(format!(" Decision; rationale ({count}/{MAX_MSG_CHARS}) "))
                    .borders(Borders::ALL)
                    .border_set(sym.border_set)
                    .border_style(msg_border)
                    .style(theme.modal_surface_style()),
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
            .style(theme.modal_surface_style())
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
