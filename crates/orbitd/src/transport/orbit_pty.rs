//! Tier 2B: Persistent `portable-pty` session wrapper (`PtySession`) & `OrbitPtyTransport`.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orbit_core::OrbitError;
use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::json;

use crate::transport::osc::{OscPromptState, has_unsent_draft, parse_osc_prompt_state};
use crate::transport::{
    BoxFuture, DeliveryReceipt, DeliveryStatus, TransportConfig, WakeContext, WakeTransport,
    WatchTarget, parse_cmd_handle,
};

/// Persistent `portable-pty` session wrapper (strictly in `crates/orbitd`) tracking
/// `OSC 7501`/`7577` telemetry and `draft_wait` safety before wake injection.
pub struct PtySession {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    transcript: Arc<Mutex<String>>,
    _reader_thread: std::thread::JoinHandle<()>,
}

impl PtySession {
    pub fn spawn(program: &str, args: &[String], cwd: &Path) -> Result<Self, OrbitError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| OrbitError::invalid(format!("openpty failed: {e}")))?;

        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(cwd);
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| OrbitError::invalid(format!("pty spawn '{program}' failed: {e}")))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| OrbitError::invalid(format!("pty clone reader failed: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| OrbitError::invalid(format!("pty take writer failed: {e}")))?;
        let transcript = Arc::new(Mutex::new(String::new()));
        let transcript_bg = Arc::clone(&transcript);

        let reader_thread = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        if let Ok(mut guard) = transcript_bg.lock() {
                            guard.push_str(&chunk);
                        }
                    }
                }
            }
        });

        Ok(Self {
            child,
            writer,
            transcript,
            _reader_thread: reader_thread,
        })
    }

    pub fn transcript(&self) -> String {
        self.transcript
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn prompt_state(&self) -> OscPromptState {
        parse_osc_prompt_state(&self.transcript())
    }

    pub fn wait_for_output(&self, needle: &str, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if self.transcript().contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        self.transcript().contains(needle)
    }

    pub fn write_raw(&mut self, bytes: &[u8]) -> Result<(), OrbitError> {
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }

    /// Injects wake prompt ONLY when `OSC 7501`/`7577` and visible prompt line confirm
    /// there is no unsent human draft (`draft_wait`). Returns `Ok(false)` when deferred!
    pub fn try_inject_wake(&mut self, prompt_text: &str) -> Result<bool, OrbitError> {
        let text = self.transcript();
        let osc = parse_osc_prompt_state(&text);
        if osc.draft_non_empty || osc.is_busy_or_blocked() || has_unsent_draft(&text) {
            return Ok(false);
        }
        let line = format!("{prompt_text}\r");
        self.writer.write_all(line.as_bytes())?;
        self.writer.flush()?;
        Ok(true)
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }

    pub fn wait_exit(&mut self) -> Result<i32, OrbitError> {
        let status = self
            .child
            .wait()
            .map_err(|e| OrbitError::invalid(format!("pty wait failed: {e}")))?;
        std::thread::sleep(Duration::from_millis(25));
        Ok(i32::try_from(status.exit_code()).unwrap_or(1))
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Tier 2B: `portable-pty` wake transport (`orbit_pty`) enforcing `OSC 7501`/`7577` + `draft_wait`.
pub struct OrbitPtyTransport;

impl WakeTransport for OrbitPtyTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::OrbitPty
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            let Some(argv) = ctx.session.handle.as_deref().and_then(parse_cmd_handle) else {
                return DeliveryReceipt {
                    transport: TransportKind::OrbitPty,
                    status: DeliveryStatus::FailedClosed {
                        reason: "orbit_pty_unconfigured".to_string(),
                        detail: "orbit_pty seat has no cmd:<...> handle".to_string(),
                    },
                    detail: "missing orbit_pty handle".to_string(),
                    response_payload: None,
                };
            };

            let root = ctx.root.clone();
            let prompt = ctx.prompt_text.clone();
            let timeout = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 20.0));
            let res = tokio::task::spawn_blocking(move || {
                let mut pty = PtySession::spawn(&argv[0], &argv[1..], &root)?;
                let deadline = Instant::now() + Duration::from_millis(600);
                while Instant::now() < deadline {
                    let osc = pty.prompt_state();
                    if osc.last_osc_code.is_some() || !pty.transcript().trim().is_empty() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                let osc_before = pty.prompt_state();
                if !pty.try_inject_wake(&prompt)? {
                    pty.kill();
                    return Ok::<DeliveryReceipt, OrbitError>(DeliveryReceipt {
                        transport: TransportKind::OrbitPty,
                        status: DeliveryStatus::DraftWaitDeferred,
                        detail: "draft_wait deferred PTY wake injection (unsent draft or busy)"
                            .to_string(),
                        response_payload: Some(json!({ "osc": osc_before })),
                    });
                }
                let acked = pty.wait_for_output("ORBIT_WAKE_ACK", timeout);
                let transcript = pty.transcript();
                pty.kill();
                Ok(DeliveryReceipt {
                    transport: TransportKind::OrbitPty,
                    status: DeliveryStatus::Delivered,
                    detail: if acked {
                        "orbit_pty verified clean draft_wait and observed ORBIT_WAKE_ACK"
                            .to_string()
                    } else {
                        "orbit_pty verified clean draft_wait and injected wake prompt".to_string()
                    },
                    response_payload: Some(json!({
                        "acked": acked,
                        "osc": osc_before,
                        "transcript_len": transcript.len(),
                    })),
                })
            })
            .await;

            match res {
                Ok(Ok(receipt)) => receipt,
                Ok(Err(e)) => DeliveryReceipt {
                    transport: TransportKind::OrbitPty,
                    status: DeliveryStatus::TransportError(e.message),
                    detail: "orbit_pty error".to_string(),
                    response_payload: None,
                },
                Err(e) => DeliveryReceipt {
                    transport: TransportKind::OrbitPty,
                    status: DeliveryStatus::TransportError(format!("pty task join error: {e}")),
                    detail: "pty join error".to_string(),
                    response_payload: None,
                },
            }
        })
    }

    fn watch_target(&self, _seat: &SessionRecord, _cfg: &TransportConfig) -> WatchTarget {
        WatchTarget::NotSupported {
            reason: "Legacy in-process orbit_pty seat — use tmux_pane or future native_termd for live multi-window watching".to_string(),
        }
    }
}
