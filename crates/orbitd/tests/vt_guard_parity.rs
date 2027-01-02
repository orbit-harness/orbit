//! P1.0 `vt_guard_parity` — end-to-end parity test proving that rendering real
//! harness TUI frames through `AlacrittyVtEngine` -> `ansi_tail_for_guard(20)`
//! preserves the exact `screen_guard` decisions (`has_unsent_draft_for_harness`,
//! `has_interactive_modal_prompt`, `has_tui_busy_indicator`):
//! - zero false-positive `draft_wait` on Codex / Antigravity dim placeholders,
//! - 100% detection of real user drafts and approval modals,
//! - no modal/draft false positives from prose mentioning permission options.

use orbit_vt::{AlacrittyVtEngine, VtEngine};
use orbitd::transport::osc::{
    has_interactive_modal_prompt, has_tui_busy_indicator, has_unsent_draft,
    has_unsent_draft_for_harness,
};

const COLS: u16 = 100;
const ROWS: u16 = 12;

/// Feed a raw ANSI terminal frame through the VT engine and return the styled
/// guard tail (`ansi_tail_for_guard(20)`), exactly as `termd`/`SeatActor` does.
fn guard_tail(frame: &str) -> String {
    let mut vt = AlacrittyVtEngine::new(COLS, ROWS);
    vt.feed_bytes(frame.as_bytes());
    vt.ansi_tail_for_guard(20)
}

const CODEX_FOOTER: &str = "  5h 75% left · Standard\r\n← for agents · ? for shortcuts";

fn codex_frame(prompt_body: &str) -> String {
    format!(
        "\x1b[2J\x1b[H\
\x1b[1mCodex\x1b[0m finished editing crates/orbit-vt/src/lib.rs\r\n\
\x1b[2mGPT-5 · Context 26% used\x1b[0m\r\n\
\r\n\
› {prompt_body}\r\n\
\r\n\
{CODEX_FOOTER}"
    )
}

#[test]
fn codex_dim_placeholders_never_trigger_draft_wait() {
    let placeholders = [
        "\x1b[2mAsk Codex to do anything\x1b[0m",
        "\x1b[90mTry something\x1b[0m",
        "\x1b[38;5;242m256-color dim\x1b[0m",
        "\x1b[2;90mCombined dim gray\x1b[0m",
    ];
    for placeholder in placeholders {
        let tail = guard_tail(&codex_frame(placeholder));
        assert!(
            !has_unsent_draft_for_harness(&tail, Some("codex")),
            "codex dim placeholder must not look like an unsent draft: {placeholder:?}\nTAIL:\n{tail:?}"
        );
        assert!(
            !has_interactive_modal_prompt(&tail),
            "codex dim placeholder must not look like a modal: {placeholder:?}\nTAIL:\n{tail:?}"
        );
        assert!(
            !has_tui_busy_indicator(&tail),
            "codex dim placeholder must not look busy: {placeholder:?}\nTAIL:\n{tail:?}"
        );
    }

    // Empty bare Codex prompt is also idle, not a draft.
    let empty_tail = guard_tail(&codex_frame(""));
    assert!(!has_unsent_draft_for_harness(&empty_tail, Some("codex")));
}

#[test]
fn codex_real_drafts_modals_and_busy_detected() {
    // Real unsent human draft.
    let draft_tail = guard_tail(&codex_frame("half typed codex draft"));
    assert!(
        has_unsent_draft_for_harness(&draft_tail, Some("codex")),
        "real Codex draft not detected:\n{draft_tail:?}"
    );

    // Interactive approval picker modal.
    let approval = "\x1b[2J\x1b[H\
Codex wants to run a command\r\n\
\x1b[1m$ git push origin main\x1b[0m\r\n\
\r\n\
  \x1b[1m1. Allow once\x1b[0m\r\n\
  2. Allow always\r\n\
  3. Deny\r\n\
\r\n\
Enter to select · Esc to cancel";
    let approval_tail = guard_tail(approval);
    assert!(
        has_interactive_modal_prompt(&approval_tail),
        "approval picker modal not detected:\n{approval_tail:?}"
    );

    // [y/N] confirmation modal.
    let confirm = "\x1b[2J\x1b[H\
Apply this patch to crates/orbitd/src/transport/osc.rs?\r\n\
\x1b[33m1. Allow once\x1b[0m\r\n\
\r\n\
Do you want to proceed? \x1b[1;33m[y/N]\x1b[0m";
    let confirm_tail = guard_tail(confirm);
    assert!(
        has_interactive_modal_prompt(&confirm_tail),
        "[y/N] modal not detected:\n{confirm_tail:?}"
    );

    // Busy indicator above a dim placeholder prompt.
    let busy = "\x1b[2J\x1b[H\
\x1b[2m⣾ Working on the task\x1b[0m\r\n\
Working... (Esc to interrupt)\r\n\
\r\n\
› \x1b[2mAsk Codex to do anything\x1b[0m\r\n\
\r\n\
  5h 75% left · Standard\r\n\
← for agents · ? for shortcuts";
    let busy_tail = guard_tail(busy);
    assert!(
        has_tui_busy_indicator(&busy_tail),
        "Codex busy indicator not detected:\n{busy_tail:?}"
    );
    assert!(
        !has_unsent_draft_for_harness(&busy_tail, Some("codex")),
        "busy prompt placeholder must not be a draft:\n{busy_tail:?}"
    );
}

