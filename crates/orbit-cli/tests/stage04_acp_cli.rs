#![cfg(unix)]

//! Stage 04 Slice 3B-3 E2E suite:
//! 1. `orbit acp list` merged catalog tiers + `.orbit/harnesses.json` override.
//! 2. `orbit acp doctor` deterministic mock ACP `initialize` capabilities/authMethods.
//! 3. `orbit acp sessions` + `orbit bind --transport acp --latest / --new-session`.
//! 4. `orbit mode --acp-permissions supervised|workspace-auto|fail-closed` round-trip.

use std::fs;
use std::os::unix::fs::PermissionsExt;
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
    home: PathBuf,
    config_dir: PathBuf,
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
            "orbit-stage04-cli-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&base).expect("create temp base");
        let base = fs::canonicalize(&base).expect("canonical temp base");
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create temp root");
        let root = fs::canonicalize(&root).expect("canonical temp root");
        let home = base.join("home");
        fs::create_dir_all(&home).expect("create temp home");
        let config_dir = home.join(".config/orbit");
        let cache = base.join("cache");
        let trust_file = base.join("trust.json");
        Self {
            base,
            root,
            home,
            config_dir,
            cache,
            trust_file,
        }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.base.join(name);
        fs::write(&path, body).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
        let mut perms = fs::metadata(&path).expect("script metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod script");
        path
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
    cmd.env("HOME", &area.home);
    cmd.env("ORBIT_HOME", &area.home);
    cmd.env("ORBIT_CONFIG_DIR", &area.config_dir);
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

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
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

fn write_mock_acp(area: &TempArea) -> (PathBuf, PathBuf) {
    let frames_log = area.base.join("mock_acp_frames.jsonl");
    let script = area.write_script(
        "mock_acp.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
log_path = {:?}
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    req = json.loads(line)
    with open(log_path, "a") as f:
        f.write(json.dumps(req) + "\n")
    rid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "protocolVersion": 1,
            "agentInfo": {{"name": "mock-acp", "version": "9.9.9"}},
            "agentCapabilities": {{
                "loadSession": True,
                "sessionCapabilities": {{"resume": {{}}, "list": {{}}, "fork": {{}}}}
            }},
            "authMethods": [
                {{"id": "mock-login", "name": "Mock Login", "description": "run mock login"}}
            ]
        }}}}
    elif method == "session/list":
        cwd = req.get("params", {{}}).get("cwd", "")
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"sessions": [
            {{"sessionId": "sess_old", "cwd": cwd, "title": "Old session", "updatedAt": "2026-01-01T00:00:00Z"}},
            {{"sessionId": "sess_latest", "cwd": cwd, "title": "Latest session", "updatedAt": "2026-12-25T12:00:00Z"}},
            {{"sessionId": "sess_other", "cwd": "/tmp/other-workspace", "title": "Other", "updatedAt": "2025-01-01T00:00:00Z"}}
        ]}}}}
    elif method == "session/new":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{
            "sessionId": "sess_new_123",
            "configOptions": [
                {{
                    "id": "model",
                    "category": "model",
                    "type": "select",
                    "currentValue": "mock-fast",
                    "options": [
                        {{"value": "mock-fast", "name": "Mock Fast"}},
                        {{"value": "mock-pro", "name": "Mock Pro"}}
                    ]
                }},
                {{
                    "id": "thought_level",
                    "category": "thought_level",
                    "type": "select",
                    "currentValue": "medium",
                    "options": [
                        {{"value": "low", "name": "Low"}},
                        {{"value": "medium", "name": "Medium"}},
                        {{"value": "high", "name": "High"}}
                    ]
                }}
            ]
        }}}}
    elif method == "session/load" or method == "session/resume":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"sessionId": req.get("params", {{}}).get("sessionId", "")}}}}
    elif method == "session/prompt":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"stopReason": "end_turn"}}}}
    else:
        resp = {{"jsonrpc": "2.0", "id": rid, "error": {{"code": -32601, "message": "method not found"}}}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
            frames_log.display().to_string()
        ),
    );
    (script, frames_log)
}

fn install_mock_override(area: &TempArea, script: &Path) {
    fs::create_dir_all(area.root().join(".orbit")).expect("create .orbit");
    let override_json = serde_json::json!({
        "acp_agents": {
            "mock": {
                "name": "Mock ACP",
                "tier": 3,
                "kind": "adapter",
                "official": false,
                "bin": script.display().to_string(),
                "args": [],
                "protocol_version": 1,
                "aliases": ["mock-acp"]
            }
        }
    });
    fs::write(
        area.root().join(".orbit/harnesses.json"),
        serde_json::to_vec_pretty(&override_json).unwrap(),
    )
    .expect("write override harnesses");
}

