//! Ratatui 0.30 terminal cockpit for Orbit.
//!
//! Slice 1A provides the clean compile boundary and option types;
//! Slice 1B/1C implement the interactive views, watcher, and diff engine.

use std::path::PathBuf;

use orbit_core::OrbitError;

#[derive(Debug, Clone)]
pub struct TuiOptions {
    pub root: PathBuf,
    pub task: Option<String>,
    pub readonly: bool,
    pub popup: bool,
    pub inline: bool,
}

pub fn run(opts: TuiOptions) -> Result<(), OrbitError> {
    Err(OrbitError::invalid(format!(
        "orbit-tui interactive cockpit lands in Slice 1B (root={}, readonly={}, popup={}, inline={})",
        opts.root.display(),
        opts.readonly,
        opts.popup,
        opts.inline
    )))
}
