//! Unix domain socket IPC, `SO_PEERCRED`/`LOCAL_PEERCRED` peer UID verification,
//! `flock` advisory endpoint locking, and foreground `SIGINT` / process-tree termination.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use orbit_protocol::TermdEndpoint;
use tokio::net::{UnixListener, UnixStream};

use crate::error::TermdError;

const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;
const LOCK_UN: i32 = 8;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

unsafe extern "C" {
    fn getuid() -> u32;
    fn flock(fd: i32, operation: i32) -> i32;
    fn tcgetpgrp(fd: i32) -> i32;
    fn killpg(pgrp: i32, sig: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

pub type IpcStream = UnixStream;

pub fn current_uid() -> u32 {
    // SAFETY: POSIX `getuid()` has no preconditions and always succeeds.
    unsafe { getuid() }
}

fn lock_path_for(endpoint: &TermdEndpoint) -> Result<PathBuf, TermdError> {
    match endpoint {
        TermdEndpoint::UnixSocket { path } => {
            let mut os = path.as_os_str().to_os_string();
            os.push(".lock");
            Ok(PathBuf::from(os))
        }
        TermdEndpoint::NamedPipe { name } => Err(TermdError::Server(format!(
            "named pipe endpoint '{name}' is unsupported on Unix"
        ))),
    }
}

fn ensure_private_parent(path: &Path) -> Result<(), TermdError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Cross-process advisory lock coordinating `termd` startup and idle self-exit.
pub struct EndpointLock {
    file: File,
}

impl EndpointLock {
    pub fn acquire(endpoint: &TermdEndpoint, timeout: Duration) -> Result<Self, TermdError> {
        let lock_path = lock_path_for(endpoint)?;
        ensure_private_parent(&lock_path)?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: `file.as_raw_fd()` is a valid open descriptor owned by `file`.
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
            if rc == 0 {
                return Ok(Self { file });
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::WouldBlock
                && err.raw_os_error() != Some(35)
                && err.raw_os_error() != Some(11)
            {
                return Err(TermdError::Io(err));
            }
            if Instant::now() >= deadline {
                return Err(TermdError::Server(format!(
                    "timed out waiting for termd endpoint lock {}",
                    lock_path.display()
                )));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    pub fn try_acquire(endpoint: &TermdEndpoint) -> Result<Option<Self>, TermdError> {
        let lock_path = lock_path_for(endpoint)?;
        ensure_private_parent(&lock_path)?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        // SAFETY: `file.as_raw_fd()` is a valid open descriptor owned by `file`.
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc == 0 {
            Ok(Some(Self { file }))
        } else {
            Ok(None)
        }
    }
}

impl Drop for EndpointLock {
    fn drop(&mut self) {
        // SAFETY: unlocking our own open descriptor before close.
        unsafe {
            let _ = flock(self.file.as_raw_fd(), LOCK_UN);
        }
    }
}

pub struct IpcListener {
    inner: UnixListener,
    socket_path: PathBuf,
    expected_uid: u32,
}

impl IpcListener {
    pub fn endpoint(&self) -> TermdEndpoint {
        TermdEndpoint::UnixSocket {
            path: self.socket_path.clone(),
        }
    }

    pub async fn accept(&self) -> Result<IpcStream, TermdError> {
        loop {
            let (stream, _addr) = self.inner.accept().await?;
            let cred = stream.peer_cred()?;
            if cred.uid() != self.expected_uid {
                // Reject foreign UID before reading or writing any protocol bytes.
                drop(stream);
                continue;
            }
            return Ok(stream);
        }
    }

    pub fn cleanup_socket(&self) {
        let _ = fs::remove_file(&self.socket_path);
    }
}

pub fn bind_listener(endpoint: &TermdEndpoint) -> Result<IpcListener, TermdError> {
    let TermdEndpoint::UnixSocket { path } = endpoint else {
        return Err(TermdError::Server(
            "expected UnixSocket endpoint on Unix".to_string(),
        ));
    };
    ensure_private_parent(path)?;
    if path.exists() {
        // Refuse to clobber a live server listening on the same socket.
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(_) => {
                return Err(TermdError::Server(format!(
                    "termd is already listening on {}",
                    path.display()
                )));
            }
            Err(_) => {
                let _ = fs::remove_file(path);
            }
        }
    }
    let inner = UnixListener::bind(path)?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(IpcListener {
        inner,
        socket_path: path.clone(),
        expected_uid: current_uid(),
    })
}

pub fn remove_stale_endpoint(endpoint: &TermdEndpoint) {
    if let TermdEndpoint::UnixSocket { path } = endpoint {
        let _ = fs::remove_file(path);
    }
}

pub async fn connect_stream(endpoint: &TermdEndpoint) -> Result<IpcStream, TermdError> {
    let TermdEndpoint::UnixSocket { path } = endpoint else {
        return Err(TermdError::Server(
            "expected UnixSocket endpoint on Unix".to_string(),
        ));
    };
    let stream = UnixStream::connect(path).await?;
    Ok(stream)
}

/// Fallback Unix `SIGINT` to the PTY foreground process group when an in-band `0x03`
/// write cannot drain past a blocked PTY buffer within 250 ms.
pub fn send_foreground_sigint(master_fd: Option<i32>, child_pid: Option<u32>) -> bool {
    if let Some(fd) = master_fd {
        // SAFETY: `tcgetpgrp` is safe on a valid PTY master fd and returns -1 on error.
        let pgid = unsafe { tcgetpgrp(fd) };
        if pgid > 0 {
            // SAFETY: signaling the foreground process group of our owned PTY.
            if unsafe { killpg(pgid, SIGINT) } == 0 {
                return true;
            }
        }
    }
    if let Some(pid) = child_pid
        && pid > 0
        && let Ok(pid_i32) = i32::try_from(pid)
    {
        // SAFETY: signaling the child process group created by `openpty`/setsid.
        if unsafe { kill(-pid_i32, SIGINT) } == 0 {
            return true;
        }
        // SAFETY: fallback to signaling the root child PID directly.
        if unsafe { kill(pid_i32, SIGINT) } == 0 {
            return true;
        }
    }
    false
}

/// Terminate the PTY session's process group cleanly (`SIGTERM` then `SIGKILL` fallback).
pub fn terminate_process_tree(child_pid: u32) {
    if child_pid == 0 {
        return;
    }
    let Ok(pid_i32) = i32::try_from(child_pid) else {
        return;
    };
    // SAFETY: signaling the session process group and root PID we spawned.
    unsafe {
        let _ = kill(-pid_i32, SIGTERM);
        let _ = kill(pid_i32, SIGTERM);
    }
    std::thread::sleep(Duration::from_millis(50));
    // SAFETY: ensure no orphan children linger if `SIGTERM` was ignored.
    unsafe {
        if kill(pid_i32, 0) == 0 {
            let _ = kill(-pid_i32, SIGKILL);
            let _ = kill(pid_i32, SIGKILL);
        }
    }
}
