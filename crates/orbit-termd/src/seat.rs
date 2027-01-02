//! Per-seat `SeatActor` owning PTY lifecycle, `AlacrittyVtEngine`, `SessionArbitrator`,
//! `OscFactScanner`, non-blocking `PtyWriterHandle`, 50 ms resize coalescing, and the
//! two-phase `AutoInputTxn` state machine.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orbit_protocol::{
    AutoInputContext, ClientRole, ClientSlotKey, EVENT_CREDIT_NEEDED, EVENT_FACTS_CHANGED,
    EVENT_LEADER_CHANGED, EVENT_SESSION_EXITED, ExternalSeatStatus, Frame,
    INITIAL_REPAINT_BURST_CAP_BYTES, InjectWakeStatus, MAX_FRAME_PAYLOAD, OpOutcome,
    OutputDelivery, ProtocolError, ReserveAutoInputDecision, ResizeDecision, ResizePayload,
    ResyncPayload, RpcNotification, SessionArbitrator, SessionAttachParams, SessionAttachResult,
    SessionCreateParams, SessionCreateResult, SessionGetOpResultResult, SessionInjectWakeParams,
    SessionInjectWakeResult, SessionReadScreenParams, SessionReadScreenResult, SessionSummary,
    SizeControlPayload, SnapshotMode, TermLiveness, WireColor, WireHistoryRow, WireStyledSpan,
    WireTermModes, has_interactive_modal_prompt, has_tui_busy_indicator,
    has_unsent_draft_for_harness,
};
use orbit_vt::{
    AlacrittyVtEngine, Color as VtColor, DEFAULT_SCROLLBACK_LIMIT, TermModes, VtEngine,
};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::error::TermdError;
use crate::facts::OscFactScanner;
use crate::platform;
use crate::writer::{PtyWriterHandle, WriteJobKind, WriteOutcome};

const DEFAULT_RESIZE_COALESCE_MS: u64 = 50;
const DEFAULT_PENDING_ENTER_SETTLE_MS: u64 = 150;
const DEFAULT_AUTO_WRITE_TIMEOUT_MS: u64 = 2_000;
const DEFAULT_CTRL_C_SIGINT_FALLBACK_MS: u64 = 250;
const PTY_READ_BUF_BYTES: usize = 16_384;
const SEAT_CMD_CHANNEL_CAP: usize = 256;

/// Outer multiplexer env vars stripped from every spawned PTY so agent hooks inside `termd`
/// never collide with or leak into an enclosing `tmux`/`rex`/`herdr` session.
const STRIPPED_OUTER_MUX_ENVS: &[&str] = &[
    "TMUX",
    "TMUX_PANE",
    "REX_BLOCK",
    "HERDR_PANE_ID",
    "HERDR_SESSION",
];

#[derive(Debug, Clone)]
pub struct SeatRuntimeConfig {
    pub resize_coalesce: Duration,
    pub pending_enter_settle: Duration,
    pub auto_write_timeout: Duration,
    pub ctrl_c_sigint_fallback: Duration,
    pub scrollback_limit: usize,
}

impl Default for SeatRuntimeConfig {
    fn default() -> Self {
        let env_ms = |key: &str, default: u64, min: u64, max: u64| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(default)
                .clamp(min, max)
        };
        Self {
            resize_coalesce: Duration::from_millis(env_ms(
                "ORBIT_TERMD_RESIZE_COALESCE_MS",
                DEFAULT_RESIZE_COALESCE_MS,
                5,
                500,
            )),
            pending_enter_settle: Duration::from_millis(env_ms(
                "ORBIT_TERMD_SETTLE_MS",
                DEFAULT_PENDING_ENTER_SETTLE_MS,
                10,
                5_000,
            )),
            auto_write_timeout: Duration::from_millis(env_ms(
                "ORBIT_TERMD_WRITE_TIMEOUT_MS",
                DEFAULT_AUTO_WRITE_TIMEOUT_MS,
                50,
                30_000,
            )),
            ctrl_c_sigint_fallback: Duration::from_millis(env_ms(
                "ORBIT_TERMD_CTRL_C_FALLBACK_MS",
                DEFAULT_CTRL_C_SIGINT_FALLBACK_MS,
                20,
                2_000,
            )),
            scrollback_limit: DEFAULT_SCROLLBACK_LIMIT,
        }
    }
}

pub struct AttachOutcome {
    pub result: SessionAttachResult,
    pub initial_snapshot: Option<Vec<u8>>,
}

pub enum SeatCommand {
    Summary {
        reply: oneshot::Sender<SessionSummary>,
    },
    Attach {
        slot: ClientSlotKey,
        client_id: String,
        role: ClientRole,
        params: SessionAttachParams,
        frame_tx: mpsc::Sender<Frame>,
        reply: oneshot::Sender<Result<AttachOutcome, ProtocolError>>,
    },
    Detach {
        slot: ClientSlotKey,
        reply: oneshot::Sender<bool>,
    },
    DetachConnection {
        conn_id: u64,
    },
    ClaimSizeLeader {
        slot: ClientSlotKey,
        reply: oneshot::Sender<Result<SizeControlPayload, ProtocolError>>,
    },
    DataIn {
        slot: ClientSlotKey,
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<(), ProtocolError>>,
    },
    Resize {
        slot: ClientSlotKey,
        resize: ResizePayload,
    },
    Focus {
        slot: ClientSlotKey,
        focused: bool,
    },
    Credit {
        slot: ClientSlotKey,
        delta_bytes: u32,
    },
    InjectWake {
        role: ClientRole,
        params: SessionInjectWakeParams,
        reply: oneshot::Sender<Result<SessionInjectWakeResult, ProtocolError>>,
    },
    ReadScreen {
        params: SessionReadScreenParams,
        reply: oneshot::Sender<SessionReadScreenResult>,
    },
    GetOpResult {
        op_id: String,
        expected_generation: Option<u64>,
        reply: oneshot::Sender<Result<SessionGetOpResultResult, ProtocolError>>,
    },
    Terminate {
        reply: oneshot::Sender<SessionSummary>,
    },
}

#[derive(Clone)]
pub struct SeatHandle {
    pub term_id: String,
    pub generation: u64,
    pub child_pid: Option<u32>,
    cmd_tx: mpsc::Sender<SeatCommand>,
}

