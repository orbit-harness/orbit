use orbit_core::v4::{is_protected_path, resolve_workspace};
use orbit_core::v5::dag::unresolved_blockers_for_slice;
use orbit_core::v5::schema::{ExecutionMode, LivenessState, TaskStateV5};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, FocusPane, ViewMode};
use crate::layout::UiLayout;
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::views::{hairline_rule_line, themed_pane_block};

pub fn render(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    match state.active_mode {
        ViewMode::Board => {
            render_board_view(state, frame, ui);
        }
        ViewMode::Files => {
            crate::views::files::render(state, frame, ui.main_area);
        }
        ViewMode::Diff => {
            crate::views::diff::render(state, frame, ui.main_area);
        }
    }
}

fn render_board_view(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let focused = state.focus == FocusPane::Main;
    let header_title = build_context_title(state);
    let outer = themed_pane_block(state, header_title, focused);
    frame.render_widget(outer, ui.main_area);

    if let Some(tab_area) = ui.doc_tab_bar {
        render_doc_tab_bar(state, frame, tab_area);
    }

    if let Some(seats_area) = ui.seats_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_role_roster_strip(state, v5, frame, seats_area);
    }

    if let Some(cards_area) = ui.cards_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_pending_cards_strip(state, v5, frame, cards_area);
    }

    if let Some(slices_area) = ui.slices_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_slices_strip(state, v5, frame, slices_area);
    }

    render_document_body(state, frame, ui.board_body);
}

fn build_context_title(state: &AppState) -> String {
    let Some(t) = state.selected_task_summary() else {
        return " Board (no task selected) ".to_string();
    };
    let ws = resolve_workspace(&state.root, &t.workspace);
    let rev: String = t.board_revision.chars().take(8).collect();
    let rev_str = if rev.is_empty() {
        "archived".to_string()
    } else {
        format!("rev:{rev}")
    };
    let protected = state
        .doc_path
        .as_ref()
        .is_some_and(|p| is_protected_path(&state.root, p));
    let mode_badge = if state.readonly {
        "[READONLY]"
    } else if protected {
        "[PROTECTED]"
    } else {
        "[EDIT: e]"
    };
    let storage_badge = if state.selected_v5_task.is_some() || state.v5_active {
        "[v5]"
    } else {
        "[v4]"
    };
    let sym = SymbolSet::for_ascii(state.ascii);
    let sep = sym.separator;

    let mut seat_summary = String::new();
    if let Some(v5) = state.selected_v5_task.as_ref()
        && !v5.seats.is_empty()
    {
        seat_summary.push_str(&format!(" {sep} "));
        for (role, seat) in &v5.seats {
            let badge = match seat.liveness {
                LivenessState::Live => "[live]",
                LivenessState::Unverifiable => "[unverif]",
                LivenessState::Exited => "[exited]",
            };
            seat_summary.push_str(&format!("{role}:{badge} "));
        }
    }

    format!(
        " {} [{}] {storage_badge} stage={} {sep} {rev_str} {mode_badge}{seat_summary}{sep} ws={} ",
        t.task,
        t.state.to_uppercase(),
        t.stage,
        short_path(&ws.path)
    )
}

