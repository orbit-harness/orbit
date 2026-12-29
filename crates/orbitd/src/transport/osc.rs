//! Harness-aware TUI screen heuristics for interactive terminal transports
//! (`draft_wait` / busy / modal detection). Pure OSC 7501/7577 wire parsing now lives in
//! `orbit-protocol` and is re-exported here for backward compatibility.

pub use orbit_protocol::osc::*;

pub fn strip_ansi_sequences(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                    continue;
                }
                b'[' => {
                    i += 2;
                    while i < bytes.len() {
                        let b = bytes[i];
                        i += 1;
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                    continue;
                }
                _ => {
                    i += 2;
                    continue;
                }
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Normalize captured pane output for 2-sample streaming-stability comparison.
pub fn normalize_screen_for_stability(pane_text: &str) -> String {
    let cleaned = strip_ansi_sequences(pane_text);
    let mut lines: Vec<&str> = cleaned.lines().map(str::trim_end).collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn is_horizontal_divider(trimmed: &str) -> bool {
    let chars: Vec<char> = trimmed.chars().collect();
    chars.len() >= 4
        && chars
            .iter()
            .all(|c| matches!(c, '─' | '━' | '═' | '-' | '='))
}

/// Extract user-input lines from Pi's bordered TUI input box (located between the bottom
/// two horizontal divider lines `─── ... ───`, with each interior line starting with `│`).
///
/// Pi's bottom-most `│` row inside the box displays model/provider/thinking metadata
/// (e.g. `│ DeepSeek V4.1 Flash  Deepseek  max`) while the upper `│` rows hold the user's
/// draft buffer. Returns `Some(user_input_lines)` when a Pi bordered input box is detected.
fn extract_pi_bordered_input_lines<'a>(non_empty_lines: &[&'a str]) -> Option<Vec<&'a str>> {
    let len = non_empty_lines.len();
    let search_start = len.saturating_sub(14);
    let mut rule_indices = Vec::new();
    for (idx, line) in non_empty_lines.iter().enumerate().skip(search_start) {
        if is_horizontal_divider(line.trim()) {
            rule_indices.push(idx);
        }
    }
    if rule_indices.len() < 2 {
        return None;
    }
    let bottom_rule = *rule_indices.last()?;
    let top_rule = rule_indices[rule_indices.len() - 2];
    if bottom_rule <= top_rule + 1 {
        return None;
    }
    let interior = &non_empty_lines[top_rule + 1..bottom_rule];
    if interior.is_empty() || !interior.iter().all(|l| l.trim_start().starts_with('│')) {
        return None;
    }

    let mut stripped: Vec<&str> = interior
        .iter()
        .map(|l| {
            let after = l.trim_start().trim_start_matches('│');
            after.trim_end_matches('│').trim()
        })
        .collect();

    // Pi's bottom-most bordered line holds model/provider/thinking status when >= 2 rows exist
    // (or when a single row looks like a model status bar separated by multiple spaces).
    if stripped.len() >= 2 && is_pi_model_status_row(stripped[stripped.len() - 1]) {
        stripped.pop();
    } else if stripped.len() == 1 && is_pi_model_status_row(stripped[0]) {
        stripped.clear();
    }
    Some(stripped)
}

fn is_pi_model_status_row(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    let ends_with_thinking = [
        " off", " minimal", " low", " medium", " high", " xhigh", " max", " auto",
    ]
    .iter()
    .any(|suf| lower.ends_with(suf));
    t.contains("  ") && ends_with_thinking
}

/// Declarative input-box and prompt profile for a known agent harness.
///
/// Used by `has_unsent_draft_for_harness()` so each backend checks only the prompt/box
/// signatures that actually belong to the bound harness instead of firing false-positive
/// deferrals on unrelated output lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessInputProfile {
    pub harness: &'static str,
    pub bordered_input_box: bool,
    pub prompt_prefixes: &'static [&'static str],
    pub bare_prompts: &'static [&'static str],
}

const DEFAULT_PROMPT_PREFIXES: &[&str] = &[
    "> ", "❯ ", "› ", "$ ", "pi> ", "orbit> ", "codex> ", "claude> ",
];
const DEFAULT_BARE_PROMPTS: &[&str] = &[">", "❯", "›", "$"];

