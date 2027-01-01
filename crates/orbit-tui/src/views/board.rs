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
use crate::views::shell::{
    render_main_frame, render_main_header, render_surface_card, split_main_header,
};
use crate::views::{
    apply_search_highlight_line, render_scrollbar_track, render_search_bar, section_header_line,
    truncate_display,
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
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let focused = state.focus == FocusPane::Main;
    let header_title = build_context_title(state, ui);
    let outer_inner = render_main_frame(state, frame, ui.main_area, focused);
    let (header_opt, _) = split_main_header(outer_inner);

    if let Some(hdr) = header_opt {
        let task_prefix = state
            .selected_task
            .as_deref()
            .map(|t| format!(" {t} · "))
            .unwrap_or_else(|| " ".to_string());
        let left_spans = vec![
            Span::styled(
                task_prefix,
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.surface_1)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                header_title,
                Style::default().fg(theme.fg).bg(theme.surface_1),
            ),
        ];
        let right_spans = if let Some(t) = state.selected_task_summary() {
            let st_str = t.state.as_str();
            let col = theme.state_color(st_str);
            let icon = if state.live_runtime.is_any_role_working() {
                sym.working_spinner(state.anim_frame)
            } else {
                sym.state_icon(st_str)
            };
            vec![
                Span::styled(
                    format!(" {icon} {st_str} "),
                    Style::default()
                        .fg(col)
                        .bg(theme.surface_2)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ", Style::default().bg(theme.surface_1)),
            ]
        } else {
            Vec::new()
        };
        render_main_header(frame, hdr, left_spans, right_spans, theme);
    }

    if let Some(goal_area) = ui.board_goal_card
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_goal_and_approvals_card(state, v5, frame, goal_area);
    } else if let Some(cards_area) = ui.cards_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        render_pending_cards_strip(state, v5, frame, cards_area);
    }

    if let Some(seats_area) = ui.seats_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        if ui.board_goal_card.is_some() {
            let inner = render_surface_card(
                state,
                frame,
                seats_area,
                state.lang.role_roster_title(),
                "click seat -> Agents",
                theme.accent,
            );
            render_role_roster_rows(state, v5, frame, inner, false);
        } else {
            render_role_roster_strip(state, v5, frame, seats_area);
        }
    }

    if let Some(slices_area) = ui.slices_strip
        && let Some(v5) = state.selected_v5_task.as_ref()
    {
        if ui.board_goal_card.is_some() {
            let total = v5.slices.len();
            let done_n = v5
                .slices
                .iter()
                .filter(|s| s.state.as_str() == "done")
                .count();
            let active_n = total.saturating_sub(done_n);
            let card_title = if state.show_all_slices {
                format!("All Slices ({total})")
            } else {
                format!("{} ({active_n})", state.lang.active_slices_title())
            };
            let hint = if done_n > 0 {
                format!("{done_n} done · z toggle")
            } else {
                "z toggle".to_string()
            };
            let inner =
                render_surface_card(state, frame, slices_area, &card_title, &hint, theme.info);
            render_slices_rows(state, v5, frame, inner);
        } else {
            render_slices_strip(state, v5, frame, slices_area);
        }
    }

    if let Some(coord_card) = ui.board_body_card {
        let _ = render_surface_card(
            state,
            frame,
            coord_card,
            "Recent Coordination",
            "j/k scroll · / search",
            theme.accent,
        );
    }

    render_document_body(state, frame, ui);
}

