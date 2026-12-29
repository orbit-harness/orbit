//! Interactive guided-installation prompts (compile cleanly with or without `tui`/`daemon`).

use std::io::{self, BufRead, Write};

use orbit_core::OrbitError;
use orbit_core::bundle::{EMBEDDED_SKILLS, SUPPORTED_HARNESSES};

use crate::setup::install::*;

pub(crate) struct GuidedInstallSelection {
    pub(crate) harnesses: Vec<String>,
    pub(crate) skills: Vec<String>,
    pub(crate) enable_tui_popup: bool,
    pub(crate) enable_global_router: bool,
}

pub(crate) fn prompt_line(reader: &mut dyn BufRead, prompt: &str) -> Result<String, OrbitError> {
    let mut err = io::stderr();
    write!(err, "{prompt}")?;
    err.flush()?;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    Ok(line.trim().to_string())
}

pub(crate) fn prompt_yes_no(
    reader: &mut dyn BufRead,
    prompt: &str,
    default: bool,
) -> Result<bool, OrbitError> {
    let suffix = if default { "[Y/n]" } else { "[y/N]" };
    let raw = prompt_line(reader, &format!("{prompt} {suffix}: "))?;
    match raw.to_ascii_lowercase().as_str() {
        "" => Ok(default),
        "y" | "yes" | "1" | "true" => Ok(true),
        "n" | "no" | "0" | "false" => Ok(false),
        _ => Ok(default),
    }
}

pub(crate) fn prompt_guided_install(
    default_harnesses: &[String],
    default_skills: &[String],
    default_tui_popup: bool,
    default_global_router: bool,
) -> Result<GuidedInstallSelection, OrbitError> {
    let stdin = io::stdin();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut err = io::stderr();
    writeln!(err, "=== Orbit Guided Global Setup ===")?;
    writeln!(
        err,
        "Supported harnesses: {}",
        SUPPORTED_HARNESSES.join(", ")
    )?;
    let h_raw = prompt_line(
        &mut reader,
        &format!("1) Harnesses [{}]: ", default_harnesses.join(",")),
    )?;
    let harnesses = if h_raw.is_empty() {
        default_harnesses.to_vec()
    } else {
        normalize_harnesses(&[h_raw])?
    };

    writeln!(err, "Available skills:")?;
    for sk in EMBEDDED_SKILLS {
        writeln!(err, "  - {:<18} [{}] {}", sk.name, sk.tier, sk.summary)?;
    }
    let s_raw = prompt_line(
        &mut reader,
        &format!("2) Skills [{}]: ", default_skills.join(",")),
    )?;
    let skills = if s_raw.is_empty() {
        default_skills.to_vec()
    } else {
        normalize_skills(&[s_raw])?
    };

    let enable_tui_popup = prompt_yes_no(
        &mut reader,
        "3) Save tmux popup shortcut snippet (`orbit tui --popup`)?",
        default_tui_popup,
    )?;
    let enable_global_router = prompt_yes_no(
        &mut reader,
        "4) Install ~28-word conditional global router (active only when ORBIT.md exists)?",
        default_global_router,
    )?;
    Ok(GuidedInstallSelection {
        harnesses,
        skills,
        enable_tui_popup,
        enable_global_router,
    })
}
