use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use orbit_core::OrbitError;
use ratatui::crossterm::event::{self, Event};
use tokio::sync::mpsc;

use crate::TuiOptions;
use crate::app::{AppAction, AppEvent, AppState, ToastLevel};
use crate::graphics::{GraphicsConfig, detect_protocol};
use crate::symbols::detect_ascii_mode;
use crate::terminal::{TerminalGuard, write_osc52};
use crate::theme::{resolve_border_mode, resolve_theme_kind};
use crate::v5_adapter::{
    compute_watch_signature, execute_answer_card, execute_decide, execute_handoff, execute_release,
    execute_toggle_mode, execute_unbind_seat, execute_wake_role, load_status_auto,
};
use crate::views;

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
    state.mouse_capture = !opts.inline;
    state.last_watch_sig = compute_watch_signature(&opts.root);

    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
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

    guard.draw_synced(|frame| views::render(&state, frame))?;
    state.dirty = false;
    // Warm syntect syntax/theme sets lazily on a background thread strictly AFTER frame 1 paints.
    crate::highlight::spawn_background_warmup();

    let mut is_fetching = false;
    while !state.should_quit {
        let ev = tokio::select! {
            maybe_ev = rx.recv() => {
                let Some(e) = maybe_ev else { break; };
                e
            }
            _ = watch_tick.tick() => AppEvent::TickWatch,
            _ = log_tick.tick() => AppEvent::TickLog,
            _ = anim_tick.tick(), if state.has_working_role() => AppEvent::TickAnim,
        };

        if matches!(ev, AppEvent::RefreshDone(_)) {
            is_fetching = false;
        }
        if matches!(ev, AppEvent::Resize(_, _)) {
            let _ = guard.terminal.clear();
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
                    let tx_mut = tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let outcome = execute_unbind_seat(&root, &req);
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

        if !state.should_quit && state.dirty {
            guard.draw_synced(|frame| views::render(&state, frame))?;
            state.dirty = false;
            // Warm syntect syntax/theme sets lazily on a background thread strictly AFTER frame 1 paints.
            crate::highlight::spawn_background_warmup();
        }
    }

    input_stop.store(true, Ordering::SeqCst);
    let _ = input_thread.join();
    Ok(())
}
