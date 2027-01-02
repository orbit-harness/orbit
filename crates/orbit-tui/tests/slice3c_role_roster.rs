use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{
    CreateTaskRequest, HandoffV5Request, JsonlDirStorage, OpenMode, Storage,
};
use orbit_core::v5::policy::trust_root;
use orbit_core::v5::schema::{ExecutionMode, LivenessState, WorkState};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, bind_role, increment_task_hop_count, set_task_execution_policy,
};
use orbit_tui::app::{AppAction, AppEvent, AppState, ModalState, ToastLevel};
use orbit_tui::v5_adapter::{
    self, ToggleModeAction, UnbindSeatAction, WakeRoleAction, compute_watch_signature,
    execute_toggle_mode, execute_unbind_seat, execute_wake_role, load_task_sessions,
};
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);
// Tests mutate ORBIT_TRUST_FILE and share process env, so serialize them.
static TEST_SERIAL: Mutex<()> = Mutex::new(());

struct TrustEnvGuard {
    old: Option<OsString>,
}

impl TrustEnvGuard {
    fn set(path: &Path) -> Self {
        let old = std::env::var_os("ORBIT_TRUST_FILE");
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe { std::env::set_var("ORBIT_TRUST_FILE", path) };
        Self { old }
    }
}

impl Drop for TrustEnvGuard {
    fn drop(&mut self) {
        // SAFETY: all tests in this binary are serialized by TEST_SERIAL.
        unsafe {
            match &self.old {
                Some(val) => std::env::set_var("ORBIT_TRUST_FILE", val),
                None => std::env::remove_var("ORBIT_TRUST_FILE"),
            }
        }
    }
}

struct TempRoot {
    base: PathBuf,
    root: PathBuf,
    trust_file: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let base = next_base(tag);
        Self::from_base(base)
    }

    fn new_long(tag: &str) -> Self {
        let base = next_base(tag)
            .join("long_workspace_path_component_for_role_roster_clipping_regression_checks");
        Self::from_base(base)
    }

    fn from_base(base: PathBuf) -> Self {
        fs::create_dir_all(&base).expect("create temp base");
        let base = fs::canonicalize(&base).expect("canonical temp base");
        let root = base.join("root");
        fs::create_dir_all(&root).expect("create temp root");
        let root = fs::canonicalize(&root).expect("canonical temp root");
        let trust_file = base.join("trust.json");
        Self {
            base,
            root,
            trust_file,
        }
    }

    fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn next_base(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time after epoch")
        .as_nanos();
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "orbit-slice3c-{tag}-{}-{seq}-{nanos}",
        std::process::id()
    ))
}

fn render_screen(state: &AppState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("create TestBackend terminal");
    terminal
        .draw(|frame| views::render(state, frame))
        .expect("draw TUI frame");
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..height {
        for x in 0..width {
            let symbol = buffer.cell((x, y)).map(|cell| cell.symbol()).unwrap_or(" ");
            screen.push_str(symbol);
        }
        screen.push('\n');
    }
    screen
}

