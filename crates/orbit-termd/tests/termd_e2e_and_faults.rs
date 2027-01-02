//! Stage 03 E2E and fault-injection suite for `orbit-termd`: real Unix/Named-Pipe
//! IPC, real PTY sessions driven by a self-re-exec Rust fake agent, multi-client
//! arbitration + RESYNC credit invariants, env isolation, OSC 7501 authority,
//! two-phase `AutoInputTxn` settle/preemption, and blocked-write/Ctrl+C faults.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orbit_protocol::{
    AutomaticInputPayload, ClientRole, ExternalSeatStatus, Frame, FrameKind, InjectWakeStatus,
    OSC_7501_CAPABILITY_REPLY, OpOutcome, ResizePayload, ResyncPayload, SessionAttachParams,
    SessionCreateParams, SessionInjectWakeParams, SessionReadScreenParams, SnapshotMode,
    TermLiveness, TermdEndpoint, WireColor,
};
use orbit_termd::{SeatRuntimeConfig, ServerConfig, TermdClient, TermdError};
use orbit_vt::{AlacrittyVtEngine, VtEngine};
use tokio::sync::watch;

const CHILD_ENV: &str = "ORBIT_T3_FAKE_AGENT";
const LOG_ENV: &str = "ORBIT_T3_FAKE_LOG";
static NEXT_ID: AtomicU64 = AtomicU64::new(0);
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------------------
// Child-side fake agent process (self-re-exec via `current_exe()`)
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[repr(C, align(8))]
struct Termios([u8; 256]);

#[cfg(unix)]
unsafe extern "C" {
    fn tcgetattr(fd: i32, termios_p: *mut Termios) -> i32;
    fn tcsetattr(fd: i32, optional_actions: i32, termios_p: *const Termios) -> i32;
    fn cfmakeraw(termios_p: *mut Termios);
}

fn enable_raw_mode() {
    #[cfg(unix)]
    {
        let mut termios = Termios([0u8; 256]);
        // SAFETY: aligned over-sized buffer filled by libc termios APIs.
        let rc = unsafe { tcgetattr(0, &mut termios) };
        if rc == 0 {
            // SAFETY: operates on the valid termios buffer above.
            unsafe {
                cfmakeraw(&mut termios);
                let _ = tcsetattr(0, 0, &termios);
            }
        }
    }
}

fn child_out(bytes: &[u8]) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(bytes);
    let _ = out.flush();
}

fn child_log(tag: &str, data: &str) {
    use std::io::Write;
    let Ok(path) = std::env::var(LOG_ENV) else {
        return;
    };
    let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(file, "{tag}:{data}");
}

fn child_log_hex(bytes: &[u8]) {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    child_log("RX", &s);
}

fn child_read_loop(wake_text: &str, modal_on_wake: bool, working_on_wake: bool) -> ! {
    use std::io::Read;
    let mut stdin = std::io::stdin();
    let mut buf = [0u8; 8192];
    let mut accumulated = Vec::new();
    loop {
        match stdin.read(&mut buf) {
            Ok(0) | Err(_) => std::thread::sleep(Duration::from_millis(50)),
            Ok(n) => {
                let chunk = &buf[..n];
                child_log_hex(chunk);
                accumulated.extend_from_slice(chunk);
                if modal_on_wake && contains_bytes(&accumulated, wake_text.as_bytes()) {
                    child_out(b"\r\n  1. Allow once\r\n  2. Deny\r\nEnter to select\r\n");
                    accumulated.clear();
                }
                if working_on_wake && contains_bytes(&accumulated, wake_text.as_bytes()) {
                    child_out(b"\x1b]7501;state=working:app=fake:id=t2\x1b\\");
                    accumulated.clear();
                }
            }
        }
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn run_fake_agent(mode: &str) -> ! {
    match mode {
        "survival" => {
            child_out(b"\x1b[2J\x1b[H\x1b[?2004h\x1b[>1u");
            let mut script = String::new();
            for i in 0..100 {
                if i % 2 == 0 {
                    script.push_str(&format!("\x1b[36msty-{i:03}\x1b[0m\r\n"));
                } else {
                    script.push_str(&format!("\x1b[1;31msty-{i:03}\x1b[0m\r\n"));
                }
            }
            child_out(script.as_bytes());
            child_log("READY", "1");
            child_read_loop("__never__", false, false);
        }
        "echo" => {
            use std::io::Read;
            child_out(b"\x1b[2J\x1b[H");
            child_log("READY", "1");
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 8192];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => std::thread::sleep(Duration::from_millis(50)),
                    Ok(n) => {
                        child_log_hex(&buf[..n]);
                        child_out(&buf[..n]);
                    }
                }
            }
        }
        "env_dump" => {
            for key in [
                "ORBIT_TERMD_TERM_ID",
                "ORBIT_TERMD_GENERATION",
                "ORBIT_TASK_ID",
                "ORBIT_SEAT_KEY",
                "ORBIT_SESSION_ID",
            ] {
                let val = std::env::var(key).unwrap_or_else(|_| "ABSENT".to_string());
                child_log("ENV", &format!("{key}={val}"));
            }
            for key in [
                "TMUX",
                "TMUX_PANE",
                "REX_BLOCK",
                "HERDR_PANE_ID",
                "HERDR_SESSION",
            ] {
                let val = std::env::var(key).unwrap_or_else(|_| "ABSENT".to_string());
                child_log("OUTER", &format!("{key}={val}"));
            }
            child_log("READY", "1");
            child_read_loop("__never__", false, false);
        }
        "cap_query" => {
            use std::io::Read;
            child_out(b"\x1b[2J\x1b[H\x1b]7501;?\x1b\\");
            child_log("READY", "1");
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 8192];
            let mut accumulated = Vec::new();
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => std::thread::sleep(Duration::from_millis(20)),
                    Ok(n) => {
                        child_log_hex(&buf[..n]);
                        accumulated.extend_from_slice(&buf[..n]);
                        if contains_bytes(&accumulated, OSC_7501_CAPABILITY_REPLY.as_bytes()) {
                            child_log("CAP_REPLY", "OK");
                            accumulated.clear();
                        }
                    }
                }
            }
        }
        "dim_codex" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H\xe2\x80\xba \x1b[2mAsk anything\x1b[0m");
            child_log("READY", "1");
            child_read_loop("__never__", false, false);
        }
        "draft_pi" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H\x1b]7577;idle;draft=1\x07> half typed human draft");
            child_log("READY", "1");
            child_read_loop("__never__", false, false);
        }
        "working_osc" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> \x1b]7501;state=working:app=fake:id=t1\x1b\\");
            child_log("READY", "1");
            child_read_loop("__never__", false, false);
        }
        "wake_log" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> ");
            child_log("READY", "1");
            child_read_loop("__never__", false, false);
        }
        "modal_on_wake" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> ");
            child_log("READY", "1");
            child_read_loop("TRIGGER_MODAL", true, false);
        }
        "working_on_wake" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> ");
            child_log("READY", "1");
            child_read_loop("TRIGGER_WORKING", false, true);
        }
        "blocked_resume" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> ");
            child_log("READY", "1");
            std::thread::sleep(Duration::from_millis(1500));
            child_read_loop("__never__", false, false);
        }
        "blocked_forever" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> ");
            child_log("READY", "1");
            std::thread::sleep(Duration::from_secs(30));
            std::process::exit(0);
        }
        _ => {
            child_log("ERR", &format!("unknown mode {mode}"));
            std::process::exit(2);
        }
    }
}

#[test]
fn fake_agent_child_entry() {
    let Ok(mode) = std::env::var(CHILD_ENV) else {
        return;
    };
    enable_raw_mode();
    run_fake_agent(&mode)
}

// ---------------------------------------------------------------------------
// Parent-side harness
// ---------------------------------------------------------------------------