fn render_goal_and_approvals_card(
    state: &AppState,
    v5: &TaskStateV5,
    frame: &mut Frame,
    area: Rect,
) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let pending_cards = crate::v5_adapter::board_pending_cards(v5);
    let (title, hint, accent) = if pending_cards.is_empty() {
        (
            format!("Goal · {}", v5.stage),
            format!("next: {}", truncate_display(&v5.next, 24, state.ascii)),
            theme.accent,
        )
    } else {
        (
            format!(
                "{} {} ({})",
                sym.blocked,
                state.lang.pending_cards_title(),
                pending_cards.len()
            ),
            "a answer".to_string(),
            theme.warning,
        )
    };
    let inner = render_surface_card(state, frame, area, &title, &hint, accent);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let bg = theme.surface_1;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let goal_w = inner.width.saturating_sub(2).max(8) as usize;
    let pending_take = pending_cards.len().min(4);
    let max_goal_lines = (inner.height as usize).saturating_sub(pending_take).max(1);
    let goal_raw = if v5.goal.trim().is_empty() {
        "(no goal set)"
    } else {
        v5.goal.trim()
    };
    let goal_spans = vec![Span::styled(
        goal_raw.to_string(),
        Style::default().fg(theme.fg).bg(bg),
    )];
    let wrapped_goal = crate::views::wrap_styled_spans(&goal_spans, goal_w);
    for (idx, chunk) in wrapped_goal.into_iter().take(max_goal_lines).enumerate() {
        let mut row = vec![Span::styled(" ", Style::default().bg(bg))];
        if idx + 1 == max_goal_lines && max_goal_lines == 1 && goal_raw.len() > goal_w {
            let trimmed = truncate_display(goal_raw, goal_w, state.ascii);
            row.push(Span::styled(trimmed, Style::default().fg(theme.fg).bg(bg)));
        } else {
            row.extend(chunk);
        }
        lines.push(Line::from(row));
    }
    for c in pending_cards.iter().take(4) {
        let prompt = truncate_display(
            &format!("{}: {}", c.title, c.prompt),
            inner.width.saturating_sub(14) as usize,
            state.ascii,
        );
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} {} ", sym.blocked, c.kind.kind_name()),
                Style::default()
                    .fg(theme.warning)
                    .bg(theme.surface_2)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(bg)),
            Span::styled(prompt, Style::default().fg(theme.fg).bg(bg)),
        ]));
    }
    frame.render_widget(Paragraph::new(lines).style(theme.surface_1_style()), inner);
}

