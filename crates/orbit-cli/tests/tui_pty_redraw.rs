#![cfg(all(unix, feature = "tui"))]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "orbit-{prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(fs::canonicalize(&dir).unwrap_or(dir))
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Verify fullscreen view transitions (`Board` -> `Agents` -> `Files`) emit query-free
/// `CSI 2J` clears wrapped in `CSI ?2026h ... CSI ?2026l` WITHOUT issuing `CSI 6n` cursor
/// position queries (which would stall up to 2s when the host terminal withholds replies).
#[test]
fn tui_fullscreen_surface_transitions_clear_without_csi_6n_cursor_query() {
    let tmp = TempDirGuard::new("pty-redraw");
    let repo = tmp.0.join("repo");
    let home = tmp.0.join("home");
    fs::create_dir_all(&repo).expect("mkdir repo");
    fs::create_dir_all(home.join(".config/orbit")).expect("mkdir home config");

    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status()
            .expect("git init")
            .success()
    );
    fs::write(repo.join("README.md"), "# Test Repo\n").expect("write readme");

    let orbit_bin = env!("CARGO_BIN_EXE_orbit");
    let init = Command::new(orbit_bin)
        .args([
            "--root",
            repo.to_str().unwrap(),
            "init-task",
            "--task",
            "pty_redraw_task",
            "--goal",
            "Verify query-free fullscreen redraw",
            "--mode",
            "solo",
            "--by",
            "solo",
        ])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .output()
        .expect("init-task");
    assert!(
        init.status.success(),
        "init-task failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let script = r#"
import fcntl, os, pty, select, signal, struct, sys, termios, time

orbit_bin, repo, home = sys.argv[1], sys.argv[2], sys.argv[3]
pid, fd = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm-256color"
    os.environ["HOME"] = home
    os.environ["XDG_CONFIG_HOME"] = os.path.join(home, ".config")
    os.environ["ORBIT_TERMD_SOCKET"] = os.path.join(home, "termd.sock")
    os.environ["ORBIT_GRAPHICS"] = "off"
    os.execvp(orbit_bin, [
        orbit_bin, "--root", repo, "tui", "--readonly", "--task", "pty_redraw_task"
    ])

fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 110, 0, 0))

def read_until_sync_end(timeout=1.5):
    deadline = time.monotonic() + timeout
    buf = b""
    while time.monotonic() < deadline:
        rem = max(0.01, deadline - time.monotonic())
        r, _, _ = select.select([fd], [], [], min(0.05, rem))
        if r:
            try:
                chunk = os.read(fd, 65536)
                if not chunk:
                    break
                buf += chunk
                if b"\x1b[?2026l" in buf:
                    # Brief drain for trailing flush bytes
                    time.sleep(0.03)
                    while True:
                        r2, _, _ = select.select([fd], [], [], 0.01)
                        if not r2:
                            break
                        c2 = os.read(fd, 65536)
                        if not c2:
                            break
                        buf += c2
                    break
            except OSError:
                break
    return buf

try:
    # Startup frame (withhold ALL CSI 6n cursor replies from the very beginning)
    startup = read_until_sync_end(3.0)
    assert b"\x1b[?2026h" in startup and b"\x1b[?2026l" in startup, f"missing startup sync frame: len={len(startup)}"

    for label, key in [("Board->Agents", b"2"), ("Agents->Files", b"3"), ("Files->Board", b"1")]:
        t0 = time.monotonic()
        os.write(fd, key)
        frame = read_until_sync_end(1.5)
        elapsed = time.monotonic() - t0
        assert b"\x1b[6n" not in frame, f"{label}: unexpected CSI 6n cursor query in {elapsed:.3f}s"
        assert b"\x1b[?2026h" in frame, f"{label}: missing CSI ?2026h sync start"
        assert b"\x1b[2J" in frame, f"{label}: missing CSI 2J fullscreen clear"
        assert b"\x1b[?2026l" in frame, f"{label}: missing CSI ?2026l sync end"
        assert elapsed < 1.0, f"{label}: stalled {elapsed:.3f}s waiting on terminal reply"

    os.write(fd, b"q")
    end_deadline = time.monotonic() + 2.0
    exited = False
    while time.monotonic() < end_deadline:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                if not os.read(fd, 65536):
                    break
            except OSError:
                break
        wpid, st = os.waitpid(pid, os.WNOHANG)
        if wpid == pid:
            assert os.WIFEXITED(st) and os.WEXITSTATUS(st) == 0, f"bad exit status: {st}"
            exited = True
            break
    if not exited:
        # PTY EOF/EIO arrives as child exits; reap briefly.
        reap_deadline = time.monotonic() + 1.0
        while time.monotonic() < reap_deadline:
            wpid, st = os.waitpid(pid, os.WNOHANG)
            if wpid == pid:
                assert os.WIFEXITED(st) and os.WEXITSTATUS(st) == 0, f"bad exit status: {st}"
                exited = True
                break
            time.sleep(0.02)
    assert exited, "orbit tui did not exit cleanly after q"
