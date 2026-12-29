#![cfg(unix)]

//! Stage 12 Slice 4A clean-machine E2E suite:
//! 1. `orbit install --global` (dry-run, guided interactive stdin picker, non-interactive,
//!    selected skills only, trust preservation, global router word budget, tmux popup).
//! 2. `orbit init` across 2 independent repos + linked git worktree + non-Git folder.
//! 3. `.orbit/settings.json` declarative skill overrides + `orbit init --vendor` standalone coord.py.
//! 4. Untrusted vs trusted repo gate after `orbit init`.
//! 5. `orbit update --dry-run/--apply` SHA256SUMS + CHANGELOG delta + tampered fail-closed.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::bundle::EMBEDDED_SKILLS;
use orbit_core::install::{RepoSettingsV5, resolve_effective_skills};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn orbit_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_orbit"))
}

struct TempArea {
    base: PathBuf,
    home: PathBuf,
    config_dir: PathBuf,
    trust_file: PathBuf,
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
            "orbit-slice4a-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&base).expect("create temp base");
        let base = fs::canonicalize(&base).expect("canonical temp base");
        let home = base.join("home");
        fs::create_dir_all(&home).expect("create isolated home");
        let config_dir = home.join(".config/orbit");
        let trust_file = config_dir.join("trust.json");
        let cache = base.join("cache");
        Self {
            base,
            home,
            config_dir,
            trust_file,
            cache,
        }
    }
}

impl Drop for TempArea {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn apply_isolation(cmd: &mut Command, area: &TempArea) {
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
}

fn orbit_in(area: &TempArea, cwd: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(orbit_bin());
    cmd.current_dir(cwd).args(args);
    apply_isolation(&mut cmd, area);
    cmd.output().expect("run orbit CLI")
}

fn orbit_root(area: &TempArea, root: &Path, args: &[&str]) -> Output {
    let mut full = vec!["--root"];
    let root_str = root.to_string_lossy();
    full.push(&root_str);
    full.extend_from_slice(args);
    orbit_in(area, &area.home, &full)
}

fn orbit_stdin(area: &TempArea, cwd: &Path, args: &[&str], input: &str) -> Output {
    let mut cmd = Command::new(orbit_bin());
    cmd.current_dir(cwd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_isolation(&mut cmd, area);
    let mut child = cmd.spawn().expect("spawn orbit CLI with stdin");
    let mut stdin = child.stdin.take().expect("child stdin");
    stdin
        .write_all(input.as_bytes())
        .expect("write guided stdin");
    drop(stdin);
    child.wait_with_output().expect("wait orbit CLI with stdin")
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

fn write_json(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create json parent");
    }
    fs::write(
        path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(value).expect("serialize JSON")
        ),
    )
    .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

fn marked_block<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let start_idx = text
        .find(start)
        .unwrap_or_else(|| panic!("missing marker {start:?} in:\n{text}"))
        + start.len();
    let end_rel = text[start_idx..]
        .find(end)
        .unwrap_or_else(|| panic!("missing marker {end:?} after {start:?} in:\n{text}"));
    text[start_idx..start_idx + end_rel].trim()
}

fn git(dir: &Path, args: &[&str]) -> Output {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed in {}\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn init_git_repo(dir: &Path) {
    fs::create_dir_all(dir).expect("create git repo dir");
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.email", "orbit-slice4a@example.com"]);
    git(dir, &["config", "user.name", "Orbit Slice4A Test"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    fs::write(dir.join("README.md"), "# fixture repo\n").expect("write README");
    git(dir, &["add", "README.md"]);
    git(dir, &["commit", "-q", "-m", "initial commit"]);
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
}

#[test]
fn scenario_01_install_global_dry_run_guided_and_non_interactive() {
    // --- Dry-run: reports planned paths but writes zero files ---
    let dry = TempArea::new("install-dry");
    let report = success_json(&orbit_in(
        &dry,
        &dry.home,
        &[
            "install",
            "--global",
            "--yes",
            "--dry-run",
            "--profile",
            "minimal",
            "--harnesses",
            "pi",
            "--skills",
            "bind-task",
            "--global-router",
            "--tui-popup",
            "--format",
            "json",
        ],
    ));
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["home_dir"], dry.home.to_string_lossy().as_ref());
    assert_eq!(
        report["config_dir"],
        dry.config_dir.to_string_lossy().as_ref()
    );
    let dry_bin = dry.home.join(".local/bin/orbit");
    assert_eq!(report["binary_path"], dry_bin.to_string_lossy().as_ref());
    assert_eq!(report["harnesses"], json!(["pi"]));
    assert_eq!(report["skills"], json!(["bind-task"]));
    assert_eq!(report["enable_tui_popup"], true);
    assert_eq!(report["enable_global_router"], true);
    assert!(
        report.get("enable_local_index").is_none(),
        "install report must no longer expose enable_local_index: {report}"
    );
    let snippet = report["tmux_popup_snippet"]
        .as_str()
        .expect("tmux popup snippet reported");
    assert!(snippet.contains("display-popup"));
    assert!(snippet.contains("orbit tui --popup"));
    let written = report["written_paths"].as_array().expect("written_paths");
    assert!(
        written
            .iter()
            .any(|p| p.as_str() == Some(dry_bin.to_string_lossy().as_ref()))
    );
    assert!(!dry_bin.exists(), "dry-run must not copy binary");
    assert!(!dry.config_dir.join("settings.json").exists());
    assert!(!dry.config_dir.join("repos.json").exists());
    assert!(!dry.trust_file.exists());
    assert!(!dry.config_dir.join("share/WORKFLOW.md").exists());
    assert!(!dry.home.join(".agents/skills/bind-task/SKILL.md").exists());
    assert!(
        !dry.home
            .join(".pi/agent/skills/bind-task/SKILL.md")
            .exists()
    );
    assert!(!dry.home.join(".agents/AGENTS.md").exists());
    assert!(!dry.config_dir.join("tmux-popup.conf").exists());

    // --- Non-interactive install with existing trust.json + global AGENTS prose ---
    let area = TempArea::new("install-global");
    fs::create_dir_all(&area.config_dir).expect("create config dir");
    fs::create_dir_all(area.home.join(".agents")).expect("create agents dir");
    let existing_trust = json!({
        "schema_version": 1,
        "trusted_roots": [{
            "root": "/existing/trusted/root",
            "trusted_at": "2026-12-24 19:00",
            "note": "keep existing"
        }]
    });
    write_json(&area.trust_file, &existing_trust);
    let trust_bytes_before = fs::read(&area.trust_file).expect("read existing trust");
    let global_agents = area.home.join(".agents/AGENTS.md");
    fs::write(
        &global_agents,
        "# User global agents\n\nKeep my existing global instructions.\n",
    )
    .expect("write existing global AGENTS.md");
    // Seed stale legacy skills to verify `orbit install --global` auto-cleans them.
    fs::create_dir_all(area.home.join(".agents/skills/bind-role")).expect("seed legacy bind-role");
    fs::create_dir_all(area.home.join(".agents/skills/update-orbit"))
        .expect("seed legacy update-orbit");
    fs::create_dir_all(area.home.join(".agents/skills/task")).expect("seed legacy task");
    fs::create_dir_all(area.home.join(".pi/agent/prompts")).expect("seed legacy pi prompt dir");
    fs::write(area.home.join(".pi/agent/prompts/task.md"), "# legacy\n")
        .expect("seed legacy pi task prompt");

    let report = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--profile",
            "minimal",
            "--harnesses",
            "pi,claude-code",
            "--skills",
            "bind-task,fork-task",
            "--global-router",
            "--tui-popup",
            "--format",
            "json",
        ],
    ));
    assert_eq!(report["dry_run"], false);
    assert_eq!(report["harnesses"], json!(["pi", "claude-code"]));
    assert_eq!(report["skills"], json!(["bind-task", "fork-task"]));
    assert_eq!(report["enable_tui_popup"], true);
    assert_eq!(report["enable_global_router"], true);
    assert!(
        report.get("enable_local_index").is_none(),
        "install report must no longer expose enable_local_index: {report}"
    );
    let tmux_snippet = report["tmux_popup_snippet"].as_str().expect("tmux snippet");
    assert!(tmux_snippet.contains("display-popup"));

