use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::storage::{
    AcquireClaimRequest, CreateTaskRequest, JsonlDirStorage, OpenCardRequest, OpenMode, Storage,
    UpsertSliceRequest,
};
use orbit_core::v4::{DecideRequest, HandoffRequest, ReleaseRequest};
use orbit_core::v5::schema::{
    CardOption, CardStatus, DecisionCardKind, DepEdge, DepKind, LivenessState, RoleSeat,
    SliceOutcome, TaskStateV5, WorkState,
};
use orbit_tui::app::{AppAction, AppEvent, AppState, ModalState, ToastLevel};
use orbit_tui::v5_adapter::{
    self, CardAnswerAction, execute_answer_card, execute_decide, execute_handoff, execute_release,
};
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "orbit-slice2c-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp root");
        let path = fs::canonicalize(&path).expect("canonical temp root");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_file(base: &Path, relative: &str, content: &str) {
    let path = base.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, content).expect("write fixture file");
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

fn press_ctrl(state: &mut AppState, c: char) -> Vec<AppAction> {
    state.reduce(AppEvent::Key(KeyEvent::new(
        KeyCode::Char(c),
        KeyModifiers::CONTROL,
    )))
}

fn type_text(state: &mut AppState, text: &str) {
    for ch in text.chars() {
        let actions = press(state, KeyCode::Char(ch));
        assert!(actions.is_empty(), "typing {ch:?} must not emit actions");
    }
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

fn create_v5_task(root: &Path, task_id: &str, goal: &str) -> TaskStateV5 {
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open JsonlDir RW");
    store
        .create_task(CreateTaskRequest::simple(task_id, goal, "planner/p1"))
        .expect("create v5 task")
}

fn take_answer_card_action(actions: Vec<AppAction>) -> CardAnswerAction {
    assert_eq!(actions.len(), 1, "expected one action, got {actions:?}");
    match actions.into_iter().next().expect("one action") {
        AppAction::RunAnswerCard(action) => action,
        other => panic!("expected RunAnswerCard, got {other:?}"),
    }
}

fn assert_answer_card_modal(state: &AppState) -> &orbit_tui::app::AnswerCardModal {
    match &state.modal {
        Some(ModalState::AnswerCard(modal)) => modal,
        other => panic!("expected AnswerCard modal, got {other:?}"),
    }
}

fn create_select_card(
    root: &Path,
    task_id: &str,
    recommended: Option<&str>,
) -> orbit_core::v5::schema::DecisionCard {
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open JsonlDir RW");
    store
        .open_card(OpenCardRequest {
            task_id: task_id.to_string(),
            actor: "planner/p1".to_string(),
            slice_id: Some("s1".to_string()),
            title: "ID Type".to_string(),
            prompt: "Choose ID type".to_string(),
            context_refs: vec!["src/schema.rs:L42".to_string()],
            kind: DecisionCardKind::Select {
                options: vec![
                    CardOption {
                        id: "uuid".to_string(),
                        label: "UUID".to_string(),
                        description: Some("string identifier".to_string()),
                    },
                    CardOption {
                        id: "int64".to_string(),
                        label: "int64".to_string(),
                        description: None,
                    },
                ],
                recommended: recommended.map(str::to_string),
                multi: false,
            },
            timeout_at: None,
            op_id: None,
        })
        .expect("open select card")
        .1
}

fn create_confirm_card(root: &Path, task_id: &str) -> orbit_core::v5::schema::DecisionCard {
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open JsonlDir RW");
    store
        .open_card(OpenCardRequest {
            task_id: task_id.to_string(),
            actor: "planner/p1".to_string(),
            slice_id: None,
            title: "Deploy?".to_string(),
            prompt: "Deploy now?".to_string(),
            context_refs: Vec::new(),
            kind: DecisionCardKind::Confirm {
                default: Some(true),
                confirm_label: Some("Yes".to_string()),
                cancel_label: Some("No".to_string()),
            },
            timeout_at: None,
            op_id: None,
        })
        .expect("open confirm card")
        .1
}

fn create_input_card(
    root: &Path,
    task_id: &str,
    max_len: Option<usize>,
) -> orbit_core::v5::schema::DecisionCard {
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open JsonlDir RW");
    store
        .open_card(OpenCardRequest {
            task_id: task_id.to_string(),
            actor: "planner/p1".to_string(),
            slice_id: None,
            title: "Release name".to_string(),
            prompt: "Name the release".to_string(),
            context_refs: Vec::new(),
            kind: DecisionCardKind::Input {
                placeholder: Some("short name".to_string()),
                default: None,
                max_len,
            },
            timeout_at: None,
            op_id: None,
        })
        .expect("open input card")
        .1
}

fn create_editor_card(root: &Path, task_id: &str) -> orbit_core::v5::schema::DecisionCard {
    let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).expect("open JsonlDir RW");
    store
        .open_card(OpenCardRequest {
            task_id: task_id.to_string(),
            actor: "planner/p1".to_string(),
            slice_id: None,
            title: "Commit message".to_string(),
            prompt: "Edit the commit message".to_string(),
            context_refs: Vec::new(),
            kind: DecisionCardKind::Editor {
                initial_text: "line one".to_string(),
                language_hint: Some("markdown".to_string()),
            },
            timeout_at: None,
            op_id: None,
        })
        .expect("open editor card")
        .1
}