finally:
    try:
        wpid, _ = os.waitpid(pid, os.WNOHANG)
        if wpid == 0:
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
    except ChildProcessError:
        pass
    os.close(fd)
"#;

    let out = Command::new("python3")
        .args([
            "-c",
            script,
            orbit_bin,
            repo.to_str().unwrap(),
            home.to_str().unwrap(),
        ])
        .output()
        .expect("run python3 PTY regression");
    assert!(
        out.status.success(),
        "PTY redraw regression failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Verify `--inline` mode repaints the entire inline cockpit after returning from an external
/// `$VISUAL`/`$EDITOR` that clears the screen (invalidating Ratatui's back buffer in `resume()`).
#[test]
fn tui_inline_resume_after_external_editor_repaints_full_cockpit() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDirGuard::new("pty-inline-editor");
    let repo = tmp.0.join("repo");
    let home = tmp.0.join("home");
    fs::create_dir_all(&repo).expect("mkdir repo");
    fs::create_dir_all(home.join(".config/orbit")).expect("mkdir home config");

    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"])
            .status()
            .expect("git init")
            .success()
    );
    fs::write(repo.join("AAA_README.md"), "# Inline Editor Test Repo\n").expect("write readme");

    // Suppress startup daemon health modal so the test goes straight to Board -> Files -> $VISUAL.
    fs::write(
        home.join(".config/orbit/settings.json"),
        r#"{"schema_version":1,"daemon_auto_start":false}"#,
    )
    .expect("write settings");

    let editor_script = tmp.0.join("fake_editor.sh");
    fs::write(&editor_script, "#!/bin/sh\nprintf '\\033[2JEDITOR_MARK'\n")
        .expect("write fake editor");
    let mut perms = fs::metadata(&editor_script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&editor_script, perms).expect("chmod fake editor");

    let orbit_bin = env!("CARGO_BIN_EXE_orbit");
    let init = Command::new(orbit_bin)
        .args([
            "--root",
            repo.to_str().unwrap(),
            "init-task",
            "--task",
            "inline_editor_task",
            "--goal",
            "Verify inline editor resume redraw",
            "--mode",
            "solo",
            "--by",
            "solo",
        ])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .output()
        .expect("init-task");
    assert!(
        init.status.success(),
        "init-task failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let mode_set = Command::new(orbit_bin)
        .args([
            "--root",
            repo.to_str().unwrap(),
            "mode",
            "--task",
            "inline_editor_task",
            "--execution",
            "manual",
        ])
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .output()
        .expect("set manual mode");
    assert!(
        mode_set.status.success(),
        "mode set failed: {}",
        String::from_utf8_lossy(&mode_set.stderr)
    );

    let script = r#"
import fcntl, os, pty, select, signal, struct, sys, termios, time

orbit_bin, repo, home, editor = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
pid, fd = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm-256color"
    os.environ["HOME"] = home
    os.environ["XDG_CONFIG_HOME"] = os.path.join(home, ".config")
    os.environ["ORBIT_TERMD_SOCKET"] = os.path.join(home, "termd.sock")
    os.environ["ORBIT_GRAPHICS"] = "off"
    os.environ["VISUAL"] = editor
    os.execvp(orbit_bin, [
        orbit_bin, "--root", repo, "tui", "--inline", "--task", "inline_editor_task"
    ])

fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 110, 0, 0))

