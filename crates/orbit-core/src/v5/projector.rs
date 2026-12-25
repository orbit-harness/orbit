use std::path::Path;

use crate::v4::workspace::resolve_stage_file;
use crate::v5::dag::unresolved_blockers_for_slice;
use crate::v5::schema::{CardStatus, ClaimRecordV5, EventKind, OrbitEvent, TaskMode, TaskStateV5};

pub const CLAIMS_START: &str = "<!-- orbit:claims:start -->";
pub const CLAIMS_END: &str = "<!-- orbit:claims:end -->";
pub const COLD_STAGES_START: &str = "<!-- orbit:cold:stages:start -->";
pub const COLD_STAGES_END: &str = "<!-- orbit:cold:stages:end -->";
pub const COLD_CLOSURE_START: &str = "<!-- orbit:cold:closure:start -->";
pub const COLD_CLOSURE_END: &str = "<!-- orbit:cold:closure:end -->";

/// Deterministic Hot `state.md` projector.
///
/// Design (RFC 0002 §2.2 & Gate B #4):
/// - Preserves exact v4-compatible core headings so existing skills, agents,
///   v4 readers, and `experiments/context-footprint` Tier A/B stay 100% green.
/// - Omits redundant empty `## Closure` and `## Retained artifacts` boilerplate
///   from the Hot board to keep per-turn token footprint minimal.
/// - Renders `## Active slices` only when `!state.slices.is_empty()` and
///   `## Pending decisions` only when pending Decision Cards exist.
pub fn render_hot_state_md(
    state: &TaskStateV5,
    events: &[OrbitEvent],
    max_decisions: usize,
    max_handoffs: usize,
) -> String {
    render_hot_state_md_inner(state, events, max_decisions, max_handoffs, None)
}

/// Root-aware Hot `state.md` projector that also resolves an existing
/// `.orbit/tasks/<id>/stages/<stage>.md` plan when `plan_path` is unset.
pub fn render_hot_state_md_with_root(
    root: &Path,
    state: &TaskStateV5,
    events: &[OrbitEvent],
    max_decisions: usize,
    max_handoffs: usize,
) -> String {
    render_hot_state_md_inner(state, events, max_decisions, max_handoffs, Some(root))
}

