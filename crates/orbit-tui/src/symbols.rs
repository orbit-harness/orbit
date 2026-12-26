//! Centralized Unicode & ASCII symbol and border sets for `orbit-tui`.
//!
//! Ensures every status glyph, tree marker, separator, panel border, tab underline,
//! focus stripe, and Markdown table border downgrades cleanly when `--ascii`,
//! `ORBIT_ASCII=1`, or a non-UTF-8 terminal environment is detected.

use ratatui::symbols::border;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableBorderSet {
    pub tl: &'static str,
    pub tm: &'static str,
    pub tr: &'static str,
    pub ml: &'static str,
    pub mm: &'static str,
    pub mr: &'static str,
    pub bl: &'static str,
    pub bm: &'static str,
    pub br: &'static str,
    pub h: &'static str,
    pub v: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolSet {
    pub ascii: bool,
    pub running: &'static str,
    pub idle: &'static str,
    pub done: &'static str,
    pub blocked: &'static str,
    pub error: &'static str,
    pub arrow: &'static str,
    pub separator: &'static str,
    pub bullet: &'static str,
    pub fold_open: &'static str,
    pub fold_closed: &'static str,
    pub cursor: &'static str,
    pub dot_on: &'static str,
    pub dot_off: &'static str,
    pub h_rule: &'static str,
    pub tab_underline: &'static str,
    pub focus_bar: &'static str,
    pub diff_filler: &'static str,
    pub quote_bar: &'static str,
    pub ellipsis: &'static str,
    pub close: &'static str,
    pub border_set: border::Set<'static>,
    pub table: TableBorderSet,
}

pub const ASCII_BORDER_SET: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

impl SymbolSet {
    pub const fn unicode() -> Self {
        Self {
            ascii: false,
            running: "●",
            idle: "●",
            done: "✓",
            blocked: "⚠",
            error: "✗",
            arrow: "→",
            separator: "│",
            bullet: "•",
            fold_open: "▾",
            fold_closed: "▸",
            cursor: "▸",
            dot_on: "●",
            dot_off: "○",
            h_rule: "─",
            tab_underline: "━",
            focus_bar: "▎",
            diff_filler: "╱",
            quote_bar: "▎",
            ellipsis: "…",
            close: "×",
            border_set: border::PLAIN,
            table: TableBorderSet {
                tl: "┌",
                tm: "┬",
                tr: "┐",
                ml: "├",
                mm: "┼",
                mr: "┤",
                bl: "└",
                bm: "┴",
                br: "┘",
                h: "─",
                v: "│",
            },
        }
    }

    pub const fn ascii() -> Self {
        Self {
            ascii: true,
            running: ">",
            idle: "*",
            done: "v",
            blocked: "!",
            error: "x",
            arrow: "->",
            separator: "|",
            bullet: "*",
            fold_open: "v",
            fold_closed: ">",
            cursor: ">",
            dot_on: "*",
            dot_off: "o",
            h_rule: "-",
            tab_underline: "-",
            focus_bar: "|",
            diff_filler: " ",
            quote_bar: "|",
            ellipsis: "...",
            close: "x",
            border_set: ASCII_BORDER_SET,
            table: TableBorderSet {
                tl: "+",
                tm: "+",
                tr: "+",
                ml: "+",
                mm: "+",
                mr: "+",
                bl: "+",
                bm: "+",
                br: "+",
                h: "-",
                v: "|",
            },
        }
    }

    pub const fn for_ascii(ascii: bool) -> Self {
        if ascii {
            Self::ascii()
        } else {
            Self::unicode()
        }
    }

    /// Centralized status -> glyph mapping for tasks, slices, and live role seats.
    pub fn state_icon(&self, state: &str) -> &'static str {
        match state.trim().to_ascii_lowercase().as_str() {
            "running" | "working" => self.running,
            "ready" | "idle" | "live" => self.idle,
            "queued" | "review" => self.arrow,
            "done" | "ok" | "succeeded" => self.done,
            "blocked" | "warning" | "unverif" | "unverifiable" => self.blocked,
            "error" | "failed" | "exited" | "cancelled" | "archived" => self.error,
            "unbound" => self.dot_off,
            _ => self.dot_off,
        }
    }

    /// Subtle 4-frame orbital working spinner (`◐ ◓ ◑ ◒` in Unicode, `| / - \` in ASCII).
    pub fn working_spinner(&self, frame: u64) -> &'static str {
        const UNICODE_FRAMES: [&str; 4] = ["◐", "◓", "◑", "◒"];
        const ASCII_FRAMES: [&str; 4] = ["|", "/", "-", "\\"];
        let idx = (frame % 4) as usize;
        if self.ascii {
            ASCII_FRAMES[idx]
        } else {
            UNICODE_FRAMES[idx]
        }
    }
}

