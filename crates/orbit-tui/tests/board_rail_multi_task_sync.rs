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
        bg_line.contains(expected_spin) && (bg_line.contains("run") || bg_line.contains("working")),
        "unselected working task in Left Rail must render animated Braille spinner + running indicator, got: {bg_line:?}"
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

    // Scene 5: ASCII spinner + narrow terminal (84 cols -> rail_w=26) + Chinese UI badge safety.
    app.ascii = true;
    app.lang = UiLang::Zh;
    app.reduce(AppEvent::Resize(84, 38));
    // Re-open sidebar explicitly at 84 cols (< 90 default auto-collapse) to verify narrow-rail badge rendering.
    app.set_sidebar_visible(true);
    let f_ascii = app.anim_frame;
    let ascii_screen = render_text(&app, 84, 38);
    let rev_line = ascii_screen
        .lines()
        .skip(3)
        .find(|l| {
            let left: String = l.chars().take(28).collect();
            left.contains("working")
        })
        .expect("task_review narrow rail line with unclipped working");
    let rev_left: String = rev_line.chars().take(28).collect();
    assert!(
        rev_left.contains(SymbolSet::ascii().working_spinner(f_ascii))
            && rev_left.contains("working"),
        "ASCII mode must render ASCII spinner frame + working even on narrow Rail, got: {rev_left:?}"
    );
    let zh_stage_line = ascii_screen
        .lines()
        .find(|l| {
            let compact: String = l.chars().take(28).filter(|c| !c.is_whitespace()).collect();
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
        Some(RoleActivity::Review),
        "ask_question tool_call waits for user choice and must report Review"
    );
    let (att, _, _) = app.classified_tasks();
    assert!(
        att.iter().any(|t| t.task == "task_ci"),
        "task paused on ask_question must move into NEEDS YOU"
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

fn write_file_with_age_secs(path: &Path, content: &str, age_secs: u64) {
    fs::write(path, content).unwrap();
    if age_secs > 0 {
        let target = std::time::SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(age_secs))
            .unwrap();
        let f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(target).unwrap();
    }
}

#[test]
fn scene11_bypass_sandbox_authorization_syncs_review_and_unverif_rex_seat_tracks_live() {
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("scene11");
    let fake_home = repo.dir.join("_fake_home");
    let agy_dir =
        fake_home.join(".gemini/antigravity-cli/brain/conv-bugfix/.system_generated/logs");
    fs::create_dir_all(&agy_dir).unwrap();
    let transcript = agy_dir.join("transcript.jsonl");

    // Seed a `running` task mirroring `orbit_bug_fix`: `rex_block` planner seat bound inside a
    // sandbox so `pid: None` (`liveness == Unverifiable`), WITH explicit `acp_session_id`.
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple("bugfix_rex", "Bugfix Rex sync", "planner/agy-rex");
    req.workspace = repo.dir.display().to_string();
    rw.create_task(req).unwrap();
    rw.apply_handoff(HandoffV5Request {
        task_id: "bugfix_rex".to_string(),
        actor: "planner/agy-rex".to_string(),
        next: Some("planner/agy-rex — analyze and fix".to_string()),
        state: Some(WorkState::Running),
        stage: None,
        msg: "Start bugfix".to_string(),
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
            task_id: "bugfix_rex".to_string(),
            role: "planner".to_string(),
            session_id: "planner/agy-rex".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::RexBlock,
            handle: Some("rex://block:01a2b51a-f002-7ca2-962b-9e3c00d6a489".to_string()),
            acp_session_id: Some("conv-bugfix".to_string()),
            cwd: None,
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

    // 1. Planner actively running a tool call -> MUST report Working (NOT stuck on `unverif`!),
    //    stay in ACTIVE, and render `running (planner)` on Board State line.
    write_file_with_age_secs(
        &transcript,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"read_file\",\"args\":{\"Path\":\"README.md\"}}]}\n",
        0,
    );
    let status = load_status_auto(&repo.dir).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("bugfix_rex".into()),
        false,
        false,
        (130, 36),
    );
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Working),
        "rex_block seat with pid:None (Unverifiable) + exact acp_session_id must report Working"
    );
    let (_, act, _) = app.classified_tasks();
    assert!(act.iter().any(|t| t.task == "bugfix_rex"));
    let screen_working = render_text(&app, 130, 36);
    assert!(
        screen_working.contains("running (planner)"),
        "Board State line must show live running (planner), got:\n{screen_working}"
    );
    assert!(
        !screen_working.contains("unverif"),
        "active rex_block planner with verified transcript must not show unverif"
    );

    // 2. Fresh (<2s) BypassSandbox: "true" command stays Working so instant auto-allowed cmds don't flicker.
    write_file_with_age_secs(
        &transcript,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"run_command\",\"args\":{\"BypassSandbox\":\"true\",\"CommandLine\":\"gh issue list\",\"WaitMsBeforeAsync\":\"5000\"}}]}\n",
        0,
    );
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Working),
        "fresh (<2s) BypassSandbox tool call stays Working during grace window"
    );

    // 3. Once BypassSandbox: "true" sits >=3s without GENERIC result -> user authorization prompt!
    //    Must flip RoleActivity::Review, move task from ACTIVE -> NEEDS YOU (even while state.md
    //    says `State: running`!), stop working spinner, and show `review` on Board + Rail!
    write_file_with_age_secs(
        &transcript,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"run_command\",\"args\":{\"BypassSandbox\":\"true\",\"CommandLine\":\"gh issue list\",\"WaitMsBeforeAsync\":\"5000\"}}]}\n",
        4,
    );
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Review),
        "BypassSandbox authorization prompt must flip planner to RoleActivity::Review"
    );
    assert!(!app.task_live["bugfix_rex"].is_working());
    assert!(app.task_live["bugfix_rex"].is_waiting_user());
    let (att, act, _) = app.classified_tasks();
    assert!(
        att.iter().any(|t| t.task == "bugfix_rex"),
        "task waiting for BypassSandbox authorization must move to NEEDS YOU"
    );
    assert!(!act.iter().any(|t| t.task == "bugfix_rex"));
    let screen_review = render_text(&app, 130, 36);
    assert!(
        screen_review.contains("review (planner)"),
        "Board State line must show review (planner), got:\n{screen_review}"
    );
    let rail_row = screen_review
        .lines()
        .skip(3)
        .find(|l| l.contains("bugfix_rex"))
        .expect("bugfix_rex rail row");
    assert!(
        rail_row.contains("review") && !rail_row.contains("working"),
        "Left Rail must display review (not working) while waiting for authorization, got: {rail_row:?}"
    );

    // 4. User authorizes script -> GENERIC result arrives -> flips right back to Working + ACTIVE!
    write_file_with_age_secs(
        &transcript,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"run_command\",\"args\":{\"BypassSandbox\":\"true\",\"CommandLine\":\"gh issue list\",\"WaitMsBeforeAsync\":\"5000\"}}]}\n{\"type\":\"GENERIC\",\"status\":\"DONE\",\"exit_code\":0}\n",
        0,
    );
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Working),
        "approving script and receiving GENERIC must resume Working"
    );
    let (att, act, _) = app.classified_tasks();
    assert!(!att.iter().any(|t| t.task == "bugfix_rex"));
    assert!(act.iter().any(|t| t.task == "bugfix_rex"));

    // 5. Strict-mode normal run_command (WaitMsBeforeAsync=5000) frozen 15s -> also Review!
    write_file_with_age_secs(
        &transcript,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"run_command\",\"args\":{\"CommandLine\":\"./script.sh\",\"WaitMsBeforeAsync\":\"5000\"}}]}\n",
        15,
    );
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Review),
        "normal run_command frozen past WaitMsBeforeAsync+6s must also flip to Review"
    );

    // 6. Canceled turn or completed PLANNER_RESPONSE -> Idle (NOT stuck Working despite State: running).
    write_file_with_age_secs(
        &transcript,
        "{\"type\":\"GENERIC\",\"status\":\"CANCELED\"}\n",
        0,
    );
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Idle),
        "CANCELED transcript status must immediately report Idle"
    );

    write_file_with_age_secs(
        &transcript,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[]}\n",
        0,
    );
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Idle),
        "verified idle transcript on rex_block planner must report Idle (not unverif or ghost working)"
    );

    // 7. CHECKPOINT or ERROR_MESSAGE after a BypassSandbox PLANNER_RESPONSE terminates the pending
    //    tool window and must NOT falsely stick in Review.
    for boundary in ["CHECKPOINT", "ERROR_MESSAGE"] {
        write_file_with_age_secs(
            &transcript,
            &format!(
                "{{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{{\"name\":\"run_command\",\"args\":{{\"BypassSandbox\":\"true\"}}}}]}}\n{{\"type\":\"{boundary}\",\"status\":\"DONE\"}}\n"
            ),
            4,
        );
        app.reduce(AppEvent::TickLog);
        assert_eq!(
            app.task_live["bugfix_rex"]
                .runtime
                .role_activity
                .get("planner")
                .copied(),
            Some(RoleActivity::Idle),
            "{boundary} after BypassSandbox PLANNER_RESPONSE must NOT falsely report Review"
        );
    }

    // 8. JSON-stringified args and double-quoted scalar BypassSandbox values still trigger Review.
    write_file_with_age_secs(
        &transcript,
        "{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"tool_calls\":[{\"name\":\"run_command\",\"args\":\"{\\\"BypassSandbox\\\":\\\"\\\\\\\"true\\\\\\\"\\\"}\"}]}\n",
        4,
    );
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Review),
        "stringified args + quoted BypassSandbox scalar must still flip to Review"
    );

    // 9. Simultaneous cowork: planner in Review + executor Working -> Board State line shows BOTH
    //    `review (planner)` and `running (executor)`, while task stays in NEEDS YOU.
    let pi_dir = fake_home
        .join(".pi/agent/sessions")
        .join(pi_slug(&repo.dir));
    fs::create_dir_all(&pi_dir).unwrap();
    fs::write(
        pi_dir.join("2026-12-27_pi-bugfix.jsonl"),
        "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"run tests\"}}\n",
    )
    .unwrap();
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "bugfix_rex".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-rex".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::RexBlock,
            handle: Some("rex://block:01a2b51a-843b-76f9-b166-1ac9845bf0ab".to_string()),
            acp_session_id: Some("pi-bugfix".to_string()),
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
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("planner")
            .copied(),
        Some(RoleActivity::Review)
    );
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("executor")
            .copied(),
        Some(RoleActivity::Working)
    );
    let screen_dual = render_text(&app, 130, 36);
    assert!(
        screen_dual.contains("review (planner)") && screen_dual.contains("running (executor)"),
        "Board State line must display BOTH review (planner) and running (executor), got:\n{screen_dual}"
    );
    let (att, _, _) = app.classified_tasks();
    assert!(att.iter().any(|t| t.task == "bugfix_rex"));

    // 10. Remote Unverifiable seat with an acp_session_id must NEVER probe local transcripts.
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "bugfix_rex".to_string(),
            role: "reviewer".to_string(),
            session_id: "reviewer/remote-agy".to_string(),
            harness: Some("antigravity".to_string()),
            transport: TransportKind::ExternalCard,
            handle: None,
            acp_session_id: Some("conv-bugfix".to_string()),
            cwd: None,
            model: None,
            thinking: None,
            host: Some("remote-box.example".to_string()),
            pid: None,
            replace: true,
            liveness_override: None,
        },
        2.0,
    )
    .unwrap();
    app.reduce(AppEvent::TickLog);
    assert_eq!(
        app.task_live["bugfix_rex"]
            .runtime
            .role_activity
            .get("reviewer")
            .copied(),
        Some(RoleActivity::Unverifiable),
        "remote Unverifiable seat must NOT probe local transcripts even when acp_session_id matches"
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
fn scene12_top_bar_focused_task_pill_never_overlaps_and_rail_aligns_parallel_tasks() {
    let repo = TempRepo::new("scene12");
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    for tid in [
        "orbit_bug_fix",
        "orbit_ci_workflow_asset",
        "orbit_opt",
        "orbit_transport_opt",
    ] {
        let mut req = CreateTaskRequest::simple(tid, format!("Goal for {tid}"), "planner/p1");
        req.workspace = repo.dir.display().to_string();
        rw.create_task(req).unwrap();
    }
    drop(rw);

    let status = load_status_auto(&repo.dir).unwrap();
    let mut app = AppState::new(
        repo.dir.clone(),
        status,
        Some("orbit_transport_opt".into()),
        false,
        false,
        (74, 30),
    );
    // Collapse all tasks to verify sibling spacing and right-aligned status column.
    app.expanded_tasks.clear();

    // 1. Left Rail inserts 1-row Spacer between every sibling task even when collapsed.
    let rows = app.build_rail_rows();
    let active_task_indices: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            matches!(r, orbit_tui::app::RailRow::Task { closed: false, .. }).then_some(i)
        })
        .collect();
    assert_eq!(active_task_indices.len(), 4);
    for pair in active_task_indices.windows(2) {
        assert_eq!(
            pair[1] - pair[0],
            2,
            "collapsed parallel tasks should have a 1-row spacer between them: {rows:?}"
        );
        assert!(matches!(rows[pair[0] + 1], orbit_tui::app::RailRow::Spacer));
    }

    // 2. Top Bar displays ONLY the focused task (`orbit_transport_opt`), NEVER overlaps mode tabs
    //    at narrow 74-col width, and keeps Board/Live/Files/Diff fully intact.
    for width in [60u16, 74, 96, 130] {
        let area = ratatui::layout::Rect::new(0, 0, width, 30);
        let ui = orbit_tui::layout::compute_layout(&app, area);
        assert_eq!(ui.task_tabs.len(), 1);
        assert_eq!(ui.task_tabs[0].1, "orbit_transport_opt");
        let first_mode_x = ui.mode_pills[0].0.x;
        assert!(
            ui.task_tabs[0].0.right() + 2 <= first_mode_x,
            "width={width}: task chip ({:?}) must stay >=2 cols left of mode tabs ({first_mode_x})",
            ui.task_tabs[0].0
        );

        let screen = render_text(&app, width, 30);
        let row0 = screen.lines().next().expect("top bar row 0");
        assert!(
            row0.contains("Board")
                && row0.contains("Agents")
                && row0.contains("Files")
                && row0.contains("Diff"),
            "width={width}: all 4 mode tabs must stay visible in top bar, got: {row0:?}"
        );
        assert!(
            !row0.contains("orbit_bug_fix") && !row0.contains("orbit_ci_workflow_asset"),
            "width={width}: non-focused sibling tasks must not clutter top bar, got: {row0:?}"
        );
    }

    // 3. Left Rail task row renders bold task names and flush right-aligned state against divider.
    app.reduce(AppEvent::Resize(120, 30));
    let screen_wide = render_text(&app, 120, 30);
    let bugfix_row = screen_wide
        .lines()
        .skip(2)
        .find(|l| l.contains("orbit_bug"))
        .expect("orbit_bug_fix rail row");
    assert!(
        bugfix_row.contains(" planner│") || bugfix_row.contains(" ready│"),
        "task next/state must be right-aligned flush against rounded left rail border, got: {bugfix_row:?}"
    );
    assert!(
        !bugfix_row.contains("· ready"),
        "inline `· state` separator should be replaced by clean right-aligned column, got: {bugfix_row:?}"
    );
}