#[test]
fn scenario_01_native_v5_readonly_load_and_torn_tail_safety() {
    let tmp = TempRoot::new("load");
    let root = tmp.path();
    let task = create_v5_task(root, "v5_task", "Native v5 TUI load");
    let events_path = root.join(".orbit/tasks/v5_task/events.jsonl");
    let mut torn = fs::read(&events_path).expect("read events");
    assert!(!torn.is_empty());
    torn.extend_from_slice(b"{\"id\":\"torn_tail_from_crash\"");
    fs::write(&events_path, &torn).unwrap();
    let torn_bytes = fs::read(&events_path).unwrap();
    let state_bytes = fs::read(root.join(".orbit/tasks/v5_task/state.json")).unwrap();

    assert!(v5_adapter::is_v5_repo(root));
    let status = v5_adapter::load_status_auto(root).expect("load v5 status");
    assert_eq!(status.tasks.len(), 1);
    assert_eq!(status.tasks[0].task, "v5_task");
    assert_eq!(
        v5_adapter::load_v5_task_detail(root, "v5_task")
            .expect("v5 detail")
            .task_id,
        "v5_task"
    );

    let mut state = fixture_state(root, "v5_task", false, 120, 40);
    assert!(state.v5_active);
    assert!(state.selected_v5_task.is_some());
    let screen = render_screen(&state, 120, 40);
    assert!(!screen.contains("· v4 ·"));
    assert!(screen.contains("state.md"));
    assert!(screen.contains("v5_task"));
    assert!(screen.contains("Native v5 TUI load"));
    assert_eq!(
        fs::read(&events_path).unwrap(),
        torn_bytes,
        "read-only v5 load must leave torn events.jsonl byte-for-byte unchanged"
    );
    assert_eq!(
        fs::read(root.join(".orbit/tasks/v5_task/state.json")).unwrap(),
        state_bytes
    );
    assert_eq!(
        v5_adapter::load_v5_task_detail(root, "v5_task")
            .unwrap()
            .board_revision,
        task.board_revision
    );
    // A watch tick remains read-only and uses the v5 signature helper.
    let sig = v5_adapter::compute_watch_signature(root);
    state.last_watch_sig = sig.clone();
    assert_eq!(sig, v5_adapter::compute_watch_signature(root));
    assert_eq!(fs::read(&events_path).unwrap(), torn_bytes);
}

