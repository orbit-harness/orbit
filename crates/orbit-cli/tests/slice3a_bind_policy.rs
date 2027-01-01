#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::wire::{HandshakeRequest, WireCapabilities, negotiate_handshake};
use serde_json::Value;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn orbit_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_orbit"))
}

struct TempArea {
    base: PathBuf,
    root: PathBuf,
    cache: PathBuf,
    trust_file: PathBuf,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-slice3a-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&base).expect("create temp area");
        let base = fs::canonicalize(&base).expect("canonical temp area");
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create temp root");
        let root = fs::canonicalize(&root).expect("canonical temp root");
        let cache = base.join("cache");
        let trust_file = base.join("trust.json");
        Self {
            base,
            root,
            cache,
            trust_file,
        }
    }

    fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn orbit_root(area: &TempArea, args: &[&str]) -> Output {
    let mut cmd = Command::new(orbit_bin());
    cmd.arg("--root").arg(area.root()).args(args);
    cmd.env("ORBIT_TRUST_FILE", &area.trust_file);
    cmd.env("ORBIT_CACHE_DIR", &area.cache);
    cmd.env("ORBIT_COORD_SCRIPT", area.base.join("missing-coord.py"));
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    cmd.env_remove("ORBIT_TARGET_ROOT");
    cmd.env_remove("ORBIT_REPO_DIR");
    cmd.output().expect("run orbit CLI")
}

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "expected exit {expected}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn stderr_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn success_json(output: &Output) -> Value {
    assert_exit(output, 0);
    stdout_json(output)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(
        &fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn trust_add(area: &TempArea) -> Value {
    let out = success_json(&orbit_root(
        area,
        &["trust", "add", "--note", "slice3a test root"],
    ));
    assert_eq!(out["trusted"], true);
    out
}

fn dead_pid() -> u32 {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg("exit 0")
        .spawn()
        .expect("spawn short-lived child");
    let pid = child.id();
    let status = child.wait().expect("reap short-lived child");
    assert!(status.success());
    pid
}

fn state_path(root: &Path, task_id: &str) -> PathBuf {
    root.join(".orbit/tasks").join(task_id).join("state.json")
}

#[test]
fn scenario_01_bind_anti_hijack_replace_seats_liveness_and_unbind() {
    let area = TempArea::new("bind");
    let root = area.root();
    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "bind_task",
            "--goal",
            "Bind role E2E",
            "--by",
            "planner/p1",
        ],
    ));
    let live_pid = std::process::id().to_string();

    let bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "bind_task",
            "--role",
            "planner",
            "--session",
            "planner/p1",
            "--harness",
            "pi",
            "--transport",
            "pi_rpc",
            "--handle",
            "pane-42",
            "--pid",
            &live_pid,
        ],
    ));
    assert_eq!(bound["task_id"], "bind_task");
    assert_eq!(bound["role"], "planner");
    assert_eq!(bound["session_id"], "planner/p1");
    assert_eq!(bound["harness"], "pi");
    assert_eq!(bound["transport"], "pi_rpc");
    assert_eq!(bound["handle"], "pane-42");
    assert_eq!(bound["liveness"], "live");

    let sessions = read_json(&root.join(".orbit/sessions.json"));
    assert_eq!(sessions["schema_version"], 5);
    assert!(sessions["revision"].as_str().is_some_and(|r| !r.is_empty()));
    let rows = sessions["sessions"].as_array().expect("sessions array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["role"], "planner");
    assert_eq!(rows[0]["session_id"], "planner/p1");
    assert_eq!(rows[0]["transport"], "pi_rpc");
    let state = read_json(&state_path(root, "bind_task"));
    assert_eq!(state["seats"]["planner"]["session_id"], "planner/p1");
    assert_eq!(state["seats"]["planner"]["pid"], std::process::id());
    assert_eq!(state["seats"]["planner"]["transport"], "pi_rpc");

    let hijack = orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "bind_task",
            "--role",
            "planner",
            "--session",
            "planner/p2",
            "--transport",
            "pi_rpc",
            "--pid",
            &live_pid,
        ],
    );
    assert_exit(&hijack, 3);
    let hijack_err = stderr_json(&hijack);
    assert_eq!(hijack_err["exit_code"], 3);
    assert_eq!(hijack_err["code"], "seat_already_bound");
    assert_eq!(hijack_err["existing_session"], "planner/p1");
    let unchanged_sessions = read_json(&root.join(".orbit/sessions.json"));
    assert_eq!(
        unchanged_sessions["sessions"][0]["session_id"],
        "planner/p1"
    );

    let replaced = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "bind_task",
            "--role",
            "planner",
            "--session",
            "planner/p2",
            "--transport",
            "pi_rpc",
            "--pid",
            &live_pid,
            "--replace",
        ],
    ));
    assert_eq!(replaced["session_id"], "planner/p2");
    let sessions_after_replace = read_json(&root.join(".orbit/sessions.json"));
    let planner_rows: Vec<&Value> = sessions_after_replace["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["task_id"] == "bind_task" && s["role"] == "planner")
        .collect();
    assert_eq!(planner_rows.len(), 1);
    assert_eq!(planner_rows[0]["session_id"], "planner/p2");
    assert_eq!(
        read_json(&state_path(root, "bind_task"))["seats"]["planner"]["session_id"],
        "planner/p2"
    );

    let dead = dead_pid().to_string();
    let dead_bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "bind_task",
            "--role",
            "reviewer",
            "--session",
            "reviewer/r1",
            "--transport",
            "cold_resume",
            "--pid",
            &dead,
        ],
    ));
    assert_eq!(dead_bound["liveness"], "exited");
    let remote_bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "bind_task",
            "--role",
            "executor",
            "--session",
            "executor/e1",
            "--transport",
            "pi_rpc",
            "--pid",
            &live_pid,
            "--host",
            "remote-unverifiable.invalid",
        ],
    ));
    assert_eq!(remote_bound["liveness"], "unverifiable");

    let seats = success_json(&orbit_root(
        &area,
        &["seats", "--task", "bind_task", "--format", "json"],
    ));
    let seat_rows = seats.as_array().expect("seats array");
    assert_eq!(seat_rows.len(), 3);
    for (role, liveness) in [
        ("planner", "live"),
        ("reviewer", "exited"),
        ("executor", "unverifiable"),
    ] {
        let row = seat_rows
            .iter()
            .find(|s| s["role"] == role)
            .unwrap_or_else(|| panic!("missing seat {role}"));
        assert_eq!(row["liveness"], liveness, "role {role} liveness");
    }
    let seats_text = orbit_root(&area, &["seats", "--task", "bind_task", "--format", "text"]);
    assert_exit(&seats_text, 0);
    let seats_text = String::from_utf8_lossy(&seats_text.stdout);
    assert!(seats_text.contains("planner/p2"));
    assert!(seats_text.contains("[live]"));

    let wrong_unbind = orbit_root(
        &area,
        &[
            "unbind",
            "--task",
            "bind_task",
            "--role",
            "planner",
            "--session",
            "planner/wrong",
        ],
    );
    assert_exit(&wrong_unbind, 3);
    assert!(
        stderr_json(&wrong_unbind)["error"]
            .as_str()
            .unwrap_or_default()
            .contains("bound to")
    );
    assert!(
        read_json(&root.join(".orbit/sessions.json"))["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["role"] == "planner" && s["session_id"] == "planner/p2")
    );

    let unbound = success_json(&orbit_root(
        &area,
        &[
            "unbind",
            "--task",
            "bind_task",
            "--role",
            "planner",
            "--session",
            "planner/p2",
        ],
    ));
    assert_eq!(unbound["role"], "planner");
    assert_eq!(unbound["session_id"], "planner/p2");
    let sessions_after_unbind = read_json(&root.join(".orbit/sessions.json"));
    assert!(
        !sessions_after_unbind["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["role"] == "planner")
    );
    let state_after_unbind = read_json(&state_path(root, "bind_task"));
    assert!(state_after_unbind["seats"].get("planner").is_none());
    assert!(state_after_unbind["seats"].get("reviewer").is_some());
    assert!(state_after_unbind["seats"].get("executor").is_some());
    let seats_after = success_json(&orbit_root(
        &area,
        &["seats", "--task", "bind_task", "--format", "json"],
    ));
    assert_eq!(seats_after.as_array().expect("seats after").len(), 2);
}

#[test]
fn scenario_02_trust_gate_and_execution_policy() {
    let area = TempArea::new("policy");
    let root = area.root();
    let default_task = success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "default_auto_task",
            "--goal",
            "Default always-on check",
            "--by",
            "planner/p1",
        ],
    ));
    assert_eq!(default_task["execution_mode"], "always_on");

    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "policy_task",
            "--goal",
            "Policy E2E",
            "--by",
            "planner/p1",
            "--execution",
            "manual",
        ],
    ));

    // trust.json is sunset: switching directly to always-on works without `orbit trust add`.
    let direct_always_on = success_json(&orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "policy_task",
            "--by",
            "planner/p1",
            "--execution",
            "always-on",
        ],
    ));
    assert_eq!(direct_always_on["execution_mode"], "always_on");
    assert!(
        !area.trust_file.exists(),
        "mode must not require or create trust.json"
    );

    // Manual reads and handoffs continue working cleanly.
    let status = success_json(&orbit_root(&area, &["status", "--all", "--format", "json"]));
    assert_eq!(status["tasks"].as_array().unwrap().len(), 2);
    let manual_handoff = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "policy_task",
            "--by",
            "planner/p1",
            "--msg",
            "manual handoff without trust",
            "--state",
            "running",
            "--next",
            "executor/e1 — work",
            "--no-wake",
        ],
    ));
    assert_eq!(manual_handoff["kind"], "handoff");
    assert_eq!(manual_handoff["state"], "running");
    let manual_mode = success_json(&orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "policy_task",
            "--by",
            "planner/p1",
            "--execution",
            "manual",
        ],
    ));
    assert_eq!(manual_mode["execution_mode"], "manual");

    // Deprecated `orbit trust` commands remain safe no-ops returning sunset metadata.
    let check_before = success_json(&orbit_root(&area, &["trust", "check"]));
    assert_eq!(check_before["trusted"], true);
    assert_eq!(check_before["sunset"], true);
    assert_eq!(
        check_before["root"].as_str(),
        Some(root.to_string_lossy().as_ref())
    );

    let added = trust_add(&area);
    assert_eq!(added["sunset"], true);
    let listed = success_json(&orbit_root(&area, &["trust", "list", "--format", "json"]));
    assert_eq!(listed["sunset"], true);

    let mode = success_json(&orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "policy_task",
            "--by",
            "planner/p1",
            "--execution",
            "always-on",
            "--max-hops",
            "4",
            "--restart-limit",
            "2",
            "--confirm-wake",
            "true",
        ],
    ));
    assert_eq!(mode["task"], "policy_task");
    assert_eq!(mode["execution_mode"], "always_on");
    assert_eq!(mode["max_hops"], 4);
    assert_eq!(mode["restart_limit"], 2);
    assert_eq!(mode["confirm_wake"], true);
    assert_eq!(mode["hop_count"], 0);
    let state = read_json(&state_path(root, "policy_task"));
    assert_eq!(state["execution_mode"], "always_on");
    assert_eq!(state["max_hops"], 4);
    assert_eq!(state["restart_limit"], 2);
    assert_eq!(state["confirm_wake"], true);
    assert_eq!(state["hop_count"], 0);

    let removed = success_json(&orbit_root(&area, &["trust", "remove"]));
    assert_eq!(removed["sunset"], true);
    let check_removed = success_json(&orbit_root(&area, &["trust", "check"]));
    assert_eq!(check_removed["trusted"], true);
    assert_eq!(check_removed["sunset"], true);
}

