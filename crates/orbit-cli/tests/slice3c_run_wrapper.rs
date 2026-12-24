#![cfg(unix)]

//! Stage 11 Slice 3C CLI E2E: `orbit run` binds a persistent role seat during the
//! wrapped command (verified inside the child via `orbit seats --format json`),
//! runs under `orbit_pty`, and auto-unbinds the seat on exit.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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
            "orbit-slice3c-cli-{tag}-{}-{seq}-{nanos}",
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
    cmd.env_remove("ORBIT_TMUX_BIN");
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

fn success_json(output: &Output) -> Value {
    assert_exit(output, 0);
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

#[test]
fn scenario_orbit_run_binds_during_execution_and_auto_unbinds_on_exit() {
    let area = TempArea::new("run");
    let root = area.root();
    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "run_task",
            "--goal",
            "orbit run wrapper E2E",
            "--by",
            "planner/p1",
        ],
    ));

    let probe_script = area.base.join("run_probe.sh");
    let seats_capture = area.base.join("seats_during_run.json");
    fs::write(
        &probe_script,
        r#"#!/bin/sh
ROOT="$1"
OUT="$2"
ORBIT_BIN="$3"
"$ORBIT_BIN" --root "$ROOT" seats --task run_task --format json > "$OUT"
printf 'RUN_WRAPPER_DONE\n'
exit 0
"#,
    )
    .expect("write probe script");

    let probe_arg = probe_script.display().to_string();
    let root_arg = root.display().to_string();
    let capture_arg = seats_capture.display().to_string();
    let bin_arg = orbit_bin().display().to_string();
    let run_output = orbit_root(
        &area,
        &[
            "run",
            "--task",
            "run_task",
            "--role",
            "executor",
            "--session",
            "executor/e1",
            "--harness",
            "pi",
            "--transport",
            "orbit_pty",
            "--",
            "/bin/sh",
            &probe_arg,
            &root_arg,
            &capture_arg,
            &bin_arg,
        ],
    );
    assert_exit(&run_output, 0);
    let run_stdout = String::from_utf8_lossy(&run_output.stdout);
    assert!(
        run_stdout.contains("RUN_WRAPPER_DONE"),
        "wrapped PTY output should be forwarded: {run_stdout}"
    );

    // The child observed a live bound seat in .orbit/sessions.json while running.
    let seats_raw = fs::read_to_string(&seats_capture).expect("child captured seats --format json");
    let seats: Value = serde_json::from_str(&seats_raw).expect("seats JSON");
    let rows = seats.as_array().expect("seats array");
    assert_eq!(rows.len(), 1, "expected one bound seat during run: {seats}");
    assert_eq!(rows[0]["task_id"], "run_task");
    assert_eq!(rows[0]["role"], "executor");
    assert_eq!(rows[0]["session_id"], "executor/e1");
    assert_eq!(rows[0]["harness"], "pi");
    assert_eq!(rows[0]["transport"], "orbit_pty");
    assert_eq!(rows[0]["liveness"], "live");
    assert!(rows[0]["pid"].as_u64().is_some_and(|pid| pid > 0));
    let handle = rows[0]["handle"].as_str().expect("cmd: handle recorded");
    assert!(handle.starts_with("cmd:"), "unexpected handle: {handle}");
    assert!(handle.contains("run_probe.sh"));
    assert!(rows[0].get("acp_session_id").is_none());

    // After clean exit the wrapper auto-unbinds both registries.
    let sessions_json: Value = serde_json::from_slice(
        &fs::read(root.join(".orbit/sessions.json")).expect("read sessions.json"),
    )
    .expect("sessions JSON");
    assert!(
        sessions_json["sessions"]
            .as_array()
            .expect("sessions array")
            .is_empty(),
        "orbit run must auto-unbind seat on exit: {sessions_json}"
    );
    let state_json: Value = serde_json::from_slice(
        &fs::read(root.join(".orbit/tasks/run_task/state.json")).expect("read state.json"),
    )
    .expect("state JSON");
    assert!(
        state_json
            .get("seats")
            .is_none_or(|seats| seats.as_object().is_some_and(|m| m.is_empty())),
        "state.json seats must be empty after auto-unbind: {state_json}"
    );

    // Both seat lifecycle events were persisted (bound by wrapper, unbound on exit).
    let events_text =
        fs::read_to_string(root.join(".orbit/tasks/run_task/events.jsonl")).expect("read events");
    let events: Vec<Value> = events_text
        .lines()
        .map(|line| serde_json::from_str(line).expect("event JSON"))
        .collect();
    for action in ["bound", "unbound"] {
        assert!(
            events.iter().any(|event| {
                event["kind"] == "seat_updated"
                    && event["payload"]["action"] == action
                    && event["payload"]["role"] == "executor"
                    && event["payload"]["session_id"] == "executor/e1"
            }),
            "missing {action} seat event in: {events_text}"
        );
    }
}
