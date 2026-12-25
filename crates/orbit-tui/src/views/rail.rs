use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState};

use crate::app::{AppState, FocusPane, RailRow};
use crate::symbols::SymbolSet;
use crate::views::{themed_pane_block, truncate_display};

pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let inner_w = area.width.saturating_sub(2) as usize;
    let focused = state.focus == FocusPane::Rail;

    let ro_tag = if state.readonly { " [RO]" } else { "" };
    let block = themed_pane_block(state, format!(" Orbit{ro_tag} "), focused);

    let rows = state.build_rail_rows();
    let (_, _, closed_list) = state.classified_tasks();
    let closed_count = closed_list.len();
    let claims_count = state.status.claims.len();

    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            let is_cur = idx == state.rail_cursor && focused;
            match row {
                RailRow::SearchBar => {
                    let label = truncate_display(
                        &format!(" {} Palette  [Ctrl-P]", sym.arrow),
                        inner_w,
                        state.ascii,
                    );
                    ListItem::new(Line::from(Span::styled(
                        label,
                        Style::default().fg(theme.accent),
                    )))
                }
                RailRow::SectionHeader(title) => ListItem::new(Line::from(Span::styled(
                    truncate_display(&format!(" {} {title}", sym.fold_open), inner_w, state.ascii),
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                ))),
                RailRow::Task {
                    task_id,
                    needs_attention,
                    closed,
                } => {
                    let t = state.status.tasks.iter().find(|t| &t.task == task_id);
                    let badge = t.map(|t| short_state_badge(&t.state)).unwrap_or("[---]");
                    let icon = t.map(|t| sym.state_icon(&t.state)).unwrap_or(sym.idle);
                    let is_selected_task = state.selected_task.as_deref() == Some(task_id.as_str());
                    let pfx = if is_cur {
                        format!("{} ", sym.cursor)
                    } else if is_selected_task {
                        format!("{icon} ")
                    } else {
                        "  ".to_string()
                    };
                    let text =
                        truncate_display(&format!("{pfx}{badge} {task_id}"), inner_w, state.ascii);
                    let color = if *closed {
                        theme.muted
                    } else if *needs_attention {
                        theme.error
                    } else {
                        theme.success
                    };
                    let mut st = Style::default().fg(color);
                    if is_selected_task {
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
                    let mark = if active { sym.bullet } else { " " };
                    let text =
                        truncate_display(&format!("   {mark} {label}"), inner_w, state.ascii);
                    let st = if active {
                        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.muted)
                    };
                    ListItem::new(Line::from(Span::styled(text, st)))
                }
                RailRow::ClosedToggle => {
                    let ic = if state.show_closed {
                        sym.fold_open
                    } else {
                        sym.fold_closed
                    };
                    let text = truncate_display(
                        &format!(" {ic} CLOSED ({closed_count}) [c]"),
                        inner_w,
                        state.ascii,
                    );
                    ListItem::new(Line::from(Span::styled(
                        text,
                        Style::default().fg(theme.muted),
                    )))
                }
                RailRow::ClaimsToggle => {
                    let ic = if state.show_claims {
                        sym.fold_open
                    } else {
                        sym.fold_closed
                    };
                    let text = truncate_display(
                        &format!(" {ic} CLAIMS ({claims_count}) [C]"),
                        inner_w,
                        state.ascii,
                    );
                    ListItem::new(Line::from(Span::styled(
                        text,
                        Style::default().fg(theme.info),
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
                            theme.fg
                        } else {
                            theme.error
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
    let list = List::new(items)
        .block(block)
        .highlight_style(theme.selected_row_style());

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
