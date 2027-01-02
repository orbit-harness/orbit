//! Stage 03 CLI and `orbitd` E2E suite:
//! - `orbit termd serve|status|ls|stop` lifecycle.
//! - `orbit bind --transport native_termd --new-session` and `--handle` binding,
//!   `.orbit/sessions.json` + task state projection, and `orbit watch` target.
//! - Live `orbitd::run_tick` against a real `orbit-termd` server covering clean
//!   delivery, busy/draft deferral with zero spurious `InFlight`, human abort
//!   during `PendingEnter` (no card, no retry), blocked-write timeout
//!   (`Unverifiable` + Human Gate card), and exited/generation-mismatch
//!   fail-closed cards.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orbit_actions::{NotifyAction, NotifyOutcome, notify_seat};
use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::schema::{DecisionCard, ExecutionMode, LivenessState, TaskMode, TaskStateV5};
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind, bind_role_with_generation};
use orbit_protocol::{
    AutomaticInputPayload, ClientRole, Frame, InjectWakeStatus, SessionAttachParams,
    SessionCreateParams, SessionInjectWakeParams, SnapshotMode, TermLiveness, TermdEndpoint,
};
use orbit_termd::{SeatRuntimeConfig, ServerConfig, TermdClient};
use orbitd::{EffectJournal, EffectStatus, LaneConfig, run_tick};
use tokio::sync::watch;

const CHILD_ENV: &str = "ORBIT_CLI_T3_FAKE";
const LOG_ENV: &str = "ORBIT_CLI_T3_LOG";
static NEXT_ID: AtomicU64 = AtomicU64::new(0);
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------------------
// Child-side fake agent (self-re-exec via `current_exe()`)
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

fn run_fake_agent(mode: &str) -> ! {
    use std::io::Read;
    match mode {
        "wake_log" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> \x1b[1;1H");
            child_log("READY", "1");
        }
        "working_osc" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> \x1b]7501;state=working:app=fake:id=t1\x1b\\");
            child_log("READY", "1");
        }
        "draft_pi" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H\x1b]7577;idle;draft=1\x07> half typed human draft");
            child_log("READY", "1");
        }
        "large_colored_snapshot" => {
            // Render a 200x120 alternating truecolor grid whose VT ANSI snapshot is
            // strictly > 256 KiB (DEFAULT_ATTACH_CREDIT_BYTES) and < 4 MiB.
            let mut out = String::with_capacity(600_000);
            out.push_str("\x1b[2J\x1b[H");
            for r in 0..119u16 {
                for c in 0..200u16 {
                    let red = ((r * 7 + c * 3) % 250) + 1;
                    let grn = ((r * 5 + c * 11) % 250) + 1;
                    let blu = ((r * 13 + c * 17) % 250) + 1;
                    let ch = if (r + c) % 2 == 0 { 'A' } else { 'B' };
                    out.push_str(&format!("\x1b[38;2;{red};{grn};{blu}m{ch}"));
                }
                out.push_str("\r\n");
            }
            out.push_str("\x1b[0mLARGE_SNAP_END_OK");
            child_out(out.as_bytes());
            child_log("READY", "1");
        }
        "blocked_resume" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> \x1b[1;1H");
            child_log("READY", "1");
            std::thread::sleep(Duration::from_millis(3000));
        }
        "exit_now" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> ");
            child_log("READY", "1");
            std::process::exit(0);
        }
        "osc_working_then_idle" => {
            child_out(b"\x1b[2J\x1b[H\x1b[48;1H> \x1b]7501;state=working:app=fake:id=w1\x1b\\");
            child_log("READY", "1");
            std::thread::sleep(Duration::from_millis(450));
            child_out(b"\x1b]7501;state=idle:app=fake:id=w1\x1b\\");
            child_log("IDLE", "1");
        }
        _ => {
            child_log("ERR", &format!("unknown mode {mode}"));
            std::process::exit(2);
        }
    }
    let mut stdin = std::io::stdin();
    let mut buf = [0u8; 8192];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) | Err(_) => std::thread::sleep(Duration::from_millis(30)),
            Ok(n) => child_log_hex(&buf[..n]),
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
// Fixtures & helpers
// ---------------------------------------------------------------------------

struct TempArea {
    base: PathBuf,
    root: PathBuf,
    config_dir: PathBuf,
    bin_dir: PathBuf,
    socket: PathBuf,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-t3-cli-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&base).unwrap();
        let base = fs::canonicalize(&base).unwrap();
        let root = base.join("root");
        fs::create_dir_all(root.join(".orbit/tasks")).unwrap();
        fs::write(root.join("ORBIT.md"), "# ORBIT\n\n## Active task index\n").unwrap();
        let root = fs::canonicalize(&root).unwrap();
        let config_dir = base.join("config");
        fs::create_dir_all(&config_dir).unwrap();
        let bin_dir = base.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let socket = std::env::temp_dir().join(format!(
            "/tmp/orbit-t3cli-{}-{seq}.sock",
            std::process::id()
        ));
        Self {
            base,
            root,
            config_dir,
            bin_dir,
            socket,
        }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn socket_str(&self) -> String {
        self.socket.display().to_string()
    }

    fn pid_file(&self) -> PathBuf {
        let mut os = self.socket.as_os_str().to_os_string();
        os.push(".pid");
        PathBuf::from(os)
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        // Kill any detached termd still listening on this test's endpoint.
        if let Ok(raw) = fs::read_to_string(self.pid_file())
            && let Ok(pid) = raw.trim().parse::<u32>()
        {
            orbit_termd::platform::terminate_process_tree(pid);
        }
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_file(self.pid_file());
        let mut lock = self.socket.as_os_str().to_os_string();
        lock.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock));
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn orbit_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_orbit"))
}

