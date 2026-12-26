//! Systematic multi-task Board & Left Rail synchronization tests.
//!
//! Covers all live coordination scenes:
//! 1. Unselected background `tmux_pane` task working while TUI is unfocused
//! 2. Unselected background task transitioning `ready` -> `review` (`ACTIVE` -> `NEEDS YOU`)
//! 3. Large >40 KiB JSONL transcript tool-result line (no 32 KiB tail truncation)
//! 4. Cross-task isolation between claimed ACP seats and unclaimed `tmux_pane` seats in the same cwd
//! 5. ASCII orbital spinner (`| / - \`) and zero-redraw freeze when all tasks return to idle
//! 6. Stale `orbitd` / dead PID ghost-working cleanup
//! 7. Multi-task pre-computed stage badges (`done`, `3/5`, `ready`) & narrow-rail safety

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use orbit_core::storage::{
    CreateTaskRequest, HandoffV5Request, JsonlDirStorage, OpenMode, Storage,
};
use orbit_core::v5::schema::WorkState;
use orbit_core::v5::sessions::{BindRoleRequest, TransportKind, bind_role};
use orbit_tui::app::{AppAction, AppEvent, AppState};
use orbit_tui::i18n::UiLang;
use orbit_tui::symbols::SymbolSet;
use orbit_tui::v5_adapter::{RoleActivity, compute_watch_signature, load_status_auto};
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

static COUNTER: AtomicU64 = AtomicU64::new(0);
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempRepo {
    dir: PathBuf,
}

impl TempRepo {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "orbit_rail_sync_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".orbit/tasks")).unwrap();
        fs::create_dir_all(dir.join(".orbit/shared")).unwrap();
        fs::write(dir.join("ORBIT.md"), "# ORBIT\n").unwrap();
        fs::write(
            dir.join(".orbit/shared/README.md"),
            "# Shared\n\n<!-- orbit:claims:start -->\n<!-- orbit:claims:end -->\n",
        )
        .unwrap();
        fs::write(dir.join(".orbit/tasks/README.md"), "# Tasks\n").unwrap();
        let dir = fs::canonicalize(&dir).unwrap_or(dir);
        Self { dir }
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn render_text(state: &AppState, w: u16, h: u16) -> String {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| views::render(state, f)).unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn pi_slug(cwd: &Path) -> String {
    let s = cwd.to_string_lossy();
    format!("--{}--", s.trim().trim_matches('/').replace('/', "-"))
}

#[test]
fn unselected_background_task_syncs_working_triage_buckets_and_large_transcripts() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("unselected_bg");
    let fake_home = repo.dir.join("home");
    let pi_dir = fake_home
        .join(".pi/agent/sessions")
        .join(pi_slug(&repo.dir));
    fs::create_dir_all(&pi_dir).unwrap();
    let agy_dir =
        fake_home.join(".gemini/antigravity-cli/brain/agy_claimed/.system_generated/logs");
    fs::create_dir_all(&agy_dir).unwrap();

    // Seed Task A (`task_review`, in NEEDS YOU) and Task B (`task_bg`, ready in ACTIVE).
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req_a = CreateTaskRequest::simple("task_review", "Review task", "planner/p-acp");
    req_a.workspace = repo.dir.display().to_string();
    req_a.stage = "02_done".to_string();
    rw.create_task(req_a).unwrap();
    rw.apply_handoff(HandoffV5Request {
        task_id: "task_review".to_string(),
        actor: "planner/p-acp".to_string(),
        next: Some("Human: sign off".to_string()),
        state: Some(WorkState::Review),
        stage: None,
        msg: "Ready for review".to_string(),
        blocked_by: None,
        evidence: Vec::new(),
        expected_revision: None,
        op_id: None,
        inbox_target_role: None,
    })
    .unwrap();

    let mut req_b = CreateTaskRequest::simple("task_bg", "Background tmux task", "planner/p-tmux");
    req_b.workspace = repo.dir.display().to_string();
    req_b.stage = "01_spec".to_string();
    rw.create_task(req_b).unwrap();
    drop(rw);

