#![cfg(unix)]

//! Stage 10 Slice 3B CLI E2E: real `orbit daemon tick/status/start/stop` invocations
//! over a v5 repo with a real Pi RPC mock subprocess and trust gate.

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
            "orbit-slice3b-cli-{tag}-{}-{seq}-{nanos}",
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

fn stale_effect_count(root: &Path, status: &str) -> usize {
    let path = root.join(".orbit/daemon/effects.jsonl");
    let text = fs::read_to_string(path).expect("read effects.jsonl");
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|rec| rec["status"] == status)
        .count()
}

#[test]
fn scenario_cli_daemon_tick_and_status_e2e() {
    let area = TempArea::new("tick-status");
    let root = area.root();

    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "daemon_cli",
            "--goal",
            "CLI daemon tick/status E2E",
            "--by",
            "planner/p1",
        ],
    ));

    // trust.json is sunset: tick runs cleanly without trust.json; status is read-only.
    let initial_tick = success_json(&orbit_root(&area, &["daemon", "tick", "--format", "json"]));
    assert_eq!(initial_tick["skipped_untrusted"], false);
    assert_eq!(
        initial_tick["recovered_stranded"].as_array().unwrap().len(),
        0
    );
    assert_eq!(initial_tick["lane_outcomes"].as_array().unwrap().len(), 0);
    let status_initial = success_json(&orbit_root(
        &area,
        &["daemon", "status", "--format", "json"],
    ));
    assert_eq!(status_initial["running"], false);
    assert_eq!(status_initial["liveness"], "exited");
    assert_eq!(status_initial["total_effects"], 0);
    assert_eq!(status_initial["pending_inbox_by_role"]["executor"], 0);
    assert!(status_initial.get("pid_info").is_none());

    let trusted = success_json(&orbit_root(
        &area,
        &["trust", "add", "--note", "cli daemon test"],
    ));
    assert_eq!(trusted["trusted"], true);
    assert_eq!(trusted["sunset"], true);
    let mode = success_json(&orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "daemon_cli",
            "--by",
            "planner/p1",
            "--execution",
            "always-on",
            "--max-hops",
            "4",
            "--restart-limit",
            "2",
            "--confirm-wake",
            "false",
        ],
    ));
    assert_eq!(mode["execution_mode"], "always_on");

    let script = area.base.join("pi_cli_mock.sh");
    let capture = area.base.join("pi_cli_capture.jsonl");
    fs::write(
        &script,
        r#"#!/bin/sh
CAP="$1"
printf '{"type":"status","state":"busy"}\n'
printf '{"type":"agent_settled"}\n'
IFS= read -r line || exit 0
printf '%s\n' "$line" >> "$CAP"
printf '{"type":"ack","accepted":true}\n'
"#,
    )
    .expect("write pi mock script");
    let live_pid = std::process::id().to_string();
    let handle = format!("cmd:/bin/sh {} {}", script.display(), capture.display());
    let bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "daemon_cli",
            "--role",
            "executor",
            "--session",
            "executor/e1",
            "--harness",
            "pi",
            "--transport",
            "pi_rpc",
            "--handle",
            &handle,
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
            "daemon_cli",
            "--by",
            "planner/p1",
            "--state",
            "ready",
            "--next",
            "executor/e1 — run",
            "--msg",
            "cli wake",
            "--wake",
        ],
    ));
    assert_eq!(handoff["wake_status"], "enqueued");
    assert_eq!(handoff["wake_target_role"], "executor");
    assert_eq!(handoff["hop_count"], 1);
    assert!(root.join(".orbit/inbox/executor.jsonl").is_file());

    let tick = success_json(&orbit_root(&area, &["daemon", "tick", "--format", "json"]));
    assert_eq!(tick["skipped_untrusted"], false);
    assert_eq!(tick["recovered_stranded"].as_array().unwrap().len(), 0);
    let outcomes = tick["lane_outcomes"].as_array().expect("lane outcomes");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0]["role"], "executor");
    assert_eq!(outcomes[0]["task_id"], "daemon_cli");
    assert!(
        outcomes[0]["ticket_id"]
            .as_str()
            .unwrap_or_default()
            .starts_with("wake_ev_")
    );
    assert_eq!(outcomes[0]["transport"], "pi_rpc");
    assert_eq!(outcomes[0]["status"], "delivered");
    assert!(
        outcomes[0]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("agent_settled")
    );

    let captured_text = fs::read_to_string(&capture).expect("read pi capture");
    let prompt: Value = serde_json::from_str(captured_text.lines().next().expect("prompt line"))
        .expect("prompt JSON");
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(prompt["task_id"], "daemon_cli");
    assert_eq!(prompt["target_role"], "executor");
    assert!(
        prompt["text"]
            .as_str()
            .unwrap_or_default()
            .contains("cli wake")
    );

    let status = success_json(&orbit_root(
        &area,
        &["daemon", "status", "--format", "json"],
    ));
    assert_eq!(status["running"], false);
    assert_eq!(status["liveness"], "exited");
    assert_eq!(status["effect_counts"]["delivered"], 1);
    assert_eq!(status["pending_inbox_by_role"]["executor"], 0);
    assert_eq!(status["pending_inbox_by_role"]["planner"], 0);
    assert!(status["total_effects"].as_u64().unwrap_or(0) >= 2);
    assert_eq!(
        status["root"].as_str(),
        Some(root.to_string_lossy().as_ref())
    );

    let status_text = orbit_root(&area, &["daemon", "status", "--format", "text"]);
    assert_exit(&status_text, 0);
    let status_text = String::from_utf8_lossy(&status_text.stdout);
    assert!(status_text.contains("orbitd: running=false liveness=exited"));
    assert!(status_text.contains("inbox[executor]: 0 pending"));

    let tick_text = orbit_root(&area, &["daemon", "tick", "--format", "text"]);
    assert_exit(&tick_text, 0);
    let tick_text = String::from_utf8_lossy(&tick_text.stdout);
    assert!(tick_text.contains("orbitd tick: skipped_untrusted=false"));
    assert!(tick_text.contains("outcomes=0"));

    let started = success_json(&orbit_root(
        &area,
        &[
            "daemon",
            "start",
            "--poll-ms",
            "25",
            "--max-ticks",
            "2",
            "--format",
            "json",
        ],
    ));
    assert_eq!(started["ticks"], 2);
    assert_eq!(started["reports"].as_array().expect("reports").len(), 2);
    assert_eq!(
        stale_effect_count(root, "delivered"),
        1,
        "retries must not double-deliver an already terminal ticket"
    );
    assert!(
        !root.join(".orbit/daemon/pid.json").exists(),
        "bounded daemon loop must remove pid.json on clean exit"
    );

    let stopped = success_json(&orbit_root(&area, &["daemon", "stop"]));
    assert_eq!(stopped["stopped"], false);
    assert_eq!(stopped["reason"], "not_running");

    // Background daemon start -> already_running guard -> live status -> clean stop.
    let bg = success_json(&orbit_root(
        &area,
        &[
            "daemon",
            "start",
            "--background",
            "--poll-ms",
            "50",
            "--format",
            "json",
        ],
    ));
    assert_eq!(bg["started"], true);
    assert_eq!(bg["background"], true);
    assert_eq!(bg["live"], true);
    let bg_pid = bg["pid"].as_u64().expect("bg daemon pid");
    assert!(bg_pid > 0);

    let bg_dup = success_json(&orbit_root(
        &area,
        &["daemon", "start", "--background", "--format", "json"],
    ));
    assert_eq!(bg_dup["started"], false);
    assert_eq!(bg_dup["already_running"], true);
    assert_eq!(bg_dup["pid"], bg_pid);

    let bg_status = success_json(&orbit_root(
        &area,
        &["daemon", "status", "--format", "json"],
    ));
    assert_eq!(bg_status["running"], true);
    assert_eq!(bg_status["liveness"], "live");

    let bg_stop = success_json(&orbit_root(&area, &["daemon", "stop"]));
    assert_eq!(bg_stop["stopped"], true);
    assert_eq!(bg_stop["pid"], bg_pid);
}

