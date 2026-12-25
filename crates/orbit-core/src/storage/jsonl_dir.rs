use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use crate::OrbitError;
use crate::lock::AdvisoryLock;
use crate::root::{ROOT_INDEX, STATE_DIR, safe_relative_path, validate_canonical_root};
use crate::storage::{
    AcquireClaimRequest, AnswerCardRequest, CompactEventsRequest, CreateTaskRequest,
    DecisionV5Request, EventQuery, HandoffV5Request, OpenCardRequest, OpenMode,
    ReleaseClaimRequest, SetStateV5Request, Storage, UpsertSliceRequest, apply_acquire_claim,
    apply_answer_card_transition, apply_compact_events, apply_decision_transition,
    apply_handoff_transition, apply_open_card_transition, apply_release_claim,
    apply_set_state_transition, apply_upsert_slice_transition, build_created_task, filter_events,
    require_writable,
};
use crate::v4::reader::{check_task, is_valid_task_id};
use crate::v5::now_board_timestamp;
use crate::v5::projector::{
    project_orbit_index, project_shared_readme, render_hot_state_md_with_root,
};
use crate::v5::schema::{
    ClaimRecordV5, ClaimsFileV5, DecisionCard, InboxMessage, OrbitEvent, TaskSlice, TaskStateV5,
    V5_CLAIMS_REL, V5_EVENTS_FILE, V5_INBOX_DIR, V5_STATE_FILE, check_actor, check_role_name,
};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_JSONL_BYTES: usize = 32 * 1024 * 1024;
const HOT_MAX_DECISIONS: usize = 20;
const HOT_MAX_HANDOFFS: usize = 15;

/// Primary GPFS/NFS/Windows-safe `JsonlDir` SSOT backend.
///
/// Guarantees:
/// - `OpenMode::ReadOnly` NEVER mutates disk, NEVER truncates torn tails, and retries
///   cleanly on racing writer commits.
/// - `OpenMode::ReadWrite` serializes per-task / claims writes with Rust 1.89+
///   `AdvisoryLock`, repairs torn JSONL tails under lock before appending, and commits
///   JSON snapshots + projected Hot Markdown via atomic `temp + sync_all() + rename`.
#[derive(Debug, Clone)]
pub struct JsonlDirStorage {
    root: PathBuf,
    mode: OpenMode,
    lock_timeout_secs: f64,
}

impl JsonlDirStorage {
    pub fn open(root: &Path, mode: OpenMode) -> Result<Self, OrbitError> {
        let canonical = validate_canonical_root(root)?;
        Ok(Self {
            root: canonical,
            mode,
            lock_timeout_secs: 5.0,
        })
    }

    pub fn with_lock_timeout(mut self, timeout_secs: f64) -> Self {
        self.lock_timeout_secs = timeout_secs;
        self
    }

    fn task_state_rel(task_id: &str) -> String {
        format!(".orbit/tasks/{task_id}/{V5_STATE_FILE}")
    }

    fn task_events_rel(task_id: &str) -> String {
        format!(".orbit/tasks/{task_id}/{V5_EVENTS_FILE}")
    }

    fn task_hot_md_rel(task_id: &str) -> String {
        format!(".orbit/tasks/{task_id}/state.md")
    }

    fn inbox_rel(role: &str) -> String {
        format!("{V5_INBOX_DIR}/{role}.jsonl")
    }

    fn acquire_lock(&self, target: &str) -> Result<AdvisoryLock, OrbitError> {
        AdvisoryLock::acquire(&self.root, target, self.lock_timeout_secs)
    }

