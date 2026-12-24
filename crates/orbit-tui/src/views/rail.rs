use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState};

use crate::app::{AppState, FocusPane, RailRow};
use crate::views::truncate_display;

pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    let inner_w = area.width.saturating_sub(2) as usize;
    let border_style = if state.focus == FocusPane::Rail {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let ro_tag = if state.readonly { " [RO]" } else { "" };
    let block = Block::default()
        .title(format!(" Orbit{ro_tag} "))
        .borders(Borders::ALL)
        .border_style(border_style);

    let rows = state.build_rail_rows();
    let (_, _, closed_list) = state.classified_tasks();
    let closed_count = closed_list.len();
    let claims_count = state.status.claims.len();

    let (arrow_open, arrow_closed, cursor_mark) = if state.ascii {
        ("v", ">", ">")
    } else {
        ("▼", "▶", "▸")
    };

    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            let is_cur = idx == state.rail_cursor && state.focus == FocusPane::Rail;
            match row {
                RailRow::SearchBar => {
                    let label = truncate_display(" Palette  [Ctrl-P]", inner_w, state.ascii);
                    ListItem::new(Line::from(Span::styled(
                        label,
                        Style::default().fg(Color::Cyan),
                    )))
                }
                RailRow::SectionHeader(title) => ListItem::new(Line::from(Span::styled(
                    truncate_display(&format!(" {arrow_open} {title}"), inner_w, state.ascii),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ))),
                RailRow::Task {
                    task_id,
                    needs_attention,
                    closed,
                } => {
                    let t = state.status.tasks.iter().find(|t| &t.task == task_id);
                    let badge = t.map(|t| short_state_badge(&t.state)).unwrap_or("[---]");
                    let pfx = if is_cur {
                        format!("{cursor_mark} ")
                    } else if state.selected_task.as_deref() == Some(task_id.as_str()) {
                        "* ".to_string()
                    } else {
                        "  ".to_string()
                    };
                    let text =
                        truncate_display(&format!("{pfx}{badge} {task_id}"), inner_w, state.ascii);
                    let color = if *closed {
                        Color::DarkGray
                    } else if *needs_attention {
                        Color::LightRed
                    } else {
                        Color::Green
                    };
                    let mut st = Style::default().fg(color);
                    if state.selected_task.as_deref() == Some(task_id.as_str()) {
                        st = st.add_modifier(Modifier::BOLD);
                    }
                    ListItem::new(Line::from(Span::styled(text, st)))
                }
                RailRow::TaskDoc {
                    task_id,
                    label,
                    doc,
                } => {
                    let active = state.selected_task.as_deref() == Some(task_id.as_str())
                        && &state.active_doc == doc;
                    let text = truncate_display(&format!("    {label}"), inner_w, state.ascii);
                    let st = if active {
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::DarkGray)
                    };
                    ListItem::new(Line::from(Span::styled(text, st)))
                }
                RailRow::ClosedToggle => {
                    let ic = if state.show_closed {
                        arrow_open
                    } else {
                        arrow_closed
                    };
                    let text = truncate_display(
                        &format!(" {ic} CLOSED ({closed_count}) [c]"),
                        inner_w,
                        state.ascii,
                    );
                    ListItem::new(Line::from(Span::styled(
                        text,
                        Style::default().fg(Color::DarkGray),
                    )))
                }
                RailRow::ClaimsToggle => {
                    let ic = if state.show_claims {
                        arrow_open
                    } else {
                        arrow_closed
                    };
                    let text = truncate_display(
                        &format!(" {ic} CLAIMS ({claims_count}) [C]"),
                        inner_w,
                        state.ascii,
                    );
                    ListItem::new(Line::from(Span::styled(
                        text,
                        Style::default().fg(Color::Cyan),
                    )))
                }
                RailRow::ClaimRow(ci) => {
                    if let Some(c) = state.status.claims.get(*ci) {
                        let stale_tag = if c.stale_hints.is_empty() {
                            ""
                        } else {
                            "[STALE?] "
                        };
                        let res = c.resources.join(",");
                        let text = truncate_display(
                            &format!("   {stale_tag}{} {res}", c.task),
                            inner_w,
                            state.ascii,
                        );
                        let color = if c.stale_hints.is_empty() {
                            Color::Gray
                        } else {
                            Color::Red
                        };
                        ListItem::new(Line::from(Span::styled(text, Style::default().fg(color))))
                    } else {
                        ListItem::new(Line::default())
                    }
                }
            }
        })
        .collect();

    let mut list_state = ListState::default();
    if !rows.is_empty() {
        list_state.select(Some(state.rail_cursor.min(rows.len() - 1)));
    }
    let list = List::new(items).block(block).highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );

    frame.render_stateful_widget(list, area, &mut list_state);
}

fn short_state_badge(state: &str) -> &'static str {
    match state.trim().to_ascii_lowercase().as_str() {
        "blocked" => "[BLK]",
        "review" => "[REV]",
        "running" => "[RUN]",
        "ready" => "[RDY]",
        "done" => "[DON]",
        "cancelled" => "[CAN]",
        "archived" => "[ARC]",
        _ => "[---]",
    }
}