#[test]
fn acp_list_merged_catalog_tiers_and_local_override() {
    let area = TempArea::new("list");
    let (script, _) = write_mock_acp(&area);
    install_mock_override(&area, &script);

    let entries = success_json(&orbit_root(&area, &["acp", "list", "--format", "json"]));
    let arr = entries.as_array().expect("acp list JSON array");
    assert!(
        arr.len() >= 14,
        "expected merged ACP catalog, got {}",
        arr.len()
    );
    assert!(
        arr.iter()
            .any(|e| e["id"] == "claude-code" && e["tier"] == 1)
    );
    assert!(
        arr.iter()
            .any(|e| e["id"] == "pi" && e["npx_package"] == "pi-acp")
    );
    assert!(arr.iter().any(|e| e["id"] == "gemini" && e["tier"] == 1));
    assert!(arr.iter().any(|e| e["id"] == "opencode" && e["tier"] == 2));
    assert!(arr.iter().any(|e| e["id"] == "amp" && e["tier"] == 3));
    let mock = arr
        .iter()
        .find(|e| e["id"] == "mock")
        .expect("local harness override present");
    assert_eq!(mock["name"], "Mock ACP");
    assert_eq!(mock["tier"], 3);
    assert_eq!(mock["available"], true);
    assert_eq!(mock["binary_available"], true);
    assert_eq!(mock["source"], "binary");
    assert_eq!(mock["protocol_version"], 1);
    assert_eq!(
        mock["argv"]
            .as_array()
            .unwrap()
            .first()
            .and_then(Value::as_str),
        Some(script.to_string_lossy().as_ref())
    );
    assert_eq!(mock["resolved_command"], mock["argv"]);

    // Aligned text table exposes tier, harness, status, protocol version, and command.
    let text_out = orbit_root(&area, &["acp", "list", "--format", "text"]);
    assert_exit(&text_out, 0);
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(text.contains("TIER"), "{text}");
    assert!(text.contains("T1"), "{text}");
    assert!(text.contains(" mock "), "{text}");
    assert!(text.contains("installed"), "{text}");
    assert!(text.contains("v1"), "{text}");
    assert!(text.contains(script.to_string_lossy().as_ref()), "{text}");
    // Unavailable entries report source="missing" in JSON (not "binary").
    if let Some(missing) = arr.iter().find(|e| e["available"] == false) {
        assert_eq!(missing["source"], "missing", "{missing}");
    }
}

#[test]
fn acp_doctor_probes_mock_initialize_capabilities_and_auth_methods() {
    let area = TempArea::new("doctor");
    let (script, _) = write_mock_acp(&area);
    install_mock_override(&area, &script);

    let report = success_json(&orbit_root(
        &area,
        &[
            "acp",
            "doctor",
            "--harness",
            "mock",
            "--timeout",
            "5",
            "--format",
            "json",
        ],
    ));
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["harness"], "mock");
    assert_eq!(report["protocol_version"], 1);
    assert_eq!(report["agent_name"], "mock-acp");
    assert_eq!(report["agent_version"], "9.9.9");
    assert_eq!(report["load_session"], true);
    assert_eq!(report["session_resume"], true);
    assert_eq!(report["session_list"], true);
    assert_eq!(report["session_fork"], true);
    assert!(
        report["auth_methods"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == "mock-login" && m["name"] == "Mock Login")
    );

    let text_out = orbit_root(
        &area,
        &["acp", "doctor", "--harness", "mock", "--format", "text"],
    );
    assert_exit(&text_out, 0);
    let text = String::from_utf8_lossy(&text_out.stdout);
    for marker in [
        "ok=true",
        "protocolVersion=1",
        "agentInfo=mock-acp 9.9.9",
        "loadSession=true",
        "session/resume=true",
        "session/list=true",
        "authMethods=mock-login",
    ] {
        assert!(text.contains(marker), "missing {marker:?} in:\n{text}");
    }
}