fn antigravity_frame(hint: &str) -> String {
    format!(
        "\x1b[2J\x1b[H\
● Read(crates/orbitd/src/transport/osc.rs)\r\n\
\x1b[38;5;240m────────────────────────────────────────\x1b[0m\r\n\
> {hint}\r\n\
\x1b[38;5;240m────────────────────────────────────────\x1b[0m\r\n\
╭─ auto mode ╱ Gemini\r\n\
╰─ ctx 74%"
    )
}

#[test]
fn antigravity_dim_placeholders_never_trigger_draft_wait() {
    for hint in [
        "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
        "Plan mode: read-only planning (shift+tab to cycle)",
        "Ask anything...",
        "\x1b[2;90mnew hint\x1b[0m",
    ] {
        let tail = guard_tail(&antigravity_frame(hint));
        assert!(
            !has_unsent_draft_for_harness(&tail, Some("antigravity")),
            "antigravity placeholder must not be a draft: {hint:?}\nTAIL:\n{tail:?}"
        );
        assert!(
            !has_unsent_draft(&tail),
            "generic guard must not flag antigravity placeholder: {hint:?}\nTAIL:\n{tail:?}"
        );
        assert!(
            !has_interactive_modal_prompt(&tail),
            "antigravity placeholder must not be a modal: {hint:?}\nTAIL:\n{tail:?}"
        );
        assert!(!has_tui_busy_indicator(&tail));
    }
}

#[test]
fn antigravity_real_drafts_detected() {
    for draft in ["please review this diff", "Plan mode: my notes"] {
        let tail = guard_tail(&antigravity_frame(draft));
        assert!(
            has_unsent_draft_for_harness(&tail, Some("antigravity")),
            "real antigravity draft not detected: {draft:?}\nTAIL:\n{tail:?}"
        );
        assert!(
            !has_interactive_modal_prompt(&tail),
            "real antigravity draft misclassified as modal: {draft:?}\nTAIL:\n{tail:?}"
        );
    }
}

fn pi_frame(interior_lines: &[&str]) -> String {
    let mut frame = String::from(
        "\x1b[2J\x1b[H\
Turn took 3m 41s\r\n\
\x1b[2m════════════════════════════════════════\x1b[0m\r\n",
    );
    for line in interior_lines {
        frame.push('│');
        if !line.is_empty() {
            frame.push(' ');
            frame.push_str(line);
        }
        frame.push_str("\r\n");
    }
    frame.push_str(
        "│ DeepSeek V4.1 Flash  Deepseek  max\r\n\
\x1b[2m════════════════════════════════════════\x1b[0m\r\n\
 orbit in repo on main\r\n\
 8.7%/1.0M (auto) | $0.071",
    );
    frame
}

#[test]
fn pi_bordered_box_idle_draft_and_busy_parity() {
    // Idle empty bordered input box (model status row is stripped by the guard).
    let idle_tail = guard_tail(&pi_frame(&["", ""]));
    assert!(
        !has_unsent_draft(&idle_tail),
        "Pi idle box false-positived draft_wait:\n{idle_tail:?}"
    );
    assert!(!has_unsent_draft_for_harness(&idle_tail, Some("pi")));
    assert!(!has_tui_busy_indicator(&idle_tail));
    assert!(!has_interactive_modal_prompt(&idle_tail));

    // Real user draft inside the bordered box.
    let draft_tail = guard_tail(&pi_frame(&["half typed human message", ""]));
    assert!(
        has_unsent_draft_for_harness(&draft_tail, Some("pi")),
        "Pi real draft not detected:\n{draft_tail:?}"
    );
    assert!(
        has_unsent_draft(&draft_tail),
        "generic guard must detect Pi real draft:\n{draft_tail:?}"
    );

    // Busy spinner above the bordered box.
    let busy = "\x1b[2J\x1b[H\
\x1b[1m⠋ Running cargo test --workspace...\x1b[0m\r\n\
\x1b[2m════════════════════════════════════════\x1b[0m\r\n\
│\r\n\
│ DeepSeek V4.1 Flash  Deepseek  max\r\n\
\x1b[2m════════════════════════════════════════\x1b[0m\r\n\
 orbit in repo on main";
    let busy_tail = guard_tail(busy);
    assert!(
        has_tui_busy_indicator(&busy_tail),
        "Pi busy spinner not detected:\n{busy_tail:?}"
    );
    assert!(
        !has_unsent_draft(&busy_tail),
        "Pi busy frame must not be a draft:\n{busy_tail:?}"
    );
}

