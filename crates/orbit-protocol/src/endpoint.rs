//! Pure, side-effect-free `termd` IPC endpoint resolution shared by `orbit-termd`,
//! `orbitd`, `orbit-tui`, and `orbit-cli` (RFC 0004 §3.1, RFC 0008 §5.1).

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Hard kernel `sockaddr_un.sun_path` byte limits (excluding trailing NUL byte).
pub const MACOS_UNIX_SOCKET_MAX_BYTES: usize = 103;
pub const LINUX_UNIX_SOCKET_MAX_BYTES: usize = 107;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointPlatform {
    Linux,
    MacOs,
    Windows,
}

impl EndpointPlatform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    pub fn max_unix_socket_bytes(self) -> Option<usize> {
        match self {
            Self::MacOs => Some(MACOS_UNIX_SOCKET_MAX_BYTES),
            Self::Linux => Some(LINUX_UNIX_SOCKET_MAX_BYTES),
            Self::Windows => None,
        }
    }
}

/// Pure environment/settings snapshot passed into [`resolve_termd_endpoint`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EndpointEnv {
    pub orbit_termd_socket: Option<String>,
    /// Value of `transport.backends.native_termd.socket` from **global** settings only.
    pub settings_socket: Option<String>,
    pub xdg_runtime_dir: Option<String>,
    pub orbit_home: Option<String>,
    pub home: Option<String>,
    pub tmpdir: Option<String>,
    /// Current user numeric UID on Unix (used for short fallback when `sun_path` overflows).
    pub uid: Option<u32>,
    /// Current user SID or sanitized username on Windows for per-user Named Pipe naming.
    pub windows_user_id: Option<String>,
}

impl EndpointEnv {
    /// Capture current process environment variables alongside an optional global settings override.
    pub fn from_process(settings_socket: Option<String>) -> Self {
        let env_non_empty = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Self {
            orbit_termd_socket: env_non_empty("ORBIT_TERMD_SOCKET"),
            settings_socket: settings_socket
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            xdg_runtime_dir: env_non_empty("XDG_RUNTIME_DIR"),
            orbit_home: env_non_empty("ORBIT_HOME"),
            home: env_non_empty("HOME").or_else(|| env_non_empty("USERPROFILE")),
            tmpdir: env_non_empty("TMPDIR"),
            uid: current_unix_uid(),
            windows_user_id: env_non_empty("ORBIT_WINDOWS_USER_SID")
                .or_else(|| env_non_empty("USERNAME")),
        }
    }
}

fn current_unix_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn getuid() -> u32;
        }
        // SAFETY: POSIX `getuid()` has no preconditions and always succeeds.
        Some(unsafe { getuid() })
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TermdEndpoint {
    UnixSocket { path: PathBuf },
    NamedPipe { name: String },
}

impl TermdEndpoint {
    /// Canonical URI representation used in `WatchTarget::NativeProtocolEndpoint`.
    pub fn to_uri(&self) -> String {
        match self {
            Self::UnixSocket { path } => format!("unix://{}", path.display()),
            Self::NamedPipe { name } => {
                if name.starts_with("pipe://") {
                    name.clone()
                } else {
                    format!("pipe://{name}")
                }
            }
        }
    }

    pub fn display_path(&self) -> String {
        match self {
            Self::UnixSocket { path } => path.display().to_string(),
            Self::NamedPipe { name } => name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointError {
    PathTooLong {
        path: String,
        len: usize,
        max: usize,
    },
    MissingHomeOrRuntimeDir,
    InvalidEndpoint(String),
}

impl fmt::Display for EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PathTooLong { path, len, max } => write!(
                f,
                "termd Unix socket path '{path}' exceeds platform sun_path limit ({len} > {max} bytes)"
            ),
            Self::MissingHomeOrRuntimeDir => write!(
                f,
                "unable to resolve default termd endpoint: neither runtime dir nor home dir is set"
            ),
            Self::InvalidEndpoint(msg) => write!(f, "invalid termd endpoint: {msg}"),
        }
    }
}

impl std::error::Error for EndpointError {}

fn sanitize_windows_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if cleaned.is_empty() {
        "user".to_string()
    } else {
        cleaned
    }
}

fn validate_unix_len(platform: EndpointPlatform, path: &Path) -> Result<(), EndpointError> {
    if let Some(max) = platform.max_unix_socket_bytes() {
        let s = path.to_string_lossy();
        let len = s.len();
        if len > max {
            return Err(EndpointError::PathTooLong {
                path: s.into_owned(),
                len,
                max,
            });
        }
    }
    Ok(())
}

fn short_unix_fallback(env: &EndpointEnv) -> PathBuf {
    let suffix = env
        .uid
        .map_or_else(|| "orbit".to_string(), |u| format!("orbit-{u}"));
    PathBuf::from("/tmp").join(suffix).join("termd.sock")
}