    let bin_path = area.home.join(".local/bin/orbit");
    assert!(bin_path.is_file(), "global binary copied");
    assert_eq!(
        fs::read(&bin_path).expect("installed binary bytes"),
        fs::read(orbit_bin()).expect("current orbit binary bytes"),
        "installed binary must be a copy of the current orbit binary"
    );
    let bin_mode = fs::metadata(&bin_path)
        .expect("bin metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(bin_mode, 0o755);

    for rel in [
        "WORKFLOW.md",
        "harnesses.json",
        "skills/manifest.json",
        "templates/ORBIT.template.md",
        "templates/SHARED.template.md",
        "templates/TASKS_INDEX.template.md",
        "templates/TASK.template.md",
        "templates/STAGE.template.md",
        "templates/TASK_README.template.md",
        "templates/PROJECT_PROFILE.template.md",
        "templates/runs-policy.md",
    ] {
        let p = area.config_dir.join("share").join(rel);
        assert!(
            p.is_file() && fs::metadata(&p).expect("share meta").len() > 0,
            "missing embedded global share file {rel}"
        );
    }
    for root in [".agents/skills", ".pi/agent/skills", ".claude/skills"] {
        let skill_root = area.home.join(root);
        for skill in ["bind-task", "fork-task"] {
            assert!(
                skill_root.join(skill).join("SKILL.md").is_file(),
                "missing {root}/{skill}/SKILL.md"
            );
            assert!(
                skill_root.join(skill).join("agents/openai.yaml").is_file(),
                "missing {root}/{skill}/agents/openai.yaml"
            );
        }
        for unselected in ["dream-reflect", "learn-from-target", "create-task"] {
            assert!(
                !skill_root.join(unselected).exists(),
                "unselected skill {unselected} must not be installed under {root}"
            );
        }
        for legacy in ["task", "bind-role", "update-orbit"] {
            assert!(
                !skill_root.join(legacy).exists(),
                "legacy skill {legacy} must be cleaned up under {root}"
            );
        }
    }
    assert!(
        !area.home.join(".pi/agent/prompts/task.md").exists(),
        "legacy pi task.md prompt must be cleaned up on install"
    );

    let settings = read_json(&area.config_dir.join("settings.json"));
    assert_eq!(settings["schema_version"], 1);
    assert_eq!(settings["orbit_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(settings["harnesses"], json!(["pi", "claude-code"]));
    assert_eq!(settings["skills"], json!(["bind-task", "fork-task"]));
    assert_eq!(settings["enable_tui_popup"], true);
    assert_eq!(settings["enable_global_router"], true);
    assert!(
        settings.get("enable_local_index").is_none(),
        "settings.json must no longer persist enable_local_index: {settings}"
    );
    assert!(
        settings["updated_at"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    let repos = read_json(&area.config_dir.join("repos.json"));
    assert_eq!(repos["schema_version"], 1);
    assert!(repos["repos"].as_array().expect("repos array").is_empty());

    assert_eq!(
        fs::read(&area.trust_file).expect("trust after install"),
        trust_bytes_before,
        "existing trust.json must not be clobbered"
    );
    assert_eq!(
        read_json(&area.trust_file)["trusted_roots"][0]["root"],
        "/existing/trusted/root"
    );

    let agents_text = fs::read_to_string(&global_agents).expect("global AGENTS.md");
    assert!(agents_text.contains("# User global agents"));
    assert!(agents_text.contains("Keep my existing global instructions."));
    let router = marked_block(
        &agents_text,
        "<!-- orbit:global-router:start -->",
        "<!-- orbit:global-router:end -->",
    );
    let router_words = router.split_whitespace().count();
    assert!(
        router_words <= 35,
        "global router must stay <= 35 words, got {router_words}: {router}"
    );
    assert!(router.contains("ORBIT.md"));
    assert!(router.contains("absent"));

    let tmux_conf = fs::read_to_string(area.config_dir.join("tmux-popup.conf"))
        .expect("tmux popup snippet file");
    assert!(tmux_conf.contains(tmux_snippet));
    assert!(tmux_conf.contains("display-popup"));

    // --- Guided interactive stdin picker ---
    let guided = TempArea::new("install-guided");
    let guided_output = orbit_stdin(
        &guided,
        &guided.home,
        &["install", "--global", "--interactive", "--format", "json"],
        "pi,codex\nbind-task,learn-from-target\ny\ny\n",
    );
    assert_exit(&guided_output, 0);
    let guided_err = String::from_utf8_lossy(&guided_output.stderr);
    assert!(guided_err.contains("Orbit Guided Global Setup"));
    assert!(guided_err.contains("Harnesses"));
    assert!(guided_err.contains("Available skills"));
    assert!(guided_err.contains("tmux popup"));
    assert!(guided_err.contains("global router"));
    assert!(
        !guided_err.contains("SQLite search index"),
        "text guided install must no longer ask about the removed SQLite index: {guided_err}"
    );
    let guided_report = stdout_json(&guided_output);
    assert_eq!(guided_report["dry_run"], false);
    assert_eq!(guided_report["harnesses"], json!(["pi", "codex"]));
    assert_eq!(
        guided_report["skills"],
        json!(["bind-task", "learn-from-target"])
    );
    assert_eq!(guided_report["enable_tui_popup"], true);
    assert_eq!(guided_report["enable_global_router"], true);
    assert!(
        guided_report.get("enable_local_index").is_none(),
        "guided install report must not expose enable_local_index: {guided_report}"
    );
    assert!(guided.home.join(".local/bin/orbit").is_file());
    for root in [".agents/skills", ".pi/agent/skills"] {
        let skill_root = guided.home.join(root);
        for skill in ["bind-task", "learn-from-target"] {
            assert!(skill_root.join(skill).join("SKILL.md").is_file());
        }
        for unselected in ["fork-task", "dream-reflect", "task-cleaner"] {
            assert!(!skill_root.join(unselected).exists());
        }
    }
    assert!(!guided.home.join(".claude/skills").exists());
    let guided_settings = read_json(&guided.config_dir.join("settings.json"));
    assert_eq!(guided_settings["harnesses"], json!(["pi", "codex"]));
    assert_eq!(
        guided_settings["skills"],
        json!(["bind-task", "learn-from-target"])
    );
    assert_eq!(guided_settings["enable_tui_popup"], true);
    assert_eq!(guided_settings["enable_global_router"], true);
    assert!(
        guided_settings.get("enable_local_index").is_none(),
        "guided settings.json must not persist enable_local_index: {guided_settings}"
    );
    assert_eq!(
        read_json(&guided.config_dir.join("repos.json"))["repos"],
        json!([])
    );
    let guided_trust = read_json(&guided.trust_file);
    assert_eq!(guided_trust["schema_version"], 1);
    assert!(guided_trust["trusted_roots"].as_array().unwrap().is_empty());
    assert!(guided.config_dir.join("tmux-popup.conf").is_file());
    assert!(guided.home.join(".agents/AGENTS.md").is_file());

    // Global install without --global fails closed with usage guidance.
    let missing_global = orbit_in(&area, &area.home, &["install", "--yes"]);
    assert_exit(&missing_global, 2);
    assert!(String::from_utf8_lossy(&missing_global.stderr).contains("--global"));
}

#[test]
fn scenario_02_init_two_repos_linked_worktree_and_non_git() {
    let area = TempArea::new("init-multi");

    // --- Repo A: existing AGENTS prose, .gitignore, and .git/info/exclude user content ---
    let repo_a = area.base.join("repo_a");
    init_git_repo(&repo_a);
    fs::write(
        repo_a.join("AGENTS.md"),
        "# Repo A Instructions\n\nPreserve this project prose.\n",
    )
    .expect("write repo A AGENTS");
    let gitignore_before = "target/\n*.tmp\n";
    fs::write(repo_a.join(".gitignore"), gitignore_before).expect("write repo A .gitignore");
    let exclude_path = repo_a.join(".git/info/exclude");
    fs::write(&exclude_path, "# user exclude\nignored.txt\n").expect("write existing exclude");

    let report_a = success_json(&orbit_in(
        &area,
        &repo_a,
        &["init", "--harnesses", "pi", "--format", "json"],
    ));
    assert_eq!(report_a["dry_run"], false);
    assert_eq!(
        report_a["canonical_root"],
        repo_a.to_string_lossy().as_ref()
    );
    assert_eq!(report_a["is_git_repo"], true);
    assert_eq!(report_a["is_linked_worktree"], false);
    assert_eq!(report_a["harnesses"], json!(["pi"]));
    assert_eq!(report_a["profile"], "core");
    assert_eq!(report_a["vendored"], false);
    assert_eq!(report_a["git_exclude_updated"], true);
    let created_a: Vec<&str> = report_a["created_or_updated"]
        .as_array()
        .expect("created_or_updated")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for expected in [
        "ORBIT.md",
        ".orbit/shared/README.md",
        ".orbit/tasks/README.md",
        ".orbit/WORKFLOW.md",
        ".orbit/settings.json",
        "AGENTS.md",
        ".orbit/install-manifest.json",
        ".git/info/exclude",
    ] {
        assert!(
            created_a.contains(&expected),
            "repo A init missing {expected}: {created_a:?}"
        );
    }
    assert!(!created_a.contains(&".orbit/tools/coord.py"));
    assert!(!created_a.contains(&".claude/rules/orbit.md"));

    let orbit_md = fs::read_to_string(repo_a.join("ORBIT.md")).expect("repo A ORBIT.md");
    assert!(orbit_md.contains("# ORBIT"));
    assert!(orbit_md.contains("## Active task index"));
    assert!(!orbit_md.contains("<canonical-root>"));
    assert!(!orbit_md.contains("<setup-provenance>"));
    assert!(!orbit_md.contains("(record at setup)"));
    assert!(
        orbit_md.contains(&format!("- Root: {}", repo_a.to_string_lossy())),
        "newly created ORBIT.md must record canonical Root: {orbit_md}"
    );
    let provenance = orbit_md
        .split("## Setup provenance")
        .nth(1)
        .expect("setup provenance section");
    assert!(provenance.contains("Orbit v"), "{provenance}");
    assert!(provenance.contains("orbit init"), "{provenance}");
    assert!(provenance.contains("harness(es): pi"), "{provenance}");
    assert!(
        orbit_md.contains("`orbit` CLI"),
        "ORBIT.md should prefer orbit CLI with vendored fallback: {orbit_md}"
    );
    assert!(
        orbit_md.contains("python3 .orbit/tools/coord.py"),
        "ORBIT.md should document vendored coord.py fallback: {orbit_md}"
    );
    assert!(
        fs::metadata(repo_a.join(".orbit/WORKFLOW.md"))
            .unwrap()
            .len()
            > 0
    );
    assert!(
        fs::metadata(repo_a.join(".orbit/shared/README.md"))
            .unwrap()
            .len()
            > 0
    );
    assert!(
        fs::metadata(repo_a.join(".orbit/tasks/README.md"))
            .unwrap()
            .len()
            > 0
    );
    let repo_a_settings = read_json(&repo_a.join(".orbit/settings.json"));
    assert_eq!(repo_a_settings["schema_version"], 1);
    assert_eq!(repo_a_settings["skills"], json!([]));
    assert_eq!(repo_a_settings["autoload"], true);
    let manifest_a = read_json(&repo_a.join(".orbit/install-manifest.json"));
    assert_eq!(manifest_a["schema_version"], 3);
    assert_eq!(manifest_a["orbit_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest_a["install_method"], "global");
    assert_eq!(manifest_a["profile"], "core");
    assert_eq!(manifest_a["harnesses"], json!(["pi"]));
    let manifest_skills_a: Vec<&str> = manifest_a["skills"]
        .as_array()
        .expect("manifest skills")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for skill in ["create-task", "bind-task", "fork-task", "task-cleaner"] {
        assert!(manifest_skills_a.contains(&skill));
    }
    assert!(!manifest_skills_a.contains(&"dream-reflect"));
    assert!(
        manifest_a["updated_at"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    let agents_a = fs::read_to_string(repo_a.join("AGENTS.md")).expect("repo A AGENTS");
    assert!(agents_a.contains("# Repo A Instructions"));
    assert!(agents_a.contains("Preserve this project prose."));
    let router_a = marked_block(
        &agents_a,
        "<!-- orbit:router:start -->",
        "<!-- orbit:router:end -->",
    );
    assert!(router_a.contains("ORBIT.md"));
    assert!(router_a.contains("Task-local collaboration"));
    assert!(
        router_a.contains("`orbit` CLI") && router_a.contains("python3 .orbit/tools/coord.py"),
        "router should prefer orbit CLI with vendored coord.py fallback: {router_a}"
    );
    let exclude_after = fs::read_to_string(&exclude_path).expect("exclude after init");
    assert!(exclude_after.contains("# user exclude"));
    assert!(exclude_after.contains("ignored.txt"));
    let block = marked_block(
        &exclude_after,
        "# orbit:exclude:start",
        "# orbit:exclude:end",
    );
    assert!(block.contains("/.orbit/"));
    assert!(block.contains("/ORBIT.md"));
    assert_eq!(
        fs::read_to_string(repo_a.join(".gitignore")).expect(".gitignore"),
        gitignore_before,
        "orbit init must never touch tracked .gitignore"
    );
    assert!(!repo_a.join(".claude/rules/orbit.md").exists());
    assert!(!repo_a.join(".orbit/tools").exists());

    // Existing ORBIT.md (without --force) must be preserved untouched.
    let custom_orbit = "# Custom ORBIT\n\nHUMAN_CUSTOM_ORBIT\n";
    fs::write(repo_a.join("ORBIT.md"), custom_orbit).expect("write custom ORBIT.md");

    // Re-running init is idempotent and keeps user AGENTS prose / single router block.
    let report_a2 = success_json(&orbit_in(
        &area,
        &repo_a,
        &["init", "--harnesses", "pi", "--format", "json"],
    ));
    assert_eq!(
        report_a2["canonical_root"],
        repo_a.to_string_lossy().as_ref()
    );
    let agents_a2 = fs::read_to_string(repo_a.join("AGENTS.md")).expect("repo A AGENTS 2");
    assert_eq!(
        agents_a2.matches("<!-- orbit:router:start -->").count(),
        1,
        "router block must not duplicate on re-init"
    );
    assert!(agents_a2.contains("Preserve this project prose."));
    assert_eq!(
        fs::read_to_string(repo_a.join("ORBIT.md")).expect("custom ORBIT.md preserved"),
        custom_orbit,
        "orbit init must preserve existing ORBIT.md untouched"
    );

    // --- Repo B: claude-code harness + full profile creates .claude/rules/orbit.md ---
    let repo_b = area.base.join("repo_b");
    init_git_repo(&repo_b);
    let report_b = success_json(&orbit_in(
        &area,
        &repo_b,
        &[
            "init",
            "--harnesses",
            "claude-code",
            "--profile",
            "full",
            "--format",
            "json",
        ],
    ));
    assert_eq!(
        report_b["canonical_root"],
        repo_b.to_string_lossy().as_ref()
    );
    assert_eq!(report_b["is_git_repo"], true);
    assert_eq!(report_b["is_linked_worktree"], false);
    assert_eq!(report_b["harnesses"], json!(["claude-code"]));
    assert_eq!(report_b["profile"], "full");
    assert_eq!(report_b["vendored"], false);
    assert_eq!(report_b["git_exclude_updated"], true);
    let claude_rule = fs::read_to_string(repo_b.join(".claude/rules/orbit.md"))
        .expect("claude rule file created");
    assert!(claude_rule.contains("<!-- orbit:router:start -->"));
    assert!(claude_rule.contains("<!-- orbit:router:end -->"));
    let manifest_b = read_json(&repo_b.join(".orbit/install-manifest.json"));
    assert_eq!(manifest_b["profile"], "full");
    assert_eq!(manifest_b["harnesses"], json!(["claude-code"]));
    let manifest_skills_b: Vec<&str> = manifest_b["skills"]
        .as_array()
        .expect("full skills")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(manifest_skills_b.len(), EMBEDDED_SKILLS.len());
    assert!(manifest_skills_b.contains(&"dream-reflect"));
    assert!(manifest_skills_b.contains(&"learn-from-target"));
    assert!(manifest_skills_b.contains(&"report-issue"));
    let exclude_b = fs::read_to_string(repo_b.join(".git/info/exclude")).expect("repo B exclude");
    assert!(exclude_b.contains("# orbit:exclude:start"));
    assert!(exclude_b.contains("/.orbit/"));
    let agents_b = fs::read_to_string(repo_b.join("AGENTS.md")).expect("repo B AGENTS");
    assert!(agents_b.contains("<!-- orbit:router:start -->"));

    // --- Linked git worktree: zero duplicated .orbit/ in worktree; canonical root updated ---
    let main_repo = area.base.join("wt_main");
    init_git_repo(&main_repo);
    let linked_wt = area.base.join("wt_linked");
    let linked_wt_arg = linked_wt.to_string_lossy().into_owned();
    git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked_branch",
            &linked_wt_arg,
        ],
    );
    let report_wt = success_json(&orbit_in(
        &area,
        &linked_wt,
        &["init", "--harnesses", "pi", "--format", "json"],
    ));
    assert_eq!(
        report_wt["canonical_root"],
        main_repo.to_string_lossy().as_ref(),
        "linked worktree must resolve to main repo canonical root"
    );
    assert_eq!(report_wt["is_git_repo"], true);
    assert_eq!(report_wt["is_linked_worktree"], true);
    assert_eq!(report_wt["git_exclude_updated"], true);
    assert!(
        !linked_wt.join(".orbit").exists(),
        "worktree must not receive duplicated .orbit/"
    );
    assert!(!linked_wt.join("ORBIT.md").exists());
    assert!(!linked_wt.join("AGENTS.md").exists());
    assert!(main_repo.join("ORBIT.md").is_file());
    assert!(main_repo.join(".orbit/install-manifest.json").is_file());
    assert!(main_repo.join("AGENTS.md").is_file());
    assert!(main_repo.join(".git/info/exclude").is_file());

    // D6: status from a linked worktree prints canonical absolute Board/Stage plan paths.
    success_json(&orbit_in(
        &area,
        &main_repo,
        &[
            "init-task",
            "--task",
            "wt_path_task",
            "--goal",
            "Worktree canonical paths",
            "--by",
            "planner/p1",
            "--stage",
            "02_exec",
        ],
    ));
    let stage_file = main_repo.join(".orbit/tasks/wt_path_task/stages/02_exec.md");
    fs::create_dir_all(stage_file.parent().expect("stage parent")).expect("create stages dir");
    fs::write(&stage_file, "# Stage 02\n").expect("write stage plan");
    let wt_status = orbit_in(
        &area,
        &linked_wt,
        &["status", "--task", "wt_path_task", "--format", "text"],
    );
    assert_exit(&wt_status, 0);
    let wt_text = String::from_utf8_lossy(&wt_status.stdout);
    let main_str = main_repo.to_string_lossy();
    assert!(
        wt_text.contains(&format!(
            "Board: {main_str}/.orbit/tasks/wt_path_task/state.md"
        )),
        "linked worktree text status must show canonical absolute Board: {wt_text}"
    );
    assert!(
        wt_text.contains(&format!(
            "Stage plan: {main_str}/.orbit/tasks/wt_path_task/stages/02_exec.md"
        )),
        "linked worktree text status must show canonical absolute Stage plan: {wt_text}"
    );

    // --- Non-Git folder fallback (no .git, no exclude update) ---
    let plain = area.base.join("plain_folder");
    fs::create_dir_all(&plain).expect("create plain folder");
    fs::write(plain.join("AGENTS.md"), "Existing plain prose\n").expect("write plain AGENTS");
    let report_plain = success_json(&orbit_in(
        &area,
        &plain,
        &["init", "--harnesses", "pi", "--format", "json"],
    ));
    assert_eq!(
        report_plain["canonical_root"],
        plain.to_string_lossy().as_ref()
    );
    assert_eq!(report_plain["is_git_repo"], false);
    assert_eq!(report_plain["is_linked_worktree"], false);
    assert_eq!(report_plain["git_exclude_updated"], false);
    assert_eq!(report_plain["vendored"], false);
    let created_plain: Vec<&str> = report_plain["created_or_updated"]
        .as_array()
        .expect("plain created")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(created_plain.contains(&"ORBIT.md"));
    assert!(created_plain.contains(&"AGENTS.md"));
    assert!(created_plain.contains(&".orbit/install-manifest.json"));
    assert!(!created_plain.contains(&".git/info/exclude"));
    assert!(!plain.join(".git").exists());
    assert!(plain.join(".orbit/install-manifest.json").is_file());
    let plain_agents = fs::read_to_string(plain.join("AGENTS.md")).expect("plain AGENTS after");
    assert!(plain_agents.contains("Existing plain prose"));
    assert!(plain_agents.contains("<!-- orbit:router:start -->"));

    // --- repos.json registry under isolated ORBIT_HOME ---
    let repos = read_json(&area.config_dir.join("repos.json"));
    assert_eq!(repos["schema_version"], 1);
    let rows = repos["repos"].as_array().expect("repos array");
    let roots: Vec<String> = rows
        .iter()
        .map(|row| row["root"].as_str().expect("root").to_string())
        .collect();
    assert_eq!(
        roots.len(),
        4,
        "expected repo_a, repo_b, wt_main, plain unique roots: {roots:?}"
    );
    for expected in [
        repo_a.to_string_lossy().as_ref(),
        repo_b.to_string_lossy().as_ref(),
        main_repo.to_string_lossy().as_ref(),
        plain.to_string_lossy().as_ref(),
    ] {
        assert!(
            roots.iter().any(|r| r == expected),
            "missing root {expected}"
        );
    }
    assert!(
        !roots
            .iter()
            .any(|r| r == linked_wt.to_string_lossy().as_ref()),
        "linked worktree must not duplicate canonical repo root in repos.json"
    );
    let mut sorted = roots.clone();
    sorted.sort();
    assert_eq!(roots, sorted, "repos.json entries sorted by canonical root");
    for row in rows {
        assert_eq!(row["vendored"], false);
        assert!(!row["harnesses"].as_array().unwrap().is_empty());
        assert!(
            row["initialized_at"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
    }
}

#[test]
fn scenario_03_settings_overrides_and_vendor_standalone_coord_py() {
    let area = TempArea::new("vendor-overrides");
    let repo = area.base.join("vendor_repo");
    fs::create_dir_all(&repo).expect("create vendor repo");

    let init_report = success_json(&orbit_in(
        &area,
        &repo,
        &["init", "--harnesses", "pi", "--vendor", "--format", "json"],
    ));
    assert_eq!(init_report["vendored"], true);
    assert_eq!(init_report["is_git_repo"], false);
    assert_eq!(init_report["profile"], "core");
    let created: Vec<&str> = init_report["created_or_updated"]
        .as_array()
        .expect("created")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for expected in [
        ".orbit/tools/coord.py",
        ".orbit/tools/README.md",
        ".orbit/tools/coord_lib/__init__.py",
        ".orbit/tools/coord_lib/audit.py",
        ".orbit/tools/coord_lib/claims.py",
        ".orbit/tools/coord_lib/cli.py",
        ".orbit/tools/coord_lib/errors.py",
        ".orbit/tools/coord_lib/formatters.py",
        ".orbit/tools/coord_lib/markdown.py",
        ".orbit/tools/coord_lib/store.py",
        ".orbit/tools/coord_lib/tasks.py",
        ".orbit/tools/coord_lib/templates.py",
        ".orbit/tools/coord_lib/validation.py",
    ] {
        assert!(
            created.contains(&expected),
            "vendor init missing {expected}: {created:?}"
        );
        assert!(
            repo.join(expected).is_file(),
            "missing vendored file {expected}"
        );
    }
    let coord_py = repo.join(".orbit/tools/coord.py");
    let coord_mode = fs::metadata(&coord_py)
        .expect("coord.py metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_ne!(
        coord_mode & 0o111,
        0,
        "vendored coord.py must be executable"
    );
    let manifest = read_json(&repo.join(".orbit/install-manifest.json"));
    assert_eq!(manifest["install_method"], "vendor");
    assert_eq!(manifest["profile"], "core");
    assert_eq!(manifest["harnesses"], json!(["pi"]));
    let vendor_orbit_md = fs::read_to_string(repo.join("ORBIT.md")).expect("vendor ORBIT.md");
    assert!(vendor_orbit_md.contains(&format!("- Root: {}", repo.to_string_lossy())));
    assert!(vendor_orbit_md.contains("python3 .orbit/tools/coord.py"));
    assert!(!vendor_orbit_md.contains("<setup-provenance>"));
    assert!(vendor_orbit_md.contains("(vendor)"));

    // Standalone vendored coord.py executes cleanly with zero external Python repo dependency.
    let coord_out = Command::new("python3")
        .arg(&coord_py)
        .arg("--root")
        .arg(&repo)
        .args(["status", "--format", "json"])
        .current_dir(&repo)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("PYTHONPATH")
        .output()
        .expect("run standalone vendored coord.py");
    assert_exit(&coord_out, 0);
    let coord_status = stdout_json(&coord_out);
    assert_eq!(coord_status["schema_version"], 1);
    assert_eq!(coord_status["root"], repo.to_string_lossy().as_ref());
    assert_eq!(coord_status["tasks"], json!([]));
    assert!(!repo.join(".orbit/tools/__pycache__").exists());

    // Declarative .orbit/settings.json overrides survive re-init (`--force` does not clobber settings).
    let settings_path = repo.join(".orbit/settings.json");
    let custom_settings = json!({
        "schema_version": 1,
        "skills": ["-dream-reflect"],
        "autoload": false
    });
    write_json(&settings_path, &custom_settings);
    let custom_bytes = fs::read(&settings_path).expect("custom settings bytes");

    let rerun = success_json(&orbit_in(
        &area,
        &repo,
        &[
            "init",
            "--harnesses",
            "pi",
            "--vendor",
            "--force",
            "--format",
            "json",
        ],
    ));
    let rerun_created: Vec<&str> = rerun["created_or_updated"]
        .as_array()
        .expect("rerun created")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        !rerun_created.contains(&".orbit/settings.json"),
        "existing repo settings must be preserved on re-init: {rerun_created:?}"
    );
    assert_eq!(
        fs::read(&settings_path).expect("settings after force"),
        custom_bytes,
        ".orbit/settings.json overrides must survive --force init"
    );

    let parsed_settings: RepoSettingsV5 =
        serde_json::from_slice(&custom_bytes).expect("parse custom repo settings");
    assert_eq!(parsed_settings.skills, vec!["-dream-reflect".to_string()]);
    assert!(!parsed_settings.autoload);
    let global_all: Vec<String> = EMBEDDED_SKILLS.iter().map(|s| s.name.to_string()).collect();
    let effective = resolve_effective_skills(&global_all, &parsed_settings);
    assert!(
        effective.is_empty(),
        "autoload:false + only negative override yields no active skills: {effective:?}"
    );
    let autoload_on = RepoSettingsV5 {
        autoload: true,
        ..parsed_settings.clone()
    };
    let effective_on = resolve_effective_skills(&global_all, &autoload_on);
    assert!(!effective_on.contains(&"dream-reflect".to_string()));
    assert!(effective_on.contains(&"bind-task".to_string()));
    assert_eq!(effective_on.len(), global_all.len() - 1);
}

#[test]
fn scenario_04_untrusted_vs_trusted_gate_after_init() {
    let area = TempArea::new("trust-gate");
    let repo = area.base.join("gate_repo");
    fs::create_dir_all(&repo).expect("create gate repo");
    let init_report = success_json(&orbit_in(
        &area,
        &repo,
        &["init", "--harnesses", "pi", "--format", "json"],
    ));
    assert_eq!(
        init_report["canonical_root"],
        repo.to_string_lossy().as_ref()
    );
    let task = success_json(&orbit_root(
        &area,
        &repo,
        &[
            "init-task",
            "--task",
            "gate_task",
            "--goal",
            "Trust gate after orbit init",
            "--by",
            "planner/p1",
            "--execution",
            "manual",
        ],
    ));
    assert_eq!(task["task_id"], "gate_task");
    assert_eq!(task["execution_mode"], "manual");
    assert!(!area.trust_file.exists(), "init must not auto-trust repo");

    // trust.json is sunset: always-on succeeds directly after `orbit init` without `orbit trust add`.
    let always_on_direct = success_json(&orbit_root(
        &area,
        &repo,
        &[
            "mode",
            "--task",
            "gate_task",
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
    assert_eq!(always_on_direct["execution_mode"], "always_on");
    assert_eq!(always_on_direct["max_hops"], 4);
    assert_eq!(always_on_direct["confirm_wake"], false);
    assert!(
        !area.trust_file.exists(),
        "mode must not require or create trust.json"
    );
    let trust_check = success_json(&orbit_root(&area, &repo, &["trust", "check"]));
    assert_eq!(trust_check["trusted"], true);
    assert_eq!(trust_check["sunset"], true);

    // Passive reads and manual handoffs continue working cleanly.
    let status = success_json(&orbit_root(
        &area,
        &repo,
        &["status", "--all", "--format", "json"],
    ));
    assert_eq!(status["tasks"].as_array().expect("tasks").len(), 1);
    assert_eq!(status["tasks"][0]["task"], "gate_task");
    let manual_mode = success_json(&orbit_root(
        &area,
        &repo,
        &[
            "mode",
            "--task",
            "gate_task",
            "--by",
            "planner/p1",
            "--execution",
            "manual",
        ],
    ));
    assert_eq!(manual_mode["execution_mode"], "manual");
    let handoff = success_json(&orbit_root(
        &area,
        &repo,
        &[
            "handoff",
            "--task",
            "gate_task",
            "--by",
            "planner/p1",
            "--msg",
            "manual handoff works cleanly",
            "--state",
            "ready",
            "--next",
            "executor/e1 — work",
        ],
    ));
    assert_eq!(handoff["kind"], "handoff");
    assert_eq!(handoff["state"], "ready");
    assert_eq!(handoff["next"], "executor/e1 — work");
    assert!(
        fs::read_to_string(repo.join(".orbit/tasks/gate_task/state.md"))
            .expect("hot state.md")
            .contains("manual handoff works cleanly")
    );

    // Deprecated `orbit trust` commands remain safe no-ops and always-on stays directly toggleable.
    let added = success_json(&orbit_root(
        &area,
        &repo,
        &["trust", "add", "--note", "slice4a sunset"],
    ));
    assert_eq!(added["trusted"], true);
    assert_eq!(added["sunset"], true);
    let removed = success_json(&orbit_root(&area, &repo, &["trust", "remove"]));
    assert_eq!(removed["sunset"], true);
    let enabled_again = success_json(&orbit_root(
        &area,
        &repo,
        &[
            "mode",
            "--task",
            "gate_task",
            "--by",
            "planner/p1",
            "--execution",
            "always-on",
            "--max-hops",
            "4",
        ],
    ));
    assert_eq!(enabled_again["execution_mode"], "always_on");
    let state_enabled = read_json(&repo.join(".orbit/tasks/gate_task/state.json"));
    assert_eq!(state_enabled["execution_mode"], "always_on");
    assert_eq!(state_enabled["max_hops"], 4);
}

#[test]
fn scenario_05_update_dry_run_apply_changelog_delta_and_tampered_checksum_fail_closed() {
    let area = TempArea::new("update");
    let install = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--profile",
            "core",
            "--harnesses",
            "pi",
            "--skills",
            "bind-task,fork-task",
            "--global-router",
            "--tui-popup",
            "--format",
            "json",
        ],
    ));
    assert_eq!(install["dry_run"], false);
    let bin_path = area.home.join(".local/bin/orbit");
    let original_bin = fs::read(&bin_path).expect("installed binary");
    assert_eq!(
        original_bin,
        fs::read(orbit_bin()).expect("current binary bytes")
    );
    let settings_path = area.config_dir.join("settings.json");
    let settings_before = read_json(&settings_path);
    assert_eq!(settings_before["orbit_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(settings_before["skills"], json!(["bind-task", "fork-task"]));
    let agents_path = area.home.join(".agents/AGENTS.md");
    let agents_before = fs::read_to_string(&agents_path).expect("global agents before update");

    // Local release staging dir with valid SHA256SUMS + CHANGELOG containing new and old sections.
    let next_ver = "99.0.1";
    let tamper_ver = "99.0.2";
    let staging = area.base.join(format!("release-{next_ver}"));
    fs::create_dir_all(&staging).expect("create staging dir");
    let candidate_bytes = format!("fake-orbit-binary-v{next_ver}-updated-payload").into_bytes();
    fs::write(staging.join("orbit"), &candidate_bytes).expect("write candidate binary");
    let candidate_hash = sha256_hex_bytes(&candidate_bytes);
    fs::write(
        staging.join("SHA256SUMS"),
        format!("{candidate_hash}  orbit\n"),
    )
    .expect("write SHA256SUMS");
    let cur_ver = env!("CARGO_PKG_VERSION");
    fs::write(
        staging.join("CHANGELOG.md"),
        format!(
            "# Changelog\n\n\
             ## [{next_ver}] - 2026-12-25\n\
             - Added verified self-update\n\
             - Improved guided installer\n\n\
             ## [{cur_ver}] - 2026-12-24\n\
             - Old release details must not print\n"
        ),
    )
    .expect("write CHANGELOG.md");
    let staging_arg = staging.to_string_lossy().into_owned();

    // --dry-run (JSON): verified report, changelog delta only new section, zero mutations.
    let dry = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "update",
            "--dry-run",
            "--source-dir",
            &staging_arg,
            "--target-version",
            next_ver,
            "--format",
            "json",
        ],
    ));
    assert_eq!(dry["applied"], false);
    assert_eq!(dry["previous_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(dry["target_version"], next_ver);
    assert_eq!(dry["verified_sha256"], candidate_hash);
    assert_eq!(dry["binary_path"], bin_path.to_string_lossy().as_ref());
    assert_eq!(dry["refreshed_skills"], json!(["bind-task", "fork-task"]));
    let delta = dry["changelog_delta"]
        .as_str()
        .expect("dry changelog delta");
    assert!(delta.contains(next_ver));
    assert!(delta.contains("Added verified self-update"));
    assert!(delta.contains("Improved guided installer"));
    assert!(!delta.contains("Old release details must not print"));
    assert!(!delta.contains(cur_ver));
    assert_eq!(fs::read(&bin_path).unwrap(), original_bin);
    assert_eq!(read_json(&settings_path), settings_before);
    assert_eq!(
        fs::read_to_string(&agents_path).expect("agents after dry-run"),
        agents_before
    );

    // --dry-run text output also prints only new changelog entries.
    let dry_text = orbit_in(
        &area,
        &area.home,
        &[
            "update",
            "--dry-run",
            "--source-dir",
            &staging_arg,
            "--target-version",
            next_ver,
            "--format",
            "text",
        ],
    );
    assert_exit(&dry_text, 0);
    let dry_text = String::from_utf8_lossy(&dry_text.stdout);
    assert!(dry_text.contains("Orbit update (dry-run)"));
    assert!(dry_text.contains("Added verified self-update"));
    assert!(!dry_text.contains("Old release details must not print"));
    assert_eq!(fs::read(&bin_path).unwrap(), original_bin);

    // --apply: atomic binary replacement + settings.json version update + changelog delta.
    let applied = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "update",
            "--apply",
            "--source-dir",
            &staging_arg,
            "--target-version",
            next_ver,
            "--format",
            "json",
        ],
    ));
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["previous_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(applied["target_version"], next_ver);
    assert_eq!(applied["verified_sha256"], candidate_hash);
    assert_eq!(
        applied["refreshed_skills"],
        json!(["bind-task", "fork-task"])
    );
    let applied_delta = applied["changelog_delta"]
        .as_str()
        .expect("applied changelog delta");
    assert!(applied_delta.contains("Added verified self-update"));
    assert!(!applied_delta.contains("Old release details must not print"));
    assert_eq!(
        fs::read(&bin_path).expect("updated binary bytes"),
        candidate_bytes,
        "binary must be atomically replaced with verified candidate"
    );
    assert_ne!(fs::read(&bin_path).unwrap(), original_bin);
    let new_mode = fs::metadata(&bin_path)
        .expect("updated binary metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(new_mode, 0o755);
    let settings_after = read_json(&settings_path);
    assert_eq!(settings_after["orbit_version"], next_ver);
    assert_eq!(settings_after["harnesses"], json!(["pi"]));
    assert_eq!(settings_after["skills"], json!(["bind-task", "fork-task"]));
    assert_eq!(settings_after["enable_tui_popup"], true);
    assert_eq!(settings_after["enable_global_router"], true);
    assert!(
        settings_after.get("enable_local_index").is_none(),
        "update must not re-persist enable_local_index: {settings_after}"
    );
    assert!(
        area.config_dir.join("tmux-popup.conf").is_file(),
        "update refreshes/preserves tmux popup snippet"
    );
    assert!(
        fs::read_to_string(&agents_path)
            .expect("global agents after update")
            .contains("<!-- orbit:global-router:start -->")
    );

    // Tampered SHA256SUMS fails closed exit 3 checksum_mismatch, leaving existing binary byte-identical.
    let tampered = area.base.join("release-tampered");
    fs::create_dir_all(&tampered).expect("create tampered staging");
    let tampered_bytes = format!("fake-orbit-binary-v{tamper_ver}-tampered-payload").into_bytes();
    fs::write(tampered.join("orbit"), &tampered_bytes).expect("write tampered candidate");
    let wrong_hash = sha256_hex_bytes(b"unrelated expected payload");
    fs::write(
        tampered.join("SHA256SUMS"),
        format!("{wrong_hash}  orbit\n"),
    )
    .expect("write tampered SHA256SUMS");
    fs::write(
        tampered.join("CHANGELOG.md"),
        format!("# Changelog\n\n## [{tamper_ver}] - 2026-12-26\n- Must never apply\n"),
    )
    .expect("write tampered changelog");
    let tampered_arg = tampered.to_string_lossy().into_owned();
    let before_tamper_bin = fs::read(&bin_path).expect("binary before tampered update");
    let tamper_out = orbit_in(
        &area,
        &area.home,
        &[
            "update",
            "--apply",
            "--source-dir",
            &tampered_arg,
            "--target-version",
            tamper_ver,
            "--format",
            "json",
        ],
    );
    assert_exit(&tamper_out, 3);
    let tamper_err = stderr_json(&tamper_out);
    assert_eq!(tamper_err["exit_code"], 3);
    assert_eq!(tamper_err["code"], "checksum_mismatch");
    assert_eq!(tamper_err["expected"], wrong_hash);
    assert_eq!(tamper_err["actual"], sha256_hex_bytes(&tampered_bytes));
    assert!(
        tamper_err["error"]
            .as_str()
            .unwrap_or_default()
            .contains("checksum mismatch")
    );
    assert_eq!(
        fs::read(&bin_path).expect("binary after tampered update"),
        before_tamper_bin,
        "tampered update must leave existing binary byte-identical"
    );
    assert_eq!(
        read_json(&settings_path)["orbit_version"],
        next_ver,
        "tampered update must not mutate settings.json"
    );
}

#[test]
fn scenario_06_bare_orbit_and_human_readable_install_init_guides() {
    let area = TempArea::new("bare-orbit-guides");

    // 1. Bare `orbit` in an empty non-Orbit directory prints concise getting-started guide (not 29-command clap dump).
    let empty_dir = area.base.join("empty_home");
    fs::create_dir_all(&empty_dir).expect("create empty dir");
    let bare_empty = orbit_in(&area, &empty_dir, &[]);
    assert_exit(&bare_empty, 0);
    let empty_out = String::from_utf8_lossy(&bare_empty.stdout);
    assert!(
        empty_out.contains("No Orbit workspace found"),
        "{empty_out}"
    );
    assert!(empty_out.contains("orbit install --global"), "{empty_out}");
    assert!(empty_out.contains("orbit init"), "{empty_out}");
    assert!(empty_out.contains("orbit --help"), "{empty_out}");
    assert!(
        !empty_out.contains("Usage: orbit [OPTIONS] <COMMAND>"),
        "bare orbit must not dump raw clap usage wall: {empty_out}"
    );

    // 2. `orbit install --global --format text` prints readable summary + Quick start (EN and ZH).
    let inst_en = orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--profile",
            "full",
            "--lang",
            "en",
            "--format",
            "text",
        ],
    );
    assert_exit(&inst_en, 0);
    let inst_en_out = String::from_utf8_lossy(&inst_en.stdout);
    assert!(inst_en_out.contains("SUCCESS:"), "{inst_en_out}");
    assert!(
        inst_en_out.contains("Orbit global install complete"),
        "{inst_en_out}"
    );
    assert!(
        inst_en_out.contains("works ALONGSIDE your coding agent CLI"),
        "{inst_en_out}"
    );
    assert!(inst_en_out.contains("Quick start:"), "{inst_en_out}");
    assert!(inst_en_out.contains("settings.json"), "{inst_en_out}");
    assert!(inst_en_out.contains("orbit tui"), "{inst_en_out}");

    let inst_zh = orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--profile",
            "full",
            "--lang",
            "zh",
            "--format",
            "text",
        ],
    );
    assert_exit(&inst_zh, 0);
    let inst_zh_out = String::from_utf8_lossy(&inst_zh.stdout);
    assert!(inst_zh_out.contains("安装成功"), "{inst_zh_out}");
    assert!(inst_zh_out.contains("Orbit 全局安装完成"), "{inst_zh_out}");
    assert!(
        inst_zh_out.contains("配合使用的任务驾驶舱，而不是替代它们"),
        "{inst_zh_out}"
    );
    assert!(inst_zh_out.contains("快速上手指南："), "{inst_zh_out}");

    // 2b. `--refresh` reuses saved ZH language & Full skills without prompting.
    let refreshed = success_json(&orbit_in(
        &area,
        &area.home,
        &["install", "--global", "--refresh", "--format", "json"],
    ));
    assert_eq!(refreshed["language"], "zh");
    assert_eq!(
        refreshed["skills"].as_array().unwrap().len(),
        EMBEDDED_SKILLS.len()
    );

    // 3. `orbit init --format text` prints readable summary + Next steps (respecting saved ZH language).
    let repo = area.base.join("demo_repo");
    fs::create_dir_all(&repo).expect("create repo dir");
    let init_zh = orbit_in(&area, &repo, &["init", "--format", "text"]);
    assert_exit(&init_zh, 0);
    let init_zh_out = String::from_utf8_lossy(&init_zh.stdout);
    assert!(
        init_zh_out.contains("Orbit 仓库初始化完成"),
        "{init_zh_out}"
    );
    assert!(init_zh_out.contains("下一步："), "{init_zh_out}");
    assert!(init_zh_out.contains("settings.json"), "{init_zh_out}");

    // 4. Bare `orbit` inside initialized workspace prints workspace overview (ZH).
    let bare_repo = orbit_in(&area, &repo, &[]);
    assert_exit(&bare_repo, 0);
    let bare_repo_out = String::from_utf8_lossy(&bare_repo.stdout);
    assert!(bare_repo_out.contains("当前仓库："), "{bare_repo_out}");
    assert!(bare_repo_out.contains("orbit tui"), "{bare_repo_out}");
}

#[test]
fn scenario_07_uninstall_global_and_repo_safe_defaults_and_purge() {
    let area = TempArea::new("uninstall");
    // Seed user-owned global AGENTS prose and a custom non-Orbit skill that must survive uninstall.
    fs::create_dir_all(area.home.join(".agents/skills/my-custom-skill")).expect("custom skill dir");
    fs::write(
        area.home.join(".agents/skills/my-custom-skill/SKILL.md"),
        "# Custom skill\n",
    )
    .expect("write custom skill");
    let global_agents = area.home.join(".agents/AGENTS.md");
    fs::write(&global_agents, "# Keep my global rules\n").expect("write global AGENTS");

    // Perform global install first.
    success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--profile",
            "core",
            "--harnesses",
            "pi,antigravity",
            "--global-router",
            "--tui-popup",
            "--format",
            "json",
        ],
    ));
    let bin_path = area.home.join(".local/bin/orbit");
    assert!(bin_path.is_file());
    assert!(
        area.home
            .join(".agents/skills/bind-task/SKILL.md")
            .is_file()
    );
    assert!(
        area.home
            .join(".agents/skills/create-task/SKILL.md")
            .is_file()
    );
    assert!(area.config_dir.join("settings.json").is_file());

    // 1. Non-interactive `orbit uninstall` without --yes/--dry-run fails closed exit 2.
    let refused = orbit_in(&area, &area.home, &["uninstall"]);
    assert_exit(&refused, 2);
    assert!(
        bin_path.is_file(),
        "refused uninstall must not delete binary"
    );

    // 2. `--dry-run` previews without mutating anything.
    let dry = success_json(&orbit_in(
        &area,
        &area.home,
        &["uninstall", "--dry-run", "--format", "json"],
    ));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["purge"], false);
    assert!(bin_path.is_file(), "dry-run must not delete binary");