    fn read_state_file(&self, task_id: &str) -> Result<TaskStateV5, OrbitError> {
        check_task(task_id)?;
        let rel = Self::task_state_rel(task_id);
        let path = safe_relative_path(&self.root, &rel, false)?;
        if !path.is_file() {
            return Err(OrbitError::invalid(format!(
                "v5 task '{task_id}' not found"
            )));
        }

        // Retry briefly in ReadOnly mode in case of a transient rename race on GPFS/NFS.
        let attempts = if self.mode == OpenMode::ReadOnly {
            3
        } else {
            1
        };
        let mut last_err = None;
        for attempt in 0..attempts {
            match read_regular_bytes(&path) {
                Ok(bytes) => match serde_json::from_slice::<TaskStateV5>(&bytes) {
                    Ok(state) => return Ok(state),
                    Err(e) => {
                        last_err = Some(OrbitError::invalid(format!("corrupt state.json: {e}")))
                    }
                },
                Err(e) => last_err = Some(e),
            }
            if attempt + 1 < attempts {
                thread::sleep(Duration::from_millis(5));
            }
        }
        Err(last_err.unwrap_or_else(|| OrbitError::invalid("failed to read state.json")))
    }

    fn read_events_readonly_or_rw(&self, task_id: &str) -> Result<Vec<OrbitEvent>, OrbitError> {
        check_task(task_id)?;
        let rel = Self::task_events_rel(task_id);
        let path = safe_relative_path(&self.root, &rel, false)?;
        if !path.exists() {
            return Ok(Vec::new());
        }

        let attempts = if self.mode == OpenMode::ReadOnly {
            3
        } else {
            1
        };
        for attempt in 0..attempts {
            let bytes = read_regular_bytes(&path)?;
            let (events, had_torn_tail) = parse_jsonl_events(&bytes);
            if !had_torn_tail || attempt + 1 == attempts {
                return Ok(events);
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(Vec::new())
    }

    fn repair_and_read_events_under_lock(
        &self,
        task_id: &str,
    ) -> Result<(PathBuf, Vec<OrbitEvent>), OrbitError> {
        let rel = Self::task_events_rel(task_id);
        let path = safe_relative_path(&self.root, &rel, true)?;
        if !path.exists() {
            return Ok((path, Vec::new()));
        }

        let bytes = read_regular_bytes(&path)?;
        let (events, valid_end, had_torn_tail) = scan_jsonl_events_with_offset(&bytes);
        if had_torn_tail {
            let file = open_regular_rw(&path)?;
            file.set_len(valid_end as u64)?;
            file.sync_all()?;
        }
        Ok((path, events))
    }

    fn append_event_under_lock(
        &self,
        events_path: &Path,
        event: &OrbitEvent,
    ) -> Result<(), OrbitError> {
        let mut line = serde_json::to_string(event)
            .map_err(|e| OrbitError::invalid(format!("serialize event: {e}")))?;
        line.push('\n');

        let mut file = open_regular_rw(events_path)?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }

    fn persist_task_and_project_hot(
        &self,
        state: &TaskStateV5,
        events: &[OrbitEvent],
    ) -> Result<(), OrbitError> {
        let state_path =
            safe_relative_path(&self.root, &Self::task_state_rel(&state.task_id), true)?;
        let state_bytes = serde_json::to_vec_pretty(state)
            .map_err(|e| OrbitError::invalid(format!("serialize state.json: {e}")))?;
        atomic_write_file(&state_path, &state_bytes)?;

        let hot_md = render_hot_state_md_with_root(
            &self.root,
            state,
            events,
            HOT_MAX_DECISIONS,
            HOT_MAX_HANDOFFS,
        );
        let md_path = safe_relative_path(&self.root, &Self::task_hot_md_rel(&state.task_id), true)?;
        atomic_write_file(&md_path, hot_md.as_bytes())?;
        Ok(())
    }

    fn scaffold_task_readme(&self, state: &TaskStateV5) -> Result<(), OrbitError> {
        let rel = if state.record_path.trim().is_empty() {
            format!(".orbit/tasks/{}/records.md", state.task_id)
        } else {
            state.record_path.clone()
        };
        let path = safe_relative_path(&self.root, &rel, true)?;
        let body = format!(
            "# Task: {}\n\n## Purpose\n\n## Stages\n\n## Validation\n",
            state.task_id
        );
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(body.as_bytes())?;
                file.sync_all()?;
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(err) => Err(OrbitError::invalid(format!("create {rel}: {err}"))),
        }
    }

    fn read_claims_file(&self) -> Result<ClaimsFileV5, OrbitError> {
        let path = safe_relative_path(&self.root, V5_CLAIMS_REL, false)?;
        if !path.exists() {
            return Ok(ClaimsFileV5::default());
        }
        let bytes = read_regular_bytes(&path)?;
        serde_json::from_slice(&bytes)
            .map_err(|e| OrbitError::invalid(format!("corrupt claims.json: {e}")))
    }

    fn persist_claims_and_project(&self, claims_file: &ClaimsFileV5) -> Result<(), OrbitError> {
        let claims_path = safe_relative_path(&self.root, V5_CLAIMS_REL, true)?;
        let bytes = serde_json::to_vec_pretty(claims_file)
            .map_err(|e| OrbitError::invalid(format!("serialize claims.json: {e}")))?;
        atomic_write_file(&claims_path, &bytes)?;

        let shared_rel = ".orbit/shared/README.md";
        let shared_path = safe_relative_path(&self.root, shared_rel, true)?;
        let existing = if shared_path.is_file() {
            fs::read_to_string(&shared_path).ok()
        } else {
            None
        };
        let projected = project_shared_readme(existing.as_deref(), &claims_file.claims);
        atomic_write_file(&shared_path, projected.as_bytes())?;
        Ok(())
    }

    fn refresh_orbit_index(&self) -> Result<(), OrbitError> {
        let index_path = safe_relative_path(&self.root, ROOT_INDEX, false)?;
        let existing = if index_path.is_file() {
            fs::read_to_string(&index_path).ok()
        } else {
            None
        };
        let all_tasks = self.list_tasks(true)?;
        let projected = project_orbit_index(existing.as_deref(), &all_tasks);
        atomic_write_file(&index_path, projected.as_bytes())?;
        Ok(())
    }

    fn append_inbox_internal(&self, role: &str, msg: &InboxMessage) -> Result<(), OrbitError> {
        check_role_name(role)?;
        let rel = Self::inbox_rel(role);
        let _lock = self.acquire_lock(&rel)?;
        let path = safe_relative_path(&self.root, &rel, true)?;
        if path.exists() {
            let bytes = read_regular_bytes(&path)?;
            let (_msgs, valid_end, had_torn) = scan_jsonl_inbox_with_offset(&bytes);
            if had_torn {
                let file = open_regular_rw(&path)?;
                file.set_len(valid_end as u64)?;
                file.sync_all()?;
            }
        }
        let mut line = serde_json::to_string(msg)
            .map_err(|e| OrbitError::invalid(format!("serialize inbox message: {e}")))?;
        line.push('\n');
        let mut file = open_regular_rw(&path)?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
        Ok(())
    }
}

impl Storage for JsonlDirStorage {
    fn open_mode(&self) -> OpenMode {
        self.mode
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn list_tasks(&self, include_closed: bool) -> Result<Vec<TaskStateV5>, OrbitError> {
        let tasks_dir = self.root.join(STATE_DIR).join("tasks");
        if !tasks_dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&tasks_dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str()
                && is_valid_task_id(name)
                && path.join(V5_STATE_FILE).is_file()
            {
                names.push(name.to_string());
            }
        }
        names.sort();

        let mut out = Vec::with_capacity(names.len());
        for task_id in names {
            let state = self.read_state_file(&task_id)?;
            if include_closed || !state.state.is_terminal() {
                out.push(state);
            }
        }
        Ok(out)
    }

