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

fn is_pi_overflow_divider(line: &str) -> bool {
    let rule = |c: char| matches!(c, '─' | '━' | '═' | '-' | '=');
    if line.chars().take_while(|c| rule(*c)).take(2).count() != 2
        || line.chars().rev().take_while(|c| rule(*c)).take(2).count() != 2
    {
        return false;
    }
    let mut fields = line.trim_matches(rule).split_whitespace();
    matches!((fields.next(),fields.next(),fields.next(),fields.next()),
        (Some("↑"|"↓"),Some(count),Some("more"),None) if count.bytes().all(|b|b.is_ascii_digit()))
}

fn is_pi_horizontal_divider(line: &str) -> bool {
    is_horizontal_divider(line) || is_pi_overflow_divider(line)
}

/// Anchor at the footer, then scan the entire draft, including scrolled and wrapped rows.
fn extract_pi_input_box_lines<'a>(
    lines: &[&'a str],
    allow_unbordered: bool,
) -> Option<Vec<&'a str>> {
    let bottom = lines
        .iter()
        .enumerate()
        .rev()
        .take(8)
        .find(|(_, line)| is_pi_horizontal_divider(line.trim()))?
        .0;
    let top = lines[..bottom]
        .iter()
        .rposition(|line| is_pi_horizontal_divider(line.trim()))?;
    let interior = &lines[top + 1..bottom];
    let bordered = !interior.is_empty() && interior.iter().all(|l| l.trim_start().starts_with('│'));
    if !bordered && !allow_unbordered {
        if let [line] = interior {
            let text = line.trim();
            if matches!(text, ">" | "❯" | "›")
                || text
                    .strip_prefix("> ")
                    .is_some_and(|s| antigravity_placeholder("", s))
            {
                return None;
            }
        }
        if !lines[bottom + 1..]
            .iter()
            .any(|l| is_pi_status_footer(l.trim()))
            && !is_pi_overflow_divider(lines[top].trim())
            && !is_pi_overflow_divider(lines[bottom].trim())
        {
            return None;
        }
    }
    let mut input: Vec<_> = interior
        .iter()
        .map(|l| {
            if bordered {
                l.trim().trim_matches('│').trim()
            } else {
                l.trim()
            }
        })
        .collect();
    if input.last().is_some_and(|l| is_pi_model_status_row(l)) {
        input.pop();
    }
    Some(input)
}

fn is_pi_thinking_level(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "auto"
    )
}

fn is_pi_quota_segment(seg: &str) -> bool {
    seg.contains('%') || seg.contains('|') || seg.contains('$')
}

fn is_pi_model_status_row(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let segments: Vec<&str> = t
        .split("  ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if segments.len() < 2 {
        return false;
    }
    if segments
        .last()
        .and_then(|s| s.split_whitespace().last())
        .is_some_and(is_pi_thinking_level)
    {
        return true;
    }
    segments[1..].iter().enumerate().any(|(offset, seg)| {
        is_pi_thinking_level(seg)
            && !segments[offset + 2..].is_empty()
            && segments[offset + 2..]
                .iter()
                .all(|tail| is_pi_quota_segment(tail))
    })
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
        && let Some(pi_input) = extract_pi_input_box_lines(&non_empty, profile.harness == "pi")
    {
        return pi_input.iter().any(|line| !line.trim().is_empty());
    }

    let codex = profile.harness == "codex";
    let raw_lines: Vec<&str> = cleaned.lines().map(str::trim_end).collect();
    let mut wrapped = false;
    let mut saw_non_footer = false;
    for line in raw_lines.iter().rev().take(16) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            if saw_non_footer {
                break;
            }
            continue;
        }
        if !saw_non_footer && (is_tui_footer_chrome(trimmed) || is_pi_status_footer(trimmed)) {
            continue;
        }
        saw_non_footer = true;
        for prefix in profile.prompt_prefixes {
            if let Some(after) = trimmed.strip_prefix(prefix) {
                if *prefix == "> "
                    && matches!(profile.harness, "antigravity" | "generic")
                    && antigravity_placeholder(pane_text, after)
                {
                    return false;
                }
                if codex && *prefix == "› " && !wrapped && codex_placeholder(pane_text, after) {
                    return false;
                }
                return wrapped || !after.trim().is_empty();
            }
        }
        if profile.bare_prompts.contains(&trimmed) {
            return wrapped;
        }
        if !codex {
            break;
        }
        wrapped = true;
    }
    false
}