#[test]
fn scenario_03_handoff_wake_atomic_inbox_for_live_bound_seat() {
    let area = TempArea::new("wake");
    let root = area.root();
    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "wake_task",
            "--goal",
            "Wake E2E",
            "--by",
            "planner/p1",
        ],
    ));
    trust_add(&area);
    success_json(&orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "wake_task",
            "--by",
            "planner/p1",
            "--execution",
            "always-on",
            "--max-hops",
            "4",
            "--confirm-wake",
            "false",
        ],
    ));
    let live_pid = std::process::id().to_string();
    let bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "wake_task",
            "--role",
            "executor",
            "--session",
            "executor/e1",
            "--harness",
            "pi",
            "--transport",
            "pi_rpc",
            "--pid",
            &live_pid,
        ],
    ));
    assert_eq!(bound["liveness"], "live");

    let handoff = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "wake_task",
            "--by",
            "planner/p1",
            "--state",
            "ready",
            "--next",
            "executor/e1 — run",
            "--msg",
            "go",
            "--wake",
        ],
    ));
    assert_eq!(handoff["task"], "wake_task");
    assert_eq!(handoff["kind"], "handoff");
    assert_eq!(handoff["state"], "ready");
    assert_eq!(handoff["next"], "executor/e1 — run");
    assert_eq!(handoff["wake_status"], "enqueued");
    assert_eq!(handoff["wake_target_role"], "executor");
    assert_eq!(handoff["wake_session"], "executor/e1");
    assert_eq!(handoff["hop_count"], 1);
    assert!(handoff["revision"].as_str().is_some_and(|r| r.len() == 64));

    let inbox_path = root.join(".orbit/inbox/executor.jsonl");
    assert!(
        inbox_path.is_file(),
        "wake ticket must be in executor inbox"
    );
    let inbox_text = fs::read_to_string(&inbox_path).unwrap();
    let lines: Vec<&str> = inbox_text.lines().collect();
    assert_eq!(lines.len(), 1);
    let wake: Value = serde_json::from_str(lines[0]).expect("wake ticket JSON");
    assert_eq!(wake["kind"], "wake");
    assert_eq!(wake["task_id"], "wake_task");
    assert_eq!(wake["target_role"], "executor");
    assert_eq!(wake["from_actor"], "planner/p1");
    assert_eq!(wake["summary"], "go");
    assert!(
        wake["id"]
            .as_str()
            .unwrap_or_default()
            .starts_with("wake_ev_")
    );
    assert!(
        wake["board_revision"]
            .as_str()
            .is_some_and(|r| r.len() == 64)
    );

    let state = read_json(&state_path(root, "wake_task"));
    assert_eq!(state["state"], "ready");
    assert_eq!(state["next"], "executor/e1 — run");
    assert_eq!(state["hop_count"], 1);
    assert_eq!(state["board_revision"], handoff["revision"]);
    let hot = fs::read_to_string(root.join(".orbit/tasks/wake_task/state.md")).unwrap();
    assert!(hot.contains("# Task: wake_task"));
    assert!(hot.contains("- State: ready"));
    assert!(hot.contains("- Next: executor/e1 — run"));
    assert!(hot.contains("go"));
    let stored_inbox = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .read_inbox("executor")
        .unwrap();
    assert_eq!(stored_inbox.len(), 1);
}

