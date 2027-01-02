//! Customizable TUI keybinding parser, conflict validator, and dynamic hint labels.

use std::collections::HashMap;

use orbit_core::settings::TuiKeybindingsV5;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::input_router::PrefixKey;

/// One parsed single-chord key binding with a display label for hints & Help.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBinding {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
    pub label: String,
}

impl KeyBinding {
    /// Parse a user-facing key specification (e.g. `"b"`, `"N"`, `"?"`, `"enter"`, `"esc"`,
    /// `"ctrl+p"`, `"ctrl+]"`, `"alt+k"`, `"f2"`, `"1"`). Returns `None` on unrecognized specs.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();

        // Modifier-prefixed chords (`ctrl+<key>`, `ctrl-<key>`, `c-<key>`, `alt+<key>`, `alt-<key>`)
        if let Some(rest) = lower
            .strip_prefix("ctrl+")
            .or_else(|| lower.strip_prefix("ctrl-"))
            .or_else(|| lower.strip_prefix("c-"))
        {
            let code = parse_named_or_single_char_for_mod(rest)?;
            let label = match code {
                KeyCode::Char(c) => format!("ctrl+{c}"),
                _ => format!("ctrl+{rest}"),
            };
            return Some(Self {
                code,
                modifiers: KeyModifiers::CONTROL,
                label,
            });
        }
        if let Some(rest) = lower
            .strip_prefix("alt+")
            .or_else(|| lower.strip_prefix("alt-"))
        {
            let code = parse_named_or_single_char_for_mod(rest)?;
            let label = match code {
                KeyCode::Char(c) => format!("alt+{c}"),
                _ => format!("alt+{rest}"),
            };
            return Some(Self {
                code,
                modifiers: KeyModifiers::ALT,
                label,
            });
        }

        // Named keys (case-insensitive)
        match lower.as_str() {
            "enter" | "return" | "cr" => {
                return Some(Self {
                    code: KeyCode::Enter,
                    modifiers: KeyModifiers::NONE,
                    label: "Enter".to_string(),
                });
            }
            "esc" | "escape" => {
                return Some(Self {
                    code: KeyCode::Esc,
                    modifiers: KeyModifiers::NONE,
                    label: "Esc".to_string(),
                });
            }
            "tab" => {
                return Some(Self {
                    code: KeyCode::Tab,
                    modifiers: KeyModifiers::NONE,
                    label: "Tab".to_string(),
                });
            }
            "space" => {
                return Some(Self {
                    code: KeyCode::Char(' '),
                    modifiers: KeyModifiers::NONE,
                    label: "Space".to_string(),
                });
            }
            _ => {}
        }
        if let Some(num) = lower.strip_prefix('f')
            && let Ok(n) = num.parse::<u8>()
            && (1..=12).contains(&n)
        {
            return Some(Self {
                code: KeyCode::F(n),
                modifiers: KeyModifiers::NONE,
                label: format!("F{n}"),
            });
        }

