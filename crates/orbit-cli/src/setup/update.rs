//! SHA-256 verified self-update engine and online staging (moved from `orbit-core::install`
//! into `orbit-cli` in RFC 0006 PR 3).

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

use orbit_core::OrbitError;
use orbit_core::bundle::skills_for_profile;
use orbit_core::common::sha256_hex;
use orbit_core::install::{GlobalSettingsV5, OrbitGlobalPaths};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::setup::install::*;

pub fn verify_sha256sums(
    checksums_text: &str,
    filename: &str,
    file_bytes: &[u8],
) -> Result<String, OrbitError> {
    let expected = checksums_text
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let mut parts = trimmed.split_whitespace();
            let hash = parts.next()?.to_ascii_lowercase();
            let name = parts.next()?.trim_start_matches('*');
            Some((hash, name.to_string()))
        })
        .find(|(_, name)| name == filename || name.ends_with(&format!("/{filename}")))
        .map(|(h, _)| h);

    let Some(expected_hash) = expected else {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("checksum_missing"));
        details.insert("filename".to_string(), json!(filename));
        return Err(OrbitError::conflict(format!(
            "SHA256SUMS does not contain an entry for '{filename}'; refusing unverified update"
        ))
        .with_details(details));
    };

    let actual_hash = sha256_hex(file_bytes);
    if actual_hash != expected_hash {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("checksum_mismatch"));
        details.insert("filename".to_string(), json!(filename));
        details.insert("expected".to_string(), json!(expected_hash));
        details.insert("actual".to_string(), json!(actual_hash));
        return Err(OrbitError::conflict(format!(
            "SHA-256 checksum mismatch for '{filename}' (expected {expected_hash}, got {actual_hash}); aborting update"
        ))
        .with_details(details));
    }

    Ok(actual_hash)
}

/// Extract only `CHANGELOG.md` release sections strictly newer than `since_version`.
pub fn extract_changelog_delta(changelog: &str, since_version: &str) -> String {
    let needle = since_version.trim().trim_start_matches('v');
    let mut out = Vec::new();
    let mut started = false;
    for line in changelog.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let heading_ver = rest
                .trim()
                .trim_start_matches('[')
                .split([']', ' '])
                .next()
                .unwrap_or("")
                .trim_start_matches('v');
            if !needle.is_empty() && heading_ver == needle {
                break;
            }
            started = true;
        }
        if started {
            out.push(line);
        }
    }
    out.join("\n").trim().to_string()
}

