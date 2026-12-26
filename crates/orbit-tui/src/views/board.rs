use orbit_core::v4::{is_protected_path, resolve_workspace};
use orbit_core::v5::dag::unresolved_blockers_for_slice;
use orbit_core::v5::schema::{ExecutionMode, LivenessState, TaskStateV5};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, BoardDocKind, FocusPane, SearchPane, ViewMode};
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::v5_adapter::{
    RoleActivity, compute_stage_progress_for_path, stage_is_completed_with_progress,
    stage_number_from_stem,
};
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
        ViewMode::Live => {
            crate::views::live::render(state, frame, ui);
        }
    }
}

fn render_board_view(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let focused = state.focus == FocusPane::Main;
    let header_title = build_context_title(state, ui);
    let _inner = render_pane_frame(state, frame, ui.main_area, &header_title, focused);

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
    let doc_name = state
        .doc_path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "state.md".to_string());
    // Only surface storage engine tag when viewing legacy v4 tasks (keep v5 clean).
    let legacy_tag = if state.selected_v5_task.is_none() && !state.v5_active {
        format!("{sep}v4")
    } else {
        String::new()
    };
    // Include compact mode/trust tag in title when Roster strip is absent (e.g. non-state doc or unbound task)
    let mode_tag = if ui.seats_strip.is_none()
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        format!("{sep}{}", format_runtime_mode_plain(state, v5))
    } else {
        String::new()
    };
    // Surface live stage progress pill when viewing a stage plan (`stages/NN_*.md`) or `state.md`.
    let stage_progress_tag = state
        .selected_v5_task
        .as_ref()
        .and_then(|v5| {
            let (owned_path, stem) = match &state.active_doc {
                BoardDocKind::Stage(p) | BoardDocKind::File(p) => {
                    let is_stage = p
                        .parent()
                        .and_then(|d| d.file_name())
                        .is_some_and(|n| n == "stages");
                    if !is_stage {
                        return None;
                    }
                    let stem = p.file_stem()?.to_string_lossy().to_string();
                    (Some(p.clone()), stem)
                }
                BoardDocKind::State => {
                    let candidate = state.root.join(format!(
                        ".orbit/tasks/{}/stages/{}.md",
                        v5.task_id, v5.stage
                    ));
                    (candidate.is_file().then_some(candidate), v5.stage.clone())
                }
                _ => return None,
            };
            let prog = compute_stage_progress_for_path(v5, owned_path.as_deref(), &stem);
            if let Some(p) = prog.as_ref() {
                return Some(format!("{sep}{}", p.header_badge(state.ascii)));
            }
            if stage_is_completed_with_progress(v5, &stem, prog.as_ref())
                && let Some(num) = stage_number_from_stem(&stem)
            {
                return Some(format!("{sep}Stage {num:02}: done"));
            }
            None
        })
        .unwrap_or_default();
    let pos_tag = board_scroll_badge(state, ui);

    format!(
        "{doc_name}{legacy_tag}{stage_progress_tag}{mode_tag}{sep}{edit_tag}{sep}{pos_tag}{sep}{}",
        short_path(&ws.path)
    )
}

fn format_runtime_mode_plain(state: &AppState, v5: &TaskStateV5) -> String {
    let sym = SymbolSet::for_ascii(state.ascii);
    let sep = if state.ascii { " | " } else { " · " };
    let trust_lbl = if state.repo_trusted {
        "trusted"
    } else {
        "untrusted"
    };
    match v5.execution_mode {
        ExecutionMode::AlwaysOn => {
            let (d_icon, d_lbl) = if state.live_runtime.daemon_running {
                (sym.running, "orbitd")
            } else {
                (sym.blocked, "orbitd stopped")
            };
            let limit_suffix = if v5.hop_count >= v5.max_hops {
                " (limit)"
            } else {
                ""
            };
            format!(
                "{d_icon} {d_lbl}{sep}always-on · wakes {}/{}{limit_suffix}{sep}{trust_lbl}",
                v5.hop_count, v5.max_hops
            )
        }
        ExecutionMode::Manual => format!("manual{sep}{trust_lbl}"),
    }
}