#[test]
fn acp_sessions_and_bind_latest_new_session_persist_live_pidless_seat() {
    let area = TempArea::new("sessions_bind");
    let (script, frames_log) = write_mock_acp(&area);
    install_mock_override(&area, &script);

    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "acp_task",
            "--goal",
            "ACP CLI bind E2E",
            "--by",
            "planner/p1",
        ],
    ));

    let sessions = success_json(&orbit_root(
        &area,
        &[
            "acp",
            "sessions",
            "--harness",
            "mock",
            "--cwd",
            area.root().to_string_lossy().as_ref(),
            "--format",
            "json",
        ],
    ));
    let list = sessions.as_array().expect("sessions array");
    assert!(list.len() >= 2);
    assert_eq!(list[0]["session_id"], "sess_latest");
    assert_eq!(list[0]["title"], "Latest session");
    assert_eq!(list[0]["updated_at"], "2026-12-25T12:00:00Z");
    assert_eq!(
        list[0]["cwd"].as_str(),
        Some(area.root().to_string_lossy().as_ref())
    );
    assert!(list.iter().any(|s| s["session_id"] == "sess_old"));

    let sessions_text = orbit_root(
        &area,
        &["acp", "sessions", "--harness", "mock", "--format", "text"],
    );
    assert_exit(&sessions_text, 0);
    let st_text = String::from_utf8_lossy(&sessions_text.stdout);
    assert!(st_text.contains("sessionId=sess_latest"), "{st_text}");
    assert!(
        st_text.contains("updatedAt=2026-12-25T12:00:00Z"),
        "{st_text}"
    );

    // --latest probes session/list for task workspace cwd and binds most recent session.
    let bound_latest = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "acp_task",
            "--role",
            "planner",
            "--session",
            "planner/p1",
            "--harness",
            "mock",
            "--transport",
            "acp",
            "--latest",
        ],
    ));
    assert_eq!(bound_latest["acp_session_id"], "sess_latest");
    assert_eq!(bound_latest["liveness"], "live");
    assert!(bound_latest.get("pid").is_none() || bound_latest["pid"].is_null());

    // --new-session with explicit --cwd creates a fresh session in that worktree dir and persists cwd.
    let exec_wt = area.base.join("exec_worktree");
    fs::create_dir_all(&exec_wt).expect("create exec worktree");
    let exec_wt = fs::canonicalize(&exec_wt).expect("canonical exec worktree");
    let bound_new = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "acp_task",
            "--role",
            "executor",
            "--session",
            "executor/e1",
            "--harness",
            "mock",
            "--transport",
            "acp",
            "--new-session",
            "--cwd",
            exec_wt.to_string_lossy().as_ref(),
            "--replace",
        ],
    ));
    assert_eq!(bound_new["acp_session_id"], "sess_new_123");
    assert_eq!(bound_new["liveness"], "live");
    assert_eq!(
        bound_new["cwd"].as_str(),
        Some(exec_wt.to_string_lossy().as_ref())
    );
    assert!(bound_new.get("pid").is_none() || bound_new["pid"].is_null());

    // Both records persisted in .orbit/sessions.json with live liveness and no pid.
    let persisted = read_json(&area.root().join(".orbit/sessions.json"));
    let rows = persisted["sessions"].as_array().expect("sessions rows");
    let latest_row = rows
        .iter()
        .find(|r| r["role"] == "planner")
        .expect("planner row");
    assert_eq!(latest_row["acp_session_id"], "sess_latest");
    assert_eq!(latest_row["liveness"], "live");
    assert!(latest_row.get("pid").is_none() || latest_row["pid"].is_null());
    let new_row = rows
        .iter()
        .find(|r| r["role"] == "executor")
        .expect("executor row");
    assert_eq!(new_row["acp_session_id"], "sess_new_123");
    assert_eq!(new_row["liveness"], "live");

    // Mock received real session/list and session/new JSON-RPC frames.
    let frames: Vec<Value> = fs::read_to_string(&frames_log)
        .expect("read frames log")
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    assert!(
        frames.iter().any(|f| f["method"] == "session/list"),
        "{frames:?}"
    );
    assert!(
        frames.iter().any(|f| f["method"] == "session/new"),
        "{frames:?}"
    );
}

