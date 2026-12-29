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
    assert!(
        clean.get("index_cache_exists").is_none(),
        "doctor report must no longer expose index_cache_exists: {clean}"
    );
    assert!(
        clean.get("index_cache_path").is_none(),
        "doctor report must no longer expose index_cache_path: {clean}"
    );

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
fn scenario_07_direct_search_schema_ordering_and_deprecation() {
    let area = &TempArea::new("search");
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
    // Closed/done tasks must still be searchable (direct scan uses list_tasks(true)).
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "zeta_closed",
            "--goal",
            "Zeta OAuth closed task",
            "--by",
            "planner/p1",
        ],
    ));
    success_json(&orbit_root(
        area,
        &[
            "set-state",
            "--task",
            "zeta_closed",
            "--by",
            "planner/p1",
            "--state",
            "done",
        ],
    ));

    let search_out = orbit_root(area, &["search", "oauth", "--format", "json"]);
    assert_exit(&search_out, 0);
    let search_err = String::from_utf8_lossy(&search_out.stderr);
    assert!(
        !search_err.contains("deprecated"),
        "plain `orbit search` must not print deprecation notices: {search_err}"
    );
    let hits = stdout_json(&search_out);
    let arr = hits.as_array().expect("search hits");

    // Exact JSON schema: five string fields, nothing more, nothing less.
    for hit in arr {
        let obj = hit.as_object().expect("hit object");
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["item_id", "kind", "snippet", "task_id", "ts"]);
        for key in keys {
            assert!(obj[key].is_string(), "field {key} must be a string: {hit}");
        }
        assert!(!obj["ts"].as_str().unwrap_or_default().is_empty());
    }

    // Ordering: all tasks (task_id ASC), then slices, then events.
    let kind_rank = |keyword: &str| match keyword {
        "task" => 0,
        "slice" => 1,
        "event" => 2,
        other => panic!("unexpected hit kind {other}"),
    };
    let ranks: Vec<u8> = arr
        .iter()
        .map(|h| kind_rank(h["kind"].as_str().unwrap()))
        .collect();
    let mut sorted_ranks = ranks.clone();
    sorted_ranks.sort_unstable();
    assert_eq!(ranks, sorted_ranks, "hits must be ordered task→slice→event");

    let task_hits: Vec<&Value> = arr.iter().filter(|h| h["kind"] == "task").collect();
    let task_ids: Vec<&str> = task_hits
        .iter()
        .map(|h| h["task_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        task_ids,
        ["auth_fix", "zeta_closed"],
        "task hits must include active + closed tasks sorted by task_id ASC"
    );
    assert_eq!(task_hits[0]["item_id"], "auth_fix");
    assert!(
        task_hits[0]["snippet"]
            .as_str()
            .unwrap()
            .starts_with("Implement OAuth state token (next: ")
    );

    assert!(
        arr.iter().any(|h| h["kind"] == "slice"
            && h["task_id"] == "auth_fix"
            && h["item_id"] == "oauth_slice"
            && h["snippet"] == "OAuth State"),
        "slice hit must preserve schema/snippet: {hits}"
    );
    let decision_hit = arr
        .iter()
        .find(|h| h["kind"] == "event" && h["snippet"] == "planner/p1: OAuth decision token")
        .unwrap_or_else(|| panic!("missing event hit for decision payload msg: {hits}"));
    assert_eq!(decision_hit["task_id"], "auth_fix");
    assert!(
        decision_hit["item_id"]
            .as_str()
            .unwrap_or_default()
            .starts_with("ev_")
    );

    // limit clamps to a positive cap and truncates predictably.
    let limited = success_json(&orbit_root(
        area,
        &["search", "oauth", "--limit", "1", "--format", "json"],
    ));
    assert_eq!(limited.as_array().unwrap().len(), 1);
    assert_eq!(limited[0]["kind"], "task");
    assert_eq!(limited[0]["task_id"], "auth_fix");

    // Empty/whitespace-only query is rejected.
    let empty = orbit_root(area, &["search", "   ", "--format", "json"]);
    assert!(!empty.status.success(), "empty query must fail");
    let empty_err = String::from_utf8_lossy(&empty.stderr);
    assert!(
        empty_err.contains("search query cannot be empty"),
        "unexpected empty-query stderr: {empty_err}"
    );

    // Deprecated `orbit index search`: stderr notice must never corrupt stdout JSON.
    let legacy = orbit_root(area, &["index", "search", "oauth", "--format", "json"]);
    assert_exit(&legacy, 0);
    let legacy_err = String::from_utf8_lossy(&legacy.stderr);
    assert!(
        legacy_err.contains("`orbit index` is deprecated"),
        "expected deprecation notice on stderr: {legacy_err}"
    );
    assert_eq!(
        stdout_json(&legacy),
        hits,
        "`orbit index search` stdout JSON must match `orbit search` exactly"
    );

    // Deprecated `orbit index status` / `rebuild`: structured report + stderr notice.
    let status = orbit_root(area, &["index", "status", "--format", "json"]);
    assert_exit(&status, 0);
    assert!(String::from_utf8_lossy(&status.stderr).contains("deprecated"));
    let status_json = stdout_json(&status);
    assert_eq!(status_json["deprecated"], true);
    assert_eq!(status_json["index"], "removed");
    assert_eq!(status_json["mode"], "direct_scan");
    assert_eq!(status_json["tasks_scanned"], 2);
    assert_eq!(status_json["slices_scanned"], 1);
    assert!(status_json["events_scanned"].as_u64().unwrap_or(0) >= 4);
    assert!(status_json["legacy_db_path"].as_str().is_some());

    let status_text = orbit_root(area, &["index", "status", "--format", "text"]);
    assert_exit(&status_text, 0);
    assert!(String::from_utf8_lossy(&status_text.stderr).contains("deprecated"));
    let status_text_out = String::from_utf8_lossy(&status_text.stdout);
    assert!(
        status_text_out.contains("SQLite cache removed")
            && status_text_out.contains("scans .orbit/ directly"),
        "unexpected text status output: {status_text_out}"
    );

    let rebuild = orbit_root(area, &["index", "rebuild"]);
    assert_exit(&rebuild, 0);
    assert!(String::from_utf8_lossy(&rebuild.stderr).contains("deprecated"));
    let rebuild_json = stdout_json(&rebuild);
    assert_eq!(rebuild_json["index"], "removed");
    assert_eq!(rebuild_json["mode"], "direct_scan");

    // Direct scan never creates a SQLite cache inside the repo or the cache dir.
    assert!(find_sqlite_files(&root.join(".orbit")).is_empty());
    assert!(!area.cache().join("index.sqlite").exists());
}

