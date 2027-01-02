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
    cmd.env("LANG", "en_US.UTF-8");
    cmd.env_remove("LC_ALL");
    cmd.env_remove("LC_MESSAGES");
    cmd.env_remove("ORBIT_LANG");
    cmd.env_remove("ORBIT_TARGET_ROOT");
    cmd.env_remove("ORBIT_REPO_DIR");
    cmd.env_remove("ORBIT_TMUX_BIN");
    cmd.env_remove("PI_CODING_AGENT_DIR");
    cmd.env_remove("ORBIT_HOOK_DEBUG_LOG");
    cmd.env_remove("ORBIT_TERMD_TERM_ID");
    cmd.env_remove("ORBIT_TERMD_GENERATION");
    cmd.env_remove("ORBIT_TASK_ID");
    cmd.env_remove("ORBIT_SEAT_KEY");
    cmd.env_remove("ORBIT_SESSION_ID");
    cmd.env_remove("HERDR_PANE_ID");
    cmd.env_remove("REX_BLOCK");
    cmd.env_remove("TMUX_PANE");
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
    let help = orbit_in(&area, &area.home, &["update", "--help"]);
    assert_exit(&help, 0);
    assert!(String::from_utf8_lossy(&help.stdout).contains("--pre"));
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
    assert!(dry.get("hook_reload_hints").is_none());
    assert!(dry.get("restarted_daemons").is_none());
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

fn write_update_staging(area: &TempArea, version: &str) -> PathBuf {
    let staging = area.base.join(format!("hook-release-{version}"));
    fs::create_dir_all(&staging).expect("create hook update staging");
    let bytes = format!("fake-orbit-binary-v{version}-hook-payload").into_bytes();
    fs::write(staging.join("orbit"), &bytes).expect("write candidate binary");
    let hash = sha256_hex_bytes(&bytes);
    fs::write(staging.join("SHA256SUMS"), format!("{hash}  orbit\n")).expect("write SHA256SUMS");
    fs::write(
        staging.join("CHANGELOG.md"),
        format!("# Changelog\n\n## [{version}] - 2026-12-30\n- Hook refresh test\n"),
    )
    .expect("write CHANGELOG.md");
    staging
}

