//! Unified shell skeleton helpers (`ShellLayout` chrome, rounded `surface_1`/`surface_0` frames,
//! single-line `surface_1` main headers, `▎` left-accent list selection, and sidebar dimming).

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use unicode_width::UnicodeWidthStr;

use crate::app::AppState;
use crate::layout;
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::views::truncate_display;

/// Render a unified rounded sidebar frame (`surface_1` background, `border_focus` when focused,
/// `border_subtle` when unfocused) and a single-line `surface_1` header strip inside row 0.
/// Returns the content `Rect` below the 1-line sidebar header.
pub fn render_sidebar_frame(
    state: &AppState,
    frame: &mut Frame,
    area: Rect,
    title: &str,
    right_hint: &str,
    focused: bool,
) -> Rect {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let inner = render_rounded_container(state, frame, area, theme.surface_1, focused, &sym);
    if inner.width == 0 || inner.height == 0 {
        return inner;
    }
    let header_rect = Rect::new(inner.x, inner.y, inner.width, 1);
    render_single_line_header(
        frame,
        header_rect,
        vec![Span::styled(
            format!(" {title}"),
            Style::default()
                .fg(if focused {
                    theme.border_focus
                } else {
                    theme.fg
                })
                .bg(theme.surface_1)
                .add_modifier(Modifier::BOLD),
        )],
        if right_hint.is_empty() {
            Vec::new()
        } else {
            vec![Span::styled(
                format!("{right_hint} "),
                Style::default().fg(theme.muted).bg(theme.surface_1),
            )]
        },
        theme.surface_1,
    );
    Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    )
}

/// Render a unified rounded right-side main pane frame (`surface_0` background, `border_focus`
/// when focused, `border_subtle` when unfocused). Returns the inner content `Rect` whose row 0
/// should render a single-line `surface_1` header via [`render_main_header`].
pub fn render_main_frame(state: &AppState, frame: &mut Frame, area: Rect, focused: bool) -> Rect {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    render_rounded_container(state, frame, area, theme.surface_0, focused, &sym)
}

/// Split a main pane's inner `Rect` into `(header_row, body_rect)` where `header_row` is
/// always 1 row (when `inner.height >= 2`) so all 4 modes share identical single-line headers.
pub fn split_main_header(inner: Rect) -> (Option<Rect>, Rect) {
    if inner.width == 0 || inner.height == 0 {
        return (None, inner);
    }
    if inner.height == 1 {
        return (None, inner);
    }
    (
        Some(Rect::new(inner.x, inner.y, inner.width, 1)),
        Rect::new(
            inner.x,
            inner.y.saturating_add(1),
            inner.width,
            inner.height - 1,
        ),
    )
}

/// Render the unified single-line main header (`surface_1` background): left entity spans and
/// right-aligned status/mode capsule spans.
pub fn render_main_header(
    frame: &mut Frame,
    area: Rect,
    left_spans: Vec<Span<'static>>,
    right_spans: Vec<Span<'static>>,
    theme: &Theme,
) {
    render_single_line_header(frame, area, left_spans, right_spans, theme.surface_1);
}

fn render_single_line_header(
    frame: &mut Frame,
    area: Rect,
    left_spans: Vec<Span<'static>>,
    right_spans: Vec<Span<'static>>,
    bg: Color,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let total_w = area.width as usize;
    let right_w: usize = right_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let left_budget = total_w.saturating_sub(right_w.saturating_add(1));
    let mut trimmed_left = crate::views::truncate_styled_spans(&left_spans, left_budget);
    let left_w: usize = trimmed_left
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let pad = total_w.saturating_sub(left_w + right_w);
    if pad > 0 {
        trimmed_left.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
    }
    if left_w + right_w <= total_w {
        trimmed_left.extend(right_spans);
    }
    frame.render_widget(
        Paragraph::new(Line::from(trimmed_left)).style(Style::default().bg(bg)),
        area,
    );
}

fn render_rounded_container(
    state: &AppState,
    frame: &mut Frame,
    area: Rect,
    bg: Color,
    focused: bool,
    sym: &SymbolSet,
) -> Rect {
    if area.width == 0 || area.height == 0 {
        return area;
    }
    let theme = &state.theme;
    if state.use_borders() {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_set(sym.border_set)
            .border_style(theme.pane_border_style(focused))
            .style(Style::default().fg(theme.fg).bg(bg));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        return inner;
    }
    frame.render_widget(
        Block::default().style(Style::default().fg(theme.fg).bg(bg)),
        area,
    );
    let bar_glyph = if focused { sym.focus_bar } else { " " };
    let bar_style = if focused {
        Style::default().fg(theme.border_focus).bg(bg)
    } else {
        Style::default().fg(theme.border_subtle).bg(bg)
    };
    let bar_lines: Vec<Line> = (0..area.height)
        .map(|_| Line::from(Span::styled(bar_glyph, bar_style)))
        .collect();
    frame.render_widget(
        Paragraph::new(bar_lines).style(Style::default().bg(bg)),
        Rect::new(area.x, area.y, 1, area.height),
    );
    layout::pane_inner_rect(area, false)
}

/// Apply `Modifier::DIM` across all cells inside `area` (used to dim the left sidebar when
/// `Agents` mode is in `TERMINAL` passthrough so keyboard focus is unmistakable at a glance).
pub fn dim_area_cells(frame: &mut Frame, area: Rect) {
    let buf = frame.buffer_mut();
    let clipped = area.intersection(buf.area);
    for y in clipped.y..clipped.bottom() {
        for x in clipped.x..clipped.right() {
            let cell = &mut buf[(x, y)];
            cell.modifier.insert(Modifier::DIM);
        }
    }
}

/// Build the unified left accent bar (`▎` when selected, space otherwise) for sidebar list rows.
pub fn selection_bar_span(
    selected: bool,
    bar_color: Color,
    bg: Color,
    ascii: bool,
) -> Span<'static> {
    let sym = SymbolSet::for_ascii(ascii);
    if selected {
        Span::styled(
            sym.focus_bar,
            Style::default()
                .fg(bar_color)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(" ", Style::default().bg(bg))
    }
}

/// Render a rounded `surface_1` card inside `Board` right main area with a bold title on the
/// top border and `surface_1` interior background.
pub fn render_surface_card(
    state: &AppState,
    frame: &mut Frame,
    area: Rect,
    title: &str,
    right_hint: &str,
    accent_color: Color,
) -> Rect {
    if area.width < 3 || area.height < 2 {
        return area;
    }
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let mut block = Block::default()
        .title(Span::styled(
            format!(
                " {} ",
                truncate_display(title, area.width.saturating_sub(6) as usize, state.ascii)
            ),
            Style::default()
                .fg(accent_color)
                .bg(theme.surface_1)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_set(sym.border_set)
        .border_style(Style::default().fg(theme.border_subtle).bg(theme.surface_1))
        .style(theme.surface_1_style());
    if !right_hint.is_empty() && area.width > right_hint.len() as u16 + 10 {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" {right_hint} "),
                Style::default().fg(theme.muted).bg(theme.surface_1),
            ))
            .right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    inner
}
