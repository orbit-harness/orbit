use super::board::load_worktree_summaries;
use super::files::read_doc_content_safe;
use super::*;

impl AppState {
    /// Pure Elm state transition function. Returns side-effect `AppAction`s for `runtime.rs`.
    pub fn reduce(&mut self, event: AppEvent) -> Vec<AppAction> {
        match event {
            AppEvent::Resize(cols, rows) => {
                self.terminal_size = (cols, rows);
                if self.rail_user_override.is_none() {
                    self.rail_visible = cols >= 72;
                }
                if self.diff.side_by_side_auto {
                    self.diff.sync_auto_layout(cols);
                }
                let ui = compute_layout(self, Rect::new(0, 0, cols, rows));
                if let Some(code_area) = ui.files_code_area {
                    let inner = pane_inner_rect(code_area, ui.bordered);
                    let search_h = if self.search.open
                        && self.search.pane == Some(SearchPane::Files)
                        && inner.height > 1
                    {
                        1
                    } else {
                        0
                    };
                    self.files.clamp_code_scroll(
                        self.wrap_lines,
                        inner.width as usize,
                        inner.height.saturating_sub(search_h) as usize,
                    );
                }
                self.dirty = true;
                Vec::new()
            }
            AppEvent::FocusLost => {
                self.focused = false;
                Vec::new()
            }
            AppEvent::FocusGained => {
                self.focused = true;
                self.dirty = true;
                vec![AppAction::FetchStatus]
            }
            AppEvent::TickWatch => {
                if let Some(ref mut toast) = self.toast {
                    if toast.remaining_ticks <= 1 {
                        self.toast = None;
                        self.dirty = true;
                    } else {
                        toast.remaining_ticks -= 1;
                    }
                }
                // Always keep syncing even when unfocused (`!self.focused`): `orbit tui` runs as
                // a live companion cockpit in a side pane (Rex/tmux) while the user types in the
                // agent CLI pane, so new tasks, state transitions, and claims must appear live.
                if self.sync_all_tasks_live_state() {
                    if let Some(tid) = self.selected_task.as_deref()
                        && matches!(self.active_doc, BoardDocKind::State)
                    {
                        let path = self.root.join(format!(".orbit/tasks/{tid}/state.md"));
                        self.doc_content = read_doc_content_safe(&path);
                    }
                    self.dirty = true;
                }
                if self.selected_task.is_some() {
                    let prev_running = self.live.has_running_role();
                    let prev_events = self.live.events.len();
                    let prev_merged = self.live.merged_events.len();
                    self.refresh_live_state();
                    if self.live.has_running_role() != prev_running
                        || self.live.events.len() != prev_events
                        || self.live.merged_events.len() != prev_merged
                    {
                        self.dirty = true;
                    }
                }
                let sig = compute_watch_signature(&self.root);
                if !self.last_watch_sig.is_empty() && sig != self.last_watch_sig {
                    self.last_watch_sig = sig;
                    return vec![AppAction::FetchStatus];
                }
                self.last_watch_sig = sig;
                Vec::new()
            }
            AppEvent::TickAnim => {
                if self.has_working_role() {
                    self.anim_frame = self.anim_frame.wrapping_add(1);
                    self.dirty = true;
                }
                Vec::new()
            }
            AppEvent::TickLog => {
                if self.logs.visible {
                    let prev_len = self.logs.lines.len();
                    let prev_off = self.logs.offset;
                    self.poll_log_append();
                    if self.logs.lines.len() != prev_len || self.logs.offset != prev_off {
                        self.dirty = true;
                    }
                }
                // Always keep multi-task live runtime synced on TickLog across tabs (including
                // while unfocused in Rex/tmux side panes), so Board, Rail, and Live indicators
                // stay fresh immediately.
                if self.sync_all_tasks_live_state() {
                    if let Some(tid) = self.selected_task.as_deref()
                        && matches!(self.active_doc, BoardDocKind::State)
                    {
                        let path = self.root.join(format!(".orbit/tasks/{tid}/state.md"));
                        self.doc_content = read_doc_content_safe(&path);
                    }
                    self.dirty = true;
                }
                if self.active_mode == ViewMode::Board {
                    let prev_running = self.live.has_running_role();
                    self.refresh_live_state();
                    if self.live.has_running_role() != prev_running {
                        self.dirty = true;
                    }
                    if self.has_working_role() {
                        self.anim_frame = self.anim_frame.wrapping_add(1);
                        self.dirty = true;
                    }
                }
                if self.active_mode == ViewMode::Live {
                    let prev_events = self.live.events.len();
                    let prev_merged = self.live.merged_events.len();
                    let was_active = self.live.has_running_role();
                    self.refresh_live_state();
                    self.sync_live_viewport_scroll();
                    if self.live.events.len() != prev_events
                        || self.live.merged_events.len() != prev_merged
                        || was_active
                        || self.live.has_running_role()
                    {
                        self.dirty = true;
                    }
                }
                Vec::new()
            }
            AppEvent::RefreshDone(Ok(fresh)) => {
                self.dirty = true;
                self.status = fresh;
                self.worktrees = load_worktree_summaries(&self.root, &self.status.tasks);
                self.v5_active = is_v5_repo(&self.root);
                self.sync_all_tasks_live_state();
                if self.selected_task.is_none()
                    || !self
                        .status
                        .tasks
                        .iter()
                        .any(|t| Some(&t.task) == self.selected_task.as_ref())
                {
                    self.seed_tabs_and_selection(self.selected_task.clone());
                }
                // Update expected_rev in open composer modals after stale refresh.
                if let Some(
                    ModalState::Handoff {
                        task, expected_rev, ..
                    }
                    | ModalState::Decide {
                        task, expected_rev, ..
                    }
                    | ModalState::SetState {
                        task, expected_rev, ..
                    },
                ) = self.modal.as_mut()
                    && let Some(t) = self.status.tasks.iter().find(|t| &t.task == task)
                {
                    *expected_rev = t.board_revision.clone();
                }
                self.reload_active_doc();
                Vec::new()
            }
            AppEvent::RefreshDone(Err(msg)) => {
                self.dirty = true;
                self.cas_badge = CasBadge::Error(msg.clone());
                self.set_toast(ToastLevel::Error, format!("refresh failed: {msg}"));
                Vec::new()
            }
            AppEvent::MutationDone(outcome) => {
                self.dirty = true;
                if outcome.ok {
                    self.modal = None;
                    self.cas_badge = if self.readonly {
                        CasBadge::ReadOnly
                    } else {
                        CasBadge::Ok
                    };
                    self.set_toast(ToastLevel::Info, outcome.message);
                    return vec![AppAction::FetchStatus];
                }
                match outcome.exit_code {
                    3 => {
                        self.cas_badge = CasBadge::Stale;
                        let notice = format!(
                            "Stale revision/conflict ({}) — refreshed; review and retry",
                            outcome.message
                        );
                        self.set_modal_error(&notice);
                        self.set_toast(ToastLevel::Warn, notice);
                        vec![AppAction::FetchStatus]
                    }
                    4 => {
                        self.cas_badge = CasBadge::Busy;
                        let notice = "Coordination lock busy; retry shortly".to_string();
                        self.set_modal_error(&notice);
                        self.set_toast(ToastLevel::Warn, notice);
                        Vec::new()
                    }
                    _ => {
                        let notice = format!("{}: {}", outcome.label, outcome.message);
                        self.set_modal_error(&notice);
                        self.set_toast(ToastLevel::Error, notice);
                        Vec::new()
                    }
                }
            }
            AppEvent::Mouse(m) => {
                self.dirty = true;
                self.handle_mouse(m)
            }
            AppEvent::Key(key) => {
                if key.kind == KeyEventKind::Release {
                    return Vec::new();
                }
                self.dirty = true;
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('q') | KeyCode::Char('c'))
                {
                    self.should_quit = true;
                    return vec![AppAction::Quit];
                }
                if self.modal.is_some() {
                    return self.reduce_modal_key(key);
                }
                self.reduce_normal_key(key)
            }
        }
    }

    pub(super) fn set_modal_error(&mut self, msg: &str) {
        if let Some(ref mut modal) = self.modal {
            match modal {
                ModalState::Handoff { error, .. }
                | ModalState::Decide { error, .. }
                | ModalState::SetState { error, .. } => {
                    *error = Some(msg.to_string());
                }
                ModalState::AnswerCard(card_modal) => {
                    card_modal.error = Some(msg.to_string());
                }
                ModalState::ConfirmRelease { .. } => {
                    self.modal = None;
                }
                _ => {}
            }
        }
    }

    pub(super) fn scroll_focused(&mut self, delta: isize) {
        match self.focus {
            FocusPane::Rail => self.scroll_rail_by(delta),
            FocusPane::Main => match self.active_mode {
                ViewMode::Board => self.scroll_board_by(delta),
                ViewMode::Files => {
                    if self.files.focus_code {
                        self.scroll_files_code_by(delta);
                    } else {
                        self.scroll_files_tree_by(delta);
                    }
                }
                ViewMode::Diff => self.scroll_diff_by(delta),
                ViewMode::Live => {
                    if self.live.focus == LiveFocus::Roles {
                        self.live.step_nav(if delta >= 0 { 1 } else { -1 });
                        self.refresh_live_state();
                        self.sync_live_viewport_scroll();
                    } else {
                        self.scroll_live_transcript_by(delta);
                    }
                }
            },
            FocusPane::Logs => self.scroll_logs_by(delta),
        }
    }

    pub(super) fn scroll_rail_by(&mut self, delta: isize) {
        self.move_rail_cursor(if delta >= 0 { 1 } else { -1 });
    }

    pub(super) fn scroll_board_by(&mut self, delta: isize) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let max_scroll = self.board_max_scroll(&ui);
        if delta >= 0 {
            self.main_scroll = self
                .main_scroll
                .saturating_add(delta as u16)
                .min(max_scroll);
        } else {
            self.main_scroll = self.main_scroll.saturating_sub((-delta) as u16);
        }
    }

    pub fn board_viewport_height(&self, ui: &UiLayout) -> usize {
        let search_open = self.search.open && self.search.pane == Some(SearchPane::Board);
        let h = ui.board_body.height;
        if search_open && h > 1 {
            (h - 1) as usize
        } else {
            h as usize
        }
    }

    pub fn board_max_scroll(&self, ui: &UiLayout) -> u16 {
        let total = self.board_total_lines(ui.board_body.width);
        let viewport = self.board_viewport_height(ui);
        total.saturating_sub(viewport).min(u16::MAX as usize) as u16
    }

    pub fn clamp_board_scroll(&mut self) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let max_scroll = self.board_max_scroll(&ui);
        if self.main_scroll > max_scroll {
            self.main_scroll = max_scroll;
        }
    }

    pub(super) fn scroll_files_tree_by(&mut self, delta: isize) {
        if self.files.tree_rows.is_empty() && !self.files.entries.is_empty() {
            self.files.rebuild_tree_rows();
        }
        self.files.move_tree_cursor(delta);
    }

    pub(super) fn scroll_files_code_by(&mut self, delta: isize) {
        let total = self.files.open_content.lines().count();
        if total == 0 {
            return;
        }
        let next = if delta >= 0 {
            (self.files.code_cursor + delta as usize).min(total - 1)
        } else {
            self.files.code_cursor.saturating_sub((-delta) as usize)
        };
        self.files.code_cursor = next;
        if next < self.files.code_scroll {
            self.files.code_scroll = next;
        } else if next >= self.files.code_scroll + 20 {
            self.files.code_scroll = next.saturating_sub(15);
        }
    }

    pub(super) fn scroll_diff_by(&mut self, delta: isize) {
        let total = self.diff.rows.len();
        if total == 0 {
            return;
        }
        let next = if delta >= 0 {
            (self.diff.cursor + delta as usize).min(total - 1)
        } else {
            self.diff.cursor.saturating_sub((-delta) as usize)
        };
        self.diff.cursor = next;
        if next < self.diff.scroll {
            self.diff.scroll = next;
        } else if next >= self.diff.scroll + 20 {
            self.diff.scroll = next.saturating_sub(15);
        }
    }

    pub(super) fn scroll_logs_by(&mut self, delta: isize) {
        if delta >= 0 {
            let max_idx = self.logs.lines.len().saturating_sub(1);
            self.logs.scroll = (self.logs.scroll + delta as usize).min(max_idx);
            if self.logs.scroll >= max_idx {
                self.logs.follow = true;
            }
        } else {
            self.logs.follow = false;
            self.logs.scroll = self.logs.scroll.saturating_sub((-delta) as usize);
        }
    }

    pub(super) fn scroll_board_horizontal(&mut self, delta: isize) {
        if self.wrap_lines {
            return;
        }
        if delta >= 0 {
            self.main_h_scroll = self.main_h_scroll.saturating_add(delta as u16);
        } else {
            self.main_h_scroll = self.main_h_scroll.saturating_sub((-delta) as u16);
        }
    }
}
