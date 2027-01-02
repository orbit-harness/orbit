//! Ratatui 0.30 terminal cockpit for Orbit.
//!
//! Pure Elm-style state machine (`app`) decoupled from async runtime & terminal I/O
//! (`runtime`, `terminal`, `popup`) so all views, breakpoints, modals, and CAS flows
//! are deterministically testable via `ratatui::backend::TestBackend`.

pub mod adapter;
pub mod app;
pub mod board_model;
pub mod graphics;
pub mod highlight;
pub mod i18n;
pub mod input_router;
pub mod keymap;
pub mod layout;
pub mod markdown;
pub mod popup;
pub mod runtime;
pub mod symbols;
pub mod termd_client;
pub mod terminal;
pub mod terminal_view;
pub mod theme;
pub use adapter as v5_adapter;
pub mod views;
pub mod wizard;

use std::path::PathBuf;

use orbit_core::OrbitError;

#[derive(Debug, Clone)]
pub struct TuiOptions {
    pub root: PathBuf,
    pub task: Option<String>,
    pub readonly: bool,
    pub popup: bool,
    pub inline: bool,
    pub ascii: bool,
    pub theme: Option<String>,
}

/// Launch the interactive Orbit TUI cockpit.
pub fn run(opts: TuiOptions) -> Result<(), OrbitError> {
    if opts.popup
        && let Some(status) = popup::try_launch_tmux_popup(&opts)?
    {
        if status {
            return Ok(());
        }
        return Err(OrbitError::invalid("tmux display-popup exited with error"));
    }
    runtime::run_app(opts)
}