fn press(state: &mut AppState, code: KeyCode) -> Vec<AppAction> {
    state.reduce(AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

fn fixture_state(root: &Path, task_id: &str, readonly: bool, width: u16, height: u16) -> AppState {
    let status = v5_adapter::load_status_auto(root).expect("load status auto");
    AppState::new(
        root.to_path_buf(),
        status,
        Some(task_id.to_string()),
        readonly,
        false,
        (width, height),
    )
}

fn create_v5_task(root: &Path, task_id: &str) {
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open JsonlDir RW");
    let mut req =
        CreateTaskRequest::simple(task_id, format!("Slice 3C fixture {task_id}"), "planner/p1");
    req.execution_mode = ExecutionMode::Manual;
    store.create_task(req).expect("create v5 task");
}

fn set_task_next(root: &Path, task_id: &str, next: &str) {
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open JsonlDir RW");
    store
        .apply_handoff(HandoffV5Request {
            task_id: task_id.to_string(),
            actor: "planner/p1".to_string(),
            msg: "ready for role wake".to_string(),
            expected_revision: None,
            state: Some(WorkState::Ready),
            stage: None,
            next: Some(next.to_string()),
            blocked_by: None,
            evidence: Vec::new(),
            op_id: None,
            inbox_target_role: None,
        })
        .expect("apply handoff next");
}

fn enable_always_on(root: &Path, trust_file: &Path, task_id: &str, max_hops: u32) {
    set_task_execution_policy(
        root,
        task_id,
        "planner/p1",
        ExecutionMode::AlwaysOn,
        Some(max_hops),
        Some(2),
        Some(false),
        true,
        Some(trust_file),
        5.0,
    )
    .expect("set always-on policy");
}

#[allow(clippy::too_many_arguments)]
fn bind_seat(
    root: &Path,
    task_id: &str,
    role: &str,
    session_id: &str,
    transport: TransportKind,
    pid: u32,
    host: Option<&str>,
    acp_session_id: Option<&str>,
) {
    bind_role(
        root,
        BindRoleRequest {
            task_id: task_id.to_string(),
            role: role.to_string(),
            session_id: session_id.to_string(),
            harness: Some("fixture".to_string()),
            transport,
            handle: None,
            acp_session_id: acp_session_id.map(str::to_string),
            cwd: None,
            model: None,
            thinking: None,
            host: host.map(str::to_string),
            pid: Some(pid),
            replace: false,
            liveness_override: None,
        },
        5.0,
    )
    .expect("bind role seat");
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

fn task_state(root: &Path, task_id: &str) -> orbit_core::v5::schema::TaskStateV5 {
    JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .expect("open ro storage")
        .get_task(task_id)
        .expect("get task state")
}

fn write_file(base: &Path, relative: &str, content: &str) {
    let path = base.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, content).expect("write fixture file");
}

fn take_toggle(actions: Vec<AppAction>) -> ToggleModeAction {
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    match actions.into_iter().next().expect("one action") {
        AppAction::RunToggleMode(action) => action,
        other => panic!("expected RunToggleMode, got {other:?}"),
    }
}

fn take_wake(actions: Vec<AppAction>) -> WakeRoleAction {
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    match actions.into_iter().next().expect("one action") {
        AppAction::RunWakeRole(action) => action,
        other => panic!("expected RunWakeRole, got {other:?}"),
    }
}

fn take_unbind(actions: Vec<AppAction>) -> UnbindSeatAction {
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    match actions.into_iter().next().expect("one action") {
        AppAction::RunUnbindSeat(action) => action,
        other => panic!("expected RunUnbindSeat, got {other:?}"),
    }
}

#[test]
fn scenario_01_role_seat_roster_badges_mode_trust_and_no_clipping() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempRoot::new_long("roster");
    let _trust_env = TrustEnvGuard::set(&tmp.trust_file);
    let root = tmp.root();
    assert!(
        root.to_string_lossy().len() > 120,
        "fixture root must exercise long TMPDIR path clipping"
    );
    create_v5_task(root, "roster_task");
    let live_pid = std::process::id();
    bind_seat(
        root,
        "roster_task",
        "planner",
        "planner/p1",
        TransportKind::Acp,
        live_pid,
        None,
        Some("acp-session-1"),
    );
    bind_seat(
        root,
        "roster_task",
        "executor",
        "executor/e1",
        TransportKind::TmuxPane,
        live_pid,
        Some("remote-unverifiable.invalid"),
        None,
    );
    bind_seat(
        root,
        "roster_task",
        "reviewer",
        "reviewer/r1",
        TransportKind::ColdResume,
        dead_pid(),
        None,
        None,
    );

    let sessions = load_task_sessions(root, "roster_task");
    assert_eq!(sessions.len(), 3);
    let planner_sess = sessions
        .iter()
        .find(|s| s.role == "planner")
        .expect("planner session");
    assert_eq!(planner_sess.liveness, LivenessState::Live);
    assert_eq!(planner_sess.transport, TransportKind::Acp);
    assert_eq!(
        planner_sess.acp_session_id.as_deref(),
        Some("acp-session-1")
    );
    let executor_sess = sessions
        .iter()
        .find(|s| s.role == "executor")
        .expect("executor session");
    assert_eq!(executor_sess.liveness, LivenessState::Unverifiable);
    assert_eq!(executor_sess.transport, TransportKind::TmuxPane);
    let reviewer_sess = sessions
        .iter()
        .find(|s| s.role == "reviewer")
        .expect("reviewer session");
    assert_eq!(reviewer_sess.liveness, LivenessState::Exited);
    assert_eq!(reviewer_sess.transport, TransportKind::ColdResume);

    // Manual render: dedicated roster strip keeps all 4 roles unclipped (no trust badge clutter).
    let manual = fixture_state(root, "roster_task", false, 220, 50);
    let manual_screen = render_screen(&manual, 220, 50);
    assert!(!manual_screen.contains("· v4 ·"));
    assert!(manual_screen.contains("Role Seat Roster"));
    assert!(!manual_screen.contains("M mode · W wake · U unbind"));
    assert!(manual_screen.contains("manual"));
    assert!(!manual_screen.contains("untrusted"));
    for token in [
        "planner",
        "planner/p1",
        "acp",
        "executor",
        "executor/e1",
        "unverif",
        "tmux",
        "reviewer",
        "reviewer/r1",
        "exited",
        "cold_resume",
    ] {
        assert!(
            manual_screen.contains(token),
            "missing roster token {token:?} in:\n{manual_screen}"
        );
    }

    // Always-on render works directly without trust.json and shows hops + all seat badges.
    enable_always_on(root, &tmp.trust_file, "roster_task", 6);
    increment_task_hop_count(root, "roster_task", 5.0).expect("increment hop count");
    let auto = fixture_state(root, "roster_task", false, 220, 50);
    let auto_screen = render_screen(&auto, 220, 50);
    assert!(auto_screen.contains("auto-wake 1/6"));
    for token in [
        "planner",
        "planner/p1",
        "acp",
        "executor",
        "unverif",
        "tmux",
        "reviewer",
        "exited",
        "cold_resume",
    ] {
        assert!(
            auto_screen.contains(token),
            "missing always-on roster token {token:?} in:\n{auto_screen}"
        );
    }
}

#[test]
fn scenario_02_mode_key_refused_untrusted_and_toggles_when_trusted() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempRoot::new("mode");
    let _trust_env = TrustEnvGuard::set(&tmp.trust_file);
    let root = tmp.root();
    create_v5_task(root, "mode_task");
    bind_seat(
        root,
        "mode_task",
        "planner",
        "planner/p1",
        TransportKind::PiRpc,
        std::process::id(),
        None,
        None,
    );

    let mut state = fixture_state(root, "mode_task", false, 160, 50);
    let initial_screen = render_screen(&state, 160, 50);
    assert!(initial_screen.contains("manual"));
    assert!(!initial_screen.contains("untrusted"));
    assert_eq!(
        task_state(root, "mode_task").execution_mode,
        ExecutionMode::Manual
    );

    // trust.json is sunset: M succeeds directly without needing `orbit trust add`.
    let actions = press(&mut state, KeyCode::Char('M'));
    let allow_req = take_toggle(actions);
    assert_eq!(allow_req.task_id, "mode_task");
    assert_eq!(allow_req.target_mode, ExecutionMode::AlwaysOn);
    let allowed = execute_toggle_mode(root, &allow_req);
    assert!(allowed.ok, "direct always-on toggle failed: {allowed:?}");
    assert_eq!(allowed.exit_code, 0);
    assert!(allowed.message.contains("auto-wake"));
    let persisted = task_state(root, "mode_task");
    assert_eq!(persisted.execution_mode, ExecutionMode::AlwaysOn);
    let follow = state.reduce(AppEvent::MutationDone(allowed));
    assert!(follow.iter().any(|a| matches!(a, AppAction::FetchStatus)));
    assert!(state.modal.is_none());
    assert_eq!(
        state.toast.as_ref().expect("mode toast").level,
        ToastLevel::Info
    );
    assert!(state.toast.as_ref().unwrap().text.contains("auto-wake"));
    state.reload_active_doc();
    assert_eq!(
        state
            .selected_v5_task
            .as_ref()
            .expect("v5 task")
            .execution_mode,
        ExecutionMode::AlwaysOn
    );
    let trusted_screen = render_screen(&state, 160, 50);
    assert!(trusted_screen.contains("auto-wake 0/50"));
    assert!(!trusted_screen.contains("untrusted"));

    // Guard: pressing 'M' in Agents/Files/Diff NAV mode must NOT silently toggle execution mode
    // (prevents accidental flips when typing uppercase text like 'LGTM' before entering TERMINAL).
    for mode in [
        orbit_tui::app::ViewMode::Live,
        orbit_tui::app::ViewMode::Files,
        orbit_tui::app::ViewMode::Diff,
    ] {
        state.active_mode = mode;
        let blocked = press(&mut state, KeyCode::Char('M'));
        assert!(
            !blocked
                .iter()
                .any(|a| matches!(a, AppAction::RunToggleMode(_))),
            "M must not toggle execution mode in {mode:?}"
        );
    }
    state.active_mode = orbit_tui::app::ViewMode::Board;

    // Toggle back to manual.
    let actions = press(&mut state, KeyCode::Char('M'));
    let back_req = take_toggle(actions);
    assert_eq!(back_req.target_mode, ExecutionMode::Manual);
    let back = execute_toggle_mode(root, &back_req);
    assert!(back.ok, "toggle back failed: {back:?}");
    assert_eq!(
        task_state(root, "mode_task").execution_mode,
        ExecutionMode::Manual
    );
    let follow = state.reduce(AppEvent::MutationDone(back));
    assert!(follow.iter().any(|a| matches!(a, AppAction::FetchStatus)));
    state.reload_active_doc();
    assert_eq!(
        state
            .selected_v5_task
            .as_ref()
            .expect("v5 task")
            .execution_mode,
        ExecutionMode::Manual
    );
    assert!(render_screen(&state, 160, 50).contains("manual"));
}

