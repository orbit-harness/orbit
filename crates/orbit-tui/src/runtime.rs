use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use orbit_core::OrbitError;
use orbit_protocol::{ClientRole, SessionCreateParams};
use ratatui::crossterm::event::{self, Event};
use tokio::sync::mpsc;

use crate::TuiOptions;
use crate::app::{AppAction, AppEvent, AppState, MutationOutcome, SpawnAgentAction, ToastLevel};
use crate::graphics::{GraphicsConfig, detect_protocol};
use crate::symbols::detect_ascii_mode;
use crate::termd_client::{
    TermdClientEvent, TermdClientHandle, create_session_oneshot, ensure_termd_running, probe_termd,
    resolve_endpoint, stop_termd_oneshot, terminate_session_oneshot,
};
use crate::terminal::{TerminalGuard, write_osc52};
use crate::theme::{resolve_border_mode, resolve_theme_kind};
use crate::v5_adapter::{
    compute_watch_signature, execute_answer_card, execute_create_task, execute_decide,
    execute_handoff, execute_init_workspace, execute_release, execute_start_daemon,
    execute_stop_daemon, execute_toggle_mode, execute_unbind_seat_with_removed, execute_wake_role,
    load_status_auto,
};
use crate::views;

const MAX_EVENT_BATCH: usize = 64;
const TERM_COALESCE_INTERVAL: Duration = Duration::from_millis(16);
const RECENT_KEY_ECHO_WINDOW: Duration = Duration::from_millis(32);
const MAX_IMMEDIATE_ECHO_BYTES: usize = 64;
const ATTACH_SNAPSHOT_HOLD: Duration = Duration::from_millis(25);
const RESIZE_REPAINT_HOLD: Duration = Duration::from_millis(30);

fn data_out_contains_screen_clear(bytes: &[u8]) -> bool {
    const PATTERNS: &[&[u8]] = &[
        b"\x1b[2J",
        b"\x1b[3J",
        b"\x1b[?1049h",
        b"\x1b[?1049l",
        b"\x1b[?47h",
        b"\x1b[?47l",
        b"\x1bc",
    ];
    PATTERNS
        .iter()
        .any(|pat| bytes.windows(pat.len()).any(|w| w == *pat))
}

#[derive(Debug, Default)]
struct BatchSignals {
    saw_urgent_ui_event: bool,
    saw_termd_attach_for_selected: bool,
    saw_termd_attached_for_selected: bool,
    saw_selected_dim_change: bool,
    saw_data_out: bool,
    saw_selected_data_out: bool,
    total_data_out_bytes: usize,
    saw_screen_clear: bool,
    completed_initial_snapshot: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DrawContext {
    in_live_mode: bool,
    modal_open: bool,
    termd_connected: bool,
    awaiting_initial_snapshot: bool,
    selected_in_sync_output: bool,
}

#[derive(Debug, Default)]
struct TermDrawScheduler {
    last_human_key_at: Option<Instant>,
    attach_hold_until: Option<Instant>,
    resize_hold_until: Option<Instant>,
    clear_hold_until: Option<Instant>,
    pending_draw_at: Option<Instant>,
}

impl TermDrawScheduler {
    fn record_human_key(&mut self, now: Instant) {
        self.last_human_key_at = Some(now);
    }

    fn on_timer_fired(&mut self) {
        self.attach_hold_until = None;
        self.resize_hold_until = None;
        self.clear_hold_until = None;
        self.pending_draw_at = None;
    }

    fn clear_for_draw(&mut self) {
        self.attach_hold_until = None;
        self.resize_hold_until = None;
        self.clear_hold_until = None;
        self.pending_draw_at = None;
    }

