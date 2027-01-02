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
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind, bind_role_with_generation};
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

#[test]
fn session_start_hook_injects_bound_seat_context_for_antigravity_claude_and_codex() {
    let area = TempArea::new("bound-ctx");
    let root = area.root();
    create_task(root, "bound_demo");
    let cwd = root.display().to_string();

    let envs = [
        ("ORBIT_TASK_ID", "bound_demo"),
        ("ORBIT_SEAT_KEY", "executor:2"),
        ("ORBIT_SESSION_ID", "executor/slot2"),
    ];

    // Antigravity emits strict protojson injectSteps[].systemMessage.systemMessage on SessionStart.
    let agy = run_hook(
        &area,
        &["--harness", "antigravity", "--cwd", &cwd],
        &envs,
        Some(r#"{"hookEventName":"SessionStart"}"#),
    );
    assert_eq!(agy.status.code(), Some(0));
    let agy_val: serde_json::Value =
        serde_json::from_slice(&agy.stdout).expect("antigravity JSON stdout");
    let agy_msg = agy_val["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("antigravity systemMessage");
    assert!(agy_msg.contains("task=bound_demo"));
    assert!(agy_msg.contains("role=executor:2"));
    assert!(agy_msg.contains("session=executor/slot2"));

    // Claude Code & Codex emit hookSpecificOutput.additionalContext on SessionStart.
    for h in ["claude-code", "codex"] {
        let out = run_hook(
            &area,
            &["--harness", h, "--cwd", &cwd],
            &envs,
            Some(r#"{"hook_event_name":"SessionStart"}"#),
        );
        assert_eq!(out.status.code(), Some(0));
        let val: serde_json::Value = serde_json::from_slice(&out.stdout).expect("hook JSON stdout");
        assert_eq!(val["hookSpecificOutput"]["hookEventName"], "SessionStart");
        let ctx = val["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .expect("additionalContext");
        assert!(ctx.contains("task=bound_demo role=executor:2"));
    }

    // Unbound or non-SessionStart stays silent (non-antigravity) / `{}` (antigravity).
    let unbound_codex = run_hook(
        &area,
        &["--harness", "codex", "--cwd", &cwd],
        &[],
        Some(r#"{"hook_event_name":"SessionStart"}"#),
    );
    assert_ok(&unbound_codex);
    let agy_stop = run_hook(
        &area,
        &["--harness", "antigravity", "--cwd", &cwd],
        &envs,
        Some(r#"{"hookEventName":"Stop"}"#),
    );
    assert_eq!(agy_stop.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&agy_stop.stdout).trim(), "{}");
}
