use super::files::read_doc_content_safe;
use super::*;

impl AppState {
    pub(super) fn reduce_normal_key(&mut self, key: KeyEvent) -> Vec<AppAction> {
        // Consume the trailing `c` of vim-style `]c` / `[c` chords (`]`/`[` already jumped one hunk)
        // and handle `<prefix> <toggle_sidebar>` universal sidebar toggle in Navigation mode.
        if let Some(bracket) = self.pending_bracket.take() {
            if bracket == '\x1d' && self.keymap.toggle_sidebar.matches(key) {
                return self.toggle_active_sidebar();
            }
            if self.active_mode == ViewMode::Diff && key.code == KeyCode::Char('c') {
                return Vec::new();
            }
        }

        if self.keymap.terminal_prefix.matches(key) {
            self.pending_bracket = Some('\x1d');
            return Vec::new();
        }
        if self.keymap.command_palette.matches(key) {
            self.modal = Some(ModalState::CommandPalette {
                query: String::new(),
                selected: 0,
            });
            return Vec::new();
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('d') => {
                    self.scroll_focused(10);
                    return Vec::new();
                }
                KeyCode::Char('u') => {
                    self.scroll_focused(-10);
                    return Vec::new();
                }
                _ => {}
            }
        }

        if self.search.open {
            if !self.search.confirmed {
                match key.code {
                    KeyCode::Esc => {
                        self.clear_search();
                    }
                    KeyCode::Enter => {
                        self.confirm_search();
                    }
                    KeyCode::Backspace => {
                        self.search.query.pop();
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.search.query.push(c);
                    }
                    _ => {}
                }
                return Vec::new();
            } else {
                match key.code {
                    KeyCode::Esc => {
                        self.clear_search();
                        return Vec::new();
                    }
                    KeyCode::Char('n') => {
                        self.step_search(1);
                        return Vec::new();
                    }
                    KeyCode::Char('N') => {
                        self.step_search(-1);
                        return Vec::new();
                    }
                    KeyCode::Char('/') => {
                        self.search.confirmed = false;
                        self.search.query.clear();
                        self.search.matches.clear();
                        self.search.match_idx = 0;
                        return Vec::new();
                    }
                    _ => {}
                }
            }
        }

