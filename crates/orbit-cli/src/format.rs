use orbit_actions::WakeOutcome;
use orbit_core::model::{GlobalStatus, TaskStatus};
use orbit_core::v4::sanitize_line;
use orbit_core::v5::schema::{ClaimRecordV5, ExecutionMode, TaskStateV5};
use orbit_core::v5::seat_status::{SeatRuntimeState, SeatRuntimeStatus, SeatStatusSource};
use orbit_core::v5::sessions::SessionRecord;

pub fn format_global_status_text(data: &GlobalStatus) -> String {
    let mut lines = vec![format!("Root: {}", data.root), "Tasks:".to_string()];
    if data.tasks.is_empty() && data.unreadable_tasks.is_empty() {
        lines.push("  (none)".to_string());
    }
    for t in &data.tasks {
        let mode_tag = if t.mode == "solo" { " (solo)" } else { "" };
        let extra = if t.blocked.is_empty() {
            String::new()
        } else {
            format!(" | blocked: {}", sanitize_line(&t.blocked, 240))
        };
        let attn = if t.attention_reasons.is_empty() {
            String::new()
        } else {
            format!(" | attention: {}", t.attention_reasons.join(", "))
        };
        let state = sanitize_line(&t.state, 240);
        let stage = sanitize_line(&t.stage, 240);
        let next = sanitize_line(&t.next, 240);
        lines.push(format!(
            "  - {} [{}]{} stage={} | next: {}{}{}",
            t.task,
            if state.is_empty() { "?" } else { &state },
            mode_tag,
            if stage.is_empty() { "?" } else { &stage },
            if next.is_empty() { "?" } else { &next },
            extra,
            attn
        ));
    }
    for bad in &data.unreadable_tasks {
        lines.push(format!("  - {} [UNREADABLE: {}]", bad.task, bad.error));
    }
    if data.closed_tasks > 0 && !data.include_closed {
        lines.push(format!(
            "Closed tasks: {} (pass --all or see .orbit/tasks/README.md)",
            data.closed_tasks
        ));
    }
    lines.push("Claims:".to_string());
    if data.claims.is_empty() {
        lines.push("  (none)".to_string());
    }
    for c in &data.claims {
        let stale = if c.stale_hints.is_empty() {
            String::new()
        } else {
            format!(" [STALE? {}]", c.stale_hints.join("; "))
        };
        let short_id: String = c.claim.chars().take(8).collect();
        lines.push(format!(
            "  - {} {} ({}): {} [{}]{}",
            short_id,
            c.task,
            c.session,
            c.resources.join(", "),
            c.job,
            stale
        ));
    }
    lines.join("\n")
}

pub fn format_task_status_text(data: &TaskStatus) -> String {
    let mode_tag = if data.mode == "solo" {
        "solo"
    } else {
        "cowork"
    };
    let state = sanitize_line(&data.state, 240);
    let stage = sanitize_line(&data.stage, 240);
    let rev_short: String = data.board_revision.chars().take(12).collect();
    let mut lines = vec![
        format!("Root: {}", data.root),
        format!(
            "Task: {} [{}] ({}) stage={} rev={}",
            data.task,
            if state.is_empty() { "?" } else { &state },
            mode_tag,
            if stage.is_empty() { "?" } else { &stage },
            rev_short
        ),
        format!("Board: {}", data.board_path),
    ];
    if let Some(ref sp) = data.stage_path {
        let exists_note = if data.stage_exists == Some(true) {
            ""
        } else {
            " [MISSING]"
        };
        lines.push(format!("Stage plan: {sp}{exists_note}"));
    }
    let next = sanitize_line(&data.next, 240);
    lines.push(format!(
        "Next: {}",
        if next.is_empty() { "?" } else { &next }
    ));
    if data.mode == "solo" {
        let owner = sanitize_line(&data.owner, 240);
        lines.push(format!(
            "Owner: {}",
            if owner.is_empty() {
                "(unassigned)"
            } else {
                &owner
            }
        ));
    } else {
        let planner = sanitize_line(&data.planner, 240);
        let executors = sanitize_line(&data.executors, 240);
        let reviewer = sanitize_line(&data.reviewer, 240);
        lines.push(format!(
            "Roles: Planner={} | Executors={} | Reviewer={}",
            if planner.is_empty() {
                "(unassigned)"
            } else {
                &planner
            },
            if executors.is_empty() {
                "(unassigned)"
            } else {
                &executors
            },
            if reviewer.is_empty() {
                "(optional)"
            } else {
                &reviewer
            }
        ));
    }
    if !data.extra_roles.is_empty() {
        lines.push(format!("Extra roles: {}", data.extra_roles.join(", ")));
    }
    if !data.blocked.is_empty() {
        lines.push(format!("Blocked: {}", sanitize_line(&data.blocked, 240)));
    }
    for note in &data.role_guidance {
        lines.push(format!("Role note: {note}"));
    }
    for warn in &data.readiness_warnings {
        lines.push(format!("Warning: {warn}"));
    }
    lines.push("Claims:".to_string());
    if data.shared_status != "ok" {
        lines.push(format!(
            "  (shared registry {}; verify occupancy separately)",
            data.shared_status
        ));
    } else if data.claims.is_empty() {
        let suffix = if data.other_claims_count > 0 {
            format!(
                " ({} claim(s) held by other tasks; verify before reserving)",
                data.other_claims_count
            )
        } else {
            String::new()
        };
        lines.push(format!("  (none for this task){suffix}"));
    } else {
        for c in &data.claims {
            let stale = if c.stale_hints.is_empty() {
                String::new()
            } else {
                format!(" [STALE? {}]", c.stale_hints.join("; "))
            };
            let short_id: String = c.claim.chars().take(8).collect();
            lines.push(format!(
                "  - {} ({}): {} [{}]{}",
                short_id,
                c.session,
                c.resources.join(", "),
                c.job,
                stale
            ));
        }
    }
    lines.join("\n")
}

