//! Windows Named Pipe IPC, local-only client enforcement, advisory lock file,
//! and ConPTY signal fallbacks.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use orbit_protocol::TermdEndpoint;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::sync::Mutex;

use crate::error::TermdError;

pub fn current_uid() -> u32 {
    0
}

fn lock_path_for(endpoint: &TermdEndpoint) -> PathBuf {
    let key = match endpoint {
        TermdEndpoint::NamedPipe { name } => name.as_str(),
        TermdEndpoint::UnixSocket { path } => path.to_str().unwrap_or("termd"),
    };
    let clean: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    std::env::temp_dir().join(format!("orbit-termd-{clean}.lock"))
}

pub struct EndpointLock {
    path: PathBuf,
}

impl EndpointLock {
    pub fn acquire(endpoint: &TermdEndpoint, timeout: Duration) -> Result<Self, TermdError> {
        let path = lock_path_for(endpoint);
        let deadline = Instant::now() + timeout;
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Self { path }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = fs::metadata(&path)
                        && let Ok(modified) = meta.modified()
                        && modified.elapsed().unwrap_or_default() > Duration::from_secs(30)
                    {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(TermdError::Server(format!(
                            "timed out waiting for termd endpoint lock {}",
                            path.display()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(TermdError::Io(e)),
            }
        }
    }

    pub fn try_acquire(endpoint: &TermdEndpoint) -> Result<Option<Self>, TermdError> {
        let path = lock_path_for(endpoint);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => Ok(Some(Self { path })),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(TermdError::Io(e)),
        }
    }
}

impl Drop for EndpointLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub enum IpcStream {
    Server(NamedPipeServer),
    Client(NamedPipeClient),
}

impl AsyncRead for IpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Server(s) => Pin::new(s).poll_read(cx, buf),
            Self::Client(c) => Pin::new(c).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Server(s) => Pin::new(s).poll_write(cx, buf),
            Self::Client(c) => Pin::new(c).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Server(s) => Pin::new(s).poll_flush(cx),
            Self::Client(c) => Pin::new(c).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Server(s) => Pin::new(s).poll_shutdown(cx),
            Self::Client(c) => Pin::new(c).poll_shutdown(cx),
        }
    }
}

pub struct IpcListener {
    pipe_name: String,
    next_server: Mutex<NamedPipeServer>,
}

impl IpcListener {
    pub fn endpoint(&self) -> TermdEndpoint {
        TermdEndpoint::NamedPipe {
            name: self.pipe_name.clone(),
        }
    }

    pub async fn accept(&self) -> Result<IpcStream, TermdError> {
        let mut guard = self.next_server.lock().await;
        guard.connect().await?;
        let replacement = ServerOptions::new()
            .reject_remote_clients(true)
            .create(&self.pipe_name)?;
        let connected = std::mem::replace(&mut *guard, replacement);
        Ok(IpcStream::Server(connected))
    }

    pub fn cleanup_socket(&self) {}
}

pub fn bind_listener(endpoint: &TermdEndpoint) -> Result<IpcListener, TermdError> {
    let TermdEndpoint::NamedPipe { name } = endpoint else {
        return Err(TermdError::Server(
            "expected NamedPipe endpoint on Windows".to_string(),
        ));
    };
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(name)?;
    Ok(IpcListener {
        pipe_name: name.clone(),
        next_server: Mutex::new(server),
    })
}

pub fn remove_stale_endpoint(_endpoint: &TermdEndpoint) {}

pub async fn connect_stream(endpoint: &TermdEndpoint) -> Result<IpcStream, TermdError> {
    let TermdEndpoint::NamedPipe { name } = endpoint else {
        return Err(TermdError::Server(
            "expected NamedPipe endpoint on Windows".to_string(),
        ));
    };
    let client = ClientOptions::new().open(name)?;
    Ok(IpcStream::Client(client))
}

pub fn send_foreground_sigint(_master_fd: Option<i32>, _child_pid: Option<u32>) -> bool {
    false
}

pub fn terminate_process_tree(_child_pid: u32) {}