fn claude_frame(prompt: &str) -> String {
    format!(
        "\x1b[2J\x1b[H\
Done with the patch.\r\n\
\x1b[2m────────────────────────────────────────\x1b[0m\r\n\
{prompt}"
    )
}

#[test]
fn claude_code_prompts_drafts_busy_and_modal_parity() {
    // Empty Claude prompt is idle.
    let idle_tail = guard_tail(&claude_frame("❯ "));
    assert!(
        !has_unsent_draft_for_harness(&idle_tail, Some("claude-code")),
        "Claude idle prompt false-positived draft_wait:\n{idle_tail:?}"
    );

    // Real Claude draft.
    let draft_tail = guard_tail(&claude_frame(
        "\x1b[36m❯ [Orbit wake task=t1 role=executor]\x1b[0m",
    ));
    assert!(
        has_unsent_draft_for_harness(&draft_tail, Some("claude-code")),
        "Claude real draft not detected:\n{draft_tail:?}"
    );

    // Claude busy indicator with empty prompt.
    let busy = "\x1b[2J\x1b[H\
\x1b[1mWorking on patch\x1b[0m\r\n\
\x1b[33mEsc to interrupt\x1b[0m\r\n\
────────────────────────────────────────\r\n\
❯ ";
    let busy_tail = guard_tail(busy);
    assert!(
        has_tui_busy_indicator(&busy_tail),
        "Claude busy indicator not detected:\n{busy_tail:?}"
    );
    assert!(
        !has_unsent_draft_for_harness(&busy_tail, Some("claude-code")),
        "Claude busy frame must not be a draft:\n{busy_tail:?}"
    );

    // Claude approval modal with selectable options.
    let modal = "\x1b[2J\x1b[H\
\x1b[1mClaude wants to run bash\x1b[0m\r\n\
\x1b[1m1. Allow once\x1b[0m\r\n\
2. Allow always\r\n\
3. Deny\r\n\
Do you want to proceed? \x1b[33m[y/N]\x1b[0m";
    let modal_tail = guard_tail(modal);
    assert!(
        has_interactive_modal_prompt(&modal_tail),
        "Claude approval modal not detected:\n{modal_tail:?}"
    );
}

#[test]
fn prose_mentioning_permission_prompts_does_not_wedge_wakes() {
    // Agent prose discussing permission dialogs above a clean empty idle prompt.
    let claude_prose = "\x1b[2J\x1b[H\
Summary: Allow once / Do you want to proceed [y/N] handled in osc.rs.\r\n\
\x1b[2m────────────────────────────────────────\x1b[0m\r\n\
❯ ";
    let tail = guard_tail(claude_prose);
    assert!(
        !has_interactive_modal_prompt(&tail),
        "prose above empty prompt must not look like a modal:\n{tail:?}"
    );
    assert!(
        !has_unsent_draft_for_harness(&tail, Some("claude-code")),
        "prose above empty prompt must not look like a draft:\n{tail:?}"
    );

    // Pi box with prose above it mentioning modal chrome.
    let pi_prose = "\x1b[2J\x1b[H\
Notes: Enter to select / Use arrow keys\r\n\
════════════════════════════════════════\r\n\
│\r\n\
│ DeepSeek V4.1 Flash  Deepseek  max\r\n\
════════════════════════════════════════\r\n\
 orbit in repo on main\r\n\
 8.7%/1.0M (auto) | $0.071";
    let pi_tail = guard_tail(pi_prose);
    assert!(
        !has_interactive_modal_prompt(&pi_tail),
        "prose above empty Pi box must not look like a modal:\n{pi_tail:?}"
    );
    assert!(
        !has_unsent_draft_for_harness(&pi_tail, Some("pi")),
        "prose above empty Pi box must not look like a draft:\n{pi_tail:?}"
    );

    // Antigravity busy spinner above an empty prompt box.
    let agy_busy = "\x1b[2J\x1b[H\
● Read(crates/orbitd/src/transport/tmux.rs)\r\n\
\x1b[2m⣾ Running command... 5s\x1b[0m\r\n\
────────────────────────────────────────\r\n\
>\r\n\
────────────────────────────────────────\r\n\
╭─ ⚙ WORKING [auto] ╱ Gemini\r\n\
╰─ ctx 74%";
    let agy_tail = guard_tail(agy_busy);
    assert!(
        !has_unsent_draft_for_harness(&agy_tail, Some("antigravity")),
        "antigravity busy box must not be a draft:\n{agy_tail:?}"
    );
    assert!(
        has_tui_busy_indicator(&agy_tail),
        "antigravity busy spinner not detected:\n{agy_tail:?}"
    );
}
