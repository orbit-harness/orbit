use orbit_core::v4::{is_protected_path, resolve_workspace};
use orbit_core::v5::dag::unresolved_blockers_for_slice;
use orbit_core::v5::schema::{ExecutionMode, LivenessState, TaskStateV5};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, FocusPane, SearchPane, ViewMode};
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::v5_adapter::RoleActivity;
use crate::views::{
    apply_search_highlight_line, render_pane_frame, render_scrollbar_track, render_search_bar,
    section_header_line,
};

pub fn render(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    match state.active_mode {
        ViewMode::Board => {
            render_board_view(state, frame, ui);
        }
        ViewMode::Files => {
            crate::views::files::render(state, frame, ui);
        }
        ViewMode::Diff => {
            crate::views::diff::render_layout(state, frame, ui);
        }
    }
}

fn render_board_view(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let focused = state.focus == FocusPane::Main;
    let header_title = build_context_title(state, ui);
    let _inner = render_pane_frame(state, frame, ui.main_area, &header_title, focused);

    if let Some(tab_area) = ui.doc_tab_bar {
        render_doc_tab_bar(state, frame, tab_area);
    }

    if let Some(cards_area) = ui.cards_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_pending_cards_strip(state, v5, frame, cards_area);
    }

    if let Some(seats_area) = ui.seats_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_role_roster_strip(state, v5, frame, seats_area);
    }

    if let Some(slices_area) = ui.slices_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_slices_strip(state, v5, frame, slices_area);
    }

    render_document_body(state, frame, ui);
}

fn build_context_title(state: &AppState, ui: &UiLayout) -> String {
    let Some(t) = state.selected_task_summary() else {
        return "Board · no task selected".to_string();
    };
    let sym = SymbolSet::for_ascii(state.ascii);
    let sep = if state.ascii { " | " } else { " · " };
    let ws = resolve_workspace(&state.root, &t.workspace);
    let protected = state
        .doc_path
        .as_ref()
        .is_some_and(|p| is_protected_path(&state.root, p));
    let edit_tag = if state.readonly {
        "READONLY"
    } else if protected {
        "protected"
    } else {
        "e: edit"
    };
    let storage_tag = if state.selected_v5_task.is_some() || state.v5_active {
        "v5"
    } else {
        "v4"
    };
    let icon = sym.state_icon(&t.state);
    let pos_tag = board_scroll_badge(state, ui);

    format!(
        "{}  {icon} {}{sep}{storage_tag}{sep}stage={}{sep}{edit_tag}{sep}{pos_tag}{sep}{}",
        t.task,
        t.state,
        t.stage,
        short_path(&ws.path)
    )
}

fn board_scroll_badge(state: &AppState, ui: &UiLayout) -> String {
    let total = state.board_total_lines(ui.board_body.width);
    let viewport = ui.board_body.height as usize;
    if total <= viewport || viewport == 0 {
        return "All".to_string();
    }
    let max_scroll = total.saturating_sub(viewport);
    let cur = (state.main_scroll as usize).min(max_scroll);
    if cur == 0 {
        "Top".to_string()
    } else if cur >= max_scroll {
        "Bot".to_string()
    } else {
        let pct = (cur * 100) / max_scroll.max(1);
        format!("{pct}%")
    }
}