    // 3. Safe default `--yes` removes binary/skills/markers/share, preserves config JSONs & user prose & custom skill.
    let safe = success_json(&orbit_in(
        &area,
        &area.home,
        &["uninstall", "--yes", "--format", "json"],
    ));
    assert_eq!(safe["dry_run"], false);
    assert_eq!(safe["purge"], false);
    assert!(!bin_path.exists(), "binary removed");
    assert!(!area.home.join(".agents/skills/bind-task").exists());
    assert!(!area.home.join(".agents/skills/create-task").exists());
    assert!(!area.home.join(".pi/agent/prompts/task.md").exists());
    assert!(!area.config_dir.join("share").exists());
    assert!(!area.config_dir.join("tmux-popup.conf").exists());
    assert!(
        area.home
            .join(".agents/skills/my-custom-skill/SKILL.md")
            .is_file(),
        "non-Orbit skills must be preserved"
    );
    let agents_after = fs::read_to_string(&global_agents).expect("global AGENTS preserved");
    assert!(agents_after.contains("# Keep my global rules"));
    assert!(!agents_after.contains("orbit:global-router:start"));
    assert!(
        area.config_dir.join("settings.json").is_file(),
        "default uninstall must preserve settings.json"
    );
    assert!(
        area.trust_file.is_file(),
        "default uninstall must preserve trust.json"
    );