const PI_PROMPT_PREFIXES: &[&str] = &["pi> ", "❯ ", "> "];
const PI_BARE_PROMPTS: &[&str] = &[">", "❯"];

const AGY_PROMPT_PREFIXES: &[&str] = &["> ", "❯ ", "orbit> "];
const AGY_BARE_PROMPTS: &[&str] = &[">", "❯"];

const CLAUDE_PROMPT_PREFIXES: &[&str] = &["❯ ", "> ", "claude> "];
const CLAUDE_BARE_PROMPTS: &[&str] = &["❯", ">"];

const CODEX_PROMPT_PREFIXES: &[&str] = &["› ", "❯ ", "> ", "codex> "];
const CODEX_BARE_PROMPTS: &[&str] = &["›", "❯", ">"];

const SHELL_PROMPT_PREFIXES: &[&str] = &["$ ", "% ", "# ", "❯ ", "> "];
const SHELL_BARE_PROMPTS: &[&str] = &["$", "%", "#", "❯", ">"];

/// Look up the input-box signature profile for a bound seat's `harness`.
pub fn harness_input_profile(harness: Option<&str>) -> HarnessInputProfile {
    let raw = harness
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let normalized = raw.map(|lower| {
        if matches!(lower.as_str(), "shell" | "sh" | "bash" | "zsh" | "fish") {
            lower
        } else {
            orbit_core::v5::acp_catalog::canonicalize_harness_id(&lower).unwrap_or(lower)
        }
    });
    match normalized.as_deref() {
        Some("pi") => HarnessInputProfile {
            harness: "pi",
            bordered_input_box: true,
            prompt_prefixes: PI_PROMPT_PREFIXES,
            bare_prompts: PI_BARE_PROMPTS,
        },
        Some("antigravity" | "agy") => HarnessInputProfile {
            harness: "antigravity",
            bordered_input_box: true,
            prompt_prefixes: AGY_PROMPT_PREFIXES,
            bare_prompts: AGY_BARE_PROMPTS,
        },
        Some("claude" | "claude-code") => HarnessInputProfile {
            harness: "claude-code",
            bordered_input_box: false,
            prompt_prefixes: CLAUDE_PROMPT_PREFIXES,
            bare_prompts: CLAUDE_BARE_PROMPTS,
        },
        Some("codex") => HarnessInputProfile {
            harness: "codex",
            bordered_input_box: false,
            prompt_prefixes: CODEX_PROMPT_PREFIXES,
            bare_prompts: CODEX_BARE_PROMPTS,
        },
        Some("shell" | "sh" | "bash" | "zsh" | "fish") => HarnessInputProfile {
            harness: "shell",
            bordered_input_box: false,
            prompt_prefixes: SHELL_PROMPT_PREFIXES,
            bare_prompts: SHELL_BARE_PROMPTS,
        },
        _ => HarnessInputProfile {
            harness: "generic",
            bordered_input_box: true,
            prompt_prefixes: DEFAULT_PROMPT_PREFIXES,
            bare_prompts: DEFAULT_BARE_PROMPTS,
        },
    }
}

/// Strip ANSI CSI/OSC escape sequences and check whether the visible prompt line or
/// bordered TUI input box (`pi`, `agy`, `claude`, `codex`, standard shells) contains
/// unsent human draft text (Tier 2 `draft_wait` safety check).
pub fn has_unsent_draft(pane_text: &str) -> bool {
    has_unsent_draft_for_harness(pane_text, None)
}

/// Harness-aware `draft_wait` input-box detector backed by [`harness_input_profile`].
pub fn has_unsent_draft_for_harness(pane_text: &str, harness: Option<&str>) -> bool {
    let profile = harness_input_profile(harness);
    let cleaned = strip_ansi_sequences(pane_text);
    let non_empty: Vec<&str> = cleaned
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();

    if profile.bordered_input_box
        && let Some(pi_input) = extract_pi_bordered_input_lines(&non_empty)
    {
        return pi_input.iter().any(|line| !line.trim().is_empty());
    }

    for line in non_empty.iter().rev().take(10) {
        let trimmed = line.trim_start();
        if is_tui_footer_chrome(trimmed) {
            continue;
        }
        for prefix in profile.prompt_prefixes {
            if let Some(after) = trimmed.strip_prefix(prefix) {
                return !after.trim().is_empty();
            }
        }
        if profile.bare_prompts.contains(&trimmed) {
            return false;
        }
        // Reached non-footer, non-prompt output line — stop scanning upward.
        break;
    }
    false
}