#[test]
fn scenario_12_worktree_relative_path_resolves_against_canonical_root() {
    let area = &TempArea::new("wt_rel_path");
    let root = area.root();
    init_git_repo(root);
    write_file(root, "README.md", "rel worktree baseline\n");
    commit_all(root, "rel worktree baseline");

    let elsewhere = area.base().join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("create elsewhere cwd");

    // Case 1: relative worktree path when no same-named dir exists in process cwd.
    let added1 = success_json(&orbit(
        area,
        Some(root),
        Some(&elsewhere),
        &[
            "worktree",
            "add",
            "rel-wt",
            "--branch",
            "test/rel1",
            "--from",
            "HEAD",
        ],
    ));
    let expected1 = fs::canonicalize(root.join("rel-wt")).expect("canonical rel-wt");
    assert_eq!(
        added1["path"].as_str(),
        Some(expected1.to_string_lossy().as_ref()),
        "worktree add must report canonical path under root, not relative path: {added1}"
    );

    // Case 2: a same-named directory ALREADY exists in process cwd (`elsewhere/rel-wt2`).
    let decoy = elsewhere.join("rel-wt2");
    fs::create_dir_all(&decoy).expect("create decoy dir in cwd");
    let added2 = success_json(&orbit(
        area,
        Some(root),
        Some(&elsewhere),
        &[
            "worktree",
            "add",
            "rel-wt2",
            "--branch",
            "test/rel2",
            "--from",
            "HEAD",
        ],
    ));
    let expected2 = fs::canonicalize(root.join("rel-wt2")).expect("canonical rel-wt2");
    let decoy_canon = fs::canonicalize(&decoy).expect("canonical decoy");
    assert_ne!(expected2, decoy_canon);
    assert_eq!(
        added2["path"].as_str(),
        Some(expected2.to_string_lossy().as_ref()),
        "worktree add must NOT report unrelated same-named dir from process cwd: {added2}"
    );

    // Removing by relative path from `elsewhere/` also resolves against canonical root.
    let removed1 = success_json(&orbit(
        area,
        Some(root),
        Some(&elsewhere),
        &["worktree", "remove", "rel-wt"],
    ));
    assert_eq!(
        removed1["path"].as_str(),
        Some(expected1.to_string_lossy().as_ref()),
        "worktree remove must report canonical path under root: {removed1}"
    );
    assert!(!root.join("rel-wt").exists());
    assert!(
        decoy.is_dir(),
        "decoy directory in cwd must remain untouched"
    );
}

