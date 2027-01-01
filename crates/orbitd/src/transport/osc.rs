//! Harness-aware TUI screen heuristics and OSC 7501/7577 wire telemetry.
//!
//! Pure implementations live in `orbit-protocol` (`osc` and `screen_guard`) so both
//! `orbit-termd` and `orbitd` share a single zero-`orbit-core` source of truth,
//! re-exported here for backward compatibility.

pub use orbit_protocol::osc::*;
pub use orbit_protocol::screen_guard::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_guard_aliases_match_orbit_core_catalog() {
        for (alias, expected) in [
            ("pi", "pi"),
            ("pi-acp", "pi"),
            ("antigravity", "antigravity"),
            ("agy", "antigravity"),
            ("antigravity-acp", "antigravity"),
            ("claude", "claude-code"),
            ("claude-code", "claude-code"),
            ("claude-acp", "claude-code"),
            ("claude-agent-acp", "claude-code"),
            ("codex", "codex"),
            ("codex-acp", "codex"),
        ] {
            let core_canon = orbit_core::v5::acp_catalog::canonicalize_harness_id(alias);
            assert_eq!(core_canon.as_deref(), Some(expected), "core alias {alias}");
            assert_eq!(
                harness_input_profile(Some(alias)).harness,
                expected,
                "screen_guard alias {alias} must stay in parity with harnesses.json"
            );
        }
    }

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

        let claude_output = "Ran command:\n$ cargo test --workspace\n";
        assert!(!has_unsent_draft_for_harness(
            claude_output,
            Some("claude-code")
        ));
        assert!(has_unsent_draft_for_harness(claude_output, Some("shell")));

        assert!(has_unsent_draft_for_harness(
            "Output done\n› half typed codex draft",
            Some("codex")
        ));
        assert!(!has_unsent_draft_for_harness(
            "Output done\n› ",
            Some("codex")
        ));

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
