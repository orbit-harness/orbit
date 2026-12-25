//! `Live` (`4`) Tab — real-time ACP multi-role transcript viewer.
//!
//! Reads append-only structured `.orbit/tasks/<task>/runs/<ticket_id>/acp_events.jsonl`
//! incrementally via byte offsets (100% pure sync Rust, SSH/GPFS-safe, zero hardcoded colors).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use orbit_core::v5::acp_events::{
    AcpLiveEvent, AcpLiveEventKind, AcpRoleRunRef, AcpTranscriptBlock, coalesce_acp_events,
    discover_role_runs, now_epoch_ms, read_acp_events_incremental,
};
use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, FocusPane, SearchPane};
use crate::layout::{Divider, UiLayout};
use crate::symbols::SymbolSet;
use crate::theme::Theme;
use crate::v5_adapter::{LiveRuntimeState, RoleActivity};
use crate::views::{
    apply_search_highlight_line, render_pane_frame, render_scrollbar_track, render_search_bar,
    truncate_display,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LiveFocus {
    Roles,
    #[default]
    Transcript,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveRoleStatus {
    Running { elapsed_secs: u64 },
    Connecting,
    WaitingPerm { card_id: Option<String> },
    Idle { last_end_ts: Option<String> },
    NonAcp { detail: String },
}

impl LiveRoleStatus {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Running { .. } | Self::Connecting | Self::WaitingPerm { .. }
        )
    }

    pub fn short_label(&self) -> String {
        match self {
            Self::Running { elapsed_secs } => format!("running · {elapsed_secs}s"),
            Self::Connecting => "connecting...".to_string(),
            Self::WaitingPerm { .. } => "waiting · perm".to_string(),
            Self::Idle {
                last_end_ts: Some(ts),
            } => format!("idle · {ts}"),
            Self::Idle { last_end_ts: None } => "idle".to_string(),
            Self::NonAcp { detail } => detail.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRoleEntry {
    pub role: String,
    pub harness: Option<String>,
    pub transport: Option<String>,
    pub session_id: Option<String>,
    pub acp_session_id: Option<String>,
    pub model: Option<String>,
    pub is_acp: bool,
    pub status: LiveRoleStatus,
    pub runs: Vec<AcpRoleRunRef>,
}

#[derive(Debug, Clone)]
pub struct LiveState {
    pub roles: Vec<LiveRoleEntry>,
    pub selected_role: Option<String>,
    /// `None` = follow latest run for the selected role; `Some(idx)` = pinned historical run.
    pub selected_run_idx: Option<usize>,
    pub events: Vec<AcpLiveEvent>,
    pub blocks: Vec<AcpTranscriptBlock>,
    pub loaded_path: Option<PathBuf>,
    pub loaded_offset: u64,
    /// Non-destructive view clear offset (`c` hides events prior to this index).
    pub cleared_count: usize,
    pub follow: bool,
    pub focus: LiveFocus,
    pub sidebar_visible: bool,
    pub sidebar_divider: Divider,
    pub scroll: usize,
    pub max_scroll: usize,
    pub rendered_lines: usize,
    pub viewport_height: usize,
    pub collapse_tool_details: bool,
    pub collapsed_tools: HashSet<String>,
    pub transcript_cursor: usize,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            roles: Vec::new(),
            selected_role: None,
            selected_run_idx: None,
            events: Vec::new(),
            blocks: Vec::new(),
            loaded_path: None,
            loaded_offset: 0,
            cleared_count: 0,
            follow: true,
            focus: LiveFocus::Transcript,
            sidebar_visible: true,
            sidebar_divider: Divider::default(),
            scroll: 0,
            max_scroll: 0,
            rendered_lines: 0,
            viewport_height: 1,
            collapse_tool_details: false,
            collapsed_tools: HashSet::new(),
            transcript_cursor: 0,
        }
    }
}

impl LiveState {
    pub fn has_running_role(&self) -> bool {
        self.roles.iter().any(|r| r.status.is_active())
    }

    pub fn connected_acp_count(&self) -> usize {
        self.roles.iter().filter(|r| r.is_acp).count()
    }

    pub fn selected_entry(&self) -> Option<&LiveRoleEntry> {
        let sel = self.selected_role.as_deref()?;
        self.roles.iter().find(|r| r.role == sel)
    }

    pub fn selected_run(&self) -> Option<(&AcpRoleRunRef, usize, usize)> {
        let entry = self.selected_entry()?;
        if entry.runs.is_empty() {
            return None;
        }
        let total = entry.runs.len();
        let idx = self
            .selected_run_idx
            .map(|i| i.min(total - 1))
            .unwrap_or(total - 1);
        Some((&entry.runs[idx], idx, total))
    }

    pub fn pending_perm_card_id(&self) -> Option<&str> {
        if let Some(entry) = self.selected_entry()
            && let LiveRoleStatus::WaitingPerm {
                card_id: Some(ref cid),
            } = entry.status
        {
            return Some(cid.as_str());
        }
        self.blocks.iter().rev().find_map(|b| {
            if b.kind == AcpLiveEventKind::Perm && b.status.as_deref() == Some("pending") {
                b.card_id.as_deref()
            } else {
                None
            }
        })
    }

    pub fn select_role(&mut self, role: &str) {
        if self.selected_role.as_deref() != Some(role) {
            self.selected_role = Some(role.to_string());
            self.selected_run_idx = None;
            self.loaded_path = None;
            self.loaded_offset = 0;
            self.cleared_count = 0;
            self.events.clear();
            self.blocks.clear();
            self.scroll = 0;
            self.follow = true;
            self.sync_selected_stream();
        }
    }

    pub fn step_role(&mut self, delta: isize) {
        if self.roles.is_empty() {
            return;
        }
        let cur = self
            .selected_role
            .as_deref()
            .and_then(|sel| self.roles.iter().position(|r| r.role == sel))
            .unwrap_or(0);
        let next = (cur as isize + delta).clamp(0, self.roles.len() as isize - 1) as usize;
        let role = self.roles[next].role.clone();
        self.select_role(&role);
    }

    pub fn step_run(&mut self, delta: isize) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        if entry.runs.is_empty() {
            return;
        }
        let total = entry.runs.len();
        let cur = self
            .selected_run_idx
            .map(|i| i.min(total - 1))
            .unwrap_or(total - 1);
        let next = (cur as isize + delta).clamp(0, total as isize - 1) as usize;
        self.selected_run_idx = if next + 1 == total { None } else { Some(next) };
        self.loaded_path = None;
        self.loaded_offset = 0;
        self.cleared_count = 0;
        self.events.clear();
        self.blocks.clear();
        self.scroll = 0;
        self.follow = self.selected_run_idx.is_none();
        self.sync_selected_stream();
    }

    pub fn clear_view(&mut self) {
        self.cleared_count = self.events.len();
        self.blocks.clear();
        self.scroll = 0;
    }

    pub fn toggle_follow(&mut self) {
        self.follow = !self.follow;
        if self.follow {
            self.scroll = self.max_scroll;
        }
    }

    /// Refresh discovered runs, role statuses, and incrementally tail the selected role's
    /// `acp_events.jsonl` stream.
    pub fn refresh(
        &mut self,
        root: &Path,
        task_id: Option<&str>,
        sessions: &[SessionRecord],
        live_runtime: &LiveRuntimeState,
    ) {
        let now_ms = now_epoch_ms();
        let mut runs_by_role: BTreeMap<String, Vec<AcpRoleRunRef>> = match task_id {
            Some(tid) => discover_role_runs(root, tid),
            None => BTreeMap::new(),
        };

        let mut role_names: Vec<String> = Vec::new();
        for std_role in ["planner", "executor", "reviewer", "solo"] {
            let has_seat = sessions.iter().any(|s| s.role == std_role);
            let has_runs = runs_by_role.contains_key(std_role);
            if has_seat || has_runs {
                role_names.push(std_role.to_string());
            }
        }
        for extra in runs_by_role.keys() {
            if !role_names.iter().any(|r| r == extra) {
                role_names.push(extra.clone());
            }
        }

        let mut entries = Vec::with_capacity(role_names.len());
        for role in role_names {
            let seat = sessions.iter().find(|s| s.role == role);
            let runs = runs_by_role.remove(&role).unwrap_or_default();
            let latest_run = runs.last();
            let is_acp = seat.is_some_and(|s| s.transport == TransportKind::Acp)
                || (seat.is_none() && latest_run.is_some());
            let activity = live_runtime
                .role_activity
                .get(&role)
                .copied()
                .unwrap_or(RoleActivity::Idle);

            let status = if let Some(run) = latest_run {
                if let Some(cid) = run.pending_perm_card_id.clone() {
                    LiveRoleStatus::WaitingPerm { card_id: Some(cid) }
                } else if run.running {
                    let started = run.started_ms.unwrap_or(now_ms);
                    let elapsed_secs = now_ms.saturating_sub(started) / 1000;
                    LiveRoleStatus::Running { elapsed_secs }
                } else if is_acp && activity == RoleActivity::Working {
                    LiveRoleStatus::Connecting
                } else {
                    LiveRoleStatus::Idle {
                        last_end_ts: run.ended_ts.clone(),
                    }
                }
            } else if is_acp {
                if activity == RoleActivity::Working {
                    LiveRoleStatus::Connecting
                } else {
                    LiveRoleStatus::Idle { last_end_ts: None }
                }
            } else if let Some(s) = seat {
                let handle = s
                    .handle
                    .as_deref()
                    .map(|h| format!(" {h}"))
                    .unwrap_or_default();
                LiveRoleStatus::NonAcp {
                    detail: format!("{}{handle}", s.transport.as_str()),
                }
            } else {
                LiveRoleStatus::Idle { last_end_ts: None }
            };

            let harness = seat
                .and_then(|s| s.harness.clone())
                .or_else(|| latest_run.and_then(|r| r.harness.clone()));
            let transport = seat
                .map(|s| s.transport.as_str().to_string())
                .or_else(|| latest_run.map(|_| "acp".to_string()));
            let session_id = seat
                .map(|s| s.session_id.clone())
                .or_else(|| latest_run.and_then(|r| r.session_id.clone()));
            let acp_session_id = seat
                .and_then(|s| s.acp_session_id.clone())
                .or_else(|| latest_run.and_then(|r| r.acp_session_id.clone()));
            let model = seat.and_then(|s| s.model.clone());

            entries.push(LiveRoleEntry {
                role,
                harness,
                transport,
                session_id,
                acp_session_id,
                model,
                is_acp,
                status,
                runs,
            });
        }

        // Put running/waiting ACP roles first, then idle ACP roles, then non-ACP roles.
        entries.sort_by_key(|e| {
            let active_rank = if e.status.is_active() { 0u8 } else { 1u8 };
            let acp_rank = if e.is_acp { 0u8 } else { 1u8 };
            let role_rank = match e.role.as_str() {
                "planner" => 0u8,
                "executor" => 1u8,
                "reviewer" => 2u8,
                "solo" => 3u8,
                _ => 4u8,
            };
            (active_rank, acp_rank, role_rank)
        });

        self.roles = entries;

        // Keep existing selection if still present; otherwise auto-select active/first role.
        let keep_sel = self
            .selected_role
            .as_deref()
            .is_some_and(|sel| self.roles.iter().any(|r| r.role == sel));
        if !keep_sel {
            self.selected_role = self.roles.first().map(|r| r.role.clone());
            self.selected_run_idx = None;
            self.loaded_path = None;
            self.loaded_offset = 0;
            self.cleared_count = 0;
            self.events.clear();
            self.blocks.clear();
        }

        self.sync_selected_stream();
    }

    pub fn sync_selected_stream(&mut self) {
        let target_path = self.selected_run().map(|(r, _, _)| r.events_path.clone());
        match target_path {
            None => {
                if self.loaded_path.is_some() {
                    self.loaded_path = None;
                    self.loaded_offset = 0;
                    self.cleared_count = 0;
                    self.events.clear();
                    self.blocks.clear();
                }
            }
            Some(path) => {
                let switched = self.loaded_path.as_ref() != Some(&path);
                if switched {
                    self.loaded_path = Some(path.clone());
                    self.loaded_offset = 0;
                    self.cleared_count = 0;
                    self.events.clear();
                    self.blocks.clear();
                    self.scroll = 0;
                }
                let new_events = read_acp_events_incremental(&path, &mut self.loaded_offset);
                if !new_events.is_empty() || switched {
                    self.events.extend(new_events);
                    let visible = if self.cleared_count <= self.events.len() {
                        &self.events[self.cleared_count..]
                    } else {
                        &[][..]
                    };
                    self.blocks = coalesce_acp_events(visible);
                }
            }
        }
    }

    /// Build rendered lines for the Transcript pane at `content_width` (pure function).
    pub fn build_transcript_lines(
        &self,
        theme: &Theme,
        sym: &SymbolSet,
        ascii: bool,
        content_width: usize,
        search_query: Option<&str>,
    ) -> Vec<Line<'static>> {
        self.build_transcript_lines_with_tools(theme, sym, ascii, content_width, search_query)
            .0
    }

    /// Build rendered transcript lines plus per-line tool keys (Some only on `[TOOL]` header lines).
    pub fn build_transcript_lines_with_tools(
        &self,
        theme: &Theme,
        sym: &SymbolSet,
        ascii: bool,
        content_width: usize,
        search_query: Option<&str>,
    ) -> (Vec<Line<'static>>, Vec<Option<String>>) {
        let bg = theme.panel_bg;
        let width = content_width.max(16);

        let Some(entry) = self.selected_entry() else {
            return lines_without_tools(vec![
                Line::styled("", Style::default().bg(bg)),
                Line::from(Span::styled(
                    "  No active ACP sessions",
                    Style::default()
                        .fg(theme.muted)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::styled("", Style::default().bg(bg)),
                Line::from(Span::styled(
                    "  Bind a role with ACP to stream live execution here:",
                    Style::default().fg(theme.muted).bg(bg),
                )),
                Line::from(Span::styled(
                    "    orbit bind --task <task> --role planner --session planner/agy-acp --harness antigravity --transport acp --latest --replace",
                    Style::default().fg(theme.accent).bg(bg),
                )),
            ]);
        };

        if !entry.is_acp && entry.runs.is_empty() {
            return lines_without_tools(vec![
                Line::styled("", Style::default().bg(bg)),
                Line::from(Span::styled(
                    format!(
                        "  {} is bound via {}",
                        entry.role,
                        entry.status.short_label()
                    ),
                    Style::default()
                        .fg(theme.fg)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::styled("", Style::default().bg(bg)),
                Line::from(Span::styled(
                    "  Live transcripts stream for ACP-bound seats (`--transport acp`).",
                    Style::default().fg(theme.muted).bg(bg),
                )),
            ]);
        }

        if self.blocks.is_empty() {
            let msg = if self.cleared_count > 0 {
                "view cleared (press r to reload run transcript)".to_string()
            } else {
                match &entry.status {
                    LiveRoleStatus::Connecting => "connecting...".to_string(),
                    LiveRoleStatus::Running { elapsed_secs } => {
                        format!("running · {elapsed_secs}s (waiting for first ACP update...)")
                    }
                    LiveRoleStatus::Idle {
                        last_end_ts: Some(ts),
                    } => format!("idle (last finished {ts})"),
                    LiveRoleStatus::Idle { last_end_ts: None } => {
                        "idle — no ACP wake runs recorded for this role yet".to_string()
                    }
                    LiveRoleStatus::WaitingPerm { .. } => {
                        "waiting for permission approval...".into()
                    }
                    LiveRoleStatus::NonAcp { detail } => format!("bound via {detail}"),
                }
            };
            return lines_without_tools(vec![
                Line::styled("", Style::default().bg(bg)),
                Line::from(Span::styled(
                    format!("  {msg}"),
                    Style::default().fg(theme.muted).bg(bg),
                )),
            ]);
        }

        let mut out: Vec<Line<'static>> = Vec::new();
        let mut tool_meta: Vec<Option<String>> = Vec::new();
        let mut push_line = |line: Line<'static>, tool_key: Option<String>| {
            out.push(line);
            tool_meta.push(tool_key);
        };
        for block in &self.blocks {
            match block.kind {
                AcpLiveEventKind::Start | AcpLiveEventKind::Attach | AcpLiveEventKind::Config => {
                    let line = Line::from(vec![
                        Span::styled(
                            format!("{}  ", block.ts),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            format!("[{}]", block.kind.tag()),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            format!(
                                " {}",
                                truncate_display(&block.text, width.saturating_sub(20), ascii)
                            ),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                    ]);
                    push_line(
                        apply_search_highlight_line(&line, search_query, theme),
                        None,
                    );
                }
                AcpLiveEventKind::Thought => {
                    let hdr = Line::from(vec![
                        Span::styled(
                            format!("{}  ", block.ts),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            "[THOUGHT]",
                            Style::default()
                                .fg(theme.muted)
                                .bg(bg)
                                .add_modifier(Modifier::ITALIC | Modifier::BOLD),
                        ),
                    ]);
                    push_line(apply_search_highlight_line(&hdr, search_query, theme), None);
                    let body_style = Style::default()
                        .fg(theme.muted)
                        .bg(bg)
                        .add_modifier(Modifier::ITALIC);
                    for wrapped in wrap_block_text(&block.text, width.saturating_sub(2)) {
                        let line = Line::from(Span::styled(format!("  {wrapped}"), body_style));
                        push_line(
                            apply_search_highlight_line(&line, search_query, theme),
                            None,
                        );
                    }
                    push_line(Line::styled("", Style::default().bg(bg)), None);
                }
                AcpLiveEventKind::Tool => {
                    let st = block.status.as_deref().unwrap_or("running");
                    let name = block.tool_name.as_deref().unwrap_or("tool");
                    let (st_icon, st_color) = match st {
                        "completed" | "done" | "ok" => (sym.done, theme.success),
                        "failed" | "error" | "cancelled" => (sym.error, theme.error),
                        _ => (sym.running, theme.accent),
                    };
                    let hdr = Line::from(vec![
                        Span::styled(
                            format!("{}  ", block.ts),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            "[TOOL] ",
                            Style::default()
                                .fg(theme.accent)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{name}  "),
                            Style::default()
                                .fg(theme.fg)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{st_icon} {st}"),
                            Style::default().fg(st_color).bg(bg),
                        ),
                    ]);
                    let tool_key = block.tool_id.as_deref().unwrap_or(name);
                    push_line(
                        apply_search_highlight_line(&hdr, search_query, theme),
                        Some(tool_key.to_string()),
                    );
                    let details_hidden =
                        self.collapse_tool_details || self.collapsed_tools.contains(tool_key);
                    if !details_hidden {
                        if let Some(args) = block.args.as_deref().filter(|s| !s.is_empty()) {
                            for wrapped in wrap_block_text(args, width.saturating_sub(2)) {
                                let line = Line::from(Span::styled(
                                    format!("  {wrapped}"),
                                    Style::default().fg(theme.muted).bg(bg),
                                ));
                                push_line(
                                    apply_search_highlight_line(&line, search_query, theme),
                                    None,
                                );
                            }
                        }
                        if let Some(res) = block.result.as_deref().filter(|s| !s.is_empty()) {
                            let arrow = sym.arrow;
                            for wrapped in wrap_block_text(res, width.saturating_sub(4)) {
                                let line = Line::from(Span::styled(
                                    format!("  {arrow} {wrapped}"),
                                    Style::default().fg(st_color).bg(bg),
                                ));
                                push_line(
                                    apply_search_highlight_line(&line, search_query, theme),
                                    None,
                                );
                            }
                        }
                    }
                    push_line(Line::styled("", Style::default().bg(bg)), None);
                }
                AcpLiveEventKind::Agent => {
                    let hdr = Line::from(vec![
                        Span::styled(
                            format!("{}  ", block.ts),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            "[AGENT]",
                            Style::default()
                                .fg(theme.fg)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]);
                    push_line(apply_search_highlight_line(&hdr, search_query, theme), None);
                    let body_style = Style::default().fg(theme.fg).bg(bg);
                    for wrapped in wrap_block_text(&block.text, width.saturating_sub(2)) {
                        let line = Line::from(Span::styled(format!("  {wrapped}"), body_style));
                        push_line(
                            apply_search_highlight_line(&line, search_query, theme),
                            None,
                        );
                    }
                    push_line(Line::styled("", Style::default().bg(bg)), None);
                }
                AcpLiveEventKind::Plan => {
                    let hdr = Line::from(vec![
                        Span::styled(
                            format!("{}  ", block.ts),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            "[PLAN]",
                            Style::default()
                                .fg(theme.warning)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]);
                    push_line(apply_search_highlight_line(&hdr, search_query, theme), None);
                    for wrapped in wrap_block_text(&block.text, width.saturating_sub(2)) {
                        let line = Line::from(Span::styled(
                            format!("  {wrapped}"),
                            Style::default().fg(theme.warning).bg(bg),
                        ));
                        push_line(
                            apply_search_highlight_line(&line, search_query, theme),
                            None,
                        );
                    }
                    push_line(Line::styled("", Style::default().bg(bg)), None);
                }
                AcpLiveEventKind::Perm => {
                    let st = block.status.as_deref().unwrap_or("pending");
                    let (st_color, suffix) = match st {
                        "approved" => (theme.success, format!("{} approved", sym.done)),
                        "cancelled" => (theme.error, format!("{} cancelled", sym.error)),
                        _ => (
                            theme.warning,
                            format!("{} awaiting confirmation (press a to answer)", sym.blocked),
                        ),
                    };
                    let hdr = Line::from(vec![
                        Span::styled(
                            format!("{}  ", block.ts),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            "[PERM] ",
                            Style::default()
                                .fg(theme.warning)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            block.text.clone(),
                            Style::default()
                                .fg(theme.fg)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]);
                    push_line(apply_search_highlight_line(&hdr, search_query, theme), None);
                    let pending_perm = self.pending_perm_card_id();
                    let has_pending_perm = st == "pending"
                        && block.card_id.as_deref().is_some()
                        && block.card_id.as_deref() == pending_perm;
                    let hint = if has_pending_perm {
                        "  ·  a choose · y allow once · n cancel"
                    } else {
                        ""
                    };
                    let detail_text = match block.result.as_deref() {
                        Some(res) if !res.is_empty() => format!("  {suffix} ({res}){hint}"),
                        _ => format!("  {suffix}{hint}"),
                    };
                    let detail = Line::from(Span::styled(
                        detail_text,
                        Style::default()
                            .fg(st_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    push_line(
                        apply_search_highlight_line(&detail, search_query, theme),
                        None,
                    );
                    push_line(Line::styled("", Style::default().bg(bg)), None);
                }
                AcpLiveEventKind::End | AcpLiveEventKind::Error => {
                    let is_err = block.kind == AcpLiveEventKind::Error;
                    let color = if is_err { theme.error } else { theme.success };
                    let tag = if is_err { "[ERROR]" } else { "[END]" };
                    let hdr = Line::from(vec![
                        Span::styled(
                            format!("{}  ", block.ts),
                            Style::default().fg(theme.muted).bg(bg),
                        ),
                        Span::styled(
                            tag,
                            Style::default()
                                .fg(color)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!(
                                " {}",
                                truncate_display(&block.text, width.saturating_sub(18), ascii)
                            ),
                            Style::default().fg(color).bg(bg),
                        ),
                    ]);
                    push_line(apply_search_highlight_line(&hdr, search_query, theme), None);
                    push_line(Line::styled("", Style::default().bg(bg)), None);
                }
            }
        }
        drop(push_line);
        (out, tool_meta)
    }
}

fn lines_without_tools(lines: Vec<Line<'static>>) -> (Vec<Line<'static>>, Vec<Option<String>>) {
    let meta = vec![None; lines.len()];
    (lines, meta)
}

/// Word/char-safe text wrapping preserving explicit newlines.
fn wrap_block_text(text: &str, max_width: usize) -> Vec<String> {
    let cap = max_width.max(12);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let trimmed_end = raw_line.trim_end();
        if trimmed_end.is_empty() {
            lines.push(String::new());
            continue;
        }
        if UnicodeWidthStr::width(trimmed_end) <= cap {
            lines.push(trimmed_end.to_string());
            continue;
        }
        let mut cur = String::new();
        let mut cur_w = 0usize;
        for word in trimmed_end.split_inclusive(char::is_whitespace) {
            let ww = UnicodeWidthStr::width(word);
            if cur_w > 0 && cur_w + ww > cap {
                lines.push(cur.trim_end().to_string());
                cur.clear();
                cur_w = 0;
            }
            if ww > cap {
                for ch in word.chars() {
                    let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                    if cur_w + cw > cap && !cur.is_empty() {
                        lines.push(cur.clone());
                        cur.clear();
                        cur_w = 0;
                    }
                    cur.push(ch);
                    cur_w += cw;
                }
            } else {
                cur.push_str(word);
                cur_w += ww;
            }
        }
        if !cur.trim_end().is_empty() {
            lines.push(cur.trim_end().to_string());
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Render the `Live` (`4`) tab: left collapsible `Roles` sidebar + right `Transcript` stream.
pub fn render(state: &AppState, frame: &mut Frame, ui: &UiLayout) {
    let theme = &state.theme;
    let sym = SymbolSet::for_ascii(state.ascii);

    // 1. Left Roles sidebar
    if let Some(roles_area) = ui.live_roles_area {
        let focused = state.focus == FocusPane::Main && state.live.focus == LiveFocus::Roles;
        let inner = render_pane_frame(state, frame, roles_area, "Roles", focused);
        if inner.width > 0 && inner.height > 0 {
            let mut lines: Vec<Line<'static>> = Vec::new();
            if state.live.roles.is_empty() {
                lines.push(Line::styled(
                    " No active ACP sessions",
                    Style::default().fg(theme.muted).bg(theme.panel_bg),
                ));
            } else {
                let w = inner.width as usize;
                for entry in &state.live.roles {
                    let selected = state.live.selected_role.as_deref() == Some(entry.role.as_str());
                    let row_bg = if selected {
                        theme.selected_bg
                    } else {
                        theme.panel_bg
                    };
                    let (icon, icon_color) = match &entry.status {
                        LiveRoleStatus::Running { .. } => (sym.running, theme.accent),
                        LiveRoleStatus::Connecting => (sym.running, theme.info),
                        LiveRoleStatus::WaitingPerm { .. } => (sym.blocked, theme.warning),
                        LiveRoleStatus::Idle { .. } => (sym.dot_off, theme.muted),
                        LiveRoleStatus::NonAcp { .. } => (sym.dot_off, theme.muted),
                    };
                    let name_style = Style::default()
                        .fg(if selected {
                            theme.selected_fg
                        } else {
                            theme.fg
                        })
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD);
                    let sub_style = Style::default()
                        .fg(if selected {
                            theme.selected_fg
                        } else {
                            theme.muted
                        })
                        .bg(row_bg);
                    let status_color = match &entry.status {
                        LiveRoleStatus::Running { .. } => theme.accent,
                        LiveRoleStatus::Connecting => theme.info,
                        LiveRoleStatus::WaitingPerm { .. } => theme.warning,
                        _ => theme.muted,
                    };

                    // Line 1: status dot + role name
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!(" {icon} "),
                            Style::default().fg(icon_color).bg(row_bg),
                        ),
                        Span::styled(
                            pad_to_width(
                                &truncate_display(&entry.role, w.saturating_sub(3), state.ascii),
                                w.saturating_sub(3),
                            ),
                            name_style,
                        ),
                    ]));

                    // Line 2: harness / transport
                    let harness_lbl = entry.harness.as_deref().unwrap_or("unbound");
                    let transport_lbl = entry.transport.as_deref().unwrap_or("-");
                    let l2 = format!("   {harness_lbl} ({transport_lbl})");
                    lines.push(Line::from(Span::styled(
                        pad_to_width(&truncate_display(&l2, w, state.ascii), w),
                        sub_style,
                    )));

                    // Line 3: live elapsed / idle / perm status
                    let l3 = format!("   {}", entry.status.short_label());
                    lines.push(Line::from(Span::styled(
                        pad_to_width(&truncate_display(&l3, w, state.ascii), w),
                        Style::default().fg(status_color).bg(row_bg),
                    )));

                    // 1 blank breathing line between role cards
                    lines.push(Line::styled("", Style::default().bg(theme.panel_bg)));
                }
            }
            frame.render_widget(Paragraph::new(lines).style(theme.panel_style()), inner);
        }
    }

    // 2. Right Transcript pane
    let transcript_area = ui.live_transcript_area.unwrap_or(ui.main_area);
    let focused = state.focus == FocusPane::Main && state.live.focus == LiveFocus::Transcript;

    let title = if let Some(entry) = state.live.selected_entry() {
        let harness = entry.harness.as_deref().unwrap_or("-");
        let run_part = match state.live.selected_run() {
            Some((_, idx, total)) => format!(" · Run {}/{total}", idx + 1),
            None => String::new(),
        };
        let follow_part = if state.live.follow {
            " · follow"
        } else {
            " · paused"
        };
        format!(
            "Transcript · {} ({harness}){run_part}{follow_part}",
            entry.role
        )
    } else {
        "Transcript".to_string()
    };

    let inner = render_pane_frame(state, frame, transcript_area, &title, focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let search_open = state.search.open && state.search.pane == Some(SearchPane::Live);
    let (body_area, search_area) = if search_open && inner.height >= 2 {
        (
            Rect::new(inner.x, inner.y, inner.width, inner.height - 1),
            Some(Rect::new(
                inner.x,
                inner.bottom().saturating_sub(1),
                inner.width,
                1,
            )),
        )
    } else {
        (inner, None)
    };

    let query = if state.search.pane == Some(SearchPane::Live) && !state.search.query.is_empty() {
        Some(state.search.query.as_str())
    } else {
        None
    };

    // Reserve 1 column on right for scrollbar so wrapped text never overlaps it.
    let content_w = (body_area.width as usize).saturating_sub(1).max(16);
    let lines = state
        .live
        .build_transcript_lines(theme, &sym, state.ascii, content_w, query);
    let total = lines.len();
    let vp = body_area.height as usize;
    let max_scroll = total.saturating_sub(vp);
    let scroll = if state.live.follow {
        max_scroll
    } else {
        state.live.scroll.min(max_scroll)
    };

    let visible_end = (scroll + vp).min(total);
    let visible_lines: Vec<Line<'static>> = if scroll < total {
        lines[scroll..visible_end].to_vec()
    } else {
        Vec::new()
    };

    let text_area = Rect::new(
        body_area.x,
        body_area.y,
        body_area.width.saturating_sub(1).max(1),
        body_area.height,
    );
    frame.render_widget(
        Paragraph::new(visible_lines).style(theme.panel_style()),
        text_area,
    );

    if let Some(sb) = ui.live_transcript_scrollbar
        && total > vp
    {
        render_scrollbar_track(frame, sb.track, state, total, vp, scroll, focused);
    }

    if let Some(sa) = search_area {
        render_search_bar(state, frame, sa, SearchPane::Live);
    }
}

fn pad_to_width(s: &str, width: usize) -> String {
    let cur = UnicodeWidthStr::width(s);
    if cur >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - cur))
    }
}