pub fn format_init_task_text(task: &TaskStateV5) -> String {
    let exec_label = match task.execution_mode {
        ExecutionMode::AlwaysOn => "auto-wake",
        ExecutionMode::Manual => "manual",
    };
    let mut lines = vec![
        format!(
            "Created task '{}' ({}, {}, stage={})",
            task.task_id,
            task.mode.as_str(),
            exec_label,
            task.stage
        ),
        format!("  Goal:      {}", sanitize_line(&task.goal, 240)),
        format!("  Workspace: {}", sanitize_line(&task.workspace, 240)),
    ];
    if !task.next.is_empty() {
        lines.push(format!("  Next:      {}", sanitize_line(&task.next, 240)));
    }
    lines.push(format!(
        "  Board:     .orbit/tasks/{}/state.md",
        task.task_id
    ));
    lines.join("\n")
}

/// Flatten the original record so legacy consumers still see exactly the same
/// fields when a seat has never reported activity.
#[derive(serde::Serialize)]
pub(crate) struct SeatRow<'a> {
    #[serde(flatten)]
    seat: &'a SessionRecord,
    #[serde(flatten)]
    runtime: Option<RuntimeFields>,
}
#[derive(serde::Serialize)]
struct RuntimeFields {
    runtime_state: SeatRuntimeState,
    runtime_source: SeatStatusSource,
    last_event: String,
    unacked: bool,
    runtime_detail: String,
}

impl<'a> SeatRow<'a> {
    pub fn new(seat: &'a SessionRecord, status: Option<SeatRuntimeStatus>) -> Self {
        Self::new_at(seat, status, orbit_core::v5::acp_events::now_epoch_ms())
    }
    fn new_at(seat: &'a SessionRecord, status: Option<SeatRuntimeStatus>, now: u64) -> Self {
        let runtime = status
            .filter(|s| {
                orbit_core::v5::seat_status::is_seat_status_fresh(s, now)
                    || orbit_core::v5::seat_status::is_unacked_fresh(s, now)
            })
            .filter(|s| {
                s.session_id == seat.session_id
                    && s.task_id == seat.task_id
                    && s.seat_key == seat.seat_key()
            })
            .map(|s| RuntimeFields {
                runtime_state: s.state,
                runtime_source: s.source,
                last_event: s.last_event,
                unacked: s.unacked,
                runtime_detail: s.detail,
            });
        Self { seat, runtime }
    }

    pub fn text(&self) -> String {
        let s = self.seat;
        let mut label = s.liveness.as_str().to_owned();
        let mut warning = "";
        if let Some(r) = &self.runtime {
            let state = match r.runtime_state {
                SeatRuntimeState::Working => "working",
                SeatRuntimeState::Blocked => "blocked",
                SeatRuntimeState::Idle => "idle",
                SeatRuntimeState::Crashed => "crashed",
                SeatRuntimeState::Stalled if r.last_event == "compact" => "stalled (compact)",
                SeatRuntimeState::Stalled => "stalled",
            };
            if r.runtime_state == SeatRuntimeState::Crashed {
                label = state.into()
            } else {
                label.push_str(" · ");
                label.push_str(state)
            }
            if r.unacked {
                warning = " [unacked]"
            }
        }
        let mut out = format!(
            "{} {}={} [{label}]{warning} transport={}",
            s.task_id,
            s.seat_key(),
            s.session_id,
            s.transport.as_str()
        );
        if let Some(ref handle) = s.handle
            && !handle.is_empty()
        {
            out.push_str(" handle=");
            out.push_str(handle);
        }
        if let Some(ref sid) = s.acp_session_id
            && !sid.is_empty()
        {
            out.push_str(" acp_session=");
            out.push_str(sid);
        }
        out
    }
}