fn render_hot_state_md_inner(
    state: &TaskStateV5,
    events: &[OrbitEvent],
    max_decisions: usize,
    max_handoffs: usize,
    root: Option<&Path>,
) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Task: {}\n\n", state.task_id));
    out.push_str("## Current state\n\n");
    out.push_str(&format!(
        "- Goal: {}\n",
        non_empty_or(&state.goal, "(none)")
    ));
    out.push_str(&format!("- Mode: {}\n", state.mode.as_str()));
    out.push_str(&format!("- State: {}\n", state.state.as_str()));
    out.push_str(&format!(
        "- Stage: {}\n",
        non_empty_or(&state.stage, "single_stage")
    ));
    if state.mode == TaskMode::Solo {
        let owner_val = role_or_seat(&state.owner, state.seats.get("solo"), "(unassigned)");
        out.push_str(&format!("- Owner: {owner_val}\n"));
    } else {
        let planner_val = role_or_seat(&state.planner, state.seats.get("planner"), "(unassigned)");
        let executors_val = role_or_seat(
            &state.executors,
            state.seats.get("executor"),
            "(unassigned)",
        );
        out.push_str(&format!("- Planner: {planner_val}\n"));
        out.push_str(&format!("- Executors: {executors_val}\n"));
    }
    let reviewer_val = role_or_seat(&state.reviewer, state.seats.get("reviewer"), "(optional)");
    out.push_str(&format!("- Reviewer: {reviewer_val}\n"));
    out.push_str(&format!(
        "- Next: {}\n",
        non_empty_or(&state.next, "(unassigned)")
    ));
    out.push_str(&format!(
        "- Workspace: {}\n",
        non_empty_or(&state.workspace, "(current workspace)")
    ));
    let fallback_record = root
        .filter(|r| {
            !r.join(format!(".orbit/tasks/{}/records.md", state.task_id))
                .is_file()
                && r.join(format!(".orbit/tasks/{}/README.md", state.task_id))
                    .is_file()
        })
        .map(|_| format!(".orbit/tasks/{}/README.md", state.task_id))
        .unwrap_or_else(|| format!(".orbit/tasks/{}/records.md", state.task_id));
    out.push_str(&format!(
        "- Records: {}\n",
        non_empty_or(&state.record_path, &fallback_record)
    ));
    let plan_line = if !state.plan_path.trim().is_empty() {
        Some(state.plan_path.clone())
    } else {
        root.and_then(|r| {
            resolve_stage_file(r, &state.task_id, &state.stage).map(|resolved| resolved.rel)
        })
    };
    if let Some(plan) = plan_line {
        out.push_str(&format!("- Plan: {plan}\n"));
    }
    if !state.blocked_by.is_empty() {
        out.push_str(&format!("- Blocked by / Unblock: {}\n", state.blocked_by));
    }

    if !state.slices.is_empty() {
        out.push_str("\n## Active slices\n\n");
        out.push_str("| Slice | Attempt | State | Owner | Outcome | Blockers |\n");
        out.push_str("|---|---|---|---|---|---|\n");
        for slice in &state.slices {
            let owner = slice.owner.as_deref().unwrap_or("-");
            let outcome = slice.outcome.map(|o| o.as_str()).unwrap_or("-");
            let blockers = unresolved_blockers_for_slice(state, slice);
            let blocker_str = if blockers.is_empty() {
                "-".to_string()
            } else {
                blockers.join(", ")
            };
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                slice.slice_id,
                slice.attempt_id,
                slice.state.as_str(),
                owner,
                outcome,
                blocker_str
            ));
        }
    }

    let pending_cards: Vec<_> = state
        .cards
        .iter()
        .filter(|c| c.status == CardStatus::Pending)
        .collect();
    if !pending_cards.is_empty() {
        out.push_str("\n## Pending decisions\n\n");
        for card in pending_cards {
            out.push_str(&format!(
                "- [{}] ({}) {} — {}\n",
                card.id,
                card.kind.kind_name(),
                card.title,
                card.prompt
            ));
        }
    }

    if !state.write_scope.is_empty()
        || !state.acceptance.is_empty()
        || !state.acceptance_check.is_empty()
        || !state.dependencies.is_empty()
    {
        out.push_str("\n## Scope and acceptance\n\n");
        if !state.write_scope.is_empty() {
            out.push_str(&format!(
                "- Write scope & non-goals: {}\n",
                state.write_scope
            ));
        }
        if !state.acceptance.is_empty() {
            out.push_str(&format!("- Acceptance: {}\n", state.acceptance));
        }
        if !state.acceptance_check.is_empty() {
            out.push_str(&format!(
                "- Planner-owned acceptance check (before `ready`): {}\n",
                state.acceptance_check
            ));
        }
        if !state.dependencies.is_empty() {
            out.push_str(&format!("- Dependencies: {}\n", state.dependencies));
        }
    }

    if !state.open_questions.is_empty() {
        out.push_str("\n## Open questions\n\n");
        for q in &state.open_questions {
            out.push_str(&format!("- {q}\n"));
        }
    }

    let decision_lines: Vec<String> = events
        .iter()
        .filter(|e| e.kind == EventKind::Decision)
        .map(format_event_line)
        .collect();
    out.push_str("\n## Decisions\n");
    let dec_start = decision_lines.len().saturating_sub(max_decisions);
    for line in &decision_lines[dec_start..] {
        out.push_str(line);
        out.push('\n');
    }

    let handoff_lines: Vec<String> = events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Handoff | EventKind::CompactionSummary))
        .map(format_event_line)
        .collect();
    out.push_str("\n## Handoffs\n");
    let ho_start = handoff_lines.len().saturating_sub(max_handoffs);
    for line in &handoff_lines[ho_start..] {
        out.push_str(line);
        out.push('\n');
    }

    out
}

