pub mod board;
pub mod diff;
pub mod files;
pub mod live;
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
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{AppState, CasBadge, FocusPane, SearchPane, ToastLevel, ViewMode};
use crate::layout;
use crate::symbols::SymbolSet;
use crate::theme::Theme;

/// Top-level Ratatui render entrypoint — 100% pure function of `AppState` for `TestBackend`.
pub fn render(state: &AppState, frame: &mut Frame) {
    let area = frame.area();
    let theme = &state.theme;

    // Paint uniform canvas background (forms crisp 1-col/1-row gutters in borderless mode).
    frame.render_widget(Block::default().style(theme.base_style()), area);

    let ui = layout::compute_layout(state, area);
    render_top_bar(state, frame, &ui);

    if let Some(rail_area) = ui.rail_area {
        rail::render(state, frame, rail_area, &ui);
    }

    board::render(state, frame, &ui);

    if let Some(logs_area) = ui.logs_area {
        logs::render(state, frame, logs_area);
    }

    // In borderless mode on flat-background themes (e.g. Terminal default where bg == panel_bg),
    // paint a crisp single-cell hairline separator in the 1-col gutter without 4-sided box clutter.
    if !state.use_borders() && theme.bg == theme.panel_bg {
        let sym = SymbolSet::for_ascii(state.ascii);
        let div_style = Style::default().fg(theme.border).bg(theme.bg);
        if let Some(dx) = ui.rail_divider_x {
            let y0 = if state.active_mode == ViewMode::Diff {
                ui.diff_scope_bar
                    .map(|b| b.bottom().max(ui.right_area.y))
                    .unwrap_or(ui.right_area.y)
            } else {
                ui.right_area.y
            };
            let h = ui
                .right_area
                .height
                .saturating_sub(y0.saturating_sub(ui.right_area.y));
            if h > 0 && dx < area.right() {
                let vlines: Vec<Line> = (0..h)
                    .map(|_| Line::from(Span::styled(sym.separator, div_style)))
                    .collect();
                frame.render_widget(Paragraph::new(vlines), Rect::new(dx, y0, 1, h));
            }
        }
        if let Some(ly) = ui.logs_divider_y
            && ui.logs_area.is_some()
            && ly < area.bottom()
            && ui.right_area.width > 0
        {
            let hline = sym.h_rule.repeat(ui.right_area.width as usize);
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(hline, div_style))),
                Rect::new(ui.right_area.x, ly, ui.right_area.width, 1),
            );
        }
    }

    render_status_bar(state, frame, ui.status_bar);

    if let Some(ref modal) = state.modal {
        modals::render(state, modal, frame, area);
    }
}

/// Highlight case-insensitive occurrences of `query` inside a rendered line using
/// the theme's `visual_bg` / `visual_fg` tokens (zero hardcoded colors).
pub fn apply_search_highlight_line(
    line: &Line<'static>,
    query: Option<&str>,
    theme: &Theme,
) -> Line<'static> {
    let Some(q) = query.map(str::trim).filter(|q| !q.is_empty()) else {
        return line.clone();
    };
    let q_lower = q.to_ascii_lowercase();
    let mut spans: Vec<Span<'static>> = Vec::new();
    for span in &line.spans {
        let content = span.content.as_ref();
        let lower = content.to_ascii_lowercase();
        if !lower.contains(&q_lower) {
            spans.push(span.clone());
            continue;
        }
        let mut cursor = 0usize;
        while let Some(rel) = lower[cursor..].find(&q_lower) {
            let start = cursor + rel;
            let end = start + q_lower.len();
            if start > cursor {
                spans.push(Span::styled(content[cursor..start].to_string(), span.style));
            }
            let matched_style = span
                .style
                .fg(theme.visual_fg)
                .bg(theme.visual_bg)
                .add_modifier(Modifier::BOLD);
            spans.push(Span::styled(content[start..end].to_string(), matched_style));
            cursor = end;
        }
        if cursor < content.len() {
            spans.push(Span::styled(content[cursor..].to_string(), span.style));
        }
    }
    let mut out = line.clone();
    out.spans = spans;
    out
}