pub fn format_bind_text(rec: &SessionRecord) -> String {
    let mut parts = vec![format!(
        "Bound {}/{} -> {} [{}] via {}",
        rec.task_id,
        rec.seat_key(),
        rec.session_id,
        rec.liveness.as_str(),
        rec.transport.as_str()
    )];
    if let Some(ref h) = rec.harness {
        parts.push(format!("harness={h}"));
    }
    if let Some(ref handle) = rec.handle {
        parts.push(format!("handle={handle}"));
    }
    if let Some(ref sid) = rec.acp_session_id {
        parts.push(format!("acp_session={sid}"));
    }
    if let Some(ref cwd) = rec.cwd {
        parts.push(format!("cwd={cwd}"));
    }
    parts.join(" ")
}

pub fn format_unbind_text(rec: &SessionRecord) -> String {
    format!(
        "Unbound {}/{} (session {}, transport={})",
        rec.task_id,
        rec.seat_key(),
        rec.session_id,
        rec.transport.as_str()
    )
}

pub fn format_handoff_text(
    task: &TaskStateV5,
    event_id: &str,
    actor: &str,
    wake: &WakeOutcome,
) -> String {
    let mut lines = vec![format!(
        "Handoff recorded on '{}' [{}] (event={}, stage={})",
        task.task_id,
        task.state.as_str(),
        event_id,
        task.stage
    )];
    if !task.next.is_empty() {
        lines.push(format!("  Next: {}", sanitize_line(&task.next, 240)));
    }
    match wake {
        WakeOutcome::NotEvaluated => {}
        WakeOutcome::SkippedNoWake => lines.push("  Wake: skipped (--no-wake)".to_string()),
        WakeOutcome::SkippedManual => lines.push("  Wake: manual mode (no auto-wake)".to_string()),
        WakeOutcome::Enqueued {
            target_role,
            session_id,
            hop_count,
            ..
        } => lines.push(format!(
            "  Wake: enqueued for {target_role} ({session_id}, hop {hop_count})"
        )),
        WakeOutcome::HumanGateCard {
            reason_code,
            card_id,
            ..
        } => lines.push(format!(
            "  Wake: paused for human decision ({reason_code}, card {card_id})"
        )),
    }
    // Non-blocking routing hint: if transitioning to `review` while an active `reviewer` seat is
    // bound and neither the caller nor the wake/Next target is a reviewer, remind the caller.
    let caller_is_reviewer =
        orbit_actions::infer_role_from_next(actor).as_deref() == Some("reviewer");
    let wake_targeted_reviewer = matches!(
        wake,
        WakeOutcome::Enqueued { target_role, .. } if target_role == "reviewer"
    );
    let next_targets_reviewer =
        orbit_actions::infer_role_from_next(&task.next).as_deref() == Some("reviewer");
    if task.state == orbit_core::v5::schema::WorkState::Review
        && !caller_is_reviewer
        && !wake_targeted_reviewer
        && !next_targets_reviewer
    {
        let reviewers: Vec<String> = task
            .seats
            .values()
            .filter(|s| {
                s.role == "reviewer" && s.liveness != orbit_core::v5::schema::LivenessState::Exited
            })
            .map(|s| format!("{} ({})", s.seat_key(), s.session_id))
            .collect();
        if !reviewers.is_empty() {
            let first_seat = task
                .seats
                .values()
                .find(|s| {
                    s.role == "reviewer"
                        && s.liveness != orbit_core::v5::schema::LivenessState::Exited
                })
                .map(|s| s.seat_key())
                .unwrap_or_else(|| "reviewer".to_string());
            lines.push(format!(
                "  Hint: bound reviewer seat(s) present ({}); route review with --to {} or `orbit notify --task {} --to {} --by {} --msg \"Review ready\"`.",
                reviewers.join(", "),
                first_seat,
                task.task_id,
                first_seat,
                actor
            ));
        }
    }
    lines.join("\n")
}

pub fn format_decide_text(task: &TaskStateV5, event_id: &str, kind: Option<&str>) -> String {
    let label = kind.unwrap_or("decision");
    format!(
        "Recorded {label} on '{}' (event={})",
        task.task_id, event_id
    )
}

