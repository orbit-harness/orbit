use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, BoardDocKind, FocusPane, RailRow};
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
use crate::v5_adapter::{compute_stage_progress_for_path, stage_is_completed_for_path};
use crate::views::{render_pane_frame, render_scrollbar_track, truncate_display};

pub fn render(state: &AppState, frame: &mut Frame, area: Rect, ui: &UiLayout) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let focused = state.focus == FocusPane::Rail;

    let ro_tag = if state.readonly { " · readonly" } else { "" };
    let inner = render_pane_frame(state, frame, area, &format!("Orbit{ro_tag}"), focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let inner_w = inner.width as usize;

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
                    let left = format!(" {} Palette", sym.arrow);
                    let right = "Ctrl-P ";
                    let pad = inner_w.saturating_sub(
                        UnicodeWidthStr::width(left.as_str()) + UnicodeWidthStr::width(right),
                    );
                    ListItem::new(Line::from(vec![
                        Span::styled(left, Style::default().fg(theme.accent).bg(theme.panel_bg)),
                        Span::styled(" ".repeat(pad), theme.panel_style()),
                        Span::styled(right, Style::default().fg(theme.muted).bg(theme.panel_bg)),
                    ]))
                }
                RailRow::SectionHeader(raw_title) => {
                    // Parse "ACTIVE (1)" -> left="ACTIVE", right="1" on subtle_bg band
                    let (title, count) = split_header_count(raw_title);
                    section_band_item(&title, &count, inner_w, theme, false, state.ascii)
                }
                RailRow::Task {
                    task_id,
                    needs_attention,
                    closed,
                } => {
                    let t = state.status.tasks.iter().find(|t| &t.task == task_id);
                    let state_str = t.map(|t| t.state.as_str()).unwrap_or("ready");
                    let icon = sym.state_icon(state_str);
                    let is_selected_task = state.selected_task.as_deref() == Some(task_id.as_str());
                    let state_color = if *closed {
                        theme.muted
                    } else if *needs_attention {
                        theme.warning
                    } else {
                        theme.state_color(state_str)
                    };
                    let lead = if is_cur {
                        format!(" {}", sym.cursor)
                    } else {
                        format!(" {icon}")
                    };
                    let right_lbl = format!(" {state_str} ");
                    let right_w = UnicodeWidthStr::width(right_lbl.as_str());
                    let name_budget =
                        inner_w.saturating_sub(UnicodeWidthStr::width(lead.as_str()) + 1 + right_w);
                    let name = truncate_display(task_id, name_budget.max(4), state.ascii);
                    let used = UnicodeWidthStr::width(lead.as_str())
                        + 1
                        + UnicodeWidthStr::width(name.as_str())
                        + right_w;
                    let pad = inner_w.saturating_sub(used);

                    let mut name_st =
                        Style::default().fg(if *closed { theme.muted } else { theme.fg });
                    if is_selected_task {
                        name_st = name_st.add_modifier(Modifier::BOLD);
                    }
                    ListItem::new(Line::from(vec![
                        Span::styled(lead, Style::default().fg(state_color)),
                        Span::raw(" "),
                        Span::styled(name, name_st),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(right_lbl, Style::default().fg(state_color)),
                    ]))
                }
                RailRow::TaskDoc {
                    task_id,
                    label,
                    doc,
                } => {
                    let active = state.selected_task.as_deref() == Some(task_id.as_str())
                        && &state.active_doc == doc;
                    let mark = if active { sym.bullet } else { " " };
                    let text = truncate_display(&format!("  {mark} {label}"), inner_w, state.ascii);
                    let st = if active {
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.muted)
                    };
                    ListItem::new(Line::from(Span::styled(text, st)))
                }
                RailRow::StagesToggle { task_id, count } => {
                    let expanded = state.expanded_stages.contains(task_id);
                    let ic = if expanded {
                        sym.fold_open
                    } else {
                        sym.fold_closed
                    };
                    let left = format!("  {ic} stages/");
                    let right = format!("{count} ");
                    let pad = inner_w.saturating_sub(
                        UnicodeWidthStr::width(left.as_str())
                            + UnicodeWidthStr::width(right.as_str()),
                    );
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            left,
                            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(right, Style::default().fg(theme.muted)),
                    ]))
                }
                RailRow::TaskDirToggle {
                    dir_key,
                    label,
                    depth,
                    ..
                } => {
                    let expanded = state.expanded_task_dirs.contains(dir_key);
                    let ic = if expanded {
                        sym.fold_open
                    } else {
                        sym.fold_closed
                    };
                    let indent = "  ".repeat(depth + 1);
                    let text =
                        truncate_display(&format!("{indent}{ic} {label}"), inner_w, state.ascii);
                    ListItem::new(Line::from(Span::styled(
                        text,
                        Style::default()
                            .fg(theme.warning)
                            .add_modifier(Modifier::BOLD),
                    )))
                }
                RailRow::TaskSubFile {
                    task_id,
                    path,
                    label,
                    depth,
                    is_active_stage,
                } => {
                    let active = state.selected_task.as_deref() == Some(task_id.as_str())
                        && matches!(
                            &state.active_doc,
                            BoardDocKind::Stage(p) | BoardDocKind::File(p) if p == path
                        );
                    let is_stage_file = path
                        .parent()
                        .and_then(|p| p.file_name())
                        .is_some_and(|n| n == "stages");
                    let stage_stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let v5_for_task = state
                        .selected_v5_task
                        .as_ref()
                        .filter(|v5| v5.task_id == *task_id);
                    let stage_prog = if is_stage_file {
                        v5_for_task.and_then(|v5| {
                            compute_stage_progress_for_path(v5, Some(path), &stage_stem)
                        })
                    } else {
                        None
                    };
                    let stage_done = is_stage_file
                        && v5_for_task.is_some_and(|v5| {
                            stage_is_completed_for_path(v5, Some(path), &stage_stem)
                        });
                    let indent = "  ".repeat(depth + 1);
                    let (mark, mark_color) = if *is_active_stage {
                        (
                            if stage_done { sym.done } else { sym.dot_on },
                            if active {
                                theme.accent
                            } else if stage_done {
                                theme.success
                            } else {
                                theme.accent
                            },
                        )
                    } else if stage_done {
                        (sym.done, theme.success)
                    } else if active {
                        (sym.dot_on, theme.accent)
                    } else {
                        (" ", theme.muted)
                    };
                    let right_ratio = if let Some(p) = stage_prog.as_ref() {
                        format!(" {} ", p.short_ratio())
                    } else if is_stage_file && stage_done {
                        " done ".to_string()
                    } else if is_stage_file && *is_active_stage {
                        v5_for_task
                            .map(|v5| format!(" {} ", v5.state.as_str()))
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let right_w = UnicodeWidthStr::width(right_ratio.as_str());
                    let lead = format!("{indent}{mark} ");
                    let lead_w = UnicodeWidthStr::width(lead.as_str());
                    let lbl_budget = inner_w.saturating_sub(lead_w + right_w).max(4);
                    let lbl = truncate_display(label, lbl_budget, state.ascii);
                    let pad = inner_w
                        .saturating_sub(lead_w + UnicodeWidthStr::width(lbl.as_str()) + right_w);
                    let st = if active {
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD)
                    } else if *is_active_stage {
                        Style::default().fg(theme.fg).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.muted)
                    };
                    let mut spans = vec![
                        Span::styled(lead, Style::default().fg(mark_color)),
                        Span::styled(lbl, st),
                    ];
                    if !right_ratio.is_empty() {
                        spans.push(Span::raw(" ".repeat(pad)));
                        spans.push(Span::styled(
                            right_ratio,
                            Style::default().fg(if stage_done {
                                theme.success
                            } else {
                                theme.muted
                            }),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                }
                RailRow::ClosedToggle => {
                    let count_str = closed_count.to_string();
                    section_band_item(
                        "CLOSED",
                        &count_str,
                        inner_w,
                        theme,
                        !state.show_closed,
                        state.ascii,
                    )
                }
                RailRow::ClaimsToggle => {
                    let count_str = claims_count.to_string();
                    section_band_item(
                        "CLAIMS",
                        &count_str,
                        inner_w,
                        theme,
                        !state.show_claims,
                        state.ascii,
                    )
                }
                RailRow::ClaimRow(ci) => {
                    if let Some(c) = state.status.claims.get(*ci) {
                        let stale_tag = if c.stale_hints.is_empty() {
                            ""
                        } else {
                            "stale "
                        };
                        let res = c.resources.join(",");
                        let text = truncate_display(
                            &format!("  {stale_tag}{} {res}", c.task),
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
        .style(theme.panel_style())
        .highlight_style(theme.selected_row_style());

    frame.render_stateful_widget(list, inner, &mut list_state);

    if let Some(hit) = ui.rail_scrollbar {
        render_scrollbar_track(
            frame,
            hit.track,
            state,
            rows.len(),
            inner.height as usize,
            state.rail_cursor.saturating_sub(inner.height as usize / 2),
            focused,
        );
    }
}

fn split_header_count(raw: &str) -> (String, String) {
    if let Some((left, rest)) = raw.rsplit_once('(')
        && let Some(num) = rest.strip_suffix(')')
    {
        return (left.trim().to_string(), num.trim().to_string());
    }
    (raw.trim().to_string(), String::new())
}

fn section_band_item(
    title: &str,
    count: &str,
    width: usize,
    theme: &crate::theme::Theme,
    collapsed: bool,
    ascii: bool,
) -> ListItem<'static> {
    let sym = SymbolSet::for_ascii(ascii);
    let bg = theme.subtle_bg;
    let lead = if collapsed {
        format!(" {} {title}", sym.fold_closed)
    } else {
        format!(" {title}")
    };
    let right = if count.is_empty() {
        String::new()
    } else {
        format!("{count} ")
    };
    let left_w = UnicodeWidthStr::width(lead.as_str());
    let right_w = UnicodeWidthStr::width(right.as_str());
    let pad = width.saturating_sub(left_w + right_w);

    let title_fg = if collapsed { theme.muted } else { theme.fg };
    ListItem::new(Line::from(vec![
        Span::styled(
            lead,
            Style::default()
                .fg(title_fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ".repeat(pad), Style::default().bg(bg)),
        Span::styled(right, Style::default().fg(theme.muted).bg(bg)),
    ]))
    .style(Style::default().bg(bg))
}