    // 4. `--yes --purge` removes `~/.config/orbit/` completely.
    let purged = success_json(&orbit_in(
        &area,
        &area.home,
        &["uninstall", "--yes", "--purge", "--format", "json"],
    ));
    assert_eq!(purged["purge"], true);
    assert!(!area.config_dir.exists(), "--purge removes config_dir");

    // 5. Repo-level `orbit uninstall --repo` preserves task history & user AGENTS prose by default.
    let repo = area.base.join("repo_uninstall");
    init_git_repo(&repo);
    fs::write(repo.join("AGENTS.md"), "# Keep repo rules\n").expect("write repo AGENTS");
    success_json(&orbit_in(&area, &repo, &["init", "--format", "json"]));
    success_json(&orbit_in(
        &area,
        &repo,
        &[
            "init-task",
            "--task",
            "keep_me",
            "--goal",
            "preserve history",
            "--by",
            "planner",
            "--mode",
            "solo",
        ],
    ));
    let repo_safe = success_json(&orbit_in(
        &area,
        &repo,
        &["uninstall", "--repo", "--yes", "--format", "json"],
    ));
    assert_eq!(repo_safe["purge_tasks"], false);
    assert!(!repo.join(".orbit/WORKFLOW.md").exists());
    assert!(
        repo.join("ORBIT.md").is_file(),
        "ORBIT.md preserved by default"
    );
    assert!(
        repo.join(".orbit/tasks/keep_me/state.md").is_file(),
        "task history preserved by default"
    );
    let repo_agents = fs::read_to_string(repo.join("AGENTS.md")).expect("repo AGENTS");
    assert!(repo_agents.contains("# Keep repo rules"));
    assert!(!repo_agents.contains("orbit:router:start"));