#[test]
fn scenario_13_exec_uses_task_workspace_and_fails_closed_when_missing() {
    let area = &TempArea::new("exec_workspace");
    let root = area.root();
    init_git_repo(root);
    write_file(root, ".gitignore", "/.orbit/\n/ORBIT.md\n");
    write_file(root, "tracked.txt", "main content\n");
    commit_all(root, "main baseline");

    let main_rev = String::from_utf8_lossy(
        &Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .expect("git rev-parse main")
            .stdout,
    )
    .trim()
    .to_string();

    // Create a linked worktree with its OWN commit and an uncommitted dirty file.
    let wt_dir = area.base().join("task_wt");
    let wt_arg = wt_dir.to_string_lossy().into_owned();
    success_json(&orbit_root(
        area,
        &["worktree", "add", &wt_arg, "--branch", "task/exec_ws"],
    ));
    let wt_canon = fs::canonicalize(&wt_dir).expect("canonical wt_dir");
    write_file(&wt_canon, "tracked.txt", "worktree commit content\n");
    commit_all(&wt_canon, "worktree-only commit");
    let wt_rev = String::from_utf8_lossy(
        &Command::new("git")
            .arg("-C")
            .arg(&wt_canon)
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .expect("git rev-parse wt")
            .stdout,
    )
    .trim()
    .to_string();
    assert_ne!(main_rev, wt_rev, "worktree HEAD must differ from main HEAD");
    // Dirty ONLY the worktree (main stays clean).
    write_file(&wt_canon, "uncommitted.txt", "dirty in wt\n");

    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "wt_exec_task",
            "--goal",
            "Run exec in worktree",
            "--by",
            "planner/p1",
            "--workspace",
            &wt_canon.to_string_lossy(),
        ],
    ));

    let ok = orbit_root(
        area,
        &[
            "exec",
            "--task",
            "wt_exec_task",
            "--run-id",
            "run_wt",
            "--",
            "pwd",
            "-P",
        ],
    );
    assert_exit(&ok, 0);
    let ok_json = stdout_json(&ok);
    assert_eq!(
        ok_json["git_rev"].as_str(),
        Some(wt_rev.as_str()),
        "exec must probe git_rev from task workspace, not main: {ok_json}"
    );
    assert_eq!(
        ok_json["git_dirty"], true,
        "exec must probe git_dirty from task workspace (dirty), not main (clean): {ok_json}"
    );
    // Logs & run.json still live under canonical root/.orbit/tasks/<task_id>/runs/<run_id>/
    let log_path = root.join(".orbit/tasks/wt_exec_task/runs/run_wt/output.log");
    let log_text = fs::read_to_string(&log_path).expect("read output.log");
    assert_eq!(
        log_text.trim(),
        wt_canon.to_string_lossy().as_ref(),
        "exec command must run with current_dir = task workspace"
    );

    // Negative case: task with missing explicit workspace must fail closed (never silently run in main).
    let missing_ws = area.base().join("does_not_exist_wt");
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "missing_ws_task",
            "--goal",
            "Missing workspace fails closed",
            "--by",
            "planner/p1",
            "--workspace",
            &missing_ws.to_string_lossy(),
        ],
    ));
    let failed = orbit_root(
        area,
        &[
            "exec",
            "--task",
            "missing_ws_task",
            "--run-id",
            "run_missing",
            "--",
            "echo",
            "should_not_run",
        ],
    );
    assert!(
        !failed.status.success(),
        "exec must fail closed when explicit task workspace is missing; stdout={}, stderr={}",
        String::from_utf8_lossy(&failed.stdout),
        String::from_utf8_lossy(&failed.stderr)
    );
    assert!(
        !root
            .join(".orbit/tasks/missing_ws_task/runs/run_missing/output.log")
            .exists(),
        "must not execute command or write run log when workspace is missing"
    );
}