    // Add stage files for both tasks.
    let stages_a = repo.dir.join(".orbit/tasks/task_review/stages");
    fs::create_dir_all(&stages_a).unwrap();
    fs::write(stages_a.join("01_init.md"), "# Stage 01\n").unwrap();
    fs::write(
        stages_a.join("02_done.md"),
        "# Stage 02\n\n- **Status:** completed\n- **Progress:** 3/3 slices\n",
    )
    .unwrap();
    let stages_b = repo.dir.join(".orbit/tasks/task_bg/stages");
    fs::create_dir_all(&stages_b).unwrap();
    fs::write(
        stages_b.join("01_spec.md"),
        "# Stage 01\n\n- **Status:** running\n- **Progress:** 2/5 slices\n",
    )
    .unwrap();

    // Bind Task A (`acp` claiming `agy_claimed` + `pi_claimed`) and Task B (`tmux_pane`, unclaimed).
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "task_review".to_string(),
            role: "planner".to_string(),
            session_id: "planner/p-acp".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::Acp,
            handle: None,
            acp_session_id: Some("agy_claimed".to_string()),
            cwd: Some(repo.dir.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "task_review".to_string(),
            role: "executor".to_string(),
            session_id: "executor/e-acp".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::Acp,
            handle: None,
            acp_session_id: Some("pi_claimed".to_string()),
            cwd: Some(repo.dir.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "task_bg".to_string(),
            role: "executor".to_string(),
            session_id: "executor/e-tmux".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::TmuxPane,
            handle: Some("%14".to_string()),
            acp_session_id: None,
            cwd: Some(repo.dir.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(std::process::id()),
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();

    let prev_home = std::env::var_os("ORBIT_HOME");
    unsafe {
        std::env::set_var("ORBIT_HOME", &fake_home);
    }

    // Start with `task_review` selected and TUI UNFOCUSED (`FocusLost`).
    let status = load_status_auto(&repo.dir).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("task_review".into()),
        false,
        false,
        (130, 38),
    );
    app.expanded_tasks.insert("task_review".to_string());
    app.expanded_stages.insert("task_review".to_string());
    app.expanded_tasks.insert("task_bg".to_string());
    app.expanded_stages.insert("task_bg".to_string());
    app.reduce(AppEvent::FocusLost);

    // Initially all seats are idle -> `anim_frame` stays frozen on TickLog.
    let f0 = app.anim_frame;
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.anim_frame, f0,
        "idle workspace must not advance anim_frame"
    );

    // Scene 1 + Scene 3: Unselected `task_bg`'s Pi tmux session writes a LARGE (>48 KiB)
    // toolResult JSONL line! Previously 32 KiB tail read truncated this and missed `working`.
    let huge_payload = "x".repeat(48 * 1024);
    let bg_pi_file = pi_dir.join("2026-12-26_bg_unclaimed.jsonl");
    fs::write(
        &bg_pi_file,
        format!(
            "{{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\",\"content\":\"{huge_payload}\"}}}}\n"
        ),
    )
    .unwrap();

    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live
            .get("task_bg")
            .and_then(|s| s.runtime.role_activity.get("executor"))
            .copied(),
        Some(RoleActivity::Working),
        "unselected tmux_pane task must detect working even on >48 KiB JSONL line while unfocused"
    );
    assert_eq!(
        app.task_live
            .get("task_review")
            .and_then(|s| s.runtime.role_activity.get("executor"))
            .copied(),
        Some(RoleActivity::Idle),
        "selected ACP task must remain idle when only unclaimed tmux transcript is active"
    );
    assert!(
        app.anim_frame > f0,
        "anim_frame must advance when ANY task (even unselected) is working"
    );

    let screen = render_text(&app, 130, 38);
    let bg_line = screen
        .lines()
        .skip(3)
        .find(|l| l.contains("task_bg"))
        .expect("task_bg rail row");
    let expected_spin = SymbolSet::unicode().working_spinner(app.anim_frame);
    assert!(
        bg_line.contains(expected_spin) && bg_line.contains("working"),
        "unselected working task in Left Rail must render animated spinner + `working`, got: {bg_line:?}"
    );
    // Stage badges for BOTH tasks render accurately (zero-IO from pre-computed `task_live`).
    let s_bg_01 = screen
        .lines()
        .find(|l| l.contains("01_spec.md"))
        .expect("task_bg stage 01");
    assert!(
        s_bg_01.contains("2/5│"),
        "expected 2/5 flush against left module divider, got: {s_bg_01:?}"
    );
    let s_a_02 = screen
        .lines()
        .find(|l| l.contains("02_done.md"))
        .expect("task_review stage 02");
    assert!(
        s_a_02.contains("done│"),
        "expected done flush against left module divider, got: {s_a_02:?}"
    );

