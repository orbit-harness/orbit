#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn orbit_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_orbit"))
}

struct TempArea {
    base: PathBuf,
    root: PathBuf,
    cache: PathBuf,
}

impl TempArea {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "orbit-v5-cli-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&base).expect("create temp area");
        let base = fs::canonicalize(&base).expect("canonical temp area");
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create temp root");
        let root = fs::canonicalize(&root).expect("canonical temp root");
        let cache = base.join("cache");
        Self { base, root, cache }
    }

    fn base(&self) -> &Path {
        &self.base
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn cache(&self) -> &Path {
        &self.cache
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn orbit(area: &TempArea, root: Option<&Path>, cwd: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = Command::new(orbit_bin());
    if let Some(root) = root {
        cmd.arg("--root").arg(root);
    }
    cmd.args(args);
    cmd.env("ORBIT_CACHE_DIR", area.cache());
    // Point at a non-existent helper so native v5 paths prove they never spawn coord.py.
    cmd.env("ORBIT_COORD_SCRIPT", area.base().join("missing-coord.py"));
    cmd.env("PYTHONDONTWRITEBYTECODE", "1");
    cmd.env_remove("ORBIT_TARGET_ROOT");
    cmd.env_remove("ORBIT_REPO_DIR");
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.output().expect("run orbit CLI")
}

fn orbit_root(area: &TempArea, args: &[&str]) -> Output {
    orbit(area, Some(area.root()), None, args)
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

fn write_file(base: &Path, relative: &str, content: &str) {
    let path = base.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, content).expect("write fixture file");
}

fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "user.name=Slice2B Fixture",
            "-c",
            "user.email=slice2b@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init_git_repo(path: &Path) {
    fs::create_dir_all(path).expect("create git repo dir");
    git_ok(path, &["init", "-q", "--template="]);
}

fn commit_all(repo: &Path, message: &str) {
    git_ok(repo, &["add", "-A"]);
    git_ok(repo, &["commit", "-qm", message]);
}

fn find_sqlite_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains(".sqlite"))
            {
                found.push(path);
            }
        }
    }
    found
}

const V4_ACTIVE_BOARD: &str = "# Task: legacy_active\n\n\
     ## Current state\n\n\
     - Goal: Active migration task\n\
     - Mode: cowork\n\
     - State: running\n\
     - Stage: single_stage\n\
     - Planner: planner/p1\n\
     - Executors: executor/e1\n\
     - Reviewer: (optional)\n\
     - Next: executor/e1 — continue migration\n\
     - Workspace: (current workspace)\n\
     - Records: .orbit/tasks/legacy_active/README.md\n\
     - Blocked by / Unblock:\n\n\
     ## Scope and acceptance\n\n\
     - Write scope & non-goals: crates/orbit-core/**\n\
     - Acceptance: migration works\n\
     - Planner-owned acceptance check (before `ready`): cargo test\n\
     - Dependencies: none\n\n\
     ## Decisions\n\
     - 2026-12-24 10:01 planner/p1 — initial decision\n\n\
     ## Handoffs\n\
     - 2026-12-24 10:00 planner/p1 — initial handoff\n";

const V4_CLOSED_BOARD: &str = "# Task: legacy_closed\n\n\
     ## Current state\n\n\
     - Goal: Closed migration task\n\
     - Mode: cowork\n\
     - State: done\n\
     - Stage: single_stage\n\
     - Planner: planner/p1\n\
     - Executors: executor/e1\n\
     - Reviewer: (optional)\n\
     - Next: finished\n\
     - Workspace: (current workspace)\n\n\
     ## Handoffs\n\
     - 2026-12-24 10:00 planner/p1 — closed handoff\n\n\
     ## Decisions\n\
     - 2026-12-24 10:01 planner/p1 — closed decision\n";