#[test]
fn pi_unclaimed_probe_guards_post_bind_bleed_multi_active_slug_and_stale_agent_sid_reuse() {
    use orbit_core::v5::seat_status::{
        SeatRuntimeState, SeatRuntimeStatus, SeatStatusSource, upsert_seat_status,
    };
    use orbit_tui::v5_adapter::{
        HarnessTurnState, compute_ambiguous_unclaimed_buckets, load_live_runtime,
        probe_harness_session_state_scoped,
    };

    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("pi_probe_hardening");
    let fake_home = repo.dir.join("fake_home");
    let cwd_str = repo.dir.display().to_string();
    let pi_dir = orbit_core::v5::pi_sessions::pi_sessions_dir_for_cwd(&fake_home, &cwd_str);
    fs::create_dir_all(&pi_dir).unwrap();

    let prev_home = std::env::var_os("ORBIT_HOME");
    unsafe {
        std::env::set_var("ORBIT_HOME", &fake_home);
    }

    // 1. Unclaimed Pi transcript created after bound_at + 120s must NOT bleed Working onto an
    //    older bound seat whose hook status is absent or stale (>10m idle).
    let old_seat = orbit_core::v5::sessions::SessionRecord {
        task_id: "old_task".to_string(),
        role: "executor".to_string(),
        slot: None,
        session_id: "executor/pi-old".to_string(),
        harness: Some("pi".to_string()),
        transport: TransportKind::RexBlock,
        handle: Some("rex://block:01old".to_string()),
        termd_generation: None,
        acp_session_id: None,
        cwd: Some(cwd_str.clone()),
        model: None,
        thinking: None,
        host: None,
        pid: Some(std::process::id()),
        liveness: orbit_core::v5::schema::LivenessState::Live,
        bound_at: "2026-12-28 12:00".to_string(),
        updated_at: "2026-12-28 12:00".to_string(),
    };

    fs::write(
        pi_dir.join("2026-12-26T12-00-00-000Z_old-idle-sid.jsonl"),
        format!(
            "{{\"type\":\"session\",\"version\":3,\"id\":\"old-idle-sid\",\"timestamp\":\"2026-12-26T12:00:00.000Z\",\"cwd\":\"{cwd_str}\"}}\n\
             {{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"stopReason\":\"stop\"}}}}\n"
        ),
    )
    .unwrap();
    fs::write(
        pi_dir.join("2026-12-30T12-00-00-000Z_new-active-sid.jsonl"),
        format!(
            "{{\"type\":\"session\",\"version\":3,\"id\":\"new-active-sid\",\"timestamp\":\"2026-12-30T12:00:00.000Z\",\"cwd\":\"{cwd_str}\"}}\n\
             {{\"type\":\"message\",\"message\":{{\"role\":\"toolResult\"}}}}\n"
        ),
    )
    .unwrap();

    assert_eq!(
        probe_harness_session_state_scoped(
            &old_seat,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Idle,
        "post-bind unclaimed Pi transcript must not bleed Working onto older seat"
    );

    // 2. Two simultaneously active unclaimed Pi transcripts in the same dir -> Unavailable.
    let fresh_seat = orbit_core::v5::sessions::SessionRecord {
        bound_at: "2026-12-31 12:00".to_string(),
        updated_at: "2026-12-31 12:00".to_string(),
        ..old_seat.clone()
    };
    fs::write(
        pi_dir.join("2026-12-30T12-05-00-000Z_second-active-sid.jsonl"),
        format!(
            "{{\"type\":\"session\",\"version\":3,\"id\":\"second-active-sid\",\"timestamp\":\"2026-12-30T12:05:00.000Z\",\"cwd\":\"{cwd_str}\"}}\n\
             {{\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"stopReason\":\"toolUse\"}}}}\n"
        ),
    )
    .unwrap();
    assert_eq!(
        probe_harness_session_state_scoped(
            &fresh_seat,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Unavailable,
        "two simultaneously active unclaimed Pi sessions must return Unavailable"
    );

    // 3. Trailing-slash cwd normalization in compute_ambiguous_unclaimed_buckets.
    let seat_slash = orbit_core::v5::sessions::SessionRecord {
        task_id: "other_task".to_string(),
        cwd: Some(format!("{cwd_str}/")),
        ..old_seat.clone()
    };
    let buckets =
        compute_ambiguous_unclaimed_buckets(&[old_seat.clone(), seat_slash], Some(&repo.dir));
    assert_eq!(
        buckets.len(),
        1,
        "trailing slash must normalize into the same pi_cwd_slug bucket: {buckets:?}"
    );

    // 4. Stale (>10m idle) hook `seat-status.agent_session_id` is reused for exact transcript
    //    lookup even when `seat.acp_session_id` is None and `seat.cwd` points to a worktree,
    //    AND claims `new-active-sid` so sibling unbound seats cannot steal it.
    let mut rw = JsonlDirStorage::open(&repo.dir, OpenMode::ReadWrite).unwrap();
    let mut req1 = CreateTaskRequest::simple("wt_hooked", "Worktree Pi task", "planner/p1");
    req1.workspace = repo.dir.display().to_string();
    rw.create_task(req1).unwrap();
    let mut req2 = CreateTaskRequest::simple("peer_idle", "Peer Pi task", "planner/p2");
    req2.workspace = repo.dir.display().to_string();
    rw.create_task(req2).unwrap();
    drop(rw);

    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "wt_hooked".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-wt".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_wt_pi".to_string()),
            acp_session_id: None,
            cwd: Some("/tmp/nonexistent-worktree-cwd".to_string()),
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
            task_id: "peer_idle".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-peer".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_peer_pi".to_string()),
            acp_session_id: None,
            cwd: Some(cwd_str.clone()),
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

    // Persist a STALE (> 10m old) hook seat-status recording `agent_session_id = "new-active-sid"`
    // for `wt_hooked/executor` (matching session_id `executor/pi-wt`).
    let stale_ms = orbit_core::v5::acp_events::now_epoch_ms().saturating_sub(3_600_000);
    upsert_seat_status(
        &repo.dir,
        SeatRuntimeStatus {
            schema_version: 1,
            task_id: "wt_hooked".to_string(),
            seat_key: "executor".to_string(),
            session_id: "executor/pi-wt".to_string(),
            harness: "pi".to_string(),
            state: SeatRuntimeState::Idle,
            source: SeatStatusSource::Hook,
            last_event: "stop".to_string(),
            detail: String::new(),
            pid: Some(std::process::id()),
            agent_session_id: Some("new-active-sid".to_string()),
            pending_ack_ticket_id: None,
            delivered_event_id: None,
            delivered_at_ms: None,
            acked_ticket_id: None,
            ack_wait_for_idle: false,
            unacked: false,
            deferred: None,
            state_since_ms: stale_ms,
            updated_at_ms: stale_ms,
            seq: 1,
        },
    )
    .unwrap();

    // Remove the second active file so ONLY `new-active-sid` (claimed by wt_hooked via stale
    // hook status) and `old-idle-sid` remain in `pi_dir`.
    fs::remove_file(pi_dir.join("2026-12-30T12-05-00-000Z_second-active-sid.jsonl")).unwrap();

    let wt_sessions =
        orbit_core::v5::sessions::list_sessions(&repo.dir, Some("wt_hooked")).unwrap();
    let wt_rt = load_live_runtime(&repo.dir, Some("wt_hooked"), None, &wt_sessions);
    assert_eq!(
        wt_rt.role_activity.get("executor").copied(),
        Some(RoleActivity::Working),
        "stale hook agent_session_id must locate wt_hooked's exact transcript even across worktree cwd"
    );

    let peer_sessions =
        orbit_core::v5::sessions::list_sessions(&repo.dir, Some("peer_idle")).unwrap();
    let peer_rt = load_live_runtime(&repo.dir, Some("peer_idle"), None, &peer_sessions);
    assert_eq!(
        peer_rt.role_activity.get("executor").copied(),
        Some(RoleActivity::Idle),
        "claimed hook agent_session_id on wt_hooked must prevent bleed onto peer_idle"
    );

    // 5. Header-first canonical identity (custom --session filenames, mismatched filename vs
    //    header id, and claimed_sids matching header id rather than filename):
    //    Rename `new-active-sid` transcript to `custom.jsonl` -> stale hook
    //    `agent_session_id = "new-active-sid"` must STILL resolve `custom.jsonl`!
    fs::rename(
        pi_dir.join("2026-12-30T12-00-00-000Z_new-active-sid.jsonl"),
        pi_dir.join("custom.jsonl"),
    )
    .unwrap();
    let wt_custom = orbit_core::v5::sessions::list_sessions(&repo.dir, Some("wt_hooked")).unwrap();
    let wt_custom_rt = load_live_runtime(&repo.dir, Some("wt_hooked"), None, &wt_custom);
    assert_eq!(
        wt_custom_rt.role_activity.get("executor").copied(),
        Some(RoleActivity::Working),
        "stale hook agent_session_id must locate custom-named Pi transcript via header.id"
    );

    // 6. Replacing `wt_hooked/executor` with a new `session_id` must NOT reuse the old seat's
    //    `agent_session_id`.
    bind_role(
        &repo.dir,
        BindRoleRequest {
            task_id: "wt_hooked".to_string(),
            role: "executor".to_string(),
            session_id: "executor/pi-wt-replaced".to_string(),
            harness: Some("pi".to_string()),
            transport: TransportKind::NativeTermd,
            handle: Some("termd://term_wt_pi_2".to_string()),
            acp_session_id: None,
            cwd: Some("/tmp/nonexistent-worktree-cwd".to_string()),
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
    let wt_replaced =
        orbit_core::v5::sessions::list_sessions(&repo.dir, Some("wt_hooked")).unwrap();
    let wt_replaced_rt = load_live_runtime(&repo.dir, Some("wt_hooked"), None, &wt_replaced);
    assert_eq!(
        wt_replaced_rt.role_activity.get("executor").copied(),
        Some(RoleActivity::Idle),
        "replaced seat with new session_id must not inherit old seat-status agent_session_id"
    );

    // File named with `sid-a` suffix whose header has `id = "sid-b"`:
    // exact lookup for `sid-a` must NOT match; exact lookup for `sid-b` MUST match;
    // claimed_sids = {"sid-a"} must NOT exclude `sid-b`, while claimed_sids = {"sid-b"} MUST.
    let mismatch_dir =
        orbit_core::v5::pi_sessions::pi_sessions_dir_for_cwd(&fake_home, "/tmp/pi-mismatch");
    fs::create_dir_all(&mismatch_dir).unwrap();
    fs::write(
        mismatch_dir.join("2026-12-27T12-00-00-000Z_sid-a.jsonl"),
        "{\"type\":\"session\",\"version\":3,\"id\":\"sid-b\",\"timestamp\":\"2026-12-27T12:00:00.000Z\",\"cwd\":\"/tmp/pi-mismatch\"}\n\
         {\"type\":\"message\",\"message\":{\"role\":\"toolResult\"}}\n",
    )
    .unwrap();
    let seat_sid_a = orbit_core::v5::sessions::SessionRecord {
        acp_session_id: Some("sid-a".to_string()),
        cwd: Some("/tmp/pi-mismatch".to_string()),
        ..old_seat.clone()
    };
    let seat_sid_b = orbit_core::v5::sessions::SessionRecord {
        acp_session_id: Some("sid-b".to_string()),
        cwd: Some("/tmp/pi-mismatch".to_string()),
        ..old_seat.clone()
    };
    assert_eq!(
        probe_harness_session_state_scoped(
            &seat_sid_a,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Unavailable,
        "exact lookup must not match a file whose header.id differs from filename suffix"
    );
    assert_eq!(
        probe_harness_session_state_scoped(
            &seat_sid_b,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Working,
        "exact lookup must resolve a file by its canonical header.id even when filename differs"
    );
    let unpinned_mismatch = orbit_core::v5::sessions::SessionRecord {
        acp_session_id: None,
        cwd: Some("/tmp/pi-mismatch".to_string()),
        ..old_seat.clone()
    };
    let claim_a: std::collections::HashSet<String> = ["sid-a".to_string()].into_iter().collect();
    let claim_b: std::collections::HashSet<String> = ["sid-b".to_string()].into_iter().collect();
    assert_eq!(
        probe_harness_session_state_scoped(
            &unpinned_mismatch,
            &claim_a,
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Working,
        "claiming filename suffix sid-a must not exclude a file whose canonical header.id is sid-b"
    );
    assert_eq!(
        probe_harness_session_state_scoped(
            &unpinned_mismatch,
            &claim_b,
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Unavailable,
        "claiming canonical header.id sid-b must exclude the file from unclaimed fallback"
    );

    // 7. Slug collision guard: `/tmp/alpha` and `/tmp-alpha` both map to `--tmp-alpha--`.
    //    An unpinned seat for `/tmp/alpha` must NOT inherit Working from a transcript whose
    //    header records `cwd = "/tmp-alpha"`.
    let alpha_slug_dir =
        orbit_core::v5::pi_sessions::pi_sessions_dir_for_cwd(&fake_home, "/tmp/alpha");
    fs::create_dir_all(&alpha_slug_dir).unwrap();
    fs::write(
        alpha_slug_dir.join("2026-12-27T12-00-00-000Z_dash-alpha-sid.jsonl"),
        "{\"type\":\"session\",\"version\":3,\"id\":\"dash-alpha-sid\",\"timestamp\":\"2026-12-27T12:00:00.000Z\",\"cwd\":\"/tmp-alpha\"}\n\
         {\"type\":\"message\",\"message\":{\"role\":\"toolResult\"}}\n",
    )
    .unwrap();
    let seat_slash_alpha = orbit_core::v5::sessions::SessionRecord {
        acp_session_id: None,
        cwd: Some("/tmp/alpha".to_string()),
        ..old_seat.clone()
    };
    assert_eq!(
        probe_harness_session_state_scoped(
            &seat_slash_alpha,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Unavailable,
        "slug-colliding /tmp-alpha transcript must not bleed Working onto /tmp/alpha seat"
    );

    // 8. Bare headerless Pi session IDs containing underscores (e.g. `team_alpha.jsonl`) must
    //    preserve their full stem for both exact lookup and claimed_sids exclusion.
    let bare_dir = orbit_core::v5::pi_sessions::pi_sessions_dir_for_cwd(&fake_home, "/tmp/pi-bare");
    fs::create_dir_all(&bare_dir).unwrap();
    fs::write(
        bare_dir.join("team_alpha.jsonl"),
        "{\"type\":\"message\",\"message\":{\"role\":\"toolResult\"}}\n",
    )
    .unwrap();
    let seat_bare_exact = orbit_core::v5::sessions::SessionRecord {
        acp_session_id: Some("team_alpha".to_string()),
        cwd: Some("/tmp/pi-bare".to_string()),
        ..old_seat.clone()
    };
    assert_eq!(
        probe_harness_session_state_scoped(
            &seat_bare_exact,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Working,
        "exact lookup for bare headerless team_alpha.jsonl must resolve Working"
    );
    let seat_bare_peer = orbit_core::v5::sessions::SessionRecord {
        acp_session_id: None,
        cwd: Some("/tmp/pi-bare".to_string()),
        ..old_seat.clone()
    };
    let claimed_team_alpha: std::collections::HashSet<String> =
        ["team_alpha".to_string()].into_iter().collect();
    assert_eq!(
        probe_harness_session_state_scoped(
            &seat_bare_peer,
            &claimed_team_alpha,
            &std::collections::HashSet::new(),
            Some(&repo.dir),
        ),
        HarnessTurnState::Unavailable,
        "claimed team_alpha must exclude headerless team_alpha.jsonl from unpinned peer fallback"
    );

    unsafe {
        if let Some(v) = prev_home {
            std::env::set_var("ORBIT_HOME", v);
        } else {
            std::env::remove_var("ORBIT_HOME");
        }
    }
}
