//! P1.0 deterministic `fake_agent_tui` driven through a real `portable-pty` PTY.
//!
//! The child entry point re-execs this same test binary (`std::env::current_exe()`)
//! with `ORBIT_FAKE_AGENT_SCENARIO` set, so there is zero external interpreter
//! dependency.

use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use orbit_vt::{AlacrittyVtEngine, VtEngine};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

const CHILD_SCENARIO_ENV: &str = "ORBIT_FAKE_AGENT_SCENARIO";
const OSC_7501_CAPABILITY_REPLY: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

// ---------------------------------------------------------------------------
// Child-side fake agent process (raw-termios FFI on Unix; no-op on Windows)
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

/// Put the PTY slave (stdin/stdout) into raw mode so escape-sequence replies are
/// delivered byte-by-byte without echo or canonical line buffering.
#[cfg(unix)]
fn enable_raw_mode() {
    const STDIN_FILENO: i32 = 0;
    const TCSANOW: i32 = 0;
    let mut termios = Termios([0u8; 256]);
    // SAFETY: `termios` is an over-sized, 8-byte-aligned buffer that libc fills.
    let rc = unsafe { tcgetattr(STDIN_FILENO, &mut termios) };
    if rc == 0 {
        // SAFETY: cfmakeraw/tcsetattr operate on the same valid termios buffer.
        unsafe {
            cfmakeraw(&mut termios);
            let _ = tcsetattr(STDIN_FILENO, TCSANOW, &termios);
        }
    }
}

#[cfg(not(unix))]
fn enable_raw_mode() {}

fn child_write(bytes: &[u8]) {
    let mut out = std::io::stdout().lock();
    if out.write_all(bytes).is_ok() {
        let _ = out.flush();
    }
}

fn spawn_stdin_reader() -> Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    rx
}

fn wait_for_substrings(rx: &Receiver<Vec<u8>>, needles: &[&[u8]], timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut seen: Vec<u8> = Vec::new();
    loop {
        if needles.iter().all(|needle| contains(&seen, needle)) {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        match rx.recv_timeout(remaining) {
            Ok(chunk) => seen.extend_from_slice(&chunk),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                return needles.iter().all(|needle| contains(&seen, needle));
            }
        }
    }
}

fn run_handshake_child() -> Result<(), String> {
    let rx = spawn_stdin_reader();
    child_write(b"\x1b[2J\x1b[H");
    // Startup probes: DSR (CSI 6n), DA1 (CSI c), OSC 10/11 colors, OSC 7501 `?`.
    child_write(b"\x1b[6n\x1b[c\x1b]10;?\x07\x1b]11;?\x07\x1b]7501;?\x1b\\");
    let expected: [&[u8]; 5] = [
        b"\x1b[1;1R",
        b"\x1b[?6c",
        b"]10;rgb:",
        b"]11;rgb:",
        b"7501;?:states=",
    ];
    if !wait_for_substrings(&rx, &expected, Duration::from_secs(10)) {
        return Err("handshake replies not received in time".to_string());
    }
    child_write(b"\x1b]7501;state=idle:app=fake_agent\x1b\\\r\nHANDSHAKE_OK\r\n");
    Ok(())
}

fn burst_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(240 * 1024);
    payload.extend_from_slice(b"\x1b[2J\x1b[H");
    let target = 220 * 1024;
    let mut i = 0u32;
    while payload.len() < target {
        let line = match i % 7 {
            0 => format!("burst-{i:05} lorem ipsum dolor sit amet consectetur adipiscing elit\r\n"),
            1 => format!(
                "\x1b[36mburst-{i:05} cyan styled line with payload data 0123456789abcdef\x1b[0m\r\n"
            ),
            2 => format!("burst-{i:05} 中文测试宽字符行 with ascii tail\r\n"),
            _ => format!(
                "burst-{i:05} regular output line for throughput measurement {}\r\n",
                i.wrapping_mul(31) % 9973
            ),
        };
        payload.extend_from_slice(line.as_bytes());
        i += 1;
    }
    payload
}

fn run_burst_child() -> Result<(), String> {
    let rx = spawn_stdin_reader();
    let payload = burst_payload();
    for chunk in payload.chunks(8192) {
        child_write(chunk);
    }

    // Alternate-screen redraw with a CJK/Emoji frame; announce readiness and wait
    // for the parent's acknowledgement so the intermediate alt-screen state is
    // observable deterministically through the real PTY.
    child_write(
        "\x1b[?1049h\x1b[2J\x1b[H\x1b[1;33mALT FRAME\x1b[0m 中文测试 👨‍👩‍👧‍👦 ⚠️ ⚡ e\u{0301}\r\n\x1b]9999;ALT_READY\x07"
            .as_bytes(),
    );
    if !wait_for_substrings(&rx, &[b"A"], Duration::from_secs(10)) {
        return Err("alt-screen ack not received in time".to_string());
    }

    // Leave alt screen, draw the final primary frame, and emit the completion marker.
    child_write(
        "\x1b[?1049l\x1b[2J\x1b[H\
\x1b[1mP1.0 FRAME\x1b[0m 中文测试 👨‍👩‍👧‍👦 ⚠️ ⚡ e\u{0301}\r\n\
rgb \x1b[38;2;10;200;50mGREEN\x1b[0m dim \x1b[2mDIM\x1b[0m styled \x1b[31mRED\x1b[0m\r\n\
BURST_DONE\r\n"
            .as_bytes(),
    );
    Ok(())
}

