use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, BoardDocKind, FocusPane, RailRow};
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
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
    let has_scrollbar = rows.len() > inner.height as usize && ui.rail_scrollbar.is_some();
    let content_w = if has_scrollbar {
        inner_w.saturating_sub(1)
    } else {
        inner_w
    };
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
                    let left = format!(" {} Palette ", sym.arrow);
                    let hint = "(Ctrl-P)";
                    let avail = inner_w.saturating_sub(UnicodeWidthStr::width(left.as_str()));
                    let shown_hint = truncate_display(hint, avail, state.ascii);
                    ListItem::new(Line::from(vec![
                        Span::styled(left, Style::default().fg(theme.accent).bg(theme.panel_bg)),
                        Span::styled(
                            shown_hint,
                            Style::default().fg(theme.muted).bg(theme.panel_bg),
                        ),
                    ]))
                }
                RailRow::Spacer => ListItem::new(Line::default()),
                RailRow::SectionHeader(raw_title) => {
                    // Parse "ACTIVE (1)" -> left="ACTIVE", right="1" on subtle_bg band
                    let (title, count) = split_header_count(raw_title);
                    let display_title = if title.eq_ignore_ascii_case("ACTIVE") {
                        state.lang.section_active()
                    } else {
                        title.as_str()
                    };
                    section_band_item(
                        display_title,
                        &count,
                        inner_w,
                        theme,
                        false,
                        false,
                        state.ascii,
                    )
                }
                RailRow::Task {
                    task_id,
                    needs_attention,
                    closed,
                } => {
                    let t = state.status.tasks.iter().find(|t| &t.task == task_id);
                    let state_str = t.map(|t| t.state.as_str()).unwrap_or("ready");
                    let is_selected_task = state.selected_task.as_deref() == Some(task_id.as_str());
                    let task_live = state.task_live.get(task_id);
                    let task_working = !*closed
                        && (state_str == "running"
                            || task_live.is_some_and(|s| s.is_working())
                            || (is_selected_task && state.live_runtime.is_any_role_working()));
                    let icon = if task_working {
                        sym.working_spinner(state.anim_frame)
                    } else {
                        sym.state_icon(state_str)
                    };
                    let display_state = if task_working { "working" } else { state_str };
                    let expanded = !*closed && state.expanded_tasks.contains(task_id);
                    let fold_ic = if *closed {
                        " "
                    } else if expanded {
                        sym.fold_open
                    } else {
                        sym.fold_closed
                    };
                    let state_color = if *closed {
                        theme.muted
                    } else if task_working {
                        theme.accent
                    } else if *needs_attention {
                        theme.warning
                    } else {
                        theme.state_color(state_str)
                    };
                    let fold_color = if is_cur || is_selected_task {
                        theme.accent
                    } else {
                        theme.muted
                    };
                    let fold_prefix = format!(" {fold_ic} ");
                    let state_prefix = format!("{icon} ");
                    let sep = if state.ascii {
                        if inner_w < 22 { " " } else { " | " }
                    } else if inner_w < 22 {
                        " "
                    } else {
                        " · "
                    };
                    let state_suffix = format!("{sep}{display_state}");
                    let lead_w = UnicodeWidthStr::width(fold_prefix.as_str())
                        + UnicodeWidthStr::width(state_prefix.as_str());
                    let suffix_w = UnicodeWidthStr::width(state_suffix.as_str());
                    let name_budget = inner_w.saturating_sub(lead_w + suffix_w).max(1);
                    let name = truncate_display(task_id, name_budget, state.ascii);

                    let mut name_st =
                        Style::default().fg(if *closed { theme.muted } else { theme.fg });
                    if is_selected_task {
                        name_st = name_st.add_modifier(Modifier::BOLD);
                    }
                    let mut state_st = Style::default().fg(state_color);
                    if task_working {
                        state_st = state_st.add_modifier(Modifier::BOLD);
                    }
                    ListItem::new(Line::from(vec![
                        Span::styled(fold_prefix, Style::default().fg(fold_color)),
                        Span::styled(state_prefix, state_st),
                        Span::styled(name, name_st),
                        Span::styled(sep, Style::default().fg(theme.muted)),
                        Span::styled(display_state.to_string(), state_st),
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
                    let text =
                        truncate_display(&format!("   {mark} {label}"), inner_w, state.ascii);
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
                    let left = format!("   {ic} stages/");
                    let count_str = format!(" ({count})");
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            left,
                            Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(count_str, Style::default().fg(theme.muted)),
                    ]))
                }
                RailRow::TaskDirToggle {
                    dir_key,
                    label,
                    count,
                    depth,
                    ..
                } => {
                    let expanded = state.expanded_task_dirs.contains(dir_key);
                    let ic = if expanded {
                        sym.fold_open
                    } else {
                        sym.fold_closed
                    };
                    let indent = format!("   {}", "  ".repeat(*depth));
                    let count_str = format!(" ({count})");
                    let count_w = UnicodeWidthStr::width(count_str.as_str());
                    let left = truncate_display(
                        &format!("{indent}{ic} {label}"),
                        inner_w.saturating_sub(count_w).max(4),
                        state.ascii,
                    );
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            left,
                            Style::default()
                                .fg(theme.warning)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(count_str, Style::default().fg(theme.muted)),
                    ]))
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
                    let cached_badge = if is_stage_file {
                        state
                            .task_live
                            .get(task_id)
                            .and_then(|snap| snap.stage_badges.get(path))
                    } else {
                        None
                    };
                    let stage_done = cached_badge.is_some_and(|b| b.done);
                    let indent = format!("   {}", "  ".repeat(*depth));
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
                    // Right-aligned stage status column (ONLY on stage files, zero render-time I/O):
                    // unified semantic — finished stages show `done`, in-progress show `k/n` or state.
                    let raw_badge = cached_badge
                        .map(|b| b.display_badge(state.lang, *is_active_stage))
                        .unwrap_or_default();
                    let lead = format!("{indent}{mark} ");
                    let lead_w = UnicodeWidthStr::width(lead.as_str());
                    let right_ratio = if raw_badge.is_empty() {
                        String::new()
                    } else {
                        format!(" {raw_badge}")
                    };
                    let right_w = UnicodeWidthStr::width(right_ratio.as_str());
                    let lbl_budget = content_w.saturating_sub(lead_w + right_w).max(1);
                    let lbl = truncate_display(label, lbl_budget, state.ascii);
                    let pad = content_w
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
                                theme.accent
                            }),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                }
                RailRow::ClosedToggle => {
                    let count_str = closed_count.to_string();
                    section_band_item(
                        state.lang.section_closed(),
                        &count_str,
                        inner_w,
                        theme,
                        true,
                        !state.show_closed,
                        state.ascii,
                    )
                }
                RailRow::ClaimsToggle => {
                    let count_str = claims_count.to_string();
                    section_band_item(
                        state.lang.section_claims(),
                        &count_str,
                        inner_w,
                        theme,
                        true,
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
    collapsible: bool,
    collapsed: bool,
    ascii: bool,
) -> ListItem<'static> {
    let sym = SymbolSet::for_ascii(ascii);
    let bg = theme.subtle_bg;
    let lead = if collapsible {
        let ic = if collapsed {
            sym.fold_closed
        } else {
            sym.fold_open
        };
        format!(" {ic} {title}")
    } else {
        format!(" {title}")
    };
    let count_part = if count.is_empty() {
        String::new()
    } else {
        format!(" ({count})")
    };
    let used = UnicodeWidthStr::width(lead.as_str()) + UnicodeWidthStr::width(count_part.as_str());
    let pad = width.saturating_sub(used);

    let title_fg = if collapsed { theme.muted } else { theme.fg };
    ListItem::new(Line::from(vec![
        Span::styled(
            lead,
            Style::default()
                .fg(title_fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(count_part, Style::default().fg(theme.muted).bg(bg)),
        Span::styled(" ".repeat(pad), Style::default().bg(bg)),
    ]))
    .style(Style::default().bg(bg))
}