fn render_doc_tab_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let bg = theme.subtle_bg;
    let mut spans: Vec<Span> = vec![Span::styled(" ", Style::default().bg(bg))];

    let docs = state.selected_task_docs();
    if docs.is_empty() {
        let doc_title = state
            .doc_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Board".to_string());
        spans.push(Span::styled(
            format!(" {doc_title} "),
            Style::default()
                .fg(theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        let mut active_in_tabs = false;
        for (label, doc_kind) in &docs {
            let active = &state.active_doc == doc_kind;
            if active {
                active_in_tabs = true;
            }
            let st = if active {
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted).bg(bg)
            };
            spans.push(Span::styled(format!(" {label} "), st));
            spans.push(Span::styled(" ", Style::default().bg(bg)));
        }
        // If user opened an older stage or asset from the rail, show its filename as active pill!
        if !active_in_tabs
            && let Some(name) = state
                .doc_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
        {
            spans.push(Span::styled(
                format!(" {name} "),
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }

    // Right side: live orbitd + execution mode indicator (single source of truth!)
    let mut right_spans: Vec<Span> = Vec::new();
    if let Some(v5) = state.selected_v5_task.as_ref() {
        let sep = if state.ascii { " | " } else { " · " };
        match v5.execution_mode {
            ExecutionMode::AlwaysOn => {
                let (d_icon, d_lbl, d_col) = if state.live_runtime.daemon_running {
                    (sym.running, "orbitd", theme.success)
                } else {
                    (sym.blocked, "orbitd stopped", theme.warning)
                };
                right_spans.push(Span::styled(
                    format!("{d_icon} {d_lbl}"),
                    Style::default().fg(d_col).bg(bg),
                ));
                right_spans.push(Span::styled(sep, Style::default().fg(theme.muted).bg(bg)));
                right_spans.push(Span::styled(
                    format!("always-on {}/{}", v5.hop_count, v5.max_hops),
                    Style::default()
                        .fg(theme.success)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            ExecutionMode::Manual => {
                right_spans.push(Span::styled(
                    "manual",
                    Style::default().fg(theme.muted).bg(bg),
                ));
            }
        }
        let (trust_lbl, trust_col) = if state.repo_trusted {
            ("trusted", theme.success)
        } else {
            ("untrusted", theme.warning)
        };
        right_spans.push(Span::styled(sep, Style::default().fg(theme.muted).bg(bg)));
        right_spans.push(Span::styled(
            format!("{trust_lbl} "),
            Style::default().fg(trust_col).bg(bg),
        ));
    } else {
        let wrap_lbl = if state.wrap_lines {
            "wrap:on "
        } else {
            "wrap:off "
        };
        right_spans.push(Span::styled(
            wrap_lbl,
            Style::default().fg(theme.muted).bg(bg),
        ));
    }

    let left_w: usize = spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let right_w: usize = right_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let pad = (area.width as usize).saturating_sub(left_w + right_w);
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
    }
    if left_w + right_w <= area.width as usize {
        spans.extend(right_spans);
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
        area,
    );
}

fn render_pending_cards_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let pending_cards = v5.pending_cards();
    let header = section_header_line(
        state,
        &format!(
            "{} Pending Decision Cards ({})",
            sym.blocked,
            pending_cards.len()
        ),
        "a answer",
        area.width as usize,
        true,
    );

    let mut lines = Vec::with_capacity(1 + pending_cards.len().min(4));
    lines.push(header);
    for c in pending_cards.iter().take(4) {
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {} {}  ", sym.blocked, c.kind.kind_name()),
                Style::default()
                    .fg(theme.warning)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}: ", c.title),
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                c.prompt.as_str(),
                Style::default().fg(theme.fg).bg(theme.panel_bg),
            ),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).style(theme.panel_style()), area);
}

fn render_role_roster_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let bg = theme.panel_bg;

    let header = section_header_line(
        state,
        "Role Seat Roster",
        "M mode · W wake · U unbind",
        area.width as usize,
        false,
    );

    let roles = state.displayed_roster_roles();
    let mut lines = Vec::with_capacity(1 + roles.len() + 1);
    lines.push(header);

    for role in roles {
        let live_rec = state.selected_task_sessions.iter().find(|s| s.role == role);
        let seat_fb = v5.seats.get(role);
        let activity = state
            .live_runtime
            .role_activity
            .get(role)
            .copied()
            .unwrap_or_else(|| {
                let liv = live_rec
                    .map(|r| r.liveness)
                    .or_else(|| seat_fb.map(|s| s.liveness));
                match liv {
                    Some(LivenessState::Live) => RoleActivity::Idle,
                    Some(LivenessState::Unverifiable) => RoleActivity::Unverifiable,
                    Some(LivenessState::Exited) => RoleActivity::Exited,
                    None => RoleActivity::Unbound,
                }
            });

        let (session_lbl, transport_lbl) = if let Some(rec) = live_rec {
            let handle = rec
                .handle
                .as_deref()
                .map(|h| format!(" {h}"))
                .unwrap_or_default();
            (
                rec.session_id.clone(),
                format!("{}{handle}", rec.transport.as_str()),
            )
        } else if let Some(seat) = seat_fb {
            (
                seat.session_id.clone(),
                seat.transport.clone().unwrap_or_default(),
            )
        } else {
            ("-".to_string(), "unbound".to_string())
        };

        let status_lbl = activity.label();
        let icon = sym.state_icon(status_lbl);
        let color = theme.state_color(status_lbl);

        lines.push(Line::from(vec![
            Span::styled(
                format!("  {role:<10} "),
                Style::default().fg(theme.muted).bg(bg),
            ),
            Span::styled(
                format!("{icon} {status_lbl:<8} "),
                Style::default()
                    .fg(color)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{session_lbl:<18} "),
                Style::default().fg(theme.fg).bg(bg),
            ),
            Span::styled(transport_lbl, Style::default().fg(theme.muted).bg(bg)),
        ]));
    }
    lines.push(Line::styled("", theme.panel_style()));

    frame.render_widget(Paragraph::new(lines).style(theme.panel_style()), area);
}

fn render_slices_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let bg = theme.panel_bg;

    let total = v5.slices.len();
    let done_count = v5
        .slices
        .iter()
        .filter(|s| s.state.as_str() == "done")
        .count();
    let active_count = total.saturating_sub(done_count);

    let hint = if state.show_all_slices {
        format!("{active_count} active · {done_count} done · z active")
    } else if done_count > 0 {
        format!("{active_count} active · {done_count} done · z all")
    } else {
        format!("{total} total")
    };

    let header = section_header_line(
        state,
        &format!("Active Slices ({total})"),
        &hint,
        area.width as usize,
        false,
    );

    let visible: Vec<_> = if state.show_all_slices {
        v5.slices.iter().collect()
    } else {
        v5.slices
            .iter()
            .filter(|s| s.state.as_str() != "done")
            .collect()
    };

    let mut lines = Vec::with_capacity(1 + visible.len().min(4) + 1);
    lines.push(header);

    for s in visible.iter().take(4) {
        let blockers = unresolved_blockers_for_slice(v5, s);
        let blocker_txt = if blockers.is_empty() {
            String::new()
        } else {
            format!("  blocked by {}", blockers.join(", "))
        };
        let outcome_txt = s
            .outcome
            .map(|o| format!("  {}", o.as_str()))
            .unwrap_or_default();
        let owner = s.owner.as_deref().unwrap_or("-");
        let st_str = s.state.as_str();
        let icon = sym.state_icon(st_str);
        let st_color = theme.state_color(st_str);
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {icon} {st_str:<8} "),
                Style::default()
                    .fg(st_color)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{} ", s.slice_id),
                Style::default()
                    .fg(theme.fg)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("att#{}  owner={owner}", s.attempt_id),
                Style::default().fg(theme.muted).bg(bg),
            ),
            Span::styled(outcome_txt, Style::default().fg(theme.success).bg(bg)),
            Span::styled(blocker_txt, Style::default().fg(theme.error).bg(bg)),
        ]));
    }
    lines.push(Line::styled("", theme.panel_style()));

    frame.render_widget(Paragraph::new(lines).style(theme.panel_style()), area);
}