#[test]
fn scenario_03_wake_modal_enqueues_live_seat_and_fails_closed_unbound_offline() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempRoot::new("wake");
    let _trust_env = TrustEnvGuard::set(&tmp.trust_file);
    let root = tmp.root();
    let live_pid = std::process::id();
    trust_root(
        root,
        Some("slice3c wake".to_string()),
        Some(&tmp.trust_file),
    )
    .expect("trust fixture root");

    // --- Live bound seat: W -> modal -> Enter -> atomic inbox + hop_count ---
    create_v5_task(root, "wake_task");
    enable_always_on(root, &tmp.trust_file, "wake_task", 4);
    set_task_next(root, "wake_task", "executor/e1 — run");
    bind_seat(
        root,
        "wake_task",
        "executor",
        "executor/e1",
        TransportKind::PiRpc,
        live_pid,
        None,
        None,
    );
    bind_seat(
        root,
        "wake_task",
        "planner",
        "planner/p1",
        TransportKind::Acp,
        live_pid,
        None,
        Some("acp-1"),
    );

    let mut state = fixture_state(root, "wake_task", false, 180, 55);
    assert!(state.repo_trusted);
    assert!(press(&mut state, KeyCode::Char('W')).is_empty());
    let default_summary = match &state.modal {
        Some(ModalState::ConfirmWake {
            task_id,
            roles,
            selected_idx,
            summary,
        }) => {
            assert_eq!(task_id, "wake_task");
            assert_eq!(
                roles,
                &vec![
                    "executor".to_string(),
                    "planner".to_string(),
                    "reviewer".to_string(),
                    "tracker".to_string(),
                    "solo".to_string()
                ]
            );
            assert_eq!(*selected_idx, 0, "next=executor must preselect executor");
            assert!(summary.contains("wake from orbit-tui on wake_task"));
            summary.clone()
        }
        other => panic!("expected ConfirmWake modal, got {other:?}"),
    };
    let modal_screen = render_screen(&state, 180, 55);
    assert!(modal_screen.contains("Confirm & Wake"));
    assert!(modal_screen.contains("> executor"));
    assert!(modal_screen.contains("executor/e1 [live] (pi_rpc)"));
    assert!(modal_screen.contains("planner/p1 [live] (acp)"));
    assert!(modal_screen.contains("[unbound]"));
    assert!(modal_screen.contains("wake from orbit-tui on wake_task"));
    assert!(modal_screen.contains("never spawns"));

    // Type + backspace + role navigation keep modal state coherent.
    assert!(press(&mut state, KeyCode::Char('!')).is_empty());
    match &state.modal {
        Some(ModalState::ConfirmWake { summary, .. }) => {
            assert_eq!(summary, &format!("{default_summary}!"));
        }
        other => panic!("expected ConfirmWake modal, got {other:?}"),
    }
    assert!(press(&mut state, KeyCode::Backspace).is_empty());
    assert!(press(&mut state, KeyCode::Char('j')).is_empty());
    match &state.modal {
        Some(ModalState::ConfirmWake { selected_idx, .. }) => assert_eq!(*selected_idx, 1),
        other => panic!("expected ConfirmWake modal, got {other:?}"),
    }
    assert!(press(&mut state, KeyCode::Char('k')).is_empty());
    match &state.modal {
        Some(ModalState::ConfirmWake {
            selected_idx,
            summary,
            ..
        }) => {
            assert_eq!(*selected_idx, 0);
            assert_eq!(summary, &default_summary);
        }
        other => panic!("expected ConfirmWake modal, got {other:?}"),
    }

    let action = take_wake(press(&mut state, KeyCode::Enter));
    assert_eq!(action.task_id, "wake_task");
    assert_eq!(action.role, "executor");
    assert_eq!(action.summary, default_summary);
    assert!(state.modal.is_none());

    let rev_before = task_state(root, "wake_task").board_revision;
    let outcome = execute_wake_role(root, &action);
    assert!(outcome.ok, "wake failed: {outcome:?}");
    assert_eq!(outcome.exit_code, 0);
    assert!(outcome.message.contains("Enqueued wake"));
    let inbox_path = root.join(".orbit/inbox/executor.jsonl");
    let inbox_text = fs::read_to_string(&inbox_path).expect("executor inbox written");
    let inbox_lines: Vec<&str> = inbox_text.lines().collect();
    assert_eq!(inbox_lines.len(), 1);
    let ticket: Value = serde_json::from_str(inbox_lines[0]).expect("wake ticket JSON");
    assert_eq!(ticket["kind"], "wake");
    assert_eq!(ticket["task_id"], "wake_task");
    assert_eq!(ticket["target_role"], "executor");
    assert_eq!(ticket["from_actor"], "solo/orbit-tui");
    assert_eq!(ticket["summary"], default_summary);
    assert_eq!(ticket["board_revision"], rev_before);
    assert!(
        ticket["id"]
            .as_str()
            .unwrap_or_default()
            .starts_with("wake_tui_")
    );
    let after_wake = task_state(root, "wake_task");
    assert_eq!(after_wake.hop_count, 1);
    assert_ne!(after_wake.board_revision, rev_before);
    assert_eq!(after_wake.seats["executor"].session_id, "executor/e1");
    let follow = state.reduce(AppEvent::MutationDone(outcome));
    assert!(follow.iter().any(|a| matches!(a, AppAction::FetchStatus)));
    assert!(state.modal.is_none());
    assert!(
        state
            .toast
            .as_ref()
            .expect("wake toast")
            .text
            .contains("Enqueued wake")
    );
    let fresh = v5_adapter::load_status_auto(root).expect("reload status");
    state.reduce(AppEvent::RefreshDone(Ok(fresh)));
    assert_eq!(
        state.selected_v5_task.as_ref().expect("v5 task").hop_count,
        1
    );
    assert!(
        render_screen(&state, 180, 55).contains("auto-wake 1/4"),
        "roster should reflect incremented hop count"
    );

    // --- Unbound role fails closed to a Human Gate Decision Card, no inbox ---
    create_v5_task(root, "unbound_task");
    enable_always_on(root, &tmp.trust_file, "unbound_task", 4);
    set_task_next(root, "unbound_task", "reviewer/r1 — audit");
    let mut unbound_state = fixture_state(root, "unbound_task", false, 180, 55);
    assert!(press(&mut unbound_state, KeyCode::Char('W')).is_empty());
    let unbound_modal = render_screen(&unbound_state, 180, 55);
    assert!(unbound_modal.contains("Confirm & Wake"));
    assert!(unbound_modal.contains("> reviewer"));
    assert!(unbound_modal.contains("[unbound]"));
    let unbound_action = take_wake(press(&mut unbound_state, KeyCode::Enter));
    assert_eq!(unbound_action.role, "reviewer");
    let unbound_outcome = execute_wake_role(root, &unbound_action);
    assert!(unbound_outcome.ok, "card should open cleanly");
    assert!(unbound_outcome.message.contains("role_unbound"));
    assert!(unbound_outcome.message.contains("opened card"));
    assert!(!root.join(".orbit/inbox/reviewer.jsonl").exists());
    let unbound_after = task_state(root, "unbound_task");
    assert_eq!(unbound_after.hop_count, 0);
    let unbound_card = unbound_after
        .cards
        .iter()
        .find(|c| c.context_refs.iter().any(|r| r == "wake:role_unbound"))
        .expect("role_unbound card");
    assert!(unbound_card.title.contains("role_unbound"));
    let _ = unbound_state.reduce(AppEvent::MutationDone(unbound_outcome));

    // --- Offline (exited) role fails closed to seat_offline card, no inbox ---
    create_v5_task(root, "offline_task");
    enable_always_on(root, &tmp.trust_file, "offline_task", 4);
    set_task_next(root, "offline_task", "reviewer/r1 — audit");
    bind_seat(
        root,
        "offline_task",
        "reviewer",
        "reviewer/r1",
        TransportKind::PiRpc,
        dead_pid(),
        None,
        None,
    );
    let mut offline_state = fixture_state(root, "offline_task", false, 180, 55);
    let offline_session = offline_state
        .selected_task_sessions
        .iter()
        .find(|s| s.role == "reviewer")
        .expect("offline reviewer seat");
    assert_eq!(offline_session.liveness, LivenessState::Exited);
    assert!(press(&mut offline_state, KeyCode::Char('W')).is_empty());
    let offline_modal = render_screen(&offline_state, 180, 55);
    assert!(offline_modal.contains("Confirm & Wake"));
    assert!(offline_modal.contains("> reviewer"));
    assert!(offline_modal.contains("reviewer/r1 [exited] (pi_rpc)"));
    let offline_action = take_wake(press(&mut offline_state, KeyCode::Enter));
    assert_eq!(offline_action.role, "reviewer");
    let offline_outcome = execute_wake_role(root, &offline_action);
    assert!(offline_outcome.ok, "card should open cleanly");
    assert!(offline_outcome.message.contains("seat_offline"));
    assert!(offline_outcome.message.contains("opened card"));
    assert!(!root.join(".orbit/inbox/reviewer.jsonl").exists());
    let offline_after = task_state(root, "offline_task");
    assert_eq!(offline_after.hop_count, 0);
    let offline_card = offline_after
        .cards
        .iter()
        .find(|c| c.context_refs.iter().any(|r| r == "wake:seat_offline"))
        .expect("seat_offline card");
    assert!(offline_card.title.contains("seat_offline"));
    let _ = offline_state.reduce(AppEvent::MutationDone(offline_outcome));
}