    fn list_archived_only_tasks(&self) -> Result<Vec<crate::model::TaskSummary>, OrbitError> {
        let tasks_dir = self.root.join(STATE_DIR).join("tasks");
        if !tasks_dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut archived = Vec::new();
        for entry in fs::read_dir(&tasks_dir)? {
            let entry = entry?;
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_valid_task_id(&name) {
                continue;
            }
            if path.join(V5_STATE_FILE).exists() || path.join("state.md").exists() {
                continue;
            }
            let records_file = path.join("records.md");
            let legacy_readme = path.join("README.md");
            let (record_candidate, record_label) = if records_file.is_file() {
                (records_file, "records.md")
            } else {
                (legacy_readme, "README.md")
            };
            if let Ok(rmeta) = fs::symlink_metadata(&record_candidate)
                && !rmeta.file_type().is_symlink()
                && rmeta.is_file()
            {
                archived.push(crate::model::TaskSummary {
                    task: name,
                    mode: "archived".to_string(),
                    state: "archived".to_string(),
                    stage: String::new(),
                    workspace: "(current workspace)".to_string(),
                    board_revision: String::new(),
                    next: format!("archived ({record_label} only)"),
                    owner: String::new(),
                    planner: String::new(),
                    executors: String::new(),
                    blocked: String::new(),
                    handoff_count: None,
                    decision_count: None,
                    archived_only: Some(true),
                    attention_reasons: Vec::new(),
                });
            }
        }
        archived.sort_by(|a, b| a.task.cmp(&b.task));
        Ok(archived)
    }