        // Single printable ASCII/Unicode character (case-sensitive: `"n"` != `"N"`).
        let mut chars = trimmed.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && !ch.is_control()
        {
            return Some(Self {
                code: KeyCode::Char(ch),
                modifiers: KeyModifiers::NONE,
                label: ch.to_string(),
            });
        }
        None
    }

    /// Match a Crossterm `KeyEvent` against this binding (accepting terminal `SHIFT` variance
    /// on shifted ASCII/punctuation characters and control-byte aliases for `ctrl+]`/`ctrl+[`).
    pub fn matches(&self, key: KeyEvent) -> bool {
        if self.modifiers.contains(KeyModifiers::CONTROL) {
            if !key.modifiers.contains(KeyModifiers::CONTROL) {
                return false;
            }
            return match (self.code, key.code) {
                (KeyCode::Char(exp), KeyCode::Char(got)) => {
                    got.eq_ignore_ascii_case(&exp)
                        || (exp == ']' && got == '\x1d')
                        || (exp == '[' && got == '\x1b')
                }
                (a, b) => a == b,
            };
        }
        if self.modifiers.contains(KeyModifiers::ALT) {
            if !key.modifiers.contains(KeyModifiers::ALT) {
                return false;
            }
            return match (self.code, key.code) {
                (KeyCode::Char(exp), KeyCode::Char(got)) => got.eq_ignore_ascii_case(&exp),
                (a, b) => a == b,
            };
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            || key.modifiers.contains(KeyModifiers::ALT)
        {
            return false;
        }
        self.code == key.code
    }

    /// Canonical dedup key for conflict detection.
    fn conflict_key(&self) -> (KeyCode, KeyModifiers) {
        let norm_code = if self.modifiers.contains(KeyModifiers::CONTROL)
            || self.modifiers.contains(KeyModifiers::ALT)
        {
            match self.code {
                KeyCode::Char(c) => KeyCode::Char(c.to_ascii_lowercase()),
                other => other,
            }
        } else {
            self.code
        };
        (norm_code, self.modifiers)
    }
}

fn parse_named_or_single_char_for_mod(rest: &str) -> Option<KeyCode> {
    match rest {
        "enter" | "return" => Some(KeyCode::Enter),
        "esc" | "escape" => Some(KeyCode::Esc),
        "tab" => Some(KeyCode::Tab),
        "space" => Some(KeyCode::Char(' ')),
        _ => {
            let mut chars = rest.chars();
            if let (Some(ch), None) = (chars.next(), chars.next())
                && !ch.is_control()
            {
                Some(KeyCode::Char(ch.to_ascii_lowercase()))
            } else {
                None
            }
        }
    }
}

/// Active resolved TUI keymap plus any non-blocking config validation warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    pub terminal_prefix: PrefixKey,
    pub toggle_sidebar: KeyBinding,
    pub spawn_seat: KeyBinding,
    pub new_task: KeyBinding,
    pub focus_terminal: KeyBinding,
    pub exit_terminal: KeyBinding,
    pub cycle_theme: KeyBinding,
    pub open_diff: KeyBinding,
    pub open_help: KeyBinding,
    pub toggle_logs: KeyBinding,
    pub command_palette: KeyBinding,
    pub tab_1: KeyBinding,
    pub tab_2: KeyBinding,
    pub tab_3: KeyBinding,
    pub tab_4: KeyBinding,
    pub warnings: Vec<String>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            terminal_prefix: PrefixKey::default(),
            toggle_sidebar: KeyBinding::parse("b").unwrap(),
            spawn_seat: KeyBinding::parse("n").unwrap(),
            new_task: KeyBinding::parse("N").unwrap(),
            focus_terminal: KeyBinding::parse("enter").unwrap(),
            exit_terminal: KeyBinding::parse("esc").unwrap(),
            cycle_theme: KeyBinding::parse("T").unwrap(),
            open_diff: KeyBinding::parse("d").unwrap(),
            open_help: KeyBinding::parse("?").unwrap(),
            toggle_logs: KeyBinding::parse("l").unwrap(),
            command_palette: KeyBinding::parse("ctrl+p").unwrap(),
            tab_1: KeyBinding::parse("1").unwrap(),
            tab_2: KeyBinding::parse("2").unwrap(),
            tab_3: KeyBinding::parse("3").unwrap(),
            tab_4: KeyBinding::parse("4").unwrap(),
            warnings: Vec::new(),
        }
    }
}