impl SeatHandle {
    pub async fn summary(&self) -> Result<SessionSummary, TermdError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SeatCommand::Summary { reply: tx })
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        rx.await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))
    }

    pub async fn attach(
        &self,
        slot: ClientSlotKey,
        client_id: String,
        role: ClientRole,
        params: SessionAttachParams,
        frame_tx: mpsc::Sender<Frame>,
    ) -> Result<AttachOutcome, TermdError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SeatCommand::Attach {
                slot,
                client_id,
                role,
                params,
                frame_tx,
                reply: tx,
            })
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        let res = rx
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        Ok(res?)
    }

    pub async fn detach(&self, slot: ClientSlotKey) -> bool {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(SeatCommand::Detach { slot, reply: tx })
            .await
            .is_err()
        {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    pub async fn detach_connection(&self, conn_id: u64) {
        let _ = self
            .cmd_tx
            .send(SeatCommand::DetachConnection { conn_id })
            .await;
    }

    pub async fn claim_size_leader(
        &self,
        slot: ClientSlotKey,
    ) -> Result<SizeControlPayload, TermdError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SeatCommand::ClaimSizeLeader { slot, reply: tx })
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        let res = rx
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        Ok(res?)
    }

    pub async fn data_in(&self, slot: ClientSlotKey, bytes: Vec<u8>) -> Result<(), TermdError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SeatCommand::DataIn {
                slot,
                bytes,
                reply: tx,
            })
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        let res = rx
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        Ok(res?)
    }

    pub async fn resize(&self, slot: ClientSlotKey, resize: ResizePayload) {
        let _ = self.cmd_tx.send(SeatCommand::Resize { slot, resize }).await;
    }

    pub async fn focus(&self, slot: ClientSlotKey, focused: bool) {
        let _ = self.cmd_tx.send(SeatCommand::Focus { slot, focused }).await;
    }

    pub async fn credit(&self, slot: ClientSlotKey, delta_bytes: u32) {
        let _ = self
            .cmd_tx
            .send(SeatCommand::Credit { slot, delta_bytes })
            .await;
    }

    pub async fn inject_wake(
        &self,
        role: ClientRole,
        params: SessionInjectWakeParams,
    ) -> Result<SessionInjectWakeResult, TermdError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SeatCommand::InjectWake {
                role,
                params,
                reply: tx,
            })
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        let res = rx
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        Ok(res?)
    }

    pub async fn read_screen(
        &self,
        params: SessionReadScreenParams,
    ) -> Result<SessionReadScreenResult, TermdError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SeatCommand::ReadScreen { params, reply: tx })
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        rx.await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))
    }

    pub async fn get_op_result(
        &self,
        op_id: String,
        expected_generation: Option<u64>,
    ) -> Result<SessionGetOpResultResult, TermdError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SeatCommand::GetOpResult {
                op_id,
                expected_generation,
                reply: tx,
            })
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        let res = rx
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        Ok(res?)
    }

    pub async fn terminate(&self) -> Result<SessionSummary, TermdError> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SeatCommand::Terminate { reply: tx })
            .await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))?;
        rx.await
            .map_err(|_| TermdError::SessionNotFound(self.term_id.clone()))
    }
}

#[derive(Debug)]
struct ChildExitInfo {
    exit_code: Option<i32>,
    signal: Option<String>,
}

enum AutoTxnPhase {
    WritingText {
        job_id: u64,
        canceled: Arc<AtomicBool>,
        outcome_rx: oneshot::Receiver<WriteOutcome>,
        deadline: Instant,
    },
    PendingEnter {
        settle_until: Instant,
    },
    WritingCr {
        job_id: u64,
        canceled: Arc<AtomicBool>,
        outcome_rx: oneshot::Receiver<WriteOutcome>,
        deadline: Instant,
    },
}