#[test]
fn scenario_01_migrate_gate_and_native_v5_commands() {
    let area = &TempArea::new("migrate");
    let root = area.root();
    write_file(
        root,
        "ORBIT.md",
        "# ORBIT — migration fixture\n\nHUMAN_PROSE\n\n\
         ## Active task index\n\n\
         | Added | Task ID | Purpose | State board |\n\
         |---|---|---|---|\n\
         | 2026-12-24 | legacy_active | Active migration task | `.orbit/tasks/legacy_active/state.md` |\n\n\
         ## Setup provenance\n\nKEEP_PROVENANCE\n",
    );
    write_file(
        root,
        ".orbit/shared/README.md",
        "# Shared coordination\n\nHUMAN_SHARED\n\n\
         <!-- orbit:claims:start -->\n\
         | Claim | Task | Session | Resources | Since | Job |\n\
         |---|---|---|---|---|---|\n\
         | 0123456789abcdef0123456789abcdef | legacy_active | executor/pi-1 | host/worker_a/device/0 | 2026-12-24 12:00 | pid=999999; ttl=30m; migration claim |\n\
         <!-- orbit:claims:end -->\n\nHUMAN_SHARED_FOOTER\n",
    );
    write_file(root, ".orbit/tasks/legacy_active/state.md", V4_ACTIVE_BOARD);
    write_file(
        root,
        ".orbit/tasks/legacy_active/history.md",
        "# History\n\n## Handoffs\n\
         - 2026-12-24 09:00 planner/p1 — archived handoff\n\n\
         ## Decisions\n\
         - 2026-12-24 09:01 planner/p1 — archived decision\n",
    );
    write_file(
        root,
        ".orbit/tasks/legacy_active/README.md",
        "# Legacy active\n\nKEEP_ACTIVE_README\n",
    );
    write_file(root, ".orbit/tasks/legacy_closed/state.md", V4_CLOSED_BOARD);
    write_file(
        root,
        ".orbit/tasks/legacy_closed/README.md",
        "# Legacy closed\n\nKEEP_CLOSED_README\n",
    );
    let closed_before = fs::read(root.join(".orbit/tasks/legacy_closed/state.md")).unwrap();
    let orbit_before = fs::read(root.join("ORBIT.md")).unwrap();

    let refused = orbit_root(area, &["migrate", "--dry-run", "--format", "json"]);
    assert_exit(&refused, 3);
    let refused_err = stderr_json(&refused);
    assert_eq!(refused_err["exit_code"], 3);
    assert!(
        refused_err["error"]
            .as_str()
            .unwrap_or_default()
            .contains("active claims")
    );
    assert!(!root.join(".orbit/shared/claims.json").exists());
    assert!(!root.join(".orbit/tasks/legacy_active/state.json").exists());
    assert_eq!(
        fs::read(root.join(".orbit/tasks/legacy_closed/state.md")).unwrap(),
        closed_before
    );
    assert_eq!(fs::read(root.join("ORBIT.md")).unwrap(), orbit_before);

    let dry = success_json(&orbit_root(
        area,
        &["migrate", "--dry-run", "--force", "--format", "json"],
    ));
    assert_eq!(dry["dry_run"], true);
    assert!(dry["backup_path"].is_null());
    assert_eq!(dry["migrated_tasks"], json!(["legacy_active"]));
    assert_eq!(dry["preserved_closed_tasks"], json!(["legacy_closed"]));
    assert_eq!(dry["migrated_claims"], 1);
    assert!(!root.join(".orbit/tasks/legacy_active/state.json").exists());
    assert!(!root.join(".orbit/shared/claims.json").exists());
    assert_eq!(
        fs::read(root.join(".orbit/tasks/legacy_closed/state.md")).unwrap(),
        closed_before
    );

    let backup_dir = root.join("backup-custom");
    let backup_arg = backup_dir.to_string_lossy().into_owned();
    let applied = success_json(&orbit_root(
        area,
        &[
            "migrate",
            "--apply",
            "--force",
            "--backup-dir",
            &backup_arg,
            "--format",
            "json",
        ],
    ));
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["migrated_tasks"], json!(["legacy_active"]));
    assert_eq!(applied["preserved_closed_tasks"], json!(["legacy_closed"]));
    assert_eq!(applied["migrated_claims"], 1);
    assert_eq!(
        applied["backup_path"].as_str(),
        Some(backup_dir.to_string_lossy().as_ref())
    );
    assert!(backup_dir.join("ORBIT.md").is_file());
    assert_eq!(fs::read(backup_dir.join("ORBIT.md")).unwrap(), orbit_before);
    assert_eq!(
        fs::read(backup_dir.join(".orbit/tasks/legacy_closed/state.md")).unwrap(),
        closed_before
    );
    assert_eq!(
        fs::read(root.join(".orbit/tasks/legacy_closed/state.md")).unwrap(),
        closed_before,
        "closed v4 state.md must remain byte-for-byte intact"
    );
    assert_eq!(
        fs::read(root.join(".orbit/tasks/legacy_active/README.md")).unwrap(),
        fs::read(backup_dir.join(".orbit/tasks/legacy_active/README.md")).unwrap()
    );
    let hot_active = fs::read_to_string(root.join(".orbit/tasks/legacy_active/state.md")).unwrap();
    assert!(!hot_active.contains("## Closure"));
    assert!(!hot_active.contains("## Retained artifacts"));
    assert!(hot_active.contains("- Goal: Active migration task"));
    assert!(hot_active.contains("- State: running"));
    assert!(root.join(".orbit/tasks/legacy_active/state.json").is_file());
    assert!(
        root.join(".orbit/tasks/legacy_active/events.jsonl")
            .is_file()
    );
    assert!(root.join(".orbit/tasks/legacy_closed/state.json").is_file());
    let claims_file: Value =
        serde_json::from_slice(&fs::read(root.join(".orbit/shared/claims.json")).unwrap()).unwrap();
    assert_eq!(
        claims_file["claims"][0]["claim_id"],
        "0123456789abcdef0123456789abcdef"
    );
    assert_eq!(claims_file["claims"][0]["pid"], 999999);
    assert_eq!(claims_file["claims"][0]["ttl_seconds"], 1800);

    // All subsequent commands run natively on v5 (coord.py path is intentionally missing).
    let status = success_json(&orbit_root(area, &["status", "--all", "--format", "json"]));
    assert_eq!(status["closed_tasks"], 1);
    let tasks = status["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 2);
    let active_summary = tasks
        .iter()
        .find(|t| t["task"] == "legacy_active")
        .expect("legacy_active summary");
    assert_eq!(active_summary["state"], "running");
    let first_rev = active_summary["board_revision"]
        .as_str()
        .expect("board revision")
        .to_string();

    let handoff = success_json(&orbit_root(
        area,
        &[
            "handoff",
            "--task",
            "legacy_active",
            "--by",
            "executor/pi-1",
            "--msg",
            "native v5 handoff",
            "--state",
            "review",
            "--next",
            "planner/pi-1 — audit",
            "--expected",
            &first_rev,
        ],
    ));
    assert_eq!(handoff["kind"], "handoff");
    assert_eq!(handoff["state"], "review");
    assert_eq!(handoff["next"], "planner/pi-1 — audit");
    let second_rev = handoff["revision"]
        .as_str()
        .expect("handoff revision")
        .to_string();
    assert_ne!(first_rev, second_rev);
    let task_after_handoff = success_json(&orbit_root(
        area,
        &["status", "--task", "legacy_active", "--format", "json"],
    ));
    assert_eq!(task_after_handoff["state"], "review");
    assert_eq!(task_after_handoff["next"], "planner/pi-1 — audit");
    assert_eq!(task_after_handoff["handoff_count"], 3);
    assert_eq!(task_after_handoff["decision_count"], 2);
    assert_eq!(task_after_handoff["board_revision"], second_rev);

    let decision = success_json(&orbit_root(
        area,
        &[
            "decide",
            "--task",
            "legacy_active",
            "--by",
            "planner/pi-1",
            "--msg",
            "native v5 decision",
            "--expected",
            &second_rev,
        ],
    ));
    assert_eq!(decision["kind"], "decision");
    let third_rev = decision["revision"]
        .as_str()
        .expect("decision revision")
        .to_string();
    let task_after_decision = success_json(&orbit_root(
        area,
        &["status", "--task", "legacy_active", "--format", "json"],
    ));
    assert_eq!(task_after_decision["decision_count"], 3);

    let set_state = success_json(&orbit_root(
        area,
        &[
            "set-state",
            "--task",
            "legacy_active",
            "--by",
            "planner/pi-1",
            "--state",
            "running",
            "--next",
            "executor/pi-1 — continue",
            "--expected",
            &third_rev,
        ],
    ));
    assert_eq!(set_state["kind"], "set_state");
    assert_eq!(set_state["state"], "running");
    let final_status = success_json(&orbit_root(
        area,
        &["status", "--task", "legacy_active", "--format", "json"],
    ));
    assert_eq!(final_status["state"], "running");
    assert_eq!(final_status["next"], "executor/pi-1 — continue");
    assert_eq!(final_status["handoff_count"], 3);
    assert_eq!(final_status["decision_count"], 3);
}

