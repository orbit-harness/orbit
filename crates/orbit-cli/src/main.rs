//! Orbit CLI entrypoint and top-level command dispatch (split from the former monolith
//! in RFC 0006 PR 3).

mod cli;
mod commands;
mod format;
mod output;
mod power;
mod search;
mod setup;
mod v5_detect;

use std::process::ExitCode;

use clap::Parser;
use orbit_core::OrbitError;

use crate::cli::{Cli, Commands};
use crate::setup::reports::print_bare_orbit_overview;

fn run(mut cli: Cli) -> Result<i32, OrbitError> {
    if let Some(t) = cli.timeout
        && !(t.is_finite() && (0.0..=30.0).contains(&t))
    {
        return Err(OrbitError::invalid(format!(
            "--timeout must be a finite number of seconds in 0..=30 (got {t})"
        )));
    }
    let Some(command) = cli.command.take() else {
        print_bare_orbit_overview(cli.root.as_deref());
        return Ok(0);
    };
    match command {
        Commands::Hook { action } => commands::hook::dispatch(&cli, action),
        command @ (Commands::Guide { .. }
        | Commands::Install { .. }
        | Commands::Init { .. }
        | Commands::Update { .. }
        | Commands::Uninstall { .. }) => setup::dispatch(&cli, command),
        command @ (Commands::Status { .. }
        | Commands::InitTask { .. }
        | Commands::Handoff { .. }
        | Commands::Decide { .. }
        | Commands::SetState { .. }
        | Commands::Claim { .. }
        | Commands::Release { .. }
        | Commands::Migrate { .. }
        | Commands::Ready { .. }
        | Commands::Exec { .. }
        | Commands::Worktree { .. }
        | Commands::Doctor { .. }) => commands::task::dispatch(&cli, command),
        command @ Commands::Slice { .. } => commands::slice::dispatch(&cli, command),
        command @ Commands::Card { .. } => commands::card::dispatch(&cli, command),
        command @ Commands::Acp { .. } => commands::acp::dispatch(&cli, command),
        command @ Commands::Transport { .. } => commands::transport::dispatch(&cli, command),
        command @ (Commands::Index { .. } | Commands::Search { .. }) => {
            commands::search::dispatch(&cli, command)
        }
        command @ (Commands::Bind { .. }
        | Commands::Unbind { .. }
        | Commands::Seats { .. }
        | Commands::Seat { .. }) => commands::seat::dispatch(&cli, command),
        command @ (Commands::Role { .. } | Commands::Notify { .. }) => {
            commands::role::dispatch(&cli, command)
        }
        command @ Commands::Watch { .. } => commands::watch::dispatch(&cli, command),
        command @ (Commands::Mode { .. } | Commands::Trust { .. } | Commands::Wake { .. }) => {
            commands::mode::dispatch(&cli, command)
        }
        command @ (Commands::Daemon { .. } | Commands::Run { .. }) => {
            commands::daemon::dispatch(&cli, command)
        }
        Commands::Termd { action } => commands::termd::dispatch(&cli, action),
        Commands::Config { action } => commands::config::dispatch(&cli, action),
        command @ Commands::Tui { .. } => commands::tui::dispatch(&cli, command),
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().collect();
    let explicit_json = output::cli_requested_json(&raw_args);
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            eprintln!("{}", output::format_cli_error(&err, explicit_json));
            let code = u8::try_from(err.code).unwrap_or(2);
            ExitCode::from(code)
        }
    }
}