    // Fast TickAnim advances anim_frame cleanly without extra disk I/O while working.
    let before_anim = app.anim_frame;
    app.reduce(AppEvent::TickAnim);
    assert_eq!(app.anim_frame, before_anim + 1);

    // Scene 4: Both tasks work simultaneously (Task A's Antigravity ACP writes USER_INPUT).
    fs::write(
        agy_dir.join("transcript.jsonl"),
        "{\"type\":\"USER_INPUT\",\"status\":\"RUNNING\"}\n",
    )
    .unwrap();
    app.reduce(AppEvent::TickLog);
    assert!(app.task_live["task_review"].is_working());
    assert!(app.task_live["task_bg"].is_working());

    // Task B finishes (`stopReason: stop`) AND hands off to `review` ->
    // Scene 2: `task_bg` returns to Idle AND moves from `ACTIVE` to `NEEDS YOU` on TickLog!
    fs::write(
        &bg_pi_file,
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"stopReason\":\"stop\"}}\n",
    )
    .unwrap();
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    rw.apply_handoff(HandoffV5Request {
        task_id: "task_bg".to_string(),
        actor: "executor/e-tmux".to_string(),
        next: Some("Human: verify stage 01".to_string()),
        state: Some(WorkState::Review),
        stage: None,
        msg: "Stage 01 ready for review".to_string(),
        blocked_by: None,
        evidence: Vec::new(),
        expected_revision: None,
        op_id: None,
        inbox_target_role: None,
    })
    .unwrap();
    drop(rw);

    app.reduce(AppEvent::TickLog);
    assert!(!app.task_live["task_bg"].is_working());
    assert!(app.task_live["task_review"].is_working());
    let (attention, active, _) = app.classified_tasks();
    assert!(
        attention.iter().any(|t| t.task == "task_bg"),
        "idle background task_bg transitioning to review must move into NEEDS YOU automatically"
    );
    assert!(
        active.iter().any(|t| t.task == "task_review"),
        "live working task_review must sit in ACTIVE while its agent is running"
    );

    // Scene 5: ASCII spinner + narrow terminal (84 cols -> rail_w=20) + Chinese UI badge safety.
    app.ascii = true;
    app.lang = UiLang::Zh;
    app.reduce(AppEvent::Resize(84, 38));
    let f_ascii = app.anim_frame;
    let ascii_screen = render_text(&app, 84, 38);
    let rev_line = ascii_screen
        .lines()
        .skip(3)
        .find(|l| {
            let left: String = l.chars().take(20).collect();
            left.contains("working")
        })
        .expect("task_review narrow rail line with unclipped working");
    let rev_left: String = rev_line.chars().take(20).collect();
    assert!(
        rev_left.contains(SymbolSet::ascii().working_spinner(f_ascii))
            && rev_left.contains("working"),
        "ASCII mode must render ASCII spinner frame + working even on narrow Rail, got: {rev_left:?}"
    );
    let zh_stage_line = ascii_screen
        .lines()
        .find(|l| {
            let compact: String = l.chars().take(20).filter(|c| !c.is_whitespace()).collect();
            compact.contains("已完成")
        })
        .expect("narrow Rail in Chinese mode must still render unclipped 已完成 badge");
    assert!(zh_stage_line.contains("0"));

    // Stop Task A too -> all idle, anim_frame freezes completely.
    fs::write(
        agy_dir.join("transcript.jsonl"),
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[]}\n",
    )
    .unwrap();
    app.reduce(AppEvent::TickLog);
    assert!(!app.has_working_role());
    let frozen = app.anim_frame;
    app.reduce(AppEvent::TickLog);
    app.reduce(AppEvent::TickAnim);
    assert_eq!(
        app.anim_frame, frozen,
        "anim_frame must freeze on both TickLog and TickAnim once all tasks return to idle"
    );

    unsafe {
        if let Some(v) = prev_home {
            std::env::set_var("ORBIT_HOME", v);
        } else {
            std::env::remove_var("ORBIT_HOME");
        }
    }
}

