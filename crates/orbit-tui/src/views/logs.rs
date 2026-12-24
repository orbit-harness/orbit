use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::app::{AppState, FocusPane};

pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    let border_style = if state.focus == FocusPane::Logs {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let mode_tag = if state.logs.follow {
        "[FOLLOW]"
    } else {
        "[PAUSED · G to follow]"
    };
    let name = state
        .logs
        .path
        .as_ref()
        .and_then(|p| p.strip_prefix(&state.root).ok())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "no runs/*.log found".to_string());

    let block = Block::default()
        .title(format!(" {name}  {mode_tag} "))
        .borders(Borders::ALL)
        .border_style(border_style);

    let inner_h = area.height.saturating_sub(2) as usize;
    let total = state.logs.lines.len();
    let start = if state.logs.follow {
        total.saturating_sub(inner_h)
    } else {
        state.logs.scroll.min(total.saturating_sub(1))
    };
    let end = (start + inner_h).min(total);

    let visible_lines: Vec<Line> = if total == 0 {
        vec![Line::styled(
            "(empty or no log files under runs/)",
            Style::default().fg(Color::DarkGray),
        )]
    } else {
        state.logs.lines[start..end]
            .iter()
            .map(|l| Line::raw(l.as_str()))
            .collect()
    };

    frame.render_widget(Paragraph::new(visible_lines).block(block), area);
}