pub fn format_set_state_text(task: &TaskStateV5, event_id: &str) -> String {
    let mut line = format!(
        "Updated '{}' -> [{}] (event={})",
        task.task_id,
        task.state.as_str(),
        event_id
    );
    if !task.next.is_empty() {
        line.push_str(&format!(" | next: {}", sanitize_line(&task.next, 160)));
    }
    line
}

pub fn format_claim_text(claim: &ClaimRecordV5) -> String {
    let short_id: String = claim.claim_id.chars().take(8).collect();
    format!(
        "Acquired claim {short_id} on '{}' ({}): {} [{}]",
        claim.task,
        claim.session,
        claim.resources.join(", "),
        claim.job
    )
}

pub fn format_release_text(claim: &ClaimRecordV5) -> String {
    let short_id: String = claim.claim_id.chars().take(8).collect();
    format!(
        "Released claim {short_id} on '{}' ({}): {}",
        claim.task,
        claim.session,
        claim.resources.join(", ")
    )
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    #[test]
    fn seats_omit_missing_or_replaced_status_and_show_current_activity() {
        let seat: SessionRecord = serde_json::from_value(serde_json::json!({
            "task_id":"demo","role":"executor","slot":"api","session_id":"executor/e",
            "transport":"tmux_pane","liveness":"live","bound_at":"","updated_at":""
        }))
        .unwrap();
        let mut s = SeatRuntimeStatus::new(
            &seat,
            SeatRuntimeState::Stalled,
            SeatStatusSource::Daemon,
            123,
        );
        s.last_event = "compact".into();
        s.unacked = true;
        s.detail = "stalled after compact".into();
        let row = SeatRow::new(&seat, Some(s.clone()));
        let data = serde_json::to_value(&row).unwrap();
        assert_eq!(data["runtime_state"], "stalled");
        assert_eq!(data["runtime_source"], "daemon");
        assert_eq!(data["last_event"], "compact");
        assert_eq!(data["runtime_detail"], "stalled after compact");
        assert_eq!(data["unacked"], true);
        assert_eq!(
            row.text(),
            "demo executor:api=executor/e [live · stalled (compact)] [unacked] transport=tmux_pane"
        );
        let mut expired = s.clone();
        expired.source = SeatStatusSource::Hook;
        expired.state = SeatRuntimeState::Working;
        assert!(
            SeatRow::new_at(&seat, Some(expired), u64::MAX)
                .runtime
                .is_none()
        );
        let mut long_idle_unacked = s.clone();
        long_idle_unacked.source = SeatStatusSource::Hook;
        long_idle_unacked.state = SeatRuntimeState::Idle;
        long_idle_unacked.updated_at_ms = 0;
        long_idle_unacked.delivered_at_ms = Some(970_000);
        long_idle_unacked.unacked = true;
        assert!(
            SeatRow::new_at(&seat, Some(long_idle_unacked), 1_000_000)
                .text()
                .contains("[unacked]")
        );
        s.session_id = "executor/old".into();
        for report in [None, Some(s)] {
            let row = SeatRow::new(&seat, report);
            assert_eq!(
                serde_json::to_value(&row).unwrap(),
                serde_json::to_value(&seat).unwrap()
            );
            assert_eq!(
                row.text(),
                "demo executor:api=executor/e [live] transport=tmux_pane"
            );
        }
    }

    #[test]
    fn seats_text_includes_handle_and_acp_session_when_present() {
        let rex_seat: SessionRecord = serde_json::from_value(serde_json::json!({
            "task_id":"demo","role":"planner","session_id":"planner/91ec",
            "transport":"rex_block","handle":"rex://block:01a2cf61-71ac-7b4e-b456-e29be69391ec",
            "liveness":"live","bound_at":"","updated_at":""
        }))
        .unwrap();
        assert_eq!(
            SeatRow::new(&rex_seat, None).text(),
            "demo planner=planner/91ec [live] transport=rex_block handle=rex://block:01a2cf61-71ac-7b4e-b456-e29be69391ec"
        );

        let acp_seat: SessionRecord = serde_json::from_value(serde_json::json!({
            "task_id":"demo","role":"reviewer","session_id":"reviewer/880b",
            "transport":"rex_block","handle":"rex://block:01a2c71e-4444-7d71-a42f-f72ffc9d880b",
            "acp_session_id":"60c42fb8-bb68-4425-8aba-66038d2d84f7",
            "liveness":"live","bound_at":"","updated_at":""
        }))
        .unwrap();
        assert_eq!(
            SeatRow::new(&acp_seat, None).text(),
            "demo reviewer=reviewer/880b [live] transport=rex_block handle=rex://block:01a2c71e-4444-7d71-a42f-f72ffc9d880b acp_session=60c42fb8-bb68-4425-8aba-66038d2d84f7"
        );
    }
}