#[test]
fn scenario_04_unbind_modal_removes_seat_from_sessions_and_state() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempRoot::new("unbind");
    let _trust_env = TrustEnvGuard::set(&tmp.trust_file);
    let root = tmp.root();
    trust_root(
        root,
        Some("slice3c unbind".to_string()),
        Some(&tmp.trust_file),
    )
    .expect("trust fixture root");
    create_v5_task(root, "unbind_task");
    let live_pid = std::process::id();
    bind_seat(
        root,
        "unbind_task",
        "planner",
        "planner/p1",
        TransportKind::PiRpc,
        live_pid,
        None,
        None,
    );
    bind_seat(
        root,
        "unbind_task",
        "executor",
        "executor/e1",
        TransportKind::PiRpc,
        live_pid,
        None,
        None,
    );

    let mut state = fixture_state(root, "unbind_task", false, 160, 50);
    assert_eq!(state.selected_task_sessions.len(), 2);
    let sig_before = compute_watch_signature(root);

    assert!(press(&mut state, KeyCode::Char('U')).is_empty());
    match &state.modal {
        Some(ModalState::ConfirmUnbind {
            task_id,
            seats,
            selected_idx,
        }) => {
            assert_eq!(task_id, "unbind_task");
            assert_eq!(seats.len(), 2);
            assert_eq!(seats[0].role, "executor");
            assert_eq!(seats[0].session_id, "executor/e1");
            assert_eq!(seats[0].liveness, LivenessState::Live);
            assert_eq!(seats[1].role, "planner");
            assert_eq!(*selected_idx, 0);
        }
        other => panic!("expected ConfirmUnbind modal, got {other:?}"),
    }
    let modal_screen = render_screen(&state, 160, 50);
    assert!(modal_screen.contains("Confirm Seat Unbind"));
    assert!(modal_screen.contains("> executor"));
    assert!(modal_screen.contains("executor/e1 [live] (pi_rpc)"));
    assert!(modal_screen.contains("planner/p1 [live] (pi_rpc)"));
    assert!(modal_screen.contains("confirm unbind"));

    // Cancel with 'n' leaves both registries intact.
    assert!(press(&mut state, KeyCode::Char('n')).is_empty());
    assert!(state.modal.is_none());
    assert_eq!(load_task_sessions(root, "unbind_task").len(), 2);
    assert_eq!(
        compute_watch_signature(root),
        sig_before,
        "cancel must not mutate sessions.json"
    );

    // Confirm unbind executor from modal.
    assert!(press(&mut state, KeyCode::Char('U')).is_empty());
    let action = take_unbind(press(&mut state, KeyCode::Enter));
    assert_eq!(action.task_id, "unbind_task");
    assert_eq!(action.role, "executor");
    assert_eq!(action.session_id, "executor/e1");
    assert!(state.modal.is_none());
    let outcome = execute_unbind_seat(root, &action);
    assert!(outcome.ok, "unbind failed: {outcome:?}");
    assert_eq!(outcome.exit_code, 0);
    assert!(outcome.message.contains("Unbound role 'executor'"));

    let sessions_json: Value = serde_json::from_slice(
        &fs::read(root.join(".orbit/sessions.json")).expect("read sessions.json"),
    )
    .expect("sessions JSON");
    let rows = sessions_json["sessions"]
        .as_array()
        .expect("sessions array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["role"], "planner");
    assert_eq!(rows[0]["session_id"], "planner/p1");
    let persisted = task_state(root, "unbind_task");
    assert_eq!(persisted.seats.len(), 1);
    assert!(!persisted.seats.contains_key("executor"));
    assert_eq!(persisted.seats["planner"].session_id, "planner/p1");

    let follow = state.reduce(AppEvent::MutationDone(outcome));
    assert!(follow.iter().any(|a| matches!(a, AppAction::FetchStatus)));
    assert!(state.modal.is_none());
    assert!(
        state
            .toast
            .as_ref()
            .expect("unbind toast")
            .text
            .contains("Unbound role 'executor'")
    );
    let fresh = v5_adapter::load_status_auto(root).expect("reload status");
    state.reduce(AppEvent::RefreshDone(Ok(fresh)));
    assert_eq!(state.selected_task_sessions.len(), 1);
    assert_eq!(state.selected_task_sessions[0].role, "planner");
    assert_ne!(
        compute_watch_signature(root),
        sig_before,
        "watch signature must change when sessions.json changes"
    );
    let after_first = render_screen(&state, 160, 50);
    assert!(after_first.contains("planner/p1"));
    assert!(after_first.contains("pi_rpc"));
    assert_eq!(state.displayed_roster_roles(), vec!["planner"]);
    // Exclude both the bottom status bar (row 49) and the floating toast pill above it (row 48).
    let body_without_toast: String = after_first.lines().take(48).collect::<Vec<_>>().join("\n");
    assert!(!body_without_toast.contains("executor/e1"));

    // Unbind the remaining planner seat with 'y'.
    let sig_after_first = compute_watch_signature(root);
    assert!(press(&mut state, KeyCode::Char('U')).is_empty());
    let action2 = take_unbind(press(&mut state, KeyCode::Char('y')));
    assert_eq!(action2.role, "planner");
    assert_eq!(action2.session_id, "planner/p1");
    let outcome2 = execute_unbind_seat(root, &action2);
    assert!(outcome2.ok, "second unbind failed: {outcome2:?}");
    let sessions_after: Value = serde_json::from_slice(
        &fs::read(root.join(".orbit/sessions.json")).expect("read sessions.json"),
    )
    .expect("sessions JSON");
    assert!(
        sessions_after["sessions"]
            .as_array()
            .expect("sessions array")
            .is_empty()
    );
    let persisted_after = task_state(root, "unbind_task");
    assert!(persisted_after.seats.is_empty());
    assert_ne!(compute_watch_signature(root), sig_after_first);
    let follow = state.reduce(AppEvent::MutationDone(outcome2));
    assert!(follow.iter().any(|a| matches!(a, AppAction::FetchStatus)));
    let fresh = v5_adapter::load_status_auto(root).expect("reload status 2");
    state.reduce(AppEvent::RefreshDone(Ok(fresh)));
    assert!(state.selected_task_sessions.is_empty());
    assert!(!render_screen(&state, 160, 50).contains("Role Seat Roster"));
}

