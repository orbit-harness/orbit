use super::files::read_doc_content_safe;
use super::*;

impl AppState {
    pub fn search_query_for(&self, pane: SearchPane) -> Option<&str> {
        if self.search.open
            && self.search.pane == Some(pane)
            && !self.search.query.trim().is_empty()
        {
            Some(self.search.query.as_str())
        } else {
            None
        }
    }

    pub fn clear_search(&mut self) {
        self.search = PaneSearch::default();
    }

    pub(super) fn open_search_for_context(&mut self) {
        let pane = if self.focus == FocusPane::Logs {
            SearchPane::Logs
        } else {
            match self.active_mode {
                ViewMode::Board => SearchPane::Board,
                ViewMode::Files => SearchPane::Files,
                ViewMode::Diff => SearchPane::Diff,
                ViewMode::Live => SearchPane::Live,
            }
        };
        self.search = PaneSearch {
            open: true,
            pane: Some(pane),
            query: String::new(),
            confirmed: false,
            matches: Vec::new(),
            match_idx: 0,
        };
        if pane == SearchPane::Logs {
            self.focus = FocusPane::Logs;
        } else {
            self.focus = FocusPane::Main;
        }
    }

    pub(super) fn collect_search_lines(&self, pane: SearchPane, query: &str) -> Vec<usize> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let q_lower = q.to_ascii_lowercase();
        let contains = |text: &str| text.to_ascii_lowercase().contains(&q_lower);
        match pane {
            SearchPane::Board => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let rendered = self.render_document(Self::board_content_width(ui.board_body.width));
                rendered
                    .lines
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, line)| {
                        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                        contains(&text).then_some(idx)
                    })
                    .collect()
            }
            SearchPane::Files => self
                .files
                .open_content
                .lines()
                .enumerate()
                .filter_map(|(idx, line)| contains(line).then_some(idx))
                .collect(),
            SearchPane::Diff => self
                .diff
                .rows
                .iter()
                .enumerate()
                .filter_map(|(idx, row)| {
                    (contains(&row.old_text) || contains(&row.new_text)).then_some(idx)
                })
                .collect(),
            SearchPane::Live => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let tr_w = ui
                    .live_transcript_area
                    .map(|r| pane_inner_rect(r, ui.bordered).width as usize)
                    .unwrap_or(80)
                    .saturating_sub(1)
                    .max(16);
                let sym = crate::symbols::SymbolSet::for_ascii(self.ascii);
                self.live
                    .build_transcript_lines(&self.theme, &sym, self.ascii, tr_w, None)
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, line)| {
                        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                        contains(&text).then_some(idx)
                    })
                    .collect()
            }
            SearchPane::Logs => self
                .logs
                .lines
                .iter()
                .enumerate()
                .filter_map(|(idx, line)| contains(line).then_some(idx))
                .collect(),
        }
    }

    pub(super) fn confirm_search(&mut self) {
        let Some(pane) = self.search.pane else {
            self.clear_search();
            return;
        };
        let query = self.search.query.clone();
        let matches = self.collect_search_lines(pane, &query);
        self.search.matches = matches;
        self.search.confirmed = true;
        self.search.match_idx = 0;
        if let Some(&line) = self.search.matches.first() {
            self.jump_to_search_line(pane, line);
        } else if !query.trim().is_empty() {
            self.set_toast(ToastLevel::Info, format!("No matches for '{query}'"));
        }
    }

    pub(super) fn step_search(&mut self, direction: isize) {
        let Some(pane) = self.search.pane else {
            return;
        };
        if self.search.matches.is_empty() {
            let query = self.search.query.clone();
            self.search.matches = self.collect_search_lines(pane, &query);
            if self.search.matches.is_empty() {
                self.set_toast(ToastLevel::Info, "No search matches");
                return;
            }
        }
        let n = self.search.matches.len();
        let next = if direction >= 0 {
            (self.search.match_idx + 1) % n
        } else {
            (self.search.match_idx + n - 1) % n
        };
        self.search.match_idx = next;
        let line = self.search.matches[next];
        self.jump_to_search_line(pane, line);
    }

    pub(super) fn jump_to_search_line(&mut self, pane: SearchPane, line_idx: usize) {
        match pane {
            SearchPane::Board => {
                let ui = compute_layout(
                    self,
                    Rect::new(0, 0, self.terminal_size.0, self.terminal_size.1),
                );
                let total = self.board_total_lines(ui.board_body.width);
                let viewport = ui.board_body.height.saturating_sub(1) as usize;
                let max_scroll = total.saturating_sub(viewport);
                let target = line_idx.saturating_sub(2).min(max_scroll);
                self.main_scroll = target.min(u16::MAX as usize) as u16;
            }
            SearchPane::Files => {
                let total = self.files.open_content.lines().count();
                if total > 0 {
                    self.files.focus_code = true;
                    self.files.code_cursor = line_idx.min(total - 1);
                    self.files.code_scroll = line_idx.saturating_sub(5);
                }
            }
            SearchPane::Diff => {
                if line_idx < self.diff.rows.len() {
                    self.diff.focus_sidebar = false;
                    self.diff.cursor = line_idx;
                    self.diff.scroll = line_idx.saturating_sub(2);
                }
            }
            SearchPane::Live => {
                self.live.focus = LiveFocus::Transcript;
                self.live.follow = false;
                self.live.scroll = line_idx.saturating_sub(2);
            }
            SearchPane::Logs => {
                if line_idx < self.logs.lines.len() {
                    self.logs.follow = false;
                    self.logs.scroll = line_idx;
                }
            }
        }
    }

    /// Return ordered `(label, doc_kind)` tabs for the currently selected task.
    pub fn selected_task_docs(&self) -> Vec<(String, BoardDocKind)> {
        let Some(t) = self.selected_task_summary() else {
            return Vec::new();
        };
        let mut docs = vec![("state.md".to_string(), BoardDocKind::State)];
        if let Some(sr) = resolve_stage_file(&self.root, &t.task, &t.stage)
            && sr.exists
        {
            let p = PathBuf::from(&sr.path);
            let label = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "stage.md".to_string());
            docs.push((label, BoardDocKind::Stage(p)));
        }
        let (rec_label, rec_path) = self.resolve_task_record_file(&t.task);
        if rec_path.is_file() {
            docs.push((rec_label, BoardDocKind::Readme));
        }
        let hist = self
            .root
            .join(format!(".orbit/tasks/{}/history.md", t.task));
        if hist.is_file() {
            docs.push(("history.md".to_string(), BoardDocKind::History));
        }
        docs
    }

    pub fn select_board_doc(&mut self, doc: BoardDocKind) {
        self.active_doc = doc;
        self.main_scroll = 0;
        self.main_h_scroll = 0;
        self.reload_active_doc();
        self.dirty = true;
    }

    pub fn rail_width(&self) -> u16 {
        if !self.rail_visible {
            return 0;
        }
        let cols = self.terminal_size.0;
        if cols >= 88 {
            27
        } else if cols >= 72 {
            26
        } else {
            20
        }
    }

    pub fn selected_task_summary(&self) -> Option<&TaskSummary> {
        let tid = self.selected_task.as_deref()?;
        self.status.tasks.iter().find(|t| t.task == tid)
    }

    pub fn classified_tasks(&self) -> (Vec<&TaskSummary>, Vec<&TaskSummary>, Vec<&TaskSummary>) {
        crate::board_model::classify_tasks_with_live(&self.status, &self.task_live)
    }

    pub fn build_rail_rows(&self) -> Vec<RailRow> {
        let (attention, active, closed) = self.classified_tasks();
        let mut rows = Vec::new();

        if !attention.is_empty() {
            rows.push(RailRow::SectionHeader(format!(
                "NEEDS YOU ({})",
                attention.len()
            )));
            for (idx, t) in attention.iter().enumerate() {
                rows.push(RailRow::Task {
                    task_id: t.task.clone(),
                    needs_attention: true,
                    closed: false,
                });
                if self.expanded_tasks.contains(&t.task) {
                    self.push_task_doc_rows(&mut rows, t);
                }
                if idx + 1 < attention.len() {
                    rows.push(RailRow::Spacer);
                }
            }
            rows.push(RailRow::Spacer);
        }

        rows.push(RailRow::SectionHeader(format!("ACTIVE ({})", active.len())));
        for (idx, t) in active.iter().enumerate() {
            rows.push(RailRow::Task {
                task_id: t.task.clone(),
                needs_attention: false,
                closed: false,
            });
            if self.expanded_tasks.contains(&t.task) {
                self.push_task_doc_rows(&mut rows, t);
            }
            if idx + 1 < active.len() {
                rows.push(RailRow::Spacer);
            }
        }

        rows.push(RailRow::Spacer);
        rows.push(RailRow::ClosedToggle);
        if self.show_closed {
            for t in &closed {
                rows.push(RailRow::Task {
                    task_id: t.task.clone(),
                    needs_attention: false,
                    closed: true,
                });
            }
        }

        if !self.worktrees.is_empty() {
            rows.push(RailRow::Spacer);
            rows.push(RailRow::WorktreesToggle);
            if self.show_worktrees {
                for (idx, wt) in self.worktrees.iter().enumerate() {
                    rows.push(RailRow::WorktreeRow(idx));
                    for tid in &wt.active_tasks {
                        rows.push(RailRow::WorktreeTaskRow {
                            wt_idx: idx,
                            task_id: tid.clone(),
                        });
                    }
                }
            }
        }

        rows.push(RailRow::Spacer);
        rows.push(RailRow::ClaimsToggle);
        if self.show_claims {
            for idx in 0..self.status.claims.len() {
                rows.push(RailRow::ClaimRow(idx));
            }
        }

        rows
    }

    pub(super) fn push_task_doc_rows(&self, rows: &mut Vec<RailRow>, t: &TaskSummary) {
        let task_dir = self.root.join(format!(".orbit/tasks/{}", t.task));
        rows.push(RailRow::TaskDoc {
            task_id: t.task.clone(),
            label: "state.md".to_string(),
            doc: BoardDocKind::State,
        });
        let (rec_label, rec_path) = self.resolve_task_record_file(&t.task);
        if rec_path.is_file() {
            rows.push(RailRow::TaskDoc {
                task_id: t.task.clone(),
                label: rec_label,
                doc: BoardDocKind::Readme,
            });
        }
        let hist = task_dir.join("history.md");
        if hist.is_file() {
            rows.push(RailRow::TaskDoc {
                task_id: t.task.clone(),
                label: "history.md".to_string(),
                doc: BoardDocKind::History,
            });
        }
        for extra in list_extra_task_md_files(&task_dir) {
            let label = extra
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            rows.push(RailRow::TaskDoc {
                task_id: t.task.clone(),
                label,
                doc: BoardDocKind::File(extra),
            });
        }

        // Collapsible `stages/ (N)` listing ALL stage markdown files (active stage marked)
        let stages = list_task_stage_files(&task_dir);
        if !stages.is_empty() {
            rows.push(RailRow::StagesToggle {
                task_id: t.task.clone(),
                count: stages.len(),
            });
            if self.expanded_stages.contains(&t.task) {
                let active_path = resolve_stage_file(&self.root, &t.task, &t.stage)
                    .filter(|sr| sr.exists)
                    .map(|sr| PathBuf::from(sr.path));
                for sp in stages {
                    let label = sp
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "stage.md".to_string());
                    let is_active = active_path.as_ref().is_some_and(|ap| {
                        fs::canonicalize(ap).ok() == fs::canonicalize(&sp).ok() || ap == &sp
                    });
                    rows.push(RailRow::TaskSubFile {
                        task_id: t.task.clone(),
                        path: sp,
                        label,
                        depth: 1,
                        is_active_stage: is_active,
                    });
                }
            }
        }

        // Collapsible `assets/` (sorted first) + any custom task subdirs up to depth 3
        for dir_name in list_task_custom_dirs(&task_dir) {
            let abs_dir = task_dir.join(&dir_name);
            let (child_dirs, child_files) = list_task_subdir_entries(&abs_dir);
            let dir_key = format!("{}/{dir_name}", t.task);
            rows.push(RailRow::TaskDirToggle {
                task_id: t.task.clone(),
                dir_key: dir_key.clone(),
                label: format!("{dir_name}/"),
                count: child_dirs.len() + child_files.len(),
                depth: 0,
            });
            if self.expanded_task_dirs.contains(&dir_key) {
                self.push_task_subdir_rows(rows, &t.task, &abs_dir, &dir_name, 1);
            }
        }
    }

    pub(super) fn push_task_subdir_rows(
        &self,
        rows: &mut Vec<RailRow>,
        task_id: &str,
        abs_dir: &Path,
        rel_sub: &str,
        depth: usize,
    ) {
        if depth > 3 {
            return;
        }
        let (subdirs, files) = list_task_subdir_entries(abs_dir);
        for d in subdirs {
            let child_abs = abs_dir.join(&d);
            let (gd, gf) = list_task_subdir_entries(&child_abs);
            let child_rel = format!("{rel_sub}/{d}");
            let dir_key = format!("{task_id}/{child_rel}");
            rows.push(RailRow::TaskDirToggle {
                task_id: task_id.to_string(),
                dir_key: dir_key.clone(),
                label: format!("{d}/"),
                count: gd.len() + gf.len(),
                depth,
            });
            if self.expanded_task_dirs.contains(&dir_key) {
                self.push_task_subdir_rows(rows, task_id, &child_abs, &child_rel, depth + 1);
            }
        }
        for f in files {
            let full = abs_dir.join(&f);
            rows.push(RailRow::TaskSubFile {
                task_id: task_id.to_string(),
                path: full,
                label: f,
                depth,
                is_active_stage: false,
            });
        }
    }

    pub(super) fn seed_tabs_and_selection(&mut self, explicit: Option<String>) {
        let (tabs, selected) = {
            let (attention, active, closed) = self.classified_tasks();
            let mut tabs = Vec::new();
            for t in attention.iter().chain(active.iter()) {
                if tabs.len() < MAX_OPEN_TABS && !tabs.contains(&t.task) {
                    tabs.push(t.task.clone());
                }
            }
            if let Some(ref tid) = explicit
                && !tabs.contains(tid)
            {
                if tabs.len() >= MAX_OPEN_TABS {
                    tabs.remove(0);
                }
                tabs.push(tid.clone());
            }
            let selected = explicit
                .filter(|id| self.status.tasks.iter().any(|t| &t.task == id))
                .or_else(|| attention.first().map(|t| t.task.clone()))
                .or_else(|| active.first().map(|t| t.task.clone()))
                .or_else(|| closed.first().map(|t| t.task.clone()));
            (tabs, selected)
        };
        self.open_tabs = tabs;
        self.selected_task = selected;
        if let Some(ref tid) = self.selected_task {
            self.expanded_tasks.insert(tid.clone());
            self.expanded_stages.insert(tid.clone());
        }
    }

    pub(super) fn ensure_tab(&mut self, tid: &str) {
        if self.open_tabs.iter().any(|t| t == tid) {
            return;
        }
        if self.open_tabs.len() >= MAX_OPEN_TABS {
            self.open_tabs.remove(0);
        }
        self.open_tabs.push(tid.to_string());
    }

    pub fn task_workspace_missing(&self, task_id: &str) -> bool {
        self.status
            .tasks
            .iter()
            .find(|t| t.task == task_id)
            .is_some_and(|t| {
                orbit_core::v4::resolve_workspace(&self.root, &t.workspace)
                    .warning
                    .is_some()
            })
    }

    pub fn task_worktree_summary(&self, task_id: &str) -> Option<&WorktreeSummary> {
        let task = self.status.tasks.iter().find(|t| t.task == task_id)?;
        let ws = orbit_core::v4::resolve_workspace(&self.root, &task.workspace);
        if ws.warning.is_some() {
            return None;
        }
        let canon = canonical_ws_key(Path::new(&ws.path));
        self.worktrees.iter().find(|w| w.path == canon)
    }

    pub fn shared_checkout_peers(&self, task_id: &str) -> Vec<String> {
        let Some(task) = self.status.tasks.iter().find(|t| t.task == task_id) else {
            return Vec::new();
        };
        if is_terminal_task_state(&task.state) {
            return Vec::new();
        }
        let ws = orbit_core::v4::resolve_workspace(&self.root, &task.workspace);
        if ws.warning.is_some() {
            return Vec::new();
        }
        let target_canon = canonical_ws_key(Path::new(&ws.path));
        let mut peers: Vec<String> = self
            .status
            .tasks
            .iter()
            .filter(|other| other.task != task_id && !is_terminal_task_state(&other.state))
            .filter(|other| {
                let ows = orbit_core::v4::resolve_workspace(&self.root, &other.workspace);
                ows.warning.is_none() && canonical_ws_key(Path::new(&ows.path)) == target_canon
            })
            .map(|other| other.task.clone())
            .collect();
        peers.sort();
        peers
    }

    pub fn active_workspace_dir(&self) -> PathBuf {
        let raw = self
            .selected_task_summary()
            .map(|t| t.workspace.as_str())
            .unwrap_or("");
        workspace_path_for(&self.root, raw)
    }

    pub fn reload_active_doc(&mut self) {
        self.repo_trusted = load_repo_trusted(&self.root);
        let Some(tid) = self.selected_task.clone() else {
            self.selected_v5_task = None;
            self.selected_task_sessions.clear();
            self.doc_path = None;
            self.doc_content =
                "# No Orbit tasks found\n\nRun `orbit init-task` or `/create-task` to create one.\n"
                    .to_string();
            return;
        };
        self.sync_all_tasks_live_state();
        self.refresh_live_state();
        let path = match &self.active_doc {
            BoardDocKind::State => self.root.join(format!(".orbit/tasks/{tid}/state.md")),
            BoardDocKind::Stage(p) | BoardDocKind::File(p) => p.clone(),
            BoardDocKind::Readme => self.resolve_task_record_file(&tid).1,
            BoardDocKind::History => self.root.join(format!(".orbit/tasks/{tid}/history.md")),
        };
        self.doc_path = Some(path.clone());
        self.doc_content = read_doc_content_safe(&path);
    }

    pub fn cycle_board_doc(&mut self) {
        let Some(t) = self.selected_task_summary().cloned() else {
            return;
        };
        let mut docs = vec![BoardDocKind::State];
        if let Some(sr) = resolve_stage_file(&self.root, &t.task, &t.stage)
            && sr.exists
        {
            docs.push(BoardDocKind::Stage(PathBuf::from(sr.path)));
        }
        let (_, rec_path) = self.resolve_task_record_file(&t.task);
        if rec_path.is_file() {
            docs.push(BoardDocKind::Readme);
        }
        let hist = self
            .root
            .join(format!(".orbit/tasks/{}/history.md", t.task));
        if hist.is_file() {
            docs.push(BoardDocKind::History);
        }
        let idx = docs.iter().position(|d| d == &self.active_doc).unwrap_or(0);
        self.active_doc = docs[(idx + 1) % docs.len()].clone();
        self.main_scroll = 0;
        self.reload_active_doc();
    }

    pub(super) fn resolve_task_record_file(&self, task_id: &str) -> (String, PathBuf) {
        let task_dir = self.root.join(format!(".orbit/tasks/{task_id}"));
        let records = task_dir.join("records.md");
        if records.is_file() {
            return ("records.md".to_string(), records);
        }
        let readme = task_dir.join("README.md");
        if readme.is_file() {
            return ("README.md".to_string(), readme);
        }
        ("records.md".to_string(), records)
    }

    pub fn palette_items(&self, query: &str) -> Vec<PaletteItem> {
        let mut all = vec![
            PaletteItem {
                id: "act:new_task".into(),
                label: "New task".into(),
                hint: "n".into(),
            },
            PaletteItem {
                id: "act:mode".into(),
                label: "Toggle auto-wake / manual mode".into(),
                hint: "M".into(),
            },
            PaletteItem {
                id: "act:wake".into(),
                label: "Wake bound role".into(),
                hint: "W".into(),
            },
            PaletteItem {
                id: "act:unbind".into(),
                label: "Unbind role seat".into(),
                hint: "U".into(),
            },
            if self.live_runtime.daemon_running {
                PaletteItem {
                    id: "act:daemon_stop".into(),
                    label: "Stop orbitd daemon".into(),
                    hint: "orbitd".into(),
                }
            } else {
                PaletteItem {
                    id: "act:daemon_start".into(),
                    label: "Start orbitd daemon (background)".into(),
                    hint: "orbitd".into(),
                }
            },
            PaletteItem {
                id: "act:tab_board".into(),
                label: "Switch tab: Board".into(),
                hint: "1".into(),
            },
            PaletteItem {
                id: "act:tab_live".into(),
                label: "Switch tab: Agents".into(),
                hint: "2".into(),
            },
            PaletteItem {
                id: "act:tab_files".into(),
                label: "Switch tab: Files".into(),
                hint: "3".into(),
            },
            PaletteItem {
                id: "act:tab_diff".into(),
                label: "Switch tab: Diff".into(),
                hint: "4".into(),
            },
            PaletteItem {
                id: "act:theme".into(),
                label: "Cycle color theme".into(),
                hint: "T".into(),
            },
            PaletteItem {
                id: "act:handoff".into(),
                label: "Handoff selected task".into(),
                hint: "h".into(),
            },
            PaletteItem {
                id: "act:decide".into(),
                label: "Record decision".into(),
                hint: "D".into(),
            },
            PaletteItem {
                id: "act:state".into(),
                label: "Set task state".into(),
                hint: "S".into(),
            },
            PaletteItem {
                id: "act:answer_card".into(),
                label: "Answer pending Decision Card".into(),
                hint: "a".into(),
            },
            PaletteItem {
                id: "act:copy".into(),
                label: "Copy pickup prompt (OSC 52)".into(),
                hint: "p".into(),
            },
            PaletteItem {
                id: "act:logs".into(),
                label: "Toggle live runs/*.log split".into(),
                hint: "l".into(),
            },
            PaletteItem {
                id: "act:editor".into(),
                label: "Open active doc in $EDITOR".into(),
                hint: "e".into(),
            },
            if self.termd_connected {
                PaletteItem {
                    id: "act:termd_stop".into(),
                    label: "Stop orbit-termd runtime".into(),
                    hint: "termd".into(),
                }
            } else {
                PaletteItem {
                    id: "act:termd_start".into(),
                    label: "Start orbit-termd runtime (background)".into(),
                    hint: "termd".into(),
                }
            },
            PaletteItem {
                id: "act:spawn_agent".into(),
                label: "Spawn & Bind native agent".into(),
                hint: "n (Agents)".into(),
            },
            PaletteItem {
                id: "act:termd_fit_size".into(),
                label: "Fit agent terminal to this window (claim size leader)".into(),
                hint: format!("{} (Agents)", self.keymap.focus_terminal.label),
            },
            PaletteItem {
                id: "act:refresh".into(),
                label: "Force board refresh".into(),
                hint: "r".into(),
            },
            PaletteItem {
                id: "act:help".into(),
                label: "Open help cheatsheet".into(),
                hint: "?".into(),
            },
            PaletteItem {
                id: "act:quit".into(),
                label: "Quit orbit-tui".into(),
                hint: "q".into(),
            },
        ];
        for t in &self.status.tasks {
            all.push(PaletteItem {
                id: format!("task:{}", t.task),
                label: format!("Switch task: {}", t.task),
                hint: format!("[{}]", t.state),
            });
        }
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|item| {
                item.label.to_ascii_lowercase().contains(&q)
                    || item.hint.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    pub(super) fn sync_rail_cursor_to_selected(&mut self) {
        let rows = self.build_rail_rows();
        if let Some(ref tid) = self.selected_task
            && let Some(pos) = rows
                .iter()
                .position(|r| matches!(r, RailRow::Task { task_id, .. } if task_id == tid))
        {
            self.rail_cursor = pos;
            return;
        }
        self.rail_cursor = self.rail_cursor.min(rows.len().saturating_sub(1));
    }

    pub(super) fn move_rail_cursor(&mut self, delta: isize) {
        let rows = self.build_rail_rows();
        if rows.is_empty() {
            self.rail_cursor = 0;
            return;
        }
        let mut idx = self.rail_cursor.min(rows.len() - 1) as isize;
        for _ in 0..rows.len() {
            idx = (idx + delta).clamp(0, (rows.len() - 1) as isize);
            if !matches!(
                rows[idx as usize],
                RailRow::SectionHeader(_) | RailRow::Spacer
            ) {
                self.rail_cursor = idx as usize;
                return;
            }
            if idx == 0 || idx as usize == rows.len() - 1 {
                break;
            }
        }
    }
}

pub(super) fn list_task_stage_files(task_dir: &Path) -> Vec<PathBuf> {
    let stages_dir = task_dir.join("stages");
    let Ok(entries) = fs::read_dir(&stages_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && !name.starts_with('.')
            && name.ends_with(".md")
            && path.is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    files
}

pub(super) fn list_extra_task_md_files(task_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(task_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && !name.starts_with('.')
            && name.ends_with(".md")
            && !matches!(name, "state.md" | "records.md" | "README.md" | "history.md")
            && path.is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    files
}

pub(super) fn list_task_custom_dirs(task_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(task_dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && !name.starts_with('.')
            && !matches!(name, "stages" | "runs" | "__pycache__")
            && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
        {
            dirs.push(name.to_string());
        }
    }
    dirs.sort_by(|a, b| match (a.as_str(), b.as_str()) {
        ("assets", x) if x != "assets" => std::cmp::Ordering::Less,
        (x, "assets") if x != "assets" => std::cmp::Ordering::Greater,
        _ => a.cmp(b),
    });
    dirs
}

pub(super) fn list_task_subdir_entries(abs_dir: &Path) -> (Vec<String>, Vec<String>) {
    let Ok(entries) = fs::read_dir(abs_dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        if dirs.len() + files.len() >= 80 {
            break;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name == "__pycache__" {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            dirs.push(name.to_string());
        } else if meta.is_file() {
            files.push(name.to_string());
        }
    }
    dirs.sort();
    files.sort();
    (dirs, files)
}

/// Deduplicate v5 Board `state.md` for unified overview display:
/// - Strips `## Team`, `## Active slices`, and `## Pending decisions` (rendered natively above).
/// - Displays `## Decisions`, `## Handoffs`, and `## Notices` newest-first in the TUI overview
///   (while keeping on-disk `state.md` append-only for protocol & prompt-cache stability).
pub(super) fn dedupe_v5_board_markdown(raw: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut section: Option<String> = None;
    let mut chronological_lines: Vec<String> = Vec::new();

    let is_reversed_section =
        |sec: Option<&str>| matches!(sec, Some("decisions") | Some("handoffs") | Some("notices"));

    let flush_reversed = |out: &mut Vec<String>, buf: &mut Vec<String>| {
        if !buf.is_empty() {
            for line in buf.iter().rev() {
                out.push(line.clone());
            }
            buf.clear();
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(h) = trimmed.strip_prefix("## ") {
            if is_reversed_section(section.as_deref()) {
                flush_reversed(&mut out, &mut chronological_lines);
            }
            let key = h.trim().to_ascii_lowercase();
            if key == "team" || key == "active slices" || key == "pending decisions" {
                section = Some("skip".to_string());
                continue;
            }
            section = Some(key);
            out.push(line.to_string());
            continue;
        }
        match section.as_deref() {
            Some("skip") => continue,
            Some("decisions") | Some("handoffs") | Some("notices") => {
                if trimmed.starts_with("- ") {
                    chronological_lines.push(line.to_string());
                } else if !trimmed.is_empty() {
                    out.push(line.to_string());
                }
            }
            _ => out.push(line.to_string()),
        }
    }
    if is_reversed_section(section.as_deref()) {
        flush_reversed(&mut out, &mut chronological_lines);
    }
    out.join("\n")
}

pub(super) fn canonical_ws_key(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string()
}

pub(super) fn is_terminal_task_state(state: &str) -> bool {
    matches!(
        state.trim().to_ascii_lowercase().as_str(),
        "done" | "cancelled" | "archived"
    )
}

pub(super) fn load_worktree_summaries(root: &Path, tasks: &[TaskSummary]) -> Vec<WorktreeSummary> {
    let Ok(output) = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["worktree", "list", "--porcelain"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let root_canon = canonical_ws_key(root);
    let text = String::from_utf8_lossy(&output.stdout);
    let mut entries: Vec<WorktreeSummary> = Vec::new();
    let mut cur: Option<WorktreeSummary> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if let Some(e) = cur.take() {
                entries.push(e);
            }
            continue;
        }
        if let Some(raw_path) = trimmed.strip_prefix("worktree ") {
            if let Some(e) = cur.take() {
                entries.push(e);
            }
            let canon = canonical_ws_key(Path::new(raw_path));
            let display_name = Path::new(&canon)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| canon.clone());
            cur = Some(WorktreeSummary {
                is_main: canon == root_canon,
                path: canon,
                display_name,
                branch: None,
                detached: false,
                active_tasks: Vec::new(),
            });
        } else if let Some(entry) = cur.as_mut() {
            if let Some(branch) = trimmed.strip_prefix("branch ") {
                entry.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_string(),
                );
            } else if trimmed == "detached" {
                entry.detached = true;
            }
        }
    }
    if let Some(e) = cur {
        entries.push(e);
    }

    for task in tasks {
        if is_terminal_task_state(&task.state) {
            continue;
        }
        let ws = orbit_core::v4::resolve_workspace(root, &task.workspace);
        if ws.warning.is_some() {
            continue;
        }
        let canon = canonical_ws_key(Path::new(&ws.path));
        if let Some(entry) = entries.iter_mut().find(|e| e.path == canon)
            && !entry.active_tasks.iter().any(|t| t == &task.task)
        {
            entry.active_tasks.push(task.task.clone());
        }
    }
    for entry in &mut entries {
        entry.active_tasks.sort();
    }
    entries
}
