//! Pure harness-aware TUI screen heuristics (`draft_wait`, interactive modal, and busy
//! detection) shared by `orbit-termd` and `orbitd` transports with zero `orbit-core`
//! dependency (RFC 0008 §5.2).

/// Strip ANSI CSI and OSC escape sequences while preserving visible UTF-8 characters.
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
    matches!(
        (fields.next(), fields.next(), fields.next(), fields.next()),
        (Some("↑" | "↓"), Some(count), Some("more"), None)
            if count.bytes().all(|b| b.is_ascii_digit())
    )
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

/// Normalize known harness aliases without depending on `orbit-core`.
pub fn normalize_harness_alias(raw: &str) -> &str {
    match raw {
        "pi" | "pi-acp" => "pi",
        "antigravity" | "agy" | "antigravity-acp" => "antigravity",
        "claude" | "claude-code" | "claude-acp" | "claude-agent-acp" => "claude-code",
        "codex" | "codex-acp" => "codex",
        "shell" | "sh" | "bash" | "zsh" | "fish" => "shell",
        other => other,
    }
}

/// Look up the input-box signature profile for a bound seat's `harness`.
pub fn harness_input_profile(harness: Option<&str>) -> HarnessInputProfile {
    let lower = harness
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let normalized = lower.as_deref().map(normalize_harness_alias);
    match normalized {
        Some("pi") => HarnessInputProfile {
            harness: "pi",
            bordered_input_box: true,
            prompt_prefixes: PI_PROMPT_PREFIXES,
            bare_prompts: PI_BARE_PROMPTS,
        },
        Some("antigravity") => HarnessInputProfile {
            harness: "antigravity",
            bordered_input_box: true,
            prompt_prefixes: AGY_PROMPT_PREFIXES,
            bare_prompts: AGY_BARE_PROMPTS,
        },
        Some("claude-code") => HarnessInputProfile {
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
        Some("shell") => HarnessInputProfile {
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

/// Check whether the visible prompt line or bordered TUI input box contains unsent human draft text.
pub fn has_unsent_draft(pane_text: &str) -> bool {
    has_unsent_draft_for_harness(pane_text, None)
}

/// Harness-aware `draft_wait` input-box detector backed by [`harness_input_profile`].
///
/// NOTE: Pass ANSI-styled viewport tail (preserving SGR dim/gray attributes) so dim placeholder
/// hints in Codex and Antigravity are not misclassified as unsent human drafts.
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

/// Returns true when the visible bottom of the pane shows a clean, empty idle input prompt.
pub fn has_empty_idle_prompt_at_bottom(pane: &str, non_empty: &[&str]) -> bool {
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
/// `❯ Allow always`, `Do you want to proceed? [y/N]`, `Enter to select`, etc.).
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

/// Check whether a specific wake prompt prefix is still sitting unsent inside the visible prompt box.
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

/// Detect active TUI busy indicators across `agy`, `pi`, `claude`, and `codex`.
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