#[test]
fn scenario_02_interactive_four_primitive_decision_cards_and_readonly() {
    let tmp = TempRoot::new("cards");
    let root = tmp.path();
    create_v5_task(root, "card_task", "Interactive cards");
    let select = create_select_card(root, "card_task", Some("uuid"));
    let confirm = create_confirm_card(root, "card_task");
    let input = create_input_card(root, "card_task", Some(5));
    let editor = create_editor_card(root, "card_task");

    // --readonly blocks `a` before opening any modal.
    let mut readonly = fixture_state(root, "card_task", true, 140, 45);
    assert!(readonly.readonly);
    let actions = press(&mut readonly, KeyCode::Char('a'));
    assert!(actions.is_empty());
    assert!(readonly.modal.is_none());
    let toast = readonly.toast.as_ref().expect("readonly toast");
    assert!(toast.text.contains("readonly"));
    assert_eq!(toast.level, ToastLevel::Warn);
    assert!(render_screen(&readonly, 140, 45).contains("READONLY"));

    let mut state = fixture_state(root, "card_task", false, 140, 45);
    let board = render_screen(&state, 140, 45);
    assert!(board.contains("Pending Decision Cards (4)"));
    assert!(board.contains("a answer"));
    assert!(board.contains("ID Type"));
    assert!(board.contains("Deploy?"));
    assert!(board.contains("Release name"));
    assert!(board.contains("Commit message"));

    // 1. Select (with recommended `uuid`, highlighted with `*`, j/k navigation).
    let actions = press(&mut state, KeyCode::Char('a'));
    assert!(actions.is_empty());
    let modal = assert_answer_card_modal(&state);
    assert_eq!(modal.card.id, select.id);
    assert_eq!(modal.selected_idx, 0);
    let select_screen = render_screen(&state, 140, 45);
    assert!(select_screen.contains(&format!("Decision Card [{}] (select)", select.id)));
    assert!(select_screen.contains("UUID (uuid) *"));
    assert!(press(&mut state, KeyCode::Char('j')).is_empty());
    assert_eq!(assert_answer_card_modal(&state).selected_idx, 1);
    assert!(press(&mut state, KeyCode::Char('k')).is_empty());
    assert_eq!(assert_answer_card_modal(&state).selected_idx, 0);
    let actions = press(&mut state, KeyCode::Enter);
    let action = take_answer_card_action(actions);
    assert_eq!(action.task_id, "card_task");
    assert_eq!(action.card_id, select.id);
    assert_eq!(action.actor, "solo/orbit-tui");
    assert_eq!(action.status, CardStatus::Answered);
    assert_eq!(action.value, json!("uuid"));
    let outcome = execute_answer_card(root, &action);
    assert!(outcome.ok);
    assert_eq!(outcome.exit_code, 0);

    // 2. Confirm (toggle n/y, submit boolean true).
    let mut state = fixture_state(root, "card_task", false, 140, 45);
    assert_eq!(press(&mut state, KeyCode::Char('a')).len(), 0);
    let modal = assert_answer_card_modal(&state);
    assert_eq!(modal.card.id, confirm.id);
    assert!(modal.confirm_value);
    let confirm_screen = render_screen(&state, 140, 45);
    assert!(confirm_screen.contains(&format!("Decision Card [{}] (confirm)", confirm.id)));
    assert!(confirm_screen.contains("[ Yes ]"));
    assert!(confirm_screen.contains("[ No ]"));
    assert!(press(&mut state, KeyCode::Char('n')).is_empty());
    assert!(!assert_answer_card_modal(&state).confirm_value);
    assert!(press(&mut state, KeyCode::Char('y')).is_empty());
    assert!(assert_answer_card_modal(&state).confirm_value);
    let actions = press(&mut state, KeyCode::Enter);
    let action = take_answer_card_action(actions);
    assert_eq!(action.card_id, confirm.id);
    assert_eq!(action.status, CardStatus::Answered);
    assert_eq!(action.value, json!(true));
    assert!(execute_answer_card(root, &action).ok);

    // 3. Input (default/max_len counter, submit typed string "ok").
    let mut state = fixture_state(root, "card_task", false, 140, 45);
    assert_eq!(press(&mut state, KeyCode::Char('a')).len(), 0);
    let modal = assert_answer_card_modal(&state);
    assert_eq!(modal.card.id, input.id);
    type_text(&mut state, "ok");
    let input_screen = render_screen(&state, 140, 45);
    assert!(input_screen.contains(&format!("Decision Card [{}] (input)", input.id)));
    assert!(input_screen.contains("Input (2/5)"));
    let actions = press(&mut state, KeyCode::Enter);
    let action = take_answer_card_action(actions);
    assert_eq!(action.card_id, input.id);
    assert_eq!(action.status, CardStatus::Answered);
    assert_eq!(action.value, json!("ok"));
    assert!(execute_answer_card(root, &action).ok);

    // 4. Editor (multiline TextComposer, Ctrl-S submits newline-joined string).
    let mut state = fixture_state(root, "card_task", false, 140, 45);
    assert_eq!(press(&mut state, KeyCode::Char('a')).len(), 0);
    let modal = assert_answer_card_modal(&state);
    assert_eq!(modal.card.id, editor.id);
    assert_eq!(modal.editor.lines, vec!["line one".to_string()]);
    assert!(press(&mut state, KeyCode::Enter).is_empty());
    type_text(&mut state, "line two");
    let editor_screen = render_screen(&state, 140, 45);
    assert!(editor_screen.contains(&format!("Decision Card [{}] (editor)", editor.id)));
    assert!(editor_screen.contains("Editor (markdown)"));
    let actions = press_ctrl(&mut state, 's');
    let action = take_answer_card_action(actions);
    assert_eq!(action.card_id, editor.id);
    assert_eq!(action.status, CardStatus::Answered);
    assert_eq!(action.value, json!("line one\nline two"));
    assert!(execute_answer_card(root, &action).ok);

    let stored = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task("card_task")
        .unwrap();
    assert!(stored.pending_cards().is_empty());
    assert_eq!(stored.cards.len(), 4);
    assert_eq!(stored.cards[0].status, CardStatus::Answered);
    assert_eq!(
        stored.cards[0].response.as_ref().unwrap().value,
        json!("uuid")
    );
    assert_eq!(
        stored.cards[1].response.as_ref().unwrap().value,
        json!(true)
    );
    assert_eq!(
        stored.cards[2].response.as_ref().unwrap().value,
        json!("ok")
    );
    assert_eq!(
        stored.cards[3].response.as_ref().unwrap().value,
        json!("line one\nline two")
    );
    let cleared = fixture_state(root, "card_task", false, 140, 45);
    let cleared_screen = render_screen(&cleared, 140, 45);
    assert!(!cleared_screen.contains("Pending Decision Cards"));
}