        // Dynamic user-customizable keybindings (`tui.keybindings`).
        if let Some(mode) = self.keymap.tab_match(key) {
            match mode {
                ViewMode::Board => {
                    self.clear_search();
                    self.active_mode = ViewMode::Board;
                    self.sync_all_tasks_live_state();
                    if let Some(tid) = self.selected_task.as_deref()
                        && matches!(self.active_doc, BoardDocKind::State)
                    {
                        let path = self.root.join(format!(".orbit/tasks/{tid}/state.md"));
                        self.doc_content = read_doc_content_safe(&path);
                    }
                    self.clamp_board_scroll();
                }
                ViewMode::Live => self.enter_live_mode(),
                ViewMode::Files => self.switch_view_mode(ViewMode::Files),
                ViewMode::Diff => self.enter_diff_mode(),
            }
            return Vec::new();
        }
        if self.keymap.toggle_sidebar.matches(key) {
            return self.toggle_active_sidebar();
        }
        if self.keymap.cycle_theme.matches(key) {
            let next = self.theme.kind.next();
            self.set_theme_kind(next);
            self.set_toast(ToastLevel::Info, format!("Theme: {}", next.as_str()));
            return Vec::new();
        }
        if self.keymap.open_help.matches(key) {
            self.modal = Some(ModalState::Help { scroll: 0 });
            return Vec::new();
        }
        if self.keymap.toggle_logs.matches(key) {
            return self.toggle_logs_pane();
        }
        if self.active_mode == ViewMode::Files && self.keymap.open_diff.matches(key) {
            let target_rel = self.files.open_rel_path.clone();
            self.clear_search();
            self.active_mode = ViewMode::Diff;
            self.focus = FocusPane::Main;
            self.diff.focus_sidebar = false;
            self.diff.sync_auto_layout(self.terminal_size.0);
            let ws = self.active_workspace_dir();
            if let Some(rel) = target_rel {
                if !self.diff.load_for_file(ws, &rel) {
                    self.set_toast(ToastLevel::Info, format!("No diff changes for {rel}"));
                }
            } else {
                self.diff.load_smart(ws);
            }
            return Vec::new();
        }
        if self.active_mode == ViewMode::Live {
            if self.live.pending_perm_card_id().is_none() && self.keymap.new_task.matches(key) {
                self.open_create_task_modal();
                return Vec::new();
            }
            if self.live.pending_perm_card_id().is_none() && self.keymap.spawn_seat.matches(key) {
                self.open_spawn_agent_modal();
                return Vec::new();
            }
            if self.focus == FocusPane::Main
                && self.live.focus == LiveFocus::Transcript
                && self.selected_native_term_id().is_some()
                && self.keymap.focus_terminal.matches(key)
            {
                if let Some(term_id) = self.selected_native_term_id() {
                    if !self.inline && !self.readonly && !self.is_native_term_ready(&term_id) {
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
                            return vec![AppAction::TermdFocus {
                                term_id,
                                focused: true,
                            }];
                        }
                        crate::input_router::KeyRouteDecision::BlockedNotice(msg) => {
                            self.set_toast(ToastLevel::Warn, msg);
                        }
                        _ => {}
                    }
                }
                return Vec::new();
            }
        }

        match key.code {
            KeyCode::Char('Q') | KeyCode::Char('q') => {
                self.should_quit = true;
                vec![AppAction::Quit]
            }
            KeyCode::Esc => {
                if self.active_mode == ViewMode::Files && self.files.visual_anchor.is_some() {
                    self.files.visual_anchor = None;
                } else if self.active_mode == ViewMode::Diff && self.diff.visual_anchor.is_some() {
                    self.diff.visual_anchor = None;
                } else if self.active_mode == ViewMode::Files
                    && self.focus == FocusPane::Main
                    && self.files.focus_code
                {
                    self.files.focus_code = false;
                } else {
                    self.focus = FocusPane::Rail;
                }
                Vec::new()
            }
            KeyCode::Tab => {
                if self.active_mode == ViewMode::Files && self.focus == FocusPane::Main {
                    self.files.focus_code = !self.files.focus_code;
                    return Vec::new();
                }
                if self.active_mode == ViewMode::Diff && self.diff.sidebar_visible {
                    self.diff.focus_sidebar = !self.diff.focus_sidebar;
                    return Vec::new();
                }
                if self.active_mode == ViewMode::Live && self.live.sidebar_visible {
                    self.live.focus = match self.live.focus {
                        LiveFocus::Roles => LiveFocus::Transcript,
                        LiveFocus::Transcript => LiveFocus::Roles,
                    };
                    return Vec::new();
                }
                let has_board_rail = self.active_mode == ViewMode::Board && self.rail_visible;
                self.focus = match self.focus {
                    FocusPane::Rail => FocusPane::Main,
                    FocusPane::Main => {
                        if self.logs.visible {
                            FocusPane::Logs
                        } else if has_board_rail {
                            FocusPane::Rail
                        } else {
                            FocusPane::Main
                        }
                    }
                    FocusPane::Logs => {
                        if has_board_rail {
                            FocusPane::Rail
                        } else {
                            FocusPane::Main
                        }
                    }
                };
                Vec::new()
            }
            KeyCode::BackTab => {
                if self.open_tabs.len() > 1 {
                    let cur = self
                        .selected_task
                        .as_deref()
                        .and_then(|id| self.open_tabs.iter().position(|t| t == id))
                        .unwrap_or(0);
                    let next_id = self.open_tabs[(cur + 1) % self.open_tabs.len()].clone();
                    self.select_task(next_id);
                }
                Vec::new()
            }
            KeyCode::Char('B') => {
                let next = self.border_mode.next();
                self.set_border_mode(next);
                self.set_toast(ToastLevel::Info, format!("Borders: {}", next.as_str()));
                Vec::new()
            }
            KeyCode::Char('z') if self.active_mode == ViewMode::Diff => {
                self.diff.full_context = !self.diff.full_context;
                self.reload_diff();
                self.set_toast(
                    ToastLevel::Info,
                    if self.diff.full_context {
                        "Diff context: full file"
                    } else {
                        "Diff context: 3 lines"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('z') if self.active_mode == ViewMode::Board => {
                self.show_all_slices = !self.show_all_slices;
                self.set_toast(
                    ToastLevel::Info,
                    if self.show_all_slices {
                        "Slices: showing all"
                    } else {
                        "Slices: active only"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('c') => {
                if self.active_mode == ViewMode::Live {
                    self.live.clear_view();
                    self.set_toast(
                        ToastLevel::Info,
                        "Cleared Live view (file intact; press r to reload)",
                    );
                } else {
                    self.show_closed = !self.show_closed;
                }
                Vec::new()
            }
            KeyCode::Char('E')
                if self.active_mode == ViewMode::Files
                    && self.focus == FocusPane::Main
                    && !self.files.focus_code =>
            {
                self.files.expand_all_dirs();
                self.set_toast(ToastLevel::Info, "Files: expanded all folders");
                Vec::new()
            }
            KeyCode::Char('C')
                if self.active_mode == ViewMode::Files
                    && self.focus == FocusPane::Main
                    && !self.files.focus_code =>
            {
                self.files.collapse_all_dirs();
                self.set_toast(ToastLevel::Info, "Files: collapsed all folders");
                Vec::new()
            }
            KeyCode::Char('C') => {
                self.show_claims = !self.show_claims;
                Vec::new()
            }
            KeyCode::Char('s') => {
                self.cycle_board_doc();
                Vec::new()
            }
            KeyCode::Char('w') => {
                if self.active_mode == ViewMode::Diff {
                    self.diff.wrap_lines = !self.diff.wrap_lines;
                    self.set_toast(
                        ToastLevel::Info,
                        if self.diff.wrap_lines {
                            "Diff wrap: on"
                        } else {
                            "Diff wrap: off"
                        },
                    );
                } else {
                    self.wrap_lines = !self.wrap_lines;
                    if self.wrap_lines {
                        self.main_h_scroll = 0;
                    }
                    self.set_toast(
                        ToastLevel::Info,
                        if self.wrap_lines {
                            "[WRAP ON]"
                        } else {
                            "[WRAP OFF]"
                        },
                    );
                }
                Vec::new()
            }
            KeyCode::Char('r') if self.active_mode == ViewMode::Files => {
                self.files.raw_markdown = !self.files.raw_markdown;
                self.files.code_scroll = 0;
                self.files.visual_anchor = None;
                self.set_toast(
                    ToastLevel::Info,
                    if self.files.raw_markdown {
                        "Markdown: raw · r render"
                    } else {
                        "Markdown: rendered · r raw"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('r') if self.active_mode == ViewMode::Live => {
                if let Some(term_id) = self.selected_native_term_id()
                    && self
                        .term_mirrors
                        .get(&term_id)
                        .is_some_and(|m| m.exited.is_some())
                {
                    if self.readonly {
                        self.set_toast(ToastLevel::Warn, "Restart disabled in --readonly mode");
                        return Vec::new();
                    }
                    if let Some((task_id, role, entry_harness)) = self
                        .live
                        .selected_entry()
                        .map(|e| (e.task_id.clone(), e.role.clone(), e.harness.clone()))
                    {
                        let harness = entry_harness
                            .or_else(|| {
                                orbit_core::v5::acp_catalog::interactive_harness_ids()
                                    .into_iter()
                                    .next()
                            })
                            .unwrap_or_else(|| "pi".to_string());
                        self.set_toast(
                            ToastLevel::Info,
                            format!("Restarting {role} ({harness}) in {task_id}..."),
                        );
                        return vec![AppAction::SpawnNativeAgent(SpawnAgentAction {
                            task_id,
                            role,
                            harness,
                            replace: true,
                        })];
                    }
                }
                self.live.cleared_count = 0;
                self.live.loaded_path = None;
                self.live.loaded_offset = 0;
                self.live.merged_cleared_count = 0;
                self.live.merged_task_id = None;
                self.live.merged_offsets.clear();
                self.live.merged_events.clear();
                self.live.merged_blocks.clear();
                self.live.new_while_paused = 0;
                self.refresh_live_state();
                self.sync_live_viewport_scroll();
                self.set_toast(ToastLevel::Info, "Refreshed Live ACP stream");
                Vec::new()
            }
            KeyCode::Char('u')
                if self.active_mode == ViewMode::Live
                    && self.selected_native_term_id().is_some_and(|tid| {
                        self.term_mirrors
                            .get(&tid)
                            .is_some_and(|m| m.exited.is_some())
                    }) =>
            {
                self.open_confirm_unbind_modal();
                Vec::new()
            }
            KeyCode::Char('f') if self.active_mode == ViewMode::Live => {
                self.sync_live_viewport_scroll();
                self.live.toggle_follow();
                self.set_toast(
                    ToastLevel::Info,
                    if self.live.follow {
                        "Live auto-scroll: ON"
                    } else {
                        "Live auto-scroll: PAUSED"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('r') => {
                self.set_toast(ToastLevel::Info, "Refreshing board…");
                vec![AppAction::FetchStatus]
            }
            KeyCode::Char('t') if self.active_mode == ViewMode::Live => {
                self.live.collapse_tool_details = !self.live.collapse_tool_details;
                // Clear per-tool and per-tool-group overrides so `t` cleanly expands or collapses
                // ALL tools together (preserving `block_*` long-prose expansion toggles).
                self.live
                    .collapsed_tools
                    .retain(|k| k.starts_with("block_"));
                self.sync_live_viewport_scroll();
                self.set_toast(
                    ToastLevel::Info,
                    if self.live.collapse_tool_details {
                        "Live tool details: collapsed"
                    } else {
                        "Live tool details: expanded"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('i') if self.active_mode == ViewMode::Live => {
                self.open_seat_detail_modal();
                Vec::new()
            }
            KeyCode::Char('m') if self.active_mode == ViewMode::Diff => {
                self.diff.scope = match self.diff.scope {
                    DiffScope::Branch => DiffScope::Unstaged,
                    _ => DiffScope::Branch,
                };
                self.diff.selected_file = None;
                self.reload_diff();
                self.set_toast(
                    ToastLevel::Info,
                    format!(
                        "Diff mode: {}",
                        crate::layout::diff_header_scope_badge(self.diff.scope)
                    ),
                );
                Vec::new()
            }
            KeyCode::Char('m') if self.active_mode == ViewMode::Live => {
                self.live.toggle_view_mode();
                self.refresh_live_state();
                self.sync_live_viewport_scroll();
                self.set_toast(
                    ToastLevel::Info,
                    format!("Live view: {}", self.live.view_mode.label()),
                );
                Vec::new()
            }
            KeyCode::Char('v') if self.active_mode == ViewMode::Live => {
                self.live.toggle_thoughts();
                self.sync_live_viewport_scroll();
                self.set_toast(
                    ToastLevel::Info,
                    if self.live.show_thoughts {
                        "Live [THOUGHT]: shown"
                    } else {
                        "Live [THOUGHT]: hidden"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('R')
                if self.active_mode == ViewMode::Live
                    && self.live.view_mode == LiveViewMode::Merged =>
            {
                self.live.cycle_merged_role_filter();
                self.sync_live_viewport_scroll();
                let lbl = self
                    .live
                    .merged_role_filter
                    .as_deref()
                    .unwrap_or("all roles");
                self.set_toast(ToastLevel::Info, format!("Live Merged filter: {lbl}"));
                Vec::new()
            }
            KeyCode::Char('m') => {
                self.mouse_capture = !self.mouse_capture;
                let lbl = if self.mouse_capture {
                    "Mouse capture ON (press m to release for terminal copy)"
                } else {
                    "Mouse capture OFF — native terminal selection active (press m to re-enable)"
                };
                self.set_toast(ToastLevel::Info, lbl);
                vec![AppAction::SetMouseCapture(self.mouse_capture)]
            }
            KeyCode::Char('/') => {
                self.open_search_for_context();
                Vec::new()
            }
            KeyCode::Char('p') => self.trigger_copy_pickup(),
            KeyCode::Char('f') => {
                self.ensure_files_loaded();
                self.modal = Some(ModalState::FuzzyFiles {
                    query: String::new(),
                    selected: 0,
                });
                Vec::new()
            }
            KeyCode::Char('F') => {
                self.ensure_files_loaded();
                self.modal = Some(ModalState::LiveGrep {
                    query: String::new(),
                    hits: Vec::new(),
                    selected: 0,
                    executed: false,
                });
                Vec::new()
            }
            KeyCode::Char('v') if self.active_mode == ViewMode::Diff => {
                self.diff.side_by_side = !self.diff.side_by_side;
                self.diff.side_by_side_auto = false;
                self.set_toast(
                    ToastLevel::Info,
                    if self.diff.side_by_side {
                        "Diff: Side-by-Side"
                    } else {
                        "Diff: Unified"
                    },
                );
                Vec::new()
            }
            KeyCode::Char('H') if self.active_mode == ViewMode::Diff => {
                self.diff.scope = DiffScope::History;
                self.diff.selected_file = None;
                self.diff.selected_commit = None;
                self.reload_diff();
                self.set_toast(ToastLevel::Info, "Diff scope: History");
                Vec::new()
            }
            KeyCode::Char('o') if self.active_mode == ViewMode::Diff => {
                self.open_diff_current_in_files();
                Vec::new()
            }
            KeyCode::Char(']') if self.focus == FocusPane::Logs => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let available = ui.right_area.height.saturating_sub(1);
                let default_main_h = (available * 70) / 100;
                self.logs_divider
                    .move_by(2, available, default_main_h, LOGS_LIMITS);
                self.emit_deduped_native_term_resize()
            }
            KeyCode::Char('[') if self.focus == FocusPane::Logs => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let available = ui.right_area.height.saturating_sub(1);
                let default_main_h = (available * 70) / 100;
                self.logs_divider
                    .move_by(-2, available, default_main_h, LOGS_LIMITS);
                self.emit_deduped_native_term_resize()
            }
            KeyCode::Char(']') if self.active_mode == ViewMode::Diff => {
                self.diff.jump_next_hunk();
                self.pending_bracket = Some(']');
                Vec::new()
            }
            KeyCode::Char('[') if self.active_mode == ViewMode::Diff => {
                self.diff.jump_prev_hunk();
                self.pending_bracket = Some('[');
                Vec::new()
            }
            KeyCode::Char(']') if self.active_mode == ViewMode::Live => {
                self.live.step_run(1);
                self.sync_live_viewport_scroll();
                Vec::new()
            }
            KeyCode::Char('[') if self.active_mode == ViewMode::Live => {
                let has_multi_runs = self.live.selected_entry().is_some_and(|e| e.runs.len() > 1);
                if has_multi_runs {
                    self.live.step_run(-1);
                    self.sync_live_viewport_scroll();
                    Vec::new()
                } else {
                    self.toggle_active_sidebar()
                }
            }
            KeyCode::Char('[') if matches!(self.active_mode, ViewMode::Board | ViewMode::Files) => {
                self.toggle_active_sidebar()
            }
            KeyCode::Char('V') if self.active_mode == ViewMode::Files => {
                self.files.focus_code = true;
                self.files.visual_anchor = if self.files.visual_anchor.is_some() {
                    None
                } else {
                    Some(self.files.code_cursor)
                };
                Vec::new()
            }
            KeyCode::Char('V') if self.active_mode == ViewMode::Diff => {
                self.diff.visual_anchor = if self.diff.visual_anchor.is_some() {
                    None
                } else {
                    Some(self.diff.cursor)
                };
                Vec::new()
            }
            KeyCode::Char('h') => {
                let prefill = match self.active_mode {
                    ViewMode::Files if self.files.visual_anchor.is_some() => {
                        let p = self.files.quote_prefix();
                        self.files.visual_anchor = None;
                        p
                    }
                    ViewMode::Diff if self.diff.visual_anchor.is_some() => {
                        let p = self.diff.quote_prefix();
                        self.diff.visual_anchor = None;
                        p
                    }
                    _ => None,
                };
                self.open_handoff_modal_with_prefill(prefill.as_deref().unwrap_or(""));
                Vec::new()
            }
            KeyCode::Char('D') => {
                self.open_decide_modal();
                Vec::new()
            }
            KeyCode::Char('S') => {
                self.open_set_state_modal();
                Vec::new()
            }
            KeyCode::Char('a') => {
                if self.active_mode == ViewMode::Live
                    && let Some(card) = self.live_pending_perm_card()
                {
                    self.open_answer_card_modal_for(Some(&card.id));
                    return Vec::new();
                }
                self.open_answer_card_modal();
                Vec::new()
            }
            KeyCode::Char('y')
                if self.active_mode == ViewMode::Live
                    && self.live.pending_perm_card_id().is_some() =>
            {
                self.submit_live_perm_decision(true)
            }
            KeyCode::Char('n')
                if self.active_mode == ViewMode::Live
                    && self.live.pending_perm_card_id().is_some() =>
            {
                self.submit_live_perm_decision(false)
            }
            KeyCode::Char('n') if self.active_mode != ViewMode::Live => {
                self.open_create_task_modal();
                Vec::new()
            }
            KeyCode::Char('M') if self.active_mode == ViewMode::Board => self.trigger_toggle_mode(),
            KeyCode::Char('W') => {
                self.open_confirm_wake_modal();
                Vec::new()
            }
            KeyCode::Char('U') => {
                self.open_confirm_unbind_modal();
                Vec::new()
            }
            KeyCode::Char('x') => {
                self.open_release_modal();
                Vec::new()
            }
            KeyCode::Char('e') => self.trigger_open_editor(),
            KeyCode::Char('j') | KeyCode::Down => {
                if self.active_mode == ViewMode::Diff && self.diff.focus_sidebar {
                    self.diff.move_panel_cursor(1);
                } else {
                    self.scroll_focused(1);
                }
                Vec::new()
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if self.active_mode == ViewMode::Diff && self.diff.focus_sidebar {
                    self.diff.move_panel_cursor(-1);
                } else {
                    self.scroll_focused(-1);
                }
                Vec::new()
            }
            KeyCode::PageDown => {
                self.scroll_focused(15);
                Vec::new()
            }
            KeyCode::PageUp => {
                self.scroll_focused(-15);
                Vec::new()
            }
            KeyCode::Char('g') => {
                if self.active_mode == ViewMode::Diff {
                    self.diff.scope = self.diff.scope.next();
                    self.diff.selected_file = None;
                    if self.diff.scope == DiffScope::History {
                        self.diff.selected_commit = None;
                    }
                    self.reload_diff();
                    self.set_toast(
                        ToastLevel::Info,
                        format!("Diff scope: {}", self.diff.scope.label()),
                    );
                } else {
                    match self.focus {
                        FocusPane::Main => {
                            if self.active_mode == ViewMode::Files {
                                if self.files.focus_code {
                                    self.files.code_cursor = 0;
                                    self.files.code_scroll = 0;
                                } else {
                                    self.files.tree_cursor = 0;
                                }
                            } else if self.active_mode == ViewMode::Live {
                                if self.live.focus == LiveFocus::Roles {
                                    self.live.nav_cursor = 0;
                                    self.live.nav_scroll = 0;
                                } else {
                                    self.live.follow = false;
                                    self.live.scroll = 0;
                                }
                            } else {
                                self.main_scroll = 0;
                            }
                        }
                        FocusPane::Logs => {
                            self.logs.follow = false;
                            self.logs.scroll = 0;
                        }
                        FocusPane::Rail => self.rail_cursor = 0,
                    }
                }
                Vec::new()
            }
            KeyCode::Home
                if self.active_mode == ViewMode::Board && self.focus == FocusPane::Main =>
            {
                self.main_scroll = 0;
                Vec::new()
            }
            KeyCode::End
                if self.active_mode == ViewMode::Board && self.focus == FocusPane::Main =>
            {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                self.main_scroll = self.board_max_scroll(&ui);
                Vec::new()
            }
            KeyCode::End if self.active_mode == ViewMode::Live && self.focus == FocusPane::Main => {
                self.sync_live_viewport_scroll();
                self.live.jump_to_bottom();
                Vec::new()
            }
            KeyCode::Char('G') => {
                match self.focus {
                    FocusPane::Main => {
                        if self.active_mode == ViewMode::Live {
                            if self.live.focus == LiveFocus::Roles {
                                let len = self.live.build_nav_rows().len();
                                self.live.nav_cursor = len.saturating_sub(1);
                            } else {
                                self.sync_live_viewport_scroll();
                                self.live.jump_to_bottom();
                            }
                        } else {
                            self.main_scroll =
                                self.doc_content.lines().count().min(u16::MAX as usize) as u16;
                        }
                    }
                    FocusPane::Logs => {
                        self.logs.follow = true;
                        self.logs.scroll = self.logs.lines.len().saturating_sub(1);
                    }
                    FocusPane::Rail => {
                        let len = self.build_rail_rows().len();
                        self.rail_cursor = len.saturating_sub(1);
                    }
                }
                Vec::new()
            }
            KeyCode::Enter
                if self.active_mode == ViewMode::Live
                    && self.focus == FocusPane::Main
                    && self.live.focus == LiveFocus::Roles =>
            {
                let rows = self.live.build_nav_rows();
                if let Some(row) = rows.get(self.live.nav_cursor) {
                    let target = row.target.clone();
                    let is_seat = matches!(target, crate::views::live::LiveNavTarget::Seat { .. });
                    self.live.activate_nav_target(&target);
                    if is_seat {
                        self.refresh_live_state();
                    }
                    self.sync_live_viewport_scroll();
                }
                Vec::new()
            }
            KeyCode::Char(' ')
                if self.active_mode == ViewMode::Live
                    && self.focus == FocusPane::Main
                    && self.live.focus == LiveFocus::Roles =>
            {
                let rows = self.live.build_nav_rows();
                if let Some(row) = rows.get(self.live.nav_cursor) {
                    let target = row.target.clone();
                    let is_seat = matches!(target, crate::views::live::LiveNavTarget::Seat { .. });
                    self.live.activate_nav_target(&target);
                    if is_seat {
                        self.refresh_live_state();
                    }
                    self.sync_live_viewport_scroll();
                }
                Vec::new()
            }
            KeyCode::Enter | KeyCode::Char(' ')
                if self.active_mode == ViewMode::Live
                    && self.focus == FocusPane::Main
                    && self.live.focus == LiveFocus::Transcript =>
            {
                self.toggle_live_tool_at_cursor();
                Vec::new()
            }
            KeyCode::Enter | KeyCode::Char(' ') if self.focus == FocusPane::Rail => {
                self.activate_rail_row()
            }
            KeyCode::Enter
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Diff
                    && self.diff.focus_sidebar =>
            {
                self.diff.activate_panel_selection();
                Vec::new()
            }
            KeyCode::Enter
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Files =>
            {
                if !self.files.focus_code {
                    if self.files.tree_selected_dir.is_some() {
                        self.files.toggle_selected_dir();
                    } else if let Some(rel) =
                        self.files.entries.get(self.files.tree_cursor).cloned()
                    {
                        self.files.open_file(&rel, 0);
                        self.files.focus_code = true;
                    }
                }
                Vec::new()
            }
            KeyCode::Left
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Live
                    && self.live.sidebar_visible =>
            {
                if self.live.focus == LiveFocus::Roles {
                    self.live.fold_or_parent_nav();
                } else {
                    self.live.focus = LiveFocus::Roles;
                }
                Vec::new()
            }
            KeyCode::Right
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Live
                    && self.live.sidebar_visible =>
            {
                if self.live.focus == LiveFocus::Roles {
                    if !self.live.unfold_or_focus_right() {
                        self.live.focus = LiveFocus::Transcript;
                    }
                } else {
                    self.live.focus = LiveFocus::Transcript;
                }
                Vec::new()
            }
            KeyCode::Left
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Diff
                    && self.diff.sidebar_visible =>
            {
                self.diff.focus_sidebar = true;
                Vec::new()
            }
            KeyCode::Right
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Diff
                    && self.diff.focus_sidebar =>
            {
                self.diff.focus_sidebar = false;
                Vec::new()
            }
            KeyCode::Left
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Board =>
            {
                self.scroll_board_horizontal(-4);
                Vec::new()
            }
            KeyCode::Right
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Board =>
            {
                self.scroll_board_horizontal(4);
                Vec::new()
            }
            KeyCode::Char('H')
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Board =>
            {
                self.scroll_board_horizontal(-8);
                Vec::new()
            }
            KeyCode::Char('L')
                if self.focus == FocusPane::Main && self.active_mode == ViewMode::Board =>
            {
                self.scroll_board_horizontal(8);
                Vec::new()
            }
            KeyCode::Left
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Files
                    && self.files.focus_code =>
            {
                self.files.focus_code = false;
                Vec::new()
            }
            KeyCode::Right
                if self.focus == FocusPane::Main
                    && self.active_mode == ViewMode::Files
                    && !self.files.focus_code =>
            {
                if let Some(rel) = self.files.entries.get(self.files.tree_cursor).cloned() {
                    if self.files.open_rel_path.as_deref() != Some(rel.as_str()) {
                        self.files.open_file(&rel, 0);
                    }
                    self.files.focus_code = true;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn activate_rail_row(&mut self) -> Vec<AppAction> {
        let rows = self.build_rail_rows();
        let Some(row) = rows.get(self.rail_cursor).cloned() else {
            return Vec::new();
        };
        match row {
            RailRow::ClosedToggle => self.show_closed = !self.show_closed,
            RailRow::WorktreesToggle => self.show_worktrees = !self.show_worktrees,
            RailRow::WorktreeRow(idx) => {
                if let Some(wt) = self.worktrees.get(idx).cloned() {
                    if let Some(tid) = wt.active_tasks.first().cloned() {
                        self.select_task(tid);
                    } else {
                        let br = wt.branch.as_deref().unwrap_or("detached");
                        self.set_toast(
                            ToastLevel::Info,
                            format!("worktree {} [{br}] (no active tasks)", wt.display_name),
                        );
                    }
                }
            }
            RailRow::WorktreeTaskRow { task_id, .. } => {
                self.select_task(task_id);
            }
            RailRow::ClaimsToggle => self.show_claims = !self.show_claims,
            RailRow::Task { task_id, .. } => {
                if self.selected_task.as_deref() == Some(task_id.as_str()) {
                    if self.expanded_tasks.contains(&task_id) {
                        self.expanded_tasks.remove(&task_id);
                    } else {
                        self.expanded_tasks.insert(task_id);
                    }
                } else {
                    self.select_task(task_id);
                }
            }
            RailRow::TaskDoc { task_id, doc, .. } => {
                self.selected_task = Some(task_id.clone());
                self.ensure_tab(&task_id);
                self.active_mode = ViewMode::Board;
                self.active_doc = doc;
                self.main_scroll = 0;
                self.main_h_scroll = 0;
                self.reload_active_doc();
                self.focus = FocusPane::Main;
            }
            RailRow::StagesToggle { task_id, .. } => {
                if self.expanded_stages.contains(&task_id) {
                    self.expanded_stages.remove(&task_id);
                } else {
                    self.expanded_stages.insert(task_id);
                }
            }
            RailRow::TaskDirToggle { dir_key, .. } => {
                if self.expanded_task_dirs.contains(&dir_key) {
                    self.expanded_task_dirs.remove(&dir_key);
                } else {
                    self.expanded_task_dirs.insert(dir_key);
                }
            }
            RailRow::TaskSubFile {
                task_id,
                path,
                is_active_stage,
                ..
            } => {
                self.selected_task = Some(task_id.clone());
                self.ensure_tab(&task_id);
                self.active_mode = ViewMode::Board;
                self.active_doc = if is_active_stage
                    || path
                        .parent()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        == Some("stages")
                {
                    BoardDocKind::Stage(path)
                } else {
                    BoardDocKind::File(path)
                };
                self.main_scroll = 0;
                self.main_h_scroll = 0;
                self.reload_active_doc();
                self.focus = FocusPane::Main;
            }
            RailRow::ClaimRow(idx) => {
                if let Some(claim) = self.status.claims.get(idx).cloned() {
                    if self.readonly {
                        self.set_toast(
                            ToastLevel::Warn,
                            "orbit: --readonly mode blocks claim release",
                        );
                    } else {
                        self.modal = Some(ModalState::ConfirmRelease { claim });
                    }
                }
            }
            RailRow::SectionHeader(_) | RailRow::Spacer => {}
        }
        Vec::new()
    }

    pub(super) fn trigger_copy_pickup(&mut self) -> Vec<AppAction> {
        let Some(t) = self.selected_task_summary() else {
            self.set_toast(ToastLevel::Warn, "No task selected");
            return Vec::new();
        };
        let prompt = build_pickup_prompt(t, &self.root);
        self.set_toast(
            ToastLevel::Info,
            format!("Copied pickup prompt for {} (OSC 52)", t.task),
        );
        vec![AppAction::CopyOsc52(prompt)]
    }

    pub(super) fn trigger_open_editor(&mut self) -> Vec<AppAction> {
        if self.readonly {
            self.set_toast(ToastLevel::Warn, "orbit: --readonly mode blocks editing");
            return Vec::new();
        }
        let target = match self.active_mode {
            ViewMode::Board => self.doc_path.clone(),
            ViewMode::Files => self.files.open_abs_path(),
            ViewMode::Diff => self.diff.current_abs_file(),
            ViewMode::Live => self.live.loaded_path.clone(),
        };
        let Some(path) = target else {
            self.set_toast(ToastLevel::Warn, "No document open");
            return Vec::new();
        };
        if is_protected_path(&self.root, &path) {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: protected file — use h/D/S to update via CAS",
            );
            return Vec::new();
        }
        vec![AppAction::OpenExternalEditor(path)]
    }

    pub(super) fn open_handoff_modal(&mut self) {
        self.open_handoff_modal_with_prefill("");
    }

    pub(super) fn open_handoff_modal_with_prefill(&mut self, prefill: &str) {
        if self.readonly {
            self.set_toast(ToastLevel::Warn, "orbit: --readonly mode blocks mutations");
            return;
        }
        let Some(t) = self.selected_task_summary().cloned() else {
            self.set_toast(ToastLevel::Warn, "Select a task first");
            return;
        };
        self.modal = Some(ModalState::Handoff {
            task: t.task,
            expected_rev: t.board_revision,
            state_idx: 0,
            next_input: t.next,
            msg: TextComposer::new(prefill),
            active_field: ComposerField::Message,
            error: None,
        });
    }

    pub(super) fn open_decide_modal(&mut self) {
        if self.readonly {
            self.set_toast(ToastLevel::Warn, "orbit: --readonly mode blocks mutations");
            return;
        }
        let Some(t) = self.selected_task_summary().cloned() else {
            self.set_toast(ToastLevel::Warn, "Select a task first");
            return;
        };
        self.modal = Some(ModalState::Decide {
            task: t.task,
            expected_rev: t.board_revision,
            kind_idx: 0,
            msg: TextComposer::new(""),
            active_field: ComposerField::Message,
            error: None,
        });
    }

    pub(super) fn open_set_state_modal(&mut self) {
        if self.readonly {
            self.set_toast(ToastLevel::Warn, "orbit: --readonly mode blocks mutations");
            return;
        }
        let Some(t) = self.selected_task_summary().cloned() else {
            self.set_toast(ToastLevel::Warn, "Select a task first");
            return;
        };
        let state_idx = SET_STATES
            .iter()
            .position(|s| s.eq_ignore_ascii_case(t.state.trim()))
            .unwrap_or(0);
        self.modal = Some(ModalState::SetState {
            task: t.task,
            expected_rev: t.board_revision,
            state_idx,
            next_input: t.next,
            msg: TextComposer::new(""),
            active_field: ComposerField::StateOrKind,
            error: None,
        });
    }

    pub(super) fn open_release_modal(&mut self) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks claim release",
            );
            return;
        }
        let rows = self.build_rail_rows();
        if let Some(RailRow::ClaimRow(idx)) = rows.get(self.rail_cursor)
            && let Some(claim) = self.status.claims.get(*idx).cloned()
        {
            self.modal = Some(ModalState::ConfirmRelease { claim });
            return;
        }
        if let Some(tid) = self.selected_task.as_deref()
            && let Some(claim) = self.status.claims.iter().find(|c| c.task == tid).cloned()
        {
            self.modal = Some(ModalState::ConfirmRelease { claim });
            return;
        }
        self.set_toast(
            ToastLevel::Info,
            "No active claim selected (press C to expand claims)",
        );
    }

    pub fn open_answer_card_modal(&mut self) {
        self.open_answer_card_modal_for(None);
    }

    pub fn open_answer_card_modal_for(&mut self, card_id: Option<&str>) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks answering decision cards",
            );
            return;
        }
        let Some(v5) = self.selected_v5_task.as_ref() else {
            self.set_toast(
                ToastLevel::Info,
                "No pending decision cards (v5 task required)",
            );
            return;
        };
        let card = match card_id {
            Some(cid) => v5
                .cards
                .iter()
                .find(|c| c.id == cid && c.status == CardStatus::Pending)
                .cloned(),
            None => v5
                .cards
                .iter()
                .find(|c| c.status == CardStatus::Pending)
                .cloned(),
        };
        let Some(card) = card else {
            self.set_toast(ToastLevel::Info, "No pending decision cards on this task");
            return;
        };
        let mut selected_idx = 0usize;
        let mut confirm_value = true;
        let mut input_text = String::new();
        let mut editor = TextComposer::new("");

        match &card.kind {
            DecisionCardKind::Select {
                options,
                recommended,
                ..
            } => {
                if let Some(rec) = recommended
                    && let Some(pos) = options.iter().position(|o| &o.id == rec)
                {
                    selected_idx = pos;
                }
            }
            DecisionCardKind::Confirm { default, .. } => {
                confirm_value = default.unwrap_or(true);
            }
            DecisionCardKind::Input { default, .. } => {
                input_text = default.clone().unwrap_or_default();
            }
            DecisionCardKind::Editor { initial_text, .. } => {
                editor = TextComposer::new(initial_text);
            }
        }

        self.modal = Some(ModalState::AnswerCard(Box::new(AnswerCardModal {
            task_id: v5.task_id.clone(),
            card,
            selected_idx,
            multi_selected: Vec::new(),
            confirm_value,
            input_text,
            editor,
            error: None,
        })));
    }
}