impl Keymap {
    /// Resolve keybindings from `TuiKeybindingsV5`, falling back cleanly to defaults on invalid
    /// key specs or same-scope conflicts and recording human-readable warnings.
    pub fn from_settings(cfg: &TuiKeybindingsV5) -> Self {
        let defaults = Self::default();
        let mut warnings = Vec::new();

        // 1. Resolve `terminal_prefix`
        let mut prefix_is_override = false;
        let terminal_prefix = if let Some(raw) = cfg.terminal_prefix.as_deref() {
            if let Some(parsed) = PrefixKey::parse_strict(raw) {
                prefix_is_override = true;
                parsed
            } else {
                warnings.push(format!(
                    "tui.keybindings.terminal_prefix='{raw}' invalid; using default '{}'",
                    defaults.terminal_prefix.label
                ));
                defaults.terminal_prefix.clone()
            }
        } else {
            defaults.terminal_prefix.clone()
        };

        // Helper to parse optional override with fallback warning.
        let mut parse_override =
            |name: &str, raw: Option<&str>, def: &KeyBinding| -> (KeyBinding, bool) {
                let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
                    return (def.clone(), false);
                };
                if let Some(kb) = KeyBinding::parse(raw) {
                    (kb, true)
                } else {
                    warnings.push(format!(
                        "tui.keybindings.{name}='{raw}' invalid; using default '{}'",
                        def.label
                    ));
                    (def.clone(), false)
                }
            };

        let (toggle_sidebar, toggle_sidebar_ov) = parse_override(
            "toggle_sidebar",
            cfg.toggle_sidebar.as_deref(),
            &defaults.toggle_sidebar,
        );
        let (spawn_seat, spawn_seat_ov) = parse_override(
            "spawn_seat",
            cfg.spawn_seat.as_deref(),
            &defaults.spawn_seat,
        );
        let (new_task, new_task_ov) =
            parse_override("new_task", cfg.new_task.as_deref(), &defaults.new_task);
        let (focus_terminal, focus_terminal_ov) = parse_override(
            "focus_terminal",
            cfg.focus_terminal.as_deref(),
            &defaults.focus_terminal,
        );
        let (exit_terminal, exit_terminal_ov) = parse_override(
            "exit_terminal",
            cfg.exit_terminal.as_deref(),
            &defaults.exit_terminal,
        );
        let (cycle_theme, cycle_theme_ov) = parse_override(
            "cycle_theme",
            cfg.cycle_theme.as_deref(),
            &defaults.cycle_theme,
        );
        let (open_diff, open_diff_ov) =
            parse_override("open_diff", cfg.open_diff.as_deref(), &defaults.open_diff);
        let (open_help, open_help_ov) =
            parse_override("open_help", cfg.open_help.as_deref(), &defaults.open_help);
        let (toggle_logs, toggle_logs_ov) = parse_override(
            "toggle_logs",
            cfg.toggle_logs.as_deref(),
            &defaults.toggle_logs,
        );
        let (command_palette, command_palette_ov) = parse_override(
            "command_palette",
            cfg.command_palette.as_deref(),
            &defaults.command_palette,
        );
        let (tab_1, tab_1_ov) = parse_override("tab_1", cfg.tab_1.as_deref(), &defaults.tab_1);
        let (tab_2, tab_2_ov) = parse_override("tab_2", cfg.tab_2.as_deref(), &defaults.tab_2);
        let (tab_3, tab_3_ov) = parse_override("tab_3", cfg.tab_3.as_deref(), &defaults.tab_3);
        let (tab_4, tab_4_ov) = parse_override("tab_4", cfg.tab_4.as_deref(), &defaults.tab_4);

        let mut km = Self {
            terminal_prefix,
            toggle_sidebar,
            spawn_seat,
            new_task,
            focus_terminal,
            exit_terminal,
            cycle_theme,
            open_diff,
            open_help,
            toggle_logs,
            command_palette,
            tab_1,
            tab_2,
            tab_3,
            tab_4,
            warnings: Vec::new(),
        };