#[test]
fn scenario_05_readonly_and_v4_coexistence_guard_mode_wake_unbind() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempRoot::new("readonly");
    let _trust_env = TrustEnvGuard::set(&tmp.trust_file);
    let root = tmp.root();
    trust_root(
        root,
        Some("slice3c readonly".to_string()),
        Some(&tmp.trust_file),
    )
    .expect("trust fixture root");
    create_v5_task(root, "ro_task");
    bind_seat(
        root,
        "ro_task",
        "executor",
        "executor/e1",
        TransportKind::PiRpc,
        std::process::id(),
        None,
        None,
    );

    let sessions_path = root.join(".orbit/sessions.json");
    let state_path = root.join(".orbit/tasks/ro_task/state.json");
    let events_path = root.join(".orbit/tasks/ro_task/events.jsonl");
    let ro_sessions = fs::read(&sessions_path).expect("sessions bytes");
    let ro_state = fs::read(&state_path).expect("state bytes");
    let ro_events = fs::read(&events_path).expect("events bytes");

    let mut state = fixture_state(root, "ro_task", true, 200, 50);
    assert!(state.readonly);
    let screen = render_screen(&state, 200, 50);
    assert!(screen.contains("READONLY"));
    assert!(screen.contains("Role Seat Roster"));
    assert!(screen.contains("executor/e1"));
    assert!(screen.contains("pi_rpc"));

    for key in ['M', 'W', 'U'] {
        let actions = press(&mut state, KeyCode::Char(key));
        assert!(
            actions.is_empty(),
            "readonly {key} must not emit mutation action: {actions:?}"
        );
        assert!(state.modal.is_none(), "readonly {key} must not open modal");
        let toast = state.toast.as_ref().expect("readonly toast");
        assert_eq!(toast.level, ToastLevel::Warn);
        assert!(
            toast.text.contains("readonly"),
            "unexpected readonly toast for {key}: {}",
            toast.text
        );
    }
    assert_eq!(
        fs::read(&sessions_path).expect("sessions bytes after"),
        ro_sessions,
        "readonly M/W/U must not mutate sessions.json"
    );
    assert_eq!(
        fs::read(&state_path).expect("state bytes after"),
        ro_state,
        "readonly M/W/U must not mutate state.json"
    );
    assert_eq!(
        fs::read(&events_path).expect("events bytes after"),
        ro_events,
        "readonly M/W/U must not append events.jsonl"
    );
    assert!(!root.join(".orbit/inbox").exists());

    // --- v4 coexistence: M/W/U blocked with toast, zero v5 files created ---
    let v4_tmp = TempRoot::new("v4");
    let v4_root = v4_tmp.root();
    write_file(
        v4_root,
        "ORBIT.md",
        "# ORBIT\n\n## Active task index\n\n| Added | Task ID | Purpose | State board |\n|---|---|---|---|\n",
    );
    write_file(
        v4_root,
        ".orbit/shared/README.md",
        "# Shared coordination\n\n<!-- orbit:claims:start -->\n\
         | Claim | Task | Session | Resources | Since | Job |\n\
         |---|---|---|---|---|---|\n\
         <!-- orbit:claims:end -->\n",
    );
    let v4_state_path = v4_root.join(".orbit/tasks/v4_task/state.md");
    let v4_state_md = "# Task: v4_task\n\n\
         ## Current state\n\n\
         - Goal: Legacy v4 task\n\
         - Mode: cowork\n\
         - State: ready\n\
         - Stage: single_stage\n\
         - Planner: planner/p1\n\
         - Executors: executor/e1\n\
         - Reviewer: (optional)\n\
         - Next: executor/e1 — legacy work\n\
         - Workspace: (current workspace)\n\
         - Blocked by / Unblock:\n\n\
         ## Handoffs\n\
         - 2026-12-24 10:00 planner/p1 — legacy\n\n\
         ## Decisions\n";
    write_file(v4_root, ".orbit/tasks/v4_task/state.md", v4_state_md);
    let status = v5_adapter::load_status_auto(v4_root).expect("load v4 status");
    let mut v4_state = AppState::new(
        v4_root.to_path_buf(),
        status,
        Some("v4_task".to_string()),
        false,
        false,
        (200, 50),
    );
    assert!(!v4_state.v5_active);
    assert!(v4_state.selected_v5_task.is_none());
    assert!(v4_state.selected_task_sessions.is_empty());
    let v4_screen = render_screen(&v4_state, 200, 50);
    assert!(v4_screen.contains("state.md · v4"));
    assert!(v4_screen.contains("v4_task"));
    assert!(!v4_screen.contains("· v5 ·"));
    assert!(!v4_screen.contains("Role Seat Roster"));

    for (key, expected_msg) in [
        ('M', "Execution mode toggle requires a v5 task"),
        ('W', "Confirm & Wake requires a v5 task"),
        ('U', "Unbind seat requires a v5 task"),
    ] {
        let actions = press(&mut v4_state, KeyCode::Char(key));
        assert!(
            actions.is_empty(),
            "v4 {key} must not emit mutation action: {actions:?}"
        );
        assert!(v4_state.modal.is_none(), "v4 {key} must not open modal");
        let toast = v4_state.toast.as_ref().expect("v4 toast");
        assert_eq!(toast.level, ToastLevel::Info);
        assert!(
            toast.text.contains(expected_msg),
            "unexpected v4 toast for {key}: {}",
            toast.text
        );
    }
    assert!(!v4_root.join(".orbit/tasks/v4_task/state.json").exists());
    assert!(!v4_root.join(".orbit/tasks/v4_task/events.jsonl").exists());
    assert!(!v4_root.join(".orbit/sessions.json").exists());
    assert!(!v4_root.join(".orbit/inbox").exists());
    assert_eq!(
        fs::read_to_string(&v4_state_path).expect("v4 state.md"),
        v4_state_md,
        "v4 state.md must remain unchanged"
    );
}

