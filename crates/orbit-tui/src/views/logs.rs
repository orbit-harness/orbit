use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use crate::app::{AppState, FocusPane};
use crate::views::themed_pane_block;

pub fn render(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let focused = state.focus == FocusPane::Logs;
    let mode_tag = if state.logs.follow {
        "[FOLLOW]"
    } else {
        "[PAUSED] · G to follow"
    };
    let name = state
        .logs
        .path
        .as_ref()
        .and_then(|p| p.strip_prefix(&state.root).ok())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "no runs/*.log found".to_string());

    let block = themed_pane_block(state, format!(" {name}  {mode_tag} "), focused);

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
            Style::default().fg(theme.muted),
        )]
    } else {
        state.logs.lines[start..end]
            .iter()
            .map(|l| Line::styled(l.as_str(), Style::default().fg(theme.fg)))
            .collect()
    };

    frame.render_widget(
        Paragraph::new(visible_lines)
            .style(theme.base_style())
            .block(block),
        area,
    );
    if let Some(hit) = crate::layout::ScrollbarHit::from_inner(crate::layout::inner_rect(area)) {
        crate::views::render_scrollbar_track(
            frame, hit.track, state, total, inner_h, start, focused,
        );
    }
}