struct ActiveAutoInputTxn {
    op_id: String,
    submit_cr: bool,
    require_idle: bool,
    expected_generation: Option<u64>,
    seat_status: Option<ExternalSeatStatus>,
    human_input_arrived: bool,
    phase: AutoTxnPhase,
    reply: Option<oneshot::Sender<Result<SessionInjectWakeResult, ProtocolError>>>,
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn vt_modes_to_wire(m: TermModes) -> WireTermModes {
    WireTermModes {
        alt_screen: m.alt_screen,
        application_cursor: m.application_cursor,
        application_keypad: m.application_keypad,
        bracketed_paste: m.bracketed_paste,
        focus_events: m.focus_events,
        mouse_report_click: m.mouse_report_click,
        mouse_drag: m.mouse_drag,
        mouse_motion: m.mouse_motion,
        sgr_mouse: m.sgr_mouse,
        kitty_keyboard_flags: m.kitty_keyboard_flags,
        synchronized_output: m.synchronized_output,
        show_cursor: m.show_cursor,
    }
}

fn vt_color_to_wire(c: VtColor) -> WireColor {
    match c {
        VtColor::Default => WireColor::Default,
        VtColor::Indexed(i) => WireColor::Indexed(i),
        VtColor::Rgb(r, g, b) => WireColor::Rgb(r, g, b),
    }
}

pub fn spawn_seat(
    term_id: String,
    generation: u64,
    params: SessionCreateParams,
    config: SeatRuntimeConfig,
    events_tx: broadcast::Sender<RpcNotification>,
) -> Result<(SeatHandle, SessionCreateResult), TermdError> {
    if params.argv.is_empty() || params.argv[0].trim().is_empty() {
        return Err(TermdError::Pty(
            "session.create requires a non-empty argv[0]".to_string(),
        ));
    }
    let cols = params.cols.clamp(20, 500);
    let rows = params.rows.clamp(6, 200);

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: cols.saturating_mul(8),
            pixel_height: rows.saturating_mul(16),
        })
        .map_err(|e| TermdError::Pty(format!("openpty failed: {e}")))?;

    let mut cmd = CommandBuilder::new(&params.argv[0]);
    if params.argv.len() > 1 {
        cmd.args(&params.argv[1..]);
    }
    if !params.cwd.trim().is_empty() && Path::new(&params.cwd).is_dir() {
        cmd.cwd(&params.cwd);
    }

    // Strip outer multiplexer env vars so hooks inside `termd` never inherit stale handles.
    for key in STRIPPED_OUTER_MUX_ENVS {
        cmd.env_remove(key);
    }

    // Apply caller-provided env overrides first (excluding stripped mux vars).
    for (k, v) in &params.env {
        if STRIPPED_OUTER_MUX_ENVS.contains(&k.as_str()) {
            continue;
        }
        cmd.env(k, v);
    }

    // Baseline terminal identity & Orbit termd isolation env (always authoritative).
    if !params.env.contains_key("TERM") {
        cmd.env("TERM", "xterm-256color");
    }
    if !params.env.contains_key("COLORTERM") {
        cmd.env("COLORTERM", "truecolor");
    }
    cmd.env("ORBIT_TERMD_TERM_ID", &term_id);
    cmd.env("ORBIT_TERMD_GENERATION", generation.to_string());
    if let Some(task_id) = params.labels.get("orbit_task_id") {
        cmd.env("ORBIT_TASK_ID", task_id);
    }
    if let Some(seat_key) = params.labels.get("orbit_seat_key") {
        cmd.env("ORBIT_SEAT_KEY", seat_key);
        let base_role = seat_key.split(':').next().unwrap_or(seat_key);
        if !base_role.is_empty() {
            cmd.env("ORBIT_ROLE", base_role);
        }
    }
    if let Some(session_id) = params.labels.get("orbit_session_id") {
        cmd.env("ORBIT_SESSION_ID", session_id);
    }

    let mut child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| TermdError::Pty(format!("spawn '{}' failed: {e}", params.argv[0])))?;
    drop(pair.slave);

    let child_pid = child.process_id();
    let master_reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| TermdError::Pty(format!("clone pty reader failed: {e}")))?;
    let master_writer = pair
        .master
        .take_writer()
        .map_err(|e| TermdError::Pty(format!("take pty writer failed: {e}")))?;
    #[cfg(unix)]
    let master_raw_fd = pair.master.as_raw_fd();
    #[cfg(not(unix))]
    let master_raw_fd: Option<i32> = None;

    let writer = PtyWriterHandle::spawn(&term_id, master_writer);
    let (pty_out_tx, pty_out_rx) = mpsc::channel::<Vec<u8>>(64);
    let (exit_tx, exit_rx) = oneshot::channel::<ChildExitInfo>();

    // Dedicated blocking OS reader thread for PTY stdout/stderr.
    let read_name = format!("termd-rd-{}", &term_id[..term_id.len().min(12)]);
    let _ = std::thread::Builder::new().name(read_name).spawn(move || {
        let mut reader = master_reader;
        let mut buf = vec![0u8; PTY_READ_BUF_BYTES];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if pty_out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });

    // Dedicated child waiter thread so `ChildExited` is reported accurately and never blocks Tokio.
    let wait_name = format!("termd-wt-{}", &term_id[..term_id.len().min(12)]);
    let _ = std::thread::Builder::new().name(wait_name).spawn(move || {
        let info = match child.wait() {
            Ok(status) => ChildExitInfo {
                exit_code: Some(status.exit_code() as i32),
                signal: status.signal().map(str::to_string),
            },
            Err(_) => ChildExitInfo {
                exit_code: None,
                signal: None,
            },
        };
        let _ = exit_tx.send(info);
    });

    let (cmd_tx, cmd_rx) = mpsc::channel(SEAT_CMD_CHANNEL_CAP);
    let mut arb = SessionArbitrator::with_generation(&term_id, generation, cols, rows);
    if !params.cwd.trim().is_empty() {
        arb.facts.cwd = Some(params.cwd.clone());
    }
    arb.facts.updated_at_ms = now_epoch_ms();

    let harness = params
        .labels
        .get("harness")
        .or_else(|| params.labels.get("orbit_harness"))
        .cloned();

    let actor = SeatActor {
        term_id: term_id.clone(),
        generation,
        child_pid,
        master: pair.master,
        master_raw_fd,
        writer,
        vt: AlacrittyVtEngine::with_scrollback(cols, rows, config.scrollback_limit),
        arb,
        scanner: OscFactScanner::new(),
        labels: params.labels,
        harness,
        clients: BTreeMap::new(),
        resync_pending_slots: BTreeSet::new(),
        resync_credit_notified: BTreeSet::new(),
        resync_retry_at: None,
        pending_resize: None,
        last_pty_resize_at: None,
        auto_txn: None,
        config,
        events_tx,
    };

    tokio::spawn(actor.run(cmd_rx, pty_out_rx, exit_rx));

    let handle = SeatHandle {
        term_id: term_id.clone(),
        generation,
        child_pid,
        cmd_tx,
    };
    let created = SessionCreateResult {
        term_id,
        generation,
        child_pid,
        cols,
        rows,
    };
    Ok((handle, created))
}

struct SeatActor {
    term_id: String,
    generation: u64,
    child_pid: Option<u32>,
    master: Box<dyn MasterPty + Send>,
    master_raw_fd: Option<i32>,
    writer: PtyWriterHandle,
    vt: AlacrittyVtEngine,
    arb: SessionArbitrator,
    scanner: OscFactScanner,
    labels: BTreeMap<String, String>,
    harness: Option<String>,
    clients: BTreeMap<ClientSlotKey, mpsc::Sender<Frame>>,
    resync_pending_slots: BTreeSet<ClientSlotKey>,
    resync_credit_notified: BTreeSet<ClientSlotKey>,
    resync_retry_at: Option<Instant>,
    pending_resize: Option<(ClientSlotKey, u16, u16, Instant)>,
    last_pty_resize_at: Option<Instant>,
    auto_txn: Option<ActiveAutoInputTxn>,
    config: SeatRuntimeConfig,
    events_tx: broadcast::Sender<RpcNotification>,
}

