use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{AppState, FocusPane, SearchPane};
use crate::theme::Theme;
use crate::views::{
    apply_search_highlight_line, render_pane_frame, render_scrollbar_track, render_search_bar,
};

pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let focused = state.focus == FocusPane::Logs;
    let sep = if state.ascii { " | " } else { " · " };
    let mode_tag = if state.logs.follow {
        "follow".to_string()
    } else {
        format!("paused{sep}G follow")
    };
    let name = state
        .logs
        .path
        .as_ref()
        .and_then(|p| p.strip_prefix(&state.root).ok())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "no runs/*.log found".to_string());

    let logs_key = state.keymap.toggle_logs.label.as_str();
    let inner = render_pane_frame(
        state,
        frame,
        area,
        &format!("{name}{sep}{mode_tag}{sep}{logs_key} hide"),
        focused,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let search_active = state.search.open && state.search.pane == Some(SearchPane::Logs);
    let (content_area, search_area) = if search_active && inner.height > 1 {
        (
            Rect::new(inner.x, inner.y, inner.width, inner.height - 1),
            Some(Rect::new(inner.x, inner.bottom() - 1, inner.width, 1)),
        )
    } else {
        (inner, None)
    };
    let inner_h = content_area.height as usize;
    let total = state.logs.lines.len();
    let start = if state.logs.follow {
        total.saturating_sub(inner_h)
    } else {
        state.logs.scroll.min(total.saturating_sub(1))
    };
    let end = (start + inner_h).min(total);
    let query = state.search_query_for(SearchPane::Logs);

    let visible_lines: Vec<Line> = if total == 0 {
        vec![Line::styled(
            format!("(empty or no log files under runs/{sep}press {logs_key} to hide)"),
            Style::default().fg(theme.muted),
        )]
    } else {
        state.logs.lines[start..end]
            .iter()
            .map(|l| {
                let mut line: Line<'static> =
                    Line::from(Span::styled(l.clone(), log_line_style(l, theme)));
                if let Some(q) = query {
                    line = apply_search_highlight_line(&line, Some(q), theme);
                }
                line
            })
            .collect()
    };

    let has_scrollbar = total > inner_h && content_area.width > 1;
    let text_area = if has_scrollbar {
        Rect::new(
            content_area.x,
            content_area.y,
            content_area.width.saturating_sub(1),
            content_area.height,
        )
    } else {
        content_area
    };
    frame.render_widget(
        Paragraph::new(visible_lines).style(theme.panel_style()),
        text_area,
    );
    if let Some(sa) = search_area {
        render_search_bar(state, frame, sa, SearchPane::Logs);
    }
    if let Some(hit) = crate::layout::ScrollbarHit::from_inner(content_area) {
        render_scrollbar_track(frame, hit.track, state, total, inner_h, start, focused);
    }
}

fn log_line_style(line: &str, theme: &Theme) -> Style {
    let lower = line.to_ascii_lowercase();
    if ["error", "fail", "panic", "fatal"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        Style::default()
            .fg(theme.error)
            .bg(theme.panel_bg)
            .add_modifier(Modifier::BOLD)
    } else if lower.contains("warn") {
        Style::default()
            .fg(theme.warning)
            .bg(theme.panel_bg)
            .add_modifier(Modifier::BOLD)
    } else if lower.contains("pass") || lower.contains("ok") {
        Style::default().fg(theme.success).bg(theme.panel_bg)
    } else {
        Style::default().fg(theme.fg).bg(theme.panel_bg)
    }
}
