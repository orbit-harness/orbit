//! Stage 02 P1.1A `orbit-core` model, liveness, seat-status priority, settings,
//! and interactive catalog contract tests.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::settings::{
    DEFAULT_TERMD_COLS, DEFAULT_TERMD_ROWS, DEFAULT_TUI_TERMINAL_PREFIX,
    resolve_termd_default_size, resolve_tui_terminal_prefix,
};
use orbit_core::storage::{CreateTaskRequest, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v5::acp_catalog::{interactive_harness_ids, resolve_interactive_command};
use orbit_core::v5::schema::{LivenessState, RoleSeat, TaskMode};
use orbit_core::v5::seat_status::{
    SeatRuntimeState, SeatRuntimeStatus, SeatStatusSource, read_seat_status, upsert_seat_status,
};
use orbit_core::v5::sessions::{
    BindRoleRequest, TransportKind, bind_role_with_generation, evaluate_session_liveness,
    list_sessions,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempRepo {
    root: PathBuf,
}

impl TempRepo {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let raw =
            std::env::temp_dir().join(format!("orbit-p11a-{label}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(raw.join(".orbit/tasks")).unwrap();
        fs::write(raw.join("ORBIT.md"), "# ORBIT\n\n## Active task index\n").unwrap();
        let root = fs::canonicalize(&raw).unwrap();
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn create_task(root: &Path, task_id: &str) {
    let mut storage = JsonlDirStorage::open(root, OpenMode::ReadWrite).unwrap();
    let mut req = CreateTaskRequest::simple(task_id, "P1.1A model test task", "planner/p1");
    req.mode = TaskMode::Cowork;
    req.workspace = root.display().to_string();
    req.next = "planner — start".to_string();
    storage.create_task(req).unwrap();
}

fn bind_req(
    task_id: &str,
    role: &str,
    session_id: &str,
    transport: TransportKind,
    handle: Option<&str>,
) -> BindRoleRequest {
    BindRoleRequest {
        task_id: task_id.to_string(),
        role: role.to_string(),
        session_id: session_id.to_string(),
        harness: Some("pi".to_string()),
        transport,
        handle: handle.map(str::to_string),
        acp_session_id: None,
        cwd: None,
        model: None,
        thinking: None,
        host: None,
        pid: None,
        replace: false,
        liveness_override: None,
    }
}

#[test]
fn bind_role_with_generation_persists_seat_and_native_termd_liveness() {
    let repo = TempRepo::new("bind-gen");
    create_task(repo.path(), "demo");

    let record = bind_role_with_generation(
        repo.path(),
        bind_req(
            "demo",
            "executor",
            "executor/term-abc",
            TransportKind::NativeTermd,
            Some("termd://term_abc"),
        ),
        Some(42),
        2.0,
    )
    .unwrap();
    assert_eq!(record.termd_generation, Some(42));
    assert_eq!(record.transport, TransportKind::NativeTermd);
    assert_eq!(record.liveness, LivenessState::Live);

    // Persisted into `.orbit/sessions.json`.
    let sessions_raw = fs::read_to_string(repo.path().join(".orbit/sessions.json")).unwrap();
    let sessions_json: serde_json::Value = serde_json::from_str(&sessions_raw).unwrap();
    assert_eq!(sessions_json["sessions"][0]["termd_generation"], 42);
    assert_eq!(sessions_json["sessions"][0]["transport"], "native_termd");
    assert_eq!(sessions_json["sessions"][0]["handle"], "termd://term_abc");
    assert!(
        sessions_json["revision"]
            .as_str()
            .is_some_and(|r| !r.is_empty())
    );

    // Persisted into `TaskStateV5::seats` (`RoleSeat`).
    let ro = JsonlDirStorage::open(repo.path(), OpenMode::ReadOnly).unwrap();
    let state = ro.get_task("demo").unwrap();
    let seat: &RoleSeat = state.seats.get("executor").expect("projected RoleSeat");
    assert_eq!(seat.termd_generation, Some(42));
    assert_eq!(seat.transport.as_deref(), Some("native_termd"));
    assert_eq!(seat.handle.as_deref(), Some("termd://term_abc"));
    assert_eq!(seat.liveness, LivenessState::Live);

    // list_sessions round-trips generation + Live liveness without a PID.
    let listed = list_sessions(repo.path(), Some("demo")).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].termd_generation, Some(42));
    assert_eq!(listed[0].liveness, LivenessState::Live);

    // Liveness rules for NativeTermd seats.
    assert_eq!(
        evaluate_session_liveness(
            TransportKind::NativeTermd,
            None,
            None,
            None,
            Some("termd://term_abc")
        ),
        LivenessState::Live
    );
    assert_eq!(
        evaluate_session_liveness(
            TransportKind::NativeTermd,
            None,
            Some("localhost"),
            None,
            Some("termd://term_abc")
        ),
        LivenessState::Live
    );
    assert_eq!(
        evaluate_session_liveness(
            TransportKind::NativeTermd,
            None,
            None,
            None,
            Some("remote:term_abc")
        ),
        LivenessState::Unverifiable
    );
    assert_eq!(
        evaluate_session_liveness(
            TransportKind::NativeTermd,
            None,
            Some("remote-host.invalid"),
            None,
            Some("termd://term_abc")
        ),
        LivenessState::Unverifiable
    );
    assert_eq!(
        evaluate_session_liveness(TransportKind::NativeTermd, None, None, None, None),
        LivenessState::Unverifiable
    );
    // An explicit exiting PID still wins over the NativeTermd handle rule.
    assert_eq!(
        evaluate_session_liveness(
            TransportKind::NativeTermd,
            Some(0),
            None,
            None,
            Some("termd://term_abc")
        ),
        LivenessState::Exited
    );

    // Legacy `sessions.json` without `termd_generation` deserializes cleanly.
    let legacy_repo = TempRepo::new("legacy-sessions");
    create_task(legacy_repo.path(), "legacy");
    let legacy_json = r#"{
        "schema_version": 1,
        "revision": "legacy-revision",
        "sessions": [{
            "task_id": "legacy",
            "role": "executor",
            "session_id": "executor/old",
            "transport": "rex_block",
            "liveness": "live",
            "bound_at": "2026-12-28 10:00",
            "updated_at": "2026-12-28 10:00"
        }]
    }"#;
    fs::write(legacy_repo.path().join(".orbit/sessions.json"), legacy_json).unwrap();
    let legacy_list = list_sessions(legacy_repo.path(), Some("legacy")).unwrap();
    assert_eq!(legacy_list.len(), 1);
    assert_eq!(legacy_list[0].termd_generation, None);
    assert_eq!(legacy_list[0].seat_key(), "executor");
    let reserialized = serde_json::to_string(&legacy_list[0]).unwrap();
    assert!(!reserialized.contains("termd_generation"));

    // Legacy `RoleSeat` without `termd_generation` also deserializes cleanly.
    let legacy_seat: RoleSeat = serde_json::from_str(
        r#"{
            "role": "executor",
            "session_id": "executor/old",
            "updated_at": "2026-12-28 10:00"
        }"#,
    )
    .unwrap();
    assert_eq!(legacy_seat.termd_generation, None);
    assert_eq!(legacy_seat.seat_key(), "executor");
}

#[test]
fn seat_status_source_termd_priority_blocks_probe_and_yields_to_non_idle_hook_acp() {
    assert_eq!(SeatStatusSource::Acp.priority(), 4);
    assert_eq!(SeatStatusSource::Hook.priority(), 3);
    assert_eq!(SeatStatusSource::Termd.priority(), 2);
    assert_eq!(SeatStatusSource::Probe.priority(), 1);
    assert_eq!(SeatStatusSource::Daemon.priority(), 0);

    let repo = TempRepo::new("seat-priority");
    create_task(repo.path(), "prio");
    let seat = bind_role_with_generation(
        repo.path(),
        bind_req(
            "prio",
            "executor",
            "executor/e",
            TransportKind::ExternalCard,
            None,
        ),
        None,
        2.0,
    )
    .unwrap();
    let root = repo.path();
    let source_report = |state, source, now| SeatRuntimeStatus::new(&seat, state, source, now);

    // Termd status writes cleanly.
    assert!(
        upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Working, SeatStatusSource::Termd, 100)
        )
        .unwrap()
    );
    let stored = read_seat_status(root, "prio", "executor").unwrap().unwrap();
    assert_eq!(stored.source, SeatStatusSource::Termd);
    assert_eq!(stored.state, SeatRuntimeState::Working);

    // Probe is always blocked by Termd (even later timestamps).
    assert!(
        !upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Idle, SeatStatusSource::Probe, 110)
        )
        .unwrap()
    );
    // Lower-priority Termd over non-Idle Hook is blocked.
    assert!(
        upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Idle, SeatStatusSource::Termd, 200)
        )
        .unwrap()
    );
    assert!(
        !upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Working, SeatStatusSource::Probe, 210)
        )
        .unwrap()
    );
    // Hook (higher priority) takes over from Termd.
    assert!(
        upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Working, SeatStatusSource::Hook, 300)
        )
        .unwrap()
    );
    let stored = read_seat_status(root, "prio", "executor").unwrap().unwrap();
    assert_eq!(stored.source, SeatStatusSource::Hook);
    assert_eq!(stored.state, SeatRuntimeState::Working);

    // Termd yields to non-Idle Hook.
    assert!(
        !upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Idle, SeatStatusSource::Termd, 310)
        )
        .unwrap()
    );
    let stored = read_seat_status(root, "prio", "executor").unwrap().unwrap();
    assert_eq!(stored.source, SeatStatusSource::Hook);
    assert_eq!(stored.state, SeatRuntimeState::Working);

    // Once Hook reports Idle, Termd can take over with a newer timestamp.
    assert!(
        upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Idle, SeatStatusSource::Hook, 400)
        )
        .unwrap()
    );
    assert!(
        upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Working, SeatStatusSource::Termd, 410)
        )
        .unwrap()
    );
    let stored = read_seat_status(root, "prio", "executor").unwrap().unwrap();
    assert_eq!(stored.source, SeatStatusSource::Termd);
    assert_eq!(stored.state, SeatRuntimeState::Working);

    // Acp (higher priority) takes over from Termd and blocks later Termd reports.
    assert!(
        upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Working, SeatStatusSource::Acp, 500)
        )
        .unwrap()
    );
    assert!(
        !upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Blocked, SeatStatusSource::Termd, 510)
        )
        .unwrap()
    );
    let stored = read_seat_status(root, "prio", "executor").unwrap().unwrap();
    assert_eq!(stored.source, SeatStatusSource::Acp);
    assert_eq!(stored.state, SeatRuntimeState::Working);

    // Termd still updates over an Acp Idle baseline.
    assert!(
        upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Idle, SeatStatusSource::Acp, 600)
        )
        .unwrap()
    );
    assert!(
        upsert_seat_status(
            root,
            source_report(SeatRuntimeState::Blocked, SeatStatusSource::Termd, 610)
        )
        .unwrap()
    );
    let stored = read_seat_status(root, "prio", "executor").unwrap().unwrap();
    assert_eq!(stored.source, SeatStatusSource::Termd);
    assert_eq!(stored.state, SeatRuntimeState::Blocked);
}