fn render_document_body(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let area = ui.board_body;
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = &state.theme;
    let search_active = state.search.open && state.search.pane == Some(SearchPane::Board);
    let (content_area, search_area) = if search_active && area.height > 1 {
        (
            Rect::new(area.x, area.y, area.width, area.height - 1),
            Some(Rect::new(area.x, area.bottom() - 1, area.width, 1)),
        )
    } else {
        (area, None)
    };
    let mut rendered = state.render_document(content_area.width);
    if let Some(q) = state.search_query_for(SearchPane::Board) {
        for line in &mut rendered.lines {
            *line = apply_search_highlight_line(line, Some(q), theme);
        }
    }
    let total_lines = rendered.lines.len();
    let max_scroll = total_lines.saturating_sub(content_area.height as usize);
    let scroll_y = (state.main_scroll as usize).min(max_scroll) as u16;

    let mut para = Paragraph::new(rendered)
        .style(theme.panel_style())
        .scroll((scroll_y, state.main_h_scroll));
    if state.wrap_lines {
        para = para.wrap(Wrap { trim: false });
    }
    frame.render_widget(para, content_area);
    if let Some(sa) = search_area {
        render_search_bar(state, frame, sa, SearchPane::Board);
    }

    if let Some(hit) = crate::layout::ScrollbarHit::from_inner(content_area) {
        render_scrollbar_track(
            frame,
            hit.track,
            state,
            total_lines,
            content_area.height as usize,
            scroll_y as usize,
            state.focus == FocusPane::Main,
        );
    }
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
    crate::markdown::render_markdown(md)
}

/// Convert GFM Markdown into styled Ratatui lines sourced strictly from [`Theme`] and [`SymbolSet`].
pub fn render_markdown_themed(md: &str, theme: &Theme, ascii: bool) -> Text<'static> {
    crate::markdown::render_markdown_themed(md, theme, ascii)
}