fn format_event_line(ev: &OrbitEvent) -> String {
    let text = ev
        .payload
        .get("msg")
        .or_else(|| ev.payload.get("summary"))
        .and_then(|v| v.as_str())
        .unwrap_or("(event)");
    format!("- {} {} — {}", ev.ts, ev.actor, text)
}

fn non_empty_or<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    }
}

/// Project `.orbit/shared/README.md` from `claims.json`, preserving all human
/// prose outside `<!-- orbit:claims:start --> ... <!-- orbit:claims:end -->`.
pub fn project_shared_readme(existing: Option<&str>, claims: &[ClaimRecordV5]) -> String {
    let mut table = String::new();
    table.push_str(CLAIMS_START);
    table.push('\n');
    table.push_str("| Claim | Task | Session | Resources | Since | Job |\n");
    table.push_str("|---|---|---|---|---|---|\n");
    for c in claims {
        let mut job = c.job.clone();
        if let Some(pid) = c.pid
            && !job.contains("pid=")
        {
            job = if job.is_empty() || job == "-" {
                format!("pid={pid}")
            } else {
                format!("{job}; pid={pid}")
            };
        }
        if let Some(ttl) = c.ttl_seconds
            && !job.contains("ttl=")
        {
            job = if job.is_empty() || job == "-" {
                format!("ttl={ttl}s")
            } else {
                format!("{job}; ttl={ttl}s")
            };
        }
        table.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            c.claim_id,
            c.task,
            c.session,
            c.resources.join(", "),
            c.since,
            non_empty_or(&job, "-")
        ));
    }
    table.push_str(CLAIMS_END);

    if let Some(doc) = existing
        && let (Some(start), Some(end)) = (doc.find(CLAIMS_START), doc.find(CLAIMS_END))
        && start < end
    {
        let after_end = end + CLAIMS_END.len();
        let mut rebuilt = String::with_capacity(doc.len() + table.len());
        rebuilt.push_str(&doc[..start]);
        rebuilt.push_str(&table);
        rebuilt.push_str(&doc[after_end..]);
        if !rebuilt.ends_with('\n') {
            rebuilt.push('\n');
        }
        return rebuilt;
    }

    format!("# Shared coordination\n\n{table}\n")
}

/// Project `ORBIT.md` Active task index table rows while preserving surrounding
/// Project context, Roles, and Setup provenance prose.
pub fn project_orbit_index(existing: Option<&str>, tasks: &[TaskStateV5]) -> String {
    let mut rows = Vec::new();
    rows.push("| Added | Task ID | Purpose | State board |".to_string());
    rows.push("|---|---|---|---|".to_string());
    let mut sorted: Vec<&TaskStateV5> = tasks.iter().filter(|t| !t.state.is_terminal()).collect();
    sorted.sort_by(|a, b| a.task_id.cmp(&b.task_id));
    for t in sorted {
        let added = t
            .created_at
            .split_whitespace()
            .next()
            .unwrap_or("2026-01-01");
        let purpose = t.goal.replace('|', "/");
        rows.push(format!(
            "| {added} | {} | {} | `.orbit/tasks/{}/state.md` |",
            t.task_id, purpose, t.task_id
        ));
    }
    let table_block = rows.join("\n");

    let Some(doc) = existing else {
        return format!("# ORBIT — project entry point\n\n## Active task index\n\n{table_block}\n");
    };

    let lines: Vec<&str> = doc.lines().collect();
    let Some(heading_idx) = lines
        .iter()
        .position(|l| l.trim().eq_ignore_ascii_case("## Active task index"))
    else {
        let mut out = doc.to_string();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("\n## Active task index\n\n{table_block}\n"));
        return out;
    };

    // Find the first table line after the heading, and the end of that table block.
    let mut table_start = None;
    let mut table_end = None;
    for (idx, line) in lines.iter().enumerate().skip(heading_idx + 1) {
        let trimmed = line.trim();
        if trimmed.starts_with("## ") {
            break;
        }
        if trimmed.starts_with('|') {
            if table_start.is_none() {
                table_start = Some(idx);
            }
            table_end = Some(idx + 1);
        } else if table_start.is_some() {
            break;
        }
    }

    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len() + rows.len());
    if let (Some(ts), Some(te)) = (table_start, table_end) {
        for l in &lines[..ts] {
            out_lines.push((*l).to_string());
        }
        out_lines.extend(rows);
        for l in &lines[te..] {
            out_lines.push((*l).to_string());
        }
    } else {
        for l in &lines[..=heading_idx] {
            out_lines.push((*l).to_string());
        }
        out_lines.push(String::new());
        out_lines.extend(rows);
        for l in &lines[(heading_idx + 1)..] {
            out_lines.push((*l).to_string());
        }
    }

    let mut rendered = out_lines.join("\n");
    rendered.push('\n');
    rendered
}