/// Re-exec entry point: runs the fake agent when spawned with the scenario env var,
/// otherwise behaves as an inert passing test in normal `cargo test` runs.
#[test]
fn fake_agent_child_entry() {
    let Ok(scenario) = std::env::var(CHILD_SCENARIO_ENV) else {
        return;
    };
    enable_raw_mode();
    let result = match scenario.as_str() {
        "handshake" => run_handshake_child(),
        "burst" => run_burst_child(),
        other => Err(format!("unknown fake agent scenario: {other}")),
    };
    if let Err(err) = result {
        let _ = writeln!(std::io::stderr(), "fake_agent_child error: {err}");
        let _ = std::io::stderr().flush();
        std::process::exit(1);
    }
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}

// ---------------------------------------------------------------------------
// Parent-side PTY harness
// ---------------------------------------------------------------------------

struct PtyHarness {
    _master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    rx: Receiver<Vec<u8>>,
}

impl PtyHarness {
    fn spawn(scenario: &str, cols: u16, rows: u16) -> Self {
        let exe = std::env::current_exe().expect("current_exe");
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");
        let mut cmd = CommandBuilder::new(exe);
        cmd.args([
            "fake_agent_child_entry",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ]);
        cmd.env(CHILD_SCENARIO_ENV, scenario);
        let child = pair
            .slave
            .spawn_command(cmd)
            .expect("spawn fake_agent_child_entry");
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().expect("clone reader");
        let writer = pair.master.take_writer().expect("take writer");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        Self {
            _master: pair.master,
            writer,
            child,
            rx,
        }
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<Vec<u8>> {
        self.rx.recv_timeout(timeout).ok()
    }

    fn write_all(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).expect("write to PTY");
        self.writer.flush().expect("flush PTY");
    }

    fn child_exited(&mut self) -> bool {
        self.child.try_wait().expect("try_wait child").is_some()
    }
}

impl Drop for PtyHarness {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn pty_handshake_startup_queries_unblock_promptly() {
    let cols = 80u16;
    let rows = 24u16;
    let mut harness = PtyHarness::spawn("handshake", cols, rows);
    let mut vt = AlacrittyVtEngine::new(cols, rows);
    let started = Instant::now();
    let mut raw_out: Vec<u8> = Vec::new();
    let mut responses_sent: Vec<u8> = Vec::new();
    let mut sent_7501 = false;
    let mut ok = false;

    let deadline = started + Duration::from_secs(15);
    while Instant::now() < deadline && !ok {
        let Some(chunk) = harness.recv_timeout(Duration::from_millis(100)) else {
            if harness.child_exited() {
                break;
            }
            continue;
        };
        raw_out.extend_from_slice(&chunk);
        vt.feed_bytes(&chunk);
        let mut resp = vt.take_responses();
        if !sent_7501 && contains(&raw_out, b"\x1b]7501;?") {
            resp.extend_from_slice(OSC_7501_CAPABILITY_REPLY.as_bytes());
            sent_7501 = true;
        }
        if !resp.is_empty() {
            responses_sent.extend_from_slice(&resp);
            harness.write_all(&resp);
        }
        if contains(&raw_out, b"HANDSHAKE_OK") {
            ok = true;
        }
    }
    let elapsed = started.elapsed();