/// Render a sleek 1-line in-pane `/` search bar at the bottom of a pane.
pub fn render_search_bar(state: &AppState, frame: &mut Frame, area: Rect, _pane: SearchPane) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = &state.theme;
    let bg = theme.subtle_bg;
    let mut spans: Vec<Span<'static>> = vec![
        Span::styled(
            " /",
            Style::default()
                .fg(theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            state.search.query.clone(),
            Style::default()
                .fg(theme.fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if state.search.confirmed {
        let total = state.search.matches.len();
        let cur = if total > 0 {
            state.search.match_idx.min(total - 1) + 1
        } else {
            0
        };
        spans.push(Span::styled(
            format!("  {cur}/{total}  n/N next · Esc clear"),
            Style::default().fg(theme.muted).bg(bg),
        ));
    } else {
        spans.push(Span::styled(
            "  Enter search · Esc cancel",
            Style::default().fg(theme.muted).bg(bg),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
        area,
    );
}

/// Shared surface-elevated pane frame helper:
/// - In modern borderless mode (`!state.use_borders()`): fills `area` with `panel_bg`,
///   renders a 1-cell vertical `▎` accent focus bar on column 0 when focused, paints an
///   in-pane bold header line on row 0, and returns `pane_inner_rect(area, false)`.
/// - In bordered mode (`--ascii`, `ThemeKind::Terminal`, or `BorderMode::Box`): renders a
///   themed Ratatui `Block` with `Borders::ALL` and returns `pane_inner_rect(area, true)`.
pub fn render_pane_frame(
    state: &AppState,
    frame: &mut Frame,
    area: Rect,
    title: &str,
    focused: bool,
) -> Rect {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let bordered = state.use_borders();
    if bordered {
        let block = Block::default()
            .title(Span::styled(
                format!(" {title} "),
                theme.pane_title_style(focused),
            ))
            .borders(Borders::ALL)
            .border_set(sym.border_set)
            .border_style(theme.pane_border_style(focused))
            .style(theme.panel_style());
        let inner = block.inner(area);
        frame.render_widget(block, area);
        return inner;
    }

    if area.width == 0 || area.height == 0 {
        return area;
    }
    frame.render_widget(Block::default().style(theme.panel_style()), area);

    // 1-cell left focus stripe (`▎` in accent when focused; clean subtle stripe otherwise)
    let bar_glyph = if focused { sym.focus_bar } else { " " };
    let bar_style = if focused {
        Style::default().fg(theme.accent).bg(theme.panel_bg)
    } else {
        Style::default().fg(theme.border).bg(theme.panel_bg)
    };
    let bar_lines: Vec<Line> = (0..area.height)
        .map(|_| Line::from(Span::styled(bar_glyph, bar_style)))
        .collect();
    frame.render_widget(
        Paragraph::new(bar_lines).style(theme.panel_style()),
        Rect::new(area.x, area.y, 1, area.height),
    );

    // In-pane bold title on row 0 (starts at x + 1)
    let title_w = area.width.saturating_sub(1);
    if title_w > 0 {
        let trimmed = truncate_display(title, title_w.saturating_sub(1) as usize, state.ascii);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" ", theme.panel_style()),
                Span::styled(trimmed, theme.pane_title_style(focused)),
            ]))
            .style(theme.panel_style()),
            Rect::new(area.x.saturating_add(1), area.y, title_w, 1),
        );
    }

    layout::pane_inner_rect(area, false)
}

/// Shared clean section header line (zero `────` character dashes):
/// bold accent/warning title on the left, muted action hint right-aligned.
pub fn section_header_line(
    state: &AppState,
    title: &str,
    right_hint: &str,
    width: usize,
    warning: bool,
) -> Line<'static> {
    let theme = &state.theme;
    let bg = theme.panel_bg;
    let title_style = Style::default()
        .fg(if warning { theme.warning } else { theme.accent })
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let hint_style = Style::default().fg(theme.muted).bg(bg);

    let left = format!(" {title}");
    let right = if right_hint.is_empty() {
        String::new()
    } else {
        format!("{right_hint} ")
    };
    let left_w = UnicodeWidthStr::width(left.as_str());
    let right_w = UnicodeWidthStr::width(right.as_str());
    let pad = width.saturating_sub(left_w + right_w);

    let mut spans = vec![Span::styled(left, title_style)];
    if !right.is_empty() && left_w + right_w < width {
        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
        spans.push(Span::styled(right, hint_style));
    }
    Line::from(spans)
}