/// Returns true when the visible bottom of the pane shows a clean, empty idle input prompt
/// (empty Pi bordered box or bare prompt `>` / `❯` / `›` / `$` / `%` / `#` above footer chrome).
fn has_empty_idle_prompt_at_bottom(non_empty: &[&str]) -> bool {
    if let Some(pi_input) = extract_pi_bordered_input_lines(non_empty) {
        return pi_input.iter().all(|line| line.trim().is_empty());
    }
    for line in non_empty.iter().rev().take(10) {
        let trimmed = line.trim();
        if is_tui_footer_chrome(trimmed) || is_pi_status_footer(trimmed) {
            continue;
        }
        return matches!(
            trimmed,
            ">" | "❯" | "›" | "$" | "%" | "#" | "pi>" | "orbit>" | "codex>" | "claude>"
        );
    }
    false
}

/// Detect active interactive approval / permission / choice modal prompts (`1. Allow once`,
/// `❯ Allow always`, `Do you want to proceed? [y/N]`, `Enter to select`, etc.) so `orbitd`
/// defers cleanly instead of typing a wake prompt into a live confirmation dialog.
///
/// Safety against permanent false positives:
/// - If a clean empty idle input prompt is rendered at the bottom of the pane, returns `false`
///   immediately so agent prose discussing permission options higher up never wedges wakes.
/// - Anchors option/footer patterns to the active bottom lines (`<= 8` lines; `[y/N]` / `(y/n)`
///   only on the bottom 2 non-chrome lines).
pub fn has_interactive_modal_prompt(pane_text: &str) -> bool {
    let cleaned = strip_ansi_sequences(pane_text);
    let non_empty: Vec<&str> = cleaned
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    if non_empty.is_empty() || has_empty_idle_prompt_at_bottom(&non_empty) {
        return false;
    }

    let tail: Vec<&str> = non_empty.iter().rev().take(8).map(|s| s.trim()).collect();

    // Bottom 2 non-chrome lines: yes/no confirmation prompts
    let mut non_chrome_checked = 0usize;
    for line in &tail {
        if is_tui_footer_chrome(line) {
            continue;
        }
        if line.ends_with("[y/N]")
            || line.ends_with("[Y/n]")
            || line.ends_with("(y/n)")
            || line.ends_with("[y/N]:")
            || line.ends_with("[Y/n]:")
            || line.ends_with("(y/n):")
        {
            return true;
        }
        non_chrome_checked += 1;
        if non_chrome_checked >= 2 {
            break;
        }
    }

    // Anchored TUI picker / permission modal chrome in the bottom 8 lines
    for line in &tail {
        let lower = line.to_ascii_lowercase();
        let is_picker_footer = lower.contains("enter to select")
            || lower.contains("to select · esc to cancel")
            || lower.contains("use arrow keys")
            || lower.contains("space to toggle")
            || lower.contains("↑/↓ to navigate");
        let is_anchored_option = (lower.starts_with("1.")
            || lower.starts_with("2.")
            || lower.starts_with("❯ ")
            || lower.starts_with("> ")
            || lower.starts_with("› ")
            || lower.starts_with("[ ] ")
            || lower.starts_with("[x] "))
            && (lower.contains("allow once")
                || lower.contains("allow always")
                || lower.contains("allow for this session")
                || lower.contains("yes, allow")
                || lower.contains("deny"));
        if is_picker_footer || is_anchored_option {
            return true;
        }
    }
    false
}

