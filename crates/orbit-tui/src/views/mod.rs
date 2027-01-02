pub mod board;
pub mod diff;
pub mod files;
pub mod live;
pub mod logs;
pub mod modals;
pub mod rail;
pub mod shell;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{AppState, CasBadge, SearchPane, ToastLevel, ViewMode};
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
    } else if state.toast.is_some() && area.width >= 44 && area.height >= 8 {
        render_floating_toast(state, frame, area, ui.status_bar);
    }
}

/// Render a lightweight bottom-right floating toast pill just above the status bar so
/// transient feedback stands out without displacing status bar shortcut hints.
fn render_floating_toast(state: &AppState, frame: &mut Frame, area: Rect, status_bar: Rect) {
    let Some(ref toast) = state.toast else {
        return;
    };
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let accent = match toast.level {
        ToastLevel::Info => theme.info,
        ToastLevel::Warn => theme.warning,
        ToastLevel::Error => theme.error,
    };
    let max_pill_w = area.width.saturating_sub(4).clamp(16, 68);
    let max_text_w = max_pill_w.saturating_sub(4) as usize;
    let text = truncate_display(&toast.text, max_text_w, state.ascii);
    let pill_w = (UnicodeWidthStr::width(text.as_str()) as u16)
        .saturating_add(4)
        .min(max_pill_w);
    let x = area.right().saturating_sub(pill_w.saturating_add(1));
    let y = status_bar.y.saturating_sub(1);
    let pill_rect = Rect::new(x, y, pill_w, 1);
    let bg = theme.modal_surface_style().bg.unwrap_or(theme.surface_2);
    frame.render_widget(ratatui::widgets::Clear, pill_rect);
    let line = Line::from(vec![
        Span::styled(
            sym.focus_bar,
            Style::default()
                .fg(accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(bg)),
        Span::styled(
            text,
            Style::default()
                .fg(accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(bg)),
    ]);
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(bg)),
        pill_rect,
    );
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
    let bar_bg = theme.surface_bar;
    let bar_style = theme.bar_style();

    frame.render_widget(
        Block::default().style(bar_style),
        Rect::new(area.x, area.y, area.width, 1),
    );

    // Left zone: breadcrumb `◈ orbit / [● <current_task_id>] <stage>`
    let left_area = Rect::new(ui.top_bar_left.x, area.y, ui.top_bar_left.width, 1);
    if left_area.width > 0 {
        let avail_w = left_area.width as usize;
        let focused_tid = state
            .selected_task
            .as_deref()
            .or_else(|| state.open_tabs.first().map(String::as_str));
        let mut left_spans: Vec<Span<'static>> = vec![
            Span::styled(
                format!(" {} ", sym.brand),
                Style::default()
                    .fg(theme.accent)
                    .bg(bar_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "orbit",
                Style::default()
                    .fg(theme.fg)
                    .bg(bar_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" / ", Style::default().fg(theme.muted).bg(bar_bg)),
        ];
        let mut used: usize = left_spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();

        if let Some(tid) = focused_tid {
            let t = state.status.tasks.iter().find(|t| t.task == tid);
            let raw_state = t.map(|t| t.state.as_str()).unwrap_or("ready");
            let stage_name = state
                .selected_v5_task
                .as_ref()
                .map(|v5| v5.stage.as_str())
                .or_else(|| t.map(|t| t.stage.as_str()))
                .unwrap_or("");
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
            } else if matches!(raw_state, "ready" | "idle") {
                sym.dot_on
            } else {
                sym.state_icon(display_state)
            };
            let icon_color = theme.state_color(display_state);
            let missing_ws = state.task_workspace_missing(tid);
            let alert_txt = if missing_ws {
                if state.ascii {
                    " ! missing ws"
                } else {
                    " ⚠ missing ws"
                }
            } else {
                ""
            };
            let alert_w = UnicodeWidthStr::width(alert_txt);
            let stage_str = if stage_name.is_empty() {
                String::new()
            } else {
                format!(" {stage_name}")
            };

            let rem = avail_w.saturating_sub(used);
            // Reserve room for `[● <tid>]`
            let icon_w = UnicodeWidthStr::width(icon);
            let chip_chrome = icon_w + 4; // `[` + icon + ` ` + `]`
            let name_budget = rem.saturating_sub(chip_chrome + alert_w).max(1);
            let name = truncate_display(tid, name_budget, state.ascii);
            let chip_w = chip_chrome + UnicodeWidthStr::width(name.as_str());
            if used + chip_w <= avail_w {
                left_spans.push(Span::styled(
                    "[",
                    Style::default().fg(theme.border_subtle).bg(theme.surface_2),
                ));
                left_spans.push(Span::styled(
                    format!("{icon} "),
                    Style::default()
                        .fg(icon_color)
                        .bg(theme.surface_2)
                        .add_modifier(Modifier::BOLD),
                ));
                left_spans.push(Span::styled(
                    name,
                    Style::default()
                        .fg(theme.selected_fg)
                        .bg(theme.surface_2)
                        .add_modifier(Modifier::BOLD),
                ));
                left_spans.push(Span::styled(
                    "]",
                    Style::default().fg(theme.border_subtle).bg(theme.surface_2),
                ));
                used += chip_w;
            }
            if !stage_str.is_empty() && used + 4 < avail_w {
                let stage_budget = avail_w.saturating_sub(used + alert_w);
                if stage_budget >= 4 {
                    let st_trim = truncate_display(&stage_str, stage_budget, state.ascii);
                    used += UnicodeWidthStr::width(st_trim.as_str());
                    left_spans.push(Span::styled(
                        st_trim,
                        Style::default().fg(theme.muted).bg(bar_bg),
                    ));
                }
            }
            if alert_w > 0 && used + alert_w <= avail_w {
                left_spans.push(Span::styled(
                    alert_txt,
                    Style::default()
                        .fg(theme.error)
                        .bg(bar_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
        } else {
            left_spans.push(Span::styled(
                "[no task]",
                Style::default().fg(theme.muted).bg(bar_bg),
            ));
        }

        frame.render_widget(
            Paragraph::new(Line::from(left_spans)).style(bar_style),
            left_area,
        );
    }

    // Right zone: four capsule tabs (` Board  Agents  Files  Diff `), active tab in `surface_2` + `border_focus`.
    let right_area = Rect::new(ui.top_bar_right.x, area.y, ui.top_bar_right.width, 1);
    if right_area.width > 0 {
        let live_has_running = state.live.has_running_role();
        let live_lbl = if live_has_running {
            format!(" {} {} ", state.lang.tab_live(), sym.dot_on)
        } else {
            format!(" {} ", state.lang.tab_live())
        };
        let modes: [(ViewMode, String); 4] = [
            (ViewMode::Board, format!(" {} ", state.lang.tab_board())),
            (ViewMode::Live, live_lbl),
            (ViewMode::Files, format!(" {} ", state.lang.tab_files())),
            (ViewMode::Diff, format!(" {} ", state.lang.tab_diff())),
        ];
        let gap_str = " ".repeat(ui.top_bar_mode_gap as usize);
        let mut right_spans: Vec<Span<'static>> = Vec::new();
        for (idx, (mode, label)) in modes.into_iter().enumerate() {
            if idx > 0 {
                right_spans.push(Span::styled(gap_str.clone(), bar_style));
            }
            let active = state.active_mode == mode;
            let style = if active {
                theme.active_tab_capsule_style()
            } else {
                Style::default().fg(theme.muted).bg(bar_bg)
            };
            right_spans.push(Span::styled(label, style));
        }
        right_spans.push(Span::styled(" ", bar_style));

        frame.render_widget(
            Paragraph::new(Line::from(right_spans)).style(bar_style),
            right_area,
        );
    }
}

fn render_status_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let sep = if state.ascii { " | " } else { " · " };
    let bar_bg = theme.surface_bar;

    let abnormal_cas: Option<(&str, String, ratatui::style::Color)> = match &state.cas_badge {
        CasBadge::Ok => None,
        CasBadge::Busy => Some((sym.blocked, "CAS BUSY".to_string(), theme.warning)),
        CasBadge::Stale => Some((sym.error, "CAS STALE".to_string(), theme.error)),
        CasBadge::ReadOnly => Some((sym.blocked, "READONLY".to_string(), theme.badge_protected)),
        CasBadge::Error(e) => Some((sym.error, format!("ERR {e}"), theme.error)),
    };

    // Constant bottom-left status cluster: `● orbitd · ● termd · auto-wake <x>/<y>`
    let mut left_spans: Vec<Span<'static>> = Vec::new();
    let compact_bar = area.width < 64;
    let daemon_lbl = layout::daemon_status_chip_label(state);
    let daemon_col = if state.live_runtime.daemon_running {
        theme.success
    } else if state.live_runtime.daemon_pid.is_some() {
        theme.warning
    } else {
        theme.muted
    };
    left_spans.push(Span::styled(" ", theme.bar_style()));
    left_spans.push(Span::styled(
        daemon_lbl,
        Style::default()
            .fg(daemon_col)
            .bg(bar_bg)
            .add_modifier(Modifier::BOLD),
    ));
    if let Some(termd_lbl) = layout::termd_status_chip_label(state) {
        let mut termd_style = Style::default()
            .fg(if state.termd_connected {
                theme.success
            } else {
                theme.muted
            })
            .bg(bar_bg);
        if state.termd_connected {
            termd_style = termd_style.add_modifier(Modifier::BOLD);
        }
        left_spans.push(Span::styled(
            sep,
            Style::default().fg(theme.border_subtle).bg(bar_bg),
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
        let mut mode_style = Style::default().fg(mode_col).bg(bar_bg);
        if mode_bold {
            mode_style = mode_style.add_modifier(Modifier::BOLD);
        }
        left_spans.push(Span::styled(
            sep,
            Style::default().fg(theme.border_subtle).bg(bar_bg),
        ));
        left_spans.push(Span::styled(mode_lbl, mode_style));
    }

    // Only show `acp: N` when ACP count > 0 (hide `acp: 0 connected` and duplicate task-idle list).
    if state.active_mode == ViewMode::Live {
        let acp_n = state.live.connected_acp_count();
        if acp_n > 0 {
            left_spans.push(Span::styled(
                sep,
                Style::default().fg(theme.border_subtle).bg(bar_bg),
            ));
            left_spans.push(Span::styled(
                format!("acp: {acp_n}"),
                Style::default().fg(theme.info).bg(bar_bg),
            ));
        }
    }

    if let Some((cas_icon, cas_text, cas_color)) = abnormal_cas {
        left_spans.push(Span::styled(
            sep,
            Style::default().fg(theme.border_subtle).bg(bar_bg),
        ));
        left_spans.push(Span::styled(
            format!("{cas_icon} {cas_text}"),
            Style::default()
                .fg(cas_color)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    // When the floating bottom-right toast pill is rendered (`modal.is_none()` and viewport
    // wide/tall enough), omit duplicate inline text so status-bar chips & hints stay clean.
    let show_inline_toast = state.toast.is_some()
        && (state.modal.is_some() || area.width < 44 || state.terminal_size.1 < 8);
    if show_inline_toast && let Some(ref toast) = state.toast {
        let color = match toast.level {
            ToastLevel::Info => theme.info,
            ToastLevel::Warn => theme.warning,
            ToastLevel::Error => theme.error,
        };
        left_spans.push(Span::styled(
            sep,
            Style::default().fg(theme.border_subtle).bg(bar_bg),
        ));
        left_spans.push(Span::styled(
            toast.text.clone(),
            Style::default()
                .fg(color)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    // Right zone: 3–4 high-frequency shortcuts for current Tab + current mode (driven by `state.keymap`).
    let km = &state.keymap;
    let mouse_chip = if state.mouse_capture {
        "m mouse:on"
    } else {
        "m mouse:off"
    };
    let theme_chip = format!("{} {}", km.cycle_theme.label, theme.kind.as_str());
    let help_lbl = km.open_help.label.as_str();
    let (full_hints, compact_hints) = match state.active_mode {
        ViewMode::Live => {
            if state.selected_native_term_id().is_some() {
                let pfx = km.terminal_prefix.label.as_str();
                let exit_k = km.exit_terminal.label.as_str();
                let bar_k = km.toggle_sidebar.label.as_str();
                let focus_k = km.focus_terminal.label.as_str();
                let spawn_k = km.spawn_seat.label.as_str();
                match state.term_input.mode {
                    crate::input_router::TerminalInputMode::Passthrough => (
                        format!("{pfx} {exit_k} nav{sep}{pfx} {bar_k} bar{sep}{pfx} [ copy "),
                        format!("{pfx} {exit_k} nav "),
                    ),
                    crate::input_router::TerminalInputMode::CopyScrollback => (
                        format!("j/k scroll{sep}y copy{sep}q/Esc live "),
                        "q/Esc live ".to_string(),
                    ),
                    crate::input_router::TerminalInputMode::Navigation => (
                        format!(
                            "{focus_k} focus{sep}{spawn_k} spawn{sep}u retire{sep}i info{sep}{help_lbl} help "
                        ),
                        format!("{spawn_k} spawn{sep}u retire{sep}{help_lbl} help "),
                    ),
                }
            } else {
                let spawn_k = km.spawn_seat.label.as_str();
                (
                    format!(
                        "{spawn_k} spawn{sep}u retire{sep}m view{sep}f follow{sep}{help_lbl} help "
                    ),
                    format!("{spawn_k} spawn{sep}u retire{sep}{help_lbl} help "),
                )
            }
        }
        ViewMode::Files => {
            let diff_k = km.open_diff.label.as_str();
            (
                format!("f find{sep}{diff_k} diff{sep}/ search{sep}{help_lbl} help "),
                format!("f find{sep}{help_lbl} help "),
            )
        }
        ViewMode::Diff => (
            format!("g scope{sep}m tree/br{sep}v split{sep}H hist{sep}{help_lbl} help "),
            format!("g scope{sep}{help_lbl} help "),
        ),
        ViewMode::Board => (
            format!("q quit{sep}{mouse_chip}{sep}{theme_chip}{sep}{help_lbl} help "),
            format!("q quit{sep}{help_lbl} help "),
        ),
    };
    let short_hints = format!("q quit{sep}{help_lbl} help ");
    let tiny_hints = format!("{help_lbl} help ");

    let left_w: usize = left_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let total_w = area.width as usize;

    let right_text = if show_inline_toast {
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
            Style::default().fg(theme.muted).bg(bar_bg),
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
/// Word-boundary-aware styled span wrapper (falls back to character-boundary only when a
/// single unbroken token exceeds `max_width`).
pub fn wrap_styled_spans(spans: &[Span<'static>], max_width: usize) -> Vec<Vec<Span<'static>>> {
    if max_width == 0 {
        return vec![spans.to_vec()];
    }
    if spans.is_empty() {
        return vec![Vec::new()];
    }
    // Flatten into styled `(char, width, Style)` units so word boundaries work cleanly across
    // span transitions (`**bold**`, `` `code` ``, colored keys, etc.).
    let mut cells: Vec<(char, usize, Style)> = Vec::new();
    for span in spans {
        for ch in span.content.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            cells.push((ch, w, span.style));
        }
    }
    if cells.is_empty() {
        return vec![Vec::new()];
    }
    let total_w: usize = cells.iter().map(|(_, w, _)| *w).sum();
    if total_w <= max_width {
        return vec![spans.to_vec()];
    }

    let push_slice = |slice: &[(char, usize, Style)]| -> Vec<Span<'static>> {
        let mut out: Vec<Span<'static>> = Vec::new();
        for &(ch, _, style) in slice {
            if let Some(last) = out.last_mut()
                && last.style == style
            {
                last.content.to_mut().push(ch);
            } else {
                out.push(Span::styled(ch.to_string(), style));
            }
        }
        out
    };

    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut start = 0usize;
    while start < cells.len() {
        let mut end = start;
        let mut used = 0usize;
        let mut last_break: Option<usize> = None;
        while end < cells.len() {
            let (ch, w, _) = cells[end];
            if used + w > max_width && used > 0 {
                break;
            }
            used += w;
            end += 1;
            if ch.is_whitespace() && end > start {
                last_break = Some(end);
            }
        }
        if end < cells.len() {
            // Prefer breaking right after the last whitespace inside the line (unless it would
            // leave only leading indentation spaces).
            if let Some(brk) = last_break
                && cells[start..brk].iter().any(|(c, _, _)| !c.is_whitespace())
            {
                let mut trim_end = brk;
                while trim_end > start && cells[trim_end - 1].0.is_whitespace() {
                    trim_end -= 1;
                }
                lines.push(push_slice(&cells[start..trim_end]));
                start = brk;
                while start < cells.len() && cells[start].0.is_whitespace() {
                    start += 1;
                }
                continue;
            }
        }
        lines.push(push_slice(&cells[start..end]));
        start = end;
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    lines
}

/// Wrap a rendered Markdown line with clean hanging indentation for bulleted/task-list items
/// (`  • ...`, `  - ...`, `  [x] ...`, `  [ ] ...`) so wrapped continuations align cleanly.
pub fn wrap_markdown_line_spans(
    spans: &[Span<'static>],
    max_width: usize,
) -> Vec<Vec<Span<'static>>> {
    if max_width == 0 || spans.is_empty() {
        return vec![spans.to_vec()];
    }
    let total_w: usize = spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    if total_w <= max_width {
        return vec![spans.to_vec()];
    }
    let indent_w = spans
        .first()
        .and_then(|s| {
            let txt = s.content.as_ref();
            let is_bullet = txt.starts_with("  • ")
                || txt.starts_with("  - ")
                || txt.starts_with("  [x] ")
                || txt.starts_with("  [ ] ");
            is_bullet.then(|| UnicodeWidthStr::width(txt))
        })
        .filter(|&w| w > 0 && w + 8 < max_width);

    let Some(indent_w) = indent_w else {
        return wrap_styled_spans(spans, max_width);
    };

    let first_prefix = spans[0].clone();
    let rest = &spans[1..];
    let body_w = max_width.saturating_sub(indent_w).max(8);
    let wrapped_rest = wrap_styled_spans(rest, body_w);
    let mut out = Vec::with_capacity(wrapped_rest.len());
    let pad_span = Span::raw(" ".repeat(indent_w));
    for (idx, mut chunk) in wrapped_rest.into_iter().enumerate() {
        let mut line = Vec::with_capacity(chunk.len() + 1);
        if idx == 0 {
            line.push(first_prefix.clone());
        } else {
            line.push(pad_span.clone());
        }
        line.append(&mut chunk);
        out.push(line);
    }
    out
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