#[test]
fn scenario_03b_always_on_auto_wake_default_and_no_wake_guard() {
    let area = TempArea::new("auto-wake");
    trust_add(&area);
    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "auto_wake_task",
            "--goal",
            "Auto-wake default E2E",
            "--by",
            "planner/p1",
        ],
    ));
    success_json(&orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "auto_wake_task",
            "--by",
            "planner/p1",
            "--execution",
            "always-on",
        ],
    ));
    let live_pid = std::process::id().to_string();
    for (role, session, harness) in [
        ("planner", "planner/p1", "antigravity"),
        ("executor", "executor/e1", "pi"),
    ] {
        let bound = success_json(&orbit_root(
            &area,
            &[
                "bind",
                "--task",
                "auto_wake_task",
                "--role",
                role,
                "--session",
                session,
                "--harness",
                harness,
                "--transport",
                "tmux_pane",
                "--handle",
                "%1",
                "--pid",
                &live_pid,
            ],
        ));
        assert_eq!(bound["liveness"], "live");
    }

    // Cross-role handoff in always-on mode WITHOUT `--wake` auto-enqueues wake for target role.
    let auto_review = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "auto_wake_task",
            "--by",
            "executor/e1",
            "--state",
            "review",
            "--next",
            "Planner: review slice",
            "--msg",
            "slice complete",
        ],
    ));
    assert_eq!(auto_review["wake_status"], "enqueued");
    assert_eq!(auto_review["wake_target_role"], "planner");
    assert_eq!(auto_review["hop_count"], 1);

    // Explicit `--no-wake` suppresses auto-wake cleanly.
    let suppressed = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "auto_wake_task",
            "--by",
            "planner/p1",
            "--state",
            "ready",
            "--next",
            "Executor: wait",
            "--msg",
            "quiet update",
            "--no-wake",
        ],
    ));
    assert_eq!(suppressed["wake_status"], "skipped_no_wake");
    assert!(suppressed.get("hop_count").is_none());

    // Self-handoff or `running` state does not self-wake.
    let self_running = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "auto_wake_task",
            "--by",
            "planner/p1",
            "--state",
            "running",
            "--next",
            "Planner: auditing",
            "--msg",
            "working",
        ],
    ));
    assert!(self_running.get("wake_status").is_none());
}

