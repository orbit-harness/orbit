use super::*;

impl AppState {
    pub fn open_create_task_modal(&mut self) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks creating tasks",
            );
            return;
        }
        let default_exec = orbit_core::install::resolve_default_execution_mode(Some(&self.root));
        let exec_idx = if default_exec == ExecutionMode::AlwaysOn {
            0
        } else {
            1
        };
        self.modal = Some(ModalState::CreateTask {
            goal: String::new(),
            task_id: String::new(),
            task_id_edited: false,
            mode_idx: 0,
            exec_idx,
            active_field: 0,
            error: None,
        });
        self.dirty = true;
    }

    pub(super) fn slugify_tui_task_id(&self, goal: &str) -> String {
        let mut slug = String::new();
        let mut prev_underscore = false;
        for ch in goal.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                prev_underscore = false;
            } else if !prev_underscore && !slug.is_empty() {
                slug.push('_');
                prev_underscore = true;
            }
        }
        let mut base = slug.trim_matches('_').to_string();
        if base.len() > 36 {
            base.truncate(36);
            base = base.trim_end_matches('_').to_string();
        }
        if base.is_empty() {
            return String::new();
        }
        if !base.as_bytes()[0].is_ascii_lowercase() || base.len() < 2 {
            base = format!("task_{base}");
        }
        let existing: HashSet<&str> = self.status.tasks.iter().map(|t| t.task.as_str()).collect();
        if !existing.contains(base.as_str()) {
            return base;
        }
        for idx in 2..=999 {
            let candidate = format!("{base}_{idx}");
            if !existing.contains(candidate.as_str()) {
                return candidate;
            }
        }
        format!("{base}_next")
    }

    /// Startup `<1ms` read-only workspace initialization check.
    ///
    /// Opens `ModalState::WorkspaceInit` ONLY when neither `ORBIT.md` nor `.orbit/` exists
    /// and `--readonly` is not set. Never pops up for already-initialized projects.
    pub fn check_startup_workspace_init(&mut self) -> bool {
        let workspace_initialized =
            self.root.join("ORBIT.md").exists() || self.root.join(".orbit").is_dir();
        if workspace_initialized || self.readonly {
            return false;
        }
        let display_dir =
            orbit_core::root::strip_windows_verbatim_prefix(&self.root.display().to_string());
        let is_git_repo = self.root.join(".git").exists();
        self.modal = Some(ModalState::WorkspaceInit {
            target_dir: display_dir,
            is_git_repo,
            selected_idx: 0,
        });
        self.dirty = true;
        true
    }

    pub(super) fn apply_workspace_init_choice(&mut self, choice: usize) -> Vec<AppAction> {
        match choice {
            0 => {
                if self.readonly {
                    self.set_toast(
                        ToastLevel::Warn,
                        "orbit: --readonly mode blocks initializing workspace",
                    );
                    return Vec::new();
                }
                self.set_toast(ToastLevel::Info, "Initializing Orbit workspace...");
                vec![AppAction::InitWorkspace]
            }
            _ => {
                self.should_quit = true;
                vec![AppAction::Quit]
            }
        }
    }

    pub(super) fn apply_daemon_health_choice(
        &mut self,
        choice: usize,
        orbitd_running: bool,
        termd_running: bool,
        offer_termd: bool,
    ) -> Vec<AppAction> {
        let start_both = !orbitd_running && offer_termd && !termd_running;
        let termd_only = orbitd_running && offer_termd && !termd_running;
        if start_both {
            match choice {
                0 => {
                    let mut actions = self.trigger_start_daemon();
                    actions.extend(self.trigger_start_termd());
                    actions
                }
                1 => self.trigger_start_daemon(),
                2 => {
                    if let Err(e) = orbit_core::install::save_global_daemon_auto_start(true) {
                        self.set_toast(
                            ToastLevel::Warn,
                            format!(
                                "Starting daemons (could not save preference: {})",
                                e.message
                            ),
                        );
                    }
                    let mut actions = self.trigger_start_daemon();
                    actions.extend(self.trigger_start_termd());
                    actions
                }
                3 => {
                    match orbit_core::install::save_repo_daemon_prompt(&self.root, "never") {
                        Ok(_) => self.set_toast(
                            ToastLevel::Info,
                            "Won't prompt to start daemons for this project (click bottom bar anytime)",
                        ),
                        Err(e) => self.set_toast(
                            ToastLevel::Warn,
                            format!("Could not save project preference: {}", e.message),
                        ),
                    }
                    Vec::new()
                }
                _ => Vec::new(),
            }
        } else if termd_only {
            match choice {
                0 => self.trigger_start_termd(),
                1 => {
                    if let Err(e) = orbit_core::install::save_global_daemon_auto_start(true) {
                        self.set_toast(
                            ToastLevel::Warn,
                            format!("Starting termd (could not save preference: {})", e.message),
                        );
                    }
                    self.trigger_start_termd()
                }
                2 => {
                    match orbit_core::install::save_repo_daemon_prompt(&self.root, "never") {
                        Ok(_) => self.set_toast(
                            ToastLevel::Info,
                            "Won't prompt to start daemons for this project (click bottom bar anytime)",
                        ),
                        Err(e) => self.set_toast(
                            ToastLevel::Warn,
                            format!("Could not save project preference: {}", e.message),
                        ),
                    }
                    Vec::new()
                }
                _ => Vec::new(),
            }
        } else {
            match choice {
                0 => self.trigger_start_daemon(),
                1 => {
                    if let Err(e) = orbit_core::install::save_global_daemon_auto_start(true) {
                        self.set_toast(
                            ToastLevel::Warn,
                            format!("Starting orbitd (could not save preference: {})", e.message),
                        );
                    }
                    self.trigger_start_daemon()
                }
                2 => {
                    match orbit_core::install::save_repo_daemon_prompt(&self.root, "never") {
                        Ok(_) => self.set_toast(
                            ToastLevel::Info,
                            "Won't prompt to start orbitd for this project (click bottom bar anytime)",
                        ),
                        Err(e) => self.set_toast(
                            ToastLevel::Warn,
                            format!("Could not save project preference: {}", e.message),
                        ),
                    }
                    Vec::new()
                }
                _ => Vec::new(),
            }
        }
    }

    /// Startup `<1ms` read-only `orbitd` + `termd` health scan using current `self.termd_connected`.
    pub fn check_startup_daemon_health(&mut self) -> Vec<AppAction> {
        self.check_startup_daemon_health_with_termd(self.termd_connected)
    }

    /// Startup read-only `orbitd` + `termd` health scan with explicit `termd_running` probe.
    ///
    /// - Respects per-project `daemon_prompt` (`"never"` skips; `"always"` or global
    ///   `daemon_auto_start: true` auto-starts immediately after prior explicit consent).
    /// - When `orbitd` is stopped/stale and auto-wake/pending/stale triggers fire, opens
    ///   `DaemonHealthCheck` — also offering `Start orbitd + termd` when `termd` is stopped
    ///   and the workspace uses `auto`/`native_termd` or has bound `native_termd` seats.
    /// - When `orbitd` is running, only prompts for `termd` if active bound `native_termd`
    ///   seats exist and `termd` is stopped (never nags external-mux or pure `manual` repos).
    pub fn check_startup_daemon_health_with_termd(
        &mut self,
        termd_running: bool,
    ) -> Vec<AppAction> {
        let workspace_initialized =
            self.root.join("ORBIT.md").exists() || self.root.join(".orbit").is_dir();
        let legacy_v4_only = !self.v5_active && !self.status.tasks.is_empty();
        if !workspace_initialized || legacy_v4_only || self.readonly {
            return Vec::new();
        }
        let snap = load_daemon_runtime_snapshot(&self.root);
        self.live_runtime.daemon_running = snap.daemon_running;
        self.live_runtime.daemon_pid = snap.daemon_pid;

        let policy = orbit_core::install::resolve_daemon_startup_policy(&self.root);
        if policy == orbit_core::install::DaemonStartupPolicy::Never {
            return Vec::new();
        }

        let transport_cfg =
            orbit_core::install::resolve_effective_transport_settings(Some(&self.root));
        let native_termd_enabled = transport_cfg
            .backends
            .get("native_termd")
            .and_then(|b| b.enabled)
            .unwrap_or(true);
        let default_t = transport_cfg.default.trim().to_ascii_lowercase();
        let prefers_native_termd = native_termd_enabled
            && (default_t.is_empty()
                || matches!(
                    default_t.as_str(),
                    "auto" | "native_termd" | "native" | "termd"
                ));
        let has_active_native_termd_seats = self.status.tasks.iter().any(|t| {
            if t.archived_only.unwrap_or(false)
                || matches!(t.state.as_str(), "done" | "cancelled" | "archived")
            {
                return false;
            }
            let Some(live) = self.task_live.get(&t.task) else {
                return false;
            };
            let is_always_on = live
                .v5
                .as_ref()
                .is_some_and(|v5| v5.execution_mode == ExecutionMode::AlwaysOn);
            is_always_on
                && live.sessions.iter().any(|rec| {
                    rec.transport == orbit_core::v5::sessions::TransportKind::NativeTermd
                })
        });
        let offer_termd = !termd_running
            && native_termd_enabled
            && (prefers_native_termd || has_active_native_termd_seats);

        let stale_pid = snap.daemon_pid;
        let queued_wakes: usize = snap.pending_by_task_role.values().sum();
        let deferred_wakes = snap.deferred_by_ticket.len();
        let active_tasks = self
            .status
            .tasks
            .iter()
            .filter(|t| !matches!(t.state.as_str(), "done" | "cancelled" | "archived"))
            .count();
        let always_on_tasks = self
            .status
            .tasks
            .iter()
            .filter(|t| !matches!(t.state.as_str(), "done" | "cancelled" | "archived"))
            .filter(|t| {
                self.task_live
                    .get(&t.task)
                    .and_then(|s| s.v5.as_ref())
                    .is_some_and(|v5| v5.execution_mode == ExecutionMode::AlwaysOn)
            })
            .count();
        let default_mode = orbit_core::install::resolve_default_execution_mode(Some(&self.root));
        let wants_auto_wake =
            always_on_tasks > 0 || (active_tasks == 0 && default_mode == ExecutionMode::AlwaysOn);

        if snap.daemon_running {
            if !termd_running && native_termd_enabled && has_active_native_termd_seats {
                if policy == orbit_core::install::DaemonStartupPolicy::Always {
                    return self.trigger_start_termd();
                }
                self.modal = Some(ModalState::DaemonHealthCheck {
                    orbitd_running: true,
                    stale_pid: None,
                    termd_running: false,
                    offer_termd: true,
                    always_on_tasks,
                    queued_wakes,
                    deferred_wakes,
                    selected_idx: 0,
                });
                self.dirty = true;
            }
            return Vec::new();
        }

        if !wants_auto_wake && stale_pid.is_none() && queued_wakes == 0 && deferred_wakes == 0 {
            return Vec::new();
        }

        if policy == orbit_core::install::DaemonStartupPolicy::Always {
            let mut actions = self.trigger_start_daemon();
            if offer_termd {
                actions.extend(self.trigger_start_termd());
            }
            return actions;
        }

        self.modal = Some(ModalState::DaemonHealthCheck {
            orbitd_running: false,
            stale_pid,
            termd_running,
            offer_termd,
            always_on_tasks,
            queued_wakes,
            deferred_wakes,
            selected_idx: 0,
        });
        self.dirty = true;
        Vec::new()
    }

    /// Always show the `termd` chip in the unified bottom-left status bar alongside `orbitd`
    /// and `auto-wake` so runtime health stays aligned across all 4 tabs.
    pub fn should_show_termd_chip(&self) -> bool {
        true
    }

    pub fn handle_termd_chip_click(&mut self) -> Vec<AppAction> {
        if self.termd_connected {
            self.set_toast(
                ToastLevel::Info,
                "orbit-termd running — press n in Agents to spawn, or Ctrl-P to stop",
            );
            return Vec::new();
        }
        self.trigger_start_termd()
    }

    pub fn trigger_start_termd(&mut self) -> Vec<AppAction> {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks starting orbit-termd",
            );
            return Vec::new();
        }
        self.set_toast(ToastLevel::Info, "Starting orbit-termd in background...");
        vec![AppAction::StartTermd]
    }

    pub fn trigger_stop_termd(&mut self) -> Vec<AppAction> {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks stopping orbit-termd",
            );
            return Vec::new();
        }
        self.set_toast(ToastLevel::Info, "Stopping orbit-termd...");
        vec![AppAction::StopTermd]
    }

    pub fn handle_daemon_chip_click(&mut self) -> Vec<AppAction> {
        if self.live_runtime.daemon_running {
            let msg = match self.live_runtime.daemon_pid {
                Some(pid) => format!("orbitd running (pid {pid}) — use Ctrl-P to stop"),
                None => "orbitd running — use Ctrl-P to stop".to_string(),
            };
            self.set_toast(ToastLevel::Info, msg);
            return Vec::new();
        }
        self.trigger_start_daemon()
    }

    pub fn trigger_start_daemon(&mut self) -> Vec<AppAction> {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks starting orbitd",
            );
            return Vec::new();
        }
        self.set_toast(ToastLevel::Info, "Starting orbitd in background...");
        vec![AppAction::StartDaemon]
    }

    pub fn trigger_stop_daemon(&mut self) -> Vec<AppAction> {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks stopping orbitd",
            );
            return Vec::new();
        }
        self.set_toast(ToastLevel::Info, "Stopping orbitd...");
        vec![AppAction::StopDaemon]
    }

    pub fn trigger_toggle_mode(&mut self) -> Vec<AppAction> {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks toggling execution mode",
            );
            return Vec::new();
        }
        let Some(v5) = self.selected_v5_task.as_ref() else {
            self.set_toast(ToastLevel::Info, "Execution mode toggle requires a v5 task");
            return Vec::new();
        };
        let target_mode = match v5.execution_mode {
            ExecutionMode::Manual => ExecutionMode::AlwaysOn,
            ExecutionMode::AlwaysOn => ExecutionMode::Manual,
        };
        vec![AppAction::RunToggleMode(ToggleModeAction {
            task_id: v5.task_id.clone(),
            target_mode,
        })]
    }

    pub fn open_confirm_wake_modal(&mut self) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks waking role seats",
            );
            return;
        }
        let Some(v5) = self.selected_v5_task.as_ref() else {
            self.set_toast(ToastLevel::Info, "Confirm & Wake requires a v5 task");
            return;
        };
        let mut roles: Vec<String> = Vec::new();
        for s in &self.selected_task_sessions {
            let key = s.seat_key();
            if !roles.contains(&key) {
                roles.push(key);
            }
        }
        for spec in orbit_core::v5::roles::builtin_roles() {
            if !roles.contains(&spec.id) {
                roles.push(spec.id);
            }
        }
        if let Ok(registry) =
            orbit_core::v5::roles::RoleRegistry::load(&self.root, Some(&v5.task_id))
        {
            for spec in registry.list(false) {
                if !roles.contains(&spec.id) {
                    roles.push(spec.id.clone());
                }
            }
        }
        let next_token_raw = v5
            .next
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let next_token = next_token_raw
            .trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '(' | ')' | '[' | ']'));
        let next_base = next_token
            .split(['/', '@', '—', '–'])
            .next()
            .unwrap_or(next_token)
            .to_ascii_lowercase();
        let selected_idx = roles
            .iter()
            .position(|x| x.eq_ignore_ascii_case(next_token))
            .or_else(|| {
                roles
                    .iter()
                    .position(|x| x.eq_ignore_ascii_case(&next_base))
            })
            .or_else(|| {
                self.selected_task_sessions.first().and_then(|s| {
                    let key = s.seat_key();
                    roles.iter().position(|x| x == &key)
                })
            })
            .unwrap_or(0);
        self.modal = Some(ModalState::ConfirmWake {
            task_id: v5.task_id.clone(),
            roles,
            selected_idx,
            summary: format!("wake from orbit-tui on {}", v5.task_id),
        });
    }

    pub fn open_confirm_unbind_modal(&mut self) {
        if self.active_mode == ViewMode::Live {
            self.open_confirm_unbind_modal_for_live_selection();
            return;
        }
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks unbinding role seats",
            );
            return;
        }
        let Some(v5) = self.selected_v5_task.as_ref() else {
            self.set_toast(ToastLevel::Info, "Unbind seat requires a v5 task");
            return;
        };
        if self.selected_task_sessions.is_empty() {
            self.set_toast(ToastLevel::Info, "No bound role seats on this task");
            return;
        }
        self.modal = Some(ModalState::ConfirmUnbind {
            task_id: v5.task_id.clone(),
            seats: self.selected_task_sessions.clone(),
            selected_idx: 0,
        });
    }

    pub fn open_confirm_unbind_modal_for_live_selection(&mut self) {
        if self.readonly {
            self.set_toast(
                ToastLevel::Warn,
                "orbit: --readonly mode blocks unbinding role seats",
            );
            return;
        }

        let mut target_task: Option<String> = None;
        let mut preferred_session_id: Option<String> = None;
        let mut preferred_seat_key: Option<String> = None;

        if self.live.focus == LiveFocus::Roles {
            let nav_rows = self.live.build_nav_rows();
            if let Some(row) = nav_rows.get(self.live.nav_cursor) {
                match &row.target {
                    crate::views::live::LiveNavTarget::Seat {
                        task_id,
                        role,
                        seat_key,
                    } => {
                        target_task = Some(task_id.clone());
                        preferred_session_id = Some(seat_key.clone());
                        preferred_seat_key = Some(role.clone());
                    }
                    crate::views::live::LiveNavTarget::Role { task_id, role } => {
                        target_task = Some(task_id.clone());
                        preferred_seat_key = Some(role.clone());
                    }
                    crate::views::live::LiveNavTarget::Task { task_id } => {
                        target_task = Some(task_id.clone());
                    }
                    crate::views::live::LiveNavTarget::Spacer => {}
                }
            }
        }

        if target_task.is_none()
            && let Some(entry) = self.live.selected_entry()
        {
            target_task = Some(entry.task_id.clone());
            preferred_session_id = entry.session_id.clone();
            preferred_seat_key = Some(entry.role.clone());
        }

        let task_id = target_task
            .or_else(|| self.live.selected_task_id.clone())
            .or_else(|| self.selected_v5_task.as_ref().map(|v| v.task_id.clone()));

        let Some(task_id) = task_id else {
            self.set_toast(ToastLevel::Info, "Unbind seat requires a v5 task");
            return;
        };

        let seats = self
            .task_live
            .get(&task_id)
            .map(|snap| snap.sessions.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| load_task_sessions(&self.root, &task_id));

        if seats.is_empty() {
            self.set_toast(
                ToastLevel::Info,
                format!("No bound role seats on task '{task_id}'"),
            );
            return;
        }

        let selected_idx = preferred_session_id
            .as_deref()
            .and_then(|sid| seats.iter().position(|s| s.session_id == sid))
            .or_else(|| {
                preferred_seat_key.as_deref().and_then(|key| {
                    seats
                        .iter()
                        .position(|s| s.seat_key() == key || s.session_id == key || s.role == key)
                })
            })
            .unwrap_or(0);

        self.term_input.exit_to_navigation();
        self.modal = Some(ModalState::ConfirmUnbind {
            task_id,
            seats,
            selected_idx,
        });
    }

    pub(super) fn execute_palette_item(&mut self, id: &str) -> Vec<AppAction> {
        if let Some(tid) = id.strip_prefix("task:") {
            self.select_task(tid.to_string());
            return Vec::new();
        }
        match id {
            "act:new_task" => {
                self.open_create_task_modal();
                Vec::new()
            }
            "act:mode" => self.trigger_toggle_mode(),
            "act:wake" => {
                self.open_confirm_wake_modal();
                Vec::new()
            }
            "act:unbind" => {
                self.open_confirm_unbind_modal();
                Vec::new()
            }
            "act:daemon_start" => self.trigger_start_daemon(),
            "act:daemon_stop" => self.trigger_stop_daemon(),
            "act:termd_start" => self.trigger_start_termd(),
            "act:termd_stop" => self.trigger_stop_termd(),
            "act:termd_fit_size" => self.claim_native_size_leader_and_fit(),
            "act:spawn_agent" => {
                self.open_spawn_agent_modal();
                Vec::new()
            }
            "act:tab_board" => {
                self.switch_view_mode(ViewMode::Board);
                Vec::new()
            }
            "act:tab_live" => {
                self.switch_view_mode(ViewMode::Live);
                Vec::new()
            }
            "act:tab_files" => {
                self.switch_view_mode(ViewMode::Files);
                Vec::new()
            }
            "act:tab_diff" => {
                self.switch_view_mode(ViewMode::Diff);
                Vec::new()
            }
            "act:theme" => {
                self.cycle_theme();
                Vec::new()
            }
            "act:handoff" => {
                self.open_handoff_modal();
                Vec::new()
            }
            "act:decide" => {
                self.open_decide_modal();
                Vec::new()
            }
            "act:state" => {
                self.open_set_state_modal();
                Vec::new()
            }
            "act:answer_card" => {
                self.open_answer_card_modal();
                Vec::new()
            }
            "act:copy" => self.trigger_copy_pickup(),
            "act:logs" => self.toggle_logs_pane(),
            "act:editor" => self.trigger_open_editor(),
            "act:refresh" => vec![AppAction::FetchStatus],
            "act:help" => {
                self.modal = Some(ModalState::Help { scroll: 0 });
                Vec::new()
            }
            "act:quit" => {
                self.should_quit = true;
                vec![AppAction::Quit]
            }
            _ => Vec::new(),
        }
    }
}
