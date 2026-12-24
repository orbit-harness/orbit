use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::OrbitError;
use crate::storage::{
    AcquireClaimRequest, AnswerCardRequest, CompactEventsRequest, CreateTaskRequest,
    DecisionV5Request, EventQuery, HandoffV5Request, OpenCardRequest, OpenMode,
    ReleaseClaimRequest, SetStateV5Request, Storage, UpsertSliceRequest, apply_acquire_claim,
    apply_answer_card_transition, apply_compact_events, apply_decision_transition,
    apply_handoff_transition, apply_open_card_transition, apply_release_claim,
    apply_set_state_transition, apply_upsert_slice_transition, build_created_task, filter_events,
    require_writable,
};
use crate::v4::reader::check_task;
use crate::v5::now_board_timestamp;
use crate::v5::schema::{
    ClaimRecordV5, ClaimsFileV5, DecisionCard, InboxMessage, OrbitEvent, TaskSlice, TaskStateV5,
    check_actor, check_role_name,
};

/// Fast, deterministic in-memory `Storage` backend for conformance tests and simulations.
#[derive(Debug, Clone)]
pub struct InMemoryStorage {
    root: PathBuf,
    mode: OpenMode,
    tasks: BTreeMap<String, TaskStateV5>,
    events: BTreeMap<String, Vec<OrbitEvent>>,
    claims: ClaimsFileV5,
    inboxes: BTreeMap<String, Vec<InboxMessage>>,
}

impl InMemoryStorage {
    pub fn new(root: PathBuf, mode: OpenMode) -> Self {
        Self {
            root,
            mode,
            tasks: BTreeMap::new(),
            events: BTreeMap::new(),
            claims: ClaimsFileV5::default(),
            inboxes: BTreeMap::new(),
        }
    }

    pub fn clone_with_mode(&self, mode: OpenMode) -> Self {
        let mut cloned = self.clone();
        cloned.mode = mode;
        cloned
    }
}

impl Storage for InMemoryStorage {
    fn open_mode(&self) -> OpenMode {
        self.mode
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn list_tasks(&self, include_closed: bool) -> Result<Vec<TaskStateV5>, OrbitError> {
        Ok(self
            .tasks
            .values()
            .filter(|t| include_closed || !t.state.is_terminal())
            .cloned()
            .collect())
    }

    fn get_task(&self, task_id: &str) -> Result<TaskStateV5, OrbitError> {
        check_task(task_id)?;
        self.tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| OrbitError::invalid(format!("task '{task_id}' not found")))
    }

    fn get_events(&self, task_id: &str, query: &EventQuery) -> Result<Vec<OrbitEvent>, OrbitError> {
        check_task(task_id)?;
        if !self.tasks.contains_key(task_id) {
            return Err(OrbitError::invalid(format!("task '{task_id}' not found")));
        }
        let all = self.events.get(task_id).map(Vec::as_slice).unwrap_or(&[]);
        Ok(filter_events(all, query))
    }

    fn create_task(&mut self, req: CreateTaskRequest) -> Result<TaskStateV5, OrbitError> {
        require_writable(self.mode)?;
        let existing: Vec<TaskStateV5> = self.tasks.values().cloned().collect();
        let (state, event) = build_created_task(req, &existing)?;
        let tid = state.task_id.clone();
        self.tasks.insert(tid.clone(), state.clone());
        self.events.insert(tid, vec![event]);
        Ok(state)
    }

