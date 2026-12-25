use std::process::Command;

use orbit_core::OrbitError;

use crate::TuiOptions;

/// Parse a `tmux -V` output string such as `"tmux 3.2a"` or `"tmux 3.4"` into `(major, minor)`.
pub fn parse_tmux_version(raw: &str) -> Option<(u32, u32)> {
    let token = raw
        .split_whitespace()
        .find(|tok| tok.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let mut parts = token.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor_raw = parts.next()?;
    let digits: String = minor_raw
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let minor: u32 = digits.parse().ok()?;
    Some((major, minor))
}

pub fn supports_popup(version: (u32, u32)) -> bool {
    version.0 > 3 || (version.0 == 3 && version.1 >= 2)
}

pub fn supports_popup_title(version: (u32, u32)) -> bool {
    version.0 > 3 || (version.0 == 3 && version.1 >= 3)
}

/// If running inside `tmux >= 3.2`, spawn `tmux display-popup` running this binary
/// without `--popup`. Returns `Ok(None)` when outside `tmux` or on `tmux < 3.2` so
/// the caller can fall back cleanly to direct terminal launch.
pub fn try_launch_tmux_popup(opts: &TuiOptions) -> Result<Option<bool>, OrbitError> {
    if std::env::var_os("TMUX").is_none() {
        return Ok(None);
    }
    let ver_out = match Command::new("tmux").arg("-V").output() {
        Ok(out) if out.status.success() => out,
        _ => return Ok(None),
    };
    let ver_str = String::from_utf8_lossy(&ver_out.stdout);
    let Some(ver) = parse_tmux_version(&ver_str) else {
        return Ok(None);
    };
    if !supports_popup(ver) {
        return Ok(None);
    }

    let exe = std::env::current_exe()
        .map_err(|e| OrbitError::invalid(format!("cannot locate orbit executable: {e}")))?;
    let mut cmd = Command::new("tmux");
    cmd.args(["display-popup", "-E", "-w", "92%", "-h", "90%", "-d"])
        .arg(&opts.root);
    if supports_popup_title(ver) {
        cmd.args(["-T", "Orbit"]);
    }
    cmd.arg(&exe).arg("--root").arg(&opts.root).arg("tui");
    if let Some(ref task) = opts.task {
        cmd.arg("--task").arg(task);
    }
    if opts.readonly {
        cmd.arg("--readonly");
    }
    if opts.inline {
        cmd.arg("--inline");
    }
    if opts.ascii {
        cmd.arg("--ascii");
    }
    if let Some(ref theme) = opts.theme {
        cmd.arg("--theme").arg(theme);
    }

    let status = cmd
        .status()
        .map_err(|e| OrbitError::invalid(format!("failed to invoke tmux display-popup: {e}")))?;
    Ok(Some(status.success()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tmux_versions_and_capabilities() {
        assert_eq!(parse_tmux_version("tmux 3.2a\n"), Some((3, 2)));
        assert_eq!(parse_tmux_version("tmux 3.4"), Some((3, 4)));
        assert_eq!(parse_tmux_version("tmux next-3.5"), None);
        assert!(supports_popup((3, 2)));
        assert!(!supports_popup((3, 1)));
        assert!(!supports_popup_title((3, 2)));
        assert!(supports_popup_title((3, 3)));
    }
}