/// Resolve the canonical `termd` IPC endpoint with strict priority:
/// 1. `ORBIT_TERMD_SOCKET` (fails closed if Unix path exceeds `sun_path` limit)
/// 2. Global `transport.backends.native_termd.socket` (fails closed on overflow)
/// 3. Platform default (falling back to `/tmp/orbit-<uid>/termd.sock` if default Unix path overflows `sun_path`).
pub fn resolve_termd_endpoint(
    platform: EndpointPlatform,
    env: &EndpointEnv,
) -> Result<TermdEndpoint, EndpointError> {
    let explicit = env
        .orbit_termd_socket
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            env.settings_socket
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    if let Some(raw) = explicit {
        return match platform {
            EndpointPlatform::Windows => {
                let name = raw.strip_prefix("pipe://").unwrap_or(raw).trim();
                if name.is_empty() {
                    return Err(EndpointError::InvalidEndpoint(
                        "empty named pipe endpoint".to_string(),
                    ));
                }
                Ok(TermdEndpoint::NamedPipe {
                    name: name.to_string(),
                })
            }
            EndpointPlatform::Linux | EndpointPlatform::MacOs => {
                let stripped = raw.strip_prefix("unix://").unwrap_or(raw).trim();
                if stripped.is_empty() {
                    return Err(EndpointError::InvalidEndpoint(
                        "empty unix socket endpoint".to_string(),
                    ));
                }
                let path = PathBuf::from(stripped);
                validate_unix_len(platform, &path)?;
                Ok(TermdEndpoint::UnixSocket { path })
            }
        };
    }

    match platform {
        EndpointPlatform::Windows => {
            let user_id = env
                .windows_user_id
                .as_deref()
                .map(sanitize_windows_id)
                .unwrap_or_else(|| "user".to_string());
            Ok(TermdEndpoint::NamedPipe {
                name: format!(r"\\.\pipe\orbit-termd-{user_id}"),
            })
        }
        EndpointPlatform::MacOs => {
            let base = env
                .orbit_home
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| env.home.as_deref().filter(|s| !s.trim().is_empty()))
                .ok_or(EndpointError::MissingHomeOrRuntimeDir)?;
            let preferred = PathBuf::from(base)
                .join("Library")
                .join("Application Support")
                .join("orbit")
                .join("termd.sock");
            if validate_unix_len(platform, &preferred).is_ok() {
                Ok(TermdEndpoint::UnixSocket { path: preferred })
            } else {
                let fallback = short_unix_fallback(env);
                validate_unix_len(platform, &fallback)?;
                Ok(TermdEndpoint::UnixSocket { path: fallback })
            }
        }
        EndpointPlatform::Linux => {
            let preferred = if let Some(xdg) = env
                .xdg_runtime_dir
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                PathBuf::from(xdg).join("orbit").join("termd.sock")
            } else if let Some(base) = env
                .orbit_home
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| env.home.as_deref().filter(|s| !s.trim().is_empty()))
            {
                PathBuf::from(base)
                    .join(".cache")
                    .join("orbit")
                    .join("run")
                    .join("termd.sock")
            } else {
                return Err(EndpointError::MissingHomeOrRuntimeDir);
            };
            if validate_unix_len(platform, &preferred).is_ok() {
                Ok(TermdEndpoint::UnixSocket { path: preferred })
            } else {
                let fallback = short_unix_fallback(env);
                validate_unix_len(platform, &fallback)?;
                Ok(TermdEndpoint::UnixSocket { path: fallback })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_priority_and_platform_defaults() {
        let env = EndpointEnv {
            orbit_termd_socket: Some("/tmp/override.sock".into()),
            settings_socket: Some("/tmp/settings.sock".into()),
            home: Some("/Users/alice".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_termd_endpoint(EndpointPlatform::MacOs, &env).unwrap(),
            TermdEndpoint::UnixSocket {
                path: PathBuf::from("/tmp/override.sock")
            }
        );

        let mac_default = resolve_termd_endpoint(
            EndpointPlatform::MacOs,
            &EndpointEnv {
                home: Some("/Users/alice".into()),
                uid: Some(501),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            mac_default,
            TermdEndpoint::UnixSocket {
                path: PathBuf::from("/Users/alice/Library/Application Support/orbit/termd.sock")
            }
        );

        let win_default = resolve_termd_endpoint(
            EndpointPlatform::Windows,
            &EndpointEnv {
                windows_user_id: Some("S-1-5-21-123".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            win_default,
            TermdEndpoint::NamedPipe {
                name: r"\\.\pipe\orbit-termd-S-1-5-21-123".to_string()
            }
        );
    }

    #[test]
    fn unix_sun_len_overflow_fails_closed_for_explicit_and_falls_back_for_default() {
        let long_home = format!("/Users/{}", "a".repeat(80));
        let default_res = resolve_termd_endpoint(
            EndpointPlatform::MacOs,
            &EndpointEnv {
                home: Some(long_home.clone()),
                uid: Some(501),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            default_res,
            TermdEndpoint::UnixSocket {
                path: PathBuf::from("/tmp/orbit-501/termd.sock")
            }
        );

        let explicit_res = resolve_termd_endpoint(
            EndpointPlatform::MacOs,
            &EndpointEnv {
                orbit_termd_socket: Some(format!("/Users/{}/termd.sock", "a".repeat(95))),
                ..Default::default()
            },
        );
        assert!(matches!(
            explicit_res,
            Err(EndpointError::PathTooLong { .. })
        ));
    }
}