impl SeatActor {
    async fn run(
        mut self,
        mut cmd_rx: mpsc::Receiver<SeatCommand>,
        mut pty_out_rx: mpsc::Receiver<Vec<u8>>,
        mut exit_rx: oneshot::Receiver<ChildExitInfo>,
    ) {
        let mut pty_closed = false;
        let mut child_exited = false;

        loop {
            let resize_deadline = self.pending_resize.map(|(_, _, _, when)| when);
            let sync_deadline = self.vt.sync_deadline();
            let resync_retry_deadline = self.resync_retry_at;
            let auto_timer_deadline = self.auto_txn.as_ref().map(|txn| match txn.phase {
                AutoTxnPhase::WritingText { deadline, .. }
                | AutoTxnPhase::WritingCr { deadline, .. } => deadline,
                AutoTxnPhase::PendingEnter { settle_until } => settle_until,
            });

            // Wait on the next event without ever blocking Tokio on PTY I/O.
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(cmd) => {
                            let should_stop = self.handle_command(cmd);
                            if should_stop {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                chunk = pty_out_rx.recv(), if !pty_closed => {
                    match chunk {
                        Some(bytes) => self.handle_pty_output(bytes),
                        None => {
                            pty_closed = true;
                        }
                    }
                }
                exit_res = &mut exit_rx, if !child_exited => {
                    child_exited = true;
                    let info = exit_res.unwrap_or(ChildExitInfo {
                        exit_code: None,
                        signal: None,
                    });
                    self.handle_child_exited(info);
                }
                outcome = poll_active_write(&mut self.auto_txn), if has_active_write(&self.auto_txn) => {
                    self.handle_write_outcome(outcome);
                }
                _ = sleep_until_opt(auto_timer_deadline), if auto_timer_deadline.is_some() => {
                    self.handle_auto_timer_expired();
                }
                _ = sleep_until_opt(resize_deadline), if resize_deadline.is_some() => {
                    if let Some((owner, cols, rows, _)) = self.pending_resize.take()
                        && self.arb.leader_slot() == Some(owner)
                    {
                        self.apply_pty_resize(cols, rows);
                    }
                }
                _ = sleep_until_opt(resync_retry_deadline), if resync_retry_deadline.is_some() => {
                    self.resync_retry_at = None;
                    let slots: Vec<ClientSlotKey> =
                        std::mem::take(&mut self.resync_pending_slots)
                            .into_iter()
                            .collect();
                    for slot in slots {
                        self.try_flush_resync_for_slot(slot);
                    }
                }
                _ = sleep_until_opt(sync_deadline), if sync_deadline.is_some() => {
                    self.vt.stop_sync();
                    self.flush_vt_query_responses();
                }
            }
        }

        self.writer.shutdown();
    }

    fn build_summary(&self) -> SessionSummary {
        SessionSummary {
            term_id: self.term_id.clone(),
            generation: self.generation,
            holder_pid: Some(std::process::id()),
            child_pid: self.child_pid,
            cols: self.arb.cols,
            rows: self.arb.rows,
            liveness: self.arb.facts.liveness,
            exit_code: self.arb.facts.exit_code,
            signal: self.arb.facts.signal.clone(),
            osc_7501_summary: self.scanner.osc_7501_summary(),
            osc_7501_updated_at_ms: self.scanner.osc_7501_updated_at_ms(),
            draft_non_empty: self.arb.facts.draft_non_empty,
            labels: self.labels.clone(),
            attached_clients: self.clients.len(),
        }
    }

    fn handle_command(&mut self, cmd: SeatCommand) -> bool {
        match cmd {
            SeatCommand::Summary { reply } => {
                let _ = reply.send(self.build_summary());
            }
            SeatCommand::Attach {
                slot,
                client_id,
                role,
                params,
                frame_tx,
                reply,
            } => {
                let prev_leader = self.arb.leader_client_id.clone();
                match self.arb.attach_slot(
                    slot,
                    client_id,
                    role,
                    params.initial_credit_bytes,
                    params.size_leader_eligible,
                ) {
                    Ok(size_control) => {
                        self.clients.insert(slot, frame_tx);
                        let (initial_snapshot, required_credit_bytes) =
                            if params.snapshot == SnapshotMode::None {
                                (None, None)
                            } else {
                                let snap = self.vt.render_ansi_snapshot();
                                if snap.is_empty()
                                    || snap.len() > INITIAL_REPAINT_BURST_CAP_BYTES as usize
                                {
                                    (None, None)
                                } else if self
                                    .arb
                                    .consume_slot_credit_or_mark_resync(slot, snap.len())
                                    .unwrap_or(false)
                                {
                                    (Some(snap), None)
                                } else {
                                    let deficit = self.arb.slot_credit_deficit(slot, snap.len());
                                    if deficit.is_some() {
                                        self.resync_credit_notified.insert(slot);
                                    }
                                    (None, deficit)
                                }
                            };
                        let result = SessionAttachResult {
                            term_id: self.term_id.clone(),
                            channel_id: slot.channel_id,
                            generation: self.generation,
                            history_end_line: self.vt.history_end_line(),
                            modes: vt_modes_to_wire(self.vt.modes()),
                            facts: self.arb.facts.clone(),
                            size_control: size_control.clone(),
                            required_credit_bytes,
                        };
                        if prev_leader != self.arb.leader_client_id {
                            self.broadcast_leader_changed(&size_control);
                        }
                        self.invalidate_stale_pending_resize();
                        let _ = reply.send(Ok(AttachOutcome {
                            result,
                            initial_snapshot,
                        }));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            SeatCommand::Detach { slot, reply } => {
                self.clients.remove(&slot);
                self.resync_pending_slots.remove(&slot);
                self.resync_credit_notified.remove(&slot);
                if self.resync_pending_slots.is_empty() {
                    self.resync_retry_at = None;
                }
                let existed = if let Some(size_ctrl) = self.arb.detach_slot(slot) {
                    self.invalidate_stale_pending_resize();
                    self.broadcast_size_control(&size_ctrl);
                    self.broadcast_leader_changed(&size_ctrl);
                    true
                } else {
                    self.invalidate_stale_pending_resize();
                    true
                };
                let _ = reply.send(existed);
            }
            SeatCommand::DetachConnection { conn_id } => {
                let slots: Vec<ClientSlotKey> = self
                    .clients
                    .keys()
                    .copied()
                    .filter(|s| s.conn_id == conn_id)
                    .collect();
                for slot in slots {
                    self.clients.remove(&slot);
                    self.resync_pending_slots.remove(&slot);
                    self.resync_credit_notified.remove(&slot);
                    if let Some(size_ctrl) = self.arb.detach_slot(slot) {
                        self.broadcast_size_control(&size_ctrl);
                        self.broadcast_leader_changed(&size_ctrl);
                    }
                }
                self.invalidate_stale_pending_resize();
                if self.resync_pending_slots.is_empty() {
                    self.resync_retry_at = None;
                }
            }
            SeatCommand::ClaimSizeLeader { slot, reply } => {
                match self.arb.claim_size_leader_slot(slot) {
                    Ok(size_ctrl) => {
                        self.invalidate_stale_pending_resize();
                        self.broadcast_size_control(&size_ctrl);
                        self.broadcast_leader_changed(&size_ctrl);
                        let _ = reply.send(Ok(size_ctrl));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            SeatCommand::DataIn { slot, bytes, reply } => {
                let res = self.handle_human_data_in(slot, bytes);
                let _ = reply.send(res);
            }
            SeatCommand::Resize { slot, resize } => {
                let cur_size = self.vt.size();
                match self.arb.handle_resize_slot(slot, resize) {
                    Ok(ResizeDecision::Applied { cols, rows }) => {
                        let clamped_cols = cols.clamp(20, 500);
                        let clamped_rows = rows.clamp(6, 200);
                        // Keep published `arb` dimensions equal to the actual applied VT size
                        // until `apply_pty_resize` commits the new size so mid-coalesce attaches
                        // never observe unapplied pending dimensions.
                        self.arb.cols = cur_size.0;
                        self.arb.rows = cur_size.1;
                        if cur_size == (clamped_cols, clamped_rows) {
                            // Skip no-op same-size resizes (and cancel any superseded pending
                            // resize that returned to the current PTY size) so reopening a
                            // session at the same dimensions never triggers a spurious SIGWINCH.
                            self.pending_resize = None;
                        } else if self.pending_resize.is_none()
                            && self
                                .last_pty_resize_at
                                .is_none_or(|t| t.elapsed() >= self.config.resize_coalesce)
                        {
                            // Leading-edge apply when idle: eliminates the 50 ms reopen/claim
                            // resize delay while still coalescing rapid window-drag bursts.
                            self.apply_pty_resize(clamped_cols, clamped_rows);
                        } else {
                            self.pending_resize = Some((
                                slot,
                                clamped_cols,
                                clamped_rows,
                                Instant::now() + self.config.resize_coalesce,
                            ));
                        }
                    }
                    Ok(ResizeDecision::IgnoredNonLeader { reminder }) => {
                        if let Some(tx) = self.clients.get(&slot)
                            && let Ok(frame) = Frame::size_control(slot.channel_id, &reminder)
                        {
                            let _ = tx.try_send(frame);
                        }
                    }
                    Err(_) => {}
                }
            }
            SeatCommand::Focus { slot, focused } => {
                let _ = self.arb.handle_focus_slot(slot, focused);
            }
            SeatCommand::Credit { slot, delta_bytes } => {
                if let Ok(outcome) = self.arb.grant_credit_slot(slot, delta_bytes)
                    && outcome.needs_resync_snapshot
                {
                    // Re-arm deficit notification after a client top-up so if the snapshot
                    // grew while the top-up was in flight, the remaining deficit is reported.
                    self.resync_credit_notified.remove(&slot);
                    self.try_flush_resync_for_slot(slot);
                }
            }
            SeatCommand::InjectWake {
                role,
                params,
                reply,
            } => {
                self.handle_inject_wake(role, params, reply);
            }
            SeatCommand::ReadScreen { params, reply } => {
                let page = self
                    .vt
                    .read_history_spans(params.start_abs_line, params.rows);
                let rows = page
                    .rows
                    .into_iter()
                    .map(|row| WireHistoryRow {
                        abs_line: row.abs_line,
                        spans: row
                            .spans
                            .into_iter()
                            .map(|sp| WireStyledSpan {
                                text: sp.text,
                                fg: vt_color_to_wire(sp.fg),
                                bg: vt_color_to_wire(sp.bg),
                                attrs: sp.attrs.0,
                            })
                            .collect(),
                    })
                    .collect();
                let _ = reply.send(SessionReadScreenResult {
                    term_id: self.term_id.clone(),
                    rows,
                    earliest_available_line: page.earliest_available_line,
                    history_end_line: page.history_end_line,
                    truncated: page.truncated,
                });
            }
            SeatCommand::GetOpResult {
                op_id,
                expected_generation,
                reply,
            } => {
                if let Some(expected) = expected_generation
                    && expected != self.generation
                {
                    let _ = reply.send(Ok(SessionGetOpResultResult {
                        term_id: self.term_id.clone(),
                        generation: self.generation,
                        op_id,
                        outcome: None,
                    }));
                } else {
                    let outcome = self.arb.op_result(&op_id);
                    let _ = reply.send(Ok(SessionGetOpResultResult {
                        term_id: self.term_id.clone(),
                        generation: self.generation,
                        op_id,
                        outcome,
                    }));
                }
            }
            SeatCommand::Terminate { reply } => {
                if let Some(pid) = self.child_pid {
                    platform::terminate_process_tree(pid);
                }
                self.arb.facts.liveness = TermLiveness::Exited;
                self.arb.facts.updated_at_ms = now_epoch_ms();
                self.abort_auto_txn_on_exit();
                let summary = self.build_summary();
                let _ = reply.send(summary);
                return true;
            }
        }
        false
    }

    fn handle_pty_output(&mut self, bytes: Vec<u8>) {
        let now_ms = now_epoch_ms();

        // 1. Scan OSC 7501/7577/52/9/777/8 telemetry before VT consumption.
        let scan = self.scanner.feed(&bytes, &mut self.arb.facts, now_ms);
        if scan.needs_7501_capability_reply {
            let _ = self.writer.submit(
                WriteJobKind::QueryReply,
                OscFactScanner::capability_reply_bytes().to_vec(),
                None,
            );
        }

        // 2. Feed headless VT mirror & answer terminal queries (DSR/DA/OSC 10-11/size).
        self.vt.feed_bytes(&bytes);
        self.flush_vt_query_responses();

        // 3. Fan-out raw PTY bytes to attached clients honoring per-slot credit & outbox capacity.
        let mut retry_slots = Vec::new();
        for chunk in bytes.chunks(MAX_FRAME_PAYLOAD) {
            let deliveries = self.arb.enqueue_output_slots(chunk);
            for (slot, delivery) in deliveries {
                match delivery {
                    OutputDelivery::Send {
                        bytes: out_bytes, ..
                    } => {
                        if let Some(tx) = self.clients.get(&slot) {
                            let out_len = out_bytes.len();
                            if let Ok(frame) = Frame::data_out(slot.channel_id, out_bytes) {
                                if let Ok(permit) = tx.try_reserve() {
                                    permit.send(frame);
                                } else {
                                    // Outbox is full: refund unsent bytes so credit is never leaked,
                                    // mark resync_required, and arm a non-blocking capacity retry.
                                    self.arb.refund_and_mark_resync_required(slot, out_len);
                                    retry_slots.push(slot);
                                }
                            } else {
                                self.arb.refund_and_mark_resync_required(slot, out_len);
                                retry_slots.push(slot);
                            }
                        }
                    }
                    OutputDelivery::CoalescedResyncPending => {
                        if !self.resync_credit_notified.contains(&slot) {
                            retry_slots.push(slot);
                        }
                    }
                }
            }
        }
        for slot in retry_slots {
            self.try_flush_resync_for_slot(slot);
        }

        // 4. Broadcast facts updates when OSC telemetry changed.
        if scan.facts_changed {
            self.broadcast_facts();
        }
    }

    /// Atomically reserve outbox permits for `RESYNC` + snapshot chunks and send them.
    /// If the client lacks credit for a snapshot `<= INITIAL_REPAINT_BURST_CAP_BYTES`,
    /// emits a single-client `event.credit_needed` hint so an unstalled client can grant
    /// a bounded top-up without deadlocking on a blank screen.
    fn try_flush_resync_for_slot(&mut self, slot: ClientSlotKey) {
        if !self.arb.needs_resync_slot(slot) {
            return;
        }
        let Some(tx) = self.clients.get(&slot).cloned() else {
            return;
        };
        let snap = self.vt.render_ansi_snapshot();
        if let Some(deficit) = self.arb.slot_credit_deficit(slot, snap.len()) {
            if !self.resync_credit_notified.contains(&slot) {
                let notif = RpcNotification::new(
                    EVENT_CREDIT_NEEDED,
                    Some(json!({
                        "term_id": self.term_id,
                        "channel_id": slot.channel_id,
                        "required_credit_bytes": deficit,
                    })),
                );
                if let Ok(frame) = Frame::control_json(&notif) {
                    match tx.try_send(frame) {
                        Ok(()) => {
                            self.resync_credit_notified.insert(slot);
                        }
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            // Do NOT mark delivered on Full; retry once the outbox drains.
                            self.resync_pending_slots.insert(slot);
                            if self.resync_retry_at.is_none() {
                                self.resync_retry_at =
                                    Some(Instant::now() + Duration::from_millis(10));
                            }
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            self.resync_pending_slots.remove(&slot);
                            self.resync_credit_notified.remove(&slot);
                        }
                    }
                }
            }
            return;
        }
        let chunk_count = if snap.is_empty() {
            0
        } else {
            snap.len().div_ceil(MAX_FRAME_PAYLOAD)
        };
        let frames_needed = 1 + chunk_count;
        match tx.try_reserve_many(frames_needed) {
            Ok(mut permits) => {
                if let Ok(true) = self.arb.try_begin_resync_slot(slot, snap.len()) {
                    self.resync_credit_notified.remove(&slot);
                    let resync_payload = ResyncPayload {
                        history_end_line: self.vt.history_end_line(),
                        cols: self.arb.cols,
                        rows: self.arb.rows,
                        modes: vt_modes_to_wire(self.vt.modes()),
                        generation: self.generation,
                        snapshot_bytes: snap.len(),
                    };
                    if let Ok(resync_frame) = Frame::resync(slot.channel_id, &resync_payload)
                        && let Some(permit) = permits.next()
                    {
                        permit.send(resync_frame);
                    }
                    if !snap.is_empty() {
                        for chunk in snap.chunks(MAX_FRAME_PAYLOAD) {
                            if let Ok(data_frame) = Frame::data_out(slot.channel_id, chunk.to_vec())
                                && let Some(permit) = permits.next()
                            {
                                permit.send(data_frame);
                            }
                        }
                    }
                }
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                // Re-try shortly without holding partial permits on the shared connection
                // outbox (so other channels on the same connection are never starved) and
                // without requiring an extra `CREDIT` frame once the outbox drains.
                self.resync_pending_slots.insert(slot);
                if self.resync_retry_at.is_none() {
                    self.resync_retry_at = Some(Instant::now() + Duration::from_millis(10));
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.resync_pending_slots.remove(&slot);
            }
        }
    }

    fn flush_vt_query_responses(&mut self) {
        let responses = self.vt.take_responses();
        if !responses.is_empty() {
            let _ = self
                .writer
                .submit(WriteJobKind::QueryReply, responses, None);
        }
    }

    fn handle_child_exited(&mut self, info: ChildExitInfo) {
        self.arb.facts.liveness = TermLiveness::Exited;
        self.arb.facts.exit_code = info.exit_code;
        self.arb.facts.signal = info.signal;
        self.arb.facts.updated_at_ms = now_epoch_ms();
        self.abort_auto_txn_on_exit();
        self.broadcast_facts();
        let _ = self.events_tx.send(RpcNotification::new(
            EVENT_SESSION_EXITED,
            Some(json!({
                "term_id": self.term_id,
                "generation": self.generation,
                "exit_code": self.arb.facts.exit_code,
                "signal": self.arb.facts.signal,
                "facts": self.arb.facts,
            })),
        ));
    }

    fn abort_auto_txn_on_exit(&mut self) {
        let Some(mut txn) = self.auto_txn.take() else {
            return;
        };
        let status = match txn.phase {
            AutoTxnPhase::WritingText { canceled, .. } => {
                canceled.store(true, Ordering::Release);
                self.arb
                    .finalize_automatic_input(&txn.op_id, OpOutcome::Uncertain);
                InjectWakeStatus::Exited
            }
            AutoTxnPhase::PendingEnter { .. } => {
                self.arb
                    .finalize_automatic_input(&txn.op_id, OpOutcome::Aborted);
                InjectWakeStatus::Exited
            }
            AutoTxnPhase::WritingCr { canceled, .. } => {
                canceled.store(true, Ordering::Release);
                self.arb
                    .finalize_automatic_input(&txn.op_id, OpOutcome::Uncertain);
                InjectWakeStatus::Exited
            }
        };
        if let Some(reply) = txn.reply.take() {
            let _ = reply.send(Ok(SessionInjectWakeResult {
                status,
                recorded_status: self.arb.op_result(&txn.op_id),
                facts: self.arb.facts.clone(),
            }));
        }
    }

    fn handle_human_data_in(
        &mut self,
        slot: ClientSlotKey,
        bytes: Vec<u8>,
    ) -> Result<(), ProtocolError> {
        let now_ms = now_epoch_ms();
        self.arb.handle_data_in_slot(slot, now_ms)?;
        if bytes.is_empty() {
            return Ok(());
        }

        let is_ctrl_c = bytes.contains(&0x03);
        let kind = if is_ctrl_c {
            WriteJobKind::PriorityCtrlC
        } else {
            WriteJobKind::Human
        };

        // Preempt or abort any active automatic wake transaction immediately on human input.
        if let Some(mut txn) = self.auto_txn.take() {
            txn.human_input_arrived = true;
            match txn.phase {
                AutoTxnPhase::PendingEnter { .. } => {
                    // Text already hit the PTY: withhold `\r`, record `Aborted`, never auto-retry.
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Aborted);
                    self.record_abort_notice("Auto-wake aborted; check prompt for partial text");
                    if let Some(reply) = txn.reply.take() {
                        let _ = reply.send(Ok(SessionInjectWakeResult {
                            status: InjectWakeStatus::Aborted,
                            recorded_status: Some(OpOutcome::Aborted),
                            facts: self.arb.facts.clone(),
                        }));
                    }
                }
                AutoTxnPhase::WritingText {
                    job_id,
                    canceled,
                    outcome_rx,
                    deadline,
                } => {
                    canceled.store(true, Ordering::Release);
                    self.writer.cancel_auto_jobs();
                    txn.phase = AutoTxnPhase::WritingText {
                        job_id,
                        canceled,
                        outcome_rx,
                        deadline,
                    };
                    self.auto_txn = Some(txn);
                }
                AutoTxnPhase::WritingCr {
                    job_id,
                    canceled,
                    outcome_rx,
                    deadline,
                } => {
                    canceled.store(true, Ordering::Release);
                    self.writer.cancel_auto_jobs();
                    txn.phase = AutoTxnPhase::WritingCr {
                        job_id,
                        canceled,
                        outcome_rx,
                        deadline,
                    };
                    self.auto_txn = Some(txn);
                }
            }
        }

        let submitted = self.writer.submit(kind, bytes, None);
        if is_ctrl_c {
            let fallback_delay = self.config.ctrl_c_sigint_fallback;
            let master_fd = self.master_raw_fd;
            let child_pid = self.child_pid;
            tokio::spawn(async move {
                let mut rx = submitted.outcome_rx;
                let completed_cleanly = tokio::select! {
                    res = &mut rx => matches!(res, Ok(WriteOutcome::Completed { .. })),
                    _ = tokio::time::sleep(fallback_delay) => false,
                };
                if !completed_cleanly {
                    let _ = tokio::task::spawn_blocking(move || {
                        platform::send_foreground_sigint(master_fd, child_pid);
                    })
                    .await;
                }
            });
            return Ok(());
        }
        if !submitted.accepted {
            return Err(ProtocolError::InvalidPayload(
                "pty writer high-priority queue is full".to_string(),
            ));
        }
        Ok(())
    }

    fn handle_inject_wake(
        &mut self,
        role: ClientRole,
        params: SessionInjectWakeParams,
        reply: oneshot::Sender<Result<SessionInjectWakeResult, ProtocolError>>,
    ) {
        let now_ms = now_epoch_ms();
        let ansi_tail = self.vt.ansi_tail_for_guard(20);
        let screen_has_unsent_draft = if self.scanner.has_explicit_empty_draft() {
            false
        } else {
            has_unsent_draft_for_harness(&ansi_tail, self.harness.as_deref())
        };
        let screen_has_modal_prompt = has_interactive_modal_prompt(&ansi_tail);
        let inferred_busy =
            params.input.seat_status.is_none() && has_tui_busy_indicator(&ansi_tail);
        let seat_status = if inferred_busy {
            Some(ExternalSeatStatus::Working)
        } else {
            params.input.seat_status
        };

        let ctx = AutoInputContext {
            screen_has_unsent_draft,
            screen_has_modal_prompt,
            seat_agent_exited: self.arb.facts.liveness == TermLiveness::Exited,
            seat_status,
            injection_in_progress: self.auto_txn.is_some(),
            expected_generation: params.expected_generation,
        };

        match self
            .arb
            .reserve_automatic_input(role, &params.input, now_ms, &ctx)
        {
            Err(e) => {
                let _ = reply.send(Err(e));
            }
            Ok(ReserveAutoInputDecision::Rejected {
                status,
                recorded_status,
            }) => {
                let _ = reply.send(Ok(SessionInjectWakeResult {
                    status,
                    recorded_status,
                    facts: self.arb.facts.clone(),
                }));
            }
            Ok(ReserveAutoInputDecision::Reserved) => {
                let bytes = if self.vt.modes().bracketed_paste {
                    let mut wrapped = Vec::with_capacity(params.input.text.len() + 12);
                    wrapped.extend_from_slice(b"\x1b[200~");
                    wrapped.extend_from_slice(params.input.text.as_bytes());
                    wrapped.extend_from_slice(b"\x1b[201~");
                    wrapped
                } else {
                    params.input.text.as_bytes().to_vec()
                };
                let deadline = Instant::now() + self.config.auto_write_timeout;
                let submitted = self
                    .writer
                    .submit(WriteJobKind::AutoText, bytes, Some(deadline));
                self.auto_txn = Some(ActiveAutoInputTxn {
                    op_id: params.input.op_id,
                    submit_cr: params.input.submit_cr,
                    require_idle: params.input.require_idle,
                    expected_generation: params.expected_generation,
                    seat_status: params.input.seat_status,
                    human_input_arrived: false,
                    phase: AutoTxnPhase::WritingText {
                        job_id: submitted.job_id,
                        canceled: submitted.canceled,
                        outcome_rx: submitted.outcome_rx,
                        deadline,
                    },
                    reply: Some(reply),
                });
            }
        }
    }

    fn handle_write_outcome(&mut self, outcome: Option<WriteOutcome>) {
        let Some(mut txn) = self.auto_txn.take() else {
            return;
        };
        let phase = txn.phase;
        match phase {
            AutoTxnPhase::WritingText { job_id, .. } => match outcome {
                Some(WriteOutcome::Completed {
                    job_id: done_id, ..
                }) if done_id == job_id => {
                    if txn.human_input_arrived {
                        self.arb
                            .finalize_automatic_input(&txn.op_id, OpOutcome::Aborted);
                        self.record_abort_notice(
                            "Auto-wake aborted; check prompt for partial text",
                        );
                        self.finish_auto_txn(
                            txn.reply,
                            InjectWakeStatus::Aborted,
                            Some(OpOutcome::Aborted),
                        );
                    } else if !txn.submit_cr {
                        self.arb
                            .finalize_automatic_input(&txn.op_id, OpOutcome::Written);
                        self.finish_auto_txn(
                            txn.reply,
                            InjectWakeStatus::Delivered,
                            Some(OpOutcome::Written),
                        );
                    } else {
                        txn.phase = AutoTxnPhase::PendingEnter {
                            settle_until: Instant::now() + self.config.pending_enter_settle,
                        };
                        self.auto_txn = Some(txn);
                    }
                }
                Some(WriteOutcome::CanceledBeforeWrite {
                    job_id: done_id, ..
                }) if done_id == job_id => {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::CanceledBeforeWrite);
                    self.finish_auto_txn(txn.reply, InjectWakeStatus::CanceledBeforeWrite, None);
                }
                Some(WriteOutcome::TimedOutPartial { .. }) => {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Uncertain);
                    self.finish_auto_txn(
                        txn.reply,
                        InjectWakeStatus::Uncertain,
                        Some(OpOutcome::Uncertain),
                    );
                }
                Some(WriteOutcome::IoError { bytes_written, .. })
                    if self.arb.facts.liveness == TermLiveness::Exited && bytes_written == 0 =>
                {
                    self.finish_auto_txn(txn.reply, InjectWakeStatus::Exited, None);
                }
                _ => {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Uncertain);
                    self.finish_auto_txn(
                        txn.reply,
                        InjectWakeStatus::Uncertain,
                        Some(OpOutcome::Uncertain),
                    );
                }
            },
            AutoTxnPhase::WritingCr { job_id, .. } => match outcome {
                Some(WriteOutcome::Completed {
                    job_id: done_id, ..
                }) if done_id == job_id => {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Written);
                    self.finish_auto_txn(
                        txn.reply,
                        InjectWakeStatus::Delivered,
                        Some(OpOutcome::Written),
                    );
                }
                Some(WriteOutcome::CanceledBeforeWrite {
                    job_id: done_id, ..
                }) if done_id == job_id => {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Aborted);
                    self.record_abort_notice("Auto-wake aborted before submit; check prompt");
                    self.finish_auto_txn(
                        txn.reply,
                        InjectWakeStatus::Aborted,
                        Some(OpOutcome::Aborted),
                    );
                }
                _ => {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Uncertain);
                    self.finish_auto_txn(
                        txn.reply,
                        InjectWakeStatus::Uncertain,
                        Some(OpOutcome::Uncertain),
                    );
                }
            },
            AutoTxnPhase::PendingEnter { .. } => {
                // Unexpected; restore cleanly.
                txn.phase = phase;
                self.auto_txn = Some(txn);
            }
        }
    }