    /// Decide whether drawing after a drained event batch should be deferred to avoid
    /// flashing blank attach frames, mangled post-resize reflows, or half-cleared `ESC[2J`
    /// redraw bursts. Returns `true` when the frame should be deferred until `pending_draw_at`.
    fn decide(&mut self, now: Instant, batch: &BatchSignals, ctx: DrawContext) -> bool {
        if !ctx.in_live_mode || ctx.modal_open {
            self.clear_for_draw();
            return false;
        }

        // 1. Freshly attached native seat waiting for its initial snapshot from localhost termd:
        // hold blank Frame A/B for up to 25 ms so the first painted frame already has live content.
        if ctx.awaiting_initial_snapshot && ctx.termd_connected {
            if batch.saw_termd_attach_for_selected {
                let until = now + ATTACH_SNAPSHOT_HOLD;
                self.attach_hold_until = Some(until);
                self.pending_draw_at = Some(until);
                return true;
            }
            if batch.saw_urgent_ui_event {
                self.clear_for_draw();
                return false;
            }
            if let Some(until) = self.attach_hold_until
                && now < until
            {
                self.pending_draw_at = Some(until);
                return true;
            }
            if batch.saw_termd_attached_for_selected && self.attach_hold_until.is_none() {
                let until = now + ATTACH_SNAPSHOT_HOLD;
                self.attach_hold_until = Some(until);
                self.pending_draw_at = Some(until);
                return true;
            }
            self.attach_hold_until = None;
        } else {
            self.attach_hold_until = None;
        }

        // 2. Initial snapshot just arrived: paint immediately (skip 16 ms coalescer delay).
        if batch.completed_initial_snapshot && !batch.saw_selected_dim_change {
            self.clear_for_draw();
            return false;
        }

        // 3. Urgent user/UI events always paint immediately.
        if batch.saw_urgent_ui_event {
            self.clear_for_draw();
            return false;
        }

        // 4. Dimension-changing SizeControl: hold up to 30 ms for the agent's SIGWINCH repaint
        // instead of flashing an intermediate mangled reflow frame.
        if batch.saw_selected_dim_change {
            let until = now + RESIZE_REPAINT_HOLD;
            self.resize_hold_until = Some(until);
            self.pending_draw_at = Some(until);
            return true;
        }
        if let Some(until) = self.resize_hold_until {
            if now < until {
                if batch.saw_selected_data_out
                    && !batch.saw_screen_clear
                    && !ctx.selected_in_sync_output
                {
                    let deadline = (now + TERM_COALESCE_INTERVAL).min(until);
                    self.pending_draw_at =
                        Some(self.pending_draw_at.map_or(deadline, |d| d.min(deadline)));
                } else {
                    self.pending_draw_at = Some(until);
                }
                return true;
            }
            self.resize_hold_until = None;
        }

        // 5. Screen-clear hold: preserve the 16 ms clear hold across subsequent non-urgent ticks
        // AND small follow-up chunks (like 3-byte `ESC[H`) so a blank `ESC[2J` screen never paints
        // prematurely before the agent's redraw payload lands.
        if let Some(until) = self.clear_hold_until {
            if now < until {
                self.pending_draw_at = Some(until);
                return true;
            }
            self.clear_hold_until = None;
        }
        if batch.saw_data_out && batch.saw_screen_clear {
            // Honor the first screen-clear deadline even if an earlier bulk DataOut armed an
            // almost-expired `pending_draw_at` (otherwise the timer would fire ~1 ms after
            // `ESC[2J` and paint the blank frame). Subsequent clears while `clear_hold_until`
            // is active stay bounded by the earlier `if let Some(until) = self.clear_hold_until`.
            let until = now + TERM_COALESCE_INTERVAL;
            self.clear_hold_until = Some(until);
            self.pending_draw_at = Some(until);
            return true;
        }

        // 6. Coalesce streaming/bulk PTY `DataOut` bursts at 16 ms (~60 fps), keeping immediate
        // 0 ms echo redraw ONLY for small interactive keystroke echoes.
        if batch.saw_data_out {
            let recent_key = self
                .last_human_key_at
                .is_some_and(|t| now.saturating_duration_since(t) <= RECENT_KEY_ECHO_WINDOW);
            let immediate_echo = recent_key
                && batch.total_data_out_bytes <= MAX_IMMEDIATE_ECHO_BYTES
                && !ctx.selected_in_sync_output;
            if !immediate_echo {
                self.pending_draw_at
                    .get_or_insert_with(|| now + TERM_COALESCE_INTERVAL);
                return true;
            }
        }

        // Keep an already-armed DataOut coalesce deadline intact when a background periodic tick
        // fires before the deadline expires.
        if let Some(until) = self.pending_draw_at
            && now < until
            && !batch.saw_data_out
        {
            return true;
        }

        self.pending_draw_at = None;
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ViewSurfaceKey {
    active_mode: crate::app::ViewMode,
    active_doc: crate::app::BoardDocKind,
    rail_visible: bool,
    logs_visible: bool,
    modal_open: bool,
    selected_task: Option<String>,
    selected_native_term_id: Option<String>,
    live_selected_seat: Option<String>,
    files_open_rel_path: Option<String>,
    diff_scope: crate::views::diff::DiffScope,
    theme_kind: crate::theme::ThemeKind,
    border_mode: crate::theme::BorderMode,
}

impl ViewSurfaceKey {
    fn from_state(state: &AppState) -> Self {
        Self {
            active_mode: state.active_mode,
            active_doc: state.active_doc.clone(),
            rail_visible: state.rail_visible,
            logs_visible: state.logs.visible,
            modal_open: state.modal.is_some(),
            selected_task: state.selected_task.clone(),
            selected_native_term_id: state.selected_native_term_id(),
            live_selected_seat: state.live.selected_seat_key.clone(),
            files_open_rel_path: state.files.open_rel_path.clone(),
            diff_scope: state.diff.scope,
            theme_kind: state.theme.kind,
            border_mode: state.border_mode,
        }
    }
}

pub fn run_app(opts: TuiOptions) -> Result<(), OrbitError> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| OrbitError::invalid(format!("failed to start tokio runtime: {e}")))?;
    rt.block_on(run_async(opts))
}

async fn run_async(opts: TuiOptions) -> Result<(), OrbitError> {
    let initial_status = load_status_auto(&opts.root)?;
    let ascii = detect_ascii_mode(opts.ascii);
    let theme_kind = resolve_theme_kind(opts.theme.as_deref(), &opts.root);
    let border_mode = resolve_border_mode(&opts.root);
    let gfx_proto = detect_protocol(GraphicsConfig::load(&opts.root), ascii);
    // Query host dimensions via ioctl BEFORE entering alt-screen so startup work (`AppState::new`,
    // `probe_termd`, health checks) completes before the terminal clears into alt-screen.
    let pre_size = ratatui::crossterm::terminal::size().unwrap_or((120, 40));

    let mut state = AppState::new(
        opts.root.clone(),
        initial_status,
        opts.task.clone(),
        opts.readonly,
        ascii,
        pre_size,
    );
    state.set_theme_kind(theme_kind);
    state.set_border_mode(border_mode);
    state.set_graphics_protocol(gfx_proto);
    state.inline = opts.inline;
    state.mouse_capture = !opts.inline;
    state.last_watch_sig = compute_watch_signature(&opts.root);
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let settings_socket =
        orbit_core::install::resolve_effective_transport_settings(Some(&opts.root))
            .backends
            .get("native_termd")
            .and_then(|b| b.socket.clone());
    let termd_endpoint = resolve_endpoint(settings_socket).ok();
    let termd_running = match termd_endpoint.as_ref() {
        Some(ep) => probe_termd(ep).await,
        None => false,
    };
    let startup_actions = if state.check_startup_workspace_init() {
        Vec::new()
    } else {
        state.check_startup_daemon_health_with_termd(termd_running)
    };

    let termd_client = termd_endpoint.as_ref().map(|ep| {
        let (termd_ev_tx, mut termd_ev_rx) = mpsc::unbounded_channel::<TermdClientEvent>();
        let tx_termd = tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = termd_ev_rx.recv().await {
                if tx_termd.send(AppEvent::Termd(ev)).is_err() {
                    break;
                }
            }
        });
        let role = if opts.readonly {
            ClientRole::Observer
        } else {
            ClientRole::Interactive
        };
        TermdClientHandle::spawn(ep.clone(), role, termd_ev_tx)
    });
    for action in startup_actions {
        match action {
            AppAction::StartDaemon => {
                let root = opts.root.clone();
                let tx_mut = tx.clone();
                tokio::task::spawn_blocking(move || {
                    let outcome = execute_start_daemon(&root);
                    let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                });
            }
            AppAction::StartTermd => {
                let ep = termd_endpoint.clone();
                let client_wake = termd_client.clone();
                let tx_mut = tx.clone();
                tokio::spawn(async move {
                    let outcome = match ep {
                        Some(endpoint) => match ensure_termd_running(&endpoint).await {
                            Ok(()) => {
                                if let Some(c) = client_wake {
                                    c.wake_connect();
                                }
                                MutationOutcome {
                                    ok: true,
                                    exit_code: 0,
                                    label: "termd_start".to_string(),
                                    message: format!(
                                        "orbit-termd running ({})",
                                        endpoint.display_path()
                                    ),
                                }
                            }
                            Err(e) => MutationOutcome {
                                ok: false,
                                exit_code: 1,
                                label: "termd_start".to_string(),
                                message: e,
                            },
                        },
                        None => MutationOutcome {
                            ok: false,
                            exit_code: 2,
                            label: "termd_start".to_string(),
                            message: "failed to resolve native termd endpoint".to_string(),
                        },
                    };
                    let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                });
            }
            _ => {}
        }
    }

    // Enter raw mode / alt-screen strictly AFTER startup I/O so Frame 1 paints immediately.
    let mut guard = TerminalGuard::enter(opts.inline)?;
    let size = guard.terminal.size()?;
    if (size.width, size.height) != pre_size {
        let _ = state.reduce(AppEvent::Resize(size.width, size.height));
    }

    let input_paused = Arc::new(AtomicBool::new(false));
    let input_stop = Arc::new(AtomicBool::new(false));

    // Dedicated OS thread reading Crossterm events (zero duplicate crossterm dependency,
    // cleanly pausable while external $EDITOR owns stdin).
    let tx_in = tx.clone();
    let paused_flag = Arc::clone(&input_paused);
    let stop_flag = Arc::clone(&input_stop);
    let input_thread = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            if paused_flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            match event::poll(Duration::from_millis(50)) {
                Ok(true) => match event::read() {
                    Ok(Event::Key(k)) => {
                        let _ = tx_in.send(AppEvent::Key(k));
                    }
                    Ok(Event::Mouse(m)) => {
                        let _ = tx_in.send(AppEvent::Mouse(m));
                    }
                    Ok(Event::Paste(text)) => {
                        let _ = tx_in.send(AppEvent::Paste(text));
                    }
                    Ok(Event::Resize(w, h)) => {
                        let _ = tx_in.send(AppEvent::Resize(w, h));
                    }
                    Ok(Event::FocusGained) => {
                        let _ = tx_in.send(AppEvent::FocusGained);
                    }
                    Ok(Event::FocusLost) => {
                        let _ = tx_in.send(AppEvent::FocusLost);
                    }
                    _ => {}
                },
                Ok(false) => {}
                Err(_) => break,
            }
        }
    });

    let mut watch_tick = tokio::time::interval(Duration::from_millis(1500));
    watch_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut log_tick = tokio::time::interval(Duration::from_millis(1000));
    log_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut anim_tick = tokio::time::interval(Duration::from_millis(120));
    anim_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    guard.draw_synced_with_clear(true, |frame| views::render(&state, frame))?;
    state.dirty = false;
    // Warm syntect syntax/theme sets lazily on a background thread strictly AFTER frame 1 paints.
    crate::highlight::spawn_background_warmup();

    let mut is_fetching = false;
    let mut scheduler = TermDrawScheduler::default();
    let mut last_surface_key = ViewSurfaceKey::from_state(&state);
    let mut needs_full_clear = false;

    while !state.should_quit {
        let term_sync_deadline = state.next_terminal_sync_deadline();
        let pending_draw_deadline = scheduler.pending_draw_at;
        let first_ev = tokio::select! {
            maybe_ev = rx.recv() => {
                let Some(e) = maybe_ev else { break; };
                Some(e)
            }
            _ = watch_tick.tick() => Some(AppEvent::TickWatch),
            _ = log_tick.tick() => Some(AppEvent::TickLog),
            _ = anim_tick.tick(), if state.has_working_role() => Some(AppEvent::TickAnim),
            _ = async {
                if let Some(deadline) = term_sync_deadline {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
            }, if term_sync_deadline.is_some() => {
                if state.poll_terminal_sync_timeouts(Instant::now()) {
                    state.dirty = true;
                }
                None
            }
            _ = async {
                if let Some(deadline) = pending_draw_deadline {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
            }, if pending_draw_deadline.is_some() => {
                scheduler.on_timer_fired();
                None
            }
        };

        let mut defer_term_draw = false;
        if let Some(first) = first_ev {
            let now = Instant::now();
            let mut batch = BatchSignals::default();
            let mut next_ev = Some(first);
            let mut processed = 0usize;

            // Drain up to MAX_EVENT_BATCH queued events before drawing so back-to-back
            // `Attached` + `DataOut(initial_snapshot)` and multi-chunk `ESC[2J` + full
            // redraw bursts apply cleanly in a single frame.
            while let Some(ev) = next_ev {
                processed += 1;
                let selected_tid_before = state.selected_native_term_id();
                let prev_selected_size = selected_tid_before
                    .as_deref()
                    .and_then(|tid| state.term_mirrors.get(tid))
                    .map(crate::terminal_view::TerminalMirror::pty_size);
                let was_awaiting_snapshot = selected_tid_before
                    .as_deref()
                    .and_then(|tid| state.term_mirrors.get(tid))
                    .is_some_and(|m| m.awaiting_initial_snapshot);
                let is_size_control_ev = matches!(
                    &ev,
                    AppEvent::Termd(
                        TermdClientEvent::SizeControl { .. }
                            | TermdClientEvent::SizeLeaderClaimed { .. }
                    )
                );

                match &ev {
                    AppEvent::Key(_) | AppEvent::Paste(_) => {
                        scheduler.record_human_key(now);
                        batch.saw_urgent_ui_event = true;
                    }
                    AppEvent::Mouse(m) => {
                        if !matches!(m.kind, ratatui::crossterm::event::MouseEventKind::Moved) {
                            batch.saw_urgent_ui_event = true;
                        }
                    }
                    AppEvent::FocusGained | AppEvent::FocusLost | AppEvent::MutationDone(_) => {
                        batch.saw_urgent_ui_event = true;
                    }
                    AppEvent::RefreshDone(_) => {
                        is_fetching = false;
                        batch.saw_urgent_ui_event = true;
                    }
                    AppEvent::Resize(_, _) => {
                        needs_full_clear = true;
                        batch.saw_urgent_ui_event = true;
                    }
                    AppEvent::TickWatch | AppEvent::TickLog | AppEvent::TickAnim => {}
                    AppEvent::Termd(tev) => match tev {
                        TermdClientEvent::DataOut { term_id, bytes } => {
                            batch.saw_data_out = true;
                            batch.total_data_out_bytes =
                                batch.total_data_out_bytes.saturating_add(bytes.len());
                            if selected_tid_before.as_deref() == Some(term_id.as_str()) {
                                batch.saw_selected_data_out = true;
                            }
                            if data_out_contains_screen_clear(bytes) {
                                batch.saw_screen_clear = true;
                            }
                        }
                        TermdClientEvent::Attached { term_id, .. } => {
                            if selected_tid_before.as_deref() == Some(term_id.as_str()) {
                                batch.saw_termd_attached_for_selected = true;
                            }
                        }
                        TermdClientEvent::SizeControl { .. }
                        | TermdClientEvent::SizeLeaderClaimed { .. }
                        | TermdClientEvent::FactsChanged { .. }
                        | TermdClientEvent::ScreenHistory { .. } => {}
                        TermdClientEvent::Connected { .. }
                        | TermdClientEvent::Disconnected { .. }
                        | TermdClientEvent::Resync { .. }
                        | TermdClientEvent::SessionExited { .. }
                        | TermdClientEvent::ChannelClosed { .. } => {
                            batch.saw_urgent_ui_event = true;
                        }
                    },
                }

                let mut stop_batch = false;
                let actions = state.reduce(ev);
                for action in actions {
                    match action {
                        AppAction::Quit => {
                            stop_batch = true;
                            break;
                        }
                        AppAction::FetchStatus => {
                            if !is_fetching {
                                is_fetching = true;
                                let root = opts.root.clone();
                                let tx_ref = tx.clone();
                                tokio::task::spawn_blocking(move || {
                                    let res = load_status_auto(&root).map_err(|e| e.message);
                                    let _ = tx_ref.send(AppEvent::RefreshDone(res));
                                });
                            }
                        }
                        AppAction::RunHandoff(req) => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_handoff(&root, &req);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::RunDecide(req) => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_decide(&root, &req);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::RunRelease(req) => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_release(&root, &req);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::RunAnswerCard(req) => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_answer_card(&root, &req);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::RunToggleMode(req) => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_toggle_mode(&root, &req);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::RunWakeRole(req) => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_wake_role(&root, &req);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::RunUnbindSeat(req) => {
                            let root = opts.root.clone();
                            let ep = termd_endpoint.clone();
                            let tx_mut = tx.clone();
                            tokio::spawn(async move {
                                let req_for_blocking = req.clone();
                                let root_for_blocking = root.clone();
                                let res = tokio::task::spawn_blocking(move || {
                                    execute_unbind_seat_with_removed(
                                        &root_for_blocking,
                                        &req_for_blocking,
                                    )
                                })
                                .await;
                                let outcome = match res {
                                    Ok((outcome, native_term_id)) => {
                                        if outcome.ok
                                            && let (Some(ep), Some(tid)) = (ep, native_term_id)
                                        {
                                            terminate_session_oneshot(&ep, &tid).await;
                                        }
                                        outcome
                                    }
                                    Err(e) => MutationOutcome {
                                        ok: false,
                                        exit_code: 2,
                                        label: "retire".into(),
                                        message: format!("retire task failed: {e}"),
                                    },
                                };
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::InitWorkspace => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_init_workspace(&root);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::CreateTask(req) => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_create_task(&root, &req);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::SpawnNativeAgent(req) => {
                            let root = opts.root.clone();
                            let ep = termd_endpoint.clone();
                            let tx_mut = tx.clone();
                            tokio::spawn(async move {
                                let outcome = execute_spawn_native_agent(root, ep, req).await;
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::TermdAttach {
                            term_id,
                            size_leader_eligible,
                        } => {
                            if state.selected_native_term_id().as_deref() == Some(term_id.as_str())
                            {
                                batch.saw_termd_attach_for_selected = true;
                            }
                            if let Some(ref client) = termd_client {
                                client.attach(term_id, size_leader_eligible);
                            }
                        }
                        AppAction::TermdDetach { term_id } => {
                            if let Some(ref client) = termd_client {
                                client.detach(term_id);
                            }
                        }
                        AppAction::TermdDataIn { term_id, bytes } => {
                            if let Some(ref client) = termd_client {
                                client.data_in(term_id, bytes);
                            }
                        }
                        AppAction::TermdResize {
                            term_id,
                            cols,
                            rows,
                        } => {
                            if let Some(ref client) = termd_client {
                                client.resize(term_id, cols, rows);
                            }
                        }
                        AppAction::TermdClaimSizeLeader {
                            term_id,
                            cols,
                            rows,
                        } => {
                            if let Some(ref client) = termd_client {
                                client.claim_size_leader(term_id, cols, rows);
                            }
                        }
                        AppAction::TermdFocus { term_id, focused } => {
                            if let Some(ref client) = termd_client {
                                client.focus(term_id, focused);
                            }
                        }
                        AppAction::TermdReadScreen {
                            term_id,
                            start_abs_line,
                            rows,
                        } => {
                            if let Some(ref client) = termd_client {
                                client.read_screen(term_id, start_abs_line, rows);
                            }
                        }
                        AppAction::TermdAckBytes { term_id, bytes } => {
                            if let Some(ref client) = termd_client {
                                client.ack_bytes(term_id, bytes);
                            }
                        }
                        AppAction::StartDaemon => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_start_daemon(&root);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::StopDaemon => {
                            let root = opts.root.clone();
                            let tx_mut = tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let outcome = execute_stop_daemon(&root);
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::StartTermd => {
                            let ep = termd_endpoint.clone();
                            let client_wake = termd_client.clone();
                            let tx_mut = tx.clone();
                            tokio::spawn(async move {
                                let outcome = match ep {
                                    Some(endpoint) => match ensure_termd_running(&endpoint).await {
                                        Ok(()) => {
                                            if let Some(c) = client_wake {
                                                c.wake_connect();
                                            }
                                            MutationOutcome {
                                                ok: true,
                                                exit_code: 0,
                                                label: "termd_start".to_string(),
                                                message: format!(
                                                    "orbit-termd running ({})",
                                                    endpoint.display_path()
                                                ),
                                            }
                                        }
                                        Err(e) => MutationOutcome {
                                            ok: false,
                                            exit_code: 1,
                                            label: "termd_start".to_string(),
                                            message: e,
                                        },
                                    },
                                    None => MutationOutcome {
                                        ok: false,
                                        exit_code: 2,
                                        label: "termd_start".to_string(),
                                        message: "failed to resolve native termd endpoint"
                                            .to_string(),
                                    },
                                };
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::StopTermd => {
                            let ep = termd_endpoint.clone();
                            let tx_mut = tx.clone();
                            tokio::spawn(async move {
                                let outcome = match ep {
                                    Some(endpoint) => match stop_termd_oneshot(&endpoint).await {
                                        Ok(msg) => MutationOutcome {
                                            ok: true,
                                            exit_code: 0,
                                            label: "termd_stop".to_string(),
                                            message: msg,
                                        },
                                        Err(e) => MutationOutcome {
                                            ok: false,
                                            exit_code: 1,
                                            label: "termd_stop".to_string(),
                                            message: e,
                                        },
                                    },
                                    None => MutationOutcome {
                                        ok: false,
                                        exit_code: 2,
                                        label: "termd_stop".to_string(),
                                        message: "failed to resolve native termd endpoint"
                                            .to_string(),
                                    },
                                };
                                let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                            });
                        }
                        AppAction::CopyOsc52(text) => {
                            let _ = write_osc52(&text);
                        }
                        AppAction::SetMouseCapture(enabled) => {
                            let _ = guard.set_mouse_capture(enabled);
                        }
                        AppAction::OpenExternalEditor(path) => {
                            input_paused.store(true, Ordering::SeqCst);
                            // Brief pause so the polling thread exits any active poll window.
                            std::thread::sleep(Duration::from_millis(60));
                            match guard.run_external_editor(&path) {
                                Ok(_) => state.set_toast(ToastLevel::Info, "Returned from $EDITOR"),
                                Err(e) => state.set_toast(ToastLevel::Error, e.message),
                            }
                            input_paused.store(false, Ordering::SeqCst);
                            state.reload_active_doc();
                            let _ = tx.send(AppEvent::FocusGained);
                            stop_batch = true;
                        }
                    }
                }

                let selected_tid_after = state.selected_native_term_id();
                if selected_tid_before == selected_tid_after
                    && let Some(tid) = selected_tid_after.as_deref()
                    && let Some(mirror) = state.term_mirrors.get(tid)
                {
                    if is_size_control_ev
                        && let Some(prev) = prev_selected_size
                        && mirror.pty_size() != prev
                    {
                        batch.saw_selected_dim_change = true;
                    }
                    if was_awaiting_snapshot && !mirror.awaiting_initial_snapshot {
                        batch.completed_initial_snapshot = true;
                    }
                }

                if stop_batch || state.should_quit || processed >= MAX_EVENT_BATCH {
                    break;
                }
                next_ev = rx.try_recv().ok();
            }

            let selected_mirror = state
                .selected_native_term_id()
                .and_then(|tid| state.term_mirrors.get(&tid));
            let ctx = DrawContext {
                in_live_mode: state.active_mode == crate::app::ViewMode::Live,
                modal_open: state.modal.is_some(),
                termd_connected: state.termd_connected && termd_client.is_some(),
                awaiting_initial_snapshot: selected_mirror
                    .is_some_and(|m| m.awaiting_initial_snapshot),
                selected_in_sync_output: selected_mirror
                    .is_some_and(|m| m.modes.synchronized_output),
            };
            defer_term_draw = scheduler.decide(now, &batch, ctx);
        }

        if !state.should_quit && state.dirty && !defer_term_draw {
            scheduler.clear_for_draw();
            let current_surface_key = ViewSurfaceKey::from_state(&state);
            if current_surface_key != last_surface_key {
                needs_full_clear = true;
                last_surface_key = current_surface_key;
            }
            guard.draw_synced_with_clear(needs_full_clear, |frame| views::render(&state, frame))?;
            needs_full_clear = false;
            state.dirty = false;
            // Warm syntect syntax/theme sets lazily on a background thread strictly AFTER frame 1 paints.
            crate::highlight::spawn_background_warmup();
        }
    }

    if let Some(client) = termd_client {
        client.shutdown();
    }
    input_stop.store(true, Ordering::SeqCst);
    let _ = input_thread.join();
    Ok(())
}

async fn execute_spawn_native_agent(
    root: std::path::PathBuf,
    endpoint: Option<orbit_protocol::TermdEndpoint>,
    req: SpawnAgentAction,
) -> MutationOutcome {
    let Some(ep) = endpoint else {
        return MutationOutcome {
            ok: false,
            exit_code: 2,
            label: "spawn_agent".to_string(),
            message: "failed to resolve native termd endpoint".to_string(),
        };
    };
    let Some(argv) = orbit_core::v5::acp_catalog::resolve_interactive_command(&req.harness) else {
        return MutationOutcome {
            ok: false,
            exit_code: 2,
            label: "spawn_agent".to_string(),
            message: format!("unknown interactive harness '{}'", req.harness),
        };
    };
    let ws = orbit_core::v4::resolve_workspace(&root, &req.task_id);
    let cwd = if ws.path.trim().is_empty() {
        root.display().to_string()
    } else {
        ws.path
    };
    let (cols, rows) = orbit_core::settings::resolve_termd_default_size(Some(&root));
    let session_id = format!("{}/{}", req.role, uuid_short(&req.task_id, &req.role));
    let base_role = req.role.split(':').next().unwrap_or(&req.role).to_string();
    let mut env = BTreeMap::new();
    env.insert("ORBIT_TASK_ID".to_string(), req.task_id.clone());
    env.insert("ORBIT_SEAT_KEY".to_string(), req.role.clone());
    env.insert("ORBIT_ROLE".to_string(), base_role);
    env.insert("ORBIT_SESSION_ID".to_string(), session_id.clone());
    let mut labels = BTreeMap::new();
    labels.insert("orbit_task_id".to_string(), req.task_id.clone());
    labels.insert("orbit_seat_key".to_string(), req.role.clone());
    labels.insert("orbit_session_id".to_string(), session_id.clone());
    labels.insert("task_id".to_string(), req.task_id.clone());
    labels.insert("role".to_string(), req.role.clone());
    labels.insert("harness".to_string(), req.harness.clone());
    labels.insert("session_id".to_string(), session_id.clone());

    let created = match create_session_oneshot(
        &ep,
        SessionCreateParams {
            cwd: cwd.clone(),
            argv,
            env,
            cols,
            rows,
            labels,
        },
    )
    .await
    {
        Ok(c) => c,
        Err(e) => {
            return MutationOutcome {
                ok: false,
                exit_code: 1,
                label: "spawn_agent".to_string(),
                message: e,
            };
        }
    };

    let term_id = created.term_id.clone();
    let generation = created.generation;
    let bind_root = root.clone();
    let bind_req = orbit_core::v5::sessions::BindRoleRequest {
        task_id: req.task_id.clone(),
        role: req.role.clone(),
        session_id: session_id.clone(),
        harness: Some(req.harness.clone()),
        transport: orbit_core::v5::sessions::TransportKind::NativeTermd,
        handle: Some(format!("termd://{term_id}")),
        acp_session_id: None,
        cwd: Some(cwd),
        model: None,
        thinking: None,
        host: None,
        pid: created.child_pid,
        replace: req.replace,
        liveness_override: None,
    };
    let bind_res = tokio::task::spawn_blocking(move || {
        orbit_actions::bind_seat_with_generation(&bind_root, bind_req, Some(generation), 5.0)
    })
    .await;

    match bind_res {
        Ok(Ok(_)) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: format!("spawn_agent|{}|{}|{term_id}", req.task_id, req.role),
            message: format!(
                "Spawned {} ({}) on termd://{term_id}",
                req.role, req.harness
            ),
        },
        Ok(Err(e)) => {
            // Roll back the freshly spawned native session so no orphan child leaks on bind failure.
            let _ = terminate_session_oneshot(&ep, &term_id).await;
            MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "spawn_agent".to_string(),
                message: e.message,
            }
        }
        Err(join_err) => {
            let _ = terminate_session_oneshot(&ep, &term_id).await;
            MutationOutcome {
                ok: false,
                exit_code: 1,
                label: "spawn_agent".to_string(),
                message: format!("bind task panicked: {join_err}"),
            }
        }
    }
}

fn uuid_short(task_id: &str, role: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in task_id.bytes().chain(role.bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^= (nanos as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    format!("{:06x}", (h ^ (h >> 24)) & 0x00ff_ffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_ctx(awaiting: bool, sync_out: bool) -> DrawContext {
        DrawContext {
            in_live_mode: true,
            modal_open: false,
            termd_connected: true,
            awaiting_initial_snapshot: awaiting,
            selected_in_sync_output: sync_out,
        }
    }

    #[test]
    fn screen_clear_detector_matches_ed_altscreen_and_ris() {
        assert!(data_out_contains_screen_clear(b"\x1b[2J\x1b[Hhello"));
        assert!(data_out_contains_screen_clear(b"abc\x1b[3J"));
        assert!(data_out_contains_screen_clear(b"\x1b[?1049h"));
        assert!(data_out_contains_screen_clear(b"\x1b[?1049l"));
        assert!(data_out_contains_screen_clear(b"\x1bc"));
        assert!(!data_out_contains_screen_clear(b"a"));
        assert!(!data_out_contains_screen_clear(b"\x1b[32mhello\x1b[0m"));
    }

    #[test]
    fn attach_hold_suppresses_blank_frames_and_paints_immediately_on_initial_snapshot() {
        let mut sched = TermDrawScheduler::default();
        let t0 = Instant::now();

        // Batch 1: User switches to Agents -> TermdAttach emitted -> hold blank frame.
        let attach_batch = BatchSignals {
            saw_urgent_ui_event: true,
            saw_termd_attach_for_selected: true,
            ..Default::default()
        };
        assert!(sched.decide(t0, &attach_batch, live_ctx(true, false)));
        assert_eq!(sched.pending_draw_at, Some(t0 + ATTACH_SNAPSHOT_HOLD));

        // Batch 2 (1 ms later): Attached arrives alone without DataOut yet -> keep holding
        // without extending deadline.
        let attached_only = BatchSignals {
            saw_termd_attached_for_selected: true,
            ..Default::default()
        };
        assert!(sched.decide(
            t0 + Duration::from_millis(1),
            &attached_only,
            live_ctx(true, false)
        ));
        assert_eq!(sched.pending_draw_at, Some(t0 + ATTACH_SNAPSHOT_HOLD));

        // Background anim tick during hold does NOT cancel the hold.
        assert!(sched.decide(
            t0 + Duration::from_millis(2),
            &BatchSignals::default(),
            live_ctx(true, false)
        ));

        // Batch 3 (3 ms later): Initial snapshot DataOut arrives (even though it contains CSI 2J!)
        // -> paints IMMEDIATELY with zero 16 ms coalescer stall.
        let snap_batch = BatchSignals {
            saw_data_out: true,
            saw_selected_data_out: true,
            total_data_out_bytes: 2048,
            saw_screen_clear: true,
            completed_initial_snapshot: true,
            ..Default::default()
        };
        assert!(!sched.decide(
            t0 + Duration::from_millis(3),
            &snap_batch,
            live_ctx(false, false)
        ));
        assert_eq!(sched.pending_draw_at, None);
    }

    #[test]
    fn resize_hold_suppresses_mangled_reflow_and_esc2j_strobe_even_after_enter_key() {
        let mut sched = TermDrawScheduler::default();
        let t0 = Instant::now();

        // User presses Enter to enter TERMINAL mode (claims Size Leader).
        sched.record_human_key(t0);
        assert!(!sched.decide(
            t0,
            &BatchSignals {
                saw_urgent_ui_event: true,
                ..Default::default()
            },
            live_ctx(false, false)
        ));

        // SizeControl arrives with new PTY dims -> hold mangled reflow for up to 30 ms.
        let t1 = t0 + Duration::from_millis(2);
        assert!(sched.decide(
            t1,
            &BatchSignals {
                saw_selected_dim_change: true,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        assert_eq!(sched.pending_draw_at, Some(t1 + RESIZE_REPAINT_HOLD));

        // 5 ms later (still within 32 ms of Enter!), agent emits ESC[2J clear chunk -> must hold!
        let t2 = t1 + Duration::from_millis(5);
        assert!(sched.decide(
            t2,
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 12,
                saw_screen_clear: true,
                ..Default::default()
            },
            live_ctx(false, false)
        ));

        // 8 ms later, post-clear redraw content lands -> coalesces cleanly within hold cap.
        let t3 = t1 + Duration::from_millis(8);
        assert!(sched.decide(
            t3,
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 400,
                saw_screen_clear: false,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        assert!(sched.pending_draw_at.unwrap() <= t1 + RESIZE_REPAINT_HOLD);

        // Timer fires -> clears holds so next frame paints.
        sched.on_timer_fired();
        assert_eq!(sched.pending_draw_at, None);
    }

    #[test]
    fn recent_key_fast_path_applies_only_to_small_interactive_echo() {
        let mut sched = TermDrawScheduler::default();
        let t0 = Instant::now();
        sched.record_human_key(t0);

        // Small 1-byte keystroke echo paints immediately.
        assert!(!sched.decide(
            t0 + Duration::from_millis(5),
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 1,
                ..Default::default()
            },
            live_ctx(false, false)
        ));

        // Screen-clear ESC[2J within 32 ms of keystroke coalesces instead of flashing blank.
        assert!(sched.decide(
            t0 + Duration::from_millis(6),
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 10,
                saw_screen_clear: true,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        sched.on_timer_fired();

        // Bulk >64-byte redraw within 32 ms of keystroke coalesces.
        assert!(sched.decide(
            t0 + Duration::from_millis(7),
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 256,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        sched.on_timer_fired();

        // Small echo while mirror is mid-DEC-2026 sync defers cleanly.
        assert!(sched.decide(
            t0 + Duration::from_millis(8),
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 4,
                ..Default::default()
            },
            live_ctx(false, true)
        ));
    }

    #[test]
    fn screen_clear_hold_persists_across_nonurgent_ticks_and_small_followup_chunks() {
        let mut sched = TermDrawScheduler::default();
        let t0 = Instant::now();
        sched.record_human_key(t0);

        // +1 ms: ESC[2J arrives -> arms 16 ms clear hold until t0 + 17 ms.
        let t1 = t0 + Duration::from_millis(1);
        assert!(sched.decide(
            t1,
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 4,
                saw_screen_clear: true,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        assert_eq!(sched.pending_draw_at, Some(t1 + TERM_COALESCE_INTERVAL));

        // +2 ms: Non-urgent background tick MUST NOT cancel the clear hold or draw blank.
        let t2 = t0 + Duration::from_millis(2);
        assert!(sched.decide(t2, &BatchSignals::default(), live_ctx(false, false)));
        assert_eq!(sched.pending_draw_at, Some(t1 + TERM_COALESCE_INTERVAL));

        // +3 ms: Small 3-byte ESC[H follow-up chunk MUST NOT take the immediate-echo fast path
        // and paint the blank ESC[2J screen early.
        let t3 = t0 + Duration::from_millis(3);
        assert!(sched.decide(
            t3,
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 3,
                saw_screen_clear: false,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        assert_eq!(sched.pending_draw_at, Some(t1 + TERM_COALESCE_INTERVAL));

        // Once the clear hold expires (+17 ms), drawing proceeds cleanly.
        let t4 = t1 + TERM_COALESCE_INTERVAL;
        assert!(!sched.decide(t4, &BatchSignals::default(), live_ctx(false, false)));
        assert_eq!(sched.pending_draw_at, None);
    }

    #[test]
    fn bulk_before_screen_clear_uses_first_clear_deadline_and_stays_bounded() {
        let mut sched = TermDrawScheduler::default();
        let t0 = Instant::now();

        // t0: bulk DataOut arms pending draw at t0 + 16 ms.
        assert!(sched.decide(
            t0,
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 512,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        assert_eq!(sched.pending_draw_at, Some(t0 + TERM_COALESCE_INTERVAL));

        // t0 + 15 ms: ESC[2J arrives 1 ms before the earlier bulk deadline -> MUST use the
        // first clear deadline (t0 + 31 ms) instead of keeping t0 + 16 ms!
        let t1 = t0 + Duration::from_millis(15);
        assert!(sched.decide(
            t1,
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 4,
                saw_screen_clear: true,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        assert_eq!(sched.pending_draw_at, Some(t1 + TERM_COALESCE_INTERVAL));

        // t0 + 20 ms: a second ESC[2J chunk MUST NOT extend clear_hold_until past t1 + 16 ms
        // (wait remains strictly bounded by the first clear deadline).
        let t2 = t0 + Duration::from_millis(20);
        assert!(sched.decide(
            t2,
            &BatchSignals {
                saw_data_out: true,
                saw_selected_data_out: true,
                total_data_out_bytes: 4,
                saw_screen_clear: true,
                ..Default::default()
            },
            live_ctx(false, false)
        ));
        assert_eq!(sched.pending_draw_at, Some(t1 + TERM_COALESCE_INTERVAL));

        // At t1 + 16 ms: clear hold expires and allows drawing.
        assert!(!sched.decide(
            t1 + TERM_COALESCE_INTERVAL,
            &BatchSignals::default(),
            live_ctx(false, false)
        ));
        assert_eq!(sched.pending_draw_at, None);
    }
}
