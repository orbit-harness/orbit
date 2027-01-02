use super::files::find_newest_log_file;
use super::*;

impl AppState {
    pub fn enter_live_mode(&mut self) {
        self.active_mode = ViewMode::Live;
        self.focus = FocusPane::Main;
        self.clear_search();
        self.refresh_live_state();
        self.sync_live_viewport_scroll();
    }

    pub fn enter_live_mode_for_role(&mut self, role: &str) -> Vec<AppAction> {
        let board_task_id = self.selected_task.clone();
        // Board seat rows always pass canonical `SessionRecord.seat_key()` (e.g. `executor` or
        // `executor:2`). Match strictly on `seat_key()` — NEVER `session_id` — so a slot-1 seat
        // with `session_id == "executor:2"` can never hijack a click on slot 2 (`executor:2`).
        let exact_session = self
            .selected_task_sessions
            .iter()
            .find(|s| s.seat_key() == role)
            .cloned();
        if let Some(ref tid) = board_task_id {
            self.live.selected_task_id = Some(tid.clone());
            self.live.collapsed_tasks.remove(tid);
        }
        self.enter_live_mode();
        // Enforce exact match within the Board's currently selected task (and exact session_id +
        // handle whenever a v5 SessionRecord exists) so clicking a seat on Task B or slot 2 can
        // never match or arm passthrough for Task A or slot 1.
        let matched = board_task_id.as_deref().and_then(|tid| {
            self.live
                .tasks
                .iter()
                .find(|t| t.task_id == tid)
                .and_then(|group| {
                    let mut seats = group.roles.iter().flat_map(|rg| rg.seats.iter());
                    if let Some(ref rec) = exact_session {
                        seats
                            .find(|r| {
                                r.session_id.as_deref() == Some(rec.session_id.as_str())
                                    && r.handle == rec.handle
                            })
                            .cloned()
                    } else {
                        seats
                            .find(|r| {
                                r.seat_key() == role
                                    || (!role.contains(':') && r.role == role)
                                    || r.session_id.as_deref().is_some_and(|sid| {
                                        sid == role || sid.starts_with(&format!("{role}/"))
                                    })
                            })
                            .cloned()
                    }
                })
        });
        if let Some(entry) = matched {
            self.live
                .select_seat(&entry.task_id, &entry.role, &entry.seat_key());
            self.live.focus = LiveFocus::Transcript;
            self.sync_live_viewport_scroll();
            let mut actions = self.sync_native_term_attachment();
            // Never arm native terminal passthrough on fuzzy/non-exact fallback matches.
            if self.board_click_enters_terminal
                && !self.inline
                && !self.readonly
                && let Some(ref rec) = exact_session
                && let Some(expected_tid) = rec
                    .handle
                    .as_deref()
                    .and_then(crate::termd_client::parse_termd_handle)
                && let Some(term_id) = self.selected_native_term_id()
                && term_id == expected_tid
            {
                if self.is_native_term_ready(&term_id) {
                    self.term_input
                        .enter_passthrough(self.inline, self.readonly);
                    actions.extend(self.on_enter_native_passthrough(term_id));
                } else {
                    self.pending_auto_passthrough = Some(term_id);
                }
            }
            actions
        } else {
            self.live.selected_task_id = board_task_id;
            self.live.selected_role = Some(role.to_string());
            self.live.selected_seat_key = None;
            self.live.selected_run_idx = None;
            self.live.loaded_path = None;
            self.live.loaded_offset = 0;
            self.live.events.clear();
            self.live.blocks.clear();
            self.live.scroll = 0;
            self.live.follow = true;
            self.pending_auto_passthrough = None;
            self.term_input.exit_to_navigation();
            self.live.focus = LiveFocus::Transcript;
            self.sync_live_viewport_scroll();
            self.sync_native_term_attachment()
        }
    }

    /// Synchronize sidebar visibility across all 4 tabs (`Board`, `Agents`, `Files`, `Diff`)
    /// so switching tabs never causes layout jumps.
    pub fn set_sidebar_visible(&mut self, visible: bool) {
        self.rail_visible = visible;
        self.live.sidebar_visible = visible;
        self.diff.sidebar_visible = visible;
        if !visible {
            if self.focus == FocusPane::Rail {
                self.focus = FocusPane::Main;
            }
            self.live.focus = LiveFocus::Transcript;
            self.diff.focus_sidebar = false;
        }
    }

    /// Toggle the shared left sidebar across all 4 modes (`b`, `[` in Navigation, or `ctrl+] b`).
    /// When collapsing/expanding inside `Agents` with a ready native `termd` terminal, emits
    /// `AppAction::TermdResize` for the updated PTY dimensions.
    pub fn toggle_active_sidebar(&mut self) -> Vec<AppAction> {
        let current = match self.active_mode {
            ViewMode::Diff => self.diff.sidebar_visible,
            ViewMode::Live => self.live.sidebar_visible,
            ViewMode::Board | ViewMode::Files => self.rail_visible,
        };
        let next = !current;
        self.set_sidebar_visible(next);
        self.rail_user_override = Some(next);
        self.set_toast(
            ToastLevel::Info,
            if next {
                "Sidebar: shown"
            } else {
                "Sidebar: hidden"
            },
        );
        self.emit_deduped_native_term_resize()
    }