#[test]
fn scenario_10_agent_hook_adapters_install_update_uninstall_dry_run_corrupt_and_opt_out() {
    let area = TempArea::new("agent-hooks");
    fs::create_dir_all(area.home.join(".claude")).expect("claude home");
    fs::create_dir_all(area.home.join(".codex")).expect("codex home");
    fs::create_dir_all(area.home.join(".gemini/config")).expect("gemini home");
    fs::create_dir_all(area.home.join(".pi/agent/extensions")).expect("pi ext home");
    fs::create_dir_all(area.home.join(".config/opencode/plugins")).expect("opencode home");

    let claude_path = area.home.join(".claude/settings.json");
    let claude_seed = json!({
        "permissions": {"allow": ["Bash(git *)"]},
        "env": {"KEEP_ME": "1"},
        "model": "opus",
        "mcpServers": {"my-mcp": {"command": "mcp-server"}},
        "hooks": {
            "SessionStart": [
                {"matcher": "", "hooks": [{"type": "command", "command": "herdr hook start"}]},
                {"type": "command", "command": "orca hook start"}
            ],
            "Stop": [{"type": "command", "command": "my-stop-hook"}]
        }
    });
    write_json(&claude_path, &claude_seed);

    let codex_path = area.home.join(".codex/hooks.json");
    let codex_seed = json!({
        "hooks": {
            "SessionStart": [{"type": "command", "command": "orca codex start"}],
            "Stop": [{"type": "command", "command": "herdr codex stop"}]
        },
        "userKey": {"keep": true}
    });
    write_json(&codex_path, &codex_seed);

    let agy_path = area.home.join(".gemini/config/hooks.json");
    let agy_seed = json!({
        "herdr-hooks": {"Stop": ["h"]},
        "orca": {"enabled": true}
    });
    write_json(&agy_path, &agy_seed);

    let codex_toml_path = area.home.join(".codex/config.toml");
    let codex_toml = "[features]\nhooks = false\n\n[user]\nkeep = true\n";
    fs::write(&codex_toml_path, codex_toml).expect("write codex config.toml");

    let pi_other = area.home.join(".pi/agent/extensions/my-other.ts");
    fs::write(&pi_other, "// user extension\n").expect("write user pi extension");
    let oc_other = area.home.join(".config/opencode/plugins/my-other.js");
    fs::write(&oc_other, "// user plugin\n").expect("write user opencode plugin");

    let all_harnesses = "pi,antigravity,codex,claude-code,opencode";
    let pi_hook = area.home.join(".pi/agent/extensions/orbit-seat-status.ts");
    let oc_hook = area
        .home
        .join(".config/opencode/plugins/orbit-seat-status.js");

    // 1. Dry-run install makes zero hook writes (planned paths reported only).
    let dry = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--harnesses",
            all_harnesses,
            "--skills",
            "bind-task",
            "--dry-run",
            "--format",
            "json",
        ],
    ));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(read_json(&claude_path), claude_seed);
    assert_eq!(read_json(&codex_path), codex_seed);
    assert_eq!(read_json(&agy_path), agy_seed);
    assert!(!pi_hook.exists(), "dry-run must not write Pi extension");
    assert!(!oc_hook.exists(), "dry-run must not write OpenCode plugin");
    assert_eq!(
        fs::read_to_string(&pi_other).unwrap(),
        "// user extension\n"
    );
    assert_eq!(fs::read_to_string(&codex_toml_path).unwrap(), codex_toml);

    // 2. Real install adds Orbit hooks exactly once and preserves every foreign entry.
    let first = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--harnesses",
            all_harnesses,
            "--skills",
            "bind-task",
            "--format",
            "json",
        ],
    ));
    assert_eq!(first["dry_run"], false);
    assert_eq!(first["enable_agent_hooks"], true);
    let harnesses_report = first["installed_hooks"]
        .as_array()
        .expect("installed_hooks array");
    for h in ["pi", "antigravity", "codex", "claude-code", "opencode"] {
        assert!(
            harnesses_report.iter().any(|v| v == h),
            "missing installed hook {h}: {first}"
        );
    }
    let first_warnings = first["hook_warnings"]
        .as_array()
        .expect("hook_warnings array");
    assert!(
        first_warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("hooks = false")),
        "expected non-destructive Codex config.toml hint: {first}"
    );

    // Claude Code: every other top-level key + user/Herdr/Orca hooks preserved; events merged.
    let claude_after = read_json(&claude_path);
    assert_eq!(claude_after["permissions"], claude_seed["permissions"]);
    assert_eq!(claude_after["env"], claude_seed["env"]);
    assert_eq!(claude_after["model"], claude_seed["model"]);
    assert_eq!(claude_after["mcpServers"], claude_seed["mcpServers"]);
    assert_eq!(
        claude_after["hooks"]["SessionStart"][0],
        claude_seed["hooks"]["SessionStart"][0]
    );
    assert_eq!(
        claude_after["hooks"]["SessionStart"][1],
        claude_seed["hooks"]["SessionStart"][1]
    );
    assert_eq!(
        claude_after["hooks"]["Stop"][0],
        claude_seed["hooks"]["Stop"][0]
    );
    for ev in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "Notification",
        "PreCompact",
        "PostCompact",
        "Stop",
        "SessionEnd",
    ] {
        let arr = claude_after["hooks"][ev]
            .as_array()
            .unwrap_or_else(|| panic!("missing claude event {ev}: {claude_after}"));
        let marker = "orbit hook report --harness claude-code";
        let orbit_entries: Vec<&Value> = arr
            .iter()
            .filter(|e| e.to_string().contains(marker))
            .collect();
        assert_eq!(
            orbit_entries.len(),
            1,
            "claude event {ev} must have one Orbit entry: {arr:?}"
        );
        let group = orbit_entries[0];
        assert!(
            group["hooks"].as_array().is_some_and(|h| {
                h.len() == 1
                    && h[0]["type"] == "command"
                    && h[0]["timeout"] == 10
                    && h[0]["command"]
                        .as_str()
                        .is_some_and(|c| c.contains("--pid \"$PPID\"") && c.contains("|| true"))
            }),
            "claude event {ev} must use matcher-group hooks wrapper with silent fallback + $PPID: {group:?}"
        );
        if matches!(
            ev,
            "PreToolUse" | "PostToolUse" | "PermissionRequest" | "Notification"
        ) {
            assert_eq!(group["matcher"], "*", "claude event {ev} matcher: {group}");
        }
    }

    // Codex CLI: user hook entries + userKey preserved; events merged.
    let codex_after = read_json(&codex_path);
    assert_eq!(codex_after["userKey"], codex_seed["userKey"]);
    assert_eq!(
        codex_after["hooks"]["SessionStart"][0],
        codex_seed["hooks"]["SessionStart"][0]
    );
    assert_eq!(
        codex_after["hooks"]["Stop"][0],
        codex_seed["hooks"]["Stop"][0]
    );
    for ev in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "Interrupt",
        "PreCompact",
        "PostCompact",
        "Stop",
        "SessionEnd",
    ] {
        let arr = codex_after["hooks"][ev]
            .as_array()
            .unwrap_or_else(|| panic!("missing codex event {ev}: {codex_after}"));
        let marker = "orbit hook report --harness codex";
        let orbit_entries: Vec<&Value> = arr
            .iter()
            .filter(|e| e.to_string().contains(marker))
            .collect();
        assert_eq!(orbit_entries.len(), 1, "codex event {ev}");
        let group = orbit_entries[0];
        assert!(
            group["hooks"].as_array().is_some_and(|h| {
                h.len() == 1
                    && h[0]["type"] == "command"
                    && h[0]["timeout"] == 10
                    && h[0]["command"]
                        .as_str()
                        .is_some_and(|c| c.contains("--pid \"$PPID\"") && c.contains("|| true"))
            }),
            "codex event {ev} must use hooks-group wrapper with silent fallback + $PPID: {group:?}"
        );
    }

    // Antigravity: only the keyed block added; Herdr/Orca keys preserved; wrapper always prints {}.
    let agy_after = read_json(&agy_path);
    assert_eq!(agy_after["herdr-hooks"], agy_seed["herdr-hooks"]);
    assert_eq!(agy_after["orca"], agy_seed["orca"]);
    for ev in ["SessionStart", "PreInvocation", "Stop"] {
        let arr = agy_after["orbit-seat-status"][ev]
            .as_array()
            .unwrap_or_else(|| panic!("missing agy event {ev}: {agy_after}"));
        let cmd = arr[0]["command"].as_str().expect("agy hook command");
        assert!(
            cmd.contains("orbit hook report --harness antigravity"),
            "{cmd}"
        );
        assert!(
            cmd.contains("printf '{}'"),
            "agy wrapper must print {{}} on fallback: {cmd}"
        );
    }

    // Pi managed extension file.
    let pi_text = fs::read_to_string(&pi_hook).expect("pi extension written");
    for required in [
        "// managed by orbit",
        "session_start",
        "agent_start",
        "agent_end",
        "session_before_compact",
        "session_shutdown",
        "reason !== \"quit\"",
        "hasUI",
        "250",
        "process.pid",
        "\"hook\", \"report\"",
        "\"--harness\", \"pi\"",
    ] {
        assert!(
            pi_text.contains(required),
            "Pi extension template missing {required:?}"
        );
    }
    assert!(pi_text.contains(&area.home.join(".local/bin/orbit").display().to_string()));

    // OpenCode managed plugin file + ESM node --input-type=module --check syntax sanity.
    let oc_text = fs::read_to_string(&oc_hook).expect("opencode plugin written");
    for required in [
        "// managed by orbit",
        "import { spawn } from \"node:child_process\"",
        "export const OrbitSeatStatusPlugin",
        "chat.message",
        "session.status",
        "session.idle",
        "session.compacted",
        "permission.asked",
        "question.asked",
        "question.replied",
        "question.rejected",
        "parentID",
        "childSessions",
        "process.pid",
        "\"hook\", \"report\"",
        "\"--harness\", \"opencode\"",
    ] {
        assert!(
            oc_text.contains(required),
            "OpenCode plugin template missing {required:?}"
        );
    }
    assert!(oc_text.contains(&area.home.join(".local/bin/orbit").display().to_string()));
    if let Ok(version) = Command::new("node").arg("--version").output()
        && version.status.success()
    {
        let mut child = Command::new("node")
            .args(["--input-type=module", "--check"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn node --input-type=module --check");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(oc_text.as_bytes())
            .expect("pipe OpenCode plugin");
        let check = child.wait_with_output().expect("wait node check");
        assert!(
            check.status.success(),
            "node --input-type=module --check failed on OpenCode plugin: {}",
            String::from_utf8_lossy(&check.stderr)
        );
    }

    // Unrelated extensions/plugins and config.toml untouched byte-for-byte.
    assert_eq!(
        fs::read_to_string(&pi_other).unwrap(),
        "// user extension\n"
    );
    assert_eq!(fs::read_to_string(&oc_other).unwrap(), "// user plugin\n");
    assert_eq!(fs::read_to_string(&codex_toml_path).unwrap(), codex_toml);

    // 3. Second install + `orbit update --apply` are idempotent (zero duplicates, byte-stable).
    let claude_once = fs::read(&claude_path).unwrap();
    let codex_once = fs::read(&codex_path).unwrap();
    let agy_once = fs::read(&agy_path).unwrap();
    let second = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--harnesses",
            all_harnesses,
            "--skills",
            "bind-task",
            "--format",
            "json",
        ],
    ));
    assert_eq!(fs::read(&claude_path).unwrap(), claude_once);
    assert_eq!(fs::read(&codex_path).unwrap(), codex_once);
    assert_eq!(fs::read(&agy_path).unwrap(), agy_once);
    assert_eq!(fs::read_to_string(&pi_hook).unwrap(), pi_text);
    assert_eq!(fs::read_to_string(&oc_hook).unwrap(), oc_text);
    assert!(
        second.get("installed_hooks").is_none(),
        "unchanged second install must not rewrite hooks: {second}"
    );

    let staging = write_update_staging(&area, "99.2.0");
    let staging_arg = staging.to_string_lossy().into_owned();
    let updated = success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "update",
            "--apply",
            "--source-dir",
            &staging_arg,
            "--target-version",
            "99.2.0",
            "--format",
            "json",
        ],
    ));
    assert_eq!(updated["applied"], true);
    let hints = updated["hook_reload_hints"].as_array().unwrap();
    assert_eq!(hints.len(), 5);
    assert!(
        hints
            .iter()
            .any(|v| v.as_str().unwrap().contains("/reload"))
    );
    assert_eq!(fs::read(&claude_path).unwrap(), claude_once);
    assert_eq!(fs::read(&codex_path).unwrap(), codex_once);
    assert_eq!(fs::read(&agy_path).unwrap(), agy_once);
    assert_eq!(fs::read_to_string(&codex_toml_path).unwrap(), codex_toml);

    // 4. Uninstall dry-run mutates nothing; real uninstall strips ONLY Orbit entries/files.
    let uninstall_dry = success_json(&orbit_in(
        &area,
        &area.home,
        &["uninstall", "--dry-run", "--format", "json"],
    ));
    assert_eq!(uninstall_dry["dry_run"], true);
    assert!(pi_hook.exists());
    assert!(oc_hook.exists());
    assert_eq!(fs::read(&claude_path).unwrap(), claude_once);

    let uninstall = success_json(&orbit_in(
        &area,
        &area.home,
        &["uninstall", "--yes", "--format", "json"],
    ));
    assert_eq!(read_json(&claude_path), claude_seed);
    assert_eq!(read_json(&codex_path), codex_seed);
    assert_eq!(read_json(&agy_path), agy_seed);
    assert!(!pi_hook.exists(), "managed Pi extension removed");
    assert!(!oc_hook.exists(), "managed OpenCode plugin removed");
    assert_eq!(
        fs::read_to_string(&pi_other).unwrap(),
        "// user extension\n"
    );
    assert_eq!(fs::read_to_string(&oc_other).unwrap(), "// user plugin\n");
    assert_eq!(fs::read_to_string(&codex_toml_path).unwrap(), codex_toml);
    let removed = uninstall["removed_paths"]
        .as_array()
        .expect("removed_paths");
    assert!(
        removed
            .iter()
            .any(|p| p.as_str() == Some(pi_hook.to_string_lossy().as_ref()))
    );
    let updated_paths = uninstall["updated_paths"]
        .as_array()
        .expect("updated_paths");
    assert!(
        updated_paths
            .iter()
            .any(|p| p.as_str() == Some(claude_path.to_string_lossy().as_ref()))
    );
    assert!(
        updated_paths
            .iter()
            .any(|p| p.as_str() == Some(codex_path.to_string_lossy().as_ref()))
    );
    assert!(
        updated_paths
            .iter()
            .any(|p| p.as_str() == Some(agy_path.to_string_lossy().as_ref()))
    );

    // 5. Corrupt JSON fail-safe: warn and leave every file byte-for-byte untouched.
    let corrupt = TempArea::new("hook-corrupt");
    fs::create_dir_all(corrupt.home.join(".claude")).unwrap();
    fs::create_dir_all(corrupt.home.join(".codex")).unwrap();
    fs::create_dir_all(corrupt.home.join(".gemini/config")).unwrap();
    let corrupt_claude = corrupt.home.join(".claude/settings.json");
    let corrupt_codex = corrupt.home.join(".codex/hooks.json");
    let corrupt_agy = corrupt.home.join(".gemini/config/hooks.json");
    let bad_bytes = b"{ this is not json";
    fs::write(&corrupt_claude, bad_bytes).unwrap();
    fs::write(&corrupt_codex, "[]").unwrap();
    fs::write(&corrupt_agy, bad_bytes).unwrap();
    let codex_arr_bytes = fs::read(&corrupt_codex).unwrap();
    let corrupt_report = success_json(&orbit_in(
        &corrupt,
        &corrupt.home,
        &[
            "install",
            "--global",
            "--yes",
            "--harnesses",
            "claude-code,codex,antigravity",
            "--skills",
            "bind-task",
            "--format",
            "json",
        ],
    ));
    let warnings = corrupt_report["hook_warnings"]
        .as_array()
        .expect("hook_warnings for corrupt JSON");
    assert!(
        warnings.len() >= 3,
        "expected warnings for all 3 corrupt files: {corrupt_report}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains(".claude/settings.json"))
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains(".codex/hooks.json"))
    );
    assert!(warnings.iter().any(|w| {
        w.as_str()
            .unwrap_or("")
            .contains(".gemini/config/hooks.json")
    }));
    assert_eq!(fs::read(&corrupt_claude).unwrap(), bad_bytes);
    assert_eq!(fs::read(&corrupt_codex).unwrap(), codex_arr_bytes);
    assert_eq!(fs::read(&corrupt_agy).unwrap(), bad_bytes);

    // 6. `--no-hooks` opt-out skips hook writes and is preserved across `orbit update`.
    let opt = TempArea::new("hook-optout");
    fs::create_dir_all(opt.home.join(".claude")).unwrap();
    let opt_claude = opt.home.join(".claude/settings.json");
    write_json(&opt_claude, &claude_seed);
    let opt_install = success_json(&orbit_in(
        &opt,
        &opt.home,
        &[
            "install",
            "--global",
            "--yes",
            "--no-hooks",
            "--harnesses",
            "claude-code,pi",
            "--skills",
            "bind-task",
            "--format",
            "json",
        ],
    ));
    assert_eq!(opt_install["enable_agent_hooks"], false);
    assert_eq!(read_json(&opt_claude), claude_seed);
    assert!(
        !opt.home
            .join(".pi/agent/extensions/orbit-seat-status.ts")
            .exists()
    );
    let opt_settings = read_json(&opt.config_dir.join("settings.json"));
    assert_eq!(opt_settings["enable_agent_hooks"], false);

    let opt_staging = write_update_staging(&opt, "99.2.1");
    let opt_staging_arg = opt_staging.to_string_lossy().into_owned();
    let opt_updated = success_json(&orbit_in(
        &opt,
        &opt.home,
        &[
            "update",
            "--apply",
            "--source-dir",
            &opt_staging_arg,
            "--target-version",
            "99.2.1",
            "--format",
            "json",
        ],
    ));
    assert_eq!(opt_updated["applied"], true);
    assert!(opt_updated.get("hook_reload_hints").is_none());
    assert_eq!(read_json(&opt_claude), claude_seed);
    assert!(
        !opt.home
            .join(".pi/agent/extensions/orbit-seat-status.ts")
            .exists()
    );
    let opt_settings_after = read_json(&opt.config_dir.join("settings.json"));
    assert_eq!(opt_settings_after["enable_agent_hooks"], false);
}