fn board_scroll_badge(state: &AppState, ui: &UiLayout) -> String {
    let total = state.board_total_lines(ui.board_body.width);
    let viewport = state.board_viewport_height(ui);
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

fn render_pending_cards_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let pending_cards = v5.pending_cards();
    let header = section_header_line(
        state,
        &format!(
            "{} {} ({})",
            sym.blocked,
            state.lang.pending_cards_title(),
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
    let sep = if state.ascii { " | " } else { " · " };

    // Left: bold Role Seat Roster + live daemon/mode/trust badge; Right: muted action hints
    let mut header_spans: Vec<Span<'static>> = vec![Span::styled(
        state.lang.role_roster_title(),
        Style::default()
            .fg(theme.accent)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    )];
    header_spans.push(Span::styled("   ", Style::default().bg(bg)));
    match v5.execution_mode {
        ExecutionMode::AlwaysOn => {
            let (d_icon, d_lbl, d_col) = if state.live_runtime.daemon_running {
                (sym.running, "orbitd", theme.success)
            } else {
                (sym.blocked, "orbitd stopped", theme.warning)
            };
            header_spans.push(Span::styled(
                format!("{d_icon} {d_lbl}"),
                Style::default().fg(d_col).bg(bg),
            ));
            header_spans.push(Span::styled(sep, Style::default().fg(theme.muted).bg(bg)));
            let at_limit = v5.hop_count >= v5.max_hops;
            let (ao_label, ao_color) = if at_limit {
                (
                    format!(
                        "{} always-on · wakes {}/{} (limit)",
                        sym.blocked, v5.hop_count, v5.max_hops
                    ),
                    theme.warning,
                )
            } else {
                (
                    format!("always-on · wakes {}/{}", v5.hop_count, v5.max_hops),
                    theme.success,
                )
            };
            header_spans.push(Span::styled(
                ao_label,
                Style::default()
                    .fg(ao_color)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        ExecutionMode::Manual => {
            header_spans.push(Span::styled(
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
    header_spans.push(Span::styled(sep, Style::default().fg(theme.muted).bg(bg)));
    header_spans.push(Span::styled(
        trust_lbl,
        Style::default().fg(trust_col).bg(bg),
    ));

    let right_hint = "M mode · W wake · U unbind ";
    let left_w: usize = header_spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let right_w = UnicodeWidthStr::width(right_hint);
    let total_w = area.width as usize;
    if left_w + right_w < total_w {
        let pad = total_w.saturating_sub(left_w + right_w);
        header_spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
        header_spans.push(Span::styled(
            right_hint,
            Style::default().fg(theme.muted).bg(bg),
        ));
    }
    let header = Line::from(header_spans);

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
            let detail = if let Some(h) = rec.handle.as_deref() {
                format!(" {h}")
            } else if rec.transport == orbit_core::v5::sessions::TransportKind::Acp {
                let short_sid = rec
                    .acp_session_id
                    .as_deref()
                    .map(|s| s.chars().take(8).collect::<String>())
                    .unwrap_or_default();
                let model_suffix = rec
                    .model
                    .as_deref()
                    .map(|m| format!(" ({m})"))
                    .unwrap_or_default();
                if short_sid.is_empty() {
                    model_suffix
                } else if state.ascii {
                    format!(" {short_sid}{model_suffix}")
                } else {
                    format!(" · {short_sid}{model_suffix}")
                }
            } else {
                String::new()
            };
            (
                rec.session_id.clone(),
                format!("{}{detail}", rec.transport.as_str()),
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
        let icon = if activity == RoleActivity::Working {
            sym.working_spinner(state.anim_frame)
        } else {
            sym.state_icon(status_lbl)
        };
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
        &format!("{} ({total})", state.lang.active_slices_title()),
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
        let icon = if st_str == "running" {
            sym.working_spinner(state.anim_frame)
        } else {
            sym.state_icon(st_str)
        };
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
    let content_w = AppState::board_content_width(content_area.width);
    let mut rendered = state.render_document(content_w);
    if matches!(state.active_doc, BoardDocKind::State) {
        let sym = SymbolSet::for_ascii(state.ascii);
        if !state.live_runtime.in_flight_roles.is_empty() {
            let roles_txt = state.live_runtime.in_flight_roles.join(", ");
            if let Some(state_line) = rendered
                .lines
                .iter_mut()
                .find(|line| line.spans.iter().any(|s| s.content.as_ref() == "State: "))
            {
                state_line
                    .spans
                    .push(Span::styled("  ", Style::default().bg(theme.panel_bg)));
                state_line.spans.push(Span::styled(
                    format!(
                        "{} running ({roles_txt})",
                        sym.working_spinner(state.anim_frame)
                    ),
                    Style::default()
                        .fg(theme.accent)
                        .bg(theme.panel_bg)
                        .add_modifier(Modifier::BOLD),
                ));
                if state.wrap_lines {
                    state_line.spans =
                        crate::views::truncate_styled_spans(&state_line.spans, content_w as usize);
                }
            }
        }
        if let Some(v5) = state.selected_v5_task.as_ref()
            && let Some(prog) = {
                let candidate = state.root.join(format!(
                    ".orbit/tasks/{}/stages/{}.md",
                    v5.task_id, v5.stage
                ));
                let sp = candidate.is_file().then_some(candidate);
                compute_stage_progress_for_path(v5, sp.as_deref(), &v5.stage)
            }
            && let Some(stage_line) = rendered
                .lines
                .iter_mut()
                .find(|line| line.spans.iter().any(|s| s.content.as_ref() == "Stage: "))
        {
            let (icon, col, label) = if !prog.running_codes.is_empty() {
                (
                    sym.running,
                    theme.accent,
                    format!(
                        "{} running {}",
                        prog.short_ratio(),
                        prog.running_codes.join(",")
                    ),
                )
            } else if !prog.blocked_codes.is_empty() {
                (
                    sym.blocked,
                    theme.warning,
                    format!(
                        "{} blocked {}",
                        prog.short_ratio(),
                        prog.blocked_codes.join(",")
                    ),
                )
            } else if prog.is_all_done() {
                (
                    sym.done,
                    theme.success,
                    format!("{} slices done", prog.short_ratio()),
                )
            } else {
                (
                    sym.running,
                    theme.info,
                    format!("{} slices", prog.short_ratio()),
                )
            };
            stage_line
                .spans
                .push(Span::styled("  ", Style::default().bg(theme.panel_bg)));
            stage_line.spans.push(Span::styled(
                format!("{icon} {label}"),
                Style::default()
                    .fg(col)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD),
            ));
            if state.wrap_lines {
                stage_line.spans =
                    crate::views::truncate_styled_spans(&stage_line.spans, content_w as usize);
            }
        }
    }
    if let Some(q) = state.search_query_for(SearchPane::Board) {
        for line in &mut rendered.lines {
            *line = apply_search_highlight_line(line, Some(q), theme);
        }
    }
    let total_lines = rendered.lines.len();
    let vp = content_area.height as usize;
    let has_scrollbar = total_lines > vp && content_area.width > 1;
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
    let max_scroll = total_lines.saturating_sub(vp);
    let scroll_y = (state.main_scroll as usize).min(max_scroll);
    let visible_end = (scroll_y + vp).min(total_lines);
    let visible_lines: Vec<Line<'static>> = if scroll_y < total_lines {
        rendered.lines[scroll_y..visible_end].to_vec()
    } else {
        Vec::new()
    };

    let h_scroll = if state.wrap_lines {
        0
    } else {
        state.main_h_scroll
    };
    let para = Paragraph::new(visible_lines)
        .style(theme.panel_style())
        .scroll((0, h_scroll));
    frame.render_widget(para, text_area);
    if let Some(sa) = search_area {
        render_search_bar(state, frame, sa, SearchPane::Board);
    }

    if let Some(hit) = crate::layout::ScrollbarHit::from_inner(content_area) {
        render_scrollbar_track(
            frame,
            hit.track,
            state,
            total_lines,
            vp,
            scroll_y,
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