#[test]
fn tui_and_termd_settings_resolution_precedence_and_clamping() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = TempRepo::new("settings");
    let global_dir = std::env::temp_dir().join(format!(
        "orbit-p11a-global-settings-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&global_dir).unwrap();
    let prev_config_dir = std::env::var_os("ORBIT_CONFIG_DIR");
    // SAFETY: serialized via ENV_LOCK and restored before the test returns.
    unsafe {
        std::env::set_var("ORBIT_CONFIG_DIR", &global_dir);
    }

    let global_settings_path = global_dir.join("settings.json");
    let repo_settings_path = repo.path().join(".orbit/settings.json");

    // No repo or global settings -> built-in defaults.
    assert_eq!(
        resolve_tui_terminal_prefix(Some(repo.path())),
        DEFAULT_TUI_TERMINAL_PREFIX
    );
    assert_eq!(
        resolve_tui_terminal_prefix(None),
        DEFAULT_TUI_TERMINAL_PREFIX
    );
    assert_eq!(
        resolve_termd_default_size(Some(repo.path())),
        (DEFAULT_TERMD_COLS, DEFAULT_TERMD_ROWS)
    );
    assert_eq!(
        resolve_termd_default_size(None),
        (DEFAULT_TERMD_COLS, DEFAULT_TERMD_ROWS)
    );

    // Global settings apply when no repo override exists.
    fs::write(
        &global_settings_path,
        r#"{
            "schema_version": 1,
            "orbit_version": "test",
            "harnesses": [],
            "skills": [],
            "updated_at": "2027-01-01 00:00",
            "tui": {"terminal_prefix": "ctrl+b"},
            "termd": {"default_cols": 120, "default_rows": 40}
        }"#,
    )
    .unwrap();
    assert_eq!(resolve_tui_terminal_prefix(Some(repo.path())), "ctrl+b");
    assert_eq!(resolve_tui_terminal_prefix(None), "ctrl+b");
    assert_eq!(resolve_termd_default_size(Some(repo.path())), (120, 40));
    assert_eq!(resolve_termd_default_size(None), (120, 40));

    // Repo settings override global settings (and prefix is trimmed).
    fs::write(
        &repo_settings_path,
        r#"{
            "schema_version": 1,
            "skills": [],
            "tui": {"terminal_prefix": "  ctrl+g  "},
            "termd": {"default_cols": 100, "default_rows": 30}
        }"#,
    )
    .unwrap();
    assert_eq!(resolve_tui_terminal_prefix(Some(repo.path())), "ctrl+g");
    assert_eq!(resolve_termd_default_size(Some(repo.path())), (100, 30));

    // Tiny values clamp to safe bounds; blank prefix falls back to global.
    fs::write(
        &repo_settings_path,
        r#"{
            "schema_version": 1,
            "skills": [],
            "tui": {"terminal_prefix": "   "},
            "termd": {"default_cols": 2, "default_rows": 1}
        }"#,
    )
    .unwrap();
    assert_eq!(resolve_tui_terminal_prefix(Some(repo.path())), "ctrl+b");
    assert_eq!(resolve_termd_default_size(Some(repo.path())), (20, 6));

    // Global tiny values clamp too; blank global prefix falls back to built-in default.
    fs::remove_file(&repo_settings_path).unwrap();
    fs::write(
        &global_settings_path,
        r#"{
            "schema_version": 1,
            "orbit_version": "test",
            "harnesses": [],
            "skills": [],
            "updated_at": "2027-01-01 00:00",
            "tui": {"terminal_prefix": "   "},
            "termd": {"default_cols": 1, "default_rows": 3}
        }"#,
    )
    .unwrap();
    assert_eq!(
        resolve_tui_terminal_prefix(Some(repo.path())),
        DEFAULT_TUI_TERMINAL_PREFIX
    );
    assert_eq!(resolve_termd_default_size(Some(repo.path())), (20, 6));

    // Restore environment and clean up.
    // SAFETY: serialized via ENV_LOCK.
    unsafe {
        match prev_config_dir {
            Some(prev) => std::env::set_var("ORBIT_CONFIG_DIR", prev),
            None => std::env::remove_var("ORBIT_CONFIG_DIR"),
        }
    }
    let _ = fs::remove_dir_all(&global_dir);
}