    fn handle_auto_timer_expired(&mut self) {
        let Some(mut txn) = self.auto_txn.take() else {
            return;
        };
        match txn.phase {
            AutoTxnPhase::WritingText { canceled, .. }
            | AutoTxnPhase::WritingCr { canceled, .. } => {
                // Writer thread is blocked in OS `write()`: flag cancellation so any late
                // unblock discards all remaining bytes, drop `outcome_rx` so late notifications
                // are ignored, and finalize `op_id` as `Uncertain` (forbidding auto-retry).
                canceled.store(true, Ordering::Release);
                self.arb
                    .finalize_automatic_input(&txn.op_id, OpOutcome::Uncertain);
                self.finish_auto_txn(
                    txn.reply,
                    InjectWakeStatus::Uncertain,
                    Some(OpOutcome::Uncertain),
                );
            }
            AutoTxnPhase::PendingEnter { .. } => {
                // Fixed PendingEnter expiry re-check (strictly the 5 safety conditions; NEVER
                // run generic `has_unsent_draft` or `OSC 7577 draft_non_empty` which would
                // self-abort on the wake text termd itself just wrote!).
                if self.arb.facts.liveness == TermLiveness::Exited {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Aborted);
                    self.finish_auto_txn(
                        txn.reply,
                        InjectWakeStatus::Exited,
                        Some(OpOutcome::Aborted),
                    );
                    return;
                }
                if let Some(expected_gen) = txn.expected_generation
                    && expected_gen != self.generation
                {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Aborted);
                    self.finish_auto_txn(
                        txn.reply,
                        InjectWakeStatus::GenerationMismatch,
                        Some(OpOutcome::Aborted),
                    );
                    return;
                }
                let ansi_tail = self.vt.ansi_tail_for_guard(20);
                let busy_now = txn.require_idle
                    && (self.scanner.is_osc_busy_or_blocked()
                        || matches!(
                            txn.seat_status,
                            Some(ExternalSeatStatus::Working | ExternalSeatStatus::Blocked)
                        )
                        || (txn.seat_status.is_none() && has_tui_busy_indicator(&ansi_tail)));
                let modal_now = has_interactive_modal_prompt(&ansi_tail);
                if txn.human_input_arrived || busy_now || modal_now {
                    self.arb
                        .finalize_automatic_input(&txn.op_id, OpOutcome::Aborted);
                    self.record_abort_notice("Auto-wake aborted; check prompt for partial text");
                    self.finish_auto_txn(
                        txn.reply,
                        InjectWakeStatus::Aborted,
                        Some(OpOutcome::Aborted),
                    );
                    return;
                }

                // All 5 re-checks passed -> submit `\r`.
                let deadline = Instant::now() + self.config.auto_write_timeout;
                let submitted =
                    self.writer
                        .submit(WriteJobKind::AutoCr, b"\r".to_vec(), Some(deadline));
                txn.phase = AutoTxnPhase::WritingCr {
                    job_id: submitted.job_id,
                    canceled: submitted.canceled,
                    outcome_rx: submitted.outcome_rx,
                    deadline,
                };
                self.auto_txn = Some(txn);
            }
        }
    }

    fn finish_auto_txn(
        &self,
        reply: Option<oneshot::Sender<Result<SessionInjectWakeResult, ProtocolError>>>,
        status: InjectWakeStatus,
        recorded_status: Option<OpOutcome>,
    ) {
        if let Some(tx) = reply {
            let _ = tx.send(Ok(SessionInjectWakeResult {
                status,
                recorded_status,
                facts: self.arb.facts.clone(),
            }));
        }
    }

    fn record_abort_notice(&mut self, msg: &str) {
        let mut extra = self
            .arb
            .facts
            .extra
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(Map::new);
        extra.insert("toast".to_string(), Value::String(msg.to_string()));
        self.arb.facts.extra = Some(Value::Object(extra));
        self.arb.facts.updated_at_ms = now_epoch_ms();
        self.broadcast_facts();
    }

    fn invalidate_stale_pending_resize(&mut self) {
        if let Some((owner, _, _, _)) = self.pending_resize
            && self.arb.leader_slot() != Some(owner)
        {
            self.pending_resize = None;
        }
    }

    fn apply_pty_resize(&mut self, cols: u16, rows: u16) {
        self.last_pty_resize_at = Some(Instant::now());
        if self.vt.size() == (cols, rows) {
            self.arb.cols = cols;
            self.arb.rows = rows;
            return;
        }
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: cols.saturating_mul(8),
            pixel_height: rows.saturating_mul(16),
        });
        self.vt.resize(cols, rows);
        self.arb.cols = cols;
        self.arb.rows = rows;
        let status = self.arb.size_control_status();
        self.broadcast_size_control(&status);
    }

    fn broadcast_facts(&self) {
        for (&slot, tx) in &self.clients {
            if let Ok(frame) = Frame::facts(slot.channel_id, &self.arb.facts) {
                let _ = tx.try_send(frame);
            }
        }
        let _ = self.events_tx.send(RpcNotification::new(
            EVENT_FACTS_CHANGED,
            Some(json!({
                "term_id": self.term_id,
                "generation": self.generation,
                "facts": self.arb.facts,
            })),
        ));
    }

    fn broadcast_size_control(&self, ctrl: &SizeControlPayload) {
        for (&slot, tx) in &self.clients {
            if let Ok(frame) = Frame::size_control(slot.channel_id, ctrl) {
                let _ = tx.try_send(frame);
            }
        }
    }

    fn broadcast_leader_changed(&self, ctrl: &SizeControlPayload) {
        let _ = self.events_tx.send(RpcNotification::new(
            EVENT_LEADER_CHANGED,
            Some(json!({
                "term_id": self.term_id,
                "generation": self.generation,
                "size_control": ctrl,
            })),
        ));
    }
}

fn has_active_write(txn: &Option<ActiveAutoInputTxn>) -> bool {
    matches!(
        txn.as_ref().map(|t| &t.phase),
        Some(AutoTxnPhase::WritingText { .. } | AutoTxnPhase::WritingCr { .. })
    )
}

async fn poll_active_write(txn: &mut Option<ActiveAutoInputTxn>) -> Option<WriteOutcome> {
    let active = txn.as_mut()?;
    match &mut active.phase {
        AutoTxnPhase::WritingText { outcome_rx, .. }
        | AutoTxnPhase::WritingCr { outcome_rx, .. } => outcome_rx.await.ok(),
        AutoTxnPhase::PendingEnter { .. } => None,
    }
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(when) => tokio::time::sleep_until(tokio::time::Instant::from_std(when)).await,
        None => std::future::pending::<()>().await,
    }
}