fn create_task(root: &Path, task_id: &str) {
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple(task_id, "termd CLI/orbitd E2E task", "planner/p1");
    req.mode = TaskMode::Cowork;
    req.execution_mode = ExecutionMode::AlwaysOn;
    req.workspace = root.display().to_string();
    req.next = "planner — start".to_string();
    storage.create_task(req).unwrap();
}

fn base_cli_command(area: &TempArea) -> Command {
    let mut cmd = Command::new(orbit_bin());
    cmd.arg("--root").arg(area.root());
    cmd.env("ORBIT_CONFIG_DIR", &area.config_dir);
    cmd.env("ORBIT_TRUST_FILE", area.base.join("trust.json"));
    cmd.env("ORBIT_TERMD_SOCKET", area.socket_str());
    cmd.env(
        "PATH",
        format!(
            "{}:{}",
            area.bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    for key in [
        "ORBIT_TARGET_ROOT",
        "ORBIT_REPO_DIR",
        "ORBIT_TERMD_TERM_ID",
        "ORBIT_TERMD_GENERATION",
        "ORBIT_HOOK_DEBUG_LOG",
        "TMUX",
        "TMUX_PANE",
        "REX_BLOCK",
        "HERDR_PANE_ID",
        "HERDR_SESSION",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

fn run_cli(area: &TempArea, args: &[&str]) -> Output {
    base_cli_command(area)
        .args(args)
        .output()
        .expect("run orbit CLI")
}

fn assert_success(output: &Output) -> &[u8] {
    assert!(
        output.status.success(),
        "orbit CLI failed ({:?})\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    &output.stdout
}

fn success_json(output: &Output) -> serde_json::Value {
    let bytes = assert_success(output);
    serde_json::from_slice(bytes).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(bytes)
        )
    })
}

#[cfg(unix)]
fn write_fake_pi_stub(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("pi");
    fs::write(&path, "#!/bin/sh\nprintf '> '\nsleep 30\n").unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

#[cfg(not(unix))]
fn write_fake_pi_stub(dir: &Path) {
    let path = dir.join("pi.cmd");
    fs::write(
        &path,
        "@echo off\r\necho ^> \r\nping -n 30 127.0.0.1 > NUL\r\n",
    )
    .unwrap();
}

// In-process `orbit-termd` server fixture for orbitd transport E2E.
struct TestServer {
    endpoint: TermdEndpoint,
    shutdown_tx: watch::Sender<bool>,
    handle: Option<tokio::task::JoinHandle<()>>,
    pids: Arc<Mutex<Vec<u32>>>,
}

fn unique_endpoint() -> TermdEndpoint {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    #[cfg(unix)]
    {
        TermdEndpoint::UnixSocket {
            path: PathBuf::from(format!(
                "/tmp/orbit-t3srv-{}-{seq}.sock",
                std::process::id()
            )),
        }
    }
    #[cfg(windows)]
    {
        TermdEndpoint::NamedPipe {
            name: format!(r"\\.\pipe\orbit-t3srv-{}-{seq}", std::process::id()),
        }
    }
}

fn cleanup_endpoint(endpoint: &TermdEndpoint) {
    if let TermdEndpoint::UnixSocket { path } = endpoint {
        let _ = fs::remove_file(path);
        let mut pid = path.as_os_str().to_os_string();
        pid.push(".pid");
        let _ = fs::remove_file(PathBuf::from(pid));
        let mut lock = path.as_os_str().to_os_string();
        lock.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock));
    }
}

impl TestServer {
    async fn start(seat_config: SeatRuntimeConfig) -> Self {
        let endpoint = unique_endpoint();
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
            assert!(Instant::now() < deadline, "test termd server not ready");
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

async fn wait_rx_contains(path: &Path, needle: &[u8], timeout: Duration) -> Vec<u8> {
    let deadline = Instant::now() + timeout;
    loop {
        let rx = decode_rx(&read_log(path));
        if contains_bytes(&rx, needle) {
            return rx;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for RX {:?}; log={:?}",
            String::from_utf8_lossy(needle),
            read_log(path)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

async fn create_fake_session(
    client: &mut TermdClient,
    root: &Path,
    log: &Path,
    mode: &str,
) -> (String, Option<u32>) {
    let exe = std::env::current_exe().unwrap();
    let mut env = BTreeMap::new();
    env.insert(CHILD_ENV.to_string(), mode.to_string());
    env.insert(LOG_ENV.to_string(), log.display().to_string());
    let created = client
        .create_session(&SessionCreateParams {
            cwd: root.display().to_string(),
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
            labels: BTreeMap::new(),
        })
        .await
        .expect("create termd session");
    (created.term_id, created.child_pid)
}

fn bind_native_termd_seat(
    root: &Path,
    task_id: &str,
    term_id: &str,
    termd_generation: Option<u64>,
) {
    bind_role_with_generation(
        root,
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: "executor".to_string(),
            session_id: "executor/e1".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some(format!("termd://{term_id}")),
            acp_session_id: None,
            cwd: Some(root.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        termd_generation,
        5.0,
    )
    .expect("bind native_termd seat");
}

fn enqueue_notify(root: &Path, task_id: &str, msg: &str) -> String {
    match notify_seat(
        root,
        NotifyAction {
            task_id: task_id.to_string(),
            actor: "planner/p1".to_string(),
            target: "executor".to_string(),
            msg: msg.to_string(),
            force: false,
            op_id: None,
        },
        5.0,
    )
    .expect("notify seat")
    {
        NotifyOutcome::Enqueued { ticket_id, .. } => ticket_id,
        other => panic!("expected Enqueued notify, got {other:?}"),
    }
}

fn task_state(root: &Path, task_id: &str) -> TaskStateV5 {
    JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task(task_id)
        .unwrap()
}

fn card_for<'a>(state: &'a TaskStateV5, card_id: &str) -> &'a DecisionCard {
    state
        .cards
        .iter()
        .find(|card| card.id == card_id)
        .unwrap_or_else(|| panic!("missing decision card {card_id}"))
}

fn latest_effect(root: &Path, ticket_id: &str) -> orbitd::EffectRecord {
    EffectJournal::latest_by_ticket(&EffectJournal::read_all(root).unwrap())
        .remove(ticket_id)
        .unwrap_or_else(|| panic!("missing effect for ticket {ticket_id}"))
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn set(pairs: &[(&'static str, String)]) -> Self {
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

// ---------------------------------------------------------------------------
// Test 1: `orbit termd` CLI lifecycle + bind --new-session / --handle / watch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn orbit_termd_cli_lifecycle_and_bind_new_session() {
    let _serial = SERIAL.lock().await;
    let area = TempArea::new("lifecycle");
    let root = area.root();
    create_task(root, "bind_termd");
    write_fake_pi_stub(&area.bin_dir);
    let socket = area.socket_str();

    // Start `orbit termd serve` as a real CLI process.
    let mut serve_child = base_cli_command(&area)
        .args(["termd", "serve", "--socket", &socket])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn orbit termd serve");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let out = run_cli(
            &area,
            &["termd", "status", "--socket", &socket, "--format", "json"],
        );
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout)
            && val["running"] == true
        {
            assert_eq!(val["path"], socket);
            assert_eq!(val["endpoint"], format!("unix://{socket}"));
            assert_eq!(val["session_count"], 0);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "termd serve never became reachable; stderr? status={:?}",
            String::from_utf8_lossy(
                &run_cli(
                    &area,
                    &["termd", "status", "--socket", &socket, "--format", "json"],
                )
                .stdout
            )
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let ls = success_json(&run_cli(
        &area,
        &["termd", "ls", "--socket", &socket, "--format", "json"],
    ));
    assert!(ls["sessions"].as_array().unwrap().is_empty());

    let stop = success_json(&run_cli(
        &area,
        &["termd", "stop", "--socket", &socket, "--format", "json"],
    ));
    assert_eq!(stop["stopped"], true);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = success_json(&run_cli(
            &area,
            &["termd", "status", "--socket", &socket, "--format", "json"],
        ));
        if status["running"] == false {
            break;
        }
        assert!(Instant::now() < deadline, "termd did not stop");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while serve_child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "serve process did not exit");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        serve_child.try_wait().unwrap().unwrap().code(),
        Some(0),
        "orbit termd serve should exit cleanly"
    );

    // bind --transport native_termd --new-session auto-starts termd and spawns fake `pi`.
    let bind_out = run_cli(
        &area,
        &[
            "bind",
            "--task",
            "bind_termd",
            "--role",
            "executor",
            "--session",
            "executor/new-1",
            "--harness",
            "pi",
            "--transport",
            "native_termd",
            "--new-session",
            "--format",
            "json",
        ],
    );
    let bound = success_json(&bind_out);
    assert_eq!(bound["transport"], "native_termd");
    assert_eq!(bound["termd_generation"], 1);
    assert_eq!(bound["liveness"], "live");
    assert_eq!(bound["harness"], "pi");
    assert_eq!(bound["session_id"], "executor/new-1");
    let handle = bound["handle"].as_str().expect("termd handle").to_string();
    assert!(handle.starts_with("termd://"), "unexpected handle {handle}");
    let term_id = handle.strip_prefix("termd://").unwrap().to_string();
    let bound_pid = bound["pid"].as_u64().expect("child pid") as u32;
    assert!(bound_pid > 0);

    // Persisted in `.orbit/sessions.json`.
    let sessions_raw = fs::read_to_string(root.join(".orbit/sessions.json")).unwrap();
    let sessions_json: serde_json::Value = serde_json::from_str(&sessions_raw).unwrap();
    let record = sessions_json["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == "executor/new-1")
        .expect("bound session record");
    assert_eq!(record["transport"], "native_termd");
    assert_eq!(record["handle"], handle);
    assert_eq!(record["termd_generation"], 1);
    assert_eq!(record["pid"], bound_pid);
    assert_eq!(record["liveness"], "live");

    // Persisted in task state / RoleSeat and projected state.md.
    let state = task_state(root, "bind_termd");
    let seat = state.seats.get("executor").expect("RoleSeat projected");
    assert_eq!(seat.handle.as_deref(), Some(handle.as_str()));
    assert_eq!(seat.termd_generation, Some(1));
    assert_eq!(seat.pid, Some(bound_pid));
    assert_eq!(seat.liveness, LivenessState::Live);
    let hot = fs::read_to_string(root.join(".orbit/tasks/bind_termd/state.md")).unwrap();
    assert!(
        hot.contains("executor/new-1"),
        "state.md missing seat projection: {hot}"
    );

    // termd session labels/handle match the live session.
    let ls = success_json(&run_cli(
        &area,
        &["termd", "ls", "--socket", &socket, "--format", "json"],
    ));
    let sessions = ls["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["term_id"], term_id.as_str());
    assert_eq!(sessions[0]["liveness"], "live");
    assert_eq!(sessions[0]["labels"]["orbit_task_id"], "bind_termd");
    assert_eq!(sessions[0]["labels"]["orbit_seat_key"], "executor");
    assert_eq!(sessions[0]["labels"]["orbit_session_id"], "executor/new-1");
    assert_eq!(sessions[0]["labels"]["harness"], "pi");

    // Bind a second seat by existing `--handle` without spawning another session.
    let handle_bind = success_json(&run_cli(
        &area,
        &[
            "bind",
            "--task",
            "bind_termd",
            "--role",
            "planner",
            "--session",
            "planner/handle-1",
            "--harness",
            "pi",
            "--transport",
            "native_termd",
            "--handle",
            &handle,
            "--format",
            "json",
        ],
    ));
    assert_eq!(handle_bind["handle"], handle);
    assert_eq!(handle_bind["termd_generation"], 1);
    assert_eq!(handle_bind["pid"], bound_pid);
    assert_eq!(handle_bind["liveness"], "live");
    let ls_after = success_json(&run_cli(
        &area,
        &["termd", "ls", "--socket", &socket, "--format", "json"],
    ));
    assert_eq!(
        ls_after["sessions"].as_array().unwrap().len(),
        1,
        "--handle bind must reuse existing termd session"
    );

    // `orbit watch --format json` emits NativeProtocolEndpoint with interactive role.
    let watch = success_json(&run_cli(
        &area,
        &[
            "watch",
            "--task",
            "bind_termd",
            "--role",
            "executor",
            "--format",
            "json",
        ],
    ));
    assert_eq!(watch["seat_model"], "interactive_terminal");
    assert_eq!(watch["watch_target"]["kind"], "native_protocol_endpoint");
    assert_eq!(watch["watch_target"]["term_id"], term_id.as_str());
    assert_eq!(watch["watch_target"]["role"], "interactive");
    assert_eq!(
        watch["watch_target"]["endpoint"],
        format!("unix://{socket}")
    );

    // Clean up detached termd server and its hosted session.
    let stopped = success_json(&run_cli(
        &area,
        &["termd", "stop", "--socket", &socket, "--format", "json"],
    ));
    assert_eq!(stopped["stopped"], true);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = success_json(&run_cli(
            &area,
            &["termd", "status", "--socket", &socket, "--format", "json"],
        ));
        if status["running"] == false && !area.socket.exists() {
            break;
        }
        assert!(Instant::now() < deadline, "detached termd did not clean up");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------------------
// Test 2: live orbitd NativeTermdTransport + lanes + watchdog E2E
// ---------------------------------------------------------------------------

#[tokio::test]
async fn orbitd_native_termd_lanes_and_watchdog_e2e() {
    let _serial = SERIAL.lock().await;
    let area = TempArea::new("orbitd-lanes");
    let root = area.root().to_path_buf();
    let config = SeatRuntimeConfig {
        resize_coalesce: Duration::from_millis(20),
        pending_enter_settle: Duration::from_millis(600),
        auto_write_timeout: Duration::from_millis(300),
        ctrl_c_sigint_fallback: Duration::from_millis(120),
        scrollback_limit: 1000,
    };
    let server = TestServer::start(config).await;
    let endpoint_env = match &server.endpoint {
        TermdEndpoint::UnixSocket { path } => path.display().to_string(),
        TermdEndpoint::NamedPipe { name } => name.clone(),
    };
    let _env_guard = EnvGuard::set(&[
        ("ORBIT_TERMD_SOCKET", endpoint_env),
        ("ORBIT_CONFIG_DIR", area.config_dir.display().to_string()),
    ]);

    let mut creator = TermdClient::connect(&server.endpoint, "creator", ClientRole::Interactive)
        .await
        .unwrap();
    let mut probe = TermdClient::connect(&server.endpoint, "probe", ClientRole::Interactive)
        .await
        .unwrap();
    let cfg = LaneConfig::new(&root).with_timeout_secs(8.0);

    // (a) Clean delivery: Delivered + recorded text/CR, no card, no retry.
    create_task(&root, "task_clean");
    let log_clean = area.base.join("clean.log");
    let (clean_term, pid) = create_fake_session(&mut creator, &root, &log_clean, "wake_log").await;
    server.track_pid(pid);
    wait_log_contains(&log_clean, "READY:1", Duration::from_secs(5)).await;
    bind_native_termd_seat(&root, "task_clean", &clean_term, Some(1));
    let clean_ticket = enqueue_notify(&root, "task_clean", "clean wake");
    let report = run_tick(&cfg).await.unwrap();
    let clean_outcome = report
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == clean_ticket)
        .expect("clean lane outcome");
    assert_eq!(clean_outcome.status, EffectStatus::Delivered);
    assert_eq!(
        latest_effect(&root, &clean_ticket).status,
        EffectStatus::Delivered
    );
    assert!(task_state(&root, "task_clean").cards.is_empty());
    let rx = wait_rx_contains(&log_clean, b"clean wake", Duration::from_secs(3)).await;
    let pos = rx
        .windows(b"clean wake".len())
        .position(|w| w == b"clean wake")
        .unwrap();
    assert!(
        rx[pos..].contains(&b'\r'),
        "clean delivery should submit CR, rx={:?}",
        String::from_utf8_lossy(&rx)
    );
    let rx_after_clean = rx.len();
    let effect_count_clean = EffectJournal::read_all(&root)
        .unwrap()
        .into_iter()
        .filter(|e| e.ticket_id == clean_ticket)
        .count();
    let report_again = run_tick(&cfg).await.unwrap();
    assert!(
        !report_again
            .lane_outcomes
            .iter()
            .any(|o| o.ticket_id == clean_ticket),
        "delivered ticket must not be retried"
    );
    assert_eq!(
        EffectJournal::read_all(&root)
            .unwrap()
            .into_iter()
            .filter(|e| e.ticket_id == clean_ticket)
            .count(),
        effect_count_clean
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(decode_rx(&read_log(&log_clean)).len(), rx_after_clean);

    // (b) Busy and draft deferrals: Deferred with zero spurious InFlight.
    create_task(&root, "task_busy");
    let log_busy = area.base.join("busy.log");
    let (busy_term, pid) = create_fake_session(&mut creator, &root, &log_busy, "working_osc").await;
    server.track_pid(pid);
    wait_log_contains(&log_busy, "READY:1", Duration::from_secs(5)).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let summary = probe.get_session(&busy_term).await.unwrap();
        if summary
            .osc_7501_summary
            .as_deref()
            .is_some_and(|s| s.starts_with("working"))
        {
            break;
        }
        assert!(Instant::now() < deadline, "OSC working never observed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    bind_native_termd_seat(&root, "task_busy", &busy_term, Some(1));
    let busy_ticket = enqueue_notify(&root, "task_busy", "busy wake");

    create_task(&root, "task_draft");
    let log_draft = area.base.join("draft.log");
    let (draft_term, pid) = create_fake_session(&mut creator, &root, &log_draft, "draft_pi").await;
    server.track_pid(pid);
    wait_log_contains(&log_draft, "READY:1", Duration::from_secs(5)).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let summary = probe.get_session(&draft_term).await.unwrap();
        if summary.draft_non_empty {
            break;
        }
        assert!(Instant::now() < deadline, "draft_non_empty never observed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    bind_native_termd_seat(&root, "task_draft", &draft_term, Some(1));
    let draft_ticket = enqueue_notify(&root, "task_draft", "draft wake");

    let report = run_tick(&cfg).await.unwrap();
    for (ticket, label) in [(&busy_ticket, "busy"), (&draft_ticket, "draft")] {
        let outcome = report
            .lane_outcomes
            .iter()
            .find(|o| &o.ticket_id == ticket)
            .unwrap_or_else(|| panic!("missing {label} lane outcome: {:?}", report.lane_outcomes));
        assert_eq!(outcome.status, EffectStatus::Deferred);
        assert_eq!(latest_effect(&root, ticket).status, EffectStatus::Deferred);
        let in_flight = EffectJournal::read_all(&root)
            .unwrap()
            .into_iter()
            .filter(|e| &e.ticket_id == ticket && e.status == EffectStatus::InFlight)
            .count();
        assert_eq!(
            in_flight, 0,
            "{label} deferral must not write spurious InFlight"
        );
    }
    assert!(task_state(&root, "task_busy").cards.is_empty());
    assert!(task_state(&root, "task_draft").cards.is_empty());

    // (c) Human abort during PendingEnter -> terminal Failed, NO card, no retry.
    create_task(&root, "task_abort");
    let log_abort = area.base.join("abort.log");
    let (abort_term, pid) = create_fake_session(&mut creator, &root, &log_abort, "wake_log").await;
    server.track_pid(pid);
    wait_log_contains(&log_abort, "READY:1", Duration::from_secs(5)).await;
    bind_native_termd_seat(&root, "task_abort", &abort_term, Some(1));
    let abort_ticket = enqueue_notify(&root, "task_abort", "abort wake");
    let cfg_abort = cfg.clone();
    let tick_task = tokio::spawn(async move { run_tick(&cfg_abort).await });
    wait_rx_contains(&log_abort, b"abort wake", Duration::from_secs(5)).await;
    let mut human = TermdClient::connect(&server.endpoint, "human", ClientRole::Interactive)
        .await
        .unwrap();
    let attached = human
        .attach_session(&SessionAttachParams {
            term_id: abort_term.clone(),
            snapshot: SnapshotMode::None,
            initial_credit_bytes: 16_384,
            size_leader_eligible: false,
        })
        .await
        .unwrap();
    human
        .send_frame(&Frame::data_in(attached.channel_id, b"HUMAN_ABORT".to_vec()).unwrap())
        .await
        .unwrap();
    let report = tokio::time::timeout(Duration::from_secs(10), tick_task)
        .await
        .expect("abort tick timed out")
        .unwrap()
        .unwrap();
    let abort_outcome = report
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == abort_ticket)
        .expect("abort lane outcome");
    assert_eq!(abort_outcome.status, EffectStatus::Failed);
    assert_eq!(abort_outcome.card_id, None);
    let abort_effect = latest_effect(&root, &abort_ticket);
    assert_eq!(abort_effect.status, EffectStatus::Failed);
    assert_eq!(abort_effect.card_id, None);
    assert!(
        task_state(&root, "task_abort").cards.is_empty(),
        "human abort must not open a Decision Card"
    );
    let rx = wait_rx_contains(&log_abort, b"HUMAN_ABORT", Duration::from_secs(3)).await;
    assert!(!rx.contains(&b'\r'), "aborted settle must withhold CR");
    let abort_effects_before = EffectJournal::read_all(&root)
        .unwrap()
        .into_iter()
        .filter(|e| e.ticket_id == abort_ticket)
        .count();
    let rx_before = rx.len();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let report_retry = run_tick(&cfg).await.unwrap();
    assert!(
        !report_retry
            .lane_outcomes
            .iter()
            .any(|o| o.ticket_id == abort_ticket),
        "aborted ticket must never auto-retry"
    );
    assert_eq!(
        EffectJournal::read_all(&root)
            .unwrap()
            .into_iter()
            .filter(|e| e.ticket_id == abort_ticket)
            .count(),
        abort_effects_before
    );
    assert_eq!(decode_rx(&read_log(&log_abort)).len(), rx_before);

    // (d) Blocked write timeout -> Unverifiable + Human Gate card + no retry.
    create_task(&root, "task_blocked");
    let log_blocked = area.base.join("blocked.log");
    let (blocked_term, pid) =
        create_fake_session(&mut creator, &root, &log_blocked, "blocked_resume").await;
    server.track_pid(pid);
    wait_log_contains(&log_blocked, "READY:1", Duration::from_secs(5)).await;
    bind_native_termd_seat(&root, "task_blocked", &blocked_term, Some(1));
    // Saturate the OS PTY input queue (1 KiB on macOS, 4–64 KiB on Linux) with automatic
    // (non-human) filler writes while the child ignores stdin, so the PTY writer is blocked
    // in kernel write() and the subsequent orbitd wake payload deterministically hits
    // `auto_write_timeout` on every Unix platform.
    let mut filler_orch =
        TermdClient::connect(&server.endpoint, "filler-orch", ClientRole::Orchestrator)
            .await
            .unwrap();
    let mut pty_saturated = false;
    for attempt in 0..8usize {
        let filler_res = filler_orch
            .inject_wake(&SessionInjectWakeParams {
                term_id: blocked_term.clone(),
                expected_generation: Some(1),
                input: AutomaticInputPayload {
                    ticket_id: format!("tk_filler_{attempt}"),
                    op_id: format!("op_filler_{attempt}"),
                    text: "F".repeat(64 * 1024),
                    submit_cr: false,
                    require_idle: false,
                    require_empty_draft: false,
                    quiet_window_ms: 0,
                    seat_status: None,
                },
            })
            .await
            .unwrap();
        if filler_res.status == InjectWakeStatus::Uncertain {
            pty_saturated = true;
            break;
        }
        assert_eq!(filler_res.status, InjectWakeStatus::Delivered);
    }
    assert!(
        pty_saturated,
        "expected filler writes to saturate OS PTY input queue before child resumes reading"
    );
    let huge_msg = "🚀".repeat(1024);
    let blocked_ticket = enqueue_notify(&root, "task_blocked", &huge_msg);
    let report = run_tick(&cfg).await.unwrap();
    let blocked_outcome = report
        .lane_outcomes
        .iter()
        .find(|o| o.ticket_id == blocked_ticket)
        .expect("blocked lane outcome");
    assert_eq!(blocked_outcome.status, EffectStatus::Unverifiable);
    let blocked_card_id = blocked_outcome
        .card_id
        .as_deref()
        .expect("Unverifiable must open Human Gate card");
    let blocked_effect = latest_effect(&root, &blocked_ticket);
    assert_eq!(blocked_effect.status, EffectStatus::Unverifiable);
    assert_eq!(blocked_effect.card_id.as_deref(), Some(blocked_card_id));
    let blocked_state = task_state(&root, "task_blocked");
    let card = card_for(&blocked_state, blocked_card_id);
    assert!(
        card.context_refs
            .iter()
            .any(|r| r == "daemon:termd_write_uncertain"),
        "unexpected blocked card refs: {:?}",
        card.context_refs
    );
    // Child resumes reading after ~2.5s; partial bytes may arrive, never a stray CR.
    wait_log_contains(&log_blocked, "RX:", Duration::from_secs(8)).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let rx_blocked = decode_rx(&read_log(&log_blocked));
    assert!(!rx_blocked.is_empty());
    assert!(
        !rx_blocked.contains(&b'\r'),
        "timed-out wake must never emit stray CR"
    );
    let blocked_effects_before = EffectJournal::read_all(&root)
        .unwrap()
        .into_iter()
        .filter(|e| e.ticket_id == blocked_ticket)
        .count();
    let blocked_rx_before = rx_blocked.len();
    let report_retry = run_tick(&cfg).await.unwrap();
    assert!(
        !report_retry
            .lane_outcomes
            .iter()
            .any(|o| o.ticket_id == blocked_ticket),
        "Unverifiable ticket must never auto-retry"
    );
    assert_eq!(
        EffectJournal::read_all(&root)
            .unwrap()
            .into_iter()
            .filter(|e| e.ticket_id == blocked_ticket)
            .count(),
        blocked_effects_before
    );
    assert_eq!(decode_rx(&read_log(&log_blocked)).len(), blocked_rx_before);

    // (e) Exited session and generation mismatch -> Failed + Human Gate cards.
    create_task(&root, "task_exited");
    let log_exited = area.base.join("exited.log");
    let (exited_term, pid) =
        create_fake_session(&mut creator, &root, &log_exited, "exit_now").await;
    server.track_pid(pid);
    wait_log_contains(&log_exited, "READY:1", Duration::from_secs(5)).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let summary = probe.get_session(&exited_term).await.unwrap();
        if summary.liveness == TermLiveness::Exited {
            break;
        }
        assert!(Instant::now() < deadline, "child never exited");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    bind_native_termd_seat(&root, "task_exited", &exited_term, Some(1));
    let exited_ticket = enqueue_notify(&root, "task_exited", "exited wake");

    create_task(&root, "task_gen");
    let log_gen = area.base.join("gen.log");
    let (gen_term, pid) = create_fake_session(&mut creator, &root, &log_gen, "wake_log").await;
    server.track_pid(pid);
    wait_log_contains(&log_gen, "READY:1", Duration::from_secs(5)).await;
    // Stale seat records generation 2 while the live session is generation 1.
    bind_native_termd_seat(&root, "task_gen", &gen_term, Some(2));
    let gen_ticket = enqueue_notify(&root, "task_gen", "gen mismatch wake");

    let report = run_tick(&cfg).await.unwrap();
    for (ticket, task, expected_ref) in [
        (&exited_ticket, "task_exited", "daemon:seat_offline"),
        (&gen_ticket, "task_gen", "daemon:generation_mismatch"),
    ] {
        let outcome = report
            .lane_outcomes
            .iter()
            .find(|o| &o.ticket_id == ticket)
            .unwrap_or_else(|| panic!("missing lane outcome for {task}"));
        assert_eq!(outcome.status, EffectStatus::Failed, "{task}");
        let card_id = outcome
            .card_id
            .as_deref()
            .unwrap_or_else(|| panic!("{task} must open a fail-closed card"));
        let effect = latest_effect(&root, ticket);
        assert_eq!(effect.status, EffectStatus::Failed);
        assert_eq!(effect.card_id.as_deref(), Some(card_id));
        let state = task_state(&root, task);
        let card = card_for(&state, card_id);
        assert!(
            card.context_refs.iter().any(|r| r == expected_ref),
            "{task} unexpected card refs: {:?}",
            card.context_refs
        );
    }

    server.shutdown().await;
}

#[tokio::test]
async fn termd_bind_rollback_fail_closed_and_watchdog_termd_osc_status() {
    let _serial = SERIAL.lock().await;
    let area = TempArea::new("audit-fixes");
    let root = area.root.clone();
    create_task(&root, "task_audit");
    write_fake_pi_stub(&area.bin_dir);
    let sock_str = area.socket_str();

    // 1. Bind an occupied seat via `--new-session`, then attempt a conflicting `--new-session`
    //    without `--replace` -> must fail AND roll back the newly created PTY (no orphan leak).
    let first_bind = run_cli(
        &area,
        &[
            "bind",
            "--task",
            "task_audit",
            "--role",
            "executor",
            "--session",
            "executor/first",
            "--transport",
            "native_termd",
            "--harness",
            "pi",
            "--new-session",
            "--format",
            "json",
        ],
    );
    assert_success(&first_bind);

    let before_ls = success_json(&run_cli(
        &area,
        &["termd", "ls", "--socket", &sock_str, "--format", "json"],
    ));
    let count_before = before_ls["sessions"].as_array().unwrap().len();
    assert_eq!(count_before, 1);

    let conflict_bind = run_cli(
        &area,
        &[
            "bind",
            "--task",
            "task_audit",
            "--role",
            "executor",
            "--session",
            "executor/second",
            "--transport",
            "native_termd",
            "--harness",
            "pi",
            "--new-session",
            "--format",
            "json",
        ],
    );
    assert!(
        !conflict_bind.status.success(),
        "binding occupied seat without --replace must fail"
    );

    let after_ls = success_json(&run_cli(
        &area,
        &["termd", "ls", "--socket", &sock_str, "--format", "json"],
    ));
    assert_eq!(
        after_ls["sessions"].as_array().unwrap().len(),
        count_before,
        "failed --new-session bind must roll back and terminate the spawned PTY: {after_ls}"
    );

    // 2. Binding a non-existent local `--handle termd://...` must fail closed even when
    //    ambient ORBIT_TERMD_GENERATION is set in the environment.
    let bad_handle = base_cli_command(&area)
        .args([
            "bind",
            "--task",
            "task_audit",
            "--role",
            "reviewer",
            "--session",
            "reviewer/r1",
            "--transport",
            "native_termd",
            "--handle",
            "termd://term_does_not_exist",
            "--format",
            "json",
        ])
        .env("ORBIT_TERMD_GENERATION", "99")
        .output()
        .expect("run orbit bind missing handle");
    assert!(
        !bad_handle.status.success(),
        "binding missing local termd:// handle must fail closed"
    );

    let _ = run_cli(
        &area,
        &["termd", "stop", "--socket", &sock_str, "--format", "json"],
    );

    // 3. Watchdog persists structured OSC 7501 summaries as `SeatStatusSource::Termd`
    //    (Working -> Idle) without hooks, allowing early became_idle() retry wakeup.
    let server = TestServer::start(SeatRuntimeConfig::default()).await;
    let ep_str = server.endpoint.display_path();
    let _env_sock = EnvGuard::set(&[
        ("ORBIT_TERMD_SOCKET", ep_str),
        ("ORBIT_WATCHDOG_INTERVAL_MS", "20".to_string()),
        ("ORBIT_DEFER_FIRST_RETRY_MS", "2000".to_string()),
    ]);

    create_task(&root, "task_osc_wd");
    let mut creator = TermdClient::connect(&server.endpoint, "wd-creator", ClientRole::Interactive)
        .await
        .unwrap();
    let log_osc = area.base.join("osc_wd.log");
    let (osc_term, pid) =
        create_fake_session(&mut creator, &root, &log_osc, "osc_working_then_idle").await;
    server.track_pid(pid);
    wait_log_contains(&log_osc, "READY:1", Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    bind_native_termd_seat(&root, "task_osc_wd", &osc_term, Some(1));
    let ticket_id = enqueue_notify(&root, "task_osc_wd", "osc watchdog wake");

    let cfg = LaneConfig::new(&root).with_timeout_secs(5.0);
    let mut runtime = orbitd::DaemonRuntime::new();

    // Tick 1 while child reports OSC 7501 working -> deferred, and watchdog records Termd:Working.
    let _ = runtime.run_tick_nonblocking(&cfg).await.unwrap();
    let first_outcomes = runtime.drain_active_lanes().await;
    assert!(
        first_outcomes
            .iter()
            .any(|o| o.ticket_id == ticket_id && o.status == EffectStatus::Deferred),
        "expected initial Working deferral: {first_outcomes:?}"
    );

    // Wait for watchdog to observe Working -> Idle transition via OSC 7501 (with ZERO hooks)
    // and verify SeatStatusSource::Termd is persisted and drives delivery well before 2s backoff.
    wait_log_contains(&log_osc, "IDLE:1", Duration::from_secs(3)).await;
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_termd_idle = false;
    let mut delivered = false;
    while Instant::now() < deadline {
        let tick = runtime.run_tick_nonblocking(&cfg).await.unwrap();
        let drained = runtime.drain_active_lanes().await;
        if tick
            .lane_outcomes
            .iter()
            .chain(drained.iter())
            .any(|o| o.ticket_id == ticket_id && o.status == EffectStatus::Delivered)
        {
            delivered = true;
        }
        if let Ok(Some(st)) =
            orbit_core::v5::seat_status::read_seat_status(&root, "task_osc_wd", "executor")
            && st.source == orbit_core::v5::seat_status::SeatStatusSource::Termd
            && st.state == orbit_core::v5::seat_status::SeatRuntimeState::Idle
        {
            saw_termd_idle = true;
        }
        if saw_termd_idle && delivered {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    assert!(
        saw_termd_idle,
        "watchdog must persist structured OSC 7501 state as SeatStatusSource::Termd"
    );
    assert!(
        delivered,
        "Termd:Idle transition must allow wake delivery without hooks"
    );

    // Verify unchanged cached OSC 7501 Idle across subsequent watchdog polls does NOT
    // refresh `updated_at_ms` (preventing false early retry backoff bypass).
    let idle_ts_before =
        orbit_core::v5::seat_status::read_seat_status(&root, "task_osc_wd", "executor")
            .unwrap()
            .expect("termd idle status")
            .updated_at_ms;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = runtime.run_tick_nonblocking(&cfg).await.unwrap();
    let _ = runtime.drain_active_lanes().await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let _ = runtime.run_tick_nonblocking(&cfg).await.unwrap();
    let _ = runtime.drain_active_lanes().await;
    let idle_ts_after =
        orbit_core::v5::seat_status::read_seat_status(&root, "task_osc_wd", "executor")
            .unwrap()
            .expect("termd idle status after extra polls")
            .updated_at_ms;
    assert_eq!(
        idle_ts_after, idle_ts_before,
        "unchanged cached OSC Idle across polls must NOT refresh updated_at_ms"
    );

    runtime.shutdown().await;
    server.shutdown().await;
}

#[cfg(feature = "tui")]
#[tokio::test]
async fn real_termd_server_and_tui_client_large_snapshot_attaches_without_manual_credit() {
    let _guard = SERIAL.lock().await;
    let area = TempArea::new("large-snap-tui");
    let root = area.root.clone();
    create_task(&root, "task_large_snap");

    let server = TestServer::start(SeatRuntimeConfig::default()).await;
    let mut creator =
        TermdClient::connect(&server.endpoint, "snap-creator", ClientRole::Interactive)
            .await
            .unwrap();
    let log_path = area.base.join("large_snap.log");
    let exe = std::env::current_exe().unwrap();
    let mut env = BTreeMap::new();
    env.insert(CHILD_ENV.to_string(), "large_colored_snapshot".to_string());
    env.insert(LOG_ENV.to_string(), log_path.display().to_string());
    let created = creator
        .create_session(&SessionCreateParams {
            cwd: root.display().to_string(),
            argv: vec![
                exe.display().to_string(),
                "fake_agent_child_entry".to_string(),
                "--exact".to_string(),
                "--nocapture".to_string(),
                "--test-threads=1".to_string(),
            ],
            env,
            cols: 200,
            rows: 120,
            labels: BTreeMap::new(),
        })
        .await
        .expect("create 200x120 colored session");
    server.track_pid(created.child_pid);
    wait_log_contains(&log_path, "READY:1", Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Bind the native_termd seat and drive REAL orbit-tui `TermdClientHandle` + `AppState`
    // with ZERO manual credit calls!
    bind_native_termd_seat(
        &root,
        "task_large_snap",
        &created.term_id,
        Some(created.generation),
    );
    let status = orbit_core::v4::read_global_status(&root, true, false).unwrap();
    let mut app = orbit_tui::app::AppState::new(
        root.clone(),
        status,
        Some("task_large_snap".to_string()),
        true, // Observer so host viewport does not shrink the 200x120 PTY before snapshot verification
        false,
        (220, 128),
    );

    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let client = orbit_tui::termd_client::TermdClientHandle::spawn(
        server.endpoint.clone(),
        ClientRole::Observer,
        ev_tx,
    );

    // Switch AppState to Agents tab and forward emitted AppActions to the real client.
    app.enter_live_mode();
    let init_actions = app.sync_native_term_attachment();
    assert!(
        init_actions.iter().any(|a| matches!(
            a,
            orbit_tui::app::AppAction::TermdAttach { term_id, .. } if term_id == &created.term_id
        )),
        "expected TermdAttach action: {init_actions:?}"
    );
    for act in init_actions {
        if let orbit_tui::app::AppAction::TermdAttach {
            term_id,
            size_leader_eligible,
        } = act
        {
            client.attach(term_id, size_leader_eligible);
        }
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut total_data_bytes = 0usize;
    let mut saw_resync = false;
    let mut saw_end_marker = false;
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(100), ev_rx.recv()).await {
            Ok(Some(ev)) => {
                if let orbit_tui::termd_client::TermdClientEvent::DataOut { ref bytes, .. } = ev {
                    total_data_bytes += bytes.len();
                }
                if matches!(ev, orbit_tui::termd_client::TermdClientEvent::Resync { .. }) {
                    saw_resync = true;
                }
                let actions = app.reduce(orbit_tui::app::AppEvent::Termd(ev));
                for act in actions {
                    if let orbit_tui::app::AppAction::TermdAckBytes { term_id, bytes } = act {
                        client.ack_bytes(term_id, bytes);
                    }
                }
                if app
                    .term_mirrors
                    .get(&created.term_id)
                    .is_some_and(|m| m.visible_plain_text().contains("LARGE_SNAP_END_OK"))
                {
                    saw_end_marker = true;
                    break;
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }

    client.shutdown();
    server.shutdown().await;

    assert!(
        total_data_bytes > orbit_protocol::DEFAULT_ATTACH_CREDIT_BYTES as usize,
        "snapshot must exceed 256 KiB default attach credit window to exercise bounded top-up (got {total_data_bytes} bytes)"
    );
    assert!(
        saw_resync,
        "withheld >256 KiB initial snapshot must be delivered via ordered RESYNC after automatic bounded credit top-up"
    );
    assert!(
        saw_end_marker,
        "real orbit-tui mirror must receive full >256 KiB colored snapshot without manual credit (received {total_data_bytes} bytes)"
    );
}