    assert!(
        ok,
        "handshake did not complete promptly; raw PTY output: {:?}",
        String::from_utf8_lossy(&raw_out)
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "query handshake should unblock promptly, took {elapsed:?}"
    );
    let sent = String::from_utf8_lossy(&responses_sent);
    assert!(sent.contains("\x1b[1;1R"), "missing DSR reply in {sent:?}");
    assert!(sent.contains("\x1b[?6c"), "missing DA1 reply in {sent:?}");
    assert!(
        sent.contains("]10;rgb:"),
        "missing OSC 10 foreground reply in {sent:?}"
    );
    assert!(
        sent.contains("]11;rgb:"),
        "missing OSC 11 background reply in {sent:?}"
    );
    assert!(
        sent.contains("7501;?:states="),
        "missing OSC 7501 capability reply in {sent:?}"
    );
    assert!(
        vt.take_responses().is_empty(),
        "take_responses() must drain after handshake"
    );
    let viewport = vt.plain_text_viewport().join("\n");
    assert!(
        viewport.contains("HANDSHAKE_OK"),
        "fake agent never reached prompt: {viewport}"
    );
    println!("P10_METRICS handshake_elapsed_ms={}", elapsed.as_millis());
}

#[test]
fn pty_burst_alt_screen_redraw_and_snapshot_parity() {
    let cols = 100u16;
    let rows = 30u16;
    let mut harness = PtyHarness::spawn("burst", cols, rows);
    let mut vt = AlacrittyVtEngine::new(cols, rows);
    let started = Instant::now();
    let mut raw_out: Vec<u8> = Vec::new();
    let mut alt_checked = false;
    let mut done = false;

    let deadline = started + Duration::from_secs(30);
    while Instant::now() < deadline && !done {
        let Some(chunk) = harness.recv_timeout(Duration::from_millis(100)) else {
            if harness.child_exited() {
                break;
            }
            continue;
        };
        raw_out.extend_from_slice(&chunk);
        vt.feed_bytes(&chunk);

        if !alt_checked && contains(&raw_out, b"ALT_READY") {
            assert!(
                vt.modes().alt_screen,
                "alt-screen redraw must be active before ack"
            );
            let alt_viewport = vt.plain_text_viewport().join("\n");
            assert!(
                alt_viewport.contains("ALT FRAME") && alt_viewport.contains("中文测试"),
                "alt-screen frame not rendered through PTY -> VT: {alt_viewport:?}"
            );
            assert!(
                alt_viewport.contains("👨‍👩‍👧‍👦"),
                "ZWJ emoji missing from alt frame: {alt_viewport:?}"
            );
            harness.write_all(b"A");
            alt_checked = true;
        }
        if contains(&raw_out, b"BURST_DONE") {
            done = true;
        }
    }
    let total_elapsed = started.elapsed();

    assert!(
        done,
        "burst scenario did not finish; raw tail: {:?}",
        String::from_utf8_lossy(&raw_out[raw_out.len().saturating_sub(512)..])
    );
    assert!(alt_checked, "alt-screen acknowledgement was never observed");
    assert!(
        raw_out.len() > 220 * 1024,
        "expected >220KB PTY burst, got {} bytes",
        raw_out.len()
    );
    assert!(
        !vt.modes().alt_screen,
        "leaving alt screen must clear alt_screen mode"
    );
    let viewport = vt.plain_text_viewport().join("\n");
    assert!(
        viewport.contains("P1.0 FRAME"),
        "final frame missing: {viewport:?}"
    );
    assert!(
        viewport.contains("中文测试")
            && viewport.contains("👨‍👩‍👧‍👦")
            && viewport.contains("⚠️")
            && viewport.contains("⚡")
            && viewport.contains("e\u{0301}"),
        "final grapheme frame incomplete: {viewport:?}"
    );

    // Snapshot latency + mirror parity.
    let snap_started = Instant::now();
    let snapshot = vt.render_ansi_snapshot();
    let snapshot_elapsed = snap_started.elapsed();

    let mirror_started = Instant::now();
    let mut mirror = AlacrittyVtEngine::new(cols, rows);
    mirror.feed_bytes(&snapshot);
    let mirror_elapsed = mirror_started.elapsed();

    assert_eq!(mirror.plain_text_viewport(), vt.plain_text_viewport());
    assert_eq!(mirror.cursor_pos(), vt.cursor_pos());
    assert_eq!(mirror.modes(), vt.modes());
    assert_eq!(
        mirror.snapshot_cells(0).cells,
        vt.snapshot_cells(0).cells,
        "mirror engine must match snapshot cells"
    );

    // Isolated VT replay throughput over the exact captured PTY byte stream.
    let replay_started = Instant::now();
    let mut replay = AlacrittyVtEngine::new(cols, rows);
    replay.feed_bytes(&raw_out);
    let replay_elapsed = replay_started.elapsed();
    assert_eq!(replay.plain_text_viewport(), vt.plain_text_viewport());
    assert_eq!(replay.history_end_line(), vt.history_end_line());

    let pty_secs = total_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let replay_secs = replay_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let pty_mb_s = (raw_out.len() as f64) / (1024.0 * 1024.0) / pty_secs;
    let replay_mb_s = (raw_out.len() as f64) / (1024.0 * 1024.0) / replay_secs;
    println!(
        "P10_METRICS burst_bytes={} pty_total_ms={} pty_throughput_mb_s={:.2} vt_replay_ms={} vt_replay_mb_s={:.2} snapshot_bytes={} snapshot_us={} mirror_us={} history_end={}",
        raw_out.len(),
        total_elapsed.as_millis(),
        pty_mb_s,
        replay_elapsed.as_millis(),
        replay_mb_s,
        snapshot.len(),
        snapshot_elapsed.as_micros(),
        mirror_elapsed.as_micros(),
        vt.history_end_line(),
    );
}