#[test]
fn scenario_02_slices_attempt_authority_and_ready_dag() {
    let area = &TempArea::new("slices");
    let root = area.root();
    let created = success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "slice_task",
            "--goal",
            "Slices E2E",
            "--by",
            "planner/p1",
        ],
    ));
    assert_eq!(created["task_id"], "slice_task");

    let s1 = success_json(&orbit_root(
        area,
        &[
            "slice",
            "upsert",
            "--task",
            "slice_task",
            "--slice",
            "s1_core",
            "--by",
            "planner/p1",
            "--title",
            "Core",
            "--owner",
            "executor/e1",
        ],
    ));
    assert_eq!(s1["slice_id"], "s1_core");
    assert_eq!(s1["attempt_id"], 1);
    assert_eq!(s1["state"], "ready");
    assert_eq!(s1["owner"], "executor/e1");

    let s2 = success_json(&orbit_root(
        area,
        &[
            "slice",
            "upsert",
            "--task",
            "slice_task",
            "--slice",
            "s2_tests",
            "--by",
            "planner/p1",
            "--title",
            "Tests",
            "--depends-on",
            "s1_core:blocks",
        ],
    ));
    assert_eq!(s2["attempt_id"], 1);
    let s3 = success_json(&orbit_root(
        area,
        &[
            "slice",
            "upsert",
            "--task",
            "slice_task",
            "--slice",
            "s3_docs",
            "--by",
            "planner/p1",
            "--title",
            "Docs",
            "--depends-on",
            "s1_core:discovered-from",
        ],
    ));
    assert_eq!(s3["attempt_id"], 1);

    let ready = success_json(&orbit_root(
        area,
        &["ready", "--task", "slice_task", "--format", "json"],
    ));
    let ready_ids: Vec<&str> = ready
        .as_array()
        .expect("ready array")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();
    assert!(ready_ids.contains(&"slice_task:s1_core"));
    assert!(ready_ids.contains(&"slice_task:s3_docs"));
    assert!(!ready_ids.contains(&"slice_task:s2_tests"));
    let slice_ready = success_json(&orbit_root(
        area,
        &["slice", "ready", "--task", "slice_task", "--format", "json"],
    ));
    assert_eq!(slice_ready.as_array().expect("slice ready array").len(), 2);

    let s1_v2 = success_json(&orbit_root(
        area,
        &[
            "slice",
            "upsert",
            "--task",
            "slice_task",
            "--slice",
            "s1_core",
            "--by",
            "planner/p1",
            "--expected-attempt",
            "1",
            "--owner",
            "executor/e2",
            "--bump-attempt",
            "--state",
            "running",
        ],
    ));
    assert_eq!(s1_v2["attempt_id"], 2);
    assert_eq!(s1_v2["state"], "running");
    assert_eq!(s1_v2["owner"], "executor/e2");

    let stale = orbit_root(
        area,
        &[
            "slice",
            "upsert",
            "--task",
            "slice_task",
            "--slice",
            "s1_core",
            "--by",
            "executor/e1",
            "--expected-attempt",
            "1",
            "--state",
            "running",
        ],
    );
    assert_exit(&stale, 3);
    let stale_err = stderr_json(&stale);
    assert_eq!(stale_err["exit_code"], 3);
    assert_eq!(stale_err["code"], "stale_slice_attempt");
    let list_after_stale = success_json(&orbit_root(
        area,
        &["slice", "list", "--task", "slice_task", "--format", "json"],
    ));
    let s1_after = list_after_stale
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["slice_id"] == "s1_core")
        .expect("s1_core listed");
    assert_eq!(s1_after["attempt_id"], 2);
    assert_eq!(s1_after["state"], "running");

    let done = success_json(&orbit_root(
        area,
        &[
            "slice",
            "upsert",
            "--task",
            "slice_task",
            "--slice",
            "s1_core",
            "--by",
            "executor/e2",
            "--expected-attempt",
            "2",
            "--state",
            "done",
            "--outcome",
            "succeeded",
        ],
    ));
    assert_eq!(done["attempt_id"], 2);
    assert_eq!(done["state"], "done");
    assert_eq!(done["outcome"], "succeeded");

    let ready_after_done = success_json(&orbit_root(
        area,
        &["ready", "--task", "slice_task", "--format", "json"],
    ));
    let ready_after_ids: Vec<&str> = ready_after_done
        .as_array()
        .expect("ready after done")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();
    assert!(ready_after_ids.contains(&"slice_task:s2_tests"));
    assert!(ready_after_ids.contains(&"slice_task:s3_docs"));
    assert!(!ready_after_ids.contains(&"slice_task:s1_core"));
    let listed = success_json(&orbit_root(
        area,
        &["slice", "list", "--task", "slice_task", "--format", "json"],
    ));
    assert_eq!(listed.as_array().expect("slices listed").len(), 3);
    let ready_tasks = success_json(&orbit_root(area, &["ready", "--format", "json"]));
    assert!(
        ready_tasks
            .as_array()
            .expect("global ready tasks")
            .iter()
            .any(|i| i["task_id"] == "slice_task")
    );
    let _ = root;
}