#[test]
fn scenario_03_card_validation_guard_and_dismiss() {
    let tmp = TempRoot::new("dismiss");
    let root = tmp.path();
    create_v5_task(root, "dismiss_task", "Card validation and dismiss");
    let input = create_input_card(root, "dismiss_task", Some(5));

    let mut state = fixture_state(root, "dismiss_task", false, 140, 45);
    assert!(press(&mut state, KeyCode::Char('a')).is_empty());
    type_text(&mut state, "toolong");
    let over_screen = render_screen(&state, 140, 45);
    assert!(over_screen.contains("Input (7/5)"));
    let actions = press(&mut state, KeyCode::Enter);
    assert!(actions.is_empty(), "over-limit input must not emit action");
    match &state.modal {
        Some(ModalState::AnswerCard(modal)) => {
            assert_eq!(modal.card.id, input.id);
            assert!(
                modal
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("exceeds max_len 5"))
            );
        }
        other => panic!("expected AnswerCard modal, got {other:?}"),
    }
    let error_screen = render_screen(&state, 140, 45);
    assert!(error_screen.contains("exceeds max_len 5"));
    let still_pending = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task("dismiss_task")
        .unwrap();
    assert_eq!(still_pending.cards[0].status, CardStatus::Pending);

    let actions = press_ctrl(&mut state, 'd');
    let action = take_answer_card_action(actions);
    assert_eq!(action.task_id, "dismiss_task");
    assert_eq!(action.card_id, input.id);
    assert_eq!(action.status, CardStatus::Dismissed);
    assert_eq!(action.value, Value::Null);
    assert_eq!(action.actor, "solo/orbit-tui");
    let outcome = execute_answer_card(root, &action);
    assert!(outcome.ok);
    assert_eq!(outcome.exit_code, 0);
    let dismissed = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task("dismiss_task")
        .unwrap();
    assert_eq!(dismissed.cards[0].status, CardStatus::Dismissed);
    assert_eq!(
        dismissed.cards[0].response.as_ref().unwrap().value,
        Value::Null
    );
}