fn render_doc_tab_bar(state: &AppState, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let docs = state.selected_task_docs();
    let mut spans: Vec<Span> = vec![Span::styled(" ", theme.surface_style())];

    if docs.is_empty() {
        let doc_title = state
            .doc_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Board".to_string());
        spans.push(Span::styled(
            format!(" {doc_title} "),
            theme.accent_pill_style(),
        ));
    } else {
        for (label, doc_kind) in &docs {
            let active = &state.active_doc == doc_kind;
            let st = if active {
                theme.accent_pill_style()
            } else {
                Style::default().fg(theme.muted).bg(theme.surface_bg)
            };
            spans.push(Span::styled(format!(" {label} "), st));
            spans.push(Span::styled(" ", theme.surface_style()));
        }
    }

    let wrap_lbl = if state.wrap_lines {
        "wrap:on"
    } else {
        "wrap:off"
    };
    let right_hint = format!("s: docs · w: {wrap_lbl} ");
    let left_w: usize = spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let right_w = UnicodeWidthStr::width(right_hint.as_str());
    let pad = (area.width as usize).saturating_sub(left_w + right_w);
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), theme.surface_style()));
    }
    if left_w + right_w <= area.width as usize {
        spans.push(Span::styled(
            right_hint,
            Style::default().fg(theme.muted).bg(theme.surface_bg),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(theme.surface_style()),
        area,
    );
}

fn render_role_roster_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);

    let header = hairline_rule_line(
        state,
        "Role Seat Roster",
        "[M] mode · [W] wake · [U] unbind",
        area.width as usize,
        false,
    );

    let mut spans: Vec<Span> = Vec::new();
    let (mode_txt, mode_color) = match v5.execution_mode {
        ExecutionMode::Manual => ("[manual]".to_string(), theme.muted),
        ExecutionMode::AlwaysOn => (
            format!("[always-on hops={}/{}]", v5.hop_count, v5.max_hops),
            theme.success,
        ),
    };
    spans.push(Span::styled(
        format!(" {mode_txt} "),
        Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
    ));
    let (trust_txt, trust_color) = if state.repo_trusted {
        ("[TRUSTED] ", theme.success)
    } else {
        ("[UNTRUSTED] ", theme.warning)
    };
    spans.push(Span::styled(trust_txt, Style::default().fg(trust_color)));
    spans.push(Span::styled(
        format!("{} ", sym.separator),
        Style::default().fg(theme.border),
    ));

    for role in ["planner", "executor", "reviewer", "solo"] {
        let live_rec = state.selected_task_sessions.iter().find(|s| s.role == role);
        let seat_fallback = v5.seats.get(role);
        if let Some(rec) = live_rec {
            let (badge, color) = match rec.liveness {
                LivenessState::Live => ("[live]", theme.success),
                LivenessState::Unverifiable => ("[unverif]", theme.warning),
                LivenessState::Exited => ("[exited]", theme.error),
            };
            let transport = rec.transport.as_str();
            spans.push(Span::styled(
                format!("{role}:{badge}({transport}) "),
                Style::default().fg(color),
            ));
        } else if let Some(seat) = seat_fallback {
            let (badge, color) = match seat.liveness {
                LivenessState::Live => ("[live]", theme.success),
                LivenessState::Unverifiable => ("[unverif]", theme.warning),
                LivenessState::Exited => ("[exited]", theme.error),
            };
            spans.push(Span::styled(
                format!("{role}:{badge} "),
                Style::default().fg(color),
            ));
        } else {
            spans.push(Span::styled(
                format!("{role}:[unbound] "),
                Style::default().fg(theme.muted),
            ));
        }
    }

    frame.render_widget(
        Paragraph::new(vec![header, Line::from(spans)]).style(theme.base_style()),
        area,
    );
}

fn render_pending_cards_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let pending_cards = v5.pending_cards();
    let header = hairline_rule_line(
        state,
        &format!("[!] Pending Decision Cards ({})", pending_cards.len()),
        "press a to answer",
        area.width as usize,
        true,
    );

    let mut lines = Vec::with_capacity(1 + pending_cards.len().min(3));
    lines.push(header);
    for c in pending_cards.iter().take(3) {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" [!] ({}) ", c.kind.kind_name()),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}: ", c.title),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(c.prompt.as_str(), Style::default().fg(theme.fg)),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).style(theme.base_style()), area);
}

fn render_slices_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let header = hairline_rule_line(
        state,
        &format!("Active Slices ({})", v5.slices.len()),
        "",
        area.width as usize,
        false,
    );

    let mut lines = Vec::with_capacity(1 + v5.slices.len().min(4));
    lines.push(header);
    for s in v5.slices.iter().take(4) {
        let blockers = unresolved_blockers_for_slice(v5, s);
        let blocker_txt = if blockers.is_empty() {
            String::new()
        } else {
            format!(" blocked_by:[{}]", blockers.join(","))
        };
        let outcome_txt = s
            .outcome
            .map(|o| format!(" outcome:{}", o.as_str()))
            .unwrap_or_default();
        let owner = s.owner.as_deref().unwrap_or("-");
        let st_color = theme.state_color(s.state.as_str());
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", s.slice_id),
                Style::default().fg(theme.fg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("att#{} ", s.attempt_id),
                Style::default().fg(theme.muted),
            ),
            Span::styled(
                format!("[{}] ", s.state.as_str().to_uppercase()),
                Style::default().fg(st_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("owner={owner}"), Style::default().fg(theme.muted)),
            Span::styled(outcome_txt, Style::default().fg(theme.success)),
            Span::styled(blocker_txt, Style::default().fg(theme.error)),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).style(theme.base_style()), area);
}

fn render_document_body(state: &AppState, frame: &mut Frame, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = &state.theme;
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(area);

    let doc_title = state
        .doc_path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Board".to_string());
    let rule = hairline_rule_line(
        state,
        &doc_title,
        "s: cycle docs · w: wrap",
        split[0].width as usize,
        false,
    );
    frame.render_widget(Paragraph::new(rule).style(theme.base_style()), split[0]);

    let rendered = state.render_document(split[1].width);
    let total_lines = rendered.lines.len();
    let mut para = Paragraph::new(rendered)
        .style(theme.base_style())
        .scroll((state.main_scroll, state.main_h_scroll));
    if state.wrap_lines {
        para = para.wrap(Wrap { trim: false });
    }
    frame.render_widget(para, split[1]);
    if let Some(hit) = crate::layout::ScrollbarHit::from_inner(area) {
        crate::views::render_scrollbar_track(
            frame,
            hit.track,
            state,
            total_lines,
            hit.track.height as usize,
            state.main_scroll as usize,
            state.focus == crate::app::FocusPane::Main,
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
