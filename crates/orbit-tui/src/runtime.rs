use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use orbit_core::OrbitError;
use orbit_core::v4::{CoordBridge, read_global_status};
use ratatui::crossterm::event::{self, Event};
use tokio::sync::mpsc;

use crate::TuiOptions;
use crate::app::{AppAction, AppEvent, AppState, MutationOutcome, ToastLevel};
use crate::terminal::{TerminalGuard, write_osc52};
use crate::views;

pub fn run_app(opts: TuiOptions) -> Result<(), OrbitError> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| OrbitError::invalid(format!("failed to start tokio runtime: {e}")))?;
    rt.block_on(run_async(opts))
}

async fn run_async(opts: TuiOptions) -> Result<(), OrbitError> {
    let initial_status = read_global_status(&opts.root, true, false)?;
    let ascii = std::env::var("ORBIT_ASCII").ok().as_deref() == Some("1");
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
    state.last_watch_sig = orbit_core::v4::compute_signature(&opts.root);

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

    let mut watch_tick = tokio::time::interval(Duration::from_millis(2500));
    watch_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut log_tick = tokio::time::interval(Duration::from_millis(1500));
    log_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    guard.draw_synced(|frame| views::render(&state, frame))?;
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
        };

        if matches!(ev, AppEvent::RefreshDone(_)) {
            is_fetching = false;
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
                            let res = read_global_status(&root, true, false).map_err(|e| e.message);
                            let _ = tx_ref.send(AppEvent::RefreshDone(res));
                        });
                    }
                }
                AppAction::RunHandoff(req) => {
                    let root = opts.root.clone();
                    let tx_mut = tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let bridge = CoordBridge::new(root, 2.0);
                        let outcome = match bridge.handoff(&req) {
                            Ok(_) => MutationOutcome {
                                ok: true,
                                exit_code: 0,
                                label: "handoff".into(),
                                message: format!("Recorded handoff on {}", req.task),
                            },
                            Err(e) => MutationOutcome {
                                ok: false,
                                exit_code: e.code,
                                label: "handoff".into(),
                                message: e.message,
                            },
                        };
                        let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                    });
                }
                AppAction::RunDecide(req) => {
                    let root = opts.root.clone();
                    let tx_mut = tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let bridge = CoordBridge::new(root, 2.0);
                        let outcome = match bridge.decide(&req) {
                            Ok(_) => MutationOutcome {
                                ok: true,
                                exit_code: 0,
                                label: "decide".into(),
                                message: format!("Recorded decision on {}", req.task),
                            },
                            Err(e) => MutationOutcome {
                                ok: false,
                                exit_code: e.code,
                                label: "decide".into(),
                                message: e.message,
                            },
                        };
                        let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                    });
                }
                AppAction::RunRelease(req) => {
                    let root = opts.root.clone();
                    let tx_mut = tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let bridge = CoordBridge::new(root, 2.0);
                        let outcome = match bridge.release(&req) {
                            Ok(_) => MutationOutcome {
                                ok: true,
                                exit_code: 0,
                                label: "release".into(),
                                message: format!("Released claim on {}", req.task),
                            },
                            Err(e) => MutationOutcome {
                                ok: false,
                                exit_code: e.code,
                                label: "release".into(),
                                message: e.message,
                            },
                        };
                        let _ = tx_mut.send(AppEvent::MutationDone(outcome));
                    });
                }
                AppAction::CopyOsc52(text) => {
                    let _ = write_osc52(&text);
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

        if !state.should_quit {
            guard.draw_synced(|frame| views::render(&state, frame))?;
            // Warm syntect syntax/theme sets lazily on a background thread strictly AFTER frame 1 paints.
            crate::highlight::spawn_background_warmup();
        }
    }

    input_stop.store(true, Ordering::SeqCst);
    let _ = input_thread.join();
    Ok(())
}