/// Returns true when the visible bottom of the pane shows a clean, empty idle input prompt
/// (empty Pi bordered box or bare prompt `>` / `❯` / `›` / `$` / `%` / `#` above footer chrome).
fn has_empty_idle_prompt_at_bottom(pane: &str, non_empty: &[&str]) -> bool {
    if let Some(pi_input) = extract_pi_input_box_lines(non_empty, false) {
        return pi_input.iter().all(|line| line.trim().is_empty());
    }
    for line in non_empty.iter().rev().take(10) {
        let trimmed = line.trim();
        if is_tui_footer_chrome(trimmed) || is_pi_status_footer(trimmed) {
            continue;
        }
        return trimmed
            .strip_prefix("> ")
            .is_some_and(|text| antigravity_placeholder(pane, text))
            || matches!(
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
    if non_empty.is_empty() || has_empty_idle_prompt_at_bottom(pane_text, &non_empty) {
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

    if let Some(pi_input) = extract_pi_input_box_lines(&non_empty, false) {
        let joined = pi_input.join(" ");
        return joined.contains(needle);
    }

    let raw_lines: Vec<&str> = cleaned.lines().map(str::trim_end).collect();
    let mut continuation = Vec::new();
    let mut saw_non_footer = false;
    for line in raw_lines.iter().rev().take(16) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            if saw_non_footer {
                break;
            }
            continue;
        }
        if !saw_non_footer && (is_tui_footer_chrome(trimmed) || is_pi_status_footer(trimmed)) {
            continue;
        }
        saw_non_footer = true;
        for prefix in [
            "> ", "❯ ", "› ", "$ ", "% ", "# ", "pi> ", "orbit> ", "codex> ", "claude> ",
        ] {
            if let Some(after) = trimmed.strip_prefix(prefix) {
                // Only Codex wraps across unmarked lines. Never retry on a history match.
                if !continuation.is_empty() && prefix != "› " {
                    return false;
                }
                continuation.push(after.trim_start());
                continuation.reverse();
                return continuation.concat().starts_with(needle)
                    || continuation.join(" ").starts_with(needle);
            }
        }
        if matches!(trimmed, ">" | "❯" | "›" | "$" | "%" | "#")
            || is_codex_list_or_option_line(trimmed)
        {
            return false;
        }
        continuation.push(trimmed);
    }
    false
}

fn is_codex_list_or_option_line(trimmed: &str) -> bool {
    if trimmed.starts_with("• ") || trimmed.starts_with("- ") || trimmed.starts_with("* ") {
        return true;
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && trimmed[digits..].starts_with(". ")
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
            || is_pi_horizontal_divider(line)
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
    if trimmed.starts_with(['›', '❯', '>', '$', '%', '#']) {
        return false;
    }
    (trimmed.contains(" in ") && trimmed.contains(" on "))
        || (trimmed.contains("%/") && trimmed.contains(" | "))
}

fn codex_placeholder(pane: &str, text: &str) -> bool {
    if matches!(
        text.trim(),
        "Ask Codex to do anything" | "Ask Codex anything"
    ) {
        return true;
    }
    has_dim_placeholder(pane, '›', text)
}

fn antigravity_placeholder(pane: &str, text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    (lower.ends_with("(shift+tab to cycle)")
        && [
            "auto mode:",
            "plan mode:",
            "ask mode:",
            "agent mode:",
            "fast mode:",
            "review mode:",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix)))
        || matches!(
            lower.as_str(),
            "ask anything..." | "ask anything" | "type a message..." | "type a message"
        )
        || has_dim_placeholder(pane, '>', text)
}

fn has_dim_placeholder(pane: &str, prompt_char: char, text: &str) -> bool {
    let Some((_, raw)) = pane.rsplit_once(prompt_char) else {
        return false;
    };
    let mut content = raw.trim_start();
    let mut dim = false;
    while let Some((style, rest)) = content
        .strip_prefix("\x1b[")
        .and_then(|v| v.split_once('m'))
    {
        let parts: Vec<&str> = style.split(';').collect();
        let mut idx = 0;
        while idx < parts.len() {
            match parts[idx] {
                "2" | "90" => dim = true,
                "" | "0" | "22" | "39" => dim = false,
                "38" if parts.get(idx + 1) == Some(&"5") => {
                    if parts
                        .get(idx + 2)
                        .and_then(|v| v.parse::<u16>().ok())
                        .is_some_and(|c| (238..=250).contains(&c))
                    {
                        dim = true;
                    }
                    idx += 2;
                }
                _ => {}
            }
            idx += 1;
        }
        content = rest.trim_start();
    }
    dim && strip_ansi_sequences(content.lines().next().unwrap_or_default()).trim() == text.trim()
}

fn is_tui_footer_chrome(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    let first = trimmed.chars().next().unwrap_or(' ');
    if matches!(first, '─' | '━' | '═' | '╭' | '╰' | '│' | '├' | '└') {
        return true;
    }
    if trimmed.starts_with(['›', '❯', '>', '$', '%', '#']) {
        return false;
    }
    trimmed.starts_with("ctx ")
        || trimmed.starts_with("? for shortcuts")
        || trimmed.starts_with("← for agents")
        || (trimmed.contains("Context ") && trimmed.contains("% used"))
        || trimmed.contains("left ·")
        || trimmed.contains("% left")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_footer_placeholder_and_wrapped_wake() {
        let footer = "GPT-5 · Context 26% used\n← for agents · ? for shortcuts";
        for placeholder in [
            "Ask Codex to do anything",
            "\x1b[2mTry something\x1b[0m",
            "\x1b[90mTry something\x1b[0m",
            "\x1b[2;90mCombined dim gray\x1b[0m",
            "\x1b[38;5;242m256-color dim\x1b[0m",
        ] {
            assert!(!has_unsent_draft_for_harness(
                &format!("› {placeholder}\n\n  5h 75% left · Standard\n{footer}"),
                Some("codex")
            ));
        }
        // Blank-line boundary: echoed wake in history above a blank line + live modal/output
        // must NOT match `prompt_contains_unsent_text` and trigger a stray Enter.
        let echoed_then_modal = "\
› [Orbit wake task=demo role=executor] Old echoed prompt

Do you want to proceed? [y/N]
  1. Allow once";
        assert!(!prompt_contains_unsent_text(
            echoed_then_modal,
            "[Orbit wake task=demo"
        ));
        let wake = "› [Orbit wake task=de\n  mo role=executor] hello";
        let text = format!("{wake}\n{footer}");
        assert!(has_unsent_draft_for_harness(&text, Some("codex")));
        assert!(prompt_contains_unsent_text(&text, "[Orbit wake task=demo"));
        assert!(!prompt_contains_unsent_text(
            &format!("{text}\n› \n{footer}"),
            "[Orbit wake task=demo"
        ));
        assert!(has_unsent_draft_for_harness(
            "› work in repo on main",
            Some("codex")
        ));
        assert!(has_unsent_draft_for_harness(
            "› my draft ? for shortcuts",
            Some("codex")
        ));
    }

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
    fn divider_only_and_overflow_pi_boxes() {
        let empty = "────\n\n────\n orbit in repo on main";
        assert!(!has_unsent_draft(empty));
        assert!(has_empty_idle_prompt_at_bottom(
            empty,
            &empty.lines().filter(|s| !s.is_empty()).collect::<Vec<_>>()
        ));
        for count in [1, 18] {
            let draft = (0..count)
                .map(|i| format!("draft row {i}"))
                .collect::<Vec<_>>();
            for (top, bottom) in [
                ("────", "────"),
                ("──── ↑ 6 more ────", "────"),
                ("────", "──── ↓ 10 more ────"),
            ] {
                let pane = format!(
                    "{top}\n{}\n{bottom}\n orbit in repo on main",
                    draft.join("\n")
                );
                assert!(has_unsent_draft_for_harness(&pane, Some("pi")));
                assert!(prompt_contains_unsent_text(&pane, &draft.join(" ")));
            }
        }
        assert!(has_unsent_draft_for_harness("────\ntext\n────", Some("pi")));
        assert!(prompt_contains_unsent_text(
            "──── ↑ 6 more ────\nwake\n────",
            "wake"
        ));
        assert!(!is_pi_overflow_divider("── ↑ six more ──"));
        assert!(!has_unsent_draft_for_harness(
            "────\n>\n────",
            Some("antigravity")
        ));
    }

    #[test]
    fn antigravity_idle_mode_and_real_drafts() {
        for hint in [
            "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
            "Plan mode: read-only planning (shift+tab to cycle)",
            "Ask anything...",
            "\x1b[2;90mnew hint\x1b[0m",
        ] {
            let pane = format!("1. Allow once\n────\n> {hint}\n────");
            assert!(!has_unsent_draft_for_harness(&pane, Some("antigravity")));
            assert!(!has_unsent_draft(&pane));
            assert!(!has_interactive_modal_prompt(&pane));
        }
        for draft in ["please review this diff", "Plan mode: my notes"] {
            assert!(has_unsent_draft_for_harness(
                &format!("────\n> {draft}\n────"),
                Some("antigravity")
            ));
        }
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

        // pi-zentui with trailing quota/usage segment after thinking level must still be idle.
        let pi_idle_quota = "\
 Thinking level: medium
────────────────────────────────────────
│
│
│
│ GPT-6.3 Astra  OpenAI  medium  5h 74% | week 96%
────────────────────────────────────────
 orbit on main
 5h 74% | week 96% | 19.6%/272k (auto) | $0.028 (sub)";
        assert!(!has_unsent_draft(pi_idle_quota));
        assert!(!has_unsent_draft_for_harness(pi_idle_quota, Some("pi")));

        let pi_draft_with_quota_bar = "\
────────────────────────────────────────
│ hold on checking one detail
│ GPT-6.3 Astra  OpenAI  medium  5h 74% | week 96%
────────────────────────────────────────
 orbit on main";
        assert!(has_unsent_draft_for_harness(
            pi_draft_with_quota_bar,
            Some("pi")
        ));

        // Human prose containing double-spaces and a thinking word without quota tokens stays protected.
        let pi_human_prose_draft = "\
────────────────────────────────────────
│ fix bug  medium  priority please
────────────────────────────────────────
 orbit on main";
        assert!(has_unsent_draft_for_harness(
            pi_human_prose_draft,
            Some("pi")
        ));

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

    #[test]
    fn codex_continuation_stops_on_bullet_and_numbered_option_lines() {
        let pane_with_bullets = "› [Orbit wake task=t1 role=executor]\n• Working on task...\n1. Allow once\n2. Deny\ngpt-5.4 · 74% left · ~/repo";
        assert!(
            !prompt_contains_unsent_text(pane_with_bullets, "[Orbit wake task=t1"),
            "bullet/numbered lines below echoed prompt must stop continuation scan"
        );
    }
}