#[test]
fn scenario_04_handoff_wake_fail_closed_decision_cards_never_spawn() {
    let area = TempArea::new("wake-fail");
    let root = area.root();
    trust_add(&area);
    for task in ["unbound_task", "offline_task", "remote_task"] {
        success_json(&orbit_root(
            &area,
            &[
                "init-task",
                "--task",
                task,
                "--goal",
                "Wake fail-closed E2E",
                "--by",
                "planner/p1",
            ],
        ));
        success_json(&orbit_root(
            &area,
            &[
                "mode",
                "--task",
                task,
                "--by",
                "planner/p1",
                "--execution",
                "always-on",
                "--confirm-wake",
                "false",
            ],
        ));
    }

    // Unbound target role -> role_unbound card, no inbox ticket.
    let unbound = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "unbound_task",
            "--by",
            "planner/p1",
            "--next",
            "executor/e1 — run",
            "--msg",
            "unbound wake",
            "--wake",
        ],
    ));
    assert_eq!(unbound["wake_status"], "human_gate_card");
    assert_eq!(unbound["wake_reason"], "role_unbound");
    assert_eq!(unbound["state"], "ready");
    let unbound_state = read_json(&state_path(root, "unbound_task"));
    let unbound_card_id = unbound["card_id"].as_str().expect("unbound card id");
    let unbound_card = unbound_state["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == unbound_card_id)
        .expect("role_unbound card on task");
    assert!(
        unbound_card["context_refs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "wake:role_unbound")
    );
    assert!(
        unbound_card["prompt"]
            .as_str()
            .unwrap_or_default()
            .contains("/bind-task")
    );
    assert!(!root.join(".orbit/inbox/executor.jsonl").exists());
    assert!(
        JsonlDirStorage::open(root, OpenMode::ReadOnly)
            .unwrap()
            .read_inbox("executor")
            .unwrap()
            .is_empty()
    );

    // Offline bound seat -> seat_offline card, no inbox ticket.
    let dead = dead_pid().to_string();
    let dead_bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "offline_task",
            "--role",
            "executor",
            "--session",
            "executor/dead",
            "--transport",
            "pi_rpc",
            "--pid",
            &dead,
        ],
    ));
    assert_eq!(dead_bound["liveness"], "exited");
    let offline = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "offline_task",
            "--by",
            "planner/p1",
            "--next",
            "executor/e1 — run",
            "--msg",
            "offline wake",
            "--wake",
        ],
    ));
    assert_eq!(offline["wake_status"], "human_gate_card");
    assert_eq!(offline["wake_reason"], "seat_offline");
    assert_eq!(offline["state"], "ready");
    let offline_state = read_json(&state_path(root, "offline_task"));
    let offline_card_id = offline["card_id"].as_str().expect("offline card id");
    let offline_card = offline_state["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == offline_card_id)
        .expect("seat_offline card on task");
    assert!(
        offline_card["context_refs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "wake:seat_offline")
    );
    assert!(!root.join(".orbit/inbox/executor.jsonl").exists());
    assert!(
        JsonlDirStorage::open(root, OpenMode::ReadOnly)
            .unwrap()
            .read_inbox("executor")
            .unwrap()
            .is_empty()
    );

    // Remote/unverifiable bound seat -> seat_unverifiable card, no inbox ticket.
    let live_pid = std::process::id().to_string();
    let remote_bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "remote_task",
            "--role",
            "executor",
            "--session",
            "executor/remote",
            "--transport",
            "tmux_pane",
            "--pid",
            &live_pid,
            "--host",
            "remote-unverifiable.invalid",
        ],
    ));
    assert_eq!(remote_bound["liveness"], "unverifiable");
    let remote = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "remote_task",
            "--by",
            "planner/p1",
            "--next",
            "executor/e1 — run",
            "--msg",
            "remote wake",
            "--wake",
        ],
    ));
    assert_eq!(remote["wake_status"], "human_gate_card");
    assert_eq!(remote["wake_reason"], "seat_unverifiable");
    assert_eq!(remote["state"], "ready");
    let remote_state = read_json(&state_path(root, "remote_task"));
    let remote_card_id = remote["card_id"].as_str().expect("remote card id");
    let remote_card = remote_state["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == remote_card_id)
        .expect("seat_unverifiable card on task");
    assert!(
        remote_card["context_refs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "wake:seat_unverifiable")
    );
    assert!(!root.join(".orbit/inbox/executor.jsonl").exists());
    assert!(
        JsonlDirStorage::open(root, OpenMode::ReadOnly)
            .unwrap()
            .read_inbox("executor")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn scenario_05_max_hops_cutoff_blocks_and_raises_human_gate_card() {
    let area = TempArea::new("hops");
    let root = area.root();
    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "hops_task",
            "--goal",
            "Max hops E2E",
            "--by",
            "planner/p1",
        ],
    ));
    trust_add(&area);
    success_json(&orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "hops_task",
            "--by",
            "planner/p1",
            "--execution",
            "always-on",
            "--max-hops",
            "1",
            "--confirm-wake",
            "false",
        ],
    ));
    let live_pid = std::process::id().to_string();
    let bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "hops_task",
            "--role",
            "executor",
            "--session",
            "executor/e1",
            "--transport",
            "pi_rpc",
            "--pid",
            &live_pid,
        ],
    ));
    assert_eq!(bound["liveness"], "live");

    let first = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "hops_task",
            "--by",
            "planner/p1",
            "--msg",
            "hop one",
            "--next",
            "executor/e1 — run",
            "--wake",
        ],
    ));
    assert_eq!(first["wake_status"], "enqueued");
    assert_eq!(first["hop_count"], 1);
    let inbox_path = root.join(".orbit/inbox/executor.jsonl");
    assert!(inbox_path.is_file());
    assert_eq!(fs::read_to_string(&inbox_path).unwrap().lines().count(), 1);

    let cutoff = success_json(&orbit_root(
        &area,
        &[
            "handoff",
            "--task",
            "hops_task",
            "--by",
            "planner/p1",
            "--msg",
            "hop two",
            "--next",
            "executor/e1 — run again",
            "--wake",
        ],
    ));
    assert_eq!(cutoff["wake_status"], "human_gate_card");
    assert_eq!(cutoff["wake_reason"], "max_hops_exceeded");
    assert_eq!(cutoff["state"], "blocked");
    let cutoff_card_id = cutoff["card_id"].as_str().expect("hops gate card id");
    let state = read_json(&state_path(root, "hops_task"));
    assert_eq!(state["state"], "blocked");
    assert_eq!(state["hop_count"], 1);
    assert!(
        state["blocked_by"]
            .as_str()
            .unwrap_or_default()
            .contains("wake:max_hops_exceeded")
    );
    let card = state["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == cutoff_card_id)
        .expect("max_hops gate card on task");
    assert!(
        card["context_refs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "wake:max_hops_exceeded")
    );
    assert_eq!(
        fs::read_to_string(&inbox_path).unwrap().lines().count(),
        1,
        "max_hops cutoff must not enqueue another wake ticket"
    );
    let hot = fs::read_to_string(root.join(".orbit/tasks/hops_task/state.md")).unwrap();
    assert!(hot.contains("- State: blocked"));
    assert!(hot.contains("Blocked by / Unblock:"));
}

#[test]
fn scenario_06_versioned_wire_handshake_negotiation_and_fail_closed() {
    let caps = WireCapabilities::default();
    let compatible = HandshakeRequest {
        client_name: "orbit-cli".to_string(),
        protocol_version: 1,
        min_protocol_version: 1,
        required_capabilities: vec!["pi_rpc".to_string(), "draft_wait".to_string()],
        remote_authority_required: true,
    };
    let response =
        negotiate_handshake(&compatible, "orbitd-remote", &caps).expect("compatible handshake");
    assert!(response.accepted);
    assert_eq!(response.server_name, "orbitd-remote");
    assert_eq!(response.negotiated_version, 1);
    assert_eq!(response.capabilities, caps);
    assert!(response.rejection_reason.is_none());

    let incompatible_version = HandshakeRequest {
        protocol_version: 9,
        min_protocol_version: 9,
        ..compatible.clone()
    };
    let version_err = negotiate_handshake(&incompatible_version, "orbitd-remote", &caps)
        .expect_err("incompatible version must fail closed");
    assert_eq!(version_err.code, 3);
    assert_eq!(
        version_err.details.get("code").and_then(Value::as_str),
        Some("wire_version_mismatch")
    );
    assert_eq!(
        version_err
            .details
            .get("fallback_allowed")
            .and_then(Value::as_bool),
        Some(false)
    );

    let missing_capability = HandshakeRequest {
        required_capabilities: vec!["pi_rpc".to_string(), "remote_pty".to_string()],
        ..compatible
    };
    let reduced_caps = WireCapabilities {
        supports_remote_pty: false,
        ..WireCapabilities::default()
    };
    let cap_err = negotiate_handshake(&missing_capability, "orbitd-remote", &reduced_caps)
        .expect_err("missing required capability must fail closed");
    assert_eq!(cap_err.code, 3);
    assert_eq!(
        cap_err.details.get("code").and_then(Value::as_str),
        Some("wire_capability_missing")
    );
    assert_eq!(
        cap_err
            .details
            .get("missing_capabilities")
            .and_then(Value::as_array)
            .map(|items| items.iter().any(|v| v == "remote_pty")),
        Some(true)
    );
    assert_eq!(
        cap_err
            .details
            .get("fallback_allowed")
            .and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(
        cap_err
            .details
            .get("remote_authority_required")
            .and_then(Value::as_bool),
        Some(true)
    );
}

#[test]
fn seats_text_prints_handle_and_current_filters_by_exact_pane_handle() {
    let area = TempArea::new("orbit-seats-current");
    let root = area.root();
    success_json(&orbit_root(&area, &["init"]));
    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "pane_task",
            "--goal",
            "verify handle output and --current filtering",
            "--by",
            "planner/91ec",
            "--mode",
            "cowork",
        ],
    ));

    let planner_handle = "rex://block:01a2cf61-71ac-7b4e-b456-e29be69391ec";
    let executor_handle = "rex://block:01a2cf61-77c4-7883-99fa-597786898bde";
    let pid = std::process::id().to_string();

    success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "pane_task",
            "--role",
            "planner",
            "--session",
            "planner/01a2cf61",
            "--transport",
            "rex_block",
            "--handle",
            planner_handle,
            "--pid",
            &pid,
        ],
    ));
    success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "pane_task",
            "--role",
            "executor",
            "--session",
            "executor/8bde",
            "--transport",
            "rex_block",
            "--handle",
            executor_handle,
            "--pid",
            &pid,
        ],
    ));

    // `orbit seats --format text` must expose full handle= so agents never guess from session_id.
    let all_text = orbit_root(&area, &["seats", "--format", "text"]);
    assert!(
        all_text.status.success(),
        "seats text failed: {}",
        String::from_utf8_lossy(&all_text.stderr)
    );
    let stdout = String::from_utf8_lossy(&all_text.stdout);
    assert!(
        stdout.contains(&format!("handle={planner_handle}")),
        "expected planner handle in text output, got:\n{stdout}"
    );
    assert!(
        stdout.contains(&format!("handle={executor_handle}")),
        "expected executor handle in text output, got:\n{stdout}"
    );

    // `orbit seats --current` from the executor pane must match ONLY executor (even though planner
    // shares the same UUIDv7 timestamp prefix `01a2cf61` in both session_id and handle).
    let run_seats = |args: &[&str], envs: &[(&str, &str)]| {
        let mut cmd = Command::new(orbit_bin());
        cmd.arg("--root").arg(root).args(args);
        cmd.env("ORBIT_TRUST_FILE", &area.trust_file);
        cmd.env("ORBIT_CACHE_DIR", &area.cache);
        cmd.env("ORBIT_COORD_SCRIPT", area.base.join("missing-coord.py"));
        cmd.env("PYTHONDONTWRITEBYTECODE", "1");
        cmd.env_remove("ORBIT_TARGET_ROOT");
        cmd.env_remove("ORBIT_REPO_DIR");
        cmd.env_remove("REX_BLOCK");
        cmd.env_remove("HERDR_PANE_ID");
        cmd.env_remove("HERDR_SESSION");
        cmd.env_remove("TMUX_PANE");
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.output().expect("run orbit seats")
    };

    let current_exec = run_seats(
        &["seats", "--current", "--format", "json"],
        &[("REX_BLOCK", "block:01a2cf61-77c4-7883-99fa-597786898bde")],
    );
    assert!(current_exec.status.success());
    let rows: Value = serde_json::from_slice(&current_exec.stdout).expect("parse json");
    let arr = rows.as_array().expect("json array");
    assert_eq!(arr.len(), 1, "must match only executor pane, got: {rows}");
    assert_eq!(arr[0]["role"], "executor");
    assert_eq!(arr[0]["handle"], executor_handle);

    // Unbound sibling pane with the same UUIDv7 timestamp prefix must return empty / no-match.
    let unbound_sibling = run_seats(
        &["seats", "--current", "--format", "text"],
        &[("REX_BLOCK", "block:01a2cf61-9999-7000-8888-111122223333")],
    );
    assert!(unbound_sibling.status.success());
    assert_eq!(
        String::from_utf8_lossy(&unbound_sibling.stdout).trim(),
        "(no bound seat for current pane)"
    );

    // No multiplexer env at all -> empty JSON array.
    let no_env = run_seats(&["seats", "--current", "--format", "json"], &[]);
    assert!(no_env.status.success());
    let empty_rows: Value = serde_json::from_slice(&no_env.stdout).expect("parse json");
    assert_eq!(empty_rows, serde_json::json!([]));
}
