pub mod board;
pub mod diff;
pub mod files;
pub mod logs;
pub mod modals;
pub mod rail;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, CasBadge, FocusPane, ToastLevel, ViewMode};
use crate::layout;
use crate::symbols::SymbolSet;

/// Top-level Ratatui render entrypoint — 100% pure function of `AppState` for `TestBackend`.
pub fn render(state: &AppState, frame: &mut Frame) {
    let area = frame.area();
    let theme = &state.theme;

    // Paint uniform base canvas background so dark/light themes cover every cell cleanly.
    frame.render_widget(Block::default().style(theme.base_style()), area);

    let ui = layout::compute_layout(state, area);
    render_top_bar(state, frame, ui.top_bar);

    if let Some(rail_area) = ui.rail_area {
        rail::render(state, frame, rail_area);
    }

    board::render(state, frame, &ui);

    if let Some(logs_area) = ui.logs_area {
        logs::render(state, frame, logs_area);
    }

    render_status_bar(state, frame, ui.status_bar);

    if let Some(ref modal) = state.modal {
        modals::render(state, modal, frame, area);
    }
}

/// Shared helper for themed pane blocks with focus-aware accent border & bold title.
pub fn themed_pane_block<'a>(state: &AppState, title: String, focused: bool) -> Block<'a> {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    Block::default()
        .title(Span::styled(title, theme.pane_title_style(focused)))
        .borders(Borders::ALL)
        .border_set(sym.border_set)
        .border_style(theme.pane_border_style(focused))
        .style(theme.base_style())
}

/// Render a 1-line inline hairline section header (`── Title ──────── right ──`).
pub fn hairline_rule_line(
    state: &AppState,
    title: &str,
    right_hint: &str,
    width: usize,
    accent: bool,
) -> Line<'static> {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let rule_style = Style::default().fg(theme.border);
    let title_style = if accent {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    };
    let hint_style = Style::default().fg(theme.muted);

    let lead = format!("{}{} ", sym.h_rule, sym.h_rule);
    let right_seg = if right_hint.is_empty() {
        String::new()
    } else {
        format!(" {right_hint} {}", sym.h_rule)
    };
    let used = UnicodeWidthStr::width(lead.as_str())
        + UnicodeWidthStr::width(title)
        + 1
        + UnicodeWidthStr::width(right_seg.as_str());
    let fill_n = width.saturating_sub(used);
    let fill = sym.h_rule.repeat(fill_n);

    let mut spans = vec![
        Span::styled(lead, rule_style),
        Span::styled(title.to_string(), title_style),
        Span::styled(format!(" {fill}"), rule_style),
    ];
    if !right_seg.is_empty() {
        spans.push(Span::styled(right_seg, hint_style));
    }
    Line::from(spans)
}

fn render_top_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);

    let mut left_spans = Vec::new();
    if state.open_tabs.is_empty() {
        left_spans.push(Span::styled(
            " Orbit Cockpit ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        for tid in &state.open_tabs {
            let active = state.selected_task.as_deref() == Some(tid.as_str());
            let style = if active {
                theme.accent_pill_style()
            } else {
                Style::default().fg(theme.muted).bg(theme.surface_bg)
            };
            let dot = if active { sym.dot_on } else { sym.dot_off };
            left_spans.push(Span::styled(format!(" {dot} {tid} "), style));
            left_spans.push(Span::styled(" ", theme.bar_style()));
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
                .fg(theme.accent_fg)
                .bg(theme.warning)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted).bg(theme.bar_bg)
        };
        right_spans.push(Span::styled(label, style));
        right_spans.push(Span::styled(" ", theme.bar_style()));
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
    left_spans.push(Span::styled(" ".repeat(pad), theme.bar_style()));
    left_spans.extend(right_spans);

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(theme.bar_style()),
        area,
    );
}