    fn get_task(&self, task_id: &str) -> Result<TaskStateV5, OrbitError> {
        self.read_state_file(task_id)
    }

    fn get_events(&self, task_id: &str, query: &EventQuery) -> Result<Vec<OrbitEvent>, OrbitError> {
        let _ = self.read_state_file(task_id)?;
        let events = self.read_events_readonly_or_rw(task_id)?;
        Ok(filter_events(&events, query))
    }

    fn create_task(&mut self, req: CreateTaskRequest) -> Result<TaskStateV5, OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let _idx_lock = self.acquire_lock(ROOT_INDEX)?;
        let _task_lock = self.acquire_lock(&Self::task_state_rel(&req.task_id))?;

        let existing = self.list_tasks(true)?;
        let (state, event) = build_created_task(req, &existing)?;
        let (events_path, _) = self.repair_and_read_events_under_lock(&state.task_id)?;
        self.append_event_under_lock(&events_path, &event)?;
        self.persist_task_and_project_hot(&state, std::slice::from_ref(&event))?;
        self.scaffold_task_readme(&state)?;
        self.refresh_orbit_index()?;
        Ok(state)
    }

    fn apply_handoff(
        &mut self,
        req: HandoffV5Request,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let _lock = self.acquire_lock(&Self::task_state_rel(&tid))?;
        let mut state = self.read_state_file(&tid)?;
        let (events_path, mut events) = self.repair_and_read_events_under_lock(&tid)?;
        let res = apply_handoff_transition(&mut state, &events, req)?;
        if !res.replayed {
            self.append_event_under_lock(&events_path, &res.event)?;
            events.push(res.event.clone());
            self.persist_task_and_project_hot(&state, &events)?;
            if let Some((role, msg)) = res.inbox {
                self.append_inbox_internal(&role, &msg)?;
            }
        }
        Ok((state, res.event))
    }

    fn apply_decision(
        &mut self,
        req: DecisionV5Request,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let _lock = self.acquire_lock(&Self::task_state_rel(&tid))?;
        let mut state = self.read_state_file(&tid)?;
        let (events_path, mut events) = self.repair_and_read_events_under_lock(&tid)?;
        let (ev, replayed) = apply_decision_transition(&mut state, &events, req)?;
        if !replayed {
            self.append_event_under_lock(&events_path, &ev)?;
            events.push(ev.clone());
            self.persist_task_and_project_hot(&state, &events)?;
        }
        Ok((state, ev))
    }

    fn set_state(
        &mut self,
        req: SetStateV5Request,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let _lock = self.acquire_lock(&Self::task_state_rel(&tid))?;
        let mut state = self.read_state_file(&tid)?;
        let was_terminal = state.state.is_terminal();
        let (events_path, mut events) = self.repair_and_read_events_under_lock(&tid)?;
        let (ev, replayed) = apply_set_state_transition(&mut state, &events, req)?;
        if !replayed {
            self.append_event_under_lock(&events_path, &ev)?;
            events.push(ev.clone());
            self.persist_task_and_project_hot(&state, &events)?;
            if was_terminal != state.state.is_terminal() {
                let _idx_lock = self.acquire_lock(ROOT_INDEX)?;
                self.refresh_orbit_index()?;
            }
        }
        Ok((state, ev))
    }