        let mut is_override = [
            tab_1_ov,
            tab_2_ov,
            tab_3_ov,
            tab_4_ov,
            toggle_sidebar_ov,
            cycle_theme_ov,
            open_help_ov,
            toggle_logs_ov,
            command_palette_ov,
            spawn_seat_ov,
            new_task_ov,
            focus_terminal_ov,
            open_diff_ov,
            exit_terminal_ov,
        ];
        const NAMES: [&str; 14] = [
            "tab_1",
            "tab_2",
            "tab_3",
            "tab_4",
            "toggle_sidebar",
            "cycle_theme",
            "open_help",
            "toggle_logs",
            "command_palette",
            "spawn_seat",
            "new_task",
            "focus_terminal",
            "open_diff",
            "exit_terminal",
        ];

        fn get_binding(km: &Keymap, idx: usize) -> &KeyBinding {
            match idx {
                0 => &km.tab_1,
                1 => &km.tab_2,
                2 => &km.tab_3,
                3 => &km.tab_4,
                4 => &km.toggle_sidebar,
                5 => &km.cycle_theme,
                6 => &km.open_help,
                7 => &km.toggle_logs,
                8 => &km.command_palette,
                9 => &km.spawn_seat,
                10 => &km.new_task,
                11 => &km.focus_terminal,
                12 => &km.open_diff,
                _ => &km.exit_terminal,
            }
        }
        fn reset_binding(km: &mut Keymap, defaults: &Keymap, idx: usize) {
            match idx {
                0 => km.tab_1 = defaults.tab_1.clone(),
                1 => km.tab_2 = defaults.tab_2.clone(),
                2 => km.tab_3 = defaults.tab_3.clone(),
                3 => km.tab_4 = defaults.tab_4.clone(),
                4 => km.toggle_sidebar = defaults.toggle_sidebar.clone(),
                5 => km.cycle_theme = defaults.cycle_theme.clone(),
                6 => km.open_help = defaults.open_help.clone(),
                7 => km.toggle_logs = defaults.toggle_logs.clone(),
                8 => km.command_palette = defaults.command_palette.clone(),
                9 => km.spawn_seat = defaults.spawn_seat.clone(),
                10 => km.new_task = defaults.new_task.clone(),
                11 => km.focus_terminal = defaults.focus_terminal.clone(),
                12 => km.open_diff = defaults.open_diff.clone(),
                _ => km.exit_terminal = defaults.exit_terminal.clone(),
            }
        }

        let copy_ck = (KeyCode::Char('['), KeyModifiers::NONE);