    /// Toggle the bottom `runs/*.log` split pane (`l` or Command Palette `Toggle logs`).
    /// When toggled inside `Agents` with a ready native `termd` terminal, emits one deduped
    /// `AppAction::TermdResize` so the embedded PTY adopts the updated viewport height.
    pub fn toggle_logs_pane(&mut self) -> Vec<AppAction> {
        self.logs.visible = !self.logs.visible;
        if self.logs.visible {
            self.refresh_log_target();
        } else if self.focus == FocusPane::Logs {
            self.focus = FocusPane::Main;
        }
        self.emit_deduped_native_term_resize()
    }

    /// Emit one deduped `AppAction::TermdResize` if an eligible (`!readonly && !inline`) ready
    /// native `termd` terminal is active and its viewport dimensions changed since `last_sent_resize`.
    pub fn emit_deduped_native_term_resize(&mut self) -> Vec<AppAction> {
        if let Some(term_id) = self.selected_native_term_id()
            && let Some((cols, rows)) = self.native_terminal_viewport_dims()
        {
            if let Some(m) = self.term_mirrors.get_mut(&term_id) {
                m.sync_viewport_rows(rows as usize);
            }
            if !self.readonly
                && !self.inline
                && self.is_native_term_ready(&term_id)
                && self
                    .term_mirrors
                    .get(&term_id)
                    .and_then(|m| m.last_sent_resize)
                    != Some((cols, rows))
            {
                if let Some(m) = self.term_mirrors.get_mut(&term_id) {
                    m.last_sent_resize = Some((cols, rows));
                }
                return vec![AppAction::TermdResize {
                    term_id,
                    cols,
                    rows,
                }];
            }
        }
        Vec::new()
    }

