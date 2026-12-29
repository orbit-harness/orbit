use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToggleModeAction {
    pub task_id: String,
    pub target_mode: ExecutionMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeRoleAction {
    pub task_id: String,
    pub role: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnbindSeatAction {
    pub task_id: String,
    pub role: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardAnswerAction {
    pub task_id: String,
    pub card_id: String,
    pub actor: String,
    pub status: CardStatus,
    pub value: Value,
    pub note: Option<String>,
}

fn normalize_v5_actor(by: &str) -> String {
    if is_valid_session(by) {
        by.to_string()
    } else {
        "solo/orbit-tui".to_string()
    }
}

pub fn execute_handoff(root: &Path, req: &HandoffRequest) -> MutationOutcome {
    if is_v5_task(root, &req.task) {
        let res = (|| -> Result<(), OrbitError> {
            let parsed_state = match req.state.as_deref() {
                Some(s) => Some(WorkState::parse_str(s)?),
                None => None,
            };
            let actor = normalize_v5_actor(&req.by);
            let _ = orbit_actions::handoff(
                root,
                HandoffAction {
                    task_id: req.task.clone(),
                    actor,
                    msg: req.msg.clone(),
                    expected_revision: req.expected.clone(),
                    state: parsed_state,
                    stage: req.stage.clone(),
                    next: req.next.clone(),
                    blocked_by: req.blocker.clone(),
                    decisions: req.decisions.clone(),
                    op_id: req.op_id.clone(),
                    inbox_target_role: None,
                    // RFC 0003 guarantee: TUI Save records the handoff only (no unintended wake).
                    wake_policy: WakeTriggerPolicy::NoWake,
                    next_role: None,
                    trust_file: None,
                },
                2.0,
            )?;
            Ok(())
        })();
        return match res {
            Ok(()) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "handoff".into(),
                message: format!("Recorded v5 handoff on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "handoff".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.handoff(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "handoff".into(),
            message: format!("Recorded handoff on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "handoff".into(),
            message: e.message,
        },
    }
}

pub fn execute_decide(root: &Path, req: &DecideRequest) -> MutationOutcome {
    if is_v5_task(root, &req.task) {
        let actor = normalize_v5_actor(&req.by);
        return match orbit_actions::decide(
            root,
            DecideAction {
                task_id: req.task.clone(),
                actor,
                msg: req.msg.clone(),
                expected_revision: req.expected.clone(),
                kind: req.kind.clone(),
                op_id: req.op_id.clone(),
            },
            2.0,
        ) {
            Ok(_) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "decide".into(),
                message: format!("Recorded v5 decision on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "decide".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.decide(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "decide".into(),
            message: format!("Recorded decision on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "decide".into(),
            message: e.message,
        },
    }
}

pub fn execute_release(root: &Path, req: &ReleaseRequest) -> MutationOutcome {
    if is_v5_repo(root) {
        return match orbit_actions::release(
            root,
            ReleaseAction {
                claim_id: req.claim.clone(),
                session: req.session.clone(),
                force: false,
            },
            2.0,
        ) {
            Ok(_) => MutationOutcome {
                ok: true,
                exit_code: 0,
                label: "release".into(),
                message: format!("Released v5 claim on {}", req.task),
            },
            Err(e) => MutationOutcome {
                ok: false,
                exit_code: e.code,
                label: "release".into(),
                message: e.message,
            },
        };
    }

    let bridge = CoordBridge::new(root.to_path_buf(), 2.0);
    match bridge.release(req) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "release".into(),
            message: format!("Released claim on {}", req.task),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "release".into(),
            message: e.message,
        },
    }
}

pub fn execute_answer_card(root: &Path, req: &CardAnswerAction) -> MutationOutcome {
    let actor = normalize_v5_actor(&req.actor);
    match orbit_actions::answer_card(
        root,
        SharedAnswerCardAction {
            task_id: req.task_id.clone(),
            card_id: req.card_id.clone(),
            actor,
            status: req.status,
            value: req.value.clone(),
            note: req.note.clone(),
            op_id: None,
        },
        2.0,
    ) {
        Ok(_) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "card".into(),
            message: format!("Updated decision card {} ({:?})", req.card_id, req.status),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "card".into(),
            message: e.message,
        },
    }
}

pub fn execute_toggle_mode(root: &Path, req: &ToggleModeAction) -> MutationOutcome {
    match orbit_actions::toggle_mode(
        root,
        ModeAction {
            task_id: req.task_id.clone(),
            actor: "solo/orbit-tui".to_string(),
            execution_mode: Some(req.target_mode),
            acp_permission_policy: None,
            max_hops: None,
            restart_limit: None,
            confirm_wake: None,
            reset_hops: false,
            trust_file: None,
        },
        2.0,
    ) {
        Ok(state) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "mode".into(),
            message: format!(
                "Task {} execution mode -> {}",
                state.task_id,
                state.execution_mode.display_str()
            ),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "mode".into(),
            message: e.message,
        },
    }
}

pub fn execute_wake_role(root: &Path, req: &WakeRoleAction) -> MutationOutcome {
    match orbit_actions::wake_role(
        root,
        SharedWakeRoleAction {
            task_id: req.task_id.clone(),
            actor: "solo/orbit-tui".to_string(),
            target_role: req.role.clone(),
            summary: req.summary.clone(),
            ticket_prefix: Some("wake_tui_".to_string()),
            trust_file: None,
            force: false,
        },
        2.0,
    ) {
        Ok(WakeRoleOutcome::Enqueued {
            ticket_id,
            target_role,
            session_id,
            hop_count,
            max_hops,
        }) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "wake".into(),
            message: format!(
                "Enqueued wake {ticket_id} for {session_id} ({target_role}) [hops={hop_count}/{max_hops}]"
            ),
        },
        Ok(WakeRoleOutcome::HumanGateCard {
            reason_code,
            card_id,
            detail,
        }) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "wake".into(),
            message: format!("Wake blocked ({reason_code}) -> opened card {card_id}: {detail}"),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "wake".into(),
            message: e.message,
        },
    }
}

pub fn execute_unbind_seat(root: &Path, req: &UnbindSeatAction) -> MutationOutcome {
    match orbit_actions::unbind_seat(
        root,
        UnbindRoleRequest {
            task_id: req.task_id.clone(),
            role: req.role.clone(),
            session_id: Some(req.session_id.clone()),
            force: true,
        },
        2.0,
    ) {
        Ok(removed) => MutationOutcome {
            ok: true,
            exit_code: 0,
            label: "unbind".into(),
            message: format!(
                "Unbound role '{}' ({}) from task {}",
                removed.role, removed.session_id, removed.task_id
            ),
        },
        Err(e) => MutationOutcome {
            ok: false,
            exit_code: e.code,
            label: "unbind".into(),
            message: e.message,
        },
    }
}