/// Check whether a specific wake prompt prefix is still sitting unsent inside the visible
/// input prompt box after `Enter` (used for the single-retry `Enter` delivery guard).
pub fn prompt_contains_unsent_text(pane_text: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return false;
    }
    let cleaned = strip_ansi_sequences(pane_text);
    let non_empty: Vec<&str> = cleaned
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();

    if let Some(pi_input) = extract_pi_bordered_input_lines(&non_empty) {
        let joined = pi_input.join(" ");
        return joined.contains(needle);
    }

    for line in non_empty.iter().rev().take(10) {
        let trimmed = line.trim_start();
        if is_tui_footer_chrome(trimmed) {
            continue;
        }
        for prefix in [
            "> ", "❯ ", "› ", "$ ", "% ", "# ", "pi> ", "orbit> ", "codex> ", "claude> ",
        ] {
            if let Some(after) = trimmed.strip_prefix(prefix) {
                return after.contains(needle);
            }
        }
        if matches!(trimmed, ">" | "❯" | "›" | "$" | "%" | "#") {
            return false;
        }
        break;
    }
    false
}

fn starts_with_braille_spinner(s: &str) -> bool {
    s.chars().next().is_some_and(|c| {
        matches!(
            c,
            '⠋' | '⠙'
                | '⠹'
                | '⠸'
                | '⠼'
                | '⠴'
                | '⠦'
                | '⠧'
                | '⠇'
                | '⠏'
                | '⣾'
                | '⣽'
                | '⣻'
                | '⢿'
                | '⡿'
                | '⣟'
                | '⣯'
                | '⣷'
        )
    })
}

/// Detect active TUI busy indicators across `agy`, `pi`, `claude`, and `codex`
/// (scans bottom 14 non-empty lines to reach status spinners above multi-line input boxes).
pub fn has_tui_busy_indicator(pane_text: &str) -> bool {
    let cleaned = strip_ansi_sequences(pane_text);
    let tail: Vec<&str> = cleaned
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(14)
        .collect();

    for line in &tail {
        if line.contains("⚙ WORKING")
            || line.contains("Running command...")
            || line.contains("Esc to interrupt")
            || line.contains("esc to interrupt")
            || line.contains("Interrupt (Esc)")
        {
            return true;
        }
    }

    // Check the first 2 non-chrome, non-prompt lines directly above the input box for live
    // Braille spinners (avoids false positives on older transcript lines higher up).
    let mut non_chrome_seen = 0usize;
    for line in &tail {
        if is_tui_footer_chrome(line)
            || is_horizontal_divider(line)
            || matches!(*line, ">" | "❯" | "›" | "$")
            || line.starts_with("> ")
            || line.starts_with("❯ ")
            || line.starts_with("› ")
            || is_pi_status_footer(line)
        {
            continue;
        }
        if starts_with_braille_spinner(line) {
            return true;
        }
        non_chrome_seen += 1;
        if non_chrome_seen >= 2 {
            break;
        }
    }
    false
}

fn is_pi_status_footer(trimmed: &str) -> bool {
    (trimmed.contains(" in ") && trimmed.contains(" on "))
        || (trimmed.contains("%/") && trimmed.contains(" | "))
}

