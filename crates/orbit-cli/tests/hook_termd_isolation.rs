//! Stage 02 P1.1A CLI E2E: `orbit hook report` native `termd` seat isolation,
//! generation fencing (`ORBIT_TERMD_GENERATION` / `--generation`), and
//! harness-scoped `Notification` normalization.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::schema::{LivenessState, TaskMode};
use orbit_core::v5::seat_status::{SeatRuntimeState, SeatStatusSource, read_seat_status};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, bind_role_with_generation, list_sessions,
};
use serde_json::Value;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn orbit_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_orbit"))
}

struct TempArea {
    base: PathBuf,
    root: PathBuf,
    config_dir: PathBuf,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-p11a-hook-{tag}-{}-{seq}-{nanos}",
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
        Self {
            base,
            root,
            config_dir,
        }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn drops_log(&self) -> PathBuf {
        self.root.join(".orbit/daemon/hook-drops.log")
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn create_task(root: &Path, task_id: &str) {
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple(task_id, "hook isolation test task", "planner/p1");
    req.mode = TaskMode::Cowork;
    req.workspace = root.display().to_string();
    req.next = "planner — start".to_string();
    storage.create_task(req).unwrap();
}

#[allow(clippy::too_many_arguments)]
fn bind_seat(
    root: &Path,
    task_id: &str,
    role: &str,
    session_id: &str,
    harness: &str,
    transport: TransportKind,
    handle: &str,
    termd_generation: Option<u64>,
) {
    let req = BindRoleRequest {
        task_id: task_id.to_string(),
        role: role.to_string(),
        session_id: session_id.to_string(),
        harness: Some(harness.to_string()),
        transport,
        handle: Some(handle.to_string()),
        acp_session_id: None,
        cwd: Some(root.display().to_string()),
        model: None,
        thinking: None,
        host: None,
        pid: None,
        replace: false,
        liveness_override: (transport != TransportKind::NativeTermd).then_some(LivenessState::Live),
    };
    bind_role_with_generation(root, req, termd_generation, 2.0).unwrap();
}

fn run_hook(
    area: &TempArea,
    args: &[&str],
    envs: &[(&str, &str)],
    stdin_json: Option<&str>,
) -> Output {
    let mut cmd = Command::new(orbit_bin());
    cmd.arg("--root").arg(area.root());
    cmd.arg("hook").arg("report");
    cmd.args(args);
    cmd.env("ORBIT_CONFIG_DIR", &area.config_dir);
    cmd.env("ORBIT_TRUST_FILE", area.base.join("trust.json"));
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    for key in [
        "ORBIT_TARGET_ROOT",
        "ORBIT_REPO_DIR",
        "ORBIT_TASK_ID",
        "ORBIT_SEAT_KEY",
        "ORBIT_ROLE",
        "ORBIT_SESSION_ID",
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
    for (key, val) in envs {
        cmd.env(key, val);
    }
    match stdin_json {
        Some(body) => {
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = cmd.spawn().expect("spawn orbit hook report");
            child
                .stdin
                .take()
                .expect("stdin pipe")
                .write_all(body.as_bytes())
                .expect("write hook stdin");
            child.wait_with_output().expect("wait orbit hook report")
        }
        None => {
            cmd.arg("--no-stdin");
            cmd.output().expect("run orbit hook report")
        }
    }
}

fn assert_ok(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "hook report failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "non-antigravity hook report must stay silent: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn termd_handle_short_circuits_outer_multiplexer_env_and_preserves_outer_seats() {
    let area = TempArea::new("outer-mux");
    let root = area.root();
    create_task(root, "hook_demo");

    // Native termd seat plus look-alike outer mux seats that share the same harness/cwd.
    bind_seat(
        root,
        "hook_demo",
        "executor",
        "executor/term-abc",
        "pi",
        TransportKind::NativeTermd,
        "termd://term_abc",
        Some(7),
    );
    bind_seat(
        root,
        "hook_demo",
        "planner",
        "planner/tmux",
        "pi",
        TransportKind::TmuxPane,
        "%42",
        None,
    );
    bind_seat(
        root,
        "hook_demo",
        "tracker",
        "tracker/rex",
        "pi",
        TransportKind::RexBlock,
        "rex://block:outer1",
        None,
    );
    bind_seat(
        root,
        "hook_demo",
        "reviewer",
        "reviewer/herdr",
        "pi",
        TransportKind::HerdrPane,
        "herdr://sess-1/pane-9",
        None,
    );

    let sessions_before: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".orbit/sessions.json")).unwrap())
            .unwrap();

    let output = run_hook(
        &area,
        &[
            "--harness",
            "pi",
            "--event",
            "Stop",
            "--cwd",
            &root.display().to_string(),
        ],
        &[
            ("TMUX_PANE", "%42"),
            ("REX_BLOCK", "block:outer1"),
            ("HERDR_PANE_ID", "pane-9"),
            ("HERDR_SESSION", "sess-1"),
            ("ORBIT_TERMD_TERM_ID", "term_abc"),
            ("ORBIT_TERMD_GENERATION", "7"),
        ],
        None,
    );
    assert_ok(&output);

    // Explicit termd env short-circuit -> zero drop log entries (no ambiguity).
    assert!(
        !area.drops_log().exists(),
        "unexpected hook drop log: {:?}",
        fs::read_to_string(area.drops_log()).ok()
    );

    // Attribution went exclusively to the termd seat.
    let executor = read_seat_status(root, "hook_demo", "executor")
        .unwrap()
        .expect("termd seat status");
    assert_eq!(executor.state, SeatRuntimeState::Idle);
    assert_eq!(executor.last_event, "stop");
    assert_eq!(executor.source, SeatStatusSource::Hook);
    assert_eq!(executor.harness, "pi");

    // Outer tmux/rex/herdr seats remain completely untouched.
    for seat in ["planner", "tracker", "reviewer"] {
        assert!(
            read_seat_status(root, "hook_demo", seat).unwrap().is_none(),
            "outer seat {seat} must not be mutated by termd hook"
        );
    }

    let sessions_after: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".orbit/sessions.json")).unwrap())
            .unwrap();
    for seat_key in ["planner", "tracker", "reviewer"] {
        let before = sessions_before["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == seat_key)
            .unwrap();
        let after = sessions_after["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == seat_key)
            .unwrap();
        assert_eq!(before, after, "outer seat {seat_key} session mutated");
    }
}

#[test]
fn termd_generation_matching_via_env_and_flag_and_mismatch_drops_cleanly() {
    let area = TempArea::new("generation");
    let root = area.root();
    create_task(root, "hook_gen");
    bind_seat(
        root,
        "hook_gen",
        "executor",
        "executor/term-abc",
        "pi",
        TransportKind::NativeTermd,
        "termd://term_abc",
        Some(7),
    );
    let cwd = root.display().to_string();

    // 1. Matching generation via ORBIT_TERMD_GENERATION env updates seat status.
    let ok_env = run_hook(
        &area,
        &[
            "--harness",
            "pi",
            "--event",
            "UserPromptSubmit",
            "--cwd",
            &cwd,
        ],
        &[
            ("ORBIT_TERMD_TERM_ID", "term_abc"),
            ("ORBIT_TERMD_GENERATION", "7"),
        ],
        None,
    );
    assert_ok(&ok_env);
    assert!(!area.drops_log().exists());
    let baseline = read_seat_status(root, "hook_gen", "executor")
        .unwrap()
        .expect("seat status after matching env generation");
    assert_eq!(baseline.state, SeatRuntimeState::Working);
    assert_eq!(baseline.last_event, "UserPromptSubmit");
    assert_eq!(baseline.source, SeatStatusSource::Hook);

    // 2. Mismatched ORBIT_TERMD_GENERATION drops cleanly with reason=generation_mismatch
    //    and does NOT mutate seat status.
    let mismatch_env = run_hook(
        &area,
        &["--harness", "pi", "--event", "Stop", "--cwd", &cwd],
        &[
            ("ORBIT_TERMD_TERM_ID", "term_abc"),
            ("ORBIT_TERMD_GENERATION", "999"),
        ],
        None,
    );
    assert_ok(&mismatch_env);
    let drops = fs::read_to_string(area.drops_log()).expect("hook-drops.log created");
    let drop_lines: Vec<&str> = drops.lines().collect();
    assert_eq!(drop_lines.len(), 1, "expected one drop line: {drops}");
    assert!(
        drop_lines[0].contains("reason=generation_mismatch"),
        "missing reason: {}",
        drop_lines[0]
    );
    assert!(drop_lines[0].contains("harness=pi"));
    assert!(drop_lines[0].contains("event=stop"));
    assert!(drop_lines[0].contains("handles=termd://term_abc,term_abc"));
    let after_drop = read_seat_status(root, "hook_gen", "executor")
        .unwrap()
        .expect("seat status must remain");
    assert_eq!(after_drop.state, baseline.state);
    assert_eq!(after_drop.last_event, baseline.last_event);
    assert_eq!(after_drop.updated_at_ms, baseline.updated_at_ms);
    assert_eq!(after_drop.seq, baseline.seq);

    // 3. Matching generation via --generation flag (no env var) updates seat status.
    let ok_flag = run_hook(
        &area,
        &[
            "--harness",
            "pi",
            "--event",
            "Stop",
            "--cwd",
            &cwd,
            "--generation",
            "7",
        ],
        &[("ORBIT_TERMD_TERM_ID", "term_abc")],
        None,
    );
    assert_ok(&ok_flag);
    let updated = read_seat_status(root, "hook_gen", "executor")
        .unwrap()
        .expect("seat status after matching flag generation");
    assert_eq!(updated.state, SeatRuntimeState::Idle);
    assert_eq!(updated.last_event, "stop");
    assert_eq!(updated.source, SeatStatusSource::Hook);
    assert!(
        updated.seq > baseline.seq,
        "matching flag report should update status sequence"
    );
    assert_eq!(
        fs::read_to_string(area.drops_log())
            .unwrap()
            .lines()
            .count(),
        1,
        "matching flag generation must not drop"
    );

    // 4. Mismatched --generation flag also drops cleanly without mutating status.
    let mismatch_flag = run_hook(
        &area,
        &[
            "--harness",
            "pi",
            "--event",
            "UserPromptSubmit",
            "--cwd",
            &cwd,
            "--generation",
            "123",
        ],
        &[("ORBIT_TERMD_TERM_ID", "term_abc")],
        None,
    );
    assert_ok(&mismatch_flag);
    let drops = fs::read_to_string(area.drops_log()).unwrap();
    let lines: Vec<&str> = drops.lines().collect();
    assert_eq!(lines.len(), 2, "expected second drop line: {drops}");
    assert!(lines[1].contains("reason=generation_mismatch"));
    assert!(lines[1].contains("event=userpromptsubmit") || lines[1].contains("UserPromptSubmit"));
    let unchanged = read_seat_status(root, "hook_gen", "executor")
        .unwrap()
        .expect("seat status must remain after flag mismatch");
    assert_eq!(unchanged.state, updated.state);
    assert_eq!(unchanged.last_event, updated.last_event);
    assert_eq!(unchanged.updated_at_ms, updated.updated_at_ms);
    assert_eq!(unchanged.seq, updated.seq);
}

#[test]
fn bare_notification_blocks_for_claude_but_is_ignored_for_codex_and_pi() {
    let area = TempArea::new("notification");
    let root = area.root();
    create_task(root, "hook_notify");
    bind_seat(
        root,
        "hook_notify",
        "planner",
        "planner/term-claude",
        "claude-code",
        TransportKind::NativeTermd,
        "termd://term_claude",
        None,
    );
    bind_seat(
        root,
        "hook_notify",
        "executor",
        "executor/term-codex",
        "codex",
        TransportKind::NativeTermd,
        "termd://term_codex",
        None,
    );
    bind_seat(
        root,
        "hook_notify",
        "tracker",
        "tracker/term-pi",
        "pi",
        TransportKind::NativeTermd,
        "termd://term_pi",
        None,
    );
    let cwd = root.display().to_string();

    // Bare Notification (no notification_type) blocks for claude-code.
    let claude = run_hook(
        &area,
        &[
            "--harness",
            "claude-code",
            "--event",
            "Notification",
            "--cwd",
            &cwd,
        ],
        &[("ORBIT_TERMD_TERM_ID", "term_claude")],
        None,
    );
    assert_ok(&claude);
    let claude_status = read_seat_status(root, "hook_notify", "planner")
        .unwrap()
        .expect("claude bare Notification should update seat status");
    assert_eq!(claude_status.state, SeatRuntimeState::Blocked);
    assert_eq!(claude_status.last_event, "Notification");
    assert_eq!(claude_status.source, SeatStatusSource::Hook);
    assert_eq!(claude_status.harness, "claude-code");

    // Bare Notification is ignored for codex and pi (no status, no drop log).
    for (harness, term_id, seat_key) in [
        ("codex", "term_codex", "executor"),
        ("pi", "term_pi", "tracker"),
    ] {
        let output = run_hook(
            &area,
            &[
                "--harness",
                harness,
                "--event",
                "Notification",
                "--cwd",
                &cwd,
            ],
            &[("ORBIT_TERMD_TERM_ID", term_id)],
            None,
        );
        assert_ok(&output);
        assert!(
            read_seat_status(root, "hook_notify", seat_key)
                .unwrap()
                .is_none(),
            "bare Notification must be ignored for harness {harness}"
        );
    }
    assert!(
        !area.drops_log().exists(),
        "ignored notifications should not append hook drop entries"
    );

    // Typed permission_prompt Notification blocks for non-Claude harnesses too.
    let codex_typed = run_hook(
        &area,
        &[
            "--harness",
            "codex",
            "--event",
            "Notification",
            "--cwd",
            &cwd,
        ],
        &[("ORBIT_TERMD_TERM_ID", "term_codex")],
        Some(r#"{"notification_type":"permission_prompt"}"#),
    );
    assert_ok(&codex_typed);
    let codex_status = read_seat_status(root, "hook_notify", "executor")
        .unwrap()
        .expect("typed permission_prompt Notification should block codex");
    assert_eq!(codex_status.state, SeatRuntimeState::Blocked);
    assert_eq!(codex_status.last_event, "Notification");
    assert_eq!(codex_status.harness, "codex");
}

#[test]
fn unmatched_termd_handle_never_falls_back_to_outer_mux_seat() {
    let area = TempArea::new("unmatched-termd");
    let root = area.root();
    let cwd = root.display().to_string();
    create_task(root, "hook_unmatched");

    // Bind ONLY a live outer tmux seat with the same harness and cwd (no native_termd seat).
    bind_seat(
        root,
        "hook_unmatched",
        "executor",
        "executor/outer-tmux",
        "pi",
        TransportKind::TmuxPane,
        "%99",
        None,
    );

    // Hook comes from an unbound/unmatched native termd session -> MUST NOT fall back to rank 1
    // (same harness + same cwd) and mutate the outer tmux seat.
    let out = run_hook(
        &area,
        &["--harness", "pi", "--event", "turn_start", "--cwd", &cwd],
        &[
            ("ORBIT_TERMD_TERM_ID", "term_unmatched_404"),
            ("ORBIT_TERMD_GENERATION", "1"),
            ("TMUX_PANE", "%99"),
        ],
        None,
    );
    assert_ok(&out);

    assert!(
        read_seat_status(root, "hook_unmatched", "executor")
            .unwrap()
            .is_none(),
        "unmatched termd:// hook must never hijack an outer multiplexer seat"
    );
    let drops =
        fs::read_to_string(area.drops_log()).expect("drop log must record no_matching_seat");
    assert!(
        drops.contains("reason=no_matching_seat") && drops.contains("termd://term_unmatched_404"),
        "expected no_matching_seat drop entry, got:\n{drops}"
    );
}

#[test]
fn generation_pinned_seat_rejects_missing_and_malformed_generation() {
    let area = TempArea::new("pinned-gen");
    let root = area.root();
    let cwd = root.display().to_string();
    create_task(root, "hook_pinned");

    // Pinned seat (`termd_generation = Some(5)`).
    bind_seat(
        root,
        "hook_pinned",
        "executor",
        "executor/pinned",
        "pi",
        TransportKind::NativeTermd,
        "termd://term_pinned",
        Some(5),
    );

    // Legacy unpinned seat (`termd_generation = None`).
    bind_seat(
        root,
        "hook_pinned",
        "reviewer",
        "reviewer/legacy",
        "pi",
        TransportKind::NativeTermd,
        "termd://term_legacy",
        None,
    );

    // Missing ORBIT_TERMD_GENERATION on pinned seat -> dropped as generation_mismatch.
    let missing = run_hook(
        &area,
        &["--harness", "pi", "--event", "turn_start", "--cwd", &cwd],
        &[("ORBIT_TERMD_TERM_ID", "term_pinned")],
        None,
    );
    assert_ok(&missing);
    assert!(
        read_seat_status(root, "hook_pinned", "executor")
            .unwrap()
            .is_none(),
        "missing generation must be rejected for generation-pinned seat"
    );

    // Malformed ORBIT_TERMD_GENERATION on pinned seat -> dropped as generation_mismatch.
    let malformed = run_hook(
        &area,
        &["--harness", "pi", "--event", "turn_start", "--cwd", &cwd],
        &[
            ("ORBIT_TERMD_TERM_ID", "term_pinned"),
            ("ORBIT_TERMD_GENERATION", "not-a-number"),
        ],
        None,
    );
    assert_ok(&malformed);
    assert!(
        read_seat_status(root, "hook_pinned", "executor")
            .unwrap()
            .is_none(),
        "malformed generation must be rejected for generation-pinned seat"
    );

    let drops = fs::read_to_string(area.drops_log()).expect("drop log should exist");
    let mismatch_count = drops
        .lines()
        .filter(|l| l.contains("reason=generation_mismatch") && l.contains("termd://term_pinned"))
        .count();
    assert_eq!(
        mismatch_count, 2,
        "both missing and malformed generations must log generation_mismatch:\n{drops}"
    );

    // Legacy unpinned seat without generation still succeeds.
    let legacy = run_hook(
        &area,
        &["--harness", "pi", "--event", "turn_start", "--cwd", &cwd],
        &[("ORBIT_TERMD_TERM_ID", "term_legacy")],
        None,
    );
    assert_ok(&legacy);
    let legacy_status = read_seat_status(root, "hook_pinned", "reviewer")
        .unwrap()
        .expect("legacy unpinned seat should accept hook without generation");
    assert_eq!(legacy_status.state, SeatRuntimeState::Working);
}

fn run_hook_raw(
    config_dir: &Path,
    trust_file: &Path,
    current_dir: &Path,
    hook_subcommand: &str,
    args: &[&str],
    envs: &[(&str, &str)],
    stdin_json: Option<&str>,
) -> Output {
    let mut cmd = Command::new(orbit_bin());
    cmd.current_dir(current_dir);
    cmd.arg("hook").arg(hook_subcommand);
    cmd.args(args);
    cmd.env("ORBIT_CONFIG_DIR", config_dir);
    cmd.env("ORBIT_TRUST_FILE", trust_file);
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    for key in [
        "ORBIT_TARGET_ROOT",
        "ORBIT_REPO_DIR",
        "ORBIT_TASK_ID",
        "ORBIT_SEAT_KEY",
        "ORBIT_ROLE",
        "ORBIT_SESSION_ID",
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
    for (key, val) in envs {
        cmd.env(key, val);
    }
    match stdin_json {
        Some(body) => {
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = cmd.spawn().expect("spawn orbit hook");
            child
                .stdin
                .take()
                .expect("stdin pipe")
                .write_all(body.as_bytes())
                .expect("write hook stdin");
            child.wait_with_output().expect("wait orbit hook")
        }
        None => {
            if hook_subcommand == "report" {
                cmd.arg("--no-stdin");
            }
            cmd.output().expect("run orbit hook")
        }
    }
}

#[test]
fn session_start_hook_verifies_bound_seat_generation_workspace_and_repo_isolation() {
    let area_a = TempArea::new("bound-ctx-a");
    let area_b = TempArea::new("bound-ctx-b");
    let root_a = area_a.root();
    let root_b = area_b.root();
    create_task(root_a, "bound_demo");
    // Repo B also has `bound_demo` with ZERO bound seats.
    create_task(root_b, "bound_demo");
    let cwd_a = root_a.display().to_string();
    let cwd_b = root_b.display().to_string();

    // Bind real live native_termd seats in repo A for Antigravity, Claude Code, Codex, and Pi.
    bind_seat(
        root_a,
        "bound_demo",
        "planner",
        "planner/agy1",
        "antigravity",
        TransportKind::NativeTermd,
        "termd://term_agy_a",
        Some(11),
    );
    bind_seat(
        root_a,
        "bound_demo",
        "executor",
        "executor/claude1",
        "claude-code",
        TransportKind::NativeTermd,
        "termd://term_claude_a",
        Some(12),
    );
    bind_seat(
        root_a,
        "bound_demo",
        "executor:2",
        "executor/slot2",
        "codex",
        TransportKind::NativeTermd,
        "termd://term_codex_a",
        Some(13),
    );
    bind_seat(
        root_a,
        "bound_demo",
        "reviewer",
        "reviewer/pi1",
        "pi",
        TransportKind::NativeTermd,
        "termd://term_pi_a",
        Some(14),
    );

    // 1. Positive: Antigravity emits strict protojson injectSteps[].systemMessage.systemMessage.
    let agy_envs = [
        ("ORBIT_TASK_ID", "bound_demo"),
        ("ORBIT_SEAT_KEY", "planner"),
        ("ORBIT_ROLE", "planner"),
        ("ORBIT_SESSION_ID", "planner/agy1"),
        ("ORBIT_TERMD_TERM_ID", "term_agy_a"),
        ("ORBIT_TERMD_GENERATION", "11"),
    ];
    let agy = run_hook_raw(
        &area_a.config_dir,
        &area_a.base.join("trust.json"),
        root_b,
        "report",
        &["--harness", "antigravity"],
        &agy_envs,
        Some(&format!(
            r#"{{"hookEventName":"SessionStart","workspacePaths":[{}]}}"#,
            serde_json::to_string(&cwd_a).unwrap()
        )),
    );
    assert_eq!(agy.status.code(), Some(0));
    let agy_val: Value = serde_json::from_slice(&agy.stdout).expect("antigravity JSON stdout");
    let agy_msg = agy_val["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("antigravity systemMessage");
    assert!(agy_msg.contains("task=bound_demo role=planner session=planner/agy1"));

    // 2. Negative P2 regression: Antigravity process cwd=A, workspacePaths=[B] (no seat in B) -> `{}`!
    let agy_wrong_ws = run_hook_raw(
        &area_a.config_dir,
        &area_a.base.join("trust.json"),
        root_a,
        "report",
        &["--harness", "antigravity"],
        &agy_envs,
        Some(&format!(
            r#"{{"hookEventName":"SessionStart","workspacePaths":[{}]}}"#,
            serde_json::to_string(&cwd_b).unwrap()
        )),
    );
    assert_eq!(agy_wrong_ws.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&agy_wrong_ws.stdout).trim(),
        "{}",
        "Antigravity workspacePaths=[B] must not fall back to process cwd=A and inject repo A"
    );

    // 3. Positive: Claude Code & Codex emit hookSpecificOutput.additionalContext for their bound seats.
    for (h, seat_key, role, session_id, term_id, generation) in [
        (
            "claude-code",
            "executor",
            "executor",
            "executor/claude1",
            "term_claude_a",
            "12",
        ),
        (
            "codex",
            "executor:2",
            "executor",
            "executor/slot2",
            "term_codex_a",
            "13",
        ),
    ] {
        let envs = [
            ("ORBIT_TASK_ID", "bound_demo"),
            ("ORBIT_SEAT_KEY", seat_key),
            ("ORBIT_ROLE", role),
            ("ORBIT_SESSION_ID", session_id),
            ("ORBIT_TERMD_TERM_ID", term_id),
            ("ORBIT_TERMD_GENERATION", generation),
        ];
        let out = run_hook_raw(
            &area_a.config_dir,
            &area_a.base.join("trust.json"),
            root_a,
            "report",
            &["--harness", h, "--cwd", &cwd_a],
            &envs,
            Some(r#"{"hook_event_name":"SessionStart"}"#),
        );
        assert_eq!(out.status.code(), Some(0));
        let val: Value = serde_json::from_slice(&out.stdout).expect("hook JSON stdout");
        assert_eq!(val["hookSpecificOutput"]["hookEventName"], "SessionStart");
        let ctx = val["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .expect("additionalContext");
        assert!(ctx.contains(&format!(
            "task=bound_demo role={seat_key} session={session_id}"
        )));
    }

    // 4. Negative P1 regression: Codex in repo B (same task name `bound_demo`, ZERO seats) with
    //    inherited repo A env MUST stay silent (no "Already bound" injection).
    let codex_envs = [
        ("ORBIT_TASK_ID", "bound_demo"),
        ("ORBIT_SEAT_KEY", "executor:2"),
        ("ORBIT_ROLE", "executor"),
        ("ORBIT_SESSION_ID", "executor/slot2"),
        ("ORBIT_TERMD_TERM_ID", "term_codex_a"),
        ("ORBIT_TERMD_GENERATION", "13"),
    ];
    let codex_repo_b = run_hook_raw(
        &area_b.config_dir,
        &area_b.base.join("trust.json"),
        root_b,
        "report",
        &["--harness", "codex", "--cwd", &cwd_b],
        &codex_envs,
        Some(r#"{"hook_event_name":"SessionStart"}"#),
    );
    assert_ok(&codex_repo_b);

    // 5. Negative: wrong ORBIT_TERMD_GENERATION fails closed even in repo A.
    let codex_bad_gen = run_hook_raw(
        &area_a.config_dir,
        &area_a.base.join("trust.json"),
        root_a,
        "report",
        &["--harness", "codex", "--cwd", &cwd_a],
        &[
            ("ORBIT_TASK_ID", "bound_demo"),
            ("ORBIT_SEAT_KEY", "executor:2"),
            ("ORBIT_SESSION_ID", "executor/slot2"),
            ("ORBIT_TERMD_TERM_ID", "term_codex_a"),
            ("ORBIT_TERMD_GENERATION", "999"),
        ],
        Some(r#"{"hook_event_name":"SessionStart"}"#),
    );
    assert_ok(&codex_bad_gen);

    // 6. Positive + Negative: read-only `orbit hook context` for Pi/OpenCode.
    let pi_envs = [
        ("ORBIT_TASK_ID", "bound_demo"),
        ("ORBIT_SEAT_KEY", "reviewer"),
        ("ORBIT_ROLE", "reviewer"),
        ("ORBIT_SESSION_ID", "reviewer/pi1"),
        ("ORBIT_TERMD_TERM_ID", "term_pi_a"),
        ("ORBIT_TERMD_GENERATION", "14"),
    ];
    let ctx_ok = run_hook_raw(
        &area_a.config_dir,
        &area_a.base.join("trust.json"),
        root_a,
        "context",
        &["--harness", "pi", "--cwd", &cwd_a],
        &pi_envs,
        None,
    );
    assert_eq!(ctx_ok.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&ctx_ok.stdout)
            .contains("task=bound_demo role=reviewer session=reviewer/pi1")
    );
    // Read-only `hook context` must NOT mutate seat_status.
    assert!(
        read_seat_status(root_a, "bound_demo", "reviewer")
            .unwrap()
            .is_none(),
        "orbit hook context must be strictly read-only"
    );
    let ctx_repo_b = run_hook_raw(
        &area_b.config_dir,
        &area_b.base.join("trust.json"),
        root_b,
        "context",
        &["--harness", "pi", "--cwd", &cwd_b],
        &pi_envs,
        None,
    );
    assert_ok(&ctx_repo_b);

    // 7. Unbound or non-SessionStart stays silent (non-antigravity) / `{}` (antigravity).
    let unbound_codex = run_hook(
        &area_a,
        &["--harness", "codex", "--cwd", &cwd_a],
        &[],
        Some(r#"{"hook_event_name":"SessionStart"}"#),
    );
    assert_ok(&unbound_codex);
    let agy_stop = run_hook(
        &area_a,
        &["--harness", "antigravity", "--cwd", &cwd_a],
        &agy_envs,
        Some(r#"{"hookEventName":"Stop"}"#),
    );
    assert_eq!(agy_stop.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&agy_stop.stdout).trim(), "{}");
}

#[test]
fn pi_and_opencode_adapters_verify_bound_seat_and_reject_foreign_repos() {
    // Requires Node >= 22.6 for native TypeScript stripping of `orbit-seat-status.ts`.
    let node_ver = match Command::new("node").arg("--version").output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => return,
    };
    let major: u32 = node_ver
        .trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if major < 23 {
        return;
    }

    let area_a = TempArea::new("adapter-a");
    let area_b_empty = TempArea::new("adapter-b-empty");
    let area_c_same_task = TempArea::new("adapter-c-same");
    let root_a = area_a.root();
    let root_b = area_b_empty.root();
    let root_c = area_c_same_task.root();
    create_task(root_a, "adapter_task");
    // Repo B has NO task/state.md at all; repo C has `adapter_task` with ZERO seats.
    create_task(root_c, "adapter_task");

    bind_seat(
        root_a,
        "adapter_task",
        "executor",
        "executor/pi_live",
        "pi",
        TransportKind::NativeTermd,
        "termd://term_adapter_pi",
        Some(21),
    );
    bind_seat(
        root_a,
        "adapter_task",
        "reviewer",
        "reviewer/oc_live",
        "opencode",
        TransportKind::NativeTermd,
        "termd://term_adapter_oc",
        Some(22),
    );

    let fixtures = area_a.base.join("adapters");
    fs::create_dir_all(&fixtures).unwrap();
    fs::write(fixtures.join("package.json"), r#"{"type":"module"}"#).unwrap();

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let bin_json = serde_json::to_string(orbit_bin().to_str().unwrap()).unwrap();
    let pi_src = fs::read_to_string(repo_root.join("orbit/adapters/hooks/pi/orbit-seat-status.ts"))
        .unwrap()
        .replace("__ORBIT_BIN_JSON__", &bin_json);
    let oc_src =
        fs::read_to_string(repo_root.join("orbit/adapters/hooks/opencode/orbit-seat-status.js"))
            .unwrap()
            .replace("__ORBIT_BIN_JSON__", &bin_json);
    let pi_path = fixtures.join("orbit-seat-status.ts");
    let oc_path = fixtures.join("orbit-seat-status.js");
    fs::write(&pi_path, pi_src).unwrap();
    fs::write(&oc_path, oc_src).unwrap();

    let runner = fixtures.join("check.mjs");
    fs::write(
        &runner,
        r#"
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const [mode, modPath, cwd, expectMatch] = process.argv.slice(2);
const mod = await import(pathToFileURL(modPath).href);

if (mode === "pi") {
  const handlers = new Map();
  mod.default({ on: (ev, fn) => handlers.set(ev, fn) });
  const before = handlers.get("before_agent_start");
  assert.equal(typeof before, "function");
  const res = await before(
    { systemPrompt: "BASE" },
    { hasUI: true, cwd, sessionManager: { getSessionId: () => "pi-sess-1" } },
  );
  if (expectMatch) {
    assert.ok(res && typeof res.systemPrompt === "string", `expected injection in ${cwd}`);
    assert.ok(res.systemPrompt.includes(expectMatch), `got: ${res.systemPrompt}`);
    // Subagent Pi session (parentSession set, no UI) must NOT inject.
    const subRes = await before(
      { systemPrompt: "BASE" },
      { hasUI: false, cwd, sessionManager: { getHeader: () => ({ parentSession: "root-1" }) } },
    );
    assert.equal(subRes, undefined, "Pi subagent must not inject");
  } else {
    assert.equal(res, undefined, `expected NO injection in ${cwd}, got: ${JSON.stringify(res)}`);
  }
} else if (mode === "opencode") {
  const plugin = await mod.OrbitSeatStatusPlugin({ directory: cwd });
  const transform = plugin["experimental.chat.system.transform"];
  assert.equal(typeof transform, "function");
  const output = { system: ["BASE"] };
  await transform({ sessionID: "oc-sess-1" }, output);
  if (expectMatch) {
    assert.equal(output.system.length, 2, `expected injection in ${cwd}: ${JSON.stringify(output.system)}`);
    assert.ok(output.system[1].includes(expectMatch), `got: ${output.system[1]}`);
    // Child OpenCode session registered via parentID must NOT inject.
    await plugin.event({ event: { type: "session.created", properties: { info: { id: "oc-child-1", parentID: "oc-sess-1" } } } });
    const childOut = { system: ["BASE"] };
    await transform({ sessionID: "oc-child-1" }, childOut);
    assert.deepEqual(childOut.system, ["BASE"], "OpenCode subagent must not inject");
  } else {
    assert.deepEqual(output.system, ["BASE"], `expected NO injection in ${cwd}, got: ${JSON.stringify(output.system)}`);
  }
} else {
  throw new Error(`unknown mode ${mode}`);
}
"#,
    )
    .unwrap();

    let run_node =
        |mode: &str, mod_path: &Path, cwd: &Path, expect_match: &str, envs: &[(&str, &str)]| {
            let mut cmd = Command::new("node");
            cmd.current_dir(cwd);
            cmd.arg(&runner)
                .arg(mode)
                .arg(mod_path)
                .arg(cwd)
                .arg(expect_match);
            cmd.env("ORBIT_CONFIG_DIR", &area_a.config_dir);
            cmd.env("ORBIT_TRUST_FILE", area_a.base.join("trust.json"));
            for key in [
                "ORBIT_TARGET_ROOT",
                "ORBIT_REPO_DIR",
                "ORBIT_TASK_ID",
                "ORBIT_SEAT_KEY",
                "ORBIT_ROLE",
                "ORBIT_SESSION_ID",
                "ORBIT_TERMD_TERM_ID",
                "ORBIT_TERMD_GENERATION",
                "ORBIT_PI_ROOT_PID",
                "TMUX",
                "TMUX_PANE",
                "REX_BLOCK",
                "HERDR_PANE_ID",
                "HERDR_SESSION",
            ] {
                cmd.env_remove(key);
            }
            for (k, v) in envs {
                cmd.env(k, v);
            }
            let out = cmd.output().expect("run node adapter test");
            assert!(
                out.status.success(),
                "node {mode} test failed in {}:\nstdout:\n{}\nstderr:\n{}",
                cwd.display(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        };

    let pi_envs = [
        ("ORBIT_TASK_ID", "adapter_task"),
        ("ORBIT_SEAT_KEY", "executor"),
        ("ORBIT_ROLE", "executor"),
        ("ORBIT_SESSION_ID", "executor/pi_live"),
        ("ORBIT_TERMD_TERM_ID", "term_adapter_pi"),
        ("ORBIT_TERMD_GENERATION", "21"),
    ];
    let oc_envs = [
        ("ORBIT_TASK_ID", "adapter_task"),
        ("ORBIT_SEAT_KEY", "reviewer"),
        ("ORBIT_ROLE", "reviewer"),
        ("ORBIT_SESSION_ID", "reviewer/oc_live"),
        ("ORBIT_TERMD_TERM_ID", "term_adapter_oc"),
        ("ORBIT_TERMD_GENERATION", "22"),
    ];

    // Positive: repo A with bound live seat injects.
    run_node(
        "pi",
        &pi_path,
        root_a,
        "task=adapter_task role=executor session=executor/pi_live",
        &pi_envs,
    );
    run_node(
        "opencode",
        &oc_path,
        root_a,
        "task=adapter_task role=reviewer session=reviewer/oc_live",
        &oc_envs,
    );

    // Negative: repo B (state.md absent) + inherited repo A env -> NO injection.
    run_node("pi", &pi_path, root_b, "", &pi_envs);
    run_node("opencode", &oc_path, root_b, "", &oc_envs);

    // Negative: repo C (same task name, ZERO seats) + inherited repo A env -> NO injection.
    run_node("pi", &pi_path, root_c, "", &pi_envs);
    run_node("opencode", &oc_path, root_c, "", &oc_envs);

    // Negative: wrong ORBIT_TERMD_GENERATION in repo A -> NO injection.
    let pi_bad_gen = [
        ("ORBIT_TASK_ID", "adapter_task"),
        ("ORBIT_SEAT_KEY", "executor"),
        ("ORBIT_SESSION_ID", "executor/pi_live"),
        ("ORBIT_TERMD_TERM_ID", "term_adapter_pi"),
        ("ORBIT_TERMD_GENERATION", "999"),
    ];
    let oc_bad_gen = [
        ("ORBIT_TASK_ID", "adapter_task"),
        ("ORBIT_SEAT_KEY", "reviewer"),
        ("ORBIT_SESSION_ID", "reviewer/oc_live"),
        ("ORBIT_TERMD_TERM_ID", "term_adapter_oc"),
        ("ORBIT_TERMD_GENERATION", "999"),
    ];
    run_node("pi", &pi_path, root_a, "", &pi_bad_gen);
    run_node("opencode", &oc_path, root_a, "", &oc_bad_gen);
}

#[test]
fn exited_seat_metadata_update_does_not_inject_until_revived_live() {
    let area = TempArea::new("exited-revive");
    let root = area.root();
    create_task(root, "revive_demo");
    let sub = root.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let sub_str = sub.display().to_string();

    // Bind a non-termd Rex seat with a dead PID so its evaluated liveness is Exited.
    bind_role_with_generation(
        root,
        BindRoleRequest {
            task_id: "revive_demo".to_string(),
            role: "planner".to_string(),
            session_id: "planner/test".to_string(),
            harness: Some("codex".to_string()),
            transport: TransportKind::RexBlock,
            handle: Some("rex://block:revive123".to_string()),
            acp_session_id: None,
            cwd: Some(root.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(999_999),
            replace: false,
            liveness_override: Some(LivenessState::Exited),
        },
        None,
        2.0,
    )
    .unwrap();
    assert_eq!(
        list_sessions(root, Some("revive_demo")).unwrap()[0].liveness,
        LivenessState::Exited
    );

    // 1. Metadata-only SessionStart (cwd changed to root/sub, NO live pid):
    //    refresh_seat_runtime returns true for cwd, but the seat remains Exited -> MUST NOT inject.
    let no_pid = run_hook_raw(
        &area.config_dir,
        &area.base.join("trust.json"),
        &sub,
        "report",
        &["--harness", "codex", "--cwd", &sub_str],
        &[("REX_BLOCK", "block:revive123")],
        Some(r#"{"hook_event_name":"SessionStart"}"#),
    );
    assert_ok(&no_pid);
    assert_eq!(
        list_sessions(root, Some("revive_demo")).unwrap()[0].liveness,
        LivenessState::Exited,
        "cwd-only update without live PID must keep seat Exited"
    );

    // 2. Control: SessionStart WITH a live PID actually revives the seat to Live -> MUST inject.
    let live_pid = std::process::id().to_string();
    let revived = run_hook_raw(
        &area.config_dir,
        &area.base.join("trust.json"),
        &sub,
        "report",
        &["--harness", "codex", "--cwd", &sub_str, "--pid", &live_pid],
        &[("REX_BLOCK", "block:revive123")],
        Some(r#"{"hook_event_name":"SessionStart"}"#),
    );
    assert_eq!(revived.status.code(), Some(0));
    assert_eq!(
        list_sessions(root, Some("revive_demo")).unwrap()[0].liveness,
        LivenessState::Live,
        "live PID SessionStart must revive non-termd seat to Live"
    );
    let val: Value = serde_json::from_slice(&revived.stdout).expect("codex JSON stdout");
    assert_eq!(val["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let ctx = val["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("additionalContext");
    assert!(ctx.contains("task=revive_demo role=planner session=planner/test"));
}

#[cfg(unix)]
#[test]
fn shared_codex_daemon_process_strips_inherited_mux_and_generation_env_e2e() {
    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    // Spawn a lightweight shell waiting on piped stdin (builtin `read`, no child `sleep` and no
    // `exec` optimization) so `ps -ww -o args=` deterministically contains `app-server-daemon`
    // and `orbit hook report`/`context` exercise `is_shared_agent_daemon_pid()` end-to-end.
    let child = ChildGuard(
        Command::new("sh")
            .args(["-c", "read _ || true; :", "app-server-daemon"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn simulated shared codex daemon"),
    );
    let daemon_pid = child.0.id().to_string();

    let area = TempArea::new("shared-codex-daemon");
    let root = area.root();
    let wt_a = root.join("wt_a");
    let wt_b = root.join("wt_b");
    fs::create_dir_all(&wt_a).unwrap();
    fs::create_dir_all(&wt_b).unwrap();
    let wt_a = fs::canonicalize(&wt_a).unwrap();
    let wt_b = fs::canonicalize(&wt_b).unwrap();

    create_task(root, "task_a");
    create_task(root, "task_b");

    // Task A: Rex-bound Codex seat in wt_a with `pid: None` (pane that booted the daemon).
    bind_role_with_generation(
        root,
        BindRoleRequest {
            task_id: "task_a".into(),
            role: "executor".into(),
            session_id: "executor/a".into(),
            harness: Some("codex".into()),
            transport: TransportKind::RexBlock,
            handle: Some("rex://block:pane-a".into()),
            acp_session_id: None,
            cwd: Some(wt_a.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: false,
            liveness_override: Some(LivenessState::Live),
        },
        None,
        2.0,
    )
    .unwrap();

    // Task B: Generation-pinned native_termd Codex seat in wt_b (`termd_generation = Some(1)`).
    bind_role_with_generation(
        root,
        BindRoleRequest {
            task_id: "task_b".into(),
            role: "reviewer".into(),
            session_id: "reviewer/b".into(),
            harness: Some("codex".into()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_b".into()),
            acp_session_id: None,
            cwd: Some(wt_b.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: false,
            liveness_override: Some(LivenessState::Live),
        },
        Some(1),
        2.0,
    )
    .unwrap();

    // 1. Shared-daemon SessionStart fired for wt_b while inheriting Task A's REX_BLOCK +
    //    ORBIT_TASK_ID + Task B's ORBIT_TERMD_TERM_ID & ORBIT_TERMD_GENERATION=1:
    //    must discard inherited handles/generation/task env, emit NO bound-seat context, leave
    //    Task A untouched, and fail closed on Task B with `reason=generation_mismatch`.
    let out_b = run_hook(
        &area,
        &[
            "--harness",
            "codex",
            "--pid",
            &daemon_pid,
            "--cwd",
            &wt_b.display().to_string(),
        ],
        &[
            ("REX_BLOCK", "block:pane-a"),
            ("ORBIT_TASK_ID", "task_a"),
            ("ORBIT_SEAT_KEY", "executor"),
            ("ORBIT_SESSION_ID", "executor/a"),
            ("ORBIT_TERMD_TERM_ID", "term_b"),
            ("ORBIT_TERMD_GENERATION", "1"),
        ],
        Some(r#"{"hook_event_name":"SessionStart","session_id":"codex-b"}"#),
    );
    assert_ok(&out_b);
    assert!(
        read_seat_status(root, "task_a", "executor")
            .unwrap()
            .is_none(),
        "shared Codex daemon hook for wt_b must NOT hijack task_a/executor via REX_BLOCK"
    );
    assert!(
        read_seat_status(root, "task_b", "reviewer")
            .unwrap()
            .is_none(),
        "shared Codex daemon hook must NOT trust inherited ORBIT_TERMD_GENERATION"
    );
    let drops = fs::read_to_string(area.drops_log()).expect("drop log should exist");
    assert!(
        drops.contains("reason=generation_mismatch")
            && drops.contains("handles= ")
            && drops.contains(&format!("pid={daemon_pid}")),
        "expected generation_mismatch with empty handles and diagnostic pid={daemon_pid}:\n{drops}"
    );

    // 1b. `orbit hook context` under the same shared daemon with poisoned env must emit empty stdout.
    let ctx_out = run_hook_raw(
        &area.config_dir,
        &area.base.join("trust.json"),
        &wt_b,
        "context",
        &[
            "--harness",
            "codex",
            "--pid",
            &daemon_pid,
            "--cwd",
            &wt_b.display().to_string(),
        ],
        &[
            ("REX_BLOCK", "block:pane-a"),
            ("ORBIT_TASK_ID", "task_a"),
            ("ORBIT_SEAT_KEY", "executor"),
            ("ORBIT_SESSION_ID", "executor/a"),
            ("ORBIT_TERMD_TERM_ID", "term_b"),
            ("ORBIT_TERMD_GENERATION", "1"),
        ],
        None,
    );
    assert_ok(&ctx_out);

    // 2. Shared-daemon hook fired for wt_a: routes cleanly to Task A via Rank-1 cwd,
    //    and does NOT poison sessions.json or seat-status with `daemon_pid`.
    let out_a = run_hook(
        &area,
        &[
            "--harness",
            "codex",
            "--pid",
            &daemon_pid,
            "--cwd",
            &wt_a.display().to_string(),
        ],
        &[("REX_BLOCK", "block:pane-other")],
        Some(r#"{"hook_event_name":"UserPromptSubmit","session_id":"codex-a"}"#),
    );
    assert_ok(&out_a);
    let status_a = read_seat_status(root, "task_a", "executor")
        .unwrap()
        .expect("task_a/executor should match via Rank-1 cwd");
    assert_eq!(status_a.state, SeatRuntimeState::Working);
    assert_eq!(status_a.pid, None);
    assert_eq!(status_a.agent_session_id.as_deref(), Some("codex-a"));

    let sessions_a = orbit_core::v5::sessions::list_sessions(root, Some("task_a")).unwrap();
    let rec_a = sessions_a
        .iter()
        .find(|s| s.seat_key() == "executor")
        .unwrap();
    assert_eq!(
        rec_a.pid, None,
        "sessions.json must never store the shared Codex daemon PID"
    );

    // 3. Seed legacy seat-status with the shared daemon PID: the next shared-daemon hook must
    //    scrub that poisoned legacy PID to `None` instead of carrying it forward.
    let mut poisoned = status_a.clone();
    poisoned.pid = Some(child.0.id());
    orbit_core::v5::seat_status::write_seat_status(root, &poisoned).unwrap();
    let out_scrub = run_hook(
        &area,
        &[
            "--harness",
            "codex",
            "--pid",
            &daemon_pid,
            "--cwd",
            &wt_a.display().to_string(),
        ],
        &[("REX_BLOCK", "block:pane-other")],
        Some(r#"{"hook_event_name":"Stop","session_id":"codex-a"}"#),
    );
    assert_ok(&out_scrub);
    let scrubbed = read_seat_status(root, "task_a", "executor")
        .unwrap()
        .expect("task_a/executor status after scrub");
    assert_eq!(scrubbed.state, SeatRuntimeState::Idle);
    assert_eq!(
        scrubbed.pid, None,
        "legacy shared-daemon PID in seat-status must be scrubbed on upsert"
    );

    // 4. Seed seat-status with a real non-daemon agent PID: a subsequent shared-daemon hook must
    //    still preserve that real agent PID.
    let real_pid = std::process::id();
    let mut with_real_pid = scrubbed.clone();
    with_real_pid.pid = Some(real_pid);
    orbit_core::v5::seat_status::write_seat_status(root, &with_real_pid).unwrap();
    let out_preserve = run_hook(
        &area,
        &[
            "--harness",
            "codex",
            "--pid",
            &daemon_pid,
            "--cwd",
            &wt_a.display().to_string(),
        ],
        &[("REX_BLOCK", "block:pane-other")],
        Some(r#"{"hook_event_name":"UserPromptSubmit","session_id":"codex-a"}"#),
    );
    assert_ok(&out_preserve);
    let preserved = read_seat_status(root, "task_a", "executor")
        .unwrap()
        .expect("task_a/executor status after real PID preserve");
    assert_eq!(preserved.state, SeatRuntimeState::Working);
    assert_eq!(
        preserved.pid,
        Some(real_pid),
        "real non-daemon agent PID in seat-status must be preserved"
    );
}