fn render_status_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);

    let focus_tag = match state.focus {
        FocusPane::Rail => "[RAIL]",
        FocusPane::Main => match state.active_mode {
            ViewMode::Board => "[BOARD]",
            ViewMode::Files => "[FILES]",
            ViewMode::Diff => "[DIFF]",
        },
        FocusPane::Logs => "[LOGS]",
    };

    let (cas_icon, cas_text, cas_color) = match &state.cas_badge {
        CasBadge::Ok => (sym.done, "CAS: OK".to_string(), theme.success),
        CasBadge::Busy => (sym.blocked, "CAS: BUSY".to_string(), theme.warning),
        CasBadge::Stale => (sym.error, "CAS: STALE!".to_string(), theme.error),
        CasBadge::ReadOnly => (sym.blocked, "READONLY".to_string(), theme.badge_protected),
        CasBadge::Error(e) => (sym.error, format!("ERR: {e}"), theme.error),
    };

    // Left zone: Focus pill + task status glyph + CAS badge + optional toast
    let mut left_spans = vec![
        Span::styled(format!(" {focus_tag} "), theme.accent_pill_style()),
        Span::styled(" ", theme.bar_style()),
    ];

    if let Some(t) = state.selected_task_summary() {
        let icon = sym.state_icon(&t.state);
        let st_color = theme.state_color(&t.state);
        left_spans.push(Span::styled(
            format!("{icon} {} ", t.state),
            Style::default()
                .fg(st_color)
                .bg(theme.bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
        left_spans.push(Span::styled(
            format!("{} ", sym.separator),
            Style::default().fg(theme.border).bg(theme.bar_bg),
        ));
    }

    left_spans.push(Span::styled(
        format!("{cas_icon} {cas_text}"),
        Style::default()
            .fg(cas_color)
            .bg(theme.bar_bg)
            .add_modifier(Modifier::BOLD),
    ));

    if let Some(ref toast) = state.toast {
        let color = match toast.level {
            ToastLevel::Info => theme.info,
            ToastLevel::Warn => theme.warning,
            ToastLevel::Error => theme.error,
        };
        left_spans.push(Span::styled(
            format!(" {} ", sym.separator),
            Style::default().fg(theme.border).bg(theme.bar_bg),
        ));
        left_spans.push(Span::styled(
            toast.text.clone(),
            Style::default()
                .fg(color)
                .bg(theme.bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    // Right zone: concise shortcut hints & runtime toggles
    let mouse_lbl = if state.mouse_capture { "ON" } else { "OFF" };
    let theme_lbl = theme.kind.as_str();
    let sep = if state.ascii { " | " } else { " · " };
    let full_hints = format!(
        "q quit{sep}h handoff{sep}m mouse:{mouse_lbl}{sep}T {theme_lbl}{sep}Ctrl-P palette{sep}? help "
    );
    let short_hints = format!("q quit{sep}h handoff{sep}? help ");

    let left_w: usize = left_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let total_w = area.width as usize;

    let right_text = if state.toast.is_some() {
        if left_w + UnicodeWidthStr::width(short_hints.as_str()) + 2 <= total_w {
            short_hints
        } else {
            String::new()
        }
    } else if left_w + UnicodeWidthStr::width(full_hints.as_str()) + 2 <= total_w {
        full_hints
    } else if left_w + UnicodeWidthStr::width(short_hints.as_str()) + 2 <= total_w {
        short_hints
    } else {
        String::new()
    };

    let right_w = UnicodeWidthStr::width(right_text.as_str());
    let pad = total_w.saturating_sub(left_w + right_w);
    if pad > 0 {
        left_spans.push(Span::styled(" ".repeat(pad), theme.bar_style()));
    }
    if !right_text.is_empty() {
        left_spans.push(Span::styled(
            right_text,
            Style::default().fg(theme.muted).bg(theme.bar_bg),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(theme.bar_style()),
        area,
    );
}

/// Render a themed native vertical Lazy/Ratatui scrollbar on `track` only when content overflows.
pub fn render_scrollbar_track(
    frame: &mut Frame,
    track: Rect,
    state: &AppState,
    total: usize,
    viewport: usize,
    offset: usize,
    focused: bool,
) {
    if total <= viewport || viewport == 0 || track.width == 0 || track.height == 0 {
        return;
    }
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let (thumb, track_symbol) = if state.ascii {
        ("#", "|")
    } else {
        ("█", sym.table.v)
    };
    let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .thumb_symbol(thumb)
        .track_symbol(Some(track_symbol))
        .begin_symbol(None)
        .end_symbol(None)
        .track_style(Style::default().fg(theme.border))
        .thumb_style(Style::default().fg(if focused { theme.accent } else { theme.muted }));
    let mut scroll_state = ScrollbarState::new(total)
        .position(offset.min(total.saturating_sub(1)))
        .viewport_content_length(viewport);
    frame.render_stateful_widget(scrollbar, track, &mut scroll_state);
}

pub fn truncate_display(text: &str, max_width: usize, ascii: bool) -> String {
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_string();
    }
    let sym = SymbolSet::for_ascii(ascii);
    let ellip = sym.ellipsis;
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