    fn upsert_slice(
        &mut self,
        req: UpsertSliceRequest,
    ) -> Result<(TaskStateV5, TaskSlice), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let _lock = self.acquire_lock(&Self::task_state_rel(&tid))?;
        let mut state = self.read_state_file(&tid)?;
        let (events_path, mut events) = self.repair_and_read_events_under_lock(&tid)?;
        let (slice, ev_opt) = apply_upsert_slice_transition(&mut state, &events, req)?;
        if let Some(ev) = ev_opt {
            self.append_event_under_lock(&events_path, &ev)?;
            events.push(ev);
            self.persist_task_and_project_hot(&state, &events)?;
        }
        Ok((state, slice))
    }

    fn open_card(
        &mut self,
        req: OpenCardRequest,
    ) -> Result<(TaskStateV5, DecisionCard), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let _lock = self.acquire_lock(&Self::task_state_rel(&tid))?;
        let mut state = self.read_state_file(&tid)?;
        let (events_path, mut events) = self.repair_and_read_events_under_lock(&tid)?;
        let (card, ev_opt) = apply_open_card_transition(&mut state, &events, req)?;
        if let Some(ev) = ev_opt {
            self.append_event_under_lock(&events_path, &ev)?;
            events.push(ev);
            self.persist_task_and_project_hot(&state, &events)?;
        }
        Ok((state, card))
    }

    fn answer_card(
        &mut self,
        req: AnswerCardRequest,
    ) -> Result<(TaskStateV5, DecisionCard), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let _lock = self.acquire_lock(&Self::task_state_rel(&tid))?;
        let mut state = self.read_state_file(&tid)?;
        let (events_path, mut events) = self.repair_and_read_events_under_lock(&tid)?;
        let (card, ev_opt) = apply_answer_card_transition(&mut state, &events, req)?;
        if let Some(ev) = ev_opt {
            self.append_event_under_lock(&events_path, &ev)?;
            events.push(ev);
            self.persist_task_and_project_hot(&state, &events)?;
        }
        Ok((state, card))
    }

    fn rollback_event_head(
        &mut self,
        task_id: &str,
        actor: &str,
        target_event_id: &str,
    ) -> Result<TaskStateV5, OrbitError> {
        require_writable(self.mode)?;
        check_task(task_id)?;
        check_actor(actor)?;
        let _lock = self.acquire_lock(&Self::task_state_rel(task_id))?;
        let mut state = self.read_state_file(task_id)?;
        let (_events_path, events) = self.repair_and_read_events_under_lock(task_id)?;
        if !events.iter().any(|e| e.id == target_event_id) {
            return Err(OrbitError::invalid(format!(
                "event '{target_event_id}' not found in task '{task_id}'"
            )));
        }
        state.head_event_id = Some(target_event_id.to_string());
        state.updated_at = now_board_timestamp();
        state.rev_seq += 1;
        state.recompute_revision()?;
        self.persist_task_and_project_hot(&state, &events)?;
        Ok(state)
    }

    fn compact_events(
        &mut self,
        req: CompactEventsRequest,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let _lock = self.acquire_lock(&Self::task_state_rel(&tid))?;
        let mut state = self.read_state_file(&tid)?;
        let (events_path, mut events) = self.repair_and_read_events_under_lock(&tid)?;
        let ev = apply_compact_events(&mut state, &events, req)?;
        self.append_event_under_lock(&events_path, &ev)?;
        events.push(ev.clone());
        self.persist_task_and_project_hot(&state, &events)?;
        Ok((state, ev))
    }

    fn list_claims(&self) -> Result<Vec<ClaimRecordV5>, OrbitError> {
        Ok(self.read_claims_file()?.claims)
    }

    fn acquire_claim(&mut self, req: AcquireClaimRequest) -> Result<ClaimRecordV5, OrbitError> {
        require_writable(self.mode)?;
        let _lock = self.acquire_lock(V5_CLAIMS_REL)?;
        let mut claims_file = self.read_claims_file()?;
        let record = apply_acquire_claim(&mut claims_file, req)?;
        self.persist_claims_and_project(&claims_file)?;
        Ok(record)
    }

    fn release_claim(&mut self, req: ReleaseClaimRequest) -> Result<ClaimRecordV5, OrbitError> {
        require_writable(self.mode)?;
        let _lock = self.acquire_lock(V5_CLAIMS_REL)?;
        let mut claims_file = self.read_claims_file()?;
        let removed = apply_release_claim(&mut claims_file, req)?;
        self.persist_claims_and_project(&claims_file)?;
        Ok(removed)
    }

    fn append_inbox(&mut self, role: &str, msg: InboxMessage) -> Result<(), OrbitError> {
        require_writable(self.mode)?;
        self.append_inbox_internal(role, &msg)
    }

    fn read_inbox(&self, role: &str) -> Result<Vec<InboxMessage>, OrbitError> {
        check_role_name(role)?;
        let rel = Self::inbox_rel(role);
        let path = safe_relative_path(&self.root, &rel, false)?;
        if !path.exists() {
            return Ok(Vec::new());
        }
        let bytes = read_regular_bytes(&path)?;
        let (msgs, _, _) = scan_jsonl_inbox_with_offset(&bytes);
        Ok(msgs)
    }
}