fn render_top_bar(state: &AppState, frame: &mut Frame, ui: &layout::UiLayout) {
    let area = ui.top_bar;
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let two_rows = area.height >= 2;

    // Paint clean top-bar background across the full row 0 before rendering disjoint left/right zones.
    frame.render_widget(
        Block::default().style(theme.bar_style()),
        Rect::new(area.x, area.y, area.width, 1),
    );

    // Left zone: ONLY the currently focused task as a high-contrast accent pill
    // (plus a red `missing ws` alert if the task's workspace directory does not exist).
    let left_area = Rect::new(ui.top_bar_left.x, area.y, ui.top_bar_left.width, 1);
    if left_area.width > 0 {
        let avail_w = left_area.width as usize;
        let focused_tid = state
            .selected_task
            .as_deref()
            .or_else(|| state.open_tabs.first().map(String::as_str));
        let mut left_spans = vec![Span::styled(" ", theme.bar_style())];
        let mut used = 1usize;

        if let Some(tid) = focused_tid {
            let t = state.status.tasks.iter().find(|t| t.task == tid);
            let raw_state = t.map(|t| t.state.as_str()).unwrap_or("ready");
            let closed = matches!(
                raw_state.trim().to_ascii_lowercase().as_str(),
                "done" | "cancelled" | "archived"
            );
            let task_live = state.task_live.get(tid);
            let is_waiting = !closed
                && (task_live.is_some_and(|s| s.is_waiting_user())
                    || state.live_runtime.is_any_role_waiting_user());
            let is_working = !closed
                && !is_waiting
                && (task_live.is_some_and(|s| s.is_working())
                    || state.live_runtime.is_any_role_working());
            let display_state = if is_waiting {
                "review"
            } else if is_working {
                "working"
            } else {
                raw_state
            };
            let icon = if is_working {
                sym.working_spinner(state.anim_frame)
            } else {
                sym.state_icon(display_state)
            };
            let icon_w = UnicodeWidthStr::width(icon);

            let missing_ws = state.task_workspace_missing(tid);
            let alert_badge: Option<(String, Style)> = if missing_ws {
                let txt = if state.ascii {
                    "  ! missing ws".to_string()
                } else {
                    "  ⚠ missing ws".to_string()
                };
                Some((
                    txt,
                    Style::default()
                        .fg(theme.error)
                        .bg(theme.bar_bg)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                None
            };
            let alert_w = alert_badge
                .as_ref()
                .map(|(s, _)| UnicodeWidthStr::width(s.as_str()))
                .unwrap_or(0);

            // Pill format: " {icon} {name} " => chrome width = icon_w + 3
            let pill_chrome = icon_w + 3;
            let remaining = avail_w.saturating_sub(used);
            let min_pill_w = pill_chrome + 6;
            let show_alert = alert_w > 0 && remaining >= min_pill_w + alert_w;
            let suffix_w = if show_alert { alert_w } else { 0 };
            let name_budget = remaining.saturating_sub(pill_chrome + suffix_w).max(1);
            let name = truncate_display(tid, name_budget, state.ascii);
            let pill_text = format!(" {icon} {name} ");
            let pill_w = UnicodeWidthStr::width(pill_text.as_str());
            if used + pill_w <= avail_w {
                left_spans.push(Span::styled(pill_text, theme.accent_pill_style()));
                used += pill_w;
            }
            if show_alert
                && let Some((al_txt, al_style)) = alert_badge
                && used + alert_w <= avail_w
            {
                left_spans.push(Span::styled(al_txt, al_style));
            }
        } else {
            left_spans.push(Span::styled(" Orbit ", theme.accent_pill_style()));
        }

        frame.render_widget(
            Paragraph::new(Line::from(left_spans)).style(theme.bar_style()),
            left_area,
        );
    }

    // Right zone: `Board   Live   Files   Diff` rendered inside strictly disjoint `top_bar_right`.
    let right_area = Rect::new(ui.top_bar_right.x, area.y, ui.top_bar_right.width, 1);
    if right_area.width > 0 {
        let live_has_running = state.live.has_running_role();
        let modes = [
            (ViewMode::Board, state.lang.tab_board()),
            (ViewMode::Live, state.lang.tab_live()),
            (ViewMode::Files, state.lang.tab_files()),
            (ViewMode::Diff, state.lang.tab_diff()),
        ];
        let gap_str = " ".repeat(ui.top_bar_mode_gap as usize);
        let mut right_spans = Vec::new();
        for (idx, (mode, label)) in modes.iter().enumerate() {
            if idx > 0 {
                right_spans.push(Span::styled(gap_str.clone(), theme.bar_style()));
            }
            let active = state.active_mode == *mode;
            let style = if active {
                let mut st = Style::default()
                    .fg(theme.accent)
                    .bg(theme.bar_bg)
                    .add_modifier(Modifier::BOLD);
                if !two_rows {
                    st = st.add_modifier(Modifier::UNDERLINED);
                }
                st
            } else {
                Style::default().fg(theme.muted).bg(theme.bar_bg)
            };
            right_spans.push(Span::styled(*label, style));
            if *mode == ViewMode::Live && live_has_running {
                right_spans.push(Span::styled(
                    format!(" {}", sym.dot_on),
                    Style::default()
                        .fg(theme.accent)
                        .bg(theme.bar_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
        }
        right_spans.push(Span::styled(" ", theme.bar_style()));

        frame.render_widget(
            Paragraph::new(Line::from(right_spans)).style(theme.bar_style()),
            right_area,
        );
    }

    // Row 1 (when height >= 16): crisp accent `━` underline under active mode tab
    // (with a subtle `─` hairline baseline on flat-background themes like Terminal).
    if two_rows {
        let baseline = if theme.bar_bg == theme.bg {
            (
                sym.h_rule,
                Style::default().fg(theme.border).bg(theme.bar_bg),
            )
        } else {
            (" ", Style::default().bg(theme.bar_bg))
        };
        let mut under = vec![baseline; area.width as usize];
        // Active mode underline
        for (rect, mode) in &ui.mode_pills {
            if *mode == state.active_mode {
                let start = rect.x.saturating_sub(area.x) as usize;
                let end = (start + rect.width as usize).min(area.width as usize);
                for cell in &mut under[start..end] {
                    *cell = (
                        sym.tab_underline,
                        Style::default().fg(theme.accent).bg(theme.bar_bg),
                    );
                }
            }
        }
        let spans: Vec<Span> = under
            .into_iter()
            .map(|(ch, st)| Span::styled(ch, st))
            .collect();
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(theme.bar_style()),
            Rect::new(area.x, area.y.saturating_add(1), area.width, 1),
        );
    }
}

fn render_status_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let sep = if state.ascii { " | " } else { " · " };

    // Only surface actionable non-OK status badges (hide routine `Board`, task state, and `CAS OK`).
    let abnormal_cas: Option<(&str, String, ratatui::style::Color)> = match &state.cas_badge {
        CasBadge::Ok => None,
        CasBadge::Busy => Some((sym.blocked, "CAS BUSY".to_string(), theme.warning)),
        CasBadge::Stale => Some((sym.error, "CAS STALE".to_string(), theme.error)),
        CasBadge::ReadOnly => Some((sym.blocked, "READONLY".to_string(), theme.badge_protected)),
        CasBadge::Error(e) => Some((sym.error, format!("ERR {e}"), theme.error)),
    };

    // Left zone: pinned project-level `orbitd` chip + focused task `auto-wake`/`manual` chip
    // live together in the bottom-left corner across Board, Live, Files, Diff, and empty repos.
    let mut left_spans: Vec<Span<'static>> = Vec::new();
    let compact_bar = area.width < 64;
    let daemon_lbl = layout::daemon_status_chip_label(state);
    let daemon_col = if state.live_runtime.daemon_running {
        theme.success
    } else {
        theme.warning
    };
    left_spans.push(Span::styled(" ", theme.bar_style()));
    left_spans.push(Span::styled(
        daemon_lbl,
        Style::default()
            .fg(daemon_col)
            .bg(theme.bar_bg)
            .add_modifier(Modifier::BOLD),
    ));
    if let Some(termd_lbl) = layout::termd_status_chip_label(state) {
        let mut termd_style = Style::default()
            .fg(if state.termd_connected {
                theme.success
            } else {
                theme.muted
            })
            .bg(theme.bar_bg);
        if state.termd_connected {
            termd_style = termd_style.add_modifier(Modifier::BOLD);
        }
        left_spans.push(Span::styled(
            sep,
            Style::default().fg(theme.muted).bg(theme.bar_bg),
        ));
        left_spans.push(Span::styled(termd_lbl, termd_style));
    }
    if let Some(mode_lbl) = layout::mode_status_chip_label(state, compact_bar)
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        let (mode_col, mode_bold) = match v5.execution_mode {
            orbit_core::v5::schema::ExecutionMode::Manual => (theme.muted, false),
            orbit_core::v5::schema::ExecutionMode::AlwaysOn => {
                if v5.hop_count >= v5.max_hops {
                    (theme.warning, true)
                } else {
                    (theme.success, true)
                }
            }
        };
        let mut mode_style = Style::default().fg(mode_col).bg(theme.bar_bg);
        if mode_bold {
            mode_style = mode_style.add_modifier(Modifier::BOLD);
        }
        left_spans.push(Span::styled(
            sep,
            Style::default().fg(theme.muted).bg(theme.bar_bg),
        ));
        left_spans.push(Span::styled(mode_lbl, mode_style));
    }

    if state.active_mode == ViewMode::Live && state.focus == FocusPane::Main {
        left_spans.push(Span::styled(
            format!(" {} ", sym.separator),
            Style::default().fg(theme.muted).bg(theme.bar_bg),
        ));
        let summaries = state.live.task_footer_summaries();
        if summaries.is_empty() {
            left_spans.push(Span::styled(
                "acp: 0 connected",
                Style::default().fg(theme.muted).bg(theme.bar_bg),
            ));
        } else {
            for (i, (tid, active_n, waiting_perm)) in summaries.iter().take(3).enumerate() {
                if i > 0 {
                    left_spans.push(Span::styled(
                        format!(" {} ", sym.separator),
                        Style::default().fg(theme.muted).bg(theme.bar_bg),
                    ));
                }
                let (label, col, bold) = if *waiting_perm {
                    (format!("{tid}: waiting perm"), theme.warning, true)
                } else if *active_n > 0 {
                    (format!("{tid}: {active_n} running"), theme.accent, true)
                } else {
                    (format!("{tid}: idle"), theme.muted, false)
                };
                let mut st = Style::default().fg(col).bg(theme.bar_bg);
                if bold {
                    st = st.add_modifier(Modifier::BOLD);
                }
                left_spans.push(Span::styled(label, st));
            }
            left_spans.push(Span::styled(
                format!(" {} ", sym.separator),
                Style::default().fg(theme.muted).bg(theme.bar_bg),
            ));
            let acp_n = state.live.connected_acp_count();
            left_spans.push(Span::styled(
                format!("acp: {acp_n} connected"),
                Style::default()
                    .fg(if acp_n > 0 {
                        theme.success
                    } else {
                        theme.muted
                    })
                    .bg(theme.bar_bg),
            ));
        }
    } else if let Some((cas_icon, cas_text, cas_color)) = abnormal_cas {
        left_spans.push(Span::styled(
            format!(" {} ", sym.separator),
            Style::default().fg(theme.muted).bg(theme.bar_bg),
        ));
        left_spans.push(Span::styled(
            format!("{cas_icon} {cas_text}"),
            Style::default()
                .fg(cas_color)
                .bg(theme.bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if let Some(ref toast) = state.toast {
        let color = match toast.level {
            ToastLevel::Info => theme.info,
            ToastLevel::Warn => theme.warning,
            ToastLevel::Error => theme.error,
        };
        left_spans.push(Span::styled(
            sep,
            Style::default().fg(theme.muted).bg(theme.bar_bg),
        ));
        left_spans.push(Span::styled(
            toast.text.clone(),
            Style::default()
                .fg(color)
                .bg(theme.bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    // Right zone: muted shortcuts with exact chip positions matching `compute_status_bar_chips`
    let mouse_chip = if state.mouse_capture {
        "m mouse:on"
    } else {
        "m mouse:off"
    };
    let theme_chip = format!("T {}", theme.kind.as_str());
    let (full_hints, compact_hints) = if state.active_mode == ViewMode::Live {
        if state.selected_native_term_id().is_some() {
            let pfx = state.term_input.prefix.label.as_str();
            (
                format!("n spawn{sep}Enter type{sep}{pfx} Esc nav{sep}? help "),
                format!("n spawn{sep}? help "),
            )
        } else {
            let thoughts_lbl = if state.live.show_thoughts {
                "v thoughts:on"
            } else {
                "v thoughts:off"
            };
            (
                format!(
                    "n spawn{sep}m view{sep}{thoughts_lbl}{sep}t tools{sep}f follow{sep}End bottom{sep}? help "
                ),
                format!("n spawn{sep}m view{sep}{thoughts_lbl}{sep}? help "),
            )
        }
    } else {
        (
            format!(
                "q quit{sep}h handoff{sep}{mouse_chip}{sep}{theme_chip}{sep}Ctrl-P{sep}? help "
            ),
            format!("q quit{sep}{mouse_chip}{sep}{theme_chip}{sep}Ctrl-P{sep}? help "),
        )
    };
    let short_hints = format!("q quit{sep}? help ");
    let tiny_hints = "q quit ".to_string();

    let left_w: usize = left_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let total_w = area.width as usize;

    let right_text = if state.toast.is_some() {
        if left_w + UnicodeWidthStr::width(short_hints.as_str()) + 2 <= total_w {
            short_hints
        } else if left_w + UnicodeWidthStr::width(tiny_hints.as_str()) < total_w {
            tiny_hints
        } else {
            String::new()
        }
    } else if left_w + UnicodeWidthStr::width(full_hints.as_str()) + 2 <= total_w {
        full_hints
    } else if left_w + UnicodeWidthStr::width(compact_hints.as_str()) + 2 <= total_w {
        compact_hints
    } else if left_w + UnicodeWidthStr::width(short_hints.as_str()) + 2 <= total_w {
        short_hints
    } else if left_w + UnicodeWidthStr::width(tiny_hints.as_str()) < total_w {
        tiny_hints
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

/// Render a themed native vertical Ratatui scrollbar on `track` only when content overflows.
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
    let max_offset = total.saturating_sub(viewport);
    let clamped_offset = offset.min(max_offset);
    let mut scroll_state = ScrollbarState::new(max_offset.saturating_add(1))
        .position(clamped_offset)
        .viewport_content_length(viewport);
    frame.render_stateful_widget(scrollbar, track, &mut scroll_state);
}

/// Pre-wrap styled spans to display width, preserving span styles on every visual line.
pub fn wrap_styled_spans(spans: &[Span<'static>], max_width: usize) -> Vec<Vec<Span<'static>>> {
    if max_width == 0 {
        return vec![spans.to_vec()];
    }
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let mut chunk = String::new();
        let style = span.style;
        for ch in span.content.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + w > max_width && used > 0 {
                if !chunk.is_empty() {
                    current.push(Span::styled(std::mem::take(&mut chunk), style));
                }
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            chunk.push(ch);
            used += w;
        }
        if !chunk.is_empty() {
            current.push(Span::styled(chunk, style));
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Truncate styled spans to a maximum display width.
pub fn truncate_styled_spans(spans: &[Span<'static>], max_width: usize) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for span in spans {
        let mut content = String::new();
        for ch in span.content.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + w > max_width {
                break;
            }
            content.push(ch);
            used += w;
        }
        if !content.is_empty() {
            out.push(Span::styled(content, span.style));
        }
        if used >= max_width {
            break;
        }
    }
    out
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