#[test]
fn scenario_14_worktree_task_binding_router_sync_ownership_and_safe_remove() {
    let area = &TempArea::new("wt_task_bind");
    let root = area.root();
    init_git_repo(root);
    write_file(root, ".gitignore", "/.orbit/\n/ORBIT.md\n");
    write_file(root, "README.md", "baseline\n");
    commit_all(root, "baseline");

    // Untracked Orbit router files in main checkout should sync into linked worktrees.
    write_file(
        root,
        "AGENTS.md",
        "<!-- orbit:router:start -->\n# Task-local collaboration\n<!-- orbit:router:end -->\n",
    );
    write_file(
        root,
        ".claude/rules/orbit.md",
        "<!-- orbit:router:start -->\n# Orbit rules\n<!-- orbit:router:end -->\n",
    );

    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "wt_bound_task",
            "--goal",
            "Bind worktree to task",
            "--by",
            "planner/p1",
        ],
    ));

    let wt_dir = area.base().join("wt_bound");
    let wt_arg = wt_dir.to_string_lossy().into_owned();
    let added = success_json(&orbit_root(
        area,
        &[
            "worktree",
            "add",
            &wt_arg,
            "--branch",
            "task/wt_bound_task",
            "--task",
            "wt_bound_task",
            "--by",
            "planner/p1",
        ],
    ));
    let wt_canon = fs::canonicalize(&wt_dir).expect("canonical wt_dir");
    assert_eq!(added["task_id"], "wt_bound_task");
    assert_eq!(
        added["path"].as_str(),
        Some(wt_canon.to_string_lossy().as_ref())
    );
    // Untracked router files synced cleanly into linked worktree
    assert!(
        wt_canon.join("AGENTS.md").is_file(),
        "untracked AGENTS.md must be synced into new worktree"
    );
    assert!(
        wt_canon.join(".claude/rules/orbit.md").is_file(),
        "untracked .claude/rules/orbit.md must be synced into new worktree"
    );
    let synced = added["synced_router_files"]
        .as_array()
        .expect("synced_router_files array");
    assert!(synced.iter().any(|v| v == "AGENTS.md"));
    assert!(synced.iter().any(|v| v == ".claude/rules/orbit.md"));

    // Task state.workspace is updated atomically to canonical worktree path
    let task_status = success_json(&orbit_root(
        area,
        &["status", "--task", "wt_bound_task", "--format", "json"],
    ));
    assert_eq!(
        task_status["workspace"].as_str(),
        Some(wt_canon.to_string_lossy().as_ref())
    );

    // Bind a live seat in this worktree and verify `worktree list` shows both task & seat ownership
    let live_pid = std::process::id().to_string();
    success_json(&orbit_root(
        area,
        &[
            "bind",
            "--task",
            "wt_bound_task",
            "--role",
            "executor",
            "--session",
            "executor/wt1",
            "--transport",
            "tmux_pane",
            "--handle",
            "%99",
            "--pid",
            &live_pid,
            "--cwd",
            &wt_canon.to_string_lossy(),
        ],
    ));
    let listed = success_json(&orbit_root(area, &["worktree", "list", "--format", "json"]));
    let entry = listed
        .as_array()
        .expect("entries")
        .iter()
        .find(|e| Path::new(e["path"].as_str().unwrap_or_default()) == wt_canon.as_path())
        .expect("wt_bound entry");
    assert!(
        entry["tasks"]
            .as_array()
            .is_some_and(|t| t.iter().any(|v| v == "wt_bound_task")),
        "worktree list must report owning task: {entry}"
    );
    assert!(
        entry["seats"].as_array().is_some_and(|s| s
            .iter()
            .any(|v| v.as_str().unwrap_or("").contains("wt_bound_task/executor"))),
        "worktree list must report bound seat: {entry}"
    );

    // Safe remove guard 1: refuses removal while active task & live seat reference worktree
    let blocked_remove = orbit_root(area, &["worktree", "remove", &wt_arg]);
    assert_exit(&blocked_remove, 3);
    let err_stderr = String::from_utf8_lossy(&blocked_remove.stderr);
    assert!(
        err_stderr.contains("wt_bound_task"),
        "remove refusal should name active task/seat: {err_stderr}"
    );
    assert!(
        wt_canon.is_dir(),
        "worktree must not be removed when guarded"
    );
    assert!(
        wt_canon.join("AGENTS.md").is_file() && wt_canon.join(".claude/rules/orbit.md").is_file(),
        "refused worktree remove must NOT delete synced router files from active worktree"
    );

    // Acquire an active claim on wt_bound_task, close task & unbind seat, and confirm active claim STILL guards removal
    let claim = success_json(&orbit_root(
        area,
        &[
            "claim",
            "--task",
            "wt_bound_task",
            "--session",
            "executor/wt1",
            "--resource",
            &format!("worktree:{}", wt_canon.display()),
            "--pid",
            &live_pid,
            "--ttl",
            "3600",
        ],
    ));
    let claim_id = claim["claim_id"].as_str().expect("claim_id").to_string();
    success_json(&orbit_root(
        area,
        &[
            "unbind",
            "--task",
            "wt_bound_task",
            "--role",
            "executor",
            "--session",
            "executor/wt1",
        ],
    ));
    success_json(&orbit_root(
        area,
        &[
            "set-state",
            "--task",
            "wt_bound_task",
            "--by",
            "planner/p1",
            "--state",
            "done",
            "--msg",
            "finished",
        ],
    ));
    let blocked_by_claim = orbit_root(area, &["worktree", "remove", &wt_arg]);
    assert_exit(&blocked_by_claim, 3);
    assert!(
        wt_canon.is_dir(),
        "active claim must still block worktree remove"
    );

    // Release claim -> clean remove succeeds!
    success_json(&orbit_root(
        area,
        &[
            "release",
            "--task",
            "wt_bound_task",
            "--session",
            "executor/wt1",
            "--claim",
            &claim_id,
        ],
    ));
    let removed = success_json(&orbit_root(area, &["worktree", "remove", &wt_arg]));
    assert_eq!(removed["action"], "remove");
    assert!(!wt_canon.exists());
}