#[test]
fn dead_tmux_pid_never_shows_ghost_working() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("dead_pid");
    let fake_home = repo.dir.join("home");
    let pi_dir = fake_home
        .join(".pi/agent/sessions")
        .join(pi_slug(&repo.dir));
    fs::create_dir_all(&pi_dir).unwrap();

    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("dead_task", "Dead PID test", "planner/p1");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);

    // Spawn and immediately reap a child process to obtain a guaranteed dead PID.
    let dead_pid = {
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .unwrap();
        let pid = child.id();
        let _ = child.wait();
        pid
    };
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "dead_task".to_string(),
            role: "executor".to_string(),
            session_id: "executor/dead-tmux".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::TmuxPane,
            handle: Some("%99".to_string()),
            acp_session_id: None,
            cwd: Some(repo.dir.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: Some(dead_pid),
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();

    let prev_home = std::env::var_os("ORBIT_HOME");
    unsafe {
        std::env::set_var("ORBIT_HOME", &fake_home);
    }

    // Even if an unclaimed Pi transcript looks active, an EXITED seat PID must stay Exited (not Working).
    fs::write(
        pi_dir.join("2026-12-26_active.jsonl"),
        "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
    )
    .unwrap();
    let status = load_status_auto(&repo.dir).unwrap();
    let app = AppState::new(
        repo.dir.clone(),
        status,
        Some("dead_task".into()),
        false,
        false,
        (120, 32),
    );
    assert_eq!(
        app.task_live["dead_task"]
            .runtime
            .role_activity
            .get("executor")
            .copied(),
        Some(RoleActivity::Exited),
        "dead tmux PID must stay Exited and never show ghost Working"
    );
    assert!(!app.has_working_role());
    // Even if task state is `running`, an exited seat must NOT render a ghost `working` spinner in Rail.
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    rw.apply_handoff(HandoffV5Request {
        task_id: "dead_task".to_string(),
        actor: "executor/dead-tmux".to_string(),
        next: Some("executor/dead-tmux — crashed".to_string()),
        state: Some(WorkState::Running),
        stage: None,
        msg: "Mark running with dead PID".to_string(),
        blocked_by: None,
        evidence: Vec::new(),
        expected_revision: None,
        op_id: None,
        inbox_target_role: None,
    })
    .unwrap();
    drop(rw);
    let mut app_mut = app;
    app_mut.reduce(AppEvent::TickLog);
    assert!(!app_mut.has_working_role());
    let rail_screen = render_text(&app_mut, 120, 32);
    let dead_line = rail_screen
        .lines()
        .skip(3)
        .find(|l| l.contains("dead_task"))
        .expect("dead_task rail row");
    assert!(
        !dead_line.contains("working"),
        "running task with exited seat must NOT show ghost working in Rail, got: {dead_line:?}"
    );

    unsafe {
        if let Some(v) = prev_home {
            std::env::set_var("ORBIT_HOME", v);
        } else {
            std::env::remove_var("ORBIT_HOME");
        }
    }
}