struct TempArea {
    dir: PathBuf,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("orbit-t3-{tag}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct TestServer {
    endpoint: TermdEndpoint,
    shutdown_tx: watch::Sender<bool>,
    handle: Option<tokio::task::JoinHandle<()>>,
    pids: Arc<Mutex<Vec<u32>>>,
}

fn unique_endpoint(seq: u64) -> TermdEndpoint {
    #[cfg(unix)]
    {
        TermdEndpoint::UnixSocket {
            path: PathBuf::from(format!("/tmp/orbit-t3-{}-{seq}.sock", std::process::id())),
        }
    }
    #[cfg(windows)]
    {
        let _ = seq;
        TermdEndpoint::NamedPipe {
            name: format!(r"\\.\pipe\orbit-t3-{}", std::process::id()),
        }
    }
}

fn cleanup_endpoint(endpoint: &TermdEndpoint) {
    match endpoint {
        TermdEndpoint::UnixSocket { path } => {
            let _ = fs::remove_file(path);
            let mut pid = path.as_os_str().to_os_string();
            pid.push(".pid");
            let _ = fs::remove_file(PathBuf::from(pid));
            let mut lock = path.as_os_str().to_os_string();
            lock.push(".lock");
            let _ = fs::remove_file(PathBuf::from(lock));
        }
        TermdEndpoint::NamedPipe { .. } => {}
    }
}

impl TestServer {
    async fn start(seat_config: SeatRuntimeConfig) -> Self {
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let endpoint = unique_endpoint(seq);
        cleanup_endpoint(&endpoint);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let ep_task = endpoint.clone();
        let handle = tokio::spawn(async move {
            let cfg = ServerConfig {
                idle_timeout: None,
                seat_config,
                ..ServerConfig::default()
            };
            let _ = orbit_termd::serve(ep_task, cfg, shutdown_rx).await;
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(mut probe) =
                TermdClient::connect(&endpoint, "probe", ClientRole::Interactive).await
                && probe.ping().await.is_ok()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "termd server did not become ready"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self {
            endpoint,
            shutdown_tx,
            handle: Some(handle),
            pids: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn track_pid(&self, pid: Option<u32>) {
        if let Some(pid) = pid {
            self.pids.lock().unwrap().push(pid);
        }
    }

    async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.handle.take() {
            let _ = tokio::time::timeout(Duration::from_secs(3), handle).await;
        }
        for pid in self.pids.lock().unwrap().drain(..) {
            orbit_termd::platform::terminate_process_tree(pid);
        }
        cleanup_endpoint(&self.endpoint);
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        for pid in self.pids.lock().unwrap().drain(..) {
            orbit_termd::platform::terminate_process_tree(pid);
        }
        cleanup_endpoint(&self.endpoint);
    }
}

fn read_log(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

async fn wait_log_contains(path: &Path, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let text = read_log(path);
        if text.contains(needle) {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {needle:?} in log: {text:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn decode_rx(log: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for line in log.lines() {
        let Some(hex) = line.strip_prefix("RX:") else {
            continue;
        };
        let bytes = hex.as_bytes();
        let mut i = 0usize;
        while i + 1 < bytes.len() {
            let hi = (bytes[i] as char).to_digit(16);
            let lo = (bytes[i + 1] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push(((hi << 4) | lo) as u8);
            }
            i += 2;
        }
    }
    out
}

async fn create_fake_session(
    client: &mut TermdClient,
    temp: &TempArea,
    log: &Path,
    mode: &str,
    labels: BTreeMap<String, String>,
) -> (String, Option<u32>) {
    let exe = std::env::current_exe().unwrap();
    let mut env = BTreeMap::new();
    env.insert(CHILD_ENV.to_string(), mode.to_string());
    env.insert(LOG_ENV.to_string(), log.display().to_string());
    let created = client
        .create_session(&SessionCreateParams {
            cwd: temp.path().display().to_string(),
            argv: vec![
                exe.display().to_string(),
                "fake_agent_child_entry".to_string(),
                "--exact".to_string(),
                "--nocapture".to_string(),
                "--test-threads=1".to_string(),
            ],
            env,
            cols: 160,
            rows: 48,
            labels,
        })
        .await
        .expect("create session");
    assert_eq!(created.generation, 1);
    assert_eq!((created.cols, created.rows), (160, 48));
    (created.term_id, created.child_pid)
}

async fn attach_active(
    client: &mut TermdClient,
    term_id: &str,
    credit: u32,
    eligible: bool,
) -> orbit_protocol::SessionAttachResult {
    client
        .attach_session(&SessionAttachParams {
            term_id: term_id.to_string(),
            snapshot: SnapshotMode::None,
            initial_credit_bytes: credit,
            size_leader_eligible: eligible,
        })
        .await
        .expect("attach session")
}

async fn next_session_frame(client: &mut TermdClient, timeout: Duration) -> Option<Frame> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let frame = tokio::time::timeout(remaining, client.next_frame())
            .await
            .ok()?
            .ok()?;
        if frame.channel_id == 0 && frame.kind == FrameKind::ControlJson {
            continue;
        }
        return Some(frame);
    }
}

async fn wait_rx_contains(path: &Path, needle: &[u8], timeout: Duration) -> Vec<u8> {
    let deadline = Instant::now() + timeout;
    loop {
        let rx = decode_rx(&read_log(path));
        if contains_bytes(&rx, needle) {
            return rx;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for RX bytes {:?}; rx={:?}",
            String::from_utf8_lossy(needle),
            String::from_utf8_lossy(&rx)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_data_out_accumulated(
    client: &mut TermdClient,
    needle: &[u8],
    timeout: Duration,
) -> Vec<u8> {
    let deadline = Instant::now() + timeout;
    let mut acc = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            panic!(
                "timed out waiting for accumulated DATA_OUT containing {:?}",
                String::from_utf8_lossy(needle)
            );
        }
        let Some(frame) = next_session_frame(client, remaining).await else {
            panic!("connection closed waiting for DATA_OUT");
        };
        if frame.kind == FrameKind::DataOut {
            acc.extend_from_slice(&frame.payload);
            if contains_bytes(&acc, needle) {
                return acc;
            }
        }
    }
}

fn wake_input(
    op_id: &str,
    text: &str,
    seat_status: Option<ExternalSeatStatus>,
) -> AutomaticInputPayload {
    AutomaticInputPayload {
        ticket_id: format!("tk_{op_id}"),
        op_id: op_id.to_string(),
        text: text.to_string(),
        submit_cr: true,
        require_idle: true,
        require_empty_draft: true,
        quiet_window_ms: 0,
        seat_status,
    }
}

async fn inject_wake(
    client: &mut TermdClient,
    term_id: &str,
    generation: Option<u64>,
    input: AutomaticInputPayload,
) -> orbit_protocol::SessionInjectWakeResult {
    client
        .inject_wake(&SessionInjectWakeParams {
            term_id: term_id.to_string(),
            expected_generation: generation,
            input,
        })
        .await
        .expect("inject_wake rpc")
}

fn fast_seat_config() -> SeatRuntimeConfig {
    SeatRuntimeConfig {
        resize_coalesce: Duration::from_millis(20),
        pending_enter_settle: Duration::from_millis(120),
        auto_write_timeout: Duration::from_secs(2),
        ctrl_c_sigint_fallback: Duration::from_millis(120),
        scrollback_limit: 1000,
    }
}

#[tokio::test]
async fn client_detach_survival_and_state_restoration() {
    let _serial = SERIAL.lock().await;
    let temp = TempArea::new("survival");
    let log = temp.path().join("child.log");
    let server = TestServer::start(fast_seat_config()).await;

    let mut client1 = TermdClient::connect(&server.endpoint, "client-1", ClientRole::Interactive)
        .await
        .unwrap();
    let (term_id, pid) =
        create_fake_session(&mut client1, &temp, &log, "survival", BTreeMap::new()).await;
    server.track_pid(pid);
    wait_log_contains(&log, "READY:1", Duration::from_secs(5)).await;

    // Wait until the 100-line styled burst has been consumed into scrollback.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let page = client1
            .read_screen(&SessionReadScreenParams {
                term_id: term_id.clone(),
                start_abs_line: 0,
                rows: 1,
            })
            .await
            .unwrap();
        if page.history_end_line >= 40 {
            break;
        }
        assert!(Instant::now() < deadline, "history never accumulated");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // First connection attaches then abruptly closes (detach survival).
    let attached1 = attach_active(&mut client1, &term_id, 65_536, true).await;
    assert!(attached1.modes.bracketed_paste);
    assert_eq!(attached1.modes.kitty_keyboard_flags, 1);
    let _ = next_session_frame(&mut client1, Duration::from_secs(1)).await;
    drop(client1);
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Reconnect and verify the session survived with state intact.
    let mut client2 = TermdClient::connect(&server.endpoint, "client-2", ClientRole::Interactive)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let summary = client2.get_session(&term_id).await.unwrap();
        assert_eq!(summary.liveness, TermLiveness::Live);
        assert_eq!((summary.cols, summary.rows), (160, 48));
        if summary.attached_clients == 0 {
            assert_eq!(summary.generation, 1);
            break;
        }
        assert!(Instant::now() < deadline, "old client never detached");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let attached2 = client2
        .attach_session(&SessionAttachParams {
            term_id: term_id.clone(),
            snapshot: SnapshotMode::VtRender,
            initial_credit_bytes: 65_536,
            size_leader_eligible: true,
        })
        .await
        .unwrap();
    assert_eq!(attached2.generation, 1);
    assert!(attached2.modes.bracketed_paste);
    assert_eq!(attached2.modes.kitty_keyboard_flags, 1);
    assert!(attached2.history_end_line >= 40);

    // Initial snapshot replay arrives as DATA_OUT after the attach RPC.
    let snap_frame = next_session_frame(&mut client2, Duration::from_secs(2))
        .await
        .expect("initial snapshot frame");
    assert_eq!(snap_frame.kind, FrameKind::DataOut);
    assert_eq!(snap_frame.channel_id, attached2.channel_id);
    let mut snap_vt = AlacrittyVtEngine::new(160, 48);
    snap_vt.feed_bytes(&snap_frame.payload);
    let snapshot_text = snap_vt.plain_text_viewport().join("\n");
    assert!(
        snapshot_text.contains("sty-099"),
        "snapshot missing tail line: {snapshot_text:?}"
    );

    // Styled scrollback spans are preserved via session.read_screen.
    let page = client2
        .read_screen(&SessionReadScreenParams {
            term_id: term_id.clone(),
            start_abs_line: 0,
            rows: 5,
        })
        .await
        .unwrap();
    assert!(!page.truncated);
    assert_eq!(page.earliest_available_line, 0);
    assert_eq!(page.rows.len(), 5);
    assert_eq!(page.rows[0].abs_line, 0);
    let row_for = |wanted: &str| {
        page.rows
            .iter()
            .find(|row| row.spans.first().is_some_and(|sp| sp.text == wanted))
            .unwrap_or_else(|| panic!("missing history row {wanted} in {:?}", page.rows))
    };
    let row0 = row_for("sty-000");
    assert_eq!(row0.spans[0].fg, WireColor::Indexed(6));
    let row1 = row_for("sty-001");
    assert_eq!(row1.spans[0].fg, WireColor::Indexed(1));
    assert_ne!(row1.spans[0].attrs & 1, 0, "bold flag preserved");
    assert_eq!(row1.abs_line, row0.abs_line + 1);

    server.shutdown().await;
}

#[tokio::test]
async fn multi_client_channel_arbitration_and_resync_credit_invariant() {
    let _serial = SERIAL.lock().await;
    let temp = TempArea::new("multi");
    let log = temp.path().join("child.log");
    let server = TestServer::start(fast_seat_config()).await;

    let mut leader = TermdClient::connect(&server.endpoint, "leader-a", ClientRole::Interactive)
        .await
        .unwrap();
    let (term_id, pid) =
        create_fake_session(&mut leader, &temp, &log, "echo", BTreeMap::new()).await;
    server.track_pid(pid);
    wait_log_contains(&log, "READY:1", Duration::from_secs(5)).await;

    let attached_a = attach_active(&mut leader, &term_id, 262_144, true).await;
    assert_eq!(attached_a.channel_id, 1);
    assert_eq!(
        attached_a.size_control.action,
        orbit_protocol::SizeControlAction::Grant
    );
    assert_eq!(
        attached_a.size_control.leader_client_id.as_deref(),
        Some("leader-a")
    );

    let mut viewer = TermdClient::connect(&server.endpoint, "viewer-b", ClientRole::Interactive)
        .await
        .unwrap();
    let attached_b = attach_active(&mut viewer, &term_id, 65_536, false).await;
    // Both connections allocated channel_id == 1 without collision.
    assert_eq!(attached_b.channel_id, 1);
    assert_eq!(
        attached_b.size_control.action,
        orbit_protocol::SizeControlAction::Status
    );
    assert_eq!(
        attached_b.size_control.leader_client_id.as_deref(),
        Some("leader-a")
    );

    // Ineligible interactive client cannot claim Size Leader.
    match viewer.claim_size_leader(1).await {
        Err(TermdError::Rpc { code, .. }) => assert_eq!(code, -32001),
        other => panic!("expected forbidden claim, got {other:?}"),
    }

    // Ineligible interactive client CAN send DATA_IN (echoed back through the PTY).
    viewer
        .send_frame(&Frame::data_in(1, b"viewer-typed".to_vec()).unwrap())
        .await
        .unwrap();
    wait_data_out_accumulated(&mut viewer, b"viewer-typed", Duration::from_secs(2)).await;

    // Ineligible RESIZE is ignored and never shrinks the PTY.
    viewer
        .send_frame(
            &Frame::resize(
                1,
                ResizePayload {
                    cols: 70,
                    rows: 20,
                    pixel_w: 560,
                    pixel_h: 320,
                },
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let summary = leader.get_session(&term_id).await.unwrap();
    assert_eq!((summary.cols, summary.rows), (160, 48));

    // Stalled observer with zero credit gets coalesced without blocking the fast leader.
    let mut observer = TermdClient::connect(&server.endpoint, "stalled-obs", ClientRole::Observer)
        .await
        .unwrap();
    let attached_c = attach_active(&mut observer, &term_id, 0, false).await;
    assert_eq!(attached_c.channel_id, 1);
    assert_eq!(
        attached_c.size_control.leader_client_id.as_deref(),
        Some("leader-a")
    );
    match observer.claim_size_leader(1).await {
        Err(TermdError::Rpc { code, .. }) => assert_eq!(code, -32001),
        other => panic!("expected observer forbidden, got {other:?}"),
    }

    // Fast leader produces 4 KiB output while observer has zero credit.
    let bulk = vec![b'X'; 4096];
    leader
        .send_frame(&Frame::data_in(1, bulk.clone()).unwrap())
        .await
        .unwrap();
    let leader_out = wait_data_out_accumulated(&mut leader, &bulk, Duration::from_secs(3)).await;
    assert!(leader_out.windows(4096).any(|w| w == bulk.as_slice()));
    // Observer receives no DATA_OUT while resync is pending.
    assert!(
        next_session_frame(&mut observer, Duration::from_millis(120))
            .await
            .is_none(),
        "stalled observer must not get DATA_OUT before resync credit"
    );

    // Tiny CREDIT(64) must NOT emit RESYNC (prevents blank-screen deadlock).
    observer
        .send_frame(&Frame::credit(1, 64).unwrap())
        .await
        .unwrap();
    let tiny = next_session_frame(&mut observer, Duration::from_millis(200)).await;
    assert!(
        tiny.as_ref().is_none_or(|f| f.kind != FrameKind::Resync),
        "tiny credit must not emit RESYNC: {tiny:?}"
    );

    // Sufficient CREDIT emits RESYNC (0x0B) immediately followed by fresh DATA_OUT snapshot.
    observer
        .send_frame(&Frame::credit(1, 65_536).unwrap())
        .await
        .unwrap();
    let first = next_session_frame(&mut observer, Duration::from_secs(2))
        .await
        .expect("expected RESYNC frame");
    assert_eq!(first.kind, FrameKind::Resync, "first frame must be RESYNC");
    assert_eq!(first.channel_id, 1);
    let payload: ResyncPayload = first.decode_json().unwrap();
    assert_eq!(payload.generation, 1);
    assert_eq!((payload.cols, payload.rows), (160, 48));
    assert!(payload.snapshot_bytes > 0);
    assert!(payload.modes.show_cursor);

    let next = next_session_frame(&mut observer, Duration::from_secs(2))
        .await
        .expect("expected DATA_OUT snapshot after RESYNC");
    assert_eq!(next.kind, FrameKind::DataOut);
    assert_eq!(next.channel_id, 1);
    assert_eq!(next.payload.len(), payload.snapshot_bytes);
    let mut vt = AlacrittyVtEngine::new(160, 48);
    vt.feed_bytes(&next.payload);
    assert!(
        vt.plain_text_viewport()
            .iter()
            .any(|line| line.contains("XXXX")),
        "snapshot missing echoed X payload"
    );

    server.shutdown().await;
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn set(pairs: &[(&'static str, &str)]) -> Self {
        let mut saved = Vec::new();
        for (key, val) in pairs {
            saved.push((*key, std::env::var_os(key)));
            // SAFETY: all tests in this binary are serialized by SERIAL.
            unsafe { std::env::set_var(key, val) };
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: all tests in this binary are serialized by SERIAL.
        unsafe {
            for (key, old) in &self.saved {
                match old {
                    Some(val) => std::env::set_var(key, val),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

#[tokio::test]
async fn spawned_child_env_isolation_from_outer_multiplexers() {
    let _serial = SERIAL.lock().await;
    let temp = TempArea::new("env");
    let log = temp.path().join("child.log");
    let _guard = EnvGuard::set(&[
        ("TMUX", "/tmp/tmux-outer,123,0"),
        ("TMUX_PANE", "%99"),
        ("REX_BLOCK", "block:outer"),
        ("HERDR_PANE_ID", "outer-pane"),
        ("HERDR_SESSION", "outer-session"),
    ]);
    let server = TestServer::start(fast_seat_config()).await;
    let mut client = TermdClient::connect(&server.endpoint, "env-client", ClientRole::Interactive)
        .await
        .unwrap();
    let exe = std::env::current_exe().unwrap();
    let mut env = BTreeMap::new();
    env.insert(CHILD_ENV.to_string(), "env_dump".to_string());
    env.insert(LOG_ENV.to_string(), log.display().to_string());
    // Caller-provided env must not be allowed to smuggle stripped mux vars.
    env.insert("TMUX_PANE".to_string(), "inner-smuggled".to_string());
    let mut labels = BTreeMap::new();
    labels.insert("orbit_task_id".to_string(), "task_env".to_string());
    labels.insert("orbit_seat_key".to_string(), "executor".to_string());
    labels.insert("orbit_session_id".to_string(), "executor/env-1".to_string());
    labels.insert("harness".to_string(), "pi".to_string());
    let created = client
        .create_session(&SessionCreateParams {
            cwd: temp.path().display().to_string(),
            argv: vec![
                exe.display().to_string(),
                "fake_agent_child_entry".to_string(),
                "--exact".to_string(),
                "--nocapture".to_string(),
                "--test-threads=1".to_string(),
            ],
            env,
            cols: 160,
            rows: 48,
            labels,
        })
        .await
        .unwrap();
    server.track_pid(created.child_pid);
    let text = wait_log_contains(&log, "OUTER:HERDR_SESSION=", Duration::from_secs(5)).await;
    assert!(
        text.contains(&format!("ENV:ORBIT_TERMD_TERM_ID={}", created.term_id)),
        "{text}"
    );
    assert!(text.contains("ENV:ORBIT_TERMD_GENERATION=1"), "{text}");
    assert!(text.contains("ENV:ORBIT_TASK_ID=task_env"), "{text}");
    assert!(text.contains("ENV:ORBIT_SEAT_KEY=executor"), "{text}");
    assert!(
        text.contains("ENV:ORBIT_SESSION_ID=executor/env-1"),
        "{text}"
    );
    for outer in [
        "OUTER:TMUX=ABSENT",
        "OUTER:TMUX_PANE=ABSENT",
        "OUTER:REX_BLOCK=ABSENT",
        "OUTER:HERDR_PANE_ID=ABSENT",
        "OUTER:HERDR_SESSION=ABSENT",
    ] {
        assert!(text.contains(outer), "missing {outer} in {text}");
    }

    server.shutdown().await;
}

#[tokio::test]
async fn osc_7501_capability_reply_and_dim_safe_screen_guard() {
    let _serial = SERIAL.lock().await;
    let temp = TempArea::new("osc");
    let server = TestServer::start(fast_seat_config()).await;

    let mut interactive =
        TermdClient::connect(&server.endpoint, "creator", ClientRole::Interactive)
            .await
            .unwrap();
    let mut orchestrator = TermdClient::connect(&server.endpoint, "orch", ClientRole::Orchestrator)
        .await
        .unwrap();

    // 1. OSC 7501 `?` capability query receives the mandatory capability reply.
    let log_cap = temp.path().join("cap.log");
    let (cap_term, pid) = create_fake_session(
        &mut interactive,
        &temp,
        &log_cap,
        "cap_query",
        BTreeMap::new(),
    )
    .await;
    server.track_pid(pid);
    wait_log_contains(&log_cap, "CAP_REPLY:OK", Duration::from_secs(5)).await;

    // 2. Dim Codex placeholder must NOT trigger draft_wait; wake delivers cleanly.
    let log_dim = temp.path().join("dim.log");
    let mut labels = BTreeMap::new();
    labels.insert("harness".to_string(), "codex".to_string());
    let (dim_term, pid) =
        create_fake_session(&mut interactive, &temp, &log_dim, "dim_codex", labels).await;
    server.track_pid(pid);
    wait_log_contains(&log_dim, "READY:1", Duration::from_secs(5)).await;
    // Give the VT a moment to receive the placeholder frame.
    tokio::time::sleep(Duration::from_millis(80)).await;
    let res = inject_wake(
        &mut orchestrator,
        &dim_term,
        Some(1),
        wake_input("op_dim", "WAKE_DIM_OK", None),
    )
    .await;
    assert_eq!(res.status, InjectWakeStatus::Delivered);
    assert_eq!(res.recorded_status, Some(OpOutcome::Written));
    let rx = decode_rx(&wait_log_contains(&log_dim, "RX:", Duration::from_secs(3)).await);
    assert!(contains_bytes(&rx, b"WAKE_DIM_OK"));
    assert!(contains_bytes(&rx, b"\r"));

    // 3. Non-dim real draft defers DraftWaitDeferred and writes nothing.
    let log_draft = temp.path().join("draft.log");
    let mut labels = BTreeMap::new();
    labels.insert("harness".to_string(), "pi".to_string());
    let (draft_term, pid) = create_fake_session(
        &mut interactive,
        &temp,
        &log_draft,
        "draft_pi",
        labels.clone(),
    )
    .await;
    server.track_pid(pid);
    wait_log_contains(&log_draft, "READY:1", Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let draft_res = inject_wake(
        &mut orchestrator,
        &draft_term,
        Some(1),
        wake_input("op_draft", "WAKE_DRAFT", None),
    )
    .await;
    assert_eq!(draft_res.status, InjectWakeStatus::DraftWaitDeferred);
    assert_eq!(draft_res.recorded_status, None);
    assert!(decode_rx(&read_log(&log_draft)).is_empty());

    // 4. OSC 7501 working defers BusyDeferred.
    let log_work = temp.path().join("working.log");
    let (work_term, pid) =
        create_fake_session(&mut interactive, &temp, &log_work, "working_osc", labels).await;
    server.track_pid(pid);
    wait_log_contains(&log_work, "READY:1", Duration::from_secs(5)).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let summary = orchestrator.get_session(&work_term).await.unwrap();
        if summary
            .osc_7501_summary
            .as_deref()
            .is_some_and(|s| s.starts_with("working"))
        {
            break;
        }
        assert!(Instant::now() < deadline, "OSC 7501 working never observed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let busy_res = inject_wake(
        &mut orchestrator,
        &work_term,
        Some(1),
        wake_input("op_busy", "WAKE_BUSY", None),
    )
    .await;
    assert_eq!(busy_res.status, InjectWakeStatus::BusyDeferred);
    assert_eq!(busy_res.recorded_status, None);
    assert!(decode_rx(&read_log(&log_work)).is_empty());

    let _ = cap_term;
    server.shutdown().await;
}

#[tokio::test]
async fn auto_input_txn_pending_enter_settle_and_preemption_matrix() {
    let _serial = SERIAL.lock().await;
    let temp = TempArea::new("auto-txn");
    let config = SeatRuntimeConfig {
        resize_coalesce: Duration::from_millis(20),
        pending_enter_settle: Duration::from_millis(400),
        auto_write_timeout: Duration::from_secs(3),
        ctrl_c_sigint_fallback: Duration::from_millis(120),
        scrollback_limit: 1000,
    };
    let server = TestServer::start(config).await;

    let mut interactive =
        TermdClient::connect(&server.endpoint, "creator", ClientRole::Interactive)
            .await
            .unwrap();
    let mut orch1 = TermdClient::connect(&server.endpoint, "orch-1", ClientRole::Orchestrator)
        .await
        .unwrap();
    let mut orch2 = TermdClient::connect(&server.endpoint, "orch-2", ClientRole::Orchestrator)
        .await
        .unwrap();

    // 1. Clean wake succeeds, duplicate op_id returns Written, wrong generation fails closed.
    let log_clean = temp.path().join("clean.log");
    let (clean_term, pid) = create_fake_session(
        &mut interactive,
        &temp,
        &log_clean,
        "wake_log",
        BTreeMap::new(),
    )
    .await;
    server.track_pid(pid);
    wait_log_contains(&log_clean, "READY:1", Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let wrong_gen = inject_wake(
        &mut orch1,
        &clean_term,
        Some(999),
        wake_input("op_wrong_gen", "WAKE_SHOULD_NOT_APPEAR", None),
    )
    .await;
    assert_eq!(wrong_gen.status, InjectWakeStatus::GenerationMismatch);
    assert_eq!(wrong_gen.recorded_status, None);
    assert!(decode_rx(&read_log(&log_clean)).is_empty());

    let clean = inject_wake(
        &mut orch1,
        &clean_term,
        Some(1),
        wake_input("op_clean", "WAKE_CLEAN", None),
    )
    .await;
    assert_eq!(clean.status, InjectWakeStatus::Delivered);
    assert_eq!(clean.recorded_status, Some(OpOutcome::Written));
    let log_text = wait_log_contains(&log_clean, "RX:", Duration::from_secs(3)).await;
    let rx = decode_rx(&log_text);
    assert!(contains_bytes(&rx, b"WAKE_CLEAN"));
    let pos = rx
        .windows(b"WAKE_CLEAN".len())
        .position(|w| w == b"WAKE_CLEAN")
        .unwrap();
    assert!(
        rx[pos..].contains(&b'\r'),
        "clean wake must submit CR after text, rx={rx:?}"
    );
    let dup = inject_wake(
        &mut orch1,
        &clean_term,
        Some(1),
        wake_input("op_clean", "WAKE_CLEAN", None),
    )
    .await;
    assert_eq!(dup.status, InjectWakeStatus::DuplicateOp);
    assert_eq!(dup.recorded_status, Some(OpOutcome::Written));
    let op_res = orch1
        .get_op_result(&orbit_protocol::SessionGetOpResultParams {
            term_id: clean_term.clone(),
            op_id: "op_clean".to_string(),
            expected_generation: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(op_res.outcome, Some(OpOutcome::Written));

    // 2. Human DATA_IN arriving during PendingEnter withholds CR and returns Aborted.
    let log_human = temp.path().join("human.log");
    let (human_term, pid) = create_fake_session(
        &mut interactive,
        &temp,
        &log_human,
        "wake_log",
        BTreeMap::new(),
    )
    .await;
    server.track_pid(pid);
    wait_log_contains(&log_human, "READY:1", Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let mut human_io = TermdClient::connect(&server.endpoint, "human-io", ClientRole::Interactive)
        .await
        .unwrap();
    let human_attach = attach_active(&mut human_io, &human_term, 16_384, false).await;
    assert_eq!(human_attach.channel_id, 1);

    let ep = server.endpoint.clone();
    let human_term_for_task = human_term.clone();
    let inject_task = tokio::spawn(async move {
        let mut orch = TermdClient::connect(&ep, "orch-human", ClientRole::Orchestrator)
            .await
            .unwrap();
        inject_wake(
            &mut orch,
            &human_term_for_task,
            Some(1),
            wake_input("op_human", "WAKE_HUMAN_PART", None),
        )
        .await
    });
    wait_log_contains(&log_human, "RX:", Duration::from_secs(2)).await;
    human_io
        .send_frame(&Frame::data_in(1, b"HUMAN_KEEP".to_vec()).unwrap())
        .await
        .unwrap();
    let human_res = tokio::time::timeout(Duration::from_secs(5), inject_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(human_res.status, InjectWakeStatus::Aborted);
    assert_eq!(human_res.recorded_status, Some(OpOutcome::Aborted));
    let rx = wait_rx_contains(&log_human, b"HUMAN_KEEP", Duration::from_secs(3)).await;
    assert!(contains_bytes(&rx, b"WAKE_HUMAN_PART"));
    assert!(contains_bytes(&rx, b"HUMAN_KEEP"));
    assert!(
        !rx.contains(&b'\r'),
        "human preemption must withhold CR, rx={:?}",
        String::from_utf8_lossy(&rx)
    );
    let dup_human = inject_wake(
        &mut orch1,
        &human_term,
        Some(1),
        wake_input("op_human", "WAKE_HUMAN_PART", None),
    )
    .await;
    assert_eq!(dup_human.status, InjectWakeStatus::DuplicateOp);
    assert_eq!(dup_human.recorded_status, Some(OpOutcome::Aborted));

    // 3. Mid-settle modal prompt or OSC 7501 working flip withholds CR -> Aborted.
    for (mode, trigger_text, op_id) in [
        ("modal_on_wake", "TRIGGER_MODAL", "op_modal"),
        ("working_on_wake", "TRIGGER_WORKING", "op_working"),
    ] {
        let log_path = temp.path().join(format!("{mode}.log"));
        let (term, pid) =
            create_fake_session(&mut interactive, &temp, &log_path, mode, BTreeMap::new()).await;
        server.track_pid(pid);
        wait_log_contains(&log_path, "READY:1", Duration::from_secs(5)).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        let res = inject_wake(
            &mut orch1,
            &term,
            Some(1),
            wake_input(op_id, &format!("{trigger_text} wake text"), None),
        )
        .await;
        assert_eq!(
            res.status,
            InjectWakeStatus::Aborted,
            "mode {mode} should abort during settle"
        );
        assert_eq!(res.recorded_status, Some(OpOutcome::Aborted));
        let rx = decode_rx(&read_log(&log_path));
        assert!(contains_bytes(&rx, trigger_text.as_bytes()));
        assert!(
            !rx.contains(&b'\r'),
            "mode {mode} must withhold CR, rx={:?}",
            String::from_utf8_lossy(&rx)
        );
    }

    // 4. Concurrent 2nd inject_wake while 1st is in PendingEnter -> BusyDeferred, not poisoned.
    let log_conc = temp.path().join("concurrent.log");
    let (conc_term, pid) = create_fake_session(
        &mut interactive,
        &temp,
        &log_conc,
        "wake_log",
        BTreeMap::new(),
    )
    .await;
    server.track_pid(pid);
    wait_log_contains(&log_conc, "READY:1", Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let ep = server.endpoint.clone();
    let conc_ep = conc_term.clone();
    let first_task = tokio::spawn(async move {
        let mut orch = TermdClient::connect(&ep, "orch-first", ClientRole::Orchestrator)
            .await
            .unwrap();
        inject_wake(
            &mut orch,
            &conc_ep,
            Some(1),
            wake_input("op_first", "WAKE_FIRST", None),
        )
        .await
    });
    wait_log_contains(&log_conc, "RX:", Duration::from_secs(2)).await;
    let second = inject_wake(
        &mut orch2,
        &conc_term,
        Some(1),
        wake_input("op_second", "WAKE_SECOND", None),
    )
    .await;
    assert_eq!(second.status, InjectWakeStatus::BusyDeferred);
    assert_eq!(second.recorded_status, None);
    let second_op = orch2
        .get_op_result(&orbit_protocol::SessionGetOpResultParams {
            term_id: conc_term.clone(),
            op_id: "op_second".to_string(),
            expected_generation: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(
        second_op.outcome, None,
        "BusyDeferred must not poison op_id"
    );

    let first = tokio::time::timeout(Duration::from_secs(5), first_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.status, InjectWakeStatus::Delivered);
    assert_eq!(first.recorded_status, Some(OpOutcome::Written));

    // Retrying op_second after settle succeeds (it was never poisoned).
    let second_retry = inject_wake(
        &mut orch2,
        &conc_term,
        Some(1),
        wake_input("op_second", "WAKE_SECOND", None),
    )
    .await;
    assert_eq!(second_retry.status, InjectWakeStatus::Delivered);
    let rx = wait_rx_contains(&log_conc, b"WAKE_SECOND", Duration::from_secs(3)).await;
    assert!(contains_bytes(&rx, b"WAKE_FIRST"));
    assert!(contains_bytes(&rx, b"WAKE_SECOND"));

    server.shutdown().await;
}

#[tokio::test]
async fn blocked_pty_write_timeout_and_priority_ctrl_c() {
    let _serial = SERIAL.lock().await;
    let temp = TempArea::new("blocked");
    let config = SeatRuntimeConfig {
        resize_coalesce: Duration::from_millis(20),
        pending_enter_settle: Duration::from_millis(120),
        auto_write_timeout: Duration::from_millis(300),
        ctrl_c_sigint_fallback: Duration::from_millis(120),
        scrollback_limit: 1000,
    };
    let server = TestServer::start(config).await;

    let mut interactive =
        TermdClient::connect(&server.endpoint, "creator", ClientRole::Interactive)
            .await
            .unwrap();
    let mut orch = TermdClient::connect(&server.endpoint, "orch", ClientRole::Orchestrator)
        .await
        .unwrap();

    // Part A: blocked write past auto_write_timeout -> Uncertain, no stray CR after resume.
    let log_blocked = temp.path().join("blocked.log");
    let (blocked_term, pid) = create_fake_session(
        &mut interactive,
        &temp,
        &log_blocked,
        "blocked_resume",
        BTreeMap::new(),
    )
    .await;
    server.track_pid(pid);
    wait_log_contains(&log_blocked, "READY:1", Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let huge_text = "A".repeat(64 * 1024);
    let blocked_res = tokio::time::timeout(
        Duration::from_secs(5),
        inject_wake(
            &mut orch,
            &blocked_term,
            Some(1),
            wake_input("op_blocked", &huge_text, None),
        ),
    )
    .await
    .expect("blocked inject_wake should time out quickly");
    assert_eq!(blocked_res.status, InjectWakeStatus::Uncertain);
    assert_eq!(blocked_res.recorded_status, Some(OpOutcome::Uncertain));
    let op_res = orch
        .get_op_result(&orbit_protocol::SessionGetOpResultParams {
            term_id: blocked_term.clone(),
            op_id: "op_blocked".to_string(),
            expected_generation: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(op_res.outcome, Some(OpOutcome::Uncertain));

    // Duplicate op_id must never auto-retry the uncertain delivery.
    let dup_blocked = inject_wake(
        &mut orch,
        &blocked_term,
        Some(1),
        wake_input("op_blocked", &huge_text, None),
    )
    .await;
    assert_eq!(dup_blocked.status, InjectWakeStatus::DuplicateOp);
    assert_eq!(dup_blocked.recorded_status, Some(OpOutcome::Uncertain));

    // Child resumes reading after 1.5 s: partial text may arrive but NEVER a stray CR.
    wait_log_contains(&log_blocked, "RX:", Duration::from_secs(4)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let rx = decode_rx(&read_log(&log_blocked));
    assert!(!rx.is_empty(), "partial bytes should have been delivered");
    assert!(
        !rx.contains(&b'\r'),
        "timed-out automatic write must never emit stray CR"
    );

    // Part B: DATA_IN 0x03 interrupts a blocked child cleanly (priority lane + SIGINT fallback).
    let log_forever = temp.path().join("forever.log");
    let (forever_term, pid) = create_fake_session(
        &mut interactive,
        &temp,
        &log_forever,
        "blocked_forever",
        BTreeMap::new(),
    )
    .await;
    server.track_pid(pid);
    wait_log_contains(&log_forever, "READY:1", Duration::from_secs(5)).await;
    let mut ctrl_io = TermdClient::connect(&server.endpoint, "ctrl-c-io", ClientRole::Interactive)
        .await
        .unwrap();
    let ctrl_attach = attach_active(&mut ctrl_io, &forever_term, 16_384, false).await;
    assert_eq!(ctrl_attach.channel_id, 1);

    let ep = server.endpoint.clone();
    let forever_for_task = forever_term.clone();
    let inflight = tokio::spawn(async move {
        let mut orch_bg = TermdClient::connect(&ep, "orch-ctrl-c", ClientRole::Orchestrator)
            .await
            .unwrap();
        inject_wake(
            &mut orch_bg,
            &forever_for_task,
            Some(1),
            wake_input("op_ctrl_c", &"B".repeat(64 * 1024), None),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(250)).await;
    ctrl_io
        .send_frame(&Frame::data_in(1, vec![0x03]).unwrap())
        .await
        .unwrap();

    let result = tokio::time::timeout(Duration::from_secs(5), inflight)
        .await
        .expect("ctrl-c should terminate blocked auto-wake")
        .unwrap();
    assert!(
        matches!(
            result.status,
            InjectWakeStatus::Exited | InjectWakeStatus::Uncertain
        ),
        "unexpected blocked ctrl-c result: {result:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let summary = interactive.get_session(&forever_term).await.unwrap();
        if summary.liveness == TermLiveness::Exited {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "blocked child survived Ctrl+C: {summary:?}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    server.shutdown().await;
}

#[tokio::test]
async fn outbox_backpressure_reserves_resync_batch_atomically_and_marks_resync_on_full_queue() {
    let temp = TempArea::new("outbox-backpressure");
    let log_path = temp.path().join("outbox.log");
    let (events_tx, _events_rx) = tokio::sync::broadcast::channel(16);

    let mut env = BTreeMap::new();
    env.insert(CHILD_ENV.to_string(), "echo".to_string());
    env.insert(LOG_ENV.to_string(), log_path.display().to_string());
    let params = SessionCreateParams {
        cwd: temp.path().display().to_string(),
        argv: vec![
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            "--exact".to_string(),
            "fake_agent_child_entry".to_string(),
            "--nocapture".to_string(),
        ],
        env,
        cols: 80,
        rows: 24,
        labels: BTreeMap::new(),
    };
    let (handle, created) = orbit_termd::spawn_seat(
        "term_outbox".to_string(),
        1,
        params,
        SeatRuntimeConfig::default(),
        events_tx,
    )
    .unwrap();
    wait_log_contains(&log_path, "READY:1", Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Attach with a 2-slot bounded outbox and zero initial credit so resync is required.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Frame>(2);
    let slot = orbit_protocol::ClientSlotKey::new(7, 1);
    let attach = handle
        .attach(
            slot,
            "tight-outbox".to_string(),
            ClientRole::Interactive,
            SessionAttachParams {
                term_id: created.term_id.clone(),
                snapshot: SnapshotMode::VtRender,
                initial_credit_bytes: 0,
                size_leader_eligible: false,
            },
            tx.clone(),
        )
        .await
        .unwrap();
    assert_eq!(attach.result.channel_id, 1);
    assert!(attach.initial_snapshot.is_none());

    // Pre-fill 1 of the 2 outbox slots so only 1 slot remains free (RESYNC + DATA_OUT needs 2).
    tx.try_send(Frame::focus(1, false).unwrap()).unwrap();
    handle.credit(slot, 65_536).await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Only our sentinel Focus frame should be in the queue (1 slot still free):
    // NO lone RESYNC was emitted while only 1 slot was free!
    assert_eq!(
        tx.capacity(),
        1,
        "1-slot-free outbox must NOT emit a lone RESYNC without its snapshot"
    );
    let first = rx.try_recv().expect("sentinel frame");
    assert_eq!(first.kind, FrameKind::Focus);

    // Draining the sentinel alone (with NO extra Credit frame!) wakes the capacity waiter,
    // which atomically reserves both slots and delivers RESYNC followed by DATA_OUT snapshot.
    let resync_frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("resync frame timeout after outbox drain")
        .expect("resync frame");
    assert_eq!(resync_frame.kind, FrameKind::Resync);
    let snap_frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("snapshot frame timeout after outbox drain")
        .expect("snapshot frame");
    assert_eq!(snap_frame.kind, FrameKind::DataOut);
    assert!(!snap_frame.payload.is_empty());

    // Now test the live output queue-full path: fill BOTH outbox slots so live PTY output
    // cannot enqueue, trigger live echo, then drain both sentinels without sending any extra
    // Credit. Unsent live bytes must be refunded and capacity availability must deliver RESYNC + DATA_OUT.
    tx.try_send(Frame::focus(1, false).unwrap()).unwrap();
    tx.try_send(Frame::focus(1, true).unwrap()).unwrap();
    // Send interactive data so the fake agent echoes output while outbox is completely full.
    handle
        .data_in(slot, b"echo-live-full\n".to_vec())
        .await
        .expect("interactive data_in");
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(rx.try_recv().expect("sentinel 1").kind, FrameKind::Focus);
    assert_eq!(rx.try_recv().expect("sentinel 2").kind, FrameKind::Focus);
    // Outbox drain alone triggers ordered RESYNC + DATA_OUT with no leaked credit.
    let resync2 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("live queue-full resync timeout")
        .expect("live queue-full resync");
    assert_eq!(resync2.kind, FrameKind::Resync);
    let snap2 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("live queue-full snapshot timeout")
        .expect("live queue-full snapshot");
    assert_eq!(snap2.kind, FrameKind::DataOut);
    assert!(!snap2.payload.is_empty());

    let _ = handle.terminate().await;
}

#[tokio::test]
async fn writer_high_priority_queue_is_bounded_without_evicting_human_or_ctrl_c() {
    use std::io::Write;
    use std::sync::{Arc, Condvar, Mutex};

    struct BlockingWriter {
        gate: Arc<(Mutex<bool>, Condvar)>,
        written: Arc<Mutex<Vec<u8>>>,
    }
    impl Write for BlockingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let (lock, cv) = &*self.gate;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            self.written.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let written = Arc::new(Mutex::new(Vec::new()));
    let handle = orbit_termd::PtyWriterHandle::spawn(
        "term_bound",
        Box::new(BlockingWriter {
            gate: Arc::clone(&gate),
            written: Arc::clone(&written),
        }),
    );

    // Job 0 occupies the writer thread inside `write()`.
    let first = handle.submit(orbit_termd::WriteJobKind::Human, b"FIRST".to_vec(), None);
    assert!(first.accepted);
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Fill the high_priority queue to its cap with Human jobs.
    let mut queued = Vec::new();
    for i in 0..256 {
        let sub = handle.submit(
            orbit_termd::WriteJobKind::Human,
            format!("H{i}").into_bytes(),
            None,
        );
        assert!(sub.accepted, "job {i} should fit within cap");
        queued.push(sub);
    }

    // Overflow Human and PriorityCtrlC jobs must be rejected explicitly (QueueFull)
    // WITHOUT silently evicting the earlier Human jobs.
    let overflow_human = handle.submit(orbit_termd::WriteJobKind::Human, b"OVER".to_vec(), None);
    assert!(!overflow_human.accepted);
    assert!(matches!(
        overflow_human.outcome_rx.await.unwrap(),
        orbit_termd::WriteOutcome::QueueFull { .. }
    ));

    let overflow_ctrl_c = handle.submit(orbit_termd::WriteJobKind::PriorityCtrlC, vec![0x03], None);
    assert!(!overflow_ctrl_c.accepted);
    assert!(matches!(
        overflow_ctrl_c.outcome_rx.await.unwrap(),
        orbit_termd::WriteOutcome::QueueFull { .. }
    ));

    // Unblock writer and verify the very first queued Human job ("H0") was NOT evicted.
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    assert!(matches!(
        first.outcome_rx.await.unwrap(),
        orbit_termd::WriteOutcome::Completed { .. }
    ));
    assert!(matches!(
        queued.remove(0).outcome_rx.await.unwrap(),
        orbit_termd::WriteOutcome::Completed { .. }
    ));
    handle.shutdown();
}

#[tokio::test]
async fn credit_needed_rearms_for_growing_snapshot_and_retries_on_full_outbox() {
    let temp = TempArea::new("growing-snap-credit");
    let log_path = temp.path().join("growing.log");
    let (events_tx, _events_rx) = tokio::sync::broadcast::channel(16);

    let mut env = BTreeMap::new();
    env.insert(CHILD_ENV.to_string(), "echo".to_string());
    env.insert(LOG_ENV.to_string(), log_path.display().to_string());
    let params = SessionCreateParams {
        cwd: temp.path().display().to_string(),
        argv: vec![
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            "--exact".to_string(),
            "fake_agent_child_entry".to_string(),
            "--nocapture".to_string(),
        ],
        env,
        cols: 80,
        rows: 24,
        labels: BTreeMap::new(),
    };
    let (handle, created) = orbit_termd::spawn_seat(
        "term_grow".to_string(),
        1,
        params,
        SeatRuntimeConfig::default(),
        events_tx,
    )
    .unwrap();
    wait_log_contains(&log_path, "READY:1", Duration::from_secs(5)).await;

    // Seed initial screen via an interactive helper slot so initial snapshot > 4 bytes.
    let (helper_tx, _helper_rx) = tokio::sync::mpsc::channel::<Frame>(32);
    let helper_slot = orbit_protocol::ClientSlotKey::new(1, 1);
    handle
        .attach(
            helper_slot,
            "helper".to_string(),
            ClientRole::Interactive,
            SessionAttachParams {
                term_id: created.term_id.clone(),
                snapshot: SnapshotMode::None,
                initial_credit_bytes: 65_536,
                size_leader_eligible: false,
            },
            helper_tx,
        )
        .await
        .unwrap();
    handle
        .data_in(helper_slot, b"INITIAL_SCREEN_LINE_01\r\n".to_vec())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 1. Growing snapshot test: attach with tiny initial credit (4 bytes) so attach returns
    //    `required_credit_bytes = Some(d1)` and sets `resync_credit_notified`.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Frame>(16);
    let slot = orbit_protocol::ClientSlotKey::new(2, 1);
    let attach = handle
        .attach(
            slot,
            "growing-client".to_string(),
            ClientRole::Observer,
            SessionAttachParams {
                term_id: created.term_id.clone(),
                snapshot: SnapshotMode::VtRender,
                initial_credit_bytes: 4,
                size_leader_eligible: false,
            },
            tx,
        )
        .await
        .unwrap();
    let d1 = attach
        .result
        .required_credit_bytes
        .expect("attach with 4-byte credit must report initial deficit d1");
    assert!(d1 > 0);
    assert!(attach.initial_snapshot.is_none());

    // Grow the screen significantly BEFORE the client sends top-up `d1`!
    handle
        .data_in(
            helper_slot,
            b"\x1b[31mGROWN_LINE_02_EXTRA_BYTES_1234567890\x1b[0m\r\n\x1b[32mGROWN_LINE_03_MORE_BYTES\x1b[0m\r\n".to_vec(),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Client sends the original `d1` top-up -> snapshot grew so it's STILL short by `d2 > 0`;
    // server MUST re-arm and emit `event.credit_needed` with the remaining deficit `d2`!
    handle.credit(slot, d1).await;
    let hint_frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("expected re-armed event.credit_needed after snapshot grew")
        .expect("hint frame");
    assert_eq!(hint_frame.kind, FrameKind::ControlJson);
    let notif: orbit_protocol::RpcNotification = hint_frame.decode_json().unwrap();
    assert_eq!(notif.method, orbit_protocol::EVENT_CREDIT_NEEDED);
    let d2 = notif.params.as_ref().unwrap()["required_credit_bytes"]
        .as_u64()
        .unwrap() as u32;
    assert!(d2 > 0, "remaining deficit d2 must be positive");

    // Granting `d2` completes the snapshot delivery (`RESYNC` + `DATA_OUT`).
    handle.credit(slot, d2).await;
    let resync_f = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("expected RESYNC after d2 top-up")
        .expect("resync frame");
    assert_eq!(resync_f.kind, FrameKind::Resync);
    let data_f = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("expected snapshot DATA_OUT after RESYNC")
        .expect("data frame");
    assert_eq!(data_f.kind, FrameKind::DataOut);
    assert!(
        String::from_utf8_lossy(&data_f.payload).contains("GROWN_LINE_03_MORE_BYTES"),
        "snapshot must include grown lines"
    );

    // 2. Full hint outbox test: attach a 1-slot bounded outbox with 0 initial credit, fill the
    //    1 slot with a sentinel, then send Credit(1) (insufficient for snapshot) so
    //    `event.credit_needed` hits `TrySendError::Full`. Draining the sentinel alone MUST
    //    deliver `event.credit_needed` on the capacity retry!
    let (tx_full, mut rx_full) = tokio::sync::mpsc::channel::<Frame>(1);
    let full_slot = orbit_protocol::ClientSlotKey::new(3, 1);
    let attach_full = handle
        .attach(
            full_slot,
            "full-hint-client".to_string(),
            ClientRole::Observer,
            SessionAttachParams {
                term_id: created.term_id.clone(),
                snapshot: SnapshotMode::VtRender,
                initial_credit_bytes: 0,
                size_leader_eligible: false,
            },
            tx_full.clone(),
        )
        .await
        .unwrap();
    assert!(attach_full.result.required_credit_bytes.is_some());

    tx_full.try_send(Frame::focus(1, false).unwrap()).unwrap();
    // Insufficient top-up (1 byte) triggers `event.credit_needed` while the 1-slot outbox is Full.
    handle.credit(full_slot, 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Drain sentinel alone (no extra Credit!) -> retry MUST deliver `event.credit_needed`!
    assert_eq!(rx_full.try_recv().expect("sentinel").kind, FrameKind::Focus);
    let retried_hint = tokio::time::timeout(Duration::from_secs(2), rx_full.recv())
        .await
        .expect("expected retried event.credit_needed after outbox drain")
        .expect("retried hint frame");
    assert_eq!(retried_hint.kind, FrameKind::ControlJson);
    let retried_notif: orbit_protocol::RpcNotification = retried_hint.decode_json().unwrap();
    assert_eq!(retried_notif.method, orbit_protocol::EVENT_CREDIT_NEEDED);
    assert!(
        retried_notif.params.as_ref().unwrap()["required_credit_bytes"]
            .as_u64()
            .unwrap()
            > 0
    );

    let _ = handle.terminate().await;
}

#[tokio::test]
async fn seat_skips_same_size_resize_and_applies_idle_leading_edge_resize_immediately() {
    let _serial = SERIAL.lock().await;
    let temp = TempArea::new("resize-leading");
    let (events_tx, _) = tokio::sync::broadcast::channel(32);
    // Use a large coalesce window (300 ms) so we can distinguish immediate leading-edge apply
    // from trailing-edge debouncing cleanly.
    let cfg = SeatRuntimeConfig {
        resize_coalesce: Duration::from_millis(300),
        pending_enter_settle: Duration::from_millis(100),
        auto_write_timeout: Duration::from_secs(2),
        ctrl_c_sigint_fallback: Duration::from_millis(100),
        scrollback_limit: 200,
    };
    let (handle, created) = orbit_termd::seat::spawn_seat(
        "term_resize_leading".to_string(),
        1,
        SessionCreateParams {
            cwd: temp.path().display().to_string(),
            argv: vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                "sleep 30".to_string(),
            ],
            env: BTreeMap::new(),
            cols: 120,
            rows: 36,
            labels: BTreeMap::new(),
        },
        cfg,
        events_tx,
    )
    .expect("spawn seat");

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Frame>(32);
    let slot = orbit_protocol::ClientSlotKey::new(1, 1);
    let attached = handle
        .attach(
            slot,
            "leader".to_string(),
            ClientRole::Interactive,
            SessionAttachParams {
                term_id: created.term_id.clone(),
                snapshot: SnapshotMode::None,
                initial_credit_bytes: 65_536,
                size_leader_eligible: true,
            },
            tx,
        )
        .await
        .unwrap();
    assert_eq!(
        attached.result.size_control.action,
        orbit_protocol::SizeControlAction::Grant
    );

    // 1. Same-size Resize (120x36) must be a no-op (no spurious SizeControl broadcast).
    handle
        .resize(
            slot,
            ResizePayload {
                cols: 120,
                rows: 36,
                pixel_w: 960,
                pixel_h: 576,
            },
        )
        .await;
    let spurious = tokio::time::timeout(Duration::from_millis(80), rx.recv()).await;
    assert!(
        spurious.is_err(),
        "same-size Resize must not broadcast spurious SizeControl, got {spurious:?}"
    );

    // 2. First differing-size Resize while idle (100x28) must apply IMMEDIATELY (leading-edge,
    //    well under the 300 ms coalesce window).
    let t0 = Instant::now();
    handle
        .resize(
            slot,
            ResizePayload {
                cols: 100,
                rows: 28,
                pixel_w: 800,
                pixel_h: 448,
            },
        )
        .await;
    let sc1 = tokio::time::timeout(Duration::from_millis(150), rx.recv())
        .await
        .expect("leading-edge resize should apply well before 300 ms coalesce window")
        .expect("size_control frame");
    assert_eq!(sc1.kind, FrameKind::SizeControl);
    let p1: orbit_protocol::SizeControlPayload = sc1.decode_json().unwrap();
    assert_eq!((p1.cols, p1.rows), (100, 28));
    assert!(
        t0.elapsed() < Duration::from_millis(200),
        "leading-edge resize took too long: {:?}",
        t0.elapsed()
    );

    // 3. Mid-coalesce attach & cancellation invariance: while a pending resize (90x24) is queued
    //    inside the 300 ms coalesce window, a newly attached second viewer MUST observe the
    //    actual applied VT dimensions (100x28) — never unapplied pending dimensions — and
    //    canceling back to 100x28 before the deadline leaves everyone consistent at 100x28.
    handle
        .resize(
            slot,
            ResizePayload {
                cols: 90,
                rows: 24,
                pixel_w: 720,
                pixel_h: 384,
            },
        )
        .await;
    let (tx2, mut rx2) = tokio::sync::mpsc::channel::<Frame>(32);
    let slot2 = orbit_protocol::ClientSlotKey::new(2, 1);
    let attached2 = handle
        .attach(
            slot2,
            "viewer-2".to_string(),
            ClientRole::Interactive,
            SessionAttachParams {
                term_id: created.term_id.clone(),
                snapshot: SnapshotMode::None,
                initial_credit_bytes: 65_536,
                size_leader_eligible: true,
            },
            tx2,
        )
        .await
        .unwrap();
    assert_eq!(
        (
            attached2.result.size_control.cols,
            attached2.result.size_control.rows
        ),
        (100, 28),
        "mid-coalesce attach must report actual applied VT dims (100x28), not pending 90x24"
    );
    // Cancel pending 90x24 by returning to 100x28 before the 300 ms deadline.
    handle
        .resize(
            slot,
            ResizePayload {
                cols: 100,
                rows: 28,
                pixel_w: 800,
                pixel_h: 448,
            },
        )
        .await;
    let unexpected_v2 = tokio::time::timeout(Duration::from_millis(380), rx2.recv()).await;
    assert!(
        unexpected_v2.is_err(),
        "canceled pending resize must not emit stale SizeControl to viewer-2: {unexpected_v2:?}"
    );
    let summary = handle.summary().await.expect("summary");
    assert_eq!((summary.cols, summary.rows), (100, 28));

    // 4. Rapid follow-up resizes (leading-edge 96x26 -> trailing-edge 90x24) coalesce cleanly
    //    and broadcast the final committed dimensions to both leader and viewer-2.
    handle
        .resize(
            slot,
            ResizePayload {
                cols: 96,
                rows: 26,
                pixel_w: 768,
                pixel_h: 416,
            },
        )
        .await;
    let sc_lead = tokio::time::timeout(Duration::from_millis(150), rx.recv())
        .await
        .expect("idle leading-edge resize #2 timeout")
        .expect("size_control frame lead");
    let p_lead: orbit_protocol::SizeControlPayload = sc_lead.decode_json().unwrap();
    assert_eq!((p_lead.cols, p_lead.rows), (96, 26));
    let sc_lead_v2 = tokio::time::timeout(Duration::from_millis(150), rx2.recv())
        .await
        .expect("viewer-2 leading-edge resize timeout")
        .expect("viewer-2 size_control");
    let p_lead_v2: orbit_protocol::SizeControlPayload = sc_lead_v2.decode_json().unwrap();
    assert_eq!((p_lead_v2.cols, p_lead_v2.rows), (96, 26));

    handle
        .resize(
            slot,
            ResizePayload {
                cols: 94,
                rows: 25,
                pixel_w: 752,
                pixel_h: 400,
            },
        )
        .await;
    handle
        .resize(
            slot,
            ResizePayload {
                cols: 90,
                rows: 24,
                pixel_w: 720,
                pixel_h: 384,
            },
        )
        .await;
    let sc2 = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("coalesced trailing-edge resize timeout")
        .expect("size_control frame #2");
    assert_eq!(sc2.kind, FrameKind::SizeControl);
    let p2: orbit_protocol::SizeControlPayload = sc2.decode_json().unwrap();
    assert_eq!((p2.cols, p2.rows), (90, 24));
    let sc2_v2 = tokio::time::timeout(Duration::from_secs(1), rx2.recv())
        .await
        .expect("viewer-2 trailing-edge resize timeout")
        .expect("viewer-2 size_control #2");
    let p2_v2: orbit_protocol::SizeControlPayload = sc2_v2.decode_json().unwrap();
    assert_eq!((p2_v2.cols, p2_v2.rows), (90, 24));

    // 5. Leadership handoff & detach invalidate stale pending resizes:
    //    Leader A queues a debounced resize (84x20) inside the 300 ms coalesce window, then
    //    viewer-2 claims Size Leader (receiving Grant at actual 90x24 and sending no resize).
    //    After 380 ms, Leader A's stale 84x20 MUST NOT fire under Leader B.
    handle
        .resize(
            slot,
            ResizePayload {
                cols: 84,
                rows: 20,
                pixel_w: 672,
                pixel_h: 320,
            },
        )
        .await;
    let claimed = handle.claim_size_leader(slot2).await.expect("claim leader");
    assert_eq!((claimed.cols, claimed.rows), (90, 24));
    // Drain the ClaimSizeLeader broadcast from rx2.
    let _ = tokio::time::timeout(Duration::from_millis(150), rx2.recv())
        .await
        .expect("claim broadcast on rx2");
    let stale_after_claim = tokio::time::timeout(Duration::from_millis(380), rx2.recv()).await;
    assert!(
        stale_after_claim.is_err(),
        "stale pending resize from previous leader must be canceled on ClaimSizeLeader: {stale_after_claim:?}"
    );
    let summary_after_claim = handle.summary().await.expect("summary after claim");
    assert_eq!(
        (summary_after_claim.cols, summary_after_claim.rows),
        (90, 24)
    );

    // Likewise, if Leader B queues a debounced resize and then detaches before the deadline,
    // the detached leader's pending resize MUST NOT fire after detach.
    handle
        .resize(
            slot2,
            ResizePayload {
                cols: 92,
                rows: 25,
                pixel_w: 736,
                pixel_h: 400,
            },
        )
        .await;
    let _ = tokio::time::timeout(Duration::from_millis(150), rx2.recv())
        .await
        .expect("leader B leading-edge resize");
    handle
        .resize(
            slot2,
            ResizePayload {
                cols: 82,
                rows: 19,
                pixel_w: 656,
                pixel_h: 304,
            },
        )
        .await;
    handle.detach(slot2).await;
    tokio::time::sleep(Duration::from_millis(380)).await;
    let summary_after_detach = handle.summary().await.expect("summary after detach");
    assert_eq!(
        (summary_after_detach.cols, summary_after_detach.rows),
        (92, 25),
        "detached leader's pending 82x19 resize must not commit after detach"
    );

    let _ = handle.terminate().await;
}