#[test]
fn scenario_15_init_task_worktree_write_scope_and_collision_warnings() {
    let area = &TempArea::new("init_wt_scope");
    let root = area.root();
    init_git_repo(root);
    write_file(root, ".gitignore", "/.orbit/\n/ORBIT.md\n");
    write_file(root, "README.md", "baseline\n");
    commit_all(root, "baseline");
    write_file(
        root,
        "AGENTS.md",
        "<!-- orbit:router:start -->\n# Router\n<!-- orbit:router:end -->\n",
    );

    // 1. First task in default checkout with write_scope
    let t1 = success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "task_alpha",
            "--goal",
            "Alpha work",
            "--by",
            "planner/p1",
            "--write-scope",
            "crates/orbitd/**",
        ],
    ));
    assert_eq!(t1["write_scope"], "crates/orbitd/**");

    // 2. Second task sharing same default checkout AND overlapping write_scope -> emits warnings on stderr
    let t2_out = orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "task_beta",
            "--goal",
            "Beta work",
            "--by",
            "planner/p1",
            "--write-scope",
            "crates/orbitd/src/lanes.rs",
        ],
    );
    assert_exit(&t2_out, 0);
    let t2_stderr = String::from_utf8_lossy(&t2_out.stderr);
    assert!(
        t2_stderr.contains("task_alpha") && t2_stderr.contains("--worktree"),
        "expected occupied-checkout warning mentioning task_alpha and --worktree: {t2_stderr}"
    );
    assert!(
        t2_stderr.contains("write_scope") && t2_stderr.contains("task_alpha"),
        "expected overlapping write_scope warning: {t2_stderr}"
    );

    // 3. Third task created with `--worktree` + disjoint `--write-scope` -> creates worktree, sets workspace, zero collision warnings
    let wt_gamma = area.base().join("wt_gamma");
    let wt_gamma_arg = wt_gamma.to_string_lossy().into_owned();
    let t3_out = orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "task_gamma",
            "--goal",
            "Gamma isolated work",
            "--by",
            "planner/p1",
            "--worktree",
            &wt_gamma_arg,
            "--write-scope",
            "crates/orbit-tui/**",
        ],
    );
    assert_exit(&t3_out, 0);
    let t3_json = stdout_json(&t3_out);
    let wt_gamma_canon = fs::canonicalize(&wt_gamma).expect("canonical wt_gamma");
    assert_eq!(
        t3_json["workspace"].as_str(),
        Some(wt_gamma_canon.to_string_lossy().as_ref())
    );
    assert_eq!(t3_json["write_scope"], "crates/orbit-tui/**");
    assert!(wt_gamma_canon.join("AGENTS.md").is_file());
    let t3_stderr = String::from_utf8_lossy(&t3_out.stderr);
    assert!(
        !t3_stderr.contains("WARN:"),
        "isolated worktree with disjoint write_scope must emit no collision warning: {t3_stderr}"
    );
}