#[test]
fn scene8_and_scene9_multi_seat_ambiguity_guard_ask_question_and_unfocused_new_task() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("scene89");
    let fake_home = repo.dir.join("_fake_home");
    let agy_a_dir = fake_home.join(".gemini/antigravity-cli/brain/conv-a/.system_generated/logs");
    let agy_b_dir = fake_home.join(".gemini/antigravity-cli/brain/conv-b/.system_generated/logs");
    fs::create_dir_all(&agy_a_dir).unwrap();
    fs::create_dir_all(&agy_b_dir).unwrap();

    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    for tid in ["task_ci", "task_tr"] {
        let mut req = CreateTaskRequest::simple(tid, format!("Goal for {tid}"), "planner/agy-tmux");
        req.workspace = repo.dir.display().to_string();
        rw.create_task(req).unwrap();
    }
    drop(rw);

    // Bind BOTH tasks to Antigravity `tmux_pane` seats WITHOUT `acp_session_id`.
    for (tid, pane) in [("task_ci", "%11"), ("task_tr", "%13")] {
        bind_role(
            &repo.dir,
            BindRoleRequest {
                task_id: tid.to_string(),
                role: "planner".to_string(),
                session_id: "planner/agy-tmux".to_string(),
                harness: Some("antigravity".to_string()),
                transport: TransportKind::TmuxPane,
                handle: Some(pane.to_string()),
                acp_session_id: None,
                cwd: Some(repo.dir.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            2.0,
        )
        .unwrap();
    }

    let prev_home = std::env::var_os("ORBIT_HOME");
    unsafe {
        std::env::set_var("ORBIT_HOME", &fake_home);
    }

    // Write an active Antigravity transcript (`conv-b`). Because TWO unbound Antigravity seats
    // exist, the unclaimed fallback is ambiguous and MUST NOT broadcast `working` to both tasks.
    fs::write(
        agy_b_dir.join("transcript.jsonl"),
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"run_command\"}]}\n",
    )
    .unwrap();

    let status = load_status_auto(&repo.dir).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("task_ci".into()),
        false,
        false,
        (120, 32),
    );
    app.last_watch_sig = compute_watch_signature(&repo.dir);

    assert_eq!(
        app.task_live["task_ci"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Idle),
        "ambiguous unbound Antigravity seats must NOT cross-contaminate working state"
    );
    assert_eq!(
        app.task_live["task_tr"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Idle),
        "ambiguous unbound Antigravity seats must NOT cross-contaminate working state"
    );

    // Now bind `acp_session_id` on `task_tr` (`conv-b`) and `task_ci` (`conv-a`), where `conv-a`
    // is waiting for human input on `ask_question` -> `task_tr` is Working, `task_ci` stays Idle!
    fs::write(
        agy_a_dir.join("transcript.jsonl"),
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"ask_question\"}]}\n",
    )
    .unwrap();
    for (tid, pane, sid) in [("task_ci", "%11", "conv-a"), ("task_tr", "%13", "conv-b")] {
        bind_role(
            &repo.dir,
            BindRoleRequest {
                task_id: tid.to_string(),
                role: "planner".to_string(),
                session_id: "planner/agy-tmux".to_string(),
                harness: Some("antigravity".to_string()),
                transport: TransportKind::TmuxPane,
                handle: Some(pane.to_string()),
                acp_session_id: Some(sid.to_string()),
                cwd: Some(repo.dir.display().to_string()),
                model: None,
                thinking: None,
                host: None,
                pid: Some(std::process::id()),
                replace: true,
                liveness_override: None,
            },
            2.0,
        )
        .unwrap();
    }

    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["task_tr"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Working),
        "exact acp_session_id on tmux_pane must report Working for active conv-b"
    );
    assert_eq!(
        app.task_live["task_ci"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Idle),
        "ask_question tool_call waits for user input and must report Idle"
    );

    // Scene 9: While UNFOCUSED (`FocusLost`), creating a brand-new task on disk must trigger
    // `AppAction::FetchStatus` on `TickWatch` without requiring the user to click/focus the TUI.
    app.reduce(AppEvent::FocusLost);
    app.last_watch_sig = compute_watch_signature(&repo.dir);
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple(
        "task_new_unfocused",
        "Created while TUI unfocused",
        "planner/agy-tmux",
    );
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    drop(rw);

    let actions = app.reduce(AppEvent::TickWatch);
    assert!(
        actions.iter().any(|a| matches!(a, AppAction::FetchStatus)),
        "new task created while TUI is unfocused must trigger FetchStatus on TickWatch"
    );

    unsafe {
        if let Some(v) = prev_home {
            std::env::set_var("ORBIT_HOME", v);
        } else {
            std::env::remove_var("ORBIT_HOME");
        }
    }
}