    // 6. `--repo --purge-tasks --yes` removes `.orbit/` and `ORBIT.md`.
    let repo_purged = success_json(&orbit_in(
        &area,
        &repo,
        &[
            "uninstall",
            "--repo",
            "--purge-tasks",
            "--yes",
            "--format",
            "json",
        ],
    ));
    assert_eq!(repo_purged["purge_tasks"], true);
    assert!(!repo.join(".orbit").exists());
    assert!(!repo.join("ORBIT.md").exists());
}

#[cfg(unix)]
#[test]
fn scenario_08_update_delegates_skill_refresh_to_newly_installed_binary_and_supports_force() {
    let area = TempArea::new("update-new-bin-refresh");

    // 1. `--help` exposes `--force`.
    let help = orbit_in(&area, &area.home, &["update", "--help"]);
    assert_exit(&help, 0);
    assert!(
        String::from_utf8_lossy(&help.stdout).contains("--force"),
        "orbit update --help should advertise --force"
    );

    // 2. Establish baseline global install.
    success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--harnesses",
            "pi",
            "--skills",
            "fork-task",
            "--format",
            "json",
        ],
    ));

    // 3. Stage an executable mock "next release" binary that responds to
    //    `install --global --refresh --format json` with a brand-new skill list
    //    and leaves a marker file proving the NEW binary (not the old process) ran refresh.
    let marker = area.base.join("new_binary_refreshed.txt");
    let staging = area.base.join("release-0.9.0");
    fs::create_dir_all(&staging).expect("create staging dir");
    let candidate_script = format!(
        "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" > \"{}\"\nprintf '{{\"skills\":[\"create-task\",\"bind-task\",\"future-skill\"]}}\\n'\n",
        marker.display()
    );
    let candidate_bytes = candidate_script.into_bytes();
    fs::write(staging.join("orbit"), &candidate_bytes).expect("write mock candidate");
    let candidate_hash = sha256_hex_bytes(&candidate_bytes);
    fs::write(
        staging.join("SHA256SUMS"),
        format!("{candidate_hash}  orbit\n"),
    )
    .expect("write SHA256SUMS");

    let staging_arg = staging.to_string_lossy().into_owned();
    let applied = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "update",
            "--apply",
            "--source-dir",
            &staging_arg,
            "--target-version",
            "0.9.0",
            "--format",
            "json",
        ],
    ));
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["target_version"], "0.9.0");
    assert_eq!(
        applied["refreshed_skills"],
        json!(["create-task", "bind-task", "future-skill"]),
        "orbit update must report skills refreshed by the newly installed binary"
    );
    let invoked_args = fs::read_to_string(&marker).expect("new binary refresh marker");
    assert!(
        invoked_args.contains("install --global --refresh --format json"),
        "expected new binary to receive install --global --refresh --format json, got: {invoked_args}"
    );
}

