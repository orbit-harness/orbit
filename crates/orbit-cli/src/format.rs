use orbit_core::model::{GlobalStatus, TaskStatus};
use orbit_core::v4::sanitize_line;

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