#[test]
fn scene10_review_task_moves_to_active_while_working_and_palette_row_removed() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("scene10");
    let fake_home = repo.dir.join("_fake_home");
    let agy_dir = fake_home.join(".gemini/antigravity-cli/brain/conv-rev/.system_generated/logs");
    fs::create_dir_all(&agy_dir).unwrap();

    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("review_live", "Review live sync", "planner/agy-acp");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    rw.apply_handoff(HandoffV5Request {
        task_id: "review_live".to_string(),
        actor: "planner/agy-acp".to_string(),
        next: Some("Human: verify".to_string()),
        state: Some(WorkState::Review),
        stage: None,
        msg: "Ready for human review".to_string(),
        blocked_by: None,
        evidence: Vec::new(),
        expected_revision: None,
        op_id: None,
        inbox_target_role: None,
    })
    .unwrap();
    drop(rw);

    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "review_live".to_string(),
            role: "planner".to_string(),
            session_id: "planner/agy-acp".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::Acp,
            handle: None,
            acp_session_id: Some("conv-rev".to_string()),
            cwd: Some(repo.dir.display().to_string()),
            model: None,
            thinking: None,
            host: None,
            pid: None,
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();

    let prev_home = std::env::var_os("ORBIT_HOME");
    unsafe {
        std::env::set_var("ORBIT_HOME", &fake_home);
    }

    // 1. Idle `review` task -> NEEDS YOU.
    fs::write(
        agy_dir.join("transcript.jsonl"),
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[]}\n",
    )
    .unwrap();
    let status = load_status_auto(&repo.dir).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("review_live".into()),
        false,
        false,
        (120, 32),
    );
    let (att, act, _) = app.classified_tasks();
    assert!(att.iter().any(|t| t.task == "review_live"));
    assert!(!act.iter().any(|t| t.task == "review_live"));

    // 2. Planner starts actively working -> moves from NEEDS YOU to ACTIVE, AND rail_cursor
    // follows `review_live` seamlessly instead of jumping to a header or wrong row!
    let cursor_before = app.build_rail_rows()[app.rail_cursor].clone();
    assert!(matches!(
        cursor_before,
        orbit_tui::app::RailRow::Task { ref task_id, .. } if task_id == "review_live"
    ));
    fs::write(
        agy_dir.join("transcript.jsonl"),
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"run_command\"}]}\n",
    )
    .unwrap();
    app.reduce(AppEvent::TickLog);
    let (att, act, _) = app.classified_tasks();
    assert!(
        !att.iter().any(|t| t.task == "review_live"),
        "live working review task must not sit in NEEDS YOU"
    );
    assert!(
        act.iter().any(|t| t.task == "review_live"),
        "live working review task must move into ACTIVE"
    );
    assert!(
        matches!(
            app.build_rail_rows().get(app.rail_cursor),
            Some(orbit_tui::app::RailRow::Task { task_id, .. }) if task_id == "review_live"
        ),
        "rail_cursor must follow review_live across NEEDS YOU -> ACTIVE move"
    );

    // 3. Planner returns to idle -> moves back to NEEDS YOU, cursor follows it back!
    fs::write(
        agy_dir.join("transcript.jsonl"),
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[]}\n",
    )
    .unwrap();
    app.reduce(AppEvent::TickLog);
    let (att, act, _) = app.classified_tasks();
    assert!(att.iter().any(|t| t.task == "review_live"));
    assert!(!act.iter().any(|t| t.task == "review_live"));
    assert!(
        matches!(
            app.build_rail_rows().get(app.rail_cursor),
            Some(orbit_tui::app::RailRow::Task { task_id, .. }) if task_id == "review_live"
        ),
        "rail_cursor must follow review_live across ACTIVE -> NEEDS YOU move"
    );

    // 4. Palette row is absent from Left Rail, while upgraded Ctrl-P palette includes mode/wake/tab items.
    let screen = render_text(&app, 120, 32);
    assert!(!screen.contains("Palette (Ctrl-P)"));
    let items = app.palette_items("");
    assert!(items.iter().any(|i| i.id == "act:mode"));
    assert!(items.iter().any(|i| i.id == "act:wake"));
    assert!(items.iter().any(|i| i.id == "act:tab_live"));

    unsafe {
        if let Some(v) = prev_home {
            std::env::set_var("ORBIT_HOME", v);
        } else {
            std::env::remove_var("ORBIT_HOME");
        }
    }
}
