//! Platform IPC transport (Unix domain socket / Windows Named Pipe),
//! peer authorization, advisory startup/idle-exit lock, and signal helpers.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{
    EndpointLock, IpcListener, IpcStream, bind_listener, connect_stream, current_uid,
    remove_stale_endpoint, send_foreground_sigint, terminate_process_tree,
};
#[cfg(windows)]
pub use windows::{
    EndpointLock, IpcListener, IpcStream, bind_listener, connect_stream, current_uid,
    remove_stale_endpoint, send_foreground_sigint, terminate_process_tree,
};