#[test]
fn scenario_oversized_inbox_is_visible_in_daemon_status_json_and_text() {
    let area = TempArea::new("oversized_inbox_status");
    let inbox_dir = area.root().join(".orbit/inbox");
    fs::create_dir_all(&inbox_dir).expect("create inbox dir");
    let oversized = inbox_dir.join("executor.jsonl");
    let f = fs::File::create(&oversized).expect("create oversized inbox");
    f.set_len(33 * 1024 * 1024).expect("size oversized inbox");
    drop(f);

    let json_out = orbit_root(&area, &["daemon", "status", "--format", "json"]);
    let status = success_json(&json_out);
    let errors = status["inbox_errors"]
        .as_array()
        .unwrap_or_else(|| panic!("missing inbox_errors in status: {status}"));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].as_str().unwrap_or("").starts_with("executor: "),
        "unexpected inbox_errors: {errors:?}"
    );
    assert_eq!(status["pending_inbox_by_role"]["executor"], 0);

    let text_out = orbit_root(&area, &["daemon", "status", "--format", "text"]);
    assert_exit(&text_out, 0);
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(
        text.contains("inbox error: executor: "),
        "daemon status text must surface inbox errors: {text}"
    );

    // Healthy repo (inbox removed) must omit inbox_errors from JSON entirely.
    fs::remove_file(&oversized).expect("remove oversized inbox");
    let healthy = success_json(&orbit_root(
        &area,
        &["daemon", "status", "--format", "json"],
    ));
    assert!(
        healthy.get("inbox_errors").is_none(),
        "healthy daemon status must omit inbox_errors: {healthy}"
    );
}