/// Determine whether ASCII mode should be enabled from CLI `--ascii`, `ORBIT_ASCII=1`,
/// or a non-UTF-8 terminal environment (`TERM=dumb`, non-UTF-8 `LC_ALL`/`LC_CTYPE`/`LANG`).
pub fn detect_ascii_mode(cli_ascii: bool) -> bool {
    let orbit_ascii = std::env::var("ORBIT_ASCII").ok();
    let term = std::env::var("TERM").ok();
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_ctype = std::env::var("LC_CTYPE").ok();
    let lang = std::env::var("LANG").ok();
    should_use_ascii(
        cli_ascii,
        orbit_ascii.as_deref(),
        term.as_deref(),
        lc_all.as_deref(),
        lc_ctype.as_deref(),
        lang.as_deref(),
    )
}

pub fn should_use_ascii(
    cli_ascii: bool,
    orbit_ascii: Option<&str>,
    term: Option<&str>,
    lc_all: Option<&str>,
    lc_ctype: Option<&str>,
    lang: Option<&str>,
) -> bool {
    if cli_ascii {
        return true;
    }
    if let Some(v) = orbit_ascii {
        let low = v.trim().to_ascii_lowercase();
        if matches!(low.as_str(), "1" | "true" | "yes" | "on") {
            return true;
        }
    }
    if term.is_some_and(|t| t.trim().eq_ignore_ascii_case("dumb")) {
        return true;
    }
    let effective_locale = lc_all
        .filter(|s| !s.trim().is_empty())
        .or_else(|| lc_ctype.filter(|s| !s.trim().is_empty()))
        .or_else(|| lang.filter(|s| !s.trim().is_empty()));
    if let Some(loc) = effective_locale {
        let upper = loc.to_ascii_uppercase();
        if !upper.contains("UTF-8") && !upper.contains("UTF8") {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_detection_honors_flag_env_and_non_utf8_locale() {
        assert!(should_use_ascii(
            true,
            None,
            None,
            None,
            None,
            Some("en_US.UTF-8")
        ));
        assert!(should_use_ascii(
            false,
            Some("1"),
            None,
            None,
            None,
            Some("en_US.UTF-8")
        ));
        assert!(should_use_ascii(
            false,
            None,
            Some("dumb"),
            None,
            None,
            Some("en_US.UTF-8")
        ));
        assert!(should_use_ascii(
            false,
            None,
            Some("xterm-256color"),
            Some("C"),
            None,
            None
        ));
        assert!(should_use_ascii(
            false,
            None,
            Some("xterm-256color"),
            None,
            None,
            Some("POSIX")
        ));
        assert!(!should_use_ascii(
            false,
            None,
            Some("xterm-256color"),
            None,
            None,
            Some("en_US.UTF-8")
        ));
        assert!(!should_use_ascii(
            false,
            None,
            Some("xterm-256color"),
            None,
            None,
            None
        ));
    }

    #[test]
    fn ascii_symbol_set_contains_only_ascii_bytes() {
        let s = SymbolSet::ascii();
        for tok in [
            s.running,
            s.idle,
            s.done,
            s.blocked,
            s.error,
            s.arrow,
            s.separator,
            s.bullet,
            s.fold_open,
            s.fold_closed,
            s.cursor,
            s.h_rule,
            s.tab_underline,
            s.focus_bar,
            s.diff_filler,
            s.quote_bar,
            s.ellipsis,
            s.close,
            s.border_set.top_left,
            s.border_set.horizontal_top,
            s.border_set.vertical_left,
            s.table.tl,
            s.table.h,
            s.table.v,
        ] {
            assert!(
                tok.is_ascii(),
                "non-ASCII token in ASCII SymbolSet: {tok:?}"
            );
        }
        for frame in 0..4 {
            assert!(s.working_spinner(frame).is_ascii());
        }
    }
}