pub(crate) fn load_recent_effects_lines(
    root: &std::path::Path,
    task_id: &str,
    theme: &Theme,
    sym: &SymbolSet,
    max_width: usize,
    ascii: bool,
) -> Vec<Line<'static>> {
    let path = root.join(format!(".orbit/tasks/{task_id}/effects.jsonl"));
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let bg = theme.surface_1;
    let mut parsed: Vec<(String, String, String)> = Vec::new();
    for line in raw.lines().rev().take(6) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let kind = val
                .get("kind")
                .or_else(|| val.get("effect_type"))
                .or_else(|| val.get("event"))
                .and_then(|v| v.as_str())
                .unwrap_or("effect")
                .to_string();
            let role = val
                .get("target_role")
                .or_else(|| val.get("role"))
                .or_else(|| val.get("by"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let summary = val
                .get("summary")
                .or_else(|| val.get("status"))
                .or_else(|| val.get("msg"))
                .or_else(|| val.get("reason"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            parsed.push((kind, role, summary));
        }
    }
    if parsed.is_empty() {
        return Vec::new();
    }
    let sep = if ascii { " | " } else { " · " };
    let mut out = Vec::with_capacity(parsed.len() + 1);
    for (kind, role, summary) in parsed {
        let col = if role.is_empty() {
            theme.info
        } else {
            theme.role_color(&role)
        };
        let detail = if role.is_empty() {
            summary
        } else if summary.is_empty() {
            role
        } else {
            format!("{role}{sep}{summary}")
        };
        let body = truncate_display(&detail, max_width.saturating_sub(kind.len() + 6), ascii);
        out.push(Line::from(vec![
            Span::styled(format!(" {} ", sym.bullet), Style::default().fg(col).bg(bg)),
            Span::styled(
                format!("{kind} "),
                Style::default().fg(col).bg(bg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(body, Style::default().fg(theme.muted).bg(bg)),
        ]));
    }
    out.push(Line::styled("", Style::default().bg(bg)));
    out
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
        format!("{sep}READONLY")
    } else if !protected {
        format!("{sep}e: edit")
    } else {
        String::new()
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
    // Include compact mode tag in title when Roster strip is absent (e.g. non-state doc or unbound task)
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
    let warn_sym = if state.ascii { "!" } else { "⚠" };
    // Only surface worktree branch when bound to a non-main linked worktree (or if workspace is missing);
    // main-checkout shared ownership lives cleanly in the 2-level WORKTREES rail.
    let branch_tag = if ws.warning.is_some() {
        format!("{sep}{warn_sym} missing ws")
    } else if let Some(wt) = state.task_worktree_summary(&t.task)
        && !wt.is_main
    {
        let br = wt
            .branch
            .as_deref()
            .unwrap_or(if wt.detached { "detached" } else { "" });
        if br.is_empty() {
            String::new()
        } else {
            format!("{sep}[{br}]")
        }
    } else {
        String::new()
    };
    let scope_tag = state
        .selected_v5_task
        .as_ref()
        .map(|v5| v5.write_scope.trim())
        .filter(|s| !s.is_empty())
        .map(|s| format!("{sep}scope: {s}"))
        .unwrap_or_default();

    format!("{doc_name}{legacy_tag}{stage_progress_tag}{mode_tag}{edit_tag}{branch_tag}{scope_tag}")
}

fn format_runtime_mode_plain(_state: &AppState, v5: &TaskStateV5) -> String {
    match v5.execution_mode {
        ExecutionMode::AlwaysOn => {
            let limit_suffix = if v5.hop_count >= v5.max_hops {
                " (limit)"
            } else {
                ""
            };
            format!(
                "auto-wake · wakes {}/{}{limit_suffix}",
                v5.hop_count, v5.max_hops
            )
        }
        ExecutionMode::Manual => "manual".to_string(),
    }
}

fn render_pending_cards_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let pending_cards = crate::v5_adapter::board_pending_cards(v5);
    if pending_cards.is_empty() {
        return;
    }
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

fn activity_label(
    activity: RoleActivity,
    compact: bool,
    lang: crate::i18n::UiLang,
    sep: &str,
) -> String {
    match activity {
        RoleActivity::Stalled => {
            let cause = if compact {
                format!("{sep}compact")
            } else {
                String::new()
            };
            format!("[stalled{cause}{sep}{}]", lang.resume_seat())
        }
        RoleActivity::Crashed => "[crashed]".into(),
        _ => activity.label().to_owned(),
    }
}

fn render_role_roster_strip(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    render_role_roster_rows(state, v5, frame, area, true);
}

fn render_role_roster_rows(
    state: &AppState,
    v5: &TaskStateV5,
    frame: &mut Frame,
    area: Rect,
    include_header: bool,
) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let bg = theme.surface_1;
    let sep = if state.ascii { " | " } else { " · " };

    let roles = state.displayed_roster_roles();
    let mut lines = Vec::with_capacity(usize::from(include_header) + roles.len() + 1);
    if include_header {
        lines.push(Line::from(vec![Span::styled(
            state.lang.role_roster_title(),
            Style::default()
                .fg(theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        )]));
    }

    for role in roles {
        let live_rec = state
            .selected_task_sessions
            .iter()
            .find(|s| s.seat_key() == role || s.role == role);
        let seat_fb = v5.seats.get(&role);
        let base_role = role.split(':').next().unwrap_or(role.as_str());
        let role_col = theme.role_color(base_role);
        let activity = state
            .live_runtime
            .role_activity
            .get(&role)
            .or_else(|| state.live_runtime.role_activity.get(base_role))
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

        let (session_lbl, transport_name, transport_detail) = if let Some(rec) = live_rec {
            let detail = if let Some(h) = rec.handle.as_deref() {
                if rec.transport == orbit_core::v5::sessions::TransportKind::NativeTermd {
                    rec.harness
                        .as_deref()
                        .map(|hn| format!(" ({hn})"))
                        .unwrap_or_default()
                } else {
                    format!(" {h}")
                }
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
                rec.transport.as_str().to_string(),
                detail,
            )
        } else if let Some(seat) = seat_fb {
            (
                seat.session_id.clone(),
                seat.transport.clone().unwrap_or_default(),
                String::new(),
            )
        } else {
            ("-".to_string(), "unbound".to_string(), String::new())
        };

        let is_termd = transport_name == "native_termd";
        let transport_display = match transport_name.as_str() {
            "native_termd" => format!("{} termd", sym.dot_on),
            "rex_block" => format!("{} rex", sym.dot_off),
            "herdr_pane" => format!("{} herdr", sym.dot_off),
            "tmux_pane" => format!("{} tmux", sym.dot_off),
            other => other.to_string(),
        };
        let transport_style = match transport_name.as_str() {
            "native_termd" => Style::default()
                .fg(theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
            "acp" => Style::default()
                .fg(theme.info)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
            "rex_block" | "herdr_pane" | "tmux_pane" => Style::default().fg(theme.muted).bg(bg),
            "pi_rpc" | "orbit_pty" => Style::default()
                .fg(theme.badge_protected)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
            _ => Style::default().fg(theme.muted).bg(bg),
        };
        let acp_perm_roles = crate::v5_adapter::pending_acp_permission_roles(v5);

        let status = state.live_runtime.seat_status_detail.get(&role);
        let status_lbl = activity_label(
            activity,
            status.is_some_and(|s| s.last_event == "compact"),
            state.lang,
            sep,
        );
        let icon = if activity == RoleActivity::Working {
            sym.working_spinner(state.anim_frame)
        } else if activity == RoleActivity::Idle {
            if is_termd { sym.dot_on } else { sym.idle_dot }
        } else {
            sym.state_icon(activity.label())
        };
        let color = if activity == RoleActivity::Working {
            role_col
        } else if activity == RoleActivity::Idle && is_termd {
            theme.success
        } else {
            theme.state_color(activity.label())
        };
        let now_ms = orbit_core::v5::acp_events::now_epoch_ms();
        let mut row_spans = vec![
            Span::styled(
                format!(" {role:<11} "),
                Style::default()
                    .fg(role_col)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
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
            Span::styled(transport_display, transport_style),
        ];
        if status.is_some_and(|s| s.unacked) {
            row_spans.insert(
                2,
                Span::styled(
                    format!("[unacked wake]{sep}{} ", state.lang.retry_wake()),
                    Style::default()
                        .fg(theme.warning)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
            );
        }
        if !transport_detail.is_empty() {
            row_spans.push(Span::styled(
                transport_detail,
                Style::default().fg(theme.muted).bg(bg),
            ));
        }
        let has_acp_perm = acp_perm_roles.iter().any(|r| {
            r == &role
                || (r == base_role
                    && live_rec.is_some_and(|s| {
                        s.transport == orbit_core::v5::sessions::TransportKind::Acp
                    }))
        });
        if has_acp_perm {
            row_spans.push(Span::styled(
                if state.ascii {
                    "  [PERM -> 2 Agents]"
                } else {
                    "  [PERM · 2 Agents]"
                },
                Style::default()
                    .fg(theme.warning)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        let deferred_for_seat = state.live_runtime.deferred_wakes.get(&role).or_else(|| {
            state
                .live_runtime
                .deferred_wakes
                .get(base_role)
                .filter(|dw| {
                    dw.target_seat
                        .as_deref()
                        .is_none_or(|ts| ts == session_lbl || ts == role)
                })
        });
        if let Some(dw) = deferred_for_seat {
            let badge = if area.width < 95 {
                format!(
                    "  {} [{}]",
                    sym.deferred,
                    dw.short_inline_label(now_ms, state.live_runtime.daemon_running)
                )
            } else {
                format!(
                    "  {} [{}]",
                    sym.deferred,
                    dw.compact_label(now_ms, state.live_runtime.daemon_running, state.ascii)
                )
            };
            row_spans.push(Span::styled(
                badge,
                Style::default()
                    .fg(theme.warning)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        lines.push(Line::from(row_spans));
    }
    if !state.live_runtime.deferred_wakes.is_empty() {
        let now_ms = orbit_core::v5::acp_events::now_epoch_ms();
        let hints: Vec<String> = state
            .live_runtime
            .deferred_wakes
            .values()
            .map(|dw| {
                format!(
                    "{} {}",
                    dw.target_role,
                    dw.compact_label(now_ms, state.live_runtime.daemon_running, state.ascii)
                )
            })
            .collect();
        let prefix = if state.ascii {
            " ! Wake deferred: "
        } else {
            " ◔ Wake deferred: "
        };
        let avail = (area.width as usize).saturating_sub(UnicodeWidthStr::width(prefix));
        let body = truncate_display(&hints.join(sep), avail, state.ascii);
        lines.push(Line::from(vec![
            Span::styled(
                prefix,
                Style::default()
                    .fg(theme.warning)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(body, Style::default().fg(theme.warning).bg(bg)),
        ]));
    } else if include_header {
        lines.push(Line::styled("", theme.surface_1_style()));
    }

    frame.render_widget(Paragraph::new(lines).style(theme.surface_1_style()), area);
}

fn render_slices_rows(state: &AppState, v5: &TaskStateV5, frame: &mut Frame, area: Rect) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);
    let bg = theme.surface_1;
    let visible: Vec<_> = if state.show_all_slices {
        v5.slices.iter().collect()
    } else {
        v5.slices
            .iter()
            .filter(|s| s.state.as_str() != "done")
            .collect()
    };
    let mut lines = Vec::new();
    for s in visible.iter().take(area.height as usize) {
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
        let meta_txt = match s.owner.as_deref().filter(|o| !o.trim().is_empty()) {
            Some(owner) => format!("att#{} owner={owner}", s.attempt_id),
            None => format!("att#{}", s.attempt_id),
        };
        let st_str = s.state.as_str();
        let icon = if st_str == "running" {
            sym.working_spinner(state.anim_frame)
        } else {
            sym.state_icon(st_str)
        };
        let st_color = theme.state_color(st_str);
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {icon} {st_str:<8} "),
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
            Span::styled(meta_txt, Style::default().fg(theme.muted).bg(bg)),
            Span::styled(outcome_txt, Style::default().fg(theme.success).bg(bg)),
            Span::styled(blocker_txt, Style::default().fg(theme.error).bg(bg)),
        ]));
    }
    if lines.is_empty() {
        lines.push(Line::styled(
            " All slices done (press z to show all)",
            Style::default().fg(theme.muted).bg(bg),
        ));
    }
    frame.render_widget(Paragraph::new(lines).style(theme.surface_1_style()), area);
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

    let visible: Vec<_> = if state.show_all_slices {
        v5.slices.iter().collect()
    } else {
        v5.slices
            .iter()
            .filter(|s| s.state.as_str() != "done")
            .collect()
    };

    let showing_tag = if visible.len() > 4 {
        format!(" · showing 4/{}", visible.len())
    } else {
        String::new()
    };
    let hint = if state.show_all_slices {
        format!("{active_count} active · {done_count} done{showing_tag} · z active")
    } else if done_count > 0 {
        format!("{active_count} active · {done_count} done{showing_tag} · z all")
    } else {
        format!("{total} total{showing_tag}")
    };

    let section_title = if state.show_all_slices {
        format!("All Slices ({total})")
    } else {
        format!("{} ({active_count})", state.lang.active_slices_title())
    };
    let header = section_header_line(state, &section_title, &hint, area.width as usize, false);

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
        let meta_txt = match s.owner.as_deref().filter(|o| !o.trim().is_empty()) {
            Some(owner) => format!("att#{}  owner={owner}", s.attempt_id),
            None => format!("att#{}", s.attempt_id),
        };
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
            Span::styled(meta_txt, Style::default().fg(theme.muted).bg(bg)),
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
    if state.selected_task.is_none() && state.status.tasks.is_empty() {
        let bullet = if state.ascii { "-" } else { "•" };
        let mut lines = vec![
            Line::default(),
            Line::styled(
                "  No tasks in this workspace yet.",
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.panel_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Line::default(),
        ];
        if !state.readonly {
            lines.push(Line::from(vec![
                Span::styled(
                    "  Press ",
                    Style::default().fg(theme.muted).bg(theme.panel_bg),
                ),
                Span::styled(
                    " n ",
                    Style::default()
                        .fg(theme.accent_fg)
                        .bg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " to create your first task (or Ctrl-P -> New task).",
                    Style::default().fg(theme.fg).bg(theme.panel_bg),
                ),
            ]));
            lines.push(Line::default());
        }
        lines.push(Line::styled(
            "  After creating a task:",
            Style::default().fg(theme.muted).bg(theme.panel_bg),
        ));
        lines.push(Line::styled(
            format!("    {bullet} Bind a session from CLI:  orbit bind"),
            Style::default().fg(theme.fg).bg(theme.panel_bg),
        ));
        lines.push(Line::styled(
            format!("    {bullet} Or inside an agent chat:  /create-task  or  /bind-task"),
            Style::default().fg(theme.fg).bg(theme.panel_bg),
        ));
        frame.render_widget(Paragraph::new(lines).style(theme.panel_style()), area);
        return;
    }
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
    let body_bg = if ui.board_body_card.is_some() {
        theme.surface_1
    } else {
        theme.surface_0
    };
    let body_style = Style::default().fg(theme.fg).bg(body_bg);
    let mut rendered = state.render_document(content_w);
    if ui.board_body_card.is_some()
        && let Some(tid) = state.selected_task.as_deref()
    {
        let sym = SymbolSet::for_ascii(state.ascii);
        let eff_lines = load_recent_effects_lines(
            &state.root,
            tid,
            theme,
            &sym,
            content_w as usize,
            state.ascii,
        );
        if !eff_lines.is_empty() {
            let mut combined = eff_lines;
            combined.extend(rendered.lines);
            rendered.lines = combined;
        }
    }
    if matches!(state.active_doc, BoardDocKind::State) {
        let sym = SymbolSet::for_ascii(state.ascii);
        if (!state.live_runtime.waiting_user_roles.is_empty()
            || !state.live_runtime.in_flight_roles.is_empty())
            && let Some(state_line) = rendered
                .lines
                .iter_mut()
                .find(|line| line.spans.iter().any(|s| s.content.as_ref() == "State: "))
        {
            if !state.live_runtime.waiting_user_roles.is_empty() {
                let roles_txt = state.live_runtime.waiting_user_roles.join(", ");
                state_line
                    .spans
                    .push(Span::styled("  ", Style::default().bg(body_bg)));
                state_line.spans.push(Span::styled(
                    format!("{} review ({roles_txt})", sym.state_icon("review")),
                    Style::default()
                        .fg(theme.warning)
                        .bg(body_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            if !state.live_runtime.in_flight_roles.is_empty() {
                let roles_txt = state.live_runtime.in_flight_roles.join(", ");
                state_line
                    .spans
                    .push(Span::styled("  ", Style::default().bg(body_bg)));
                state_line.spans.push(Span::styled(
                    format!(
                        "{} running ({roles_txt})",
                        sym.working_spinner(state.anim_frame)
                    ),
                    Style::default()
                        .fg(theme.accent)
                        .bg(body_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            if state.wrap_lines {
                state_line.spans =
                    crate::views::truncate_styled_spans(&state_line.spans, content_w as usize);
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
                .push(Span::styled("  ", Style::default().bg(body_bg)));
            stage_line.spans.push(Span::styled(
                format!("{icon} {label}"),
                Style::default()
                    .fg(col)
                    .bg(body_bg)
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
        .style(body_style)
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

/// Convert GFM Markdown (`state.md`, `stages/*.md`, `README.md`) into styled Ratatui lines
/// using the default dark theme (backward-compatible entrypoint).
pub fn render_markdown(md: &str) -> Text<'static> {
    crate::markdown::render_markdown(md)
}

/// Convert GFM Markdown into styled Ratatui lines sourced strictly from [`Theme`] and [`SymbolSet`].
pub fn render_markdown_themed(md: &str, theme: &Theme, ascii: bool) -> Text<'static> {
    crate::markdown::render_markdown_themed(md, theme, ascii)
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    use orbit_core::{
        storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage},
        v5::{
            seat_status::{
                SeatRuntimeState, SeatRuntimeStatus, SeatStatusSource, write_seat_status,
            },
            sessions::{BindRoleRequest, bind_role},
        },
    };
    use ratatui::{Terminal, backend::TestBackend};
    #[test]
    fn runtime_roster_renders_attention_and_unacked_without_board_writes() {
        let now = orbit_core::v5::acp_events::now_epoch_ms();
        let dir =
            std::env::temp_dir().join(format!("orbit-runtime-roster-{}-{now}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        let mut db = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        db.create_task(CreateTaskRequest::simple("demo", "runtime", "planner/p"))
            .unwrap();
        for (role, kind) in [
            ("executor", SeatRuntimeState::Stalled),
            ("reviewer", SeatRuntimeState::Crashed),
            ("tracker", SeatRuntimeState::Blocked),
        ] {
            let seat = bind_role(
                &root,
                BindRoleRequest {
                    task_id: "demo".into(),
                    role: role.into(),
                    session_id: format!("{role}/x"),
                    transport: Default::default(),
                    harness: Some("codex".into()),
                    pid: Some(std::process::id()),
                    cwd: None,
                    handle: None,
                    host: None,
                    acp_session_id: None,
                    model: None,
                    thinking: None,
                    replace: false,
                    liveness_override: None,
                },
                2.0,
            )
            .unwrap();
            let mut s = SeatRuntimeStatus::new(
                &seat,
                kind,
                if role == "tracker" {
                    SeatStatusSource::Hook
                } else {
                    SeatStatusSource::Daemon
                },
                now,
            );
            s.last_event = "compact".into();
            s.unacked = role == "tracker";
            write_seat_status(&root, &s).unwrap();
        }
        let path = root.join(".orbit/tasks/demo/state.md");
        let before = std::fs::read(&path).unwrap();
        let status = crate::v5_adapter::load_status_auto(&root).unwrap();
        let mut app = AppState::new(
            root.clone(),
            status,
            Some("demo".into()),
            true,
            false,
            (120, 24),
        );
        app.lang = crate::i18n::UiLang::En;
        let task = db.get_task("demo").unwrap();
        app.live.refresh(
            &root,
            Some("demo"),
            &app.selected_task_sessions,
            &app.live_runtime,
        );
        let rows = app.live.build_nav_rows();
        for expected in ["blocked", "stalled", "crashed"] {
            assert!(
                rows.iter().any(|row| row
                    .status_hint
                    .as_deref()
                    .is_some_and(|hint| hint.starts_with(expected))),
                "{expected} missing from {rows:?}"
            );
        }
        for ascii in [true, false] {
            app.ascii = ascii;
            let mut term = Terminal::new(TestBackend::new(80, 6)).unwrap();
            term.draw(|f| render_role_roster_strip(&app, &task, f, f.area()))
                .unwrap();
            let text: String = term
                .backend()
                .buffer()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(
                text.contains(if ascii {
                    "[stalled | compact | w: resume]"
                } else {
                    "[stalled · compact · w: resume]"
                }),
                "{text}"
            );
            assert!(
                text.contains("[crashed]")
                    && text.contains("blocked")
                    && text.contains("[unacked wake]"),
                "{text}"
            );
        }
        assert_eq!(std::fs::read(path).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