// ---------------------------------------------------------------------------
// Low-level GPFS/NFS-safe file & torn-tail helpers
// ---------------------------------------------------------------------------

fn read_regular_bytes(path: &Path) -> Result<Vec<u8>, OrbitError> {
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(o_nofollow());
    }
    let mut file = open.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(OrbitError::invalid(
                "target must be a regular, non-hardlinked file",
            ));
        }
        if meta.len() as usize > MAX_JSONL_BYTES {
            return Err(OrbitError::invalid("file exceeds maximum safe size"));
        }
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    if buf.len() > MAX_JSONL_BYTES {
        return Err(OrbitError::invalid("file exceeds maximum safe size"));
    }
    Ok(buf)
}

fn open_regular_rw(path: &Path) -> Result<File, OrbitError> {
    let mut open = OpenOptions::new();
    open.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o644).custom_flags(o_nofollow());
    }
    let file = open.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(OrbitError::invalid(
                "target must be a regular, non-hardlinked file",
            ));
        }
    }
    Ok(file)
}

fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), OrbitError> {
    let parent = path
        .parent()
        .ok_or_else(|| OrbitError::invalid("missing parent directory"))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("orbit-tmp");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));

    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o644).custom_flags(o_nofollow());
    }
    let mut file = open.open(&tmp)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(OrbitError::from(err));
    }
    drop(file);

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(OrbitError::from(err));
    }
    Ok(())
}

fn parse_jsonl_events(bytes: &[u8]) -> (Vec<OrbitEvent>, bool) {
    let (events, _valid_end, had_torn) = scan_jsonl_events_with_offset(bytes);
    (events, had_torn)
}

fn scan_jsonl_events_with_offset(bytes: &[u8]) -> (Vec<OrbitEvent>, usize, bool) {
    scan_jsonl_typed::<OrbitEvent>(bytes)
}

fn scan_jsonl_inbox_with_offset(bytes: &[u8]) -> (Vec<InboxMessage>, usize, bool) {
    scan_jsonl_typed::<InboxMessage>(bytes)
}

