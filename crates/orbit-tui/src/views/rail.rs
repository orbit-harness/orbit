use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, BoardDocKind, FocusPane, RailRow};
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
use crate::views::shell::{render_sidebar_frame, selection_bar_span};
use crate::views::{render_scrollbar_track, truncate_display};

pub fn render(state: &AppState, frame: &mut Frame, area: Rect, ui: &UiLayout) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let focused = state.focus == FocusPane::Rail;

    let right_hint = if state.readonly {
        "readonly"
    } else {
        "[n] new"
    };
    let inner = render_sidebar_frame(state, frame, area, "Tasks", right_hint, focused);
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
            let is_cursor = idx == state.rail_cursor;
            let row_bg = if is_cursor {
                theme.surface_2
            } else {
                theme.surface_1
            };
            match row {
                RailRow::Spacer => ListItem::new(Line::default()),
                RailRow::SectionHeader(raw_title) => {
                    let (title, count) = split_header_count(raw_title);
                    let display_title = if title.eq_ignore_ascii_case("ACTIVE") {
                        state.lang.section_active()
                    } else {
                        title.as_str()
                    };
                    section_band_item(
                        display_title,
                        &count,
                        content_w,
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
                    let runtime = task_live
                        .map(|s| &s.runtime)
                        .or_else(|| is_selected_task.then_some(&state.live_runtime))
                        .filter(|_| !*closed);
                    let attention = runtime.and_then(|rt| rt.attention());
                    let task_waiting_user = runtime.is_some_and(|rt| rt.needs_review());
                    let task_working =
                        !task_waiting_user && runtime.is_some_and(|rt| rt.is_any_role_working());
                    let has_deferred = runtime.is_some_and(|rt| !rt.deferred_wakes.is_empty());
                    let display_state = if task_waiting_user {
                        "review"
                    } else if task_working {
                        "working"
                    } else if let Some(a) = attention {
                        a.label()
                    } else {
                        state_str
                    };
                    let icon = if task_working {
                        sym.working_spinner(state.anim_frame)
                    } else if has_deferred {
                        sym.deferred
                    } else if *closed {
                        sym.idle_dot
                    } else {
                        sym.state_icon(display_state)
                    };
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
                    } else if task_waiting_user || has_deferred {
                        theme.warning
                    } else if task_working {
                        theme.accent
                    } else if let Some(a) = attention {
                        theme.state_color(a.label())
                    } else if *needs_attention {
                        theme.warning
                    } else {
                        theme.state_color(state_str)
                    };

                    let next_role = state
                        .v5_task(task_id)
                        .map(|v5| short_next_role(&v5.next))
                        .or_else(|| t.map(|ts| short_next_role(&ts.next)))
                        .unwrap_or_default();
                    let right_meta = if *closed {
                        format!(" {state_str}")
                    } else if task_working {
                        " working".to_string()
                    } else if task_waiting_user {
                        " review".to_string()
                    } else if !next_role.is_empty() {
                        format!(" {next_role}")
                    } else {
                        format!(" {display_state}")
                    };
                    let bar_color = if !next_role.is_empty() {
                        theme.role_color(&next_role)
                    } else {
                        theme.accent
                    };
                    let highlighted = is_cursor || is_selected_task;
                    let item_bg = if is_cursor {
                        theme.surface_2
                    } else {
                        theme.surface_1
                    };
                    let bar = selection_bar_span(highlighted, bar_color, item_bg, state.ascii);
                    let fold_prefix = format!("{fold_ic} ");
                    let state_prefix = format!("{icon} ");
                    let lead_w = 1
                        + UnicodeWidthStr::width(fold_prefix.as_str())
                        + UnicodeWidthStr::width(state_prefix.as_str());
                    let right_w = UnicodeWidthStr::width(right_meta.as_str());
                    let name_budget = content_w.saturating_sub(lead_w + right_w).max(1);
                    let name = truncate_display(task_id, name_budget, state.ascii);
                    let name_w = UnicodeWidthStr::width(name.as_str());
                    let pad = content_w.saturating_sub(lead_w + name_w + right_w);

                    let name_st = if *closed {
                        Style::default().fg(theme.muted).bg(item_bg)
                    } else if is_selected_task || is_cursor {
                        Style::default()
                            .fg(theme.selected_fg)
                            .bg(item_bg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.fg).bg(item_bg)
                    };
                    let mut state_st = Style::default().fg(state_color).bg(item_bg);
                    if task_working || task_waiting_user {
                        state_st = state_st.add_modifier(Modifier::BOLD);
                    }
                    let right_st = if task_working || task_waiting_user {
                        state_st
                    } else if !next_role.is_empty() && !*closed {
                        Style::default().fg(theme.muted).bg(item_bg)
                    } else {
                        Style::default().fg(state_color).bg(item_bg)
                    };
                    let mut spans = vec![
                        bar,
                        Span::styled(
                            fold_prefix,
                            Style::default()
                                .fg(if highlighted {
                                    theme.accent
                                } else {
                                    theme.muted
                                })
                                .bg(item_bg),
                        ),
                        Span::styled(state_prefix, state_st),
                        Span::styled(name, name_st),
                    ];
                    if pad > 0 {
                        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(item_bg)));
                    }
                    spans.push(Span::styled(right_meta, right_st));
                    ListItem::new(Line::from(spans)).style(Style::default().bg(item_bg))
                }
                RailRow::TaskDoc {
                    task_id,
                    label,
                    doc,
                } => {
                    let active = state.selected_task.as_deref() == Some(task_id.as_str())
                        && &state.active_doc == doc;
                    let bar =
                        selection_bar_span(active || is_cursor, theme.accent, row_bg, state.ascii);
                    let mark = if active { sym.bullet } else { " " };
                    let text = truncate_display(
                        &format!("  {mark} {label}"),
                        content_w.saturating_sub(1),
                        state.ascii,
                    );
                    let st = if active {
                        Style::default()
                            .fg(theme.accent)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.muted).bg(row_bg)
                    };
                    ListItem::new(Line::from(vec![bar, Span::styled(text, st)]))
                        .style(Style::default().bg(row_bg))
                }
                RailRow::StagesToggle { task_id, count } => {
                    let expanded = state.expanded_stages.contains(task_id);
                    let ic = if expanded {
                        sym.fold_open
                    } else {
                        sym.fold_closed
                    };
                    let bar = selection_bar_span(is_cursor, theme.accent, row_bg, state.ascii);
                    let left = format!("  {ic} stages/");
                    let count_str = format!(" ({count})");
                    ListItem::new(Line::from(vec![
                        bar,
                        Span::styled(left, Style::default().fg(theme.muted).bg(row_bg)),
                        Span::styled(count_str, Style::default().fg(theme.muted).bg(row_bg)),
                    ]))
                    .style(Style::default().bg(row_bg))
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
                    let bar = selection_bar_span(is_cursor, theme.accent, row_bg, state.ascii);
                    let indent = format!("  {}", "  ".repeat(*depth));
                    let count_str = format!(" ({count})");
                    let count_w = UnicodeWidthStr::width(count_str.as_str());
                    let left = truncate_display(
                        &format!("{indent}{ic} {label}"),
                        content_w.saturating_sub(count_w + 1).max(4),
                        state.ascii,
                    );
                    ListItem::new(Line::from(vec![
                        bar,
                        Span::styled(left, Style::default().fg(theme.muted).bg(row_bg)),
                        Span::styled(count_str, Style::default().fg(theme.muted).bg(row_bg)),
                    ]))
                    .style(Style::default().bg(row_bg))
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
                    let bar =
                        selection_bar_span(active || is_cursor, theme.accent, row_bg, state.ascii);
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
                    let indent = format!(" {}", " ".repeat(*depth));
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
                    let raw_badge = cached_badge
                        .map(|b| b.display_badge(state.lang, *is_active_stage))
                        .unwrap_or_default();
                    let lead = format!("{indent}{mark} ");
                    let lead_w = 1 + UnicodeWidthStr::width(lead.as_str());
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
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD)
                    } else if *is_active_stage {
                        Style::default()
                            .fg(theme.fg)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.muted).bg(row_bg)
                    };
                    let mut spans = vec![
                        bar,
                        Span::styled(lead, Style::default().fg(mark_color).bg(row_bg)),
                        Span::styled(lbl, st),
                    ];
                    if !right_ratio.is_empty() {
                        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
                        spans.push(Span::styled(
                            right_ratio,
                            Style::default()
                                .fg(if stage_done {
                                    theme.success
                                } else {
                                    theme.accent
                                })
                                .bg(row_bg),
                        ));
                    }
                    ListItem::new(Line::from(spans)).style(Style::default().bg(row_bg))
                }
                RailRow::ClosedToggle => {
                    let count_str = closed_count.to_string();
                    section_band_item(
                        state.lang.section_closed(),
                        &count_str,
                        content_w,
                        theme,
                        true,
                        !state.show_closed,
                        state.ascii,
                    )
                }
                RailRow::WorktreesToggle => {
                    let count_str = state.worktrees.len().to_string();
                    section_band_item(
                        state.lang.section_worktrees(),
                        &count_str,
                        content_w,
                        theme,
                        true,
                        !state.show_worktrees,
                        state.ascii,
                    )
                }
                RailRow::WorktreeRow(wi) => {
                    if let Some(wt) = state.worktrees.get(*wi) {
                        let bar = selection_bar_span(is_cursor, theme.accent, row_bg, state.ascii);
                        let br = wt.branch.as_deref().unwrap_or(if wt.detached {
                            "detached"
                        } else {
                            wt.display_name.as_str()
                        });
                        let shared = wt.active_tasks.len() >= 2;
                        let prefix = if shared {
                            if state.ascii { " ! " } else { " ⚠ " }
                        } else if state.ascii {
                            " @ "
                        } else {
                            " ⎇ "
                        };
                        let count_str = wt.active_tasks.len().to_string();
                        let count_w = UnicodeWidthStr::width(count_str.as_str());
                        let left_budget = content_w.saturating_sub(count_w + 2).max(1);
                        let left_txt =
                            truncate_display(&format!("{prefix}{br}"), left_budget, state.ascii);
                        let left_w = UnicodeWidthStr::width(left_txt.as_str());
                        let pad = content_w.saturating_sub(1 + left_w + count_w).max(1);

                        let (color, bold) = if shared {
                            (theme.warning, true)
                        } else if !wt.is_main && !wt.active_tasks.is_empty() {
                            (theme.success, true)
                        } else if !wt.active_tasks.is_empty() {
                            (theme.fg, false)
                        } else {
                            (theme.muted, false)
                        };
                        let mut br_style = Style::default().fg(color).bg(row_bg);
                        if bold {
                            br_style = br_style.add_modifier(Modifier::BOLD);
                        }
                        let count_style = if shared {
                            Style::default()
                                .fg(theme.warning)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(theme.muted).bg(row_bg)
                        };
                        ListItem::new(Line::from(vec![
                            bar,
                            Span::styled(left_txt, br_style),
                            Span::styled(" ".repeat(pad), Style::default().bg(row_bg)),
                            Span::styled(count_str, count_style),
                        ]))
                        .style(Style::default().bg(row_bg))
                    } else {
                        ListItem::new(Line::default())
                    }
                }
                RailRow::WorktreeTaskRow { wt_idx: _, task_id } => {
                    let is_active_task = state.selected_task.as_deref() == Some(task_id.as_str());
                    let bar = selection_bar_span(
                        is_active_task || is_cursor,
                        theme.accent,
                        row_bg,
                        state.ascii,
                    );
                    let text = truncate_display(
                        &format!("   {task_id}"),
                        content_w.saturating_sub(1),
                        state.ascii,
                    );
                    let style = if is_active_task {
                        Style::default()
                            .fg(theme.accent)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.fg).bg(row_bg)
                    };
                    ListItem::new(Line::from(vec![bar, Span::styled(text, style)]))
                        .style(Style::default().bg(row_bg))
                }
                RailRow::ClaimsToggle => {
                    let count_str = claims_count.to_string();
                    section_band_item(
                        state.lang.section_claims(),
                        &count_str,
                        content_w,
                        theme,
                        true,
                        !state.show_claims,
                        state.ascii,
                    )
                }
                RailRow::ClaimRow(ci) => {
                    if let Some(c) = state.status.claims.get(*ci) {
                        let bar = selection_bar_span(is_cursor, theme.accent, row_bg, state.ascii);
                        let stale_tag = if c.stale_hints.is_empty() {
                            ""
                        } else {
                            "stale "
                        };
                        let res = c.resources.join(",");
                        let text = truncate_display(
                            &format!(" {stale_tag}{} {res}", c.task),
                            content_w.saturating_sub(1),
                            state.ascii,
                        );
                        let color = if c.stale_hints.is_empty() {
                            theme.fg
                        } else {
                            theme.error
                        };
                        ListItem::new(Line::from(vec![
                            bar,
                            Span::styled(text, Style::default().fg(color).bg(row_bg)),
                        ]))
                        .style(Style::default().bg(row_bg))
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
        .style(theme.surface_1_style())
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

fn short_next_role(next: &str) -> String {
    let tok = next
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '[' | ']'));
    let base = tok.split(['/', '@', '—', '–']).next().unwrap_or(tok).trim();
    if matches!(
        base.to_ascii_lowercase().as_str(),
        "planner" | "executor" | "reviewer" | "tracker" | "solo" | "human"
    ) {
        base.to_ascii_lowercase()
    } else {
        String::new()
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
    let bg = theme.surface_1;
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

    let title_fg = theme.muted;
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