#[test]
fn mode_acp_permissions_round_trip_and_output() {
    let area = TempArea::new("mode_acp");
    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "mode_task",
            "--goal",
            "Mode ACP policy E2E",
            "--by",
            "planner/p1",
        ],
    ));

    // Default policy is supervised.
    let state_path = area.root().join(".orbit/tasks/mode_task/state.json");
    let initial = read_json(&state_path);
    assert_eq!(initial["acp_permission_policy"], "supervised");

    for input in ["workspace-auto", "fail-closed", "supervised"] {
        let expected = match input {
            "workspace-auto" => "workspace_auto",
            "fail-closed" => "fail_closed",
            _ => "supervised",
        };
        let out = success_json(&orbit_root(
            &area,
            &[
                "mode",
                "--task",
                "mode_task",
                "--by",
                "human",
                "--acp-permissions",
                input,
            ],
        ));
        assert_eq!(out["acp_permission_policy"], expected);
        let stored = read_json(&state_path);
        assert_eq!(stored["acp_permission_policy"], expected);
        assert_eq!(stored["execution_mode"], "manual");
    }

    // --execution + --acp-permissions together also works and text format displays policy.
    let text_out = orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "mode_task",
            "--by",
            "human",
            "--execution",
            "manual",
            "--acp-permissions",
            "workspace-auto",
            "--format",
            "text",
        ],
    );
    assert_exit(&text_out, 0);
    let text = String::from_utf8_lossy(&text_out.stdout);
    assert!(
        text.contains("acp_permission_policy=workspace_auto"),
        "{text}"
    );

    // Invalid policy value fails cleanly.
    let bad = orbit_root(
        &area,
        &[
            "mode",
            "--task",
            "mode_task",
            "--by",
            "human",
            "--acp-permissions",
            "bogus",
        ],
    );
    assert_exit(&bad, 2);
}

#[test]
fn acp_use_scopes_doctor_surfaces_stderr_and_session_alias() {
    let area = TempArea::new("use_stderr");
    let (ok_script, _) = write_mock_acp(&area);
    let bad_script = area.write_script(
        "mock_acp_bad.py",
        "#!/usr/bin/env python3\nimport sys\nsys.stderr.write('Unknown argument: acp\\n')\nsys.exit(1)\n",
    );
    fs::create_dir_all(area.root().join(".orbit")).expect("create .orbit");
    let override_json = serde_json::json!({
        "acp_agents": {
            "mock": {
                "name": "Mock ACP",
                "tier": 3,
                "kind": "adapter",
                "official": false,
                "bin": ok_script.display().to_string(),
                "args": [],
                "protocol_version": 1,
                "aliases": ["mock-acp"]
            },
            "broken-mock": {
                "name": "Broken Mock ACP",
                "tier": 3,
                "kind": "adapter",
                "official": false,
                "bin": bad_script.display().to_string(),
                "args": [],
                "protocol_version": 1
            }
        }
    });
    fs::write(
        area.root().join(".orbit/harnesses.json"),
        serde_json::to_vec_pretty(&override_json).unwrap(),
    )
    .expect("write harnesses override");

    // 1. `orbit acp use mock-acp` normalizes alias -> `mock` and persists to global settings.json.
    let saved = success_json(&orbit_root(&area, &["acp", "use", "mock-acp"]));
    assert_eq!(saved["scope"], "global_acp");
    assert_eq!(saved["acp_harnesses"], serde_json::json!(["mock"]));

    // 2. `orbit acp list` marks `mock` as configured (`configured: true`, `*` in text).
    let list_json = success_json(&orbit_root(&area, &["acp", "list", "--format", "json"]));
    let mock_row = list_json
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "mock")
        .expect("mock row");
    assert_eq!(mock_row["configured"], true);
    let list_text = orbit_root(&area, &["acp", "list", "--format", "text"]);
    assert_exit(&list_text, 0);
    assert!(
        String::from_utf8_lossy(&list_text.stdout).contains("*  T3   mock"),
        "{}",
        String::from_utf8_lossy(&list_text.stdout)
    );

    // 3. Default `orbit acp doctor` probes ONLY configured `acp_harnesses` (`mock`), skipping `broken-mock`!
    let scoped = success_json(&orbit_root(&area, &["acp", "doctor", "--format", "json"]));
    let scoped_arr = scoped.as_array().expect("doctor array");
    assert_eq!(scoped_arr.len(), 1, "{scoped_arr:?}");
    assert_eq!(scoped_arr[0]["harness"], "mock");
    assert_eq!(scoped_arr[0]["ok"], true);

    // 4. Probing `broken-mock` directly surfaces its stderr diagnostic (`Unknown argument: acp`).
    let broken_out = orbit_root(
        &area,
        &[
            "acp",
            "doctor",
            "--harness",
            "broken-mock",
            "--format",
            "json",
        ],
    );
    assert_exit(&broken_out, 1);
    let broken_json = stdout_json(&broken_out);
    assert_eq!(broken_json["ok"], false);
    assert!(
        broken_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("Unknown argument: acp"),
        "{broken_json}"
    );

    // 5. `orbit acp session` (singular alias) works identically to `orbit acp sessions`.
    let alias_out = success_json(&orbit_root(
        &area,
        &["acp", "session", "--harness", "mock", "--format", "json"],
    ));
    assert!(
        alias_out
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["session_id"] == "sess_latest")
    );

    // 6. `--local` writes repo-level `.orbit/settings.json` and `--clear` clears it cleanly.
    let local_saved = success_json(&orbit_root(
        &area,
        &["acp", "use", "--local", "mock,broken-mock"],
    ));
    assert_eq!(local_saved["scope"], "repo_acp");
    assert_eq!(
        local_saved["acp_harnesses"],
        serde_json::json!(["mock", "broken-mock"])
    );
    let cleared = success_json(&orbit_root(&area, &["acp", "use", "--local", "--clear"]));
    assert_eq!(cleared["acp_harnesses"], serde_json::json!([]));
}