        // Fixed-point validation across all 4 conflict scopes:
        // - Global nav: terminal_prefix + tab_1..4 + toggle_sidebar + cycle_theme + open_help + toggle_logs + command_palette
        // - Agents nav: Global nav + spawn_seat + new_task + focus_terminal
        // - Files nav:  Global nav + open_diff
        // - Prefix chord: terminal_prefix (literal send) + `[` (copy_scrollback) + exit_terminal + toggle_sidebar + tab_1..4
        const SCOPE_INDICES: [&[usize]; 4] = [
            &[0, 1, 2, 3, 4, 5, 6, 7, 8],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 12],
            &[13, 4, 0, 1, 2, 3],
        ];

        for _ in 0..32 {
            let mut changed = false;
            let prefix_ck = KeyBinding {
                code: km.terminal_prefix.code,
                modifiers: km.terminal_prefix.modifiers,
                label: km.terminal_prefix.label.clone(),
            }
            .conflict_key();

            for (scope_i, indices) in SCOPE_INDICES.iter().enumerate() {
                let check_copy = scope_i == 3;
                for &idx in indices.iter() {
                    let ck = get_binding(&km, idx).conflict_key();
                    if ck == prefix_ck {
                        if is_override[idx] {
                            let cur_lbl = get_binding(&km, idx).label.clone();
                            let def_lbl = get_binding(&defaults, idx).label.clone();
                            warnings.push(format!(
                                "tui.keybindings.{}='{}' conflicts with terminal_prefix; using default '{}'",
                                NAMES[idx], cur_lbl, def_lbl
                            ));
                            reset_binding(&mut km, &defaults, idx);
                            is_override[idx] = false;
                            changed = true;
                            break;
                        } else if prefix_is_override {
                            warnings.push(format!(
                                "tui.keybindings.terminal_prefix='{}' conflicts with {}; using default '{}'",
                                km.terminal_prefix.label, NAMES[idx], defaults.terminal_prefix.label
                            ));
                            km.terminal_prefix = defaults.terminal_prefix.clone();
                            prefix_is_override = false;
                            changed = true;
                            break;
                        }
                    }
                    if check_copy && ck == copy_ck && is_override[idx] {
                        let cur_lbl = get_binding(&km, idx).label.clone();
                        let def_lbl = get_binding(&defaults, idx).label.clone();
                        warnings.push(format!(
                            "tui.keybindings.{}='{}' conflicts with copy_scrollback; using default '{}'",
                            NAMES[idx], cur_lbl, def_lbl
                        ));
                        reset_binding(&mut km, &defaults, idx);
                        is_override[idx] = false;
                        changed = true;
                        break;
                    }
                }
                if changed {
                    break;
                }

                let mut seen: HashMap<(KeyCode, KeyModifiers), usize> = HashMap::new();
                for &idx in indices.iter() {
                    let ck = get_binding(&km, idx).conflict_key();
                    if let Some(&prev_idx) = seen.get(&ck) {
                        let revert_idx = match (is_override[prev_idx], is_override[idx]) {
                            (true, false) => prev_idx,
                            (false, true) => idx,
                            (true, true) => idx,
                            (false, false) => idx,
                        };
                        let other_idx = if revert_idx == idx { prev_idx } else { idx };
                        if is_override[revert_idx] {
                            let cur_lbl = get_binding(&km, revert_idx).label.clone();
                            let def_lbl = get_binding(&defaults, revert_idx).label.clone();
                            warnings.push(format!(
                                "tui.keybindings.{}='{}' conflicts with {}; using default '{}'",
                                NAMES[revert_idx], cur_lbl, NAMES[other_idx], def_lbl
                            ));
                            reset_binding(&mut km, &defaults, revert_idx);
                            is_override[revert_idx] = false;
                            changed = true;
                            break;
                        }
                    } else {
                        seen.insert(ck, idx);
                    }
                }
                if changed {
                    break;
                }
            }
            if !changed {
                break;
            }
        }

        km.warnings = warnings;
        km
    }

    /// Return the tab index (`ViewMode`) if `key` matches `tab_1..4`.
    pub fn tab_match(&self, key: KeyEvent) -> Option<crate::app::ViewMode> {
        if self.tab_1.matches(key) {
            Some(crate::app::ViewMode::Board)
        } else if self.tab_2.matches(key) {
            Some(crate::app::ViewMode::Live)
        } else if self.tab_3.matches(key) {
            Some(crate::app::ViewMode::Files)
        } else if self.tab_4.matches(key) {
            Some(crate::app::ViewMode::Diff)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_parses_overrides_and_reports_invalid_or_conflicting_keys() {
        let cfg = TuiKeybindingsV5 {
            terminal_prefix: Some("ctrl+g".to_string()),
            toggle_sidebar: Some("g".to_string()),
            spawn_seat: Some("s".to_string()),
            new_task: Some("N".to_string()),
            focus_terminal: Some("f2".to_string()),
            exit_terminal: Some("q".to_string()),
            cycle_theme: Some("T".to_string()),
            open_diff: Some("d".to_string()),
            open_help: Some("f1".to_string()),
            toggle_logs: Some("L".to_string()),
            command_palette: Some("ctrl+k".to_string()),
            tab_1: Some("1".to_string()),
            tab_2: Some("2".to_string()),
            tab_3: Some("3".to_string()),
            tab_4: Some("4".to_string()),
        };
        let km = Keymap::from_settings(&cfg);
        assert!(
            km.warnings.is_empty(),
            "unexpected warnings: {:?}",
            km.warnings
        );
        assert_eq!(km.terminal_prefix.label, "ctrl+g");
        assert_eq!(km.toggle_sidebar.label, "g");
        assert_eq!(km.command_palette.label, "ctrl+k");
        assert_eq!(km.open_help.label, "F1");

        // Invalid spec & same-scope conflict must fall back to defaults with warnings.
        let bad = TuiKeybindingsV5 {
            terminal_prefix: Some("not-a-prefix".to_string()),
            toggle_sidebar: Some("1".to_string()), // conflicts with tab_1
            open_help: Some("hyper+mega".to_string()), // invalid
            exit_terminal: Some("[".to_string()),  // conflicts with copy_scrollback
            ..TuiKeybindingsV5::default()
        };
        let km_bad = Keymap::from_settings(&bad);
        assert_eq!(km_bad.terminal_prefix.label, "ctrl+]");
        assert_eq!(km_bad.toggle_sidebar.label, "b");
        assert_eq!(km_bad.open_help.label, "?");
        assert_eq!(km_bad.exit_terminal.label, "Esc");
        assert_eq!(km_bad.warnings.len(), 4, "warnings: {:?}", km_bad.warnings);

        // Stealing a later action's default (`tab_1="2"` while `tab_2` is default `"2"`) must
        // revert the colliding override so the final map never contains duplicate keys.
        let steal = TuiKeybindingsV5 {
            tab_1: Some("2".to_string()),
            ..TuiKeybindingsV5::default()
        };
        let km_steal = Keymap::from_settings(&steal);
        assert_eq!(km_steal.tab_1.label, "1");
        assert_eq!(km_steal.tab_2.label, "2");
        assert_eq!(km_steal.warnings.len(), 1, "{:?}", km_steal.warnings);

        // A clean swap (`tab_1="2"`, `tab_2="1"`) has no collision and succeeds cleanly.
        let swap = TuiKeybindingsV5 {
            tab_1: Some("2".to_string()),
            tab_2: Some("1".to_string()),
            ..TuiKeybindingsV5::default()
        };
        let km_swap = Keymap::from_settings(&swap);
        assert!(km_swap.warnings.is_empty(), "{:?}", km_swap.warnings);
        assert_eq!(km_swap.tab_1.label, "2");
        assert_eq!(km_swap.tab_2.label, "1");

        // Prefix chord conflicts: `exit_terminal=ctrl+]` (literal prefix), `exit_terminal=1`
        // (tab_1 in chord), `toggle_sidebar=[` (copy_scrollback), and `terminal_prefix=ctrl+p`
        // (default command_palette) must all be rejected cleanly.
        let prefix_conflicts = TuiKeybindingsV5 {
            terminal_prefix: Some("ctrl+p".to_string()),
            exit_terminal: Some("ctrl+]".to_string()),
            toggle_sidebar: Some("[".to_string()),
            ..TuiKeybindingsV5::default()
        };
        let km_pc = Keymap::from_settings(&prefix_conflicts);
        assert_eq!(km_pc.terminal_prefix.label, "ctrl+]");
        assert_eq!(km_pc.exit_terminal.label, "Esc");
        assert_eq!(km_pc.toggle_sidebar.label, "b");
        assert_eq!(km_pc.warnings.len(), 3, "{:?}", km_pc.warnings);

        let exit_tab_conflict = TuiKeybindingsV5 {
            exit_terminal: Some("1".to_string()),
            ..TuiKeybindingsV5::default()
        };
        let km_et = Keymap::from_settings(&exit_tab_conflict);
        assert_eq!(km_et.exit_terminal.label, "Esc");
        assert_eq!(km_et.warnings.len(), 1, "{:?}", km_et.warnings);
    }
}