/// Reconcile Cold `tasks/<id>/README.md` structured sections without clobbering
/// human-authored prose outside the explicit `<!-- orbit:cold:* -->` markers.
pub fn reconcile_cold_readme(
    existing: Option<&str>,
    state: &TaskStateV5,
    stage_rows: &[(String, String, String, String)],
) -> String {
    let mut stages_block = String::new();
    stages_block.push_str(COLD_STAGES_START);
    stages_block.push('\n');
    stages_block.push_str("| Stage | Plan / findings | Tested code revision | Outcome |\n");
    stages_block.push_str("|---|---|---|---|\n");
    for (stage, plan, rev, outcome) in stage_rows {
        stages_block.push_str(&format!("| {stage} | {plan} | {rev} | {outcome} |\n"));
    }
    stages_block.push_str(COLD_STAGES_END);

    let mut closure_block = String::new();
    closure_block.push_str(COLD_CLOSURE_START);
    closure_block.push('\n');
    closure_block.push_str(&format!("- State: `{}`\n", state.state.as_str()));
    closure_block.push_str(&format!("- Updated: `{}`\n", state.updated_at));
    closure_block.push_str(&format!(
        "- Handoffs: `{}` · Decisions: `{}`\n",
        state.handoff_count, state.decision_count
    ));
    closure_block.push_str(COLD_CLOSURE_END);

    let Some(doc) = existing else {
        return format!(
            "# Task: {}\n\n\
             Task ID: `{}` · Outcome: {}\n\n\
             ## At a glance\n\n\
             {}\n\n\
             ## Stages and revisions\n\n\
             {stages_block}\n\n\
             ## Closure\n\n\
             {closure_block}\n",
            state.task_id,
            state.task_id,
            state.state.as_str(),
            non_empty_or(&state.goal, "(in progress)")
        );
    };

    let mut updated = replace_marker_block(doc, COLD_STAGES_START, COLD_STAGES_END, &stages_block);
    updated = replace_marker_block(
        &updated,
        COLD_CLOSURE_START,
        COLD_CLOSURE_END,
        &closure_block,
    );
    if !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated
}

fn replace_marker_block(doc: &str, start_marker: &str, end_marker: &str, block: &str) -> String {
    if let (Some(start), Some(end)) = (doc.find(start_marker), doc.find(end_marker))
        && start < end
    {
        let after_end = end + end_marker.len();
        let mut out = String::with_capacity(doc.len() + block.len());
        out.push_str(&doc[..start]);
        out.push_str(block);
        out.push_str(&doc[after_end..]);
        return out;
    }
    doc.to_string()
}

fn role_or_seat<'a>(
    field: &'a str,
    seat: Option<&'a crate::v5::schema::RoleSeat>,
    fallback: &'a str,
) -> &'a str {
    let trimmed = field.trim();
    let is_placeholder = trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("(unassigned)")
        || trimmed.eq_ignore_ascii_case("(optional)")
        || trimmed.eq_ignore_ascii_case("planner")
        || trimmed.eq_ignore_ascii_case("executor")
        || trimmed.eq_ignore_ascii_case("reviewer");
    if let Some(s) = seat {
        let sid = s.session_id.trim();
        if !sid.is_empty() && is_placeholder {
            return sid;
        }
    }
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("(unassigned)")
        || trimmed.eq_ignore_ascii_case("(optional)")
    {
        return fallback;
    }
    trimmed
}
