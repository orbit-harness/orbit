pub mod board;
pub mod diff;
pub mod files;
pub mod logs;
pub mod modals;
pub mod rail;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, CasBadge, FocusPane, ToastLevel, ViewMode};

/// Top-level Ratatui render entrypoint — 100% pure function of `AppState` for `TestBackend`.
pub fn render(state: &AppState, frame: &mut Frame) {
    let area = frame.area();
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(area);

    render_top_bar(state, frame, vertical[0]);

    let rail_w = state.rail_width().min(vertical[1].width.saturating_sub(20));
    if rail_w > 0 {
        let horiz = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(rail_w), Constraint::Min(10)])
            .split(vertical[1]);
        rail::render(state, frame, horiz[0]);
        render_right_area(state, frame, horiz[1]);
    } else {
        render_right_area(state, frame, vertical[1]);
    }

    render_status_bar(state, frame, vertical[2]);

    if let Some(ref modal) = state.modal {
        modals::render(state, modal, frame, area);
    }
}

fn render_right_area(state: &AppState, frame: &mut Frame, area: Rect) {
    if state.logs.visible && area.height >= 10 {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(70), Constraint::Percentage(30)])
            .split(area);
        board::render(state, frame, split[0]);
        logs::render(state, frame, split[1]);
    } else {
        board::render(state, frame, area);
    }
}

fn render_top_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let dot_on = if state.ascii { "*" } else { "●" };
    let dot_off = if state.ascii { "o" } else { "○" };

    let mut left_spans = Vec::new();
    if state.open_tabs.is_empty() {
        left_spans.push(Span::styled(
            " Orbit Cockpit ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        for tid in &state.open_tabs {
            let active = state.selected_task.as_deref() == Some(tid.as_str());
            let style = if active {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray).bg(Color::DarkGray)
            };
            let dot = if active { dot_on } else { dot_off };
            left_spans.push(Span::styled(format!(" {dot} {tid} "), style));
            left_spans.push(Span::raw(" "));
        }
    }

    let pills = [
        (ViewMode::Board, " 1 Board "),
        (ViewMode::Files, " 2 Files "),
        (ViewMode::Diff, " 3 Diff "),
    ];
    let mut right_spans = Vec::new();
    for (mode, label) in pills {
        let style = if state.active_mode == mode {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        right_spans.push(Span::styled(label, style));
        right_spans.push(Span::raw(" "));
    }

    let left_w: usize = left_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let right_w: usize = right_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let pad = (area.width as usize).saturating_sub(left_w + right_w);
    left_spans.push(Span::raw(" ".repeat(pad)));
    left_spans.extend(right_spans);

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(Color::Black)),
        area,
    );
}

fn render_status_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let focus_tag = match state.focus {
        FocusPane::Rail => "[RAIL]",
        FocusPane::Main => "[BOARD]",
        FocusPane::Logs => "[LOGS]",
    };
    let (cas_text, cas_color) = match &state.cas_badge {
        CasBadge::Ok => ("CAS: OK".to_string(), Color::Green),
        CasBadge::Busy => ("CAS: BUSY".to_string(), Color::Yellow),
        CasBadge::Stale => ("CAS: STALE!".to_string(), Color::Red),
        CasBadge::ReadOnly => ("READONLY".to_string(), Color::Magenta),
        CasBadge::Error(e) => (format!("ERR: {e}"), Color::Red),
    };

    let mut spans = vec![
        Span::styled(
            format!(" {focus_tag} "),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Blue)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            cas_text,
            Style::default().fg(cas_color).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" | "),
    ];

    if let Some(ref toast) = state.toast {
        let color = match toast.level {
            ToastLevel::Info => Color::Cyan,
            ToastLevel::Warn => Color::Yellow,
            ToastLevel::Error => Color::Red,
        };
        spans.push(Span::styled(
            toast.text.clone(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled(
            "q: quit  p: copy prompt  h/D/S: act  l: logs  e: $EDITOR  Ctrl-P: palette  ?: help",
            Style::default().fg(Color::DarkGray),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(Color::Black)),
        area,
    );
}

pub fn truncate_display(text: &str, max_width: usize, ascii: bool) -> String {
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_string();
    }
    let ellip = if ascii { "..." } else { "…" };
    let ellip_w = UnicodeWidthStr::width(ellip);
    if max_width <= ellip_w {
        return ellip.chars().take(max_width).collect();
    }
    let limit = max_width - ellip_w;
    let mut out = String::new();
    let mut w = 0;
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > limit {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push_str(ellip);
    out
}