fn scan_jsonl_typed<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> (Vec<T>, usize, bool) {
    let mut items = Vec::new();
    let mut offset = 0usize;
    let mut valid_end = 0usize;
    let mut had_torn = false;

    while offset < bytes.len() {
        let slice = &bytes[offset..];
        let Some(nl_rel) = slice.iter().position(|&b| b == b'\n') else {
            // Trailing partial line without newline.
            if !slice.iter().all(|b| b.is_ascii_whitespace()) {
                had_torn = true;
            }
            break;
        };
        let line_bytes = &slice[..nl_rel];
        let next_offset = offset + nl_rel + 1;
        if line_bytes.iter().all(|b| b.is_ascii_whitespace()) {
            valid_end = next_offset;
            offset = next_offset;
            continue;
        }
        match serde_json::from_slice::<T>(line_bytes) {
            Ok(item) => {
                items.push(item);
                valid_end = next_offset;
                offset = next_offset;
            }
            Err(_) => {
                // If this is the final line (or followed only by whitespace/corrupt tail),
                // mark as torn tail so ReadWrite truncates cleanly from `valid_end`.
                had_torn = true;
                break;
            }
        }
    }

    (items, valid_end, had_torn)
}

#[cfg(target_os = "linux")]
fn o_nofollow() -> i32 {
    0x20000
}