#[test]
fn scenario_16_bind_honors_task_workspace_warns_shared_cwd_and_unverifiable_probe() {
    let area = &TempArea::new("bind_ws_enforce");
    let root = area.root();
    init_git_repo(root);
    write_file(root, ".gitignore", "/.orbit/\n/ORBIT.md\n");
    write_file(root, "README.md", "baseline\n");
    commit_all(root, "baseline");

    let wt_dir = area.base().join("wt_task_a");
    let wt_arg = wt_dir.to_string_lossy().into_owned();
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "task_a",
            "--goal",
            "Task A in worktree",
            "--by",
            "planner/p1",
            "--worktree",
            &wt_arg,
        ],
    ));
    let wt_canon = fs::canonicalize(&wt_dir).expect("canonical wt_dir");

    // 1. Running `orbit bind` from MAIN checkout (root) for task_a (whose state.workspace is wt_task_a)
    //    MUST bind seat cwd to wt_task_a AND warn about mismatch with current dir!
    let live_pid = std::process::id().to_string();
    let bind_a = orbit(
        area,
        Some(root),
        Some(root),
        &[
            "bind",
            "--task",
            "task_a",
            "--role",
            "executor",
            "--session",
            "executor/a",
            "--transport",
            "tmux_pane",
            "--handle",
            "%50",
            "--pid",
            &live_pid,
        ],
    );
    assert_exit(&bind_a, 0);
    let bind_a_json = stdout_json(&bind_a);
    assert_eq!(
        bind_a_json["cwd"].as_str(),
        Some(wt_canon.to_string_lossy().as_ref()),
        "bind must honor explicit task state.workspace even when invoked from main checkout: {bind_a_json}"
    );
    let bind_a_stderr = String::from_utf8_lossy(&bind_a.stderr);
    assert!(
        bind_a_stderr.contains("WARN:") && bind_a_stderr.contains("workspace"),
        "bind from mismatched directory must warn: {bind_a_stderr}"
    );

    // 2. Second active task binding a live seat onto the SAME cwd -> warns about shared cwd across active tasks
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "task_b",
            "--goal",
            "Task B colliding cwd",
            "--by",
            "planner/p1",
        ],
    ));
    let bind_b = orbit(
        area,
        Some(root),
        Some(root),
        &[
            "bind",
            "--task",
            "task_b",
            "--role",
            "executor",
            "--session",
            "executor/b",
            "--transport",
            "tmux_pane",
            "--handle",
            "%51",
            "--pid",
            &live_pid,
            "--cwd",
            &wt_canon.to_string_lossy(),
        ],
    );
    assert_exit(&bind_b, 0);
    let bind_b_stderr = String::from_utf8_lossy(&bind_b.stderr);
    assert!(
        bind_b_stderr.contains("WARN:") && bind_b_stderr.contains("task_a"),
        "bind onto cwd already held by live seat on task_a must warn: {bind_b_stderr}"
    );

    // 3. Local multiplexer bind whose metadata probe fails (no PID -> liveness=unverifiable) -> loud warning!
    let bind_unverifiable = orbit(
        area,
        Some(root),
        Some(root),
        &[
            "bind",
            "--task",
            "task_b",
            "--role",
            "planner",
            "--session",
            "planner/b-sandbox",
            "--transport",
            "rex_block",
            "--handle",
            "rex://block:00000000-0000-0000-0000-000000000000",
        ],
    );
    assert_exit(&bind_unverifiable, 0);
    let bind_u_json = stdout_json(&bind_unverifiable);
    assert_eq!(bind_u_json["liveness"], "unverifiable");
    let bind_u_stderr = String::from_utf8_lossy(&bind_unverifiable.stderr);
    assert!(
        bind_u_stderr.contains("WARN:") && bind_u_stderr.contains("unverifiable"),
        "sandboxed/unprobed local multiplexer bind must loudly warn about unverifiable liveness: {bind_u_stderr}"
    );
}