#[derive(Debug, Clone)]
pub struct UpdateGlobalRequest {
    pub source_dir: PathBuf,
    pub checksums_path: Option<PathBuf>,
    pub changelog_path: Option<PathBuf>,
    pub bin_dir: Option<PathBuf>,
    pub binary_name: String,
    pub target_version: String,
    pub apply: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGlobalReport {
    pub applied: bool,
    pub previous_version: String,
    pub target_version: String,
    pub verified_sha256: String,
    pub binary_path: String,
    pub refreshed_skills: Vec<String>,
    pub changelog_delta: String,
}

pub fn update_global(req: UpdateGlobalRequest) -> Result<UpdateGlobalReport, OrbitError> {
    let paths = OrbitGlobalPaths::resolve(req.bin_dir.as_deref());
    let prev_settings: Option<GlobalSettingsV5> = fs::read(&paths.settings_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let previous_version = prev_settings
        .as_ref()
        .map(|s| s.orbit_version.clone())
        .unwrap_or_else(|| "0.0.0".to_string());

    let candidate_bin = req.source_dir.join(&req.binary_name);
    if !candidate_bin.is_file() {
        return Err(OrbitError::invalid(format!(
            "update binary '{}' not found in {}",
            req.binary_name,
            req.source_dir.display()
        )));
    }
    let checksums_path = req
        .checksums_path
        .unwrap_or_else(|| req.source_dir.join("SHA256SUMS"));
    let checksums_text = fs::read_to_string(&checksums_path).map_err(|e| {
        OrbitError::invalid(format!(
            "failed to read SHA256SUMS at {}: {e}",
            checksums_path.display()
        ))
    })?;
    let bin_bytes = fs::read(&candidate_bin)?;
    let verified_sha256 = verify_sha256sums(&checksums_text, &req.binary_name, &bin_bytes)?;

    let changelog_path = req
        .changelog_path
        .unwrap_or_else(|| req.source_dir.join("CHANGELOG.md"));
    let changelog_delta = if changelog_path.is_file() {
        let raw = fs::read_to_string(&changelog_path).unwrap_or_default();
        extract_changelog_delta(&raw, &previous_version)
    } else {
        String::new()
    };

    let harnesses = prev_settings
        .as_ref()
        .map(|s| s.harnesses.clone())
        .unwrap_or_else(|| detect_harnesses(&paths.home_dir));
    let skills = prev_settings
        .as_ref()
        .map(|s| migrate_saved_skills(&s.skills))
        .unwrap_or_else(|| skills_for_profile("core"));
    let enable_tui_popup = prev_settings.as_ref().is_some_and(|s| s.enable_tui_popup);
    let enable_global_router = prev_settings
        .as_ref()
        .is_some_and(|s| s.enable_global_router);
    let prev_lang = prev_settings.and_then(|s| s.language);

    let install_report = install_global(InstallGlobalRequest {
        binary_source: Some(candidate_bin),
        bin_dir: req.bin_dir,
        harnesses,
        skills: skills.clone(),
        enable_tui_popup,
        enable_global_router,
        save_acp_harnesses: false,
        language: prev_lang,
        default_transport: None,
        orbit_version: req.target_version.clone(),
        dry_run: !req.apply,
    })?;

    Ok(UpdateGlobalReport {
        applied: req.apply,
        previous_version,
        target_version: req.target_version,
        verified_sha256,
        binary_path: install_report.binary_path,
        refreshed_skills: skills,
        changelog_delta,
    })
}

pub(crate) struct CliSpinner {
    stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl CliSpinner {
    pub(crate) fn start(enabled: bool, message: &str) -> Self {
        let interactive = enabled
            && io::stderr().is_terminal()
            && std::env::var_os("NO_COLOR").is_none()
            && std::env::var("TERM").ok().as_deref() != Some("dumb");
        if !interactive {
            return Self {
                stop: None,
                handle: None,
            };
        }
        let ascii = matches!(
            std::env::var("ORBIT_ASCII").ok().as_deref(),
            Some("1" | "true" | "yes")
        );
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_clone = std::sync::Arc::clone(&stop);
        let msg = message.to_string();
        let handle = std::thread::spawn(move || {
            let frames: &[&str] = if ascii {
                &["-", "\\", "|", "/"]
            } else {
                &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
            };
            let mut idx = 0usize;
            while !stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                let mut err = io::stderr();
                let _ = write!(err, "\r\x1b[2K\x1b[36m{}\x1b[0m {}", frames[idx], msg);
                let _ = err.flush();
                idx = (idx + 1) % frames.len();
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            let mut err = io::stderr();
            let _ = write!(err, "\r\x1b[2K");
            let _ = err.flush();
        });
        Self {
            stop: Some(stop),
            handle: Some(handle),
        }
    }

    pub(crate) fn clear(mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CliSpinner {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) struct OnlineUpdateStaging {
    pub(crate) root: PathBuf,
    pub(crate) dir: PathBuf,
}

impl Drop for OnlineUpdateStaging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub(crate) fn current_release_target() -> Result<String, OrbitError> {
    if let Ok(over) = std::env::var("ORBIT_TARGET")
        && !over.trim().is_empty()
    {
        return Ok(over.trim().to_string());
    }
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => {
            return Err(OrbitError::invalid(format!(
                "unsupported platform {os}/{arch} for online self-update; pass --source-dir"
            )));
        }
    };
    Ok(target.to_string())
}

pub(crate) fn resolve_latest_release_tag(repo: &str) -> Result<String, OrbitError> {
    // 1. Prefer rate-limit-free GitHub /releases/latest HTTP redirect.
    let redirect = std::process::Command::new("curl")
        .args([
            "-fsSLI",
            "-o",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "-w",
            "%{url_effective}",
            &format!("https://github.com/{repo}/releases/latest"),
        ])
        .output();
    if let Ok(out) = redirect
        && out.status.success()
    {
        let url = String::from_utf8_lossy(&out.stdout);
        if let Some(tag) = url.trim().rsplit("/releases/tag/").next()
            && url.contains("/releases/tag/")
            && !tag.is_empty()
        {
            return Ok(tag.trim().to_string());
        }
    }

    // 2. Fallback to GitHub REST API.
    let api = std::process::Command::new("curl")
        .args([
            "-fsSL",
            &format!("https://api.github.com/repos/{repo}/releases/latest"),
        ])
        .output()
        .map_err(|e| OrbitError::invalid(format!("curl failed resolving latest release: {e}")))?;
    if api.status.success()
        && let Ok(val) = serde_json::from_slice::<Value>(&api.stdout)
        && let Some(tag) = val.get("tag_name").and_then(Value::as_str)
        && !tag.trim().is_empty()
    {
        return Ok(tag.trim().to_string());
    }
    Err(OrbitError::invalid(format!(
        "could not resolve latest release tag for {repo}; pass --version <tag> or --source-dir <dir>"
    )))
}

pub(crate) fn resolve_online_target_tag(
    repo: &str,
    requested_version: &str,
) -> Result<String, OrbitError> {
    if requested_version.eq_ignore_ascii_case("latest") {
        resolve_latest_release_tag(repo)
    } else if requested_version.starts_with('v') {
        Ok(requested_version.to_string())
    } else {
        Ok(format!("v{requested_version}"))
    }
}

pub(crate) fn fetch_online_update_staging(
    repo: &str,
    tag: &str,
    bin_name: &str,
) -> Result<OnlineUpdateStaging, OrbitError> {
    let target = current_release_target()?;
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    let asset = format!("orbit-{tag}-{target}.{ext}");
    let base_url = format!("https://github.com/{repo}/releases/download/{tag}");
    let archive_url = format!("{base_url}/{asset}");
    let sums_url = format!("{base_url}/SHA256SUMS");
    let changelog_url = format!("{base_url}/CHANGELOG.md");

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("orbit-update-{}-{nanos}", std::process::id()));
    let extract_dir = root.join("staged");
    fs::create_dir_all(&extract_dir)?;
    let archive_local = root.join(&asset);
    let sums_local = root.join("SHA256SUMS");

    let dl_archive = std::process::Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&archive_local)
        .arg(&archive_url)
        .output()
        .map_err(|e| OrbitError::invalid(format!("failed to invoke curl: {e}")))?;
    if !dl_archive.status.success() {
        let _ = fs::remove_dir_all(&root);
        return Err(OrbitError::invalid(format!(
            "failed to download release archive {archive_url}: {}",
            String::from_utf8_lossy(&dl_archive.stderr).trim()
        )));
    }
    let dl_sums = std::process::Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&sums_local)
        .arg(&sums_url)
        .output()
        .map_err(|e| OrbitError::invalid(format!("failed to invoke curl: {e}")))?;
    if !dl_sums.status.success() {
        let _ = fs::remove_dir_all(&root);
        return Err(OrbitError::invalid(format!(
            "failed to download SHA256SUMS from {sums_url}: {}",
            String::from_utf8_lossy(&dl_sums.stderr).trim()
        )));
    }

    // Fail-closed archive SHA-256 verification BEFORE extraction (exit 3 on mismatch).
    let sums_text = fs::read_to_string(&sums_local)?;
    let archive_bytes = fs::read(&archive_local)?;
    if let Err(err) = verify_sha256sums(&sums_text, &asset, &archive_bytes) {
        let _ = fs::remove_dir_all(&root);
        return Err(err);
    }

    // Extract archive into staged dir.
    let extract_ok = if ext == "zip" {
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                    archive_local.display(),
                    extract_dir.display()
                ),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        std::process::Command::new("tar")
            .arg("-xzf")
            .arg(&archive_local)
            .arg("-C")
            .arg(&extract_dir)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !extract_ok {
        let _ = fs::remove_dir_all(&root);
        return Err(OrbitError::invalid(format!(
            "failed to extract downloaded release archive {asset}"
        )));
    }

    let extracted_bin = extract_dir.join(bin_name);
    if !extracted_bin.is_file() {
        let _ = fs::remove_dir_all(&root);
        return Err(OrbitError::invalid(format!(
            "downloaded archive {asset} did not contain '{bin_name}'"
        )));
    }
    let bin_bytes = fs::read(&extracted_bin)?;
    let bin_sha = orbit_core::v4::reader::sha256_hex(&bin_bytes);
    fs::write(
        extract_dir.join("SHA256SUMS"),
        format!("{bin_sha}  {bin_name}\n"),
    )?;

    // Best-effort CHANGELOG.md download for delta display.
    let changelog_local = extract_dir.join("CHANGELOG.md");
    let _ = std::process::Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&changelog_local)
        .arg(&changelog_url)
        .status();

    Ok(OnlineUpdateStaging {
        root,
        dir: extract_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_verification_and_changelog_delta() {
        let data = b"fake-orbit-binary-v0.3.1";
        let hash = sha256_hex(data);
        let sums = format!("{hash}  orbit\n");
        assert_eq!(verify_sha256sums(&sums, "orbit", data).unwrap(), hash);
        let bad = verify_sha256sums(&sums, "orbit", b"tampered").unwrap_err();
        assert_eq!(bad.code, 3);
        assert_eq!(
            bad.details.get("code").and_then(|v| v.as_str()),
            Some("checksum_mismatch")
        );

        let log = "# Changelog\n\n## [0.3.1] - 2026-12-25\n- Added feature X\n\n## [0.3.0] - 2026-12-24\n- Initial v0.3\n";
        let delta = extract_changelog_delta(log, "0.3.0");
        assert!(delta.contains("0.3.1"));
        assert!(delta.contains("Added feature X"));
        assert!(!delta.contains("Initial v0.3"));
    }
}