#[test]
fn interactive_command_and_harness_ids_resolve_from_catalog() {
    let cases: [(&str, &[&str]); 8] = [
        ("pi", &["pi"]),
        ("antigravity", &["agy"]),
        ("agy", &["agy"]),
        ("codex", &["codex"]),
        ("claude-code", &["claude"]),
        ("claude", &["claude"]),
        ("opencode", &["opencode"]),
        ("opencode-acp", &["opencode"]),
    ];
    for (harness, expected) in cases {
        let cmd = resolve_interactive_command(harness)
            .unwrap_or_else(|| panic!("missing interactive_cmd for {harness}"));
        assert_eq!(cmd, expected, "unexpected interactive_cmd for {harness}");
    }
    assert_eq!(resolve_interactive_command("not-a-real-harness"), None);
    assert_eq!(resolve_interactive_command("   "), None);

    let ids = interactive_harness_ids();
    let unique: BTreeSet<&String> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "duplicate harness ids: {ids:?}");
    for required in ["pi", "antigravity", "codex", "claude-code", "opencode"] {
        assert!(
            ids.iter().any(|id| id == required),
            "interactive_harness_ids missing {required}: {ids:?}"
        );
    }
    for id in &ids {
        let cmd = resolve_interactive_command(id)
            .unwrap_or_else(|| panic!("interactive_harness_ids listed {id} without a command"));
        assert!(!cmd.is_empty());
        assert!(cmd.iter().all(|arg| !arg.trim().is_empty()));
    }
}