    /// Open the `[i]` Seat Details modal showing low-level metadata (`termd://...`, logical
    /// dimensions, generation, PID, CWD, size leader, OSC 7501 summary) kept out of the 1-line header.
    pub fn open_seat_detail_modal(&mut self) {
        let Some(entry) = self.live.selected_entry().cloned() else {
            self.set_toast(ToastLevel::Info, "No seat selected");
            return;
        };
        let seat_id = entry
            .session_id
            .clone()
            .unwrap_or_else(|| entry.seat_label.clone());
        let handle = entry.handle.clone().unwrap_or_else(|| "-".to_string());
        let harness = entry.harness.clone().unwrap_or_else(|| "-".to_string());
        let transport = entry.transport.clone().unwrap_or_else(|| "-".to_string());
        let mirror = entry
            .handle
            .as_deref()
            .and_then(crate::termd_client::parse_termd_handle)
            .and_then(|tid| self.term_mirrors.get(&tid));
        let (liveness, dimensions, generation, pid, cwd, size_leader, osc_summary) =
            if let Some(m) = mirror {
                let liv = if let Some((code, ref sig)) = m.exited {
                    match (code, sig.as_deref()) {
                        (Some(c), _) => format!("exited (code {c})"),
                        (None, Some(s)) => format!("exited (signal {s})"),
                        (None, None) => "exited".to_string(),
                    }
                } else {
                    "live".to_string()
                };
                let dims = m
                    .size_control
                    .as_ref()
                    .map(|sc| format!("{}x{}", sc.cols, sc.rows))
                    .unwrap_or_else(|| {
                        use orbit_vt::VtEngine as _;
                        let (c, r) = m.vt.size();
                        format!("{c}x{r}")
                    });
                let gen_s = if m.generation > 0 {
                    format!("gen {}", m.generation)
                } else {
                    entry
                        .termd_generation
                        .map(|g| format!("gen {g}"))
                        .unwrap_or_else(|| "-".to_string())
                };
                let pid_s = entry
                    .pid
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let cwd_s = m
                    .facts
                    .cwd
                    .clone()
                    .or_else(|| entry.cwd.clone())
                    .unwrap_or_else(|| "-".to_string());
                let leader_s = m
                    .size_control
                    .as_ref()
                    .and_then(|sc| sc.leader_client_id.clone())
                    .unwrap_or_else(|| "-".to_string());
                let osc_s = if !m.facts.osc_7501_records.is_empty() {
                    m.facts
                        .osc_7501_records
                        .iter()
                        .map(|(k, rec)| format!("{k}={:?}", rec.state))
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    entry.status.short_label()
                };
                (liv, dims, gen_s, pid_s, cwd_s, leader_s, osc_s)
            } else {
                (
                    entry.status.short_label(),
                    "-".to_string(),
                    entry
                        .termd_generation
                        .map(|g| format!("gen {g}"))
                        .unwrap_or_else(|| "-".to_string()),
                    entry
                        .pid
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "-".to_string()),
                    entry.cwd.clone().unwrap_or_else(|| "-".to_string()),
                    "-".to_string(),
                    entry.status.short_label(),
                )
            };
        self.term_input.exit_to_navigation();
        self.modal = Some(ModalState::SeatDetail {
            task_id: entry.task_id,
            role: entry.role,
            seat_id,
            harness,
            transport,
            handle,
            liveness,
            dimensions,
            generation,
            pid,
            cwd,
            size_leader,
            osc_summary,
        });
    }

    pub(super) fn live_transcript_content_width(&self, ui: &UiLayout) -> usize {
        let area = ui.live_transcript_area.unwrap_or(ui.main_area);
        let inner = pane_inner_rect(area, ui.bordered);
        (inner.width as usize).saturating_sub(1).max(16)
    }

    pub(super) fn live_transcript_query(&self) -> Option<&str> {
        if self.search.pane == Some(SearchPane::Live) && !self.search.query.is_empty() {
            Some(self.search.query.as_str())
        } else {
            None
        }
    }

    pub(super) fn live_transcript_line_at_row(&self, ui: &UiLayout, row: u16) -> Option<usize> {
        let area = ui.live_transcript_area.unwrap_or(ui.main_area);
        let inner = pane_inner_rect(area, ui.bordered);
        let search_open = self.search.open && self.search.pane == Some(SearchPane::Live);
        let body = split_transcript_inner(inner, search_open).body;
        if row < body.y || row >= body.bottom() {
            return None;
        }
        let content_w = self.live_transcript_content_width(ui);
        let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
        let lines = self.live.build_transcript_lines(
            &self.theme,
            &sym,
            self.ascii,
            content_w,
            self.live_transcript_query(),
        );
        let total = lines.len();
        let vp = body.height as usize;
        let max_scroll = total.saturating_sub(vp);
        let scroll = if self.live.follow {
            max_scroll
        } else {
            self.live.scroll.min(max_scroll)
        };
        let idx = scroll + (row - body.y) as usize;
        (idx < total).then_some(idx)
    }

    pub(super) fn toggle_live_tool_key(&mut self, key: &str) {
        if !self.live.collapsed_tools.remove(key) {
            self.live.collapsed_tools.insert(key.to_string());
        }
        self.sync_live_viewport_scroll();
    }

    pub(super) fn toggle_live_tool_at_cursor(&mut self) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let content_w = self.live_transcript_content_width(&ui);
        let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
        let (lines, tools) = self.live.build_transcript_lines_with_tools(
            &self.theme,
            &sym,
            self.ascii,
            content_w,
            self.live_transcript_query(),
        );
        if lines.is_empty() {
            return;
        }
        let cur = self.live.transcript_cursor.min(lines.len() - 1);
        let found = (cur..tools.len())
            .find_map(|i| tools[i].as_ref().map(|k| (i, k.clone())))
            .or_else(|| {
                (0..cur)
                    .rev()
                    .find_map(|i| tools[i].as_ref().map(|k| (i, k.clone())))
            });
        if let Some((idx, key)) = found {
            self.live.transcript_cursor = idx;
            self.toggle_live_tool_key(&key);
        }
    }

    pub(super) fn live_pending_perm_card(&self) -> Option<DecisionCard> {
        let cid = self.live.pending_perm_card_id()?;
        let v5 = self.selected_v5_task.as_ref()?;
        v5.cards
            .iter()
            .find(|c| c.id == cid && c.status == CardStatus::Pending)
            .cloned()
    }

    pub(super) fn submit_live_perm_decision(&mut self, allow: bool) -> Vec<AppAction> {
        let Some(v5) = self.selected_v5_task.as_ref() else {
            return Vec::new();
        };
        let Some(card) = self.live_pending_perm_card() else {
            self.set_toast(
                ToastLevel::Info,
                "No pending ACP permission card for the selected role",
            );
            return Vec::new();
        };
        let value = if allow {
            match &card.kind {
                DecisionCardKind::Select { options, .. } => options
                    .iter()
                    .find(|o| {
                        let label = o.label.to_ascii_lowercase();
                        o.id == "allow_once"
                            || label.contains("allow_once")
                            || label.contains("allow once")
                    })
                    .map(|o| o.id.clone())
                    .unwrap_or_else(|| "allow_once".to_string()),
                _ => "allow_once".to_string(),
            }
        } else {
            "cancel".to_string()
        };
        let action = CardAnswerAction {
            task_id: v5.task_id.clone(),
            card_id: card.id.clone(),
            actor: "solo/orbit-tui".to_string(),
            status: CardStatus::Answered,
            value: Value::String(value),
            note: Some(if allow {
                "live quick allow once".to_string()
            } else {
                "live quick cancel".to_string()
            }),
        };
        vec![AppAction::RunAnswerCard(action)]
    }

    pub fn refresh_live_state(&mut self) {
        let mut task_ids: Vec<String> = self
            .status
            .tasks
            .iter()
            .filter(|t| {
                !t.archived_only.unwrap_or(false)
                    && !matches!(t.state.as_str(), "done" | "cancelled")
            })
            .map(|t| t.task.clone())
            .collect();
        if let Some(sel) = self.selected_task.as_ref()
            && !task_ids.iter().any(|t| t == sel)
        {
            task_ids.insert(0, sel.clone());
        }
        let mut all_sessions = load_all_sessions(&self.root);
        if all_sessions.is_empty() && !self.selected_task_sessions.is_empty() {
            all_sessions = self.selected_task_sessions.clone();
        }
        self.live.refresh_multi(
            &self.root,
            self.selected_task.as_deref(),
            &task_ids,
            &all_sessions,
            &self.live_runtime,
        );
    }

    pub(super) fn live_transcript_metrics(&self, ui: &UiLayout) -> (usize, usize) {
        let inner = ui
            .live_transcript_area
            .map(|r| pane_inner_rect(r, ui.bordered))
            .unwrap_or(ui.main_inner);
        let search_open = self.search.open && self.search.pane == Some(SearchPane::Live);
        let body = split_transcript_inner(inner, search_open).body;
        let vp = body.height as usize;
        let content_w = (body.width as usize).saturating_sub(1).max(16);
        let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
        let total = self
            .live
            .build_transcript_lines(&self.theme, &sym, self.ascii, content_w, None)
            .len();
        (total, vp)
    }

    pub(super) fn sync_live_viewport_scroll(&mut self) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let (total, vp) = self.live_transcript_metrics(&ui);
        let max_scroll = total.saturating_sub(vp);
        self.live.rendered_lines = total;
        self.live.viewport_height = vp.max(1);
        self.live.max_scroll = max_scroll;
        self.live.transcript_cursor = self.live.transcript_cursor.min(total.saturating_sub(1));
        if self.live.follow {
            self.live.scroll = max_scroll;
        } else {
            self.live.scroll = self.live.scroll.min(max_scroll);
        }
    }

    pub(super) fn scroll_live_transcript_by(&mut self, delta: isize) {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let (total, vp) = self.live_transcript_metrics(&ui);
        let max_scroll = total.saturating_sub(vp);
        self.live.rendered_lines = total;
        self.live.viewport_height = vp.max(1);
        self.live.max_scroll = max_scroll;
        if max_scroll == 0 {
            self.live.scroll = 0;
            self.live.follow = true;
            self.live.new_while_paused = 0;
            return;
        }
        if delta < 0 {
            self.live.follow = false;
            self.live.scroll = self.live.scroll.saturating_sub(delta.unsigned_abs());
        } else {
            let next = self
                .live
                .scroll
                .saturating_add(delta as usize)
                .min(max_scroll);
            self.live.scroll = next;
            if next >= max_scroll {
                self.live.follow = true;
                self.live.new_while_paused = 0;
            }
        }
    }

    pub fn select_task(&mut self, tid: String) {
        self.selected_task = Some(tid.clone());
        self.ensure_tab(&tid);
        self.expanded_tasks.insert(tid.clone());
        self.expanded_stages.insert(tid);
        self.active_doc = BoardDocKind::State;
        self.main_scroll = 0;
        self.main_h_scroll = 0;
        self.clear_search();
        self.reload_active_doc();
        if self.active_mode == ViewMode::Files {
            self.ensure_files_loaded();
        } else if self.active_mode == ViewMode::Diff {
            self.diff.sync_auto_layout(self.terminal_size.0);
            let ws = self.active_workspace_dir();
            self.diff.load_smart(ws);
        }
        if self.logs.visible {
            self.refresh_log_target();
        }
    }

    /// Look up cached `TaskStateV5` for any task (selected task first, then multi-task live map).
    pub fn v5_task(&self, task_id: &str) -> Option<&TaskStateV5> {
        if let Some(sel) = self
            .selected_v5_task
            .as_ref()
            .filter(|v5| v5.task_id == task_id)
        {
            return Some(sel);
        }
        self.task_live.get(task_id).and_then(|s| s.v5.as_ref())
    }

    /// Synchronize live v5 state, bound seats, role activity, and stage badges across **every**
    /// task in `self.status.tasks` in one shared-I/O pass, keeping Board & Left Rail unified.
    pub fn sync_all_tasks_live_state(&mut self) -> bool {
        let prev_cursor_row = self.build_rail_rows().get(self.rail_cursor).cloned();
        let prev_daemon_running = self.live_runtime.daemon_running;
        let prev_daemon_pid = self.live_runtime.daemon_pid;
        let (next_map, mut changed) =
            crate::board_model::sync_all_tasks_live(&self.root, &mut self.status, &self.task_live);
        self.task_live = next_map;
        if let Some(tid) = self.selected_task.as_deref() {
            if let Some(snap) = self.task_live.get(tid) {
                self.selected_v5_task = snap.v5.clone();
                self.selected_task_sessions = snap.sessions.clone();
                self.live_runtime = snap.runtime.clone();
            } else {
                self.selected_v5_task = load_v5_task_detail(&self.root, tid);
                self.selected_task_sessions = load_task_sessions(&self.root, tid);
                self.live_runtime = load_live_runtime(
                    &self.root,
                    Some(tid),
                    self.selected_v5_task.as_ref(),
                    &self.selected_task_sessions,
                );
            }
        } else {
            self.live_runtime = load_live_runtime(&self.root, None, None, &[]);
        }
        if self.live_runtime.daemon_running != prev_daemon_running
            || self.live_runtime.daemon_pid != prev_daemon_pid
        {
            changed = true;
        }
        if changed {
            self.restore_rail_cursor_after_sync(prev_cursor_row.as_ref());
        }
        changed
    }

    pub(super) fn restore_rail_cursor_after_sync(&mut self, prev_row: Option<&RailRow>) {
        let rows = self.build_rail_rows();
        if rows.is_empty() {
            self.rail_cursor = 0;
            return;
        }
        if let Some(prev) = prev_row
            && !matches!(prev, RailRow::SectionHeader(_) | RailRow::Spacer)
            && let Some(pos) = rows.iter().position(|r| match (prev, r) {
                // Follow the same task even if `needs_attention` flipped (NEEDS YOU <-> ACTIVE).
                (RailRow::Task { task_id: a, .. }, RailRow::Task { task_id: b, .. }) => a == b,
                _ => r == prev,
            })
        {
            self.rail_cursor = pos;
            return;
        }
        self.sync_rail_cursor_to_selected();
    }

    pub fn refresh_log_target(&mut self) {
        let Some(tid) = self.selected_task.as_deref() else {
            self.logs.path = None;
            self.logs.lines.clear();
            self.logs.offset = 0;
            return;
        };
        let runs_dir = self.root.join(format!(".orbit/tasks/{tid}/runs"));
        let newest = find_newest_log_file(&runs_dir);
        if newest != self.logs.path {
            self.logs.path = newest;
            self.logs.offset = 0;
            self.logs.lines.clear();
            self.logs.scroll = 0;
            self.logs.follow = true;
        }
        self.poll_log_append();
    }

    /// Incrementally read newly appended bytes from `self.logs.path` without re-reading the entire file.
    pub fn poll_log_append(&mut self) {
        let Some(ref path) = self.logs.path else {
            return;
        };
        let Ok(meta) = fs::metadata(path) else {
            return;
        };
        let len = meta.len();
        if len < self.logs.offset {
            // File truncated or rotated; reset from start.
            self.logs.offset = 0;
            self.logs.lines.clear();
        }
        if len == self.logs.offset {
            return;
        }
        let Ok(mut file) = File::open(path) else {
            return;
        };
        if file.seek(SeekFrom::Start(self.logs.offset)).is_err() {
            return;
        }
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() {
            return;
        }
        self.logs.offset += buf.len() as u64;
        let chunk = String::from_utf8_lossy(&buf);
        for line in chunk.lines() {
            self.logs.lines.push(line.to_string());
        }
        if self.logs.lines.len() > 5000 {
            let drain = self.logs.lines.len() - 5000;
            self.logs.lines.drain(0..drain);
        }
        if self.logs.follow {
            self.logs.scroll = self.logs.lines.len().saturating_sub(1);
        }
    }

    /// Return the active `native_termd` `<term_id>` when viewing a bound native seat in `Agents` (`Single`).
    pub fn selected_native_term_id(&self) -> Option<String> {
        if self.active_mode != ViewMode::Live || self.live.view_mode != LiveViewMode::Single {
            return None;
        }
        let entry = self.live.selected_entry()?;
        if !entry.is_native_termd {
            return None;
        }
        let handle = entry.handle.as_deref()?;
        crate::termd_client::parse_termd_handle(handle)
    }

    /// Compute the inner `(cols, rows)` of the embedded terminal body rect for the current layout.
    pub fn native_terminal_viewport_dims(&self) -> Option<(u16, u16)> {
        let ui = compute_layout(
            self,
            Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
        );
        let tr_area = ui.live_transcript_area.unwrap_or(ui.main_area);
        let inner = pane_inner_rect(tr_area, ui.bordered);
        let search_open = self.search.open && self.search.pane == Some(SearchPane::Live);
        let mut body = split_transcript_inner(inner, search_open).body;
        if self.inline && body.height >= 2 {
            body.height = body.height.saturating_sub(1);
        }
        if let Some(tid) = self.selected_native_term_id()
            && self
                .term_mirrors
                .get(&tid)
                .is_some_and(|m| m.exited.is_some())
            && body.height >= 2
        {
            body.height = body.height.saturating_sub(1);
        }
        if body.width == 0 || body.height == 0 {
            return None;
        }
        Some((body.width.clamp(20, 500), body.height.clamp(6, 200)))
    }

    /// Emit `TermdFocus { focused: true }` and—when this interactive non-inline TUI is not yet
    /// the confirmed Size Leader or its local pane differs from the PTY size—claim Size Leader
    /// and fit the PTY to the current viewport. Also snaps scrollback to live bottom.
    pub(super) fn on_enter_native_passthrough(&mut self, term_id: String) -> Vec<AppAction> {
        let mut actions = vec![AppAction::TermdFocus {
            term_id: term_id.clone(),
            focused: true,
        }];
        if let Some(m) = self.term_mirrors.get_mut(&term_id) {
            m.jump_to_bottom();
        }
        if !self.readonly
            && !self.inline
            && let Some((cols, rows)) = self.native_terminal_viewport_dims()
        {
            let needs_claim = self
                .term_mirrors
                .get(&term_id)
                .is_none_or(|m| !m.is_self_size_leader || m.pty_size() != (cols, rows));
            if needs_claim {
                if let Some(m) = self.term_mirrors.get_mut(&term_id) {
                    m.last_sent_resize = Some((cols, rows));
                }
                actions.push(AppAction::TermdClaimSizeLeader {
                    term_id,
                    cols,
                    rows,
                });
            }
        }
        actions
    }

    /// Explicitly claim Size Leader and fit the selected native `termd` PTY to this window.
    pub(super) fn claim_native_size_leader_and_fit(&mut self) -> Vec<AppAction> {
        if self.readonly || self.inline {
            self.set_toast(
                ToastLevel::Warn,
                "Fitting PTY size is disabled in --readonly / --inline mode",
            );
            return Vec::new();
        }
        let Some(term_id) = self.selected_native_term_id() else {
            self.set_toast(ToastLevel::Info, "Select a native agent terminal first");
            return Vec::new();
        };
        if !self.is_native_term_ready(&term_id) {
            self.set_toast(ToastLevel::Warn, "Waiting for native termd attach");
            return Vec::new();
        }
        let Some((cols, rows)) = self.native_terminal_viewport_dims() else {
            return Vec::new();
        };
        if let Some(m) = self.term_mirrors.get_mut(&term_id) {
            m.last_sent_resize = Some((cols, rows));
            m.jump_to_bottom();
        }
        self.set_toast(ToastLevel::Info, format!("Fitting PTY to {cols}x{rows}"));
        vec![AppAction::TermdClaimSizeLeader {
            term_id,
            cols,
            rows,
        }]
    }

    /// Whether `term_id` has an active acknowledged channel ready to accept `DATA_IN` / `RESIZE`.
    pub fn is_native_term_ready(&self, term_id: &str) -> bool {
        self.term_mirrors
            .get(term_id)
            .is_some_and(|m| m.channel_id.is_some())
    }

    /// Earliest pending DEC 2026 synchronized-output expiration deadline across all mirrors.
    pub fn next_terminal_sync_deadline(&self) -> Option<std::time::Instant> {
        self.term_mirrors
            .values()
            .filter_map(crate::terminal_view::TerminalMirror::sync_deadline)
            .min()
    }

    /// Flush any mirror whose DEC 2026 `sync_deadline` has expired (`BSU` without `ESU`).
    pub fn poll_terminal_sync_timeouts(&mut self, now: std::time::Instant) -> bool {
        let mut flushed = false;
        for mirror in self.term_mirrors.values_mut() {
            if mirror.poll_sync_timeout(now) {
                flushed = true;
            }
        }
        flushed
    }

    /// Synchronize `attached_term_id` with the currently selected native seat, emitting
    /// `TermdDetach` / `TermdAttach` actions (`TermdResize` is deferred until `Attached` ACK).
    pub fn sync_native_term_attachment(&mut self) -> Vec<AppAction> {
        let desired = self.selected_native_term_id();
        if desired == self.attached_term_id {
            return Vec::new();
        }
        let mut actions = Vec::new();
        self.term_input.exit_to_navigation();
        if let Some(old) = self.attached_term_id.take() {
            if let Some(m) = self.term_mirrors.get_mut(&old) {
                m.channel_id = None;
                m.last_sent_resize = None;
                m.awaiting_initial_snapshot = false;
            }
            actions.push(AppAction::TermdDetach { term_id: old });
        }
        if let Some(new_id) = desired {
            let (cols, rows) = self.native_terminal_viewport_dims().unwrap_or_else(|| {
                orbit_core::settings::resolve_termd_default_size(Some(&self.root))
            });
            let mirror = self
                .term_mirrors
                .entry(new_id.clone())
                .or_insert_with(|| crate::terminal_view::TerminalMirror::new(&new_id, cols, rows));
            mirror.channel_id = None;
            mirror.last_sent_resize = None;
            mirror.awaiting_initial_snapshot = true;
            let eligible = !self.readonly && !self.inline;
            actions.push(AppAction::TermdAttach {
                term_id: new_id.clone(),
                size_leader_eligible: eligible,
            });
            self.attached_term_id = Some(new_id);
        }
        actions
    }

    /// Load candidate roles for `task_id` from `RoleRegistry`, falling back to standard roles.
    pub fn spawn_roles_for_task(&self, task_id: &str) -> Vec<String> {
        let mut roles: Vec<String> =
            orbit_core::v5::roles::RoleRegistry::load(&self.root, Some(task_id))
                .map(|reg| reg.list(false).into_iter().map(|r| r.id.clone()).collect())
                .unwrap_or_default();
        if roles.is_empty() {
            roles = vec![
                "planner".to_string(),
                "executor".to_string(),
                "reviewer".to_string(),
            ];
        }
        roles
    }

    /// Check whether the default seat for `(task_id, role)` is already occupied and suggest
    /// the next free multi-seat slot (`"2"`, `"3"`, ...) when occupied (empty when unbound).
    pub fn suggest_spawn_slot(&self, task_id: &str, role: &str) -> (bool, String) {
        let sessions = load_task_sessions(&self.root, task_id);
        let occupied_keys: HashSet<String> = sessions.iter().map(SessionRecord::seat_key).collect();
        let default_occupied = occupied_keys.contains(role);
        if !default_occupied || role == "solo" {
            return (default_occupied, String::new());
        }
        for idx in 2..=99 {
            let candidate = idx.to_string();
            let seat_key = format!("{role}:{candidate}");
            if !occupied_keys.contains(&seat_key) {
                return (true, candidate);
            }
        }
        (true, "next".to_string())
    }

    /// Open the Agent-Only `[n] Spawn & Bind Agent` modal (`Task -> Role -> Slot -> Harness -> Replace`).
    pub fn open_spawn_agent_modal(&mut self) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "Spawn & Bind Agent is disabled in --readonly mode",
            );
            return;
        }
        let mut tasks: Vec<String> = self
            .status
            .tasks
            .iter()
            .filter(|t| {
                !t.archived_only.unwrap_or(false)
                    && !matches!(t.state.as_str(), "done" | "cancelled")
            })
            .map(|t| t.task.clone())
            .collect();
        if tasks.is_empty()
            && let Some(sel) = self.selected_task.clone()
        {
            tasks.push(sel);
        }
        if tasks.is_empty() {
            self.set_toast(
                ToastLevel::Info,
                "No active task yet — create a task first, then spawn & bind an agent",
            );
            self.open_create_task_modal();
            return;
        }
        let preferred_task = self
            .live
            .selected_task_id
            .as_deref()
            .or(self.selected_task.as_deref());
        let task_idx = preferred_task
            .and_then(|tid| tasks.iter().position(|t| t == tid))
            .unwrap_or(0);
        let chosen_task = tasks[task_idx].clone();
        let roles = self.spawn_roles_for_task(&chosen_task);
        let bound_roles: HashSet<String> = load_task_sessions(&self.root, &chosen_task)
            .into_iter()
            .map(|s| s.role)
            .collect();
        let role_idx = roles
            .iter()
            .position(|r| r == "executor" && !bound_roles.contains(r))
            .or_else(|| roles.iter().position(|r| !bound_roles.contains(r)))
            .or_else(|| roles.iter().position(|r| r == "executor"))
            .unwrap_or(0);
        let (role_occupied, slot) = roles
            .get(role_idx)
            .map(|r| self.suggest_spawn_slot(&chosen_task, r))
            .unwrap_or((false, String::new()));

        let mut harnesses = orbit_core::v5::acp_catalog::interactive_harness_ids();
        if harnesses.is_empty() {
            harnesses = vec![
                "pi".to_string(),
                "claude".to_string(),
                "codex".to_string(),
                "opencode".to_string(),
            ];
        }
        self.term_input.exit_to_navigation();
        self.modal = Some(ModalState::SpawnAgent {
            tasks,
            task_idx,
            roles,
            role_idx,
            slot,
            slot_edited: false,
            role_occupied,
            harnesses,
            harness_idx: 0,
            replace: false,
            active_field: 0,
            error: None,
        });
    }

    /// Apply a UI-agnostic `TermdClientEvent` to the local terminal mirror state.
    pub fn handle_termd_event(
        &mut self,
        ev: crate::termd_client::TermdClientEvent,
    ) -> Vec<AppAction> {
        use crate::termd_client::TermdClientEvent;
        match ev {
            TermdClientEvent::Connected { .. } => {
                self.termd_connected = true;
                Vec::new()
            }
            TermdClientEvent::Disconnected { .. } => {
                self.termd_connected = false;
                for m in self.term_mirrors.values_mut() {
                    m.channel_id = None;
                    m.last_sent_resize = None;
                    m.self_client_id = None;
                    m.is_self_size_leader = false;
                    m.awaiting_initial_snapshot = false;
                }
                self.term_input.exit_to_navigation();
                Vec::new()
            }
            TermdClientEvent::Attached {
                term_id,
                channel_id,
                generation,
                history_end_line,
                modes,
                facts,
                size_control,
            } => {
                self.termd_connected = true;
                let mirror = self.term_mirrors.entry(term_id.clone()).or_insert_with(|| {
                    crate::terminal_view::TerminalMirror::new(
                        &term_id,
                        size_control.cols,
                        size_control.rows,
                    )
                });
                mirror.apply_attached(
                    channel_id,
                    generation,
                    history_end_line,
                    modes,
                    facts,
                    size_control,
                );
                let mut actions = Vec::new();
                if !self.readonly
                    && !self.inline
                    && self.attached_term_id.as_deref() == Some(term_id.as_str())
                    && let Some((cols, rows)) = self.native_terminal_viewport_dims()
                    && let Some(m) = self.term_mirrors.get_mut(&term_id)
                    && m.is_self_size_leader
                {
                    m.last_sent_resize = Some((cols, rows));
                    // Only send RESIZE when the server PTY actually differs from our viewport;
                    // avoiding same-size RESIZE prevents a spurious SIGWINCH redraw flash on reopen.
                    if m.pty_size() != (cols, rows) {
                        actions.push(AppAction::TermdResize {
                            term_id: term_id.clone(),
                            cols,
                            rows,
                        });
                    }
                }
                if self.pending_auto_passthrough.as_deref() == Some(term_id.as_str()) {
                    self.pending_auto_passthrough = None;
                    if !self.inline
                        && !self.readonly
                        && self.attached_term_id.as_deref() == Some(term_id.as_str())
                        && matches!(
                            self.term_input
                                .enter_passthrough(self.inline, self.readonly),
                            crate::input_router::KeyRouteDecision::ModeChanged(_)
                        )
                    {
                        actions.extend(self.on_enter_native_passthrough(term_id));
                    }
                }
                actions
            }
            TermdClientEvent::DataOut { term_id, bytes } => {
                let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                let mirror = self
                    .term_mirrors
                    .entry(term_id.clone())
                    .or_insert_with(|| crate::terminal_view::TerminalMirror::new_default(&term_id));
                mirror.apply_data_out(&bytes);
                if len > 0 {
                    vec![AppAction::TermdAckBytes {
                        term_id,
                        bytes: len,
                    }]
                } else {
                    Vec::new()
                }
            }
            TermdClientEvent::Resync { term_id, payload } => {
                let mirror = self.term_mirrors.entry(term_id.clone()).or_insert_with(|| {
                    crate::terminal_view::TerminalMirror::new(&term_id, payload.cols, payload.rows)
                });
                mirror.apply_resync(&payload);
                Vec::new()
            }
            TermdClientEvent::FactsChanged { term_id, facts } => {
                let toast_msg = facts
                    .extra
                    .as_ref()
                    .and_then(|v| v.get("toast"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let mirror = self
                    .term_mirrors
                    .entry(term_id.clone())
                    .or_insert_with(|| crate::terminal_view::TerminalMirror::new_default(&term_id));
                mirror.apply_facts(facts);
                if let Some(msg) = toast_msg {
                    self.set_toast(ToastLevel::Warn, msg);
                }
                Vec::new()
            }
            TermdClientEvent::SizeControl { term_id, payload } => {
                let mirror = self.term_mirrors.entry(term_id.clone()).or_insert_with(|| {
                    crate::terminal_view::TerminalMirror::new(&term_id, payload.cols, payload.rows)
                });
                mirror.apply_size_control(payload);
                Vec::new()
            }
            TermdClientEvent::SizeLeaderClaimed { term_id, payload } => {
                let mirror = self.term_mirrors.entry(term_id.clone()).or_insert_with(|| {
                    crate::terminal_view::TerminalMirror::new(&term_id, payload.cols, payload.rows)
                });
                mirror.apply_size_leader_claimed(payload);
                Vec::new()
            }
            TermdClientEvent::SessionExited {
                term_id,
                exit_code,
                signal,
            } => {
                let mirror = self
                    .term_mirrors
                    .entry(term_id.clone())
                    .or_insert_with(|| crate::terminal_view::TerminalMirror::new_default(&term_id));
                mirror.apply_exited(exit_code, signal);
                if self.attached_term_id.as_deref() == Some(term_id.as_str()) {
                    self.term_input.exit_to_navigation();
                }
                Vec::new()
            }
            TermdClientEvent::ScreenHistory { term_id, result } => {
                if let Some(mirror) = self.term_mirrors.get_mut(&term_id) {
                    mirror.apply_history_page(result);
                }
                Vec::new()
            }
            TermdClientEvent::ChannelClosed { term_id, reason } => {
                if let Some(mirror) = self.term_mirrors.get_mut(&term_id) {
                    mirror.channel_id = None;
                    mirror.last_sent_resize = None;
                    mirror.self_client_id = None;
                    mirror.is_self_size_leader = false;
                    mirror.awaiting_initial_snapshot = false;
                }
                if self.attached_term_id.as_deref() == Some(term_id.as_str()) {
                    self.term_input.exit_to_navigation();
                    if !reason.is_empty() && reason != "detached" {
                        self.set_toast(ToastLevel::Warn, format!("termd channel closed: {reason}"));
                    }
                }
                Vec::new()
            }
        }
    }

    /// Execute a `CopyScrollAction` against the selected native terminal mirror.
    pub fn apply_copy_scroll_action(
        &mut self,
        term_id: &str,
        action: crate::input_router::CopyScrollAction,
    ) -> Vec<AppAction> {
        use crate::input_router::CopyScrollAction;
        let page_h = self
            .native_terminal_viewport_dims()
            .map(|(_, h)| h.saturating_sub(2).max(4) as usize)
            .unwrap_or(16);
        let Some(mirror) = self.term_mirrors.get_mut(term_id) else {
            return Vec::new();
        };
        match action {
            CopyScrollAction::Up(n) => {
                if let Some((start_abs_line, rows)) = mirror.scroll_up(n) {
                    return vec![AppAction::TermdReadScreen {
                        term_id: term_id.to_string(),
                        start_abs_line,
                        rows,
                    }];
                }
            }
            CopyScrollAction::Down(n) => {
                mirror.scroll_down(n);
            }
            CopyScrollAction::PageUp => {
                if let Some((start_abs_line, rows)) = mirror.scroll_up(page_h) {
                    return vec![AppAction::TermdReadScreen {
                        term_id: term_id.to_string(),
                        start_abs_line,
                        rows,
                    }];
                }
            }
            CopyScrollAction::PageDown => {
                mirror.scroll_down(page_h);
            }
            CopyScrollAction::Top => {
                let max_off = mirror.max_scroll_offset();
                if let Some((start_abs_line, rows)) = mirror.scroll_up(max_off) {
                    return vec![AppAction::TermdReadScreen {
                        term_id: term_id.to_string(),
                        start_abs_line,
                        rows,
                    }];
                }
            }
            CopyScrollAction::BottomAndExit => {
                mirror.jump_to_bottom();
                self.term_input.exit_to_navigation();
            }
            CopyScrollAction::CopyVisible => {
                let text = mirror.visible_plain_text();
                self.set_toast(
                    ToastLevel::Info,
                    "Copied visible terminal viewport (OSC 52)",
                );
                return vec![AppAction::CopyOsc52(text)];
            }
        }
        Vec::new()
    }
}