#[test]
fn scenario_11_hook_report_end_to_end_all_five_harnesses_and_doctor_diagnostics() {
    let area = TempArea::new("hook-report");
    let repo = area.base.join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let repo_str = repo.to_string_lossy().into_owned();
    success_json(&orbit_in(
        &area,
        &repo,
        &[
            "init",
            "--harnesses",
            "pi,antigravity,codex,claude-code,opencode",
            "--format",
            "json",
        ],
    ));
    success_json(&orbit_in(
        &area,
        &repo,
        &[
            "init-task",
            "--task",
            "hooks_e2e",
            "--goal",
            "hook report e2e",
            "--by",
            "planner/p1",
            "--format",
            "json",
        ],
    ));

    let status_path = repo.join(".orbit/seat-status/hooks_e2e/executor.json");
    let seat_pid = std::process::id().to_string();
    let bind_seat = |harness: &str| {
        success_json(&orbit_root(
            &area,
            &repo,
            &[
                "bind",
                "--task",
                "hooks_e2e",
                "--role",
                "executor",
                "--session",
                "executor/hook1",
                "--harness",
                harness,
                "--transport",
                "external_card",
                "--pid",
                &seat_pid,
                "--cwd",
                &repo_str,
                "--replace",
                "--format",
                "json",
            ],
        ));
    };

    let hook_report = |harness: &str, payload: &str| -> Output {
        orbit_stdin(
            &area,
            &repo,
            &["--root", &repo_str, "hook", "report", "--harness", harness],
            payload,
        )
    };
    let assert_status = |expected_harness: &str, expected_state: &str, expected_event: &str| {
        let status = read_json(&status_path);
        assert_eq!(status["state"], expected_state, "status: {status}");
        assert_eq!(status["source"], "hook", "status: {status}");
        assert_eq!(status["last_event"], expected_event, "status: {status}");
        assert_eq!(status["harness"], expected_harness, "status: {status}");
    };

    // Antigravity: always prints `{}` and maps PreInvocation -> working, Stop -> idle.
    bind_seat("antigravity");
    let agy_working = hook_report("antigravity", r#"{"hookEventName":"PreInvocation"}"#);
    assert_exit(&agy_working, 0);
    assert_eq!(String::from_utf8_lossy(&agy_working.stdout).trim(), "{}");
    assert_status("antigravity", "working", "PreInvocation");
    let agy_stop = hook_report("agy", r#"{"hookEventName":"Stop"}"#);
    assert_exit(&agy_stop, 0);
    assert_eq!(String::from_utf8_lossy(&agy_stop.stdout).trim(), "{}");
    assert_status("antigravity", "idle", "stop");

    // Pi: session_start / agent_start / agent_end / compact / post-compact idle payloads.
    bind_seat("pi");
    let pi_start = hook_report("pi", r#"{"hook_event_name":"SessionStart"}"#);
    assert_exit(&pi_start, 0);
    assert!(String::from_utf8_lossy(&pi_start.stdout).trim().is_empty());
    assert_status("pi", "idle", "session_start");
    assert_exit(
        &hook_report("pi", r#"{"hook_event_name":"agent_start"}"#),
        0,
    );
    assert_status("pi", "working", "agent_start");
    assert_exit(
        &hook_report("pi", r#"{"hook_event_name":"session_before_compact"}"#),
        0,
    );
    assert_status("pi", "working", "compact");
    // Post-compact idle keeps the `compact` marker so the watchdog can surface
    // `stalled after compact` if the owner never resumes working.
    assert_exit(&hook_report("pi", r#"{"hook_event_name":"agent_end"}"#), 0);
    assert_status("pi", "idle", "compact");
    assert_exit(
        &hook_report(
            "pi",
            r#"{"hook_event_name":"session_compact","state":"idle"}"#,
        ),
        0,
    );
    assert_status("pi", "idle", "compact");
    assert_exit(
        &hook_report("pi", r#"{"hook_event_name":"agent_start"}"#),
        0,
    );
    assert_exit(
        &hook_report("pi", r#"{"hook_event_name":"session_before_compact"}"#),
        0,
    );
    assert_exit(
        &hook_report(
            "pi",
            r#"{"hook_event_name":"session_compact","state":"working"}"#,
        ),
        0,
    );
    assert_status("pi", "working", "session_compact");
    assert_exit(&hook_report("pi", r#"{"hook_event_name":"agent_end"}"#), 0);
    // A fresh working turn clears the post-compact marker.
    assert_exit(
        &hook_report("pi", r#"{"hook_event_name":"agent_start"}"#),
        0,
    );
    assert_status("pi", "working", "agent_start");
    assert_exit(&hook_report("pi", r#"{"hook_event_name":"agent_end"}"#), 0);
    assert_status("pi", "idle", "stop");

    // Codex: UserPromptSubmit -> working, PermissionRequest -> blocked, Stop/SessionEnd -> idle.
    bind_seat("codex");
    assert_exit(
        &hook_report("codex", r#"{"hook_event_name":"UserPromptSubmit"}"#),
        0,
    );
    assert_status("codex", "working", "UserPromptSubmit");
    assert_exit(
        &hook_report("codex", r#"{"hook_event_name":"PermissionRequest"}"#),
        0,
    );
    assert_status("codex", "blocked", "PermissionRequest");
    assert_exit(&hook_report("codex", r#"{"hook_event_name":"Stop"}"#), 0);
    assert_status("codex", "idle", "stop");
    assert_exit(
        &hook_report("codex", r#"{"hook_event_name":"SessionEnd"}"#),
        0,
    );
    assert_status("codex", "idle", "session_end");

    // Claude Code: subagent events ignored; PermissionRequest -> blocked; compact -> idle compact.
    bind_seat("claude-code");
    assert_exit(
        &hook_report("claude-code", r#"{"hook_event_name":"UserPromptSubmit"}"#),
        0,
    );
    assert_status("claude-code", "working", "UserPromptSubmit");
    let before_subagent = read_json(&status_path);
    assert_exit(
        &hook_report(
            "claude-code",
            r#"{"hook_event_name":"SubagentStop","agent_id":"sub-1"}"#,
        ),
        0,
    );
    assert_eq!(read_json(&status_path), before_subagent);
    assert_exit(
        &hook_report("claude-code", r#"{"hook_event_name":"PermissionRequest"}"#),
        0,
    );
    assert_status("claude-code", "blocked", "PermissionRequest");
    assert_exit(
        &hook_report(
            "claude-code",
            r#"{"hook_event_name":"SessionStart","source":"compact"}"#,
        ),
        0,
    );
    assert_status("claude-code", "idle", "compact");

    // OpenCode: adapter-mapped payloads (chat.message->UserPromptSubmit, permission/question, idle).
    bind_seat("opencode");
    assert_exit(
        &hook_report("opencode", r#"{"hook_event_name":"UserPromptSubmit"}"#),
        0,
    );
    assert_status("opencode", "working", "UserPromptSubmit");
    assert_exit(
        &hook_report("opencode", r#"{"hook_event_name":"PermissionRequest"}"#),
        0,
    );
    assert_status("opencode", "blocked", "PermissionRequest");
    // permission/question reply resumes Working.
    assert_exit(
        &hook_report("opencode", r#"{"hook_event_name":"working"}"#),
        0,
    );
    assert_status("opencode", "working", "working");
    assert_exit(
        &hook_report(
            "opencode",
            r#"{"hook_event_name":"session.compacted","state":"working"}"#,
        ),
        0,
    );
    assert_status("opencode", "working", "compact");
    assert_exit(
        &hook_report("opencode", r#"{"hook_event_name":"PreToolUse"}"#),
        0,
    );
    assert_status("opencode", "working", "PreToolUse");
    assert_exit(&hook_report("opencode", r#"{"hook_event_name":"idle"}"#), 0);
    assert_status("opencode", "idle", "idle");
    assert_exit(
        &hook_report("opencode", r#"{"hook_event_name":"session.compacted"}"#),
        0,
    );
    assert_status("opencode", "idle", "compact");

    // Doctor diagnostics: read-only hook health for configured harnesses + Codex config hint.
    fs::create_dir_all(area.home.join(".codex")).unwrap();
    let codex_cfg = area.home.join(".codex/config.toml");
    let cfg_text = "[features]\nhooks = false\n";
    fs::write(&codex_cfg, cfg_text).unwrap();
    success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--harnesses",
            "pi,antigravity,codex,claude-code,opencode",
            "--skills",
            "bind-task",
            "--format",
            "json",
        ],
    ));
    let check = |exit| {
        let output = orbit_root(&area, &repo, &["doctor", "--format", "json"]);
        assert_exit(&output, exit);
        let report = stdout_json(&output);
        assert_eq!(report["ok"], exit == 0);
        report
    };
    let doctor = check(1);
    assert!(doctor["issues"].to_string().contains("hooks = false"));
    let hooks = doctor["harness_hooks"]
        .as_array()
        .expect("harness_hooks array");
    for h in ["pi", "antigravity", "codex", "claude-code", "opencode"] {
        let entry = hooks
            .iter()
            .find(|e| e["harness"] == h)
            .unwrap_or_else(|| panic!("missing doctor hook health for {h}: {doctor}"));
        assert_eq!(entry["status"], "installed", "entry for {h}: {entry}");
    }
    assert!(
        doctor["hook_warnings"]
            .as_array()
            .expect("hook_warnings")
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("hooks = false")),
        "doctor must flag Codex hooks = false: {doctor}"
    );
    assert_eq!(fs::read_to_string(&codex_cfg).unwrap(), cfg_text);

    fs::write(&codex_cfg, "[features]\nhooks = true\n").unwrap();
    check(0);
    // Removing the Pi extension makes doctor report it missing (read-only, no writes).
    let pi_hook = area.home.join(".pi/agent/extensions/orbit-seat-status.ts");
    fs::remove_file(&pi_hook).unwrap();
    let doctor_missing = check(1);
    assert!(
        doctor_missing["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue
                .as_str()
                .is_some_and(|s| s.contains("pi") && s.contains("missing")))
    );
    assert!(!pi_hook.exists(), "doctor must never reinstall hooks");
    assert!(
        doctor_missing["harness_hooks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["harness"] == "pi" && e["status"] == "missing"),
        "doctor must report missing Pi hook: {doctor_missing}"
    );
    let doctor_text = orbit_root(&area, &repo, &["doctor", "--format", "text"]);
    assert_exit(&doctor_text, 1);
    let doctor_text = String::from_utf8_lossy(&doctor_text.stdout);
    assert!(doctor_text.contains("HOOK: pi [missing]"), "{doctor_text}");
    success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--harnesses",
            "pi,codex",
            "--no-hooks",
            "--format",
            "json",
        ],
    ));
    fs::write(&codex_cfg, cfg_text).unwrap();
    let opted_out = check(0);
    assert!(
        opted_out["harness_hooks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["harness"] == "pi" && e["status"] == "missing")
    );
}

#[cfg(feature = "daemon")]
#[test]
fn applied_update_restarts_only_running_registered_daemons() {
    let area = TempArea::new("update-restart");
    let version = env!("CARGO_PKG_VERSION");
    let staging = write_update_staging(&area, version);
    let bin_name = if cfg!(windows) { "orbit.exe" } else { "orbit" };
    let binary = fs::read(orbit_bin()).unwrap();
    fs::write(staging.join(bin_name), &binary).unwrap();
    fs::write(
        staging.join("SHA256SUMS"),
        format!("{}  {bin_name}\n", sha256_hex_bytes(&binary)),
    )
    .unwrap();
    let active = area.base.join("active");
    let idle = area.base.join("idle");
    for dir in [&active, &idle] {
        fs::create_dir_all(dir.join(".orbit")).unwrap();
    }
    fs::create_dir_all(&area.config_dir).unwrap();
    let repos=[&active,&idle].map(|root|json!({"root":root,"harnesses":["pi"],"vendored":false,"initialized_at":"2027-01-01 00:00"}));
    write_json(
        &area.config_dir.join("repos.json"),
        &json!({"schema_version":1,"repos":repos}),
    );
    let initial = success_json(&orbit_root(
        &area,
        &active,
        &["daemon", "start", "--background", "--format", "json"],
    ));
    let applied = orbit_in(
        &area,
        &area.home,
        &[
            "update",
            "--apply",
            "--source-dir",
            staging.to_str().unwrap(),
            "--format",
            "json",
        ],
    );
    let stopped = success_json(&orbit_root(
        &area,
        &active,
        &["daemon", "stop", "--format", "json"],
    ));
    let report = success_json(&applied);
    assert_eq!(report["restarted_daemons"], json!([active]));
    assert_eq!(stopped["stopped"], true);
    assert_ne!(initial["pid"], stopped["pid"]);
    assert!(!idle.join(".orbit/daemon/pid.json").exists());
}

#[test]
fn scenario_12_config_template_jsonc_and_install_preserves_tui_settings() {
    let area = TempArea::new("config-template");

    // 1. `orbit config template --format text` prints valid commented JSONC that parses cleanly.
    let printed = orbit_in(
        &area,
        &area.home,
        &["config", "template", "--format", "text"],
    );
    assert_exit(&printed, 0);
    let tpl_text = String::from_utf8_lossy(&printed.stdout);
    assert!(tpl_text.contains("// === General ==="));
    assert!(tpl_text.contains("// === TUI ==="));
    assert!(tpl_text.contains("\"keybindings\""));
    let parsed_tpl: orbit_core::settings::GlobalSettingsV5 =
        orbit_core::settings::parse_jsonc_str(&tpl_text).expect("printed template must parse");
    assert_eq!(parsed_tpl.tui.narrow_auto_collapse_cols, Some(90));
    assert_eq!(parsed_tpl.tui.board_click_enters_terminal, Some(false));

    // 2. `orbit config template --write --format json` writes share/settings.example.jsonc.
    let written = success_json(&orbit_in(
        &area,
        &area.home,
        &["config", "template", "--write", "--format", "json"],
    ));
    assert_eq!(written["written"], true);
    let example_path = area.config_dir.join("share/settings.example.jsonc");
    assert!(
        example_path.is_file(),
        "expected {}",
        example_path.display()
    );

    // 3. Seed a JSONC settings.json with custom tui.theme, tui.borders, and tui.keybindings,
    //    verify `--write --path settings.json` refuses without `--force`, and verify
    //    `orbit install --global` preserves all TUI fields without dropping them.
    fs::create_dir_all(&area.config_dir).unwrap();
    let settings_path = area.config_dir.join("settings.json");
    fs::write(
        &settings_path,
        r#"{
          // User hand-commented global config
          "schema_version": 1,
          "orbit_version": "0.3.7-rc.6",
          "harnesses": ["pi"],
          "skills": ["create-task"],
          "tui": {
            "theme": "light",
            "borders": "none",
            "narrow_auto_collapse_cols": 104,
            "board_click_enters_terminal": true,
            "keybindings": { "toggle_sidebar": "g" }
          },
          "updated_at": "2027-01-02 12:00",
        }"#,
    )
    .unwrap();

    let refused = orbit_in(
        &area,
        &area.home,
        &[
            "config",
            "template",
            "--write",
            "--path",
            settings_path.to_str().unwrap(),
            "--format",
            "json",
        ],
    );
    assert_ne!(
        refused.status.code(),
        Some(0),
        "must refuse overwriting existing settings.json without --force"
    );

    success_json(&orbit_in(
        &area,
        &area.home,
        &[
            "install",
            "--global",
            "--yes",
            "--no-hooks",
            "--harnesses",
            "pi",
            "--format",
            "json",
        ],
    ));
    let saved_after: orbit_core::settings::GlobalSettingsV5 =
        orbit_core::settings::parse_jsonc_slice(&fs::read(&settings_path).unwrap()).unwrap();
    assert_eq!(saved_after.tui.theme.as_deref(), Some("light"));
    assert_eq!(saved_after.tui.borders.as_deref(), Some("none"));
    assert_eq!(saved_after.tui.narrow_auto_collapse_cols, Some(104));
    assert_eq!(saved_after.tui.board_click_enters_terminal, Some(true));
    assert_eq!(
        saved_after.tui.keybindings.toggle_sidebar.as_deref(),
        Some("g")
    );
    assert!(example_path.is_file());
}