    fn apply_handoff(
        &mut self,
        req: HandoffV5Request,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let mut state = self.get_task(&tid)?;
        let events = self.events.get(&tid).cloned().unwrap_or_default();
        let res = apply_handoff_transition(&mut state, &events, req)?;
        if !res.replayed {
            self.events
                .entry(tid.clone())
                .or_default()
                .push(res.event.clone());
            self.tasks.insert(tid, state.clone());
            if let Some((role, msg)) = res.inbox {
                self.inboxes.entry(role).or_default().push(msg);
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
        let mut state = self.get_task(&tid)?;
        let events = self.events.get(&tid).cloned().unwrap_or_default();
        let (ev, replayed) = apply_decision_transition(&mut state, &events, req)?;
        if !replayed {
            self.events.entry(tid.clone()).or_default().push(ev.clone());
            self.tasks.insert(tid, state.clone());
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
        let mut state = self.get_task(&tid)?;
        let events = self.events.get(&tid).cloned().unwrap_or_default();
        let (ev, replayed) = apply_set_state_transition(&mut state, &events, req)?;
        if !replayed {
            self.events.entry(tid.clone()).or_default().push(ev.clone());
            self.tasks.insert(tid, state.clone());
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
        let mut state = self.get_task(&tid)?;
        let events = self.events.get(&tid).cloned().unwrap_or_default();
        let (slice, ev_opt) = apply_upsert_slice_transition(&mut state, &events, req)?;
        if let Some(ev) = ev_opt {
            self.events.entry(tid.clone()).or_default().push(ev);
            self.tasks.insert(tid, state.clone());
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
        let mut state = self.get_task(&tid)?;
        let events = self.events.get(&tid).cloned().unwrap_or_default();
        let (card, ev_opt) = apply_open_card_transition(&mut state, &events, req)?;
        if let Some(ev) = ev_opt {
            self.events.entry(tid.clone()).or_default().push(ev);
            self.tasks.insert(tid, state.clone());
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
        let mut state = self.get_task(&tid)?;
        let events = self.events.get(&tid).cloned().unwrap_or_default();
        let (card, ev_opt) = apply_answer_card_transition(&mut state, &events, req)?;
        if let Some(ev) = ev_opt {
            self.events.entry(tid.clone()).or_default().push(ev);
            self.tasks.insert(tid, state.clone());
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
        let mut state = self.get_task(task_id)?;
        let events = self.events.get(task_id).cloned().unwrap_or_default();
        if !events.iter().any(|e| e.id == target_event_id) {
            return Err(OrbitError::invalid(format!(
                "event '{target_event_id}' not found in task '{task_id}'"
            )));
        }
        state.head_event_id = Some(target_event_id.to_string());
        state.updated_at = now_board_timestamp();
        state.rev_seq += 1;
        state.recompute_revision()?;
        self.tasks.insert(task_id.to_string(), state.clone());
        Ok(state)
    }

    fn compact_events(
        &mut self,
        req: CompactEventsRequest,
    ) -> Result<(TaskStateV5, OrbitEvent), OrbitError> {
        require_writable(self.mode)?;
        check_task(&req.task_id)?;
        let tid = req.task_id.clone();
        let mut state = self.get_task(&tid)?;
        let events = self.events.get(&tid).cloned().unwrap_or_default();
        let ev = apply_compact_events(&mut state, &events, req)?;
        self.events.entry(tid.clone()).or_default().push(ev.clone());
        self.tasks.insert(tid, state.clone());
        Ok((state, ev))
    }

    fn list_claims(&self) -> Result<Vec<ClaimRecordV5>, OrbitError> {
        Ok(self.claims.claims.clone())
    }

    fn acquire_claim(&mut self, req: AcquireClaimRequest) -> Result<ClaimRecordV5, OrbitError> {
        require_writable(self.mode)?;
        apply_acquire_claim(&mut self.claims, req)
    }

    fn release_claim(&mut self, req: ReleaseClaimRequest) -> Result<ClaimRecordV5, OrbitError> {
        require_writable(self.mode)?;
        apply_release_claim(&mut self.claims, req)
    }

    fn append_inbox(&mut self, role: &str, msg: InboxMessage) -> Result<(), OrbitError> {
        require_writable(self.mode)?;
        check_role_name(role)?;
        self.inboxes.entry(role.to_string()).or_default().push(msg);
        Ok(())
    }

    fn read_inbox(&self, role: &str) -> Result<Vec<InboxMessage>, OrbitError> {
        check_role_name(role)?;
        Ok(self.inboxes.get(role).cloned().unwrap_or_default())
    }
}
