use super::*;

impl AppState {
    pub(super) fn handle_mouse(&mut self, m: MouseEvent) -> Vec<AppAction> {
        let area = Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1);
        let ui = compute_layout(self, area);
        match m.kind {
            MouseEventKind::ScrollDown => self.handle_mouse_wheel(m, &ui, 3),
            MouseEventKind::ScrollUp => self.handle_mouse_wheel(m, &ui, -3),
            MouseEventKind::ScrollLeft => {
                self.handle_mouse_horizontal_wheel(m.column, m.row, &ui, -4)
            }
            MouseEventKind::ScrollRight => {
                self.handle_mouse_horizontal_wheel(m.column, m.row, &ui, 4)
            }
            MouseEventKind::Down(MouseButton::Left) => self.handle_left_down(m, &ui),
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(actions) = self.try_forward_native_termd_mouse(m, &ui) {
                    return actions;
                }
                self.handle_left_drag(m, &ui);
                Vec::new()
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let was_dragging_divider =
                    self.rail_divider.dragging() || self.logs_divider.dragging();
                self.rail_divider.end_drag();
                self.logs_divider.end_drag();
                self.dragging_scrollbar = None;
                if was_dragging_divider {
                    return self.emit_deduped_native_term_resize();
                }
                if let Some(actions) = self.try_forward_native_termd_mouse(m, &ui) {
                    return actions;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn handle_mouse_horizontal_wheel(
        &mut self,
        col: u16,
        row: u16,
        ui: &UiLayout,
        delta: isize,
    ) -> Vec<AppAction> {
        if self.modal.is_some() {
            return Vec::new();
        }
        if self.active_mode == ViewMode::Board
            && rect_contains(ui.main_area, col, row)
            && !self.wrap_lines
        {
            self.scroll_board_horizontal(delta);
        }
        Vec::new()
    }

    pub(super) fn handle_mouse_wheel(
        &mut self,
        m: MouseEvent,
        ui: &UiLayout,
        delta: isize,
    ) -> Vec<AppAction> {
        let col = m.column;
        let row = m.row;
        if self.modal.is_some() {
            if ui
                .modal_popup
                .is_some_and(|popup| rect_contains(popup, col, row))
            {
                self.scroll_modal_by(delta);
            }
            return Vec::new();
        }
        if m.modifiers.contains(KeyModifiers::SHIFT)
            && self.active_mode == ViewMode::Board
            && rect_contains(ui.main_area, col, row)
        {
            self.scroll_board_horizontal(if delta >= 0 { 4 } else { -4 });
            return Vec::new();
        }
        if let Some(rail) = ui.rail_area
            && rect_contains(rail, col, row)
        {
            self.scroll_rail_by(delta);
            return Vec::new();
        }
        if let Some(tree) = ui.files_tree_area
            && rect_contains(tree, col, row)
        {
            self.scroll_files_tree_by(delta);
            return Vec::new();
        }
        if let Some(panel) = ui.diff_files_area
            && rect_contains(panel, col, row)
        {
            self.diff.move_panel_cursor(delta);
            return Vec::new();
        }
        if let Some(roles) = ui.live_roles_area
            && rect_contains(roles, col, row)
        {
            self.live.focus = LiveFocus::Roles;
            self.live.step_nav(if delta >= 0 { 1 } else { -1 });
            return Vec::new();
        }
        if let Some(logs) = ui.logs_area
            && rect_contains(logs, col, row)
        {
            self.scroll_logs_by(delta);
            return Vec::new();
        }
        if rect_contains(ui.main_area, col, row) {
            match self.active_mode {
                ViewMode::Board => self.scroll_board_by(delta),
                ViewMode::Files => {
                    if ui
                        .files_code_area
                        .is_some_and(|code| rect_contains(code, col, row))
                    {
                        self.scroll_files_code_by(delta);
                    }
                }
                ViewMode::Diff => {
                    self.scroll_diff_by(delta);
                }
                ViewMode::Live => {
                    if let Some(term_id) = self.selected_native_term_id() {
                        let tr_area = ui.live_transcript_area.unwrap_or(ui.main_area);
                        let inner = pane_inner_rect(tr_area, ui.bordered);
                        let search_open =
                            self.search.open && self.search.pane == Some(SearchPane::Live);
                        let body = split_transcript_inner(inner, search_open).body;
                        if rect_contains(body, col, row) {
                            let (modes, scroll_offset, top_row, pty_rows) = self
                                .term_mirrors
                                .get(&term_id)
                                .map(|tm| {
                                    (
                                        tm.modes,
                                        tm.scroll_offset,
                                        tm.viewport_top_row(),
                                        tm.pty_size().1,
                                    )
                                })
                                .unwrap_or_default();
                            if self.term_input.mode
                                == crate::input_router::TerminalInputMode::Passthrough
                                && scroll_offset == 0
                                && modes.mouse_tracking()
                                && let Some(bytes) = crate::input_router::encode_sgr_mouse(
                                    m,
                                    col.saturating_sub(body.x),
                                    row.saturating_sub(body.y)
                                        .saturating_add(top_row as u16)
                                        .min(pty_rows.saturating_sub(1)),
                                    modes,
                                )
                            {
                                return vec![AppAction::TermdDataIn { term_id, bytes }];
                            }
                            if delta < 0 {
                                self.term_input.mode =
                                    crate::input_router::TerminalInputMode::CopyScrollback;
                                return self.apply_copy_scroll_action(
                                    &term_id,
                                    crate::input_router::CopyScrollAction::Up(delta.unsigned_abs()),
                                );
                            } else {
                                let actions = self.apply_copy_scroll_action(
                                    &term_id,
                                    crate::input_router::CopyScrollAction::Down(delta as usize),
                                );
                                if self
                                    .term_mirrors
                                    .get(&term_id)
                                    .is_some_and(|tm| tm.scroll_offset == 0)
                                    && self.term_input.mode
                                        == crate::input_router::TerminalInputMode::CopyScrollback
                                {
                                    self.term_input.exit_to_navigation();
                                }
                                return actions;
                            }
                        }
                    } else {
                        self.scroll_live_transcript_by(delta);
                    }
                }
            }
        }
        Vec::new()
    }

    pub(super) fn handle_left_down(&mut self, m: MouseEvent, ui: &UiLayout) -> Vec<AppAction> {
        let col = m.column;
        let row = m.row;
        if self.modal.is_some() {
            let Some(popup) = ui.modal_popup else {
                self.modal = None;
                return Vec::new();
            };
            let on_close = ui
                .modal_close
                .is_some_and(|close| rect_contains(close, col, row));
            if on_close || !rect_contains(popup, col, row) {
                if matches!(self.modal, Some(ModalState::WorkspaceInit { .. })) {
                    self.modal = None;
                    return self.apply_workspace_init_choice(1);
                }
                self.modal = None;
                return Vec::new();
            }
            return self.handle_modal_click(col, row, popup);
        }

        // Draggable rail divider.
        if let Some(divider_x) = ui.rail_divider_x {
            let body_top = ui.top_bar.bottom();
            let body_bottom = ui.status_bar.y;
            if col == divider_x && row >= body_top && row < body_bottom {
                self.rail_divider.start_drag(col, divider_x);
                return Vec::new();
            }
        }
        // Draggable logs divider.
        if let Some(divider_y) = ui.logs_divider_y
            && row == divider_y
            && col >= ui.right_area.x
            && col < ui.right_area.right()
        {
            self.logs_divider.start_drag(row, divider_y);
            return Vec::new();
        }
        // Native scrollbar grab zones.
        if let Some(pane) = self.scrollbar_pane_at(ui, col, row) {
            self.dragging_scrollbar = Some(pane);
            self.apply_scrollbar_at(pane, row, ui);
            return Vec::new();
        }
        // Top bar focused task chip (clicks cycle to the next open task when >1 exists)
        // and view mode pills.
        for (rect, task_id) in &ui.task_tabs {
            if rect_contains(*rect, col, row) {
                self.term_input.exit_to_navigation();
                if self.selected_task.as_deref() == Some(task_id.as_str())
                    && self.open_tabs.len() > 1
                {
                    let cur = self
                        .open_tabs
                        .iter()
                        .position(|t| t == task_id)
                        .unwrap_or(0);
                    let next_id = self.open_tabs[(cur + 1) % self.open_tabs.len()].clone();
                    self.select_task(next_id);
                } else {
                    self.select_task(task_id.clone());
                }
                return Vec::new();
            }
        }
        for (rect, mode) in &ui.mode_pills {
            if rect_contains(*rect, col, row) {
                self.term_input.exit_to_navigation();
                self.switch_view_mode(*mode);
                return Vec::new();
            }
        }
        // Status bar project `orbitd` + focused task `auto-wake`/`manual` chips (left) + mouse/theme chips (right).
        if ui
            .status_daemon_chip
            .is_some_and(|r| rect_contains(r, col, row))
        {
            self.term_input.exit_to_navigation();
            return self.handle_daemon_chip_click();
        }
        if ui
            .status_termd_chip
            .is_some_and(|r| rect_contains(r, col, row))
        {
            self.term_input.exit_to_navigation();
            return self.handle_termd_chip_click();
        }
        if ui
            .status_mode_chip
            .is_some_and(|r| rect_contains(r, col, row))
        {
            self.term_input.exit_to_navigation();
            return self.trigger_toggle_mode();
        }
        if ui
            .status_mouse_chip
            .is_some_and(|r| rect_contains(r, col, row))
        {
            self.term_input.exit_to_navigation();
            return self.toggle_mouse_capture();
        }
        if ui
            .status_theme_chip
            .is_some_and(|r| rect_contains(r, col, row))
        {
            self.term_input.exit_to_navigation();
            self.cycle_theme();
            return Vec::new();
        }
        // Left rail rows.
        if let Some(rail_area) = ui.rail_area
            && rect_contains(rail_area, col, row)
        {
            let inner = sidebar_body_rect(rail_area, ui.bordered);
            if rect_contains(inner, col, row) {
                let idx = (row - inner.y) as usize;
                let rows = self.build_rail_rows();
                if idx < rows.len() {
                    self.focus = FocusPane::Rail;
                    if !matches!(rows[idx], RailRow::Spacer | RailRow::SectionHeader(_)) {
                        self.rail_cursor = idx;
                        self.activate_rail_row();
                    }
                }
            } else {
                self.focus = FocusPane::Rail;
            }
            return Vec::new();
        }
        match self.active_mode {
            ViewMode::Board => {
                for (rect, role) in &ui.board_seat_rows {
                    if rect_contains(*rect, col, row) {
                        let role = role.clone();
                        return self.enter_live_mode_for_role(&role);
                    }
                }
                for (rect, doc_idx) in &ui.doc_tabs {
                    if rect_contains(*rect, col, row) {
                        if let Some((_, doc)) = self.selected_task_docs().get(*doc_idx).cloned() {
                            self.select_board_doc(doc);
                            self.focus = FocusPane::Main;
                        }
                        return Vec::new();
                    }
                }
                for (rect, chip) in &ui.strip_chips {
                    if rect_contains(*rect, col, row) {
                        return self.activate_strip_chip(*chip);
                    }
                }
                if rect_contains(ui.board_body, col, row) {
                    self.focus = FocusPane::Main;
                    return Vec::new();
                }
            }
            ViewMode::Files => {
                if let Some(tree_area) = ui.files_tree_area
                    && rect_contains(tree_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.files.focus_code = false;
                    let inner = sidebar_body_rect(tree_area, ui.bordered);
                    if rect_contains(inner, col, row) {
                        let inner_h = inner.height as usize;
                        let start = self.files.effective_tree_scroll(inner_h);
                        let idx = start + (row - inner.y) as usize;
                        if let Some(selected) = self.files.select_tree_row(idx) {
                            if selected.is_dir {
                                self.files.toggle_selected_dir();
                            } else {
                                self.files.open_file(&selected.path, 0);
                                self.files.focus_code = false;
                            }
                        }
                    }
                    return Vec::new();
                }
                if let Some(code_area) = ui.files_code_area
                    && rect_contains(code_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.files.focus_code = true;
                    let inner = main_body_rect(code_area, ui.bordered);
                    if rect_contains(inner, col, row) {
                        let total = self.files.open_content.lines().count();
                        if total > 0 {
                            let line = self.files.code_scroll + (row - inner.y) as usize;
                            self.files.code_cursor = line.min(total - 1);
                        }
                    }
                    return Vec::new();
                }
            }
            ViewMode::Diff => {
                for (rect, scope) in &ui.diff_scope_tabs {
                    if rect_contains(*rect, col, row) {
                        self.diff.scope = *scope;
                        self.diff.selected_file = None;
                        if *scope == DiffScope::History {
                            self.diff.selected_commit = None;
                        }
                        self.reload_diff();
                        self.focus = FocusPane::Main;
                        self.set_toast(ToastLevel::Info, format!("Diff scope: {}", scope.label()));
                        return Vec::new();
                    }
                }
                if let Some(panel_area) = ui.diff_files_area
                    && rect_contains(panel_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.diff.focus_sidebar = true;
                    let inner = sidebar_body_rect(panel_area, ui.bordered);
                    if rect_contains(inner, col, row) {
                        let inner_h = inner.height as usize;
                        let start = self.diff.effective_panel_scroll(inner_h);
                        let idx = start + (row - inner.y) as usize;
                        if idx < self.diff.panel.len() {
                            self.diff.panel_cursor = idx;
                            self.diff.activate_panel_selection();
                        }
                    }
                    return Vec::new();
                }
                if let Some(diff_area) = ui.diff_area
                    && rect_contains(diff_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.diff.focus_sidebar = false;
                    let inner = main_body_rect(diff_area, ui.bordered);
                    if rect_contains(inner, col, row) && !self.diff.rows.is_empty() {
                        let idx = self.diff.scroll + (row - inner.y) as usize;
                        self.diff.cursor = idx.min(self.diff.rows.len() - 1);
                    }
                    return Vec::new();
                }
            }
            ViewMode::Live => {
                if let Some(mode_rect) = ui.live_mode_badge
                    && rect_contains(mode_rect, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.live.focus = LiveFocus::Transcript;
                    self.live.toggle_view_mode();
                    self.refresh_live_state();
                    self.sync_live_viewport_scroll();
                    return Vec::new();
                }
                if let Some(new_rect) = ui.live_new_badge
                    && rect_contains(new_rect, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.live.focus = LiveFocus::Transcript;
                    self.sync_live_viewport_scroll();
                    if self.live.follow {
                        self.live.toggle_follow();
                    } else {
                        self.live.jump_to_bottom();
                    }
                    return Vec::new();
                }
                for (r, target) in &ui.live_nav_rows {
                    if rect_contains(*r, col, row) {
                        self.term_input.exit_to_navigation();
                        self.focus = FocusPane::Main;
                        self.live.focus = LiveFocus::Roles;
                        let vp = ui
                            .live_roles_area
                            .map(|a| sidebar_body_rect(a, ui.bordered).height as usize)
                            .unwrap_or(0);
                        let nav_rows = self.live.build_nav_rows();
                        let start = self.live.effective_nav_scroll(nav_rows.len(), vp);
                        self.live.nav_scroll = start;
                        let target_cloned = target.clone();
                        if let Some(pos) = nav_rows.iter().position(|nr| nr.target == target_cloned)
                        {
                            self.live.nav_cursor = pos;
                        }
                        let is_seat = matches!(
                            target_cloned,
                            crate::views::live::LiveNavTarget::Seat { .. }
                        );
                        self.live.activate_nav_target(&target_cloned);
                        if is_seat {
                            self.refresh_live_state();
                        }
                        self.sync_live_viewport_scroll();
                        return Vec::new();
                    }
                }
                if let Some(roles_area) = ui.live_roles_area
                    && rect_contains(roles_area, col, row)
                {
                    self.term_input.exit_to_navigation();
                    self.focus = FocusPane::Main;
                    self.live.focus = LiveFocus::Roles;
                    return Vec::new();
                }
                if let Some(tr_area) = ui.live_transcript_area
                    && rect_contains(tr_area, col, row)
                {
                    self.focus = FocusPane::Main;
                    self.live.focus = LiveFocus::Transcript;
                    if let Some(term_id) = self.selected_native_term_id() {
                        let inner = pane_inner_rect(tr_area, ui.bordered);
                        let search_open =
                            self.search.open && self.search.pane == Some(SearchPane::Live);
                        let body = split_transcript_inner(inner, search_open).body;
                        if rect_contains(body, col, row) {
                            if self.term_input.mode
                                == crate::input_router::TerminalInputMode::Navigation
                            {
                                if !self.inline
                                    && !self.readonly
                                    && !self.is_native_term_ready(&term_id)
                                {
                                    self.set_toast(
                                        ToastLevel::Warn,
                                        "Waiting for native termd attach before typing",
                                    );
                                    return Vec::new();
                                }
                                match self
                                    .term_input
                                    .enter_passthrough(self.inline, self.readonly)
                                {
                                    crate::input_router::KeyRouteDecision::ModeChanged(_) => {
                                        return self.on_enter_native_passthrough(term_id);
                                    }
                                    crate::input_router::KeyRouteDecision::BlockedNotice(msg) => {
                                        self.set_toast(ToastLevel::Warn, msg);
                                    }
                                    _ => {}
                                }
                            } else if let Some(actions) = self.try_forward_native_termd_mouse(m, ui)
                            {
                                return actions;
                            }
                        }
                        return Vec::new();
                    }
                    if let Some(line_idx) = self.live_transcript_line_at_row(ui, row) {
                        self.live.transcript_cursor = line_idx;
                        let content_w = self.live_transcript_content_width(ui);
                        let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
                        let (_, tools) = self.live.build_transcript_lines_with_tools(
                            &self.theme,
                            &sym,
                            self.ascii,
                            content_w,
                            self.live_transcript_query(),
                        );
                        if let Some(Some(key)) = tools.get(line_idx).cloned() {
                            self.toggle_live_tool_key(&key);
                        }
                    }
                    return Vec::new();
                }
            }
        }
        if let Some(logs_area) = ui.logs_area
            && rect_contains(logs_area, col, row)
        {
            self.term_input.exit_to_navigation();
            self.focus = FocusPane::Logs;
        }
        Vec::new()
    }

    fn try_forward_native_termd_mouse(
        &self,
        m: MouseEvent,
        ui: &UiLayout,
    ) -> Option<Vec<AppAction>> {
        if self.modal.is_some()
            || self.term_input.mode != crate::input_router::TerminalInputMode::Passthrough
        {
            return None;
        }
        let term_id = self.selected_native_term_id()?;
        let tr_area = ui.live_transcript_area.unwrap_or(ui.main_area);
        let inner = pane_inner_rect(tr_area, ui.bordered);
        let search_open = self.search.open && self.search.pane == Some(SearchPane::Live);
        let body = split_transcript_inner(inner, search_open).body;
        if !rect_contains(body, m.column, m.row) {
            return None;
        }
        let (modes, top_row, pty_rows) = self
            .term_mirrors
            .get(&term_id)
            .map(|tm| (tm.modes, tm.viewport_top_row(), tm.pty_size().1))
            .unwrap_or_default();
        if !modes.mouse_tracking() {
            return None;
        }
        let bytes = crate::input_router::encode_sgr_mouse(
            m,
            m.column.saturating_sub(body.x),
            m.row
                .saturating_sub(body.y)
                .saturating_add(top_row as u16)
                .min(pty_rows.saturating_sub(1)),
            modes,
        )?;
        Some(vec![AppAction::TermdDataIn { term_id, bytes }])
    }

    pub(super) fn handle_left_drag(&mut self, m: MouseEvent, ui: &UiLayout) {
        if self.rail_divider.dragging() {
            let gutter: u16 = 1;
            let available = ui.shell.workspace.width.saturating_sub(gutter);
            let default_a = shell_sidebar_default_width(ui.shell.workspace.width);
            let origin = ui.shell.workspace.x;
            self.rail_divider
                .drag_to(m.column, origin, available, default_a, RAIL_LIMITS);
            return;
        }
        if self.logs_divider.dragging() {
            let available = ui.right_area.height;
            let default_main_h = (available * 70) / 100;
            self.logs_divider.drag_to(
                m.row,
                ui.right_area.y,
                available,
                default_main_h,
                LOGS_LIMITS,
            );
            return;
        }
        if let Some(pane) = self.dragging_scrollbar {
            self.apply_scrollbar_at(pane, m.row, ui);
        }
    }

    pub(super) fn switch_view_mode(&mut self, mode: ViewMode) {
        self.clear_search();
        match mode {
            ViewMode::Board => {
                self.active_mode = mode;
                self.focus = FocusPane::Main;
            }
            ViewMode::Files => {
                self.active_mode = mode;
                self.ensure_files_loaded();
                self.focus = FocusPane::Main;
            }
            ViewMode::Diff => {
                self.enter_diff_mode();
            }
            ViewMode::Live => {
                self.enter_live_mode();
            }
        }
    }

    pub(super) fn activate_strip_chip(
        &mut self,
        action: crate::layout::StripChipAction,
    ) -> Vec<AppAction> {
        match action {
            crate::layout::StripChipAction::ToggleMode => self.trigger_toggle_mode(),
            crate::layout::StripChipAction::WakeRole => {
                self.open_confirm_wake_modal();
                Vec::new()
            }
            crate::layout::StripChipAction::UnbindSeat => {
                self.open_confirm_unbind_modal();
                Vec::new()
            }
            crate::layout::StripChipAction::AnswerCard => {
                self.open_answer_card_modal();
                Vec::new()
            }
        }
    }

    pub(super) fn toggle_mouse_capture(&mut self) -> Vec<AppAction> {
        self.mouse_capture = !self.mouse_capture;
        let lbl = if self.mouse_capture {
            "Mouse capture ON (press m to release for terminal copy)"
        } else {
            "Mouse capture OFF — native terminal selection active (press m to re-enable)"
        };
        self.set_toast(ToastLevel::Info, lbl);
        vec![AppAction::SetMouseCapture(self.mouse_capture)]
    }

    pub(super) fn cycle_theme(&mut self) {
        let next = self.theme.kind.next();
        self.set_theme_kind(next);
        self.set_toast(ToastLevel::Info, format!("Theme: {}", next.as_str()));
    }

    pub fn board_total_lines(&self, width: u16) -> usize {
        let content_w = Self::board_content_width(width);
        let mut total = self.render_document(content_w).lines.len();
        if matches!(self.active_doc, BoardDocKind::State)
            && self.selected_v5_task.is_some()
            && let Some(tid) = self.selected_task.as_deref()
        {
            let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
            total += crate::views::board::load_recent_effects_lines(
                &self.root,
                tid,
                &self.theme,
                &sym,
                content_w as usize,
                self.ascii,
            )
            .len();
        }
        total
    }

    pub(super) fn scrollbar_pane_at(
        &self,
        ui: &UiLayout,
        col: u16,
        row: u16,
    ) -> Option<ScrollbarPane> {
        if self.active_mode == ViewMode::Board
            && let Some(hit) = ui.board_scrollbar
            && hit.contains(col, row)
            && self.board_total_lines(ui.board_body.width) > self.board_viewport_height(ui)
        {
            return Some(ScrollbarPane::Board);
        }
        if self.active_mode == ViewMode::Files {
            if let Some(hit) = ui.files_tree_scrollbar
                && hit.contains(col, row)
                && self.files.tree_rows.len() > hit.track.height as usize
            {
                return Some(ScrollbarPane::FilesTree);
            }
            if let Some(hit) = ui.files_code_scrollbar
                && let Some(code_area) = ui.files_code_area
                && hit.contains(col, row)
            {
                let (total, vp) =
                    crate::views::files::code_viewer_total_lines(self, code_area, ui.bordered);
                if total > vp {
                    return Some(ScrollbarPane::FilesCode);
                }
            }
        }
        if self.active_mode == ViewMode::Diff {
            if let Some(hit) = ui.diff_files_scrollbar
                && hit.contains(col, row)
                && self.diff.panel.len() > hit.track.height as usize
            {
                return Some(ScrollbarPane::DiffFiles);
            }
            if let Some(hit) = ui.diff_scrollbar
                && hit.contains(col, row)
                && self.diff.rows.len() > hit.track.height as usize
            {
                return Some(ScrollbarPane::Diff);
            }
        }
        if self.active_mode == ViewMode::Live
            && let Some(hit) = ui.live_transcript_scrollbar
            && hit.contains(col, row)
        {
            let (total, vp) = self.live_transcript_metrics(ui);
            if total > vp {
                return Some(ScrollbarPane::LiveTranscript);
            }
        }
        if let Some(hit) = ui.logs_scrollbar
            && hit.contains(col, row)
            && self.logs.lines.len() > hit.track.height as usize
        {
            return Some(ScrollbarPane::Logs);
        }
        None
    }

    pub(super) fn apply_scrollbar_at(&mut self, pane: ScrollbarPane, row: u16, ui: &UiLayout) {
        match pane {
            ScrollbarPane::Board => {
                if let Some(hit) = ui.board_scrollbar {
                    let total = self.board_total_lines(ui.board_body.width);
                    let viewport = self.board_viewport_height(ui);
                    let track = Rect::new(
                        hit.track.x,
                        hit.track.y,
                        hit.track.width,
                        (viewport as u16).min(hit.track.height).max(1),
                    );
                    let offset = scrollbar_click_to_offset(row, track, total, viewport);
                    self.main_scroll = offset.min(u16::MAX as usize) as u16;
                }
            }
            ScrollbarPane::FilesTree => {
                if let Some(hit) = ui.files_tree_scrollbar {
                    let total = self.files.tree_rows.len();
                    let viewport = hit.track.height as usize;
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.files.tree_scroll = offset;
                    if total > 0 {
                        let idx = offset.min(total - 1);
                        self.files.select_tree_row(idx);
                    }
                }
            }
            ScrollbarPane::FilesCode => {
                if let Some(hit) = ui.files_code_scrollbar
                    && let Some(code_area) = ui.files_code_area
                {
                    let (total, viewport) =
                        crate::views::files::code_viewer_total_lines(self, code_area, ui.bordered);
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.files.code_scroll = offset;
                    let logical = self.files.open_content.lines().count();
                    if logical > 0 {
                        self.files.code_cursor = offset.min(logical - 1);
                    }
                }
            }
            ScrollbarPane::DiffFiles => {
                if let Some(hit) = ui.diff_files_scrollbar {
                    let total = self.diff.panel.len();
                    let viewport = hit.track.height as usize;
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.diff.panel_scroll = offset;
                    if total > 0 {
                        self.diff.panel_cursor = offset.min(total - 1);
                    }
                }
            }
            ScrollbarPane::Diff => {
                if let Some(hit) = ui.diff_scrollbar {
                    let total = self.diff.rows.len();
                    let viewport = hit.track.height as usize;
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.diff.scroll = offset;
                    if total > 0
                        && (self.diff.cursor < offset
                            || self.diff.cursor >= offset.saturating_add(viewport))
                    {
                        self.diff.cursor = offset.min(total - 1);
                    }
                }
            }
            ScrollbarPane::LiveTranscript => {
                if let Some(hit) = ui.live_transcript_scrollbar {
                    let (total, vp) = self.live_transcript_metrics(ui);
                    if total <= vp {
                        self.live.scroll = 0;
                        self.live.follow = true;
                        self.live.new_while_paused = 0;
                    } else {
                        let offset = scrollbar_click_to_offset(row, hit.track, total, vp);
                        self.live.scroll = offset;
                        self.live.follow = offset >= total.saturating_sub(vp);
                        if self.live.follow {
                            self.live.new_while_paused = 0;
                        }
                    }
                }
            }
            ScrollbarPane::Logs => {
                if let Some(hit) = ui.logs_scrollbar {
                    let total = self.logs.lines.len();
                    let viewport = hit.track.height as usize;
                    let offset = scrollbar_click_to_offset(row, hit.track, total, viewport);
                    self.logs.scroll = offset;
                    self.logs.follow = offset >= total.saturating_sub(viewport);
                }
            }
            ScrollbarPane::Rail => {}
        }
    }

    pub(super) fn scroll_modal_by(&mut self, delta: isize) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        let modal = match modal {
            ModalState::Help { scroll } => {
                let next = if delta >= 0 {
                    scroll.saturating_add(delta as u16)
                } else {
                    scroll.saturating_sub((-delta) as u16)
                };
                ModalState::Help {
                    scroll: next.min(64),
                }
            }
            ModalState::CommandPalette { query, selected } => {
                let count = self.palette_items(&query).len();
                ModalState::CommandPalette {
                    query,
                    selected: stepped_index(selected, delta, count),
                }
            }
            ModalState::FuzzyFiles { query, selected } => {
                let count = fuzzy_filter_files(&self.files.entries, &query).len();
                ModalState::FuzzyFiles {
                    query,
                    selected: stepped_index(selected, delta, count),
                }
            }
            ModalState::LiveGrep {
                query,
                hits,
                selected,
                executed,
            } => {
                let count = if executed { hits.len() } else { 0 };
                ModalState::LiveGrep {
                    query,
                    hits,
                    selected: stepped_index(selected, delta, count),
                    executed,
                }
            }
            ModalState::AnswerCard(mut cm) => {
                if let DecisionCardKind::Select { options, .. } = &cm.card.kind {
                    cm.selected_idx = stepped_index(cm.selected_idx, delta, options.len());
                }
                ModalState::AnswerCard(cm)
            }
            ModalState::ConfirmWake {
                task_id,
                roles,
                selected_idx,
                summary,
            } => ModalState::ConfirmWake {
                task_id,
                roles: roles.clone(),
                selected_idx: stepped_index(selected_idx, delta, roles.len()),
                summary,
            },
            ModalState::ConfirmUnbind {
                task_id,
                seats,
                selected_idx,
            } => ModalState::ConfirmUnbind {
                task_id,
                seats: seats.clone(),
                selected_idx: stepped_index(selected_idx, delta, seats.len()),
            },
            other => other,
        };
        self.modal = Some(modal);
    }

    pub(super) fn handle_modal_click(&mut self, col: u16, row: u16, popup: Rect) -> Vec<AppAction> {
        let list_area = modal_list_area(popup);
        let Some(modal) = self.modal.take() else {
            return Vec::new();
        };
        match modal {
            ModalState::CommandPalette { query, selected } => {
                if rect_contains(list_area, col, row) {
                    let idx = (row - list_area.y) as usize;
                    let items = self.palette_items(&query);
                    if let Some(item) = items.get(idx).cloned() {
                        return self.execute_palette_item(&item.id);
                    }
                }
                self.modal = Some(ModalState::CommandPalette { query, selected });
                Vec::new()
            }
            ModalState::FuzzyFiles { query, selected } => {
                if rect_contains(list_area, col, row) {
                    let idx = (row - list_area.y) as usize;
                    let matches = fuzzy_filter_files(&self.files.entries, &query);
                    if let Some(rel) = matches.get(idx).cloned() {
                        self.active_mode = ViewMode::Files;
                        self.focus = FocusPane::Main;
                        self.files.open_file(&rel, 0);
                        self.files.focus_code = true;
                        return Vec::new();
                    }
                }
                self.modal = Some(ModalState::FuzzyFiles { query, selected });
                Vec::new()
            }
            ModalState::LiveGrep {
                query,
                hits,
                mut selected,
                executed,
            } => {
                if rect_contains(list_area, col, row) {
                    let idx = (row - list_area.y) as usize;
                    if executed {
                        if let Some(hit) = hits.get(idx).cloned() {
                            self.active_mode = ViewMode::Files;
                            self.focus = FocusPane::Main;
                            self.files
                                .open_file(&hit.rel_path, hit.line_num.saturating_sub(1));
                            self.files.focus_code = true;
                            return Vec::new();
                        }
                    } else if idx < list_area.height as usize {
                        selected = idx;
                    }
                }
                self.modal = Some(ModalState::LiveGrep {
                    query,
                    hits,
                    selected,
                    executed,
                });
                Vec::new()
            }
            ModalState::AnswerCard(mut cm) => {
                match &cm.card.kind {
                    DecisionCardKind::Select { options, .. } => {
                        let inner = inner_rect(popup);
                        let chunks = Layout::default()
                            .direction(Direction::Vertical)
                            .constraints([
                                Constraint::Length(3),
                                Constraint::Min(5),
                                Constraint::Length(2),
                            ])
                            .split(inner);
                        let opt_inner = inner_rect(chunks[1]);
                        if rect_contains(opt_inner, col, row) {
                            let idx = (row - opt_inner.y) as usize;
                            if idx < options.len() {
                                cm.selected_idx = idx;
                            }
                        }
                    }
                    DecisionCardKind::Confirm {
                        confirm_label,
                        cancel_label,
                        ..
                    } => {
                        let yes_txt = confirm_label.as_deref().unwrap_or("Yes");
                        let no_txt = cancel_label.as_deref().unwrap_or("No");
                        let inner = inner_rect(popup);
                        let chunks = Layout::default()
                            .direction(Direction::Vertical)
                            .constraints([
                                Constraint::Length(3),
                                Constraint::Min(5),
                                Constraint::Length(2),
                            ])
                            .split(inner);
                        let ci = inner_rect(chunks[1]);
                        let btn_y = ci.y.saturating_add(1);
                        let yes_x = ci.x.saturating_add(2);
                        let yes_w =
                            UnicodeWidthStr::width(format!(" [ {yes_txt} ] ").as_str()) as u16;
                        let no_x = yes_x.saturating_add(yes_w).saturating_add(4);
                        let no_w =
                            UnicodeWidthStr::width(format!(" [ {no_txt} ] ").as_str()) as u16;
                        let clicked =
                            if row == btn_y && col >= yes_x && col < yes_x.saturating_add(yes_w) {
                                Some(true)
                            } else if row == btn_y && col >= no_x && col < no_x.saturating_add(no_w)
                            {
                                Some(false)
                            } else {
                                None
                            };
                        if let Some(value) = clicked {
                            cm.confirm_value = value;
                            let action = CardAnswerAction {
                                task_id: cm.task_id.clone(),
                                card_id: cm.card.id.clone(),
                                actor: "solo/orbit-tui".to_string(),
                                status: CardStatus::Answered,
                                value: Value::Bool(value),
                                note: None,
                            };
                            self.modal = Some(ModalState::AnswerCard(cm));
                            return vec![AppAction::RunAnswerCard(action)];
                        }
                    }
                    _ => {}
                }
                self.modal = Some(ModalState::AnswerCard(cm));
                Vec::new()
            }
            ModalState::ConfirmWake {
                task_id,
                roles,
                mut selected_idx,
                summary,
            } => {
                let inner = inner_rect(popup);
                let start_y = inner.y.saturating_add(2);
                if row >= start_y {
                    let idx = (row - start_y) as usize;
                    if idx < roles.len() {
                        selected_idx = idx;
                    }
                }
                self.modal = Some(ModalState::ConfirmWake {
                    task_id,
                    roles,
                    selected_idx,
                    summary,
                });
                Vec::new()
            }
            ModalState::ConfirmUnbind {
                task_id,
                seats,
                mut selected_idx,
            } => {
                let inner = inner_rect(popup);
                let (win_start, win_end) = crate::views::modals::confirm_unbind_scroll_window(
                    seats.len(),
                    selected_idx,
                    inner.height,
                );
                let start_y = inner.y.saturating_add(2);
                if row >= start_y {
                    let rel = (row - start_y) as usize;
                    let idx = win_start.saturating_add(rel);
                    if idx < win_end && idx < seats.len() {
                        selected_idx = idx;
                    }
                }
                self.modal = Some(ModalState::ConfirmUnbind {
                    task_id,
                    seats,
                    selected_idx,
                });
                Vec::new()
            }
            ModalState::WorkspaceInit {
                target_dir,
                is_git_repo,
                selected_idx,
            } => {
                let inner = inner_rect(popup);
                let first_opt_y = inner
                    .y
                    .saturating_add(crate::views::modals::WORKSPACE_INIT_FIRST_OPT_ROW);
                if row >= first_opt_y && row < first_opt_y.saturating_add(2) {
                    let choice = (row - first_opt_y) as usize;
                    return self.apply_workspace_init_choice(choice);
                }
                self.modal = Some(ModalState::WorkspaceInit {
                    target_dir,
                    is_git_repo,
                    selected_idx,
                });
                Vec::new()
            }
            ModalState::DaemonHealthCheck {
                orbitd_running,
                stale_pid,
                termd_running,
                offer_termd,
                always_on_tasks,
                queued_wakes,
                deferred_wakes,
                selected_idx,
            } => {
                let inner = inner_rect(popup);
                let first_opt_y = inner
                    .y
                    .saturating_add(crate::views::modals::DAEMON_HEALTH_FIRST_OPT_ROW);
                let opt_count: u16 = if !orbitd_running && offer_termd && !termd_running {
                    4
                } else {
                    3
                };
                if row >= first_opt_y && row < first_opt_y.saturating_add(opt_count) {
                    let choice = (row - first_opt_y) as usize;
                    return self.apply_daemon_health_choice(
                        choice,
                        orbitd_running,
                        termd_running,
                        offer_termd,
                    );
                }
                self.modal = Some(ModalState::DaemonHealthCheck {
                    orbitd_running,
                    stale_pid,
                    termd_running,
                    offer_termd,
                    always_on_tasks,
                    queued_wakes,
                    deferred_wakes,
                    selected_idx,
                });
                Vec::new()
            }
            other => {
                self.modal = Some(other);
                Vec::new()
            }
        }
    }
}

pub(super) fn modal_list_area(popup: Rect) -> Rect {
    let inner = inner_rect(popup);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(1)])
        .split(inner);
    chunks[1]
}