def read_and_answer_dsr(until_token, timeout=3.0):
    deadline = time.monotonic() + timeout
    buf = b""
    dsr_answered = 0
    while time.monotonic() < deadline:
        rem = max(0.01, deadline - time.monotonic())
        r, _, _ = select.select([fd], [], [], min(0.05, rem))
        if r:
            try:
                chunk = os.read(fd, 65536)
                if not chunk:
                    break
                buf += chunk
                # Answer any CSI 6n cursor position query from ratatui inline viewport init/resume
                n_queries = buf.count(b"\x1b[6n")
                while dsr_answered < n_queries:
                    os.write(fd, b"\x1b[1;1R")
                    dsr_answered += 1
                if until_token in buf:
                    time.sleep(0.08)
                    while True:
                        r2, _, _ = select.select([fd], [], [], 0.02)
                        if not r2:
                            break
                        c2 = os.read(fd, 65536)
                        if not c2:
                            break
                        buf += c2
                        n_q2 = buf.count(b"\x1b[6n")
                        while dsr_answered < n_q2:
                            os.write(fd, b"\x1b[1;1R")
                            dsr_answered += 1
                    break
            except OSError:
                break
    return buf

try:
    startup = read_and_answer_dsr(b"\x1b[?2026l", 3.0)
    assert b"\x1b[?2026l" in startup, f"missing inline startup frame: len={len(startup)}"

    # Switch to Files tab ('3'), focus/open AAA_README.md ('\r'), and launch external $VISUAL ('e')
    os.write(fd, b"3")
    files_frame = read_and_answer_dsr(b"AAA_README.md", 2.0)
    assert b"AAA_README.md" in files_frame, f"Files tab did not render AAA_README.md: len={len(files_frame)}"

    os.write(fd, b"\r")
    time.sleep(0.08)
    os.write(fd, b"e")
    after_editor = read_and_answer_dsr(b"Returned from $EDITOR", 3.0)
    assert b"EDITOR_MARK" in after_editor, f"fake editor did not run: {after_editor[:400]!r}"
    idx = after_editor.index(b"EDITOR_MARK") + len(b"EDITOR_MARK")
    resumed = after_editor[idx:]
    assert b"Returned from $EDITOR" in resumed, f"missing editor return toast: len={len(resumed)}"
    assert b"AAA_README.md" in resumed, f"inline resume did not repaint cockpit AAA_README.md (len={len(resumed)}): {resumed[:400]!r}"

    os.write(fd, b"q")
    reap_deadline = time.monotonic() + 2.0
    exited = False
    while time.monotonic() < reap_deadline:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                if not os.read(fd, 65536):
                    break
            except OSError:
                break
        wpid, st = os.waitpid(pid, os.WNOHANG)
        if wpid == pid:
            assert os.WIFEXITED(st) and os.WEXITSTATUS(st) == 0, f"bad exit status: {st}"
            exited = True
            break
    if not exited:
        reap2 = time.monotonic() + 1.0
        while time.monotonic() < reap2:
            wpid, st = os.waitpid(pid, os.WNOHANG)
            if wpid == pid:
                assert os.WIFEXITED(st) and os.WEXITSTATUS(st) == 0, f"bad exit status: {st}"
                exited = True
                break
            time.sleep(0.02)
    assert exited, "orbit tui --inline did not exit cleanly after q"
finally:
    try:
        wpid, _ = os.waitpid(pid, os.WNOHANG)
        if wpid == 0:
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
    except ChildProcessError:
        pass
    os.close(fd)
"#;

    let out = Command::new("python3")
        .args([
            "-c",
            script,
            orbit_bin,
            repo.to_str().unwrap(),
            home.to_str().unwrap(),
            editor_script.to_str().unwrap(),
        ])
        .output()
        .expect("run python3 inline PTY regression");
    assert!(
        out.status.success(),
        "inline editor PTY regression failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
