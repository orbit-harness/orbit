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
    execute_stop_daemon, execute_toggle_mode, execute_unbind_seat, execute_wake_role,
    load_status_auto,
};
use crate::views;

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
    let mut guard = TerminalGuard::enter(opts.inline)?;
    let size = guard.terminal.size()?;

    let mut state = AppState::new(
        opts.root.clone(),
        initial_status,
        opts.task.clone(),
        opts.readonly,
        ascii,
        (size.width, size.height),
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
    let mut last_human_key_at: Option<Instant> = None;
    let mut pending_term_draw_at: Option<Instant> = None;
    let mut last_surface_key = ViewSurfaceKey::from_state(&state);
    let mut needs_full_clear = false;

    while !state.should_quit {
        let term_sync_deadline = state.next_terminal_sync_deadline();
        let ev = tokio::select! {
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
                if let Some(deadline) = pending_term_draw_at {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
            }, if pending_term_draw_at.is_some() => {
                pending_term_draw_at = None;
                None
            }
        };

        let mut defer_term_draw = false;
        if let Some(ev) = ev {
            let is_term_data_out = matches!(ev, AppEvent::Termd(TermdClientEvent::DataOut { .. }));
            if matches!(ev, AppEvent::Key(_) | AppEvent::Paste(_)) {
                last_human_key_at = Some(Instant::now());
            }
            if matches!(ev, AppEvent::RefreshDone(_)) {
                is_fetching = false;
            }
            if matches!(ev, AppEvent::Resize(_, _)) {
                needs_full_clear = true;
            }
            let actions = state.reduce(ev);
            for action in actions {
                match action {
                    AppAction::Quit => break,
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
                                let native_term_id = crate::v5_adapter::load_task_sessions(
                                    &root_for_blocking,
                                    &req_for_blocking.task_id,
                                )
                                .into_iter()
                                .find(|s| {
                                    s.session_id == req_for_blocking.session_id
                                        || s.seat_key() == req_for_blocking.role
                                })
                                .filter(|s| {
                                    s.transport
                                        == orbit_core::v5::sessions::TransportKind::NativeTermd
                                })
                                .and_then(|s| {
                                    s.handle
                                        .as_deref()
                                        .and_then(crate::termd_client::parse_termd_handle)
                                });
                                let outcome =
                                    execute_unbind_seat(&root_for_blocking, &req_for_blocking);
                                (outcome, native_term_id)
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
                                    message: "failed to resolve native termd endpoint".to_string(),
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
                                    message: "failed to resolve native termd endpoint".to_string(),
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
                    }
                }
            }

            // Coalesce streaming PTY `DataOut` bursts at 16 ms (~60 fps), switching to immediate
            // echo redraw within 32 ms of a human keystroke/paste so typing stays snappy.
            if is_term_data_out {
                let recent_key =
                    last_human_key_at.is_some_and(|t| t.elapsed() <= Duration::from_millis(32));
                if !recent_key {
                    defer_term_draw = true;
                    pending_term_draw_at
                        .get_or_insert_with(|| Instant::now() + Duration::from_millis(16));
                }
            }
        }

        if !state.should_quit && state.dirty && !defer_term_draw {
            pending_term_draw_at = None;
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
