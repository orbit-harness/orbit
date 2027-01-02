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
        let terminal_prefix = if let Some(raw) = cfg.terminal_prefix.as_deref() {
            if let Some(parsed) = PrefixKey::parse_strict(raw) {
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
        let mut parse_override = |name: &str, raw: Option<&str>, def: &KeyBinding| -> KeyBinding {
            let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
                return def.clone();
            };
            if let Some(kb) = KeyBinding::parse(raw) {
                kb
            } else {
                warnings.push(format!(
                    "tui.keybindings.{name}='{raw}' invalid; using default '{}'",
                    def.label
                ));
                def.clone()
            }
        };

        let mut km = Self {
            terminal_prefix,
            toggle_sidebar: parse_override(
                "toggle_sidebar",
                cfg.toggle_sidebar.as_deref(),
                &defaults.toggle_sidebar,
            ),
            spawn_seat: parse_override(
                "spawn_seat",
                cfg.spawn_seat.as_deref(),
                &defaults.spawn_seat,
            ),
            new_task: parse_override("new_task", cfg.new_task.as_deref(), &defaults.new_task),
            focus_terminal: parse_override(
                "focus_terminal",
                cfg.focus_terminal.as_deref(),
                &defaults.focus_terminal,
            ),
            exit_terminal: parse_override(
                "exit_terminal",
                cfg.exit_terminal.as_deref(),
                &defaults.exit_terminal,
            ),
            cycle_theme: parse_override(
                "cycle_theme",
                cfg.cycle_theme.as_deref(),
                &defaults.cycle_theme,
            ),
            open_diff: parse_override("open_diff", cfg.open_diff.as_deref(), &defaults.open_diff),
            open_help: parse_override("open_help", cfg.open_help.as_deref(), &defaults.open_help),
            toggle_logs: parse_override(
                "toggle_logs",
                cfg.toggle_logs.as_deref(),
                &defaults.toggle_logs,
            ),
            command_palette: parse_override(
                "command_palette",
                cfg.command_palette.as_deref(),
                &defaults.command_palette,
            ),
            tab_1: parse_override("tab_1", cfg.tab_1.as_deref(), &defaults.tab_1),
            tab_2: parse_override("tab_2", cfg.tab_2.as_deref(), &defaults.tab_2),
            tab_3: parse_override("tab_3", cfg.tab_3.as_deref(), &defaults.tab_3),
            tab_4: parse_override("tab_4", cfg.tab_4.as_deref(), &defaults.tab_4),
            warnings: Vec::new(),
        };

        // 2. Validate same-scope conflicts in Global Navigation scope.
        let mut global_seen: HashMap<(KeyCode, KeyModifiers), &'static str> = HashMap::new();
        // Reserve `terminal_prefix` so global chrome bindings never swallow the terminal escape prefix.
        let prefix_kb = KeyBinding {
            code: km.terminal_prefix.code,
            modifiers: km.terminal_prefix.modifiers,
            label: km.terminal_prefix.label.clone(),
        };
        global_seen.insert(prefix_kb.conflict_key(), "terminal_prefix");

        macro_rules! check_scope {
            ($map:expr, $field:ident, $name:literal) => {{
                let ck = km.$field.conflict_key();
                if let Some(other) = $map.get(&ck) {
                    warnings.push(format!(
                        "tui.keybindings.{}='{}' conflicts with {}; using default '{}'",
                        $name, km.$field.label, other, defaults.$field.label
                    ));
                    km.$field = defaults.$field.clone();
                }
                $map.insert(km.$field.conflict_key(), $name);
            }};
        }

        check_scope!(global_seen, tab_1, "tab_1");
        check_scope!(global_seen, tab_2, "tab_2");
        check_scope!(global_seen, tab_3, "tab_3");
        check_scope!(global_seen, tab_4, "tab_4");
        check_scope!(global_seen, toggle_sidebar, "toggle_sidebar");
        check_scope!(global_seen, cycle_theme, "cycle_theme");
        check_scope!(global_seen, open_help, "open_help");
        check_scope!(global_seen, toggle_logs, "toggle_logs");
        check_scope!(global_seen, command_palette, "command_palette");

        // 3. Validate Agents Navigation scope against global navigation + peers.
        let mut agents_seen = global_seen.clone();
        check_scope!(agents_seen, spawn_seat, "spawn_seat");
        check_scope!(agents_seen, new_task, "new_task");
        check_scope!(agents_seen, focus_terminal, "focus_terminal");

        // 4. Validate Files Navigation scope against global navigation.
        let mut files_seen = global_seen.clone();
        check_scope!(files_seen, open_diff, "open_diff");

        // 5. Validate Prefix chord scope (`exit_terminal` vs `toggle_sidebar` vs `[` copy).
        let mut prefix_seen: HashMap<(KeyCode, KeyModifiers), &'static str> = HashMap::new();
        prefix_seen.insert((KeyCode::Char('['), KeyModifiers::NONE), "copy_scrollback");
        prefix_seen.insert(km.toggle_sidebar.conflict_key(), "toggle_sidebar");
        if let Some(other) = prefix_seen.get(&km.exit_terminal.conflict_key()) {
            warnings.push(format!(
                "tui.keybindings.exit_terminal='{}' conflicts with {}; using default '{}'",
                km.exit_terminal.label, other, defaults.exit_terminal.label
            ));
            km.exit_terminal = defaults.exit_terminal.clone();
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
    }
}