#[test]
fn scenario_04_slices_panel_and_three_valued_liveness_badges() {
    let tmp = TempRoot::new("slices");
    let root = tmp.path();
    create_v5_task(root, "plain_task", "No slices task");
    create_v5_task(root, "rich_task", "Rich slices and seats task");

    {
        let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
        store
            .upsert_slice(UpsertSliceRequest {
                task_id: "rich_task".to_string(),
                slice_id: "s1_done".to_string(),
                title: Some("Done slice".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: Some(Some("executor/e1".to_string())),
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Ready),
                outcome: None,
                depends_on: None,
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        store
            .upsert_slice(UpsertSliceRequest {
                task_id: "rich_task".to_string(),
                slice_id: "s1_done".to_string(),
                title: None,
                actor: "planner/p1".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: Some(Some("executor/e2".to_string())),
                write_scope: None,
                bump_attempt: true,
                state: Some(WorkState::Done),
                outcome: Some(Some(SliceOutcome::Succeeded)),
                depends_on: None,
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        store
            .upsert_slice(UpsertSliceRequest {
                task_id: "rich_task".to_string(),
                slice_id: "s3_wait".to_string(),
                title: Some("Waiting target".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: Some(Some("executor/e3".to_string())),
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Running),
                outcome: None,
                depends_on: None,
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        store
            .upsert_slice(UpsertSliceRequest {
                task_id: "rich_task".to_string(),
                slice_id: "s2_blocked".to_string(),
                title: Some("Blocked slice".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: Some(Some("executor/e4".to_string())),
                write_scope: None,
                bump_attempt: false,
                state: Some(WorkState::Blocked),
                outcome: None,
                depends_on: Some(vec![DepEdge {
                    target_id: "s3_wait".to_string(),
                    kind: DepKind::Blocks,
                }]),
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
    }

    // Inject 3-valued liveness seats directly into the v5 state snapshot.
    let state_path = root.join(".orbit/tasks/rich_task/state.json");
    let mut rich_state: TaskStateV5 =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    for (role, session, liveness) in [
        ("planner", "planner/p1", LivenessState::Live),
        ("executor", "executor/e1", LivenessState::Unverifiable),
        ("reviewer", "reviewer/r1", LivenessState::Exited),
    ] {
        rich_state.seats.insert(
            role.to_string(),
            RoleSeat {
                role: role.to_string(),
                slot: None,
                session_id: session.to_string(),
                harness: Some("fixture".to_string()),
                transport: None,
                liveness,
                host: None,
                pid: None,
                handle: None,
                termd_generation: None,
                acp_session_id: None,
                cwd: None,
                model: None,
                thinking: None,
                updated_at: "2026-12-24 17:00".to_string(),
            },
        );
    }
    rich_state.recompute_revision().unwrap();
    fs::write(&state_path, serde_json::to_vec_pretty(&rich_state).unwrap()).unwrap();

    let plain = fixture_state(root, "plain_task", false, 140, 40);
    let plain_screen = render_screen(&plain, 140, 40);
    assert!(!plain_screen.contains("Active Slices"));
    assert!(!plain_screen.contains("Pending Decision Cards"));

    let mut rich = fixture_state(root, "rich_task", false, 220, 50);
    let rich_screen = render_screen(&rich, 220, 50);
    assert!(!rich_screen.contains("· v4 ·"));
    assert!(rich_screen.contains("Active Slices (2)"));
    assert!(rich_screen.contains("s2_blocked"));
    assert!(rich_screen.contains("blocked by s3_wait"));
    assert!(rich_screen.contains("planner"));
    assert!(rich_screen.contains("idle"));
    assert!(rich_screen.contains("executor"));
    assert!(rich_screen.contains("unverif"));
    assert!(rich_screen.contains("reviewer"));
    assert!(rich_screen.contains("exited"));
    // Done slice `s1_done` is collapsed by default; `z` reveals all slices.
    assert!(press(&mut rich, KeyCode::Char('z')).is_empty());
    let all_slices_screen = render_screen(&rich, 220, 50);
    assert!(all_slices_screen.contains("s1_done"));
    assert!(all_slices_screen.contains("att#2"));
    assert!(all_slices_screen.contains("succeeded"));
}

#[test]
fn scenario_05_direct_v5_mutations_without_coord_py() {
    let tmp = TempRoot::new("mutations");
    let root = tmp.path();
    create_v5_task(root, "mut_task", "Direct v5 mutations");
    let missing_coord = root.join("missing-coord.py");
    assert!(!missing_coord.exists());
    // SAFETY: this integration test binary has no other test reading ORBIT_COORD_SCRIPT;
    // the nonexistent value proves v5 mutations never fall back to CoordBridge/coord.py.
    unsafe {
        std::env::set_var("ORBIT_COORD_SCRIPT", &missing_coord);
    }

    let initial = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task("mut_task")
        .unwrap();

    let handoff = execute_handoff(
        root,
        &HandoffRequest {
            task: "mut_task".to_string(),
            by: "planner/p1".to_string(),
            msg: "native handoff".to_string(),
            state: Some("review".to_string()),
            stage: None,
            next: Some("solo/p1 — audit".to_string()),
            blocker: None,
            expected: Some(initial.board_revision.clone()),
            op_id: Some("op-handoff-1".to_string()),
            decisions: vec!["native handoff decision".to_string()],
            print_prompt: false,
        },
    );
    assert!(handoff.ok, "handoff failed: {handoff:?}");
    assert_eq!(handoff.exit_code, 0);
    assert_eq!(handoff.label, "handoff");
    let after_handoff = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task("mut_task")
        .unwrap();
    assert_eq!(after_handoff.state, WorkState::Review);
    assert_eq!(after_handoff.next, "solo/p1 — audit");
    assert_eq!(after_handoff.handoff_count, 1);
    assert_eq!(after_handoff.decision_count, 1);
    let hot_path = root.join(".orbit/tasks/mut_task/state.md");
    let hot_after_handoff = fs::read_to_string(&hot_path).unwrap();
    assert!(hot_after_handoff.contains("# Task: mut_task"));
    assert!(hot_after_handoff.contains("- State: review"));
    assert!(hot_after_handoff.contains("native handoff"));
    assert!(hot_after_handoff.contains("native handoff decision"));
    assert_ne!(after_handoff.board_revision, initial.board_revision);

    let decide = execute_decide(
        root,
        &DecideRequest {
            task: "mut_task".to_string(),
            by: "planner/p1".to_string(),
            msg: "native decide".to_string(),
            kind: Some("decision".to_string()),
            expected: Some(after_handoff.board_revision.clone()),
            op_id: Some("op-decide-1".to_string()),
        },
    );
    assert!(decide.ok, "decide failed: {decide:?}");
    assert_eq!(decide.exit_code, 0);
    let after_decide = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task("mut_task")
        .unwrap();
    assert_eq!(after_decide.decision_count, 2);
    assert!(
        fs::read_to_string(&hot_path)
            .unwrap()
            .contains("native decide")
    );

    let claim = {
        let mut store = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
        store
            .acquire_claim(AcquireClaimRequest {
                task_id: "mut_task".to_string(),
                slice_id: None,
                session: "executor/e1".to_string(),
                resources: vec!["host/mut/device/0".to_string()],
                job: "native release fixture".to_string(),
                pid: None,
                host: None,
                ttl_seconds: None,
            })
            .unwrap()
    };
    let release = execute_release(
        root,
        &ReleaseRequest {
            task: "mut_task".to_string(),
            session: "executor/e1".to_string(),
            claim: claim.claim_id.clone(),
        },
    );
    assert!(release.ok, "release failed: {release:?}");
    assert_eq!(release.exit_code, 0);
    let claims_after = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .list_claims()
        .unwrap();
    assert!(claims_after.is_empty());

    let card = create_confirm_card(root, "mut_task");
    let answer = execute_answer_card(
        root,
        &CardAnswerAction {
            task_id: "mut_task".to_string(),
            card_id: card.id.clone(),
            actor: "solo/h1".to_string(),
            status: CardStatus::Answered,
            value: json!(true),
            note: Some("answered natively".to_string()),
        },
    );
    assert!(answer.ok, "answer card failed: {answer:?}");
    assert_eq!(answer.exit_code, 0);
    let after_answer = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task("mut_task")
        .unwrap();
    assert_eq!(after_answer.cards[0].status, CardStatus::Answered);
    assert_eq!(
        after_answer.cards[0].response.as_ref().unwrap().value,
        json!(true)
    );
    assert!(
        !fs::read_to_string(&hot_path)
            .unwrap()
            .contains("## Pending decisions")
    );

    let rev_before_stale = after_answer.board_revision.clone();
    let events_before_stale = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_events("mut_task", &Default::default())
        .unwrap()
        .len();
    let stale = execute_handoff(
        root,
        &HandoffRequest {
            task: "mut_task".to_string(),
            by: "planner/p1".to_string(),
            msg: "stale mutation".to_string(),
            state: None,
            stage: None,
            next: None,
            blocker: None,
            expected: Some(
                "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
            ),
            op_id: None,
            decisions: Vec::new(),
            print_prompt: false,
        },
    );
    assert!(!stale.ok);
    assert_eq!(stale.exit_code, 3);
    assert!(stale.message.contains("stale"));
    let after_stale = JsonlDirStorage::open(root, OpenMode::ReadOnly)
        .unwrap()
        .get_task("mut_task")
        .unwrap();
    assert_eq!(after_stale.board_revision, rev_before_stale);
    assert_eq!(
        JsonlDirStorage::open(root, OpenMode::ReadOnly)
            .unwrap()
            .get_events("mut_task", &Default::default())
            .unwrap()
            .len(),
        events_before_stale
    );
}

#[test]
fn scenario_06_v4_coexistence_zero_regression() {
    let tmp = TempRoot::new("v4");
    let root = tmp.path();
    write_file(
        root,
        "ORBIT.md",
        "# ORBIT\n\n## Active task index\n\n| Added | Task ID | Purpose | State board |\n|---|---|---|---|\n",
    );
    write_file(
        root,
        ".orbit/shared/README.md",
        "# Shared coordination\n\n<!-- orbit:claims:start -->\n\
         | Claim | Task | Session | Resources | Since | Job |\n\
         |---|---|---|---|---|---|\n\
         <!-- orbit:claims:end -->\n",
    );
    write_file(
        root,
        ".orbit/tasks/v4_task/state.md",
        "# Task: v4_task\n\n\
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
         ## Decisions\n",
    );
    assert!(!v5_adapter::is_v5_repo(root));
    assert!(!v5_adapter::is_v5_task(root, "v4_task"));
    assert!(v5_adapter::load_v5_task_detail(root, "v4_task").is_none());
    let status = v5_adapter::load_status_auto(root).expect("load v4 status");
    assert_eq!(status.tasks.len(), 1);
    assert_eq!(status.tasks[0].task, "v4_task");
    let state = AppState::new(
        root.to_path_buf(),
        status,
        Some("v4_task".to_string()),
        false,
        false,
        (140, 40),
    );
    assert!(!state.v5_active);
    assert!(state.selected_v5_task.is_none());
    let screen = render_screen(&state, 140, 40);
    assert!(screen.contains("state.md · v4"));
    assert!(screen.contains("v4_task"));
    assert!(!screen.contains("· v5"));
    assert!(!screen.contains("Active Slices"));
    assert!(!root.join(".orbit/tasks/v4_task/state.json").exists());
    assert!(!root.join(".orbit/tasks/v4_task/events.jsonl").exists());
    assert!(!root.join(".orbit/shared/claims.json").exists());
    assert!(!root.join(".orbit/inbox").exists());
}