#[test]
fn scenario_06_deferred_wake_visibility_on_board_and_live_tab() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempRoot::new("deferred_vis");
    let root = tmp.root();
    create_v5_task(root, "defer_task");
    enable_always_on(root, &tmp.trust_file, "defer_task", 10);
    bind_seat(
        root,
        "defer_task",
        "executor",
        "executor/e1",
        TransportKind::RexBlock,
        std::process::id(),
        None,
        None,
    );

    let future_retry_ms = orbit_core::v5::acp_events::now_epoch_ms().saturating_add(3_000);
    write_file(
        root,
        ".orbit/daemon/effects.jsonl",
        &format!(
            "{}\n",
            serde_json::json!({
                "effect_id": "eff_defer001",
                "ticket_id": "wake_defer_1",
                "task_id": "defer_task",
                "target_role": "executor",
                "session_id": "executor/e1",
                "transport": "rex_block",
                "status": "deferred",
                "attempt": 1,
                "detail": "draft_wait deferred rex injection (draft_non_empty=true)",
                "ts": "2026-12-28 22:55",
                "defer_reason": "draft",
                "deferred_since_ms": future_retry_ms.saturating_sub(2_000),
                "next_retry_at_ms": future_retry_ms,
                "consecutive_defers": 1
            })
        ),
    );

    let state = fixture_state(root, "defer_task", false, 220, 50);
    assert!(state.live_runtime.deferred_wakes.contains_key("executor"));
    let screen = render_screen(&state, 220, 50);
    assert!(
        screen.contains("deferred (draft)"),
        "Board Role Seat Roster must display deferred (draft):\n{screen}"
    );
    assert!(
        screen.contains("Wake deferred:"),
        "Board Role Seat Roster must surface cross-role Wake deferred hint:\n{screen}"
    );

    // Once superseded, deferred status disappears cleanly.
    let mut existing =
        fs::read_to_string(root.join(".orbit/daemon/effects.jsonl")).expect("read effects");
    existing.push_str(&format!(
        "{}\n",
        serde_json::json!({
            "effect_id": "eff_super001",
            "ticket_id": "wake_defer_1",
            "task_id": "defer_task",
            "target_role": "executor",
            "transport": "handoff_guard",
            "status": "superseded",
            "attempt": 0,
            "detail": "superseded by planner handoff",
            "ts": "2026-12-28 22:56"
        })
    ));
    write_file(root, ".orbit/daemon/effects.jsonl", &existing);
    let cleared = fixture_state(root, "defer_task", false, 220, 50);
    assert!(cleared.live_runtime.deferred_wakes.is_empty());
    let cleared_screen = render_screen(&cleared, 220, 50);
    assert!(!cleared_screen.contains("Wake deferred:"));
}