#[cfg(target_os = "macos")]
fn o_nofollow() -> i32 {
    0x0100
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn o_nofollow() -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v4::read_global_status;
    use crate::v5::schema::{
        CardOption, DecisionCardKind, DepEdge, DepKind, SliceOutcome, WorkState,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("orbit-v5-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn jsonl_dir_smoke_readonly_torn_tail_slices_and_cards() {
        let root = temp_root("smoke");
        let mut rw = JsonlDirStorage::open(&root, OpenMode::ReadWrite).unwrap();
        let created = rw
            .create_task(CreateTaskRequest::simple(
                "alpha_v5",
                "Validate v5 JsonlDir core",
                "planner/p1",
            ))
            .unwrap();
        assert_eq!(created.schema_version, 5);
        assert_eq!(created.state, WorkState::Ready);

        // Projected Hot state.md is parseable by v4 reader and omits empty Closure/Retained boilerplate.
        let hot_md = fs::read_to_string(root.join(".orbit/tasks/alpha_v5/state.md")).unwrap();
        assert!(!hot_md.contains("## Closure"));
        assert!(!hot_md.contains("## Retained artifacts"));
        let v4_view = read_global_status(&root, true, false).unwrap();
        assert_eq!(v4_view.tasks.len(), 1);
        assert_eq!(v4_view.tasks[0].task, "alpha_v5");

        // Append torn tail to events.jsonl and verify ReadOnly does NOT mutate disk.
        let events_path = root.join(".orbit/tasks/alpha_v5/events.jsonl");
        let mut raw = fs::read(&events_path).unwrap();
        raw.extend_from_slice(b"{\"id\":\"torn_partial");
        fs::write(&events_path, &raw).unwrap();
        let torn_len = fs::metadata(&events_path).unwrap().len();

        let mut ro = JsonlDirStorage::open(&root, OpenMode::ReadOnly).unwrap();
        let ro_events = ro.get_events("alpha_v5", &EventQuery::default()).unwrap();
        assert_eq!(ro_events.len(), 1);
        assert_eq!(fs::metadata(&events_path).unwrap().len(), torn_len);
        let ro_err = ro
            .create_task(CreateTaskRequest::simple(
                "blocked_ro",
                "nope",
                "planner/p1",
            ))
            .unwrap_err();
        assert!(ro_err.is_read_only());

        // ReadWrite repairs torn tail cleanly on next handoff.
        let (_st, ev) = rw
            .apply_handoff(HandoffV5Request {
                task_id: "alpha_v5".to_string(),
                actor: "planner/p1".to_string(),
                msg: "repaired and advanced".to_string(),
                expected_revision: Some(created.board_revision.clone()),
                state: Some(WorkState::Running),
                stage: None,
                next: Some("executor/e1 — run slice".to_string()),
                blocked_by: None,
                evidence: Vec::new(),
                op_id: Some("op-1".to_string()),
                inbox_target_role: Some("executor".to_string()),
            })
            .unwrap();
        assert_eq!(ev.op_id.as_deref(), Some("op-1"));
        assert_eq!(
            rw.get_events("alpha_v5", &EventQuery::default())
                .unwrap()
                .len(),
            2
        );
        assert_eq!(rw.read_inbox("executor").unwrap().len(), 1);

        // Parallel slices with attempt authority & blocks DAG.
        let (_, s1) = rw
            .upsert_slice(UpsertSliceRequest {
                task_id: "alpha_v5".to_string(),
                slice_id: "s1_core".to_string(),
                title: Some("Core".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: Some(Some("executor/e1".to_string())),
                bump_attempt: false,
                state: Some(WorkState::Ready),
                outcome: None,
                depends_on: None,
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        assert_eq!(s1.attempt_id, 1);

        let (_, _s2) = rw
            .upsert_slice(UpsertSliceRequest {
                task_id: "alpha_v5".to_string(),
                slice_id: "s2_tests".to_string(),
                title: Some("Tests".to_string()),
                actor: "planner/p1".to_string(),
                expected_attempt_id: None,
                assign_owner: None,
                bump_attempt: false,
                state: Some(WorkState::Ready),
                outcome: None,
                depends_on: Some(vec![DepEdge {
                    target_id: "s1_core".to_string(),
                    kind: DepKind::Blocks,
                }]),
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        let ready_before = rw.ready_slices("alpha_v5").unwrap();
        assert_eq!(ready_before.len(), 1);
        assert_eq!(ready_before[0].slice_id.as_deref(), Some("s1_core"));

        // Reassign s1_core -> bumps attempt_id to 2; stale attempt 1 fails closed.
        let (_, s1_v2) = rw
            .upsert_slice(UpsertSliceRequest {
                task_id: "alpha_v5".to_string(),
                slice_id: "s1_core".to_string(),
                title: None,
                actor: "planner/p1".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: Some(Some("executor/e2".to_string())),
                bump_attempt: true,
                state: Some(WorkState::Done),
                outcome: Some(Some(SliceOutcome::Succeeded)),
                depends_on: None,
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap();
        assert_eq!(s1_v2.attempt_id, 2);
        let stale = rw
            .upsert_slice(UpsertSliceRequest {
                task_id: "alpha_v5".to_string(),
                slice_id: "s1_core".to_string(),
                title: None,
                actor: "executor/e1".to_string(),
                expected_attempt_id: Some(1),
                assign_owner: None,
                bump_attempt: false,
                state: Some(WorkState::Running),
                outcome: None,
                depends_on: None,
                claim_refs: None,
                msg: None,
                op_id: None,
            })
            .unwrap_err();
        assert_eq!(stale.code, 3);

        // Now s2_tests is unblocked!
        let ready_after = rw.ready_slices("alpha_v5").unwrap();
        assert_eq!(ready_after.len(), 1);
        assert_eq!(ready_after[0].slice_id.as_deref(), Some("s2_tests"));

        // 4-primitive Decision Card open + answer.
        let (_, card) = rw
            .open_card(OpenCardRequest {
                task_id: "alpha_v5".to_string(),
                actor: "executor/e2".to_string(),
                slice_id: Some("s2_tests".to_string()),
                title: "ID Type".to_string(),
                prompt: "UUID or int64?".to_string(),
                context_refs: vec!["src/user.rs:L42".to_string()],
                kind: DecisionCardKind::Select {
                    options: vec![
                        CardOption {
                            id: "uuid".to_string(),
                            label: "UUID".to_string(),
                            description: None,
                        },
                        CardOption {
                            id: "int64".to_string(),
                            label: "int64".to_string(),
                            description: None,
                        },
                    ],
                    recommended: Some("uuid".to_string()),
                    multi: false,
                },
                timeout_at: None,
                op_id: None,
            })
            .unwrap();
        let (_, answered) = rw
            .answer_card(AnswerCardRequest {
                task_id: "alpha_v5".to_string(),
                card_id: card.id,
                actor: "planner/p1".to_string(),
                status: crate::v5::schema::CardStatus::Answered,
                value: serde_json::json!("uuid"),
                note: Some("matches RFC".to_string()),
                op_id: None,
            })
            .unwrap();
        assert_eq!(answered.status, crate::v5::schema::CardStatus::Answered);

        let _ = fs::remove_dir_all(&root);
    }
}