fn is_tui_footer_chrome(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    let first = trimmed.chars().next().unwrap_or(' ');
    if matches!(first, '─' | '━' | '═' | '╭' | '╰' | '│' | '├' | '└') {
        return true;
    }
    trimmed.starts_with("ctx ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_7501_and_7577_prompt_and_draft_wait_parsing() {
        let dirty = "output\n\x1b]7501;ready;draft=1\x07> half typed";
        let st = parse_osc_prompt_state(dirty);
        assert!(st.ready);
        assert!(st.draft_non_empty);
        assert_eq!(st.last_osc_code, Some(7501));
        assert!(has_unsent_draft(dirty));

        let clean = "\x1b]7577;idle;draft=0\x1b\\\n> ";
        let st2 = parse_osc_prompt_state(clean);
        assert!(st2.ready);
        assert!(!st2.draft_non_empty);
        assert_eq!(st2.last_osc_code, Some(7577));
        assert!(!has_unsent_draft(clean));
    }

    #[test]
    fn pi_bordered_input_box_and_agy_claude_busy_detection() {
        let pi_idle = "\
Turn took 3m 41s
────────────────────────────────────────
│
│
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main
 8.7%/1.0M (auto) | $0.071";
        assert!(!has_unsent_draft(pi_idle));
        assert!(!has_tui_busy_indicator(pi_idle));

        let pi_draft = "\
Turn took 3m 41s
────────────────────────────────────────
│ half typed human message
│
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main
 8.7%/1.0M (auto) | $0.071";
        assert!(has_unsent_draft(pi_draft));
        assert!(prompt_contains_unsent_text(pi_draft, "half typed"));

        let pi_spinner = "\
⠋ Running cargo test --workspace...
────────────────────────────────────────
│
│ DeepSeek V4.1 Flash  Deepseek  max
────────────────────────────────────────
 orbit in repo on main";
        assert!(!has_unsent_draft(pi_spinner));
        assert!(has_tui_busy_indicator(pi_spinner));

        let agy_spinner_above_box = "\
● Read(crates/orbitd/src/transport/tmux.rs)
⣾ Running command... 5s
────────────────────────────────────────
>
────────────────────────────────────────
╭─ ⚙ WORKING [auto] ╱ Gemini
╰─ ctx 74%";
        assert!(!has_unsent_draft(agy_spinner_above_box));
        assert!(has_tui_busy_indicator(agy_spinner_above_box));

        let claude_busy = "Working on patch\nEsc to interrupt\n────────\n❯ ";
        assert!(!has_unsent_draft(claude_busy));
        assert!(has_tui_busy_indicator(claude_busy));

        let claude_draft = "Done.\n────────\n❯ [Orbit wake task=t1 role=executor]";
        assert!(has_unsent_draft(claude_draft));
        assert!(prompt_contains_unsent_text(
            claude_draft,
            "[Orbit wake task=t1"
        ));
    }

    #[test]
    fn harness_input_profiles_and_explicit_osc7577_precedence() {
        assert_eq!(harness_input_profile(Some("pi")).harness, "pi");
        assert!(harness_input_profile(Some("pi")).bordered_input_box);
        assert_eq!(
            harness_input_profile(Some("claude-code")).harness,
            "claude-code"
        );
        assert!(!harness_input_profile(Some("claude-code")).bordered_input_box);
        assert_eq!(harness_input_profile(Some("codex")).harness, "codex");

        // Claude-code profile ignores `$ ` shell-like output lines instead of false-positiving.
        let claude_output = "Ran command:\n$ cargo test --workspace\n";
        assert!(!has_unsent_draft_for_harness(
            claude_output,
            Some("claude-code")
        ));
        assert!(has_unsent_draft_for_harness(claude_output, Some("shell")));

        // Codex profile detects `› ` unsent draft.
        assert!(has_unsent_draft_for_harness(
            "Output done\n› half typed codex draft",
            Some("codex")
        ));
        assert!(!has_unsent_draft_for_harness(
            "Output done\n› ",
            Some("codex")
        ));

        // Explicit OSC 7577 `draft=0` reports has_explicit_empty_draft == true,
        // whereas OSC 7501 `state=done` alone does NOT claim draft is empty.
        let osc7577_empty = parse_osc_prompt_state("\x1b]7577;idle;draft=0\x1b\\");
        assert!(osc7577_empty.has_explicit_empty_draft());
        let osc7501_done = parse_osc_prompt_state("\x1b]7501;state=done:app=pi\x1b\\");
        assert!(!osc7501_done.has_explicit_empty_draft());
    }

    #[test]
    fn interactive_modal_prompt_detection() {
        assert!(has_interactive_modal_prompt(
            "Tool wants to run git push\n  1. Allow once\n  2. Deny\nEnter to select"
        ));
        assert!(has_interactive_modal_prompt(
            "Do you want to proceed? [y/N]"
        ));
        assert!(has_interactive_modal_prompt(
            "Choose transport:\n  > rex_block\nUse arrow keys · Space to toggle"
        ));
        assert!(!has_interactive_modal_prompt(
            "All 46 tests passed.\n────────\n❯ "
        ));
        // Prose discussing permission dialogs ABOVE a clean empty idle prompt MUST NOT wedge wakes!
        assert!(!has_interactive_modal_prompt(
            "Summary: Allow once / Do you want to proceed [y/N] handled in osc.rs.\n────────\n❯ "
        ));
        assert!(!has_interactive_modal_prompt(
            "Notes: Enter to select / Use arrow keys\n────────\n│   │\n────────\n"
        ));
    }
}