#[test]
fn scenario_09_no_local_index_flag_deprecation_and_legacy_settings_compat() {
    let area = TempArea::new("no_local_index");
    let out = orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--no-local-index",
            "--format",
            "json",
        ],
    );
    assert_exit(&out, 0);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("`--no-local-index` is deprecated"),
        "expected --no-local-index deprecation notice on stderr: {stderr}"
    );
    let report = stdout_json(&out);
    assert!(report.get("enable_local_index").is_none());

    // Legacy settings.json containing `enable_local_index` must still load and be
    // canonicalized without the removed key on the next save.
    let legacy = TempArea::new("legacy_local_index");
    fs::create_dir_all(&legacy.config_dir).expect("create legacy config dir");
    write_json(
        &legacy.config_dir.join("settings.json"),
        &json!({
            "schema_version": 1,
            "orbit_version": "0.3.6",
            "harnesses": ["pi"],
            "skills": ["bind-task"],
            "enable_tui_popup": false,
            "enable_global_router": false,
            "enable_local_index": true,
            "updated_at": "2026-12-26 00:00"
        }),
    );
    let reloaded = orbit_in(
        &legacy,
        &legacy.home,
        &[
            "install",
            "--global",
            "--yes",
            "--refresh",
            "--harnesses",
            "pi",
            "--skills",
            "bind-task",
            "--format",
            "json",
        ],
    );
    assert_exit(&reloaded, 0);
    let reloaded_report = stdout_json(&reloaded);
    assert!(
        reloaded_report.get("enable_local_index").is_none(),
        "refresh must not expose enable_local_index: {reloaded_report}"
    );
    let saved = read_json(&legacy.config_dir.join("settings.json"));
    assert!(
        saved.get("enable_local_index").is_none(),
        "next save must omit enable_local_index: {saved}"
    );
    assert_eq!(saved["harnesses"], json!(["pi"]));
    assert_eq!(saved["skills"], json!(["bind-task"]));
}