#[test]
fn scenario_03_four_primitive_cards_via_cli() {
    let area = &TempArea::new("cards");
    let root = area.root();
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "card_task",
            "--goal",
            "Cards E2E",
            "--by",
            "planner/p1",
        ],
    ));

    let select = success_json(&orbit_root(
        area,
        &[
            "card",
            "open",
            "--task",
            "card_task",
            "--by",
            "planner/p1",
            "--slice",
            "s1",
            "--title",
            "ID Type",
            "--prompt",
            "Pick ID type",
            "--kind",
            "select",
            "--option",
            "uuid:UUID",
            "--option",
            "int64:int64",
            "--recommended",
            "uuid",
            "--ref",
            "src/a.rs:L1",
        ],
    ));
    let select_id = select["id"].as_str().expect("select card id").to_string();
    assert_eq!(select["status"], "pending");
    assert_eq!(select["kind"]["type"], "select");
    assert_eq!(select["kind"]["recommended"], "uuid");
    assert_eq!(select["slice_id"], "s1");

    let confirm = success_json(&orbit_root(
        area,
        &[
            "card",
            "open",
            "--task",
            "card_task",
            "--by",
            "planner/p1",
            "--title",
            "Deploy?",
            "--prompt",
            "Proceed with deploy?",
            "--kind",
            "confirm",
            "--default-text",
            "true",
        ],
    ));
    let confirm_id = confirm["id"].as_str().expect("confirm card id").to_string();
    assert_eq!(confirm["kind"]["type"], "confirm");
    assert_eq!(confirm["kind"]["default"], true);

    let input = success_json(&orbit_root(
        area,
        &[
            "card",
            "open",
            "--task",
            "card_task",
            "--by",
            "planner/p1",
            "--title",
            "Release name",
            "--prompt",
            "Name this release",
            "--kind",
            "input",
            "--placeholder",
            "short",
            "--default-text",
            "v1",
            "--max-len",
            "5",
        ],
    ));
    let input_id = input["id"].as_str().expect("input card id").to_string();
    assert_eq!(input["kind"]["type"], "input");
    assert_eq!(input["kind"]["max_len"], 5);

    let editor = success_json(&orbit_root(
        area,
        &[
            "card",
            "open",
            "--task",
            "card_task",
            "--by",
            "planner/p1",
            "--title",
            "Commit",
            "--prompt",
            "Edit commit message",
            "--kind",
            "editor",
            "--default-text",
            "feat: initial",
            "--language",
            "markdown",
        ],
    ));
    let editor_id = editor["id"].as_str().expect("editor card id").to_string();
    assert_eq!(editor["kind"]["type"], "editor");
    assert_eq!(editor["kind"]["language_hint"], "markdown");

    let pending = success_json(&orbit_root(
        area,
        &["card", "list", "--task", "card_task", "--format", "json"],
    ));
    let pending_ids: Vec<&str> = pending
        .as_array()
        .expect("pending cards")
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert_eq!(pending_ids.len(), 4);
    for id in [&select_id, &confirm_id, &input_id, &editor_id] {
        assert!(pending_ids.contains(&id.as_str()));
    }
    let status_before = success_json(&orbit_root(area, &["status", "--format", "json"]));
    let summary_before = status_before["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["task"] == "card_task")
        .expect("card_task summary");
    assert!(
        summary_before["attention_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "pending_decision_card")
    );

    let select_answered = success_json(&orbit_root(
        area,
        &[
            "card",
            "answer",
            "--task",
            "card_task",
            "--card",
            &select_id,
            "--by",
            "solo/h1",
            "--value",
            "uuid",
            "--note",
            "matches plan",
        ],
    ));
    assert_eq!(select_answered["status"], "answered");
    assert_eq!(select_answered["response"]["value"], "uuid");
    assert_eq!(select_answered["response"]["answered_by"], "solo/h1");

    let confirm_answered = success_json(&orbit_root(
        area,
        &[
            "card",
            "answer",
            "--task",
            "card_task",
            "--card",
            &confirm_id,
            "--by",
            "solo/h1",
            "--value",
            "true",
        ],
    ));
    assert_eq!(confirm_answered["status"], "answered");
    assert_eq!(confirm_answered["response"]["value"], true);

    let invalid_input = orbit_root(
        area,
        &[
            "card",
            "answer",
            "--task",
            "card_task",
            "--card",
            &input_id,
            "--by",
            "solo/h1",
            "--value",
            "toolong",
        ],
    );
    assert_exit(&invalid_input, 2);
    let invalid_err = stderr_json(&invalid_input);
    assert_eq!(invalid_err["exit_code"], 2);
    assert!(
        invalid_err["error"]
            .as_str()
            .unwrap_or_default()
            .contains("max_len 5")
    );
    let pending_after_invalid = success_json(&orbit_root(
        area,
        &["card", "list", "--task", "card_task", "--format", "json"],
    ));
    assert!(
        pending_after_invalid
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == input_id)
    );

    let input_answered = success_json(&orbit_root(
        area,
        &[
            "card",
            "answer",
            "--task",
            "card_task",
            "--card",
            &input_id,
            "--by",
            "solo/h1",
            "--value",
            "ok",
        ],
    ));
    assert_eq!(input_answered["status"], "answered");
    assert_eq!(input_answered["response"]["value"], "ok");

    let editor_answered = success_json(&orbit_root(
        area,
        &[
            "card",
            "answer",
            "--task",
            "card_task",
            "--card",
            &editor_id,
            "--by",
            "solo/h1",
            "--value",
            "feat: final",
        ],
    ));
    assert_eq!(editor_answered["status"], "answered");
    assert_eq!(editor_answered["response"]["value"], "feat: final");

    let pending_after = success_json(&orbit_root(
        area,
        &["card", "list", "--task", "card_task", "--format", "json"],
    ));
    assert!(pending_after.as_array().expect("pending list").is_empty());
    let all_cards = success_json(&orbit_root(
        area,
        &[
            "card",
            "list",
            "--task",
            "card_task",
            "--all",
            "--format",
            "json",
        ],
    ));
    let all = all_cards.as_array().expect("all cards");
    assert_eq!(all.len(), 4);
    assert!(all.iter().all(|c| c["status"] == "answered"));
    let status_after = success_json(&orbit_root(area, &["status", "--format", "json"]));
    let summary_after = status_after["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["task"] == "card_task")
        .expect("card_task summary after");
    assert!(
        !summary_after["attention_reasons"]
            .as_array()
            .is_some_and(|reasons| reasons.iter().any(|r| r == "pending_decision_card"))
    );
    let task_status = success_json(&orbit_root(
        area,
        &["status", "--task", "card_task", "--format", "json"],
    ));
    assert!(
        !task_status["readiness_warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w
                .as_str()
                .unwrap_or_default()
                .contains("pending decision card"))
    );
    let _ = root;
}

#[test]
fn scenario_04_exec_records_runs_and_git_metadata() {
    let area = &TempArea::new("exec");
    let root = area.root();
    init_git_repo(root);
    write_file(root, ".gitignore", "/.orbit/\n/ORBIT.md\n");
    write_file(root, "tracked.txt", "fixture\n");
    commit_all(root, "exec fixture baseline");
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "exec_task",
            "--goal",
            "Exec E2E",
            "--by",
            "planner/p1",
        ],
    ));

    let ok = orbit_root(
        area,
        &[
            "exec",
            "--task",
            "exec_task",
            "--run-id",
            "run_ok",
            "--",
            "sh",
            "-c",
            "echo hello; exit 0",
        ],
    );
    assert_exit(&ok, 0);
    let ok_json = stdout_json(&ok);
    assert_eq!(ok_json["task_id"], "exec_task");
    assert_eq!(ok_json["run_id"], "run_ok");
    assert_eq!(ok_json["exit_code"], 0);
    assert_eq!(ok_json["outcome"], "succeeded");
    assert!(ok_json["duration_ms"].is_number());
    assert!(ok_json["git_rev"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(ok_json["git_dirty"], false);
    assert_eq!(
        ok_json["log_path"],
        ".orbit/tasks/exec_task/runs/run_ok/output.log"
    );
    assert_eq!(
        ok_json["record_path"],
        ".orbit/tasks/exec_task/runs/run_ok/run.json"
    );
    let run_ok_dir = root.join(".orbit/tasks/exec_task/runs/run_ok");
    let output_log = fs::read_to_string(run_ok_dir.join("output.log")).unwrap();
    assert!(output_log.contains("hello"));
    let run_ok_json: Value =
        serde_json::from_slice(&fs::read(run_ok_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(run_ok_json["exit_code"], 0);
    assert_eq!(run_ok_json["outcome"], "succeeded");
    assert!(run_ok_json["duration_ms"].is_number());
    assert!(
        run_ok_json["git_rev"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(run_ok_json["git_dirty"], false);

    let failed = orbit_root(
        area,
        &[
            "exec",
            "--task",
            "exec_task",
            "--run-id",
            "run_fail",
            "--",
            "sh",
            "-c",
            "echo failing; exit 7",
        ],
    );
    assert_exit(&failed, 7);
    let failed_json = stdout_json(&failed);
    assert_eq!(failed_json["exit_code"], 7);
    assert_eq!(failed_json["outcome"], "failed");
    let fail_dir = root.join(".orbit/tasks/exec_task/runs/run_fail");
    assert!(
        fs::read_to_string(fail_dir.join("output.log"))
            .unwrap()
            .contains("failing")
    );
    let fail_record: Value =
        serde_json::from_slice(&fs::read(fail_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(fail_record["exit_code"], 7);
    assert_eq!(fail_record["outcome"], "failed");
    assert!(fail_record["duration_ms"].is_number());

    let timed_out = orbit_root(
        area,
        &[
            "exec",
            "--task",
            "exec_task",
            "--run-id",
            "run_timeout",
            "--timeout-secs",
            "1",
            "--",
            "sleep",
            "5",
        ],
    );
    assert_exit(&timed_out, 124);
    let timeout_json = stdout_json(&timed_out);
    assert_eq!(timeout_json["exit_code"], 124);
    assert_eq!(timeout_json["outcome"], "timed_out");
    assert!(
        timeout_json["duration_ms"].as_u64().unwrap_or(0) >= 900,
        "timeout run should take ~1s"
    );
    let timeout_dir = root.join(".orbit/tasks/exec_task/runs/run_timeout");
    assert!(timeout_dir.join("output.log").is_file());
    let timeout_record: Value =
        serde_json::from_slice(&fs::read(timeout_dir.join("run.json")).unwrap()).unwrap();
    assert_eq!(timeout_record["exit_code"], 124);
    assert_eq!(timeout_record["outcome"], "timed_out");
    assert!(
        timeout_record["git_rev"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(timeout_record["git_dirty"], false);
}

#[test]
fn scenario_05_worktree_add_list_canonical_root_and_remove() {
    let area = &TempArea::new("worktree");
    let root = area.root();
    init_git_repo(root);
    write_file(root, "README.md", "worktree fixture\n");
    commit_all(root, "worktree fixture baseline");
    let linked = area.base().join("linked_wt");
    let linked_arg = linked.to_string_lossy().into_owned();

    let added = success_json(&orbit_root(
        area,
        &["worktree", "add", &linked_arg, "--branch", "wt_branch"],
    ));
    assert_eq!(added["action"], "add");
    assert_eq!(added["branch"], "wt_branch");
    assert_eq!(
        added["canonical_root"].as_str(),
        Some(root.to_string_lossy().as_ref())
    );
    assert!(linked.is_dir());
    assert_eq!(
        added["path"].as_str(),
        Some(
            fs::canonicalize(&linked)
                .unwrap()
                .to_string_lossy()
                .as_ref()
        )
    );

    let listed = success_json(&orbit_root(area, &["worktree", "list", "--format", "json"]));
    let entries = listed.as_array().expect("worktree entries");
    let linked_canon = fs::canonicalize(&linked).unwrap();
    let linked_entry = entries
        .iter()
        .find(|e| Path::new(e["path"].as_str().unwrap_or_default()) == linked_canon.as_path())
        .expect("linked worktree entry");
    assert_eq!(linked_entry["branch"], "wt_branch");
    assert!(
        entries
            .iter()
            .any(|e| { Path::new(e["path"].as_str().unwrap_or_default()) == root })
    );

    let from_linked = success_json(&orbit(
        area,
        None,
        Some(&linked),
        &["status", "--all", "--format", "json"],
    ));
    assert_eq!(
        from_linked["root"].as_str(),
        Some(root.to_string_lossy().as_ref()),
        "linked worktree must resolve the canonical root"
    );

    let removed = success_json(&orbit_root(area, &["worktree", "remove", &linked_arg]));
    assert_eq!(removed["action"], "remove");
    assert!(removed["canonical_root"].as_str() == Some(root.to_string_lossy().as_ref()));
    assert!(!linked.exists());
    let listed_after = success_json(&orbit_root(area, &["worktree", "list", "--format", "json"]));
    assert!(
        listed_after.as_array().unwrap().iter().all(|e| {
            Path::new(e["path"].as_str().unwrap_or_default()) != linked_canon.as_path()
        })
    );
}

#[test]
fn scenario_06_doctor_clean_then_torn_tail_and_stale_claim_readonly() {
    let area = &TempArea::new("doctor");
    let root = area.root();
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "doc_task",
            "--goal",
            "Doctor E2E",
            "--by",
            "planner/p1",
        ],
    ));

    let clean = success_json(&orbit_root(area, &["doctor", "--format", "json"]));
    assert_eq!(clean["ok"], true);
    assert_eq!(clean["storage_mode"], "v5");
    assert_eq!(clean["v5_tasks_checked"], 1);
    assert_eq!(clean["v4_tasks_checked"], 0);
    assert!(clean["torn_jsonl_files"].as_array().unwrap().is_empty());
    assert!(clean["stale_claims"].as_array().unwrap().is_empty());
    assert!(clean["broken_links"].as_array().unwrap().is_empty());
    assert!(clean["issues"].as_array().unwrap().is_empty());
    assert!(clean["warnings"].as_array().unwrap().is_empty());
    assert_eq!(clean["index_cache_exists"], false);

    let events_path = root.join(".orbit/tasks/doc_task/events.jsonl");
    let mut torn = fs::read(&events_path).unwrap();
    torn.extend_from_slice(b"{\"id\":\"torn_partial_tail\"");
    fs::write(&events_path, &torn).unwrap();
    let torn_bytes = fs::read(&events_path).unwrap();
    let claim = success_json(&orbit_root(
        area,
        &[
            "claim",
            "--task",
            "doc_task",
            "--session",
            "executor/pi-1",
            "--resource",
            "host/worker_doc/device/0",
            "--job",
            "stale doctor claim",
            "--pid",
            "4294967295",
        ],
    ));
    let claim_id = claim["claim_id"].as_str().expect("claim id").to_string();
    assert_eq!(claim["liveness"], "exited");
    let claims_bytes = fs::read(root.join(".orbit/shared/claims.json")).unwrap();
    let state_bytes = fs::read(root.join(".orbit/tasks/doc_task/state.json")).unwrap();

    let doctor = orbit_root(area, &["doctor", "--format", "json"]);
    assert_exit(&doctor, 1);
    let report = stdout_json(&doctor);
    assert_eq!(report["ok"], false);
    assert_eq!(report["storage_mode"], "v5");
    assert_eq!(report["v5_tasks_checked"], 1);
    assert_eq!(
        report["torn_jsonl_files"],
        json!([".orbit/tasks/doc_task/events.jsonl"])
    );
    let stale_claims = report["stale_claims"].as_array().expect("stale claims");
    assert_eq!(stale_claims.len(), 1);
    assert!(
        stale_claims[0]
            .as_str()
            .unwrap_or_default()
            .contains(&claim_id)
    );
    assert!(report["issues"].as_array().unwrap().iter().any(|i| {
        i.as_str()
            .unwrap_or_default()
            .contains("torn or invalid JSONL tail")
    }));
    assert!(
        report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap_or_default().contains("stale claim"))
    );

    assert_eq!(
        fs::read(&events_path).unwrap(),
        torn_bytes,
        "doctor must not repair or mutate torn events.jsonl"
    );
    assert_eq!(
        fs::read(root.join(".orbit/shared/claims.json")).unwrap(),
        claims_bytes
    );
    assert_eq!(
        fs::read(root.join(".orbit/tasks/doc_task/state.json")).unwrap(),
        state_bytes
    );
    assert!(find_sqlite_files(&root.join(".orbit")).is_empty());
}

#[test]
fn scenario_06b_doctor_checks_readme_and_plan_path_links() {
    let area = &TempArea::new("doctor-links");
    let root = area.root();
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "doc_links",
            "--goal",
            "Doctor link checks",
            "--by",
            "planner/p1",
        ],
    ));

    let records = root.join(".orbit/tasks/doc_links/records.md");
    assert!(records.is_file(), "init-task must scaffold records.md");
    let body = fs::read_to_string(&records).unwrap();
    assert!(body.contains("# Task: doc_links"));
    for heading in ["## Purpose", "## Stages", "## Validation"] {
        assert!(body.contains(heading), "records.md missing {heading}");
    }

    let clean = success_json(&orbit_root(area, &["doctor", "--format", "json"]));
    assert_eq!(clean["ok"], true);
    assert!(clean["broken_links"].as_array().unwrap().is_empty());

    fs::remove_file(&records).unwrap();
    let missing_readme = orbit_root(area, &["doctor", "--format", "json"]);
    assert_exit(&missing_readme, 1);
    let report = stdout_json(&missing_readme);
    assert_eq!(report["ok"], false);
    assert!(report["broken_links"].as_array().unwrap().iter().any(|l| {
        l.as_str()
            .unwrap_or_default()
            .contains(".orbit/tasks/doc_links/records.md")
    }));
    assert!(report["issues"].as_array().unwrap().iter().any(|i| {
        let text = i.as_str().unwrap_or_default();
        text.contains("broken link") && text.contains(".orbit/tasks/doc_links/records.md")
    }));

    fs::write(&records, "# Task: doc_links\n").unwrap();
    let state_path = root.join(".orbit/tasks/doc_links/state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    state["plan_path"] = json!(".orbit/tasks/doc_links/stages/02_missing.md");
    fs::write(&state_path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    let missing_plan = orbit_root(area, &["doctor", "--format", "json"]);
    assert_exit(&missing_plan, 1);
    let report = stdout_json(&missing_plan);
    assert_eq!(report["ok"], false);
    assert!(report["broken_links"].as_array().unwrap().iter().any(|l| {
        l.as_str()
            .unwrap_or_default()
            .contains(".orbit/tasks/doc_links/stages/02_missing.md")
    }));
}

#[test]
fn scenario_07_index_rebuild_search_and_corruption_recovery() {
    let area = &TempArea::new("index");
    let root = area.root();
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "auth_fix",
            "--goal",
            "Implement OAuth state token",
            "--by",
            "planner/p1",
        ],
    ));
    success_json(&orbit_root(
        area,
        &[
            "slice",
            "upsert",
            "--task",
            "auth_fix",
            "--slice",
            "oauth_slice",
            "--by",
            "planner/p1",
            "--title",
            "OAuth State",
        ],
    ));
    success_json(&orbit_root(
        area,
        &[
            "decide",
            "--task",
            "auth_fix",
            "--by",
            "planner/p1",
            "--msg",
            "OAuth decision token",
        ],
    ));

    let db_path = area.cache().join("index.sqlite");
    let rebuilt = success_json(&orbit_root(area, &["index", "rebuild"]));
    assert_eq!(
        rebuilt["db_path"].as_str(),
        Some(db_path.to_string_lossy().as_ref())
    );
    assert_eq!(
        rebuilt["repo_root"].as_str(),
        Some(root.to_string_lossy().as_ref())
    );
    assert_eq!(rebuilt["tasks_indexed"], 1);
    assert_eq!(rebuilt["slices_indexed"], 1);
    assert!(rebuilt["events_indexed"].as_u64().unwrap_or(0) >= 3);
    assert_eq!(rebuilt["claims_indexed"], 0);
    assert_eq!(rebuilt["recovered_from_corruption"], false);
    assert!(db_path.is_file());
    assert!(find_sqlite_files(&root.join(".orbit")).is_empty());

    let hits = success_json(&orbit_root(
        area,
        &["index", "search", "oauth", "--format", "json"],
    ));
    let hits_arr = hits.as_array().expect("search hits");
    assert!(
        hits_arr
            .iter()
            .any(|h| h["kind"] == "task" && h["task_id"] == "auth_fix")
    );
    assert!(hits_arr.iter().any(|h| h["kind"] == "slice"
        && h["task_id"] == "auth_fix"
        && h["item_id"] == "oauth_slice"));
    assert!(
        hits_arr
            .iter()
            .any(|h| h["kind"] == "event" && h["task_id"] == "auth_fix")
    );

    let status = success_json(&orbit_root(area, &["index", "status", "--format", "json"]));
    assert_eq!(status["tasks_indexed"], 1);
    assert_eq!(status["slices_indexed"], 1);
    assert!(status["events_indexed"].as_u64().unwrap_or(0) >= 3);
    assert!(status["last_rebuilt_at"].as_str().is_some());
    assert!(status["db_bytes"].as_u64().unwrap_or(0) > 0);
    assert_eq!(status["recovered_from_corruption"], false);

    fs::write(&db_path, b"corrupt sqlite bytes not valid database").unwrap();
    let recovered_search = success_json(&orbit_root(
        area,
        &["index", "search", "oauth", "--format", "json"],
    ));
    assert!(
        recovered_search
            .as_array()
            .expect("recovered search hits")
            .iter()
            .any(|h| h["task_id"] == "auth_fix")
    );

    fs::write(&db_path, b"corrupt sqlite bytes again").unwrap();
    let recovered_rebuild = success_json(&orbit_root(area, &["index", "rebuild"]));
    assert_eq!(recovered_rebuild["recovered_from_corruption"], true);
    assert_eq!(recovered_rebuild["tasks_indexed"], 1);
    assert_eq!(recovered_rebuild["slices_indexed"], 1);
    assert!(recovered_rebuild["events_indexed"].as_u64().unwrap_or(0) >= 3);
    let final_hits = success_json(&orbit_root(
        area,
        &["index", "search", "oauth", "--format", "json"],
    ));
    assert!(!final_hits.as_array().expect("final search hits").is_empty());
    let shortcut_hits = success_json(&orbit_root(area, &["search", "oauth", "--format", "json"]));
    assert_eq!(shortcut_hits, final_hits);
    assert!(find_sqlite_files(&root.join(".orbit")).is_empty());
    assert!(db_path.is_file());
}