#[test]
fn scenario_17_doctor_detects_shared_checkout_missing_workspace_seat_mismatch_scope_overlap_and_unverifiable_seat()
 {
    let area = &TempArea::new("doctor_ws_health");
    let root = area.root();
    init_git_repo(root);
    write_file(root, ".gitignore", "/.orbit/\n/ORBIT.md\n");
    write_file(root, "README.md", "baseline\n");
    commit_all(root, "baseline");

    // 1. Two non-terminal tasks sharing the main checkout AND overlapping write_scope
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "doc_shared_a",
            "--goal",
            "Shared A",
            "--by",
            "planner/p1",
            "--write-scope",
            "crates/orbitd/**",
        ],
    ));
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "doc_shared_b",
            "--goal",
            "Shared B",
            "--by",
            "planner/p1",
            "--write-scope",
            "crates/orbitd/src/lanes.rs",
        ],
    ));

    // 2. Active task with a valid linked worktree, but seat bound with mismatched --cwd (main root)
    let wt_dir = area.base().join("doc_wt_c");
    let wt_arg = wt_dir.to_string_lossy().into_owned();
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "doc_wt_c",
            "--goal",
            "Isolated C",
            "--by",
            "planner/p1",
            "--worktree",
            &wt_arg,
        ],
    ));
    let live_pid = std::process::id().to_string();
    success_json(&orbit_root(
        area,
        &[
            "bind",
            "--task",
            "doc_wt_c",
            "--role",
            "executor",
            "--session",
            "executor/c",
            "--transport",
            "tmux_pane",
            "--handle",
            "%60",
            "--pid",
            &live_pid,
            "--cwd",
            &root.to_string_lossy(),
        ],
    ));

    // 3. Unverifiable seat on an always_on task (sandboxed rex_block without PID)
    success_json(&orbit_root(
        area,
        &[
            "bind",
            "--task",
            "doc_shared_a",
            "--role",
            "planner",
            "--session",
            "planner/a-sandbox",
            "--transport",
            "rex_block",
            "--handle",
            "rex://block:00000000-0000-0000-0000-000000000001",
        ],
    ));

    // First doctor run: no missing workspace yet -> ok=true, but warnings surface shared checkout,
    // overlapping write_scope, seat cwd mismatch, and unverifiable seat!
    let doc1 = orbit_root(area, &["doctor", "--format", "json"]);
    assert_exit(&doc1, 0);
    let doc1_json = stdout_json(&doc1);
    assert_eq!(
        doc1_json["ok"], true,
        "warnings alone keep ok=true: {doc1_json}"
    );
    let warnings: Vec<String> = doc1_json["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(
        warnings.iter().any(|w| w.contains("shared checkout")
            && w.contains("doc_shared_a")
            && w.contains("doc_shared_b")),
        "doctor must warn on shared checkout across active tasks: {warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.contains("write_scope")
            && w.contains("doc_shared_a")
            && w.contains("doc_shared_b")),
        "doctor must warn on overlapping write_scope: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("seat cwd mismatch") && w.contains("doc_wt_c")),
        "doctor must warn on seat cwd differing from task workspace: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("unverifiable seat") && w.contains("doc_shared_a")),
        "doctor must warn on unverifiable seat on always_on task: {warnings:?}"
    );

    // 4. Active task pointing at a missing workspace path -> doctor flags issue (ok=false, exit 1)
    let missing_wt = area.base().join("missing_wt_d");
    success_json(&orbit_root(
        area,
        &[
            "init-task",
            "--task",
            "doc_missing_d",
            "--goal",
            "Missing worktree",
            "--by",
            "planner/p1",
            "--workspace",
            &missing_wt.to_string_lossy(),
        ],
    ));
    let doc2 = orbit_root(area, &["doctor", "--format", "json"]);
    assert_exit(&doc2, 1);
    let doc2_json = stdout_json(&doc2);
    assert_eq!(doc2_json["ok"], false);
    let issues: Vec<String> = doc2_json["issues"]
        .as_array()
        .expect("issues array")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    assert!(
        issues
            .iter()
            .any(|i| i.contains("missing workspace") && i.contains("doc_missing_d")),
        "doctor must flag missing explicit workspace as an issue: {issues:?}"
    );
}