#[test]
fn acp_models_config_and_bind_model_thinking_round_trip() {
    let area = TempArea::new("models_config");
    let (script, _) = write_mock_acp(&area);
    install_mock_override(&area, &script);

    // 1. `orbit acp models --harness mock` lists live models & thinking levels.
    let models_json = success_json(&orbit_root(
        &area,
        &["acp", "models", "--harness", "mock", "--format", "json"],
    ));
    assert_eq!(models_json["current_model"], "mock-fast");
    assert_eq!(models_json["models"].as_array().unwrap().len(), 2);
    assert_eq!(models_json["current_thinking"], "medium");
    assert_eq!(models_json["thinking_levels"].as_array().unwrap().len(), 3);

    // 2. `orbit acp config` saves global default, then `--local` overrides per-field, then `--clear`.
    let g_cfg = success_json(&orbit_root(
        &area,
        &[
            "acp",
            "config",
            "--harness",
            "mock-acp",
            "--model",
            "mock-pro",
            "--thinking",
            "high",
        ],
    ));
    assert_eq!(g_cfg["harness"], "mock");
    assert_eq!(g_cfg["scope"], "global");
    assert_eq!(g_cfg["effective"]["model"], "mock-pro");
    assert_eq!(g_cfg["effective"]["thinking"], "high");

    let l_cfg = success_json(&orbit_root(
        &area,
        &[
            "acp",
            "config",
            "--harness",
            "mock",
            "--local",
            "--thinking",
            "low",
        ],
    ));
    assert_eq!(l_cfg["scope"], "repo");
    assert_eq!(l_cfg["effective"]["model"], "mock-pro");
    assert_eq!(l_cfg["effective"]["thinking"], "low");

    let text_models = orbit_root(
        &area,
        &["acp", "models", "--harness", "mock", "--format", "text"],
    );
    assert_exit(&text_models, 0);
    let txt = String::from_utf8_lossy(&text_models.stdout);
    assert!(txt.contains("orbit_default=mock-pro"), "{txt}");
    assert!(txt.contains("orbit_default=low"), "{txt}");

    // 3. `orbit bind --model --thinking` persists per-seat overrides.
    success_json(&orbit_root(
        &area,
        &[
            "init-task",
            "--task",
            "cfg_bind_task",
            "--goal",
            "Test bind model/thinking",
            "--by",
            "planner/p1",
        ],
    ));
    let bound = success_json(&orbit_root(
        &area,
        &[
            "bind",
            "--task",
            "cfg_bind_task",
            "--role",
            "executor",
            "--session",
            "executor/e1",
            "--harness",
            "mock-acp",
            "--transport",
            "acp",
            "--new-session",
            "--model",
            "mock-fast",
            "--thinking",
            "high",
        ],
    ));
    assert_eq!(bound["harness"], "mock");
    assert_eq!(bound["model"], "mock-fast");
    assert_eq!(bound["thinking"], "high");

    // 4. Clear local override and verify effective falls back to global.
    let cleared = success_json(&orbit_root(
        &area,
        &["acp", "config", "--harness", "mock", "--local", "--clear"],
    ));
    assert_eq!(cleared["effective"]["model"], "mock-pro");
    assert_eq!(cleared["effective"]["thinking"], "high");
}
