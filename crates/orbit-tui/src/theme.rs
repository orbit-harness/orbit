//! Centralized semantic color themes for `orbit-tui`.
//!
//! All widgets must source colors exclusively from [`Theme`]. Hardcoded `Color::*`
//! literals outside `theme.rs` and `highlight.rs` are prohibited and verified by
//! static source audit tests.

use std::fs;
use std::path::{Path, PathBuf};

use orbit_core::v5::schema::LivenessState;
use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeKind {
    #[default]
    Dark,
    Light,
    Terminal,
}

impl ThemeKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" | "night" | "slate" => Some(Self::Dark),
            "light" | "day" => Some(Self::Light),
            "terminal" | "native" | "transparent" | "auto" => Some(Self::Terminal),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Terminal => "terminal",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Terminal,
            Self::Terminal => Self::Dark,
        }
    }
}

/// Semantic palette for all Orbit TUI panes, badges, diffs, markdown, and modals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub kind: ThemeKind,
    // Core required palette fields
    pub bg: Color,
    pub fg: Color,
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub muted: Color,
    pub border: Color,
    pub selected_bg: Color,
    // Extended surface & semantic roles derived for crisp contrast
    pub selected_fg: Color,
    pub bar_bg: Color,
    pub bar_fg: Color,
    pub surface_bg: Color,
    pub accent_fg: Color,
    pub info: Color,
    pub badge_protected: Color,
    pub heading_h1: Color,
    pub heading_h2: Color,
    pub heading_h3: Color,
    pub code_fg: Color,
    pub code_bg: Color,
    pub diff_add_fg: Color,
    pub diff_add_bg: Color,
    pub diff_del_fg: Color,
    pub diff_del_bg: Color,
    pub visual_bg: Color,
    pub visual_fg: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    /// Sleek low-glare slate dark palette (default).
    pub const fn dark() -> Self {
        Self {
            kind: ThemeKind::Dark,
            bg: Color::Rgb(18, 20, 26),
            fg: Color::Rgb(226, 232, 240),
            accent: Color::Rgb(86, 182, 246),
            success: Color::Rgb(115, 218, 149),
            warning: Color::Rgb(240, 198, 116),
            error: Color::Rgb(247, 118, 142),
            muted: Color::Rgb(120, 130, 150),
            border: Color::Rgb(58, 66, 84),
            selected_bg: Color::Rgb(42, 56, 82),
            selected_fg: Color::Rgb(248, 250, 252),
            bar_bg: Color::Rgb(26, 30, 40),
            bar_fg: Color::Rgb(203, 213, 225),
            surface_bg: Color::Rgb(24, 28, 36),
            accent_fg: Color::Rgb(14, 18, 24),
            info: Color::Rgb(125, 207, 255),
            badge_protected: Color::Rgb(187, 154, 247),
            heading_h1: Color::Rgb(125, 207, 255),
            heading_h2: Color::Rgb(240, 198, 116),
            heading_h3: Color::Rgb(115, 218, 149),
            code_fg: Color::Rgb(192, 165, 250),
            code_bg: Color::Rgb(30, 35, 46),
            diff_add_fg: Color::Rgb(134, 239, 172),
            diff_add_bg: Color::Rgb(22, 66, 40),
            diff_del_fg: Color::Rgb(253, 164, 175),
            diff_del_bg: Color::Rgb(86, 28, 38),
            visual_bg: Color::Rgb(62, 58, 32),
            visual_fg: Color::Rgb(254, 240, 138),
        }
    }

    /// Clean high-contrast light palette for bright terminals.
    pub const fn light() -> Self {
        Self {
            kind: ThemeKind::Light,
            bg: Color::Rgb(248, 250, 252),
            fg: Color::Rgb(24, 30, 41),
            accent: Color::Rgb(14, 116, 194),
            success: Color::Rgb(21, 128, 61),
            warning: Color::Rgb(180, 83, 9),
            error: Color::Rgb(190, 18, 60),
            muted: Color::Rgb(100, 116, 139),
            border: Color::Rgb(203, 213, 225),
            selected_bg: Color::Rgb(219, 234, 254),
            selected_fg: Color::Rgb(15, 23, 42),
            bar_bg: Color::Rgb(226, 232, 240),
            bar_fg: Color::Rgb(30, 41, 59),
            surface_bg: Color::Rgb(241, 245, 249),
            accent_fg: Color::Rgb(255, 255, 255),
            info: Color::Rgb(2, 132, 199),
            badge_protected: Color::Rgb(126, 34, 206),
            heading_h1: Color::Rgb(14, 116, 194),
            heading_h2: Color::Rgb(180, 83, 9),
            heading_h3: Color::Rgb(21, 128, 61),
            code_fg: Color::Rgb(126, 34, 206),
            code_bg: Color::Rgb(236, 241, 248),
            diff_add_fg: Color::Rgb(22, 101, 52),
            diff_add_bg: Color::Rgb(187, 247, 208),
            diff_del_fg: Color::Rgb(159, 18, 57),
            diff_del_bg: Color::Rgb(254, 205, 211),
            visual_bg: Color::Rgb(254, 243, 199),
            visual_fg: Color::Rgb(120, 53, 15),
        }
    }

    /// Terminal-native palette using `Color::Reset` + named ANSI colors so
    /// transparent or custom-themed terminals show through cleanly.
    pub const fn terminal() -> Self {
        Self {
            kind: ThemeKind::Terminal,
            bg: Color::Reset,
            fg: Color::Reset,
            accent: Color::Cyan,
            success: Color::Green,
            warning: Color::Yellow,
            error: Color::Red,
            muted: Color::DarkGray,
            border: Color::DarkGray,
            selected_bg: Color::Blue,
            selected_fg: Color::White,
            bar_bg: Color::Black,
            bar_fg: Color::Gray,
            surface_bg: Color::Reset,
            accent_fg: Color::Black,
            info: Color::Cyan,
            badge_protected: Color::Magenta,
            heading_h1: Color::Cyan,
            heading_h2: Color::Yellow,
            heading_h3: Color::Green,
            code_fg: Color::Magenta,
            code_bg: Color::Reset,
            diff_add_fg: Color::Green,
            diff_add_bg: Color::DarkGray,
            diff_del_fg: Color::Red,
            diff_del_bg: Color::DarkGray,
            visual_bg: Color::Yellow,
            visual_fg: Color::Black,
        }
    }

    pub const fn from_kind(kind: ThemeKind) -> Self {
        match kind {
            ThemeKind::Dark => Self::dark(),
            ThemeKind::Light => Self::light(),
            ThemeKind::Terminal => Self::terminal(),
        }
    }

    pub fn base_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.bg)
    }

    pub fn surface_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_bg)
    }

    pub fn bar_style(&self) -> Style {
        Style::default().fg(self.bar_fg).bg(self.bar_bg)
    }

    pub fn pane_border_style(&self, focused: bool) -> Style {
        if focused {
            Style::default().fg(self.accent)
        } else {
            Style::default().fg(self.border)
        }
    }

    pub fn pane_title_style(&self, focused: bool) -> Style {
        if focused {
            Style::default()
                .fg(self.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.muted)
        }
    }

    pub fn selected_row_style(&self) -> Style {
        Style::default()
            .fg(self.selected_fg)
            .bg(self.selected_bg)
            .add_modifier(Modifier::BOLD)
    }

    pub fn accent_pill_style(&self) -> Style {
        Style::default()
            .fg(self.accent_fg)
            .bg(self.accent)
            .add_modifier(Modifier::BOLD)
    }

    pub fn keycap_style(&self) -> Style {
        Style::default()
            .fg(self.accent)
            .bg(self.surface_bg)
            .add_modifier(Modifier::BOLD)
    }

    pub fn state_color(&self, state: &str) -> Color {
        match state.trim().to_ascii_lowercase().as_str() {
            "blocked" => self.error,
            "review" => self.warning,
            "running" => self.success,
            "ready" => self.accent,
            "done" => self.success,
            "cancelled" | "archived" => self.muted,
            _ => self.muted,
        }
    }

    pub fn liveness_color(&self, liveness: LivenessState) -> Color {
        match liveness {
            LivenessState::Live => self.success,
            LivenessState::Unverifiable => self.warning,
            LivenessState::Exited => self.error,
        }
    }
}

/// Resolve theme precedence: CLI `--theme` > `ORBIT_THEME` env > repo `.orbit/settings.json`
/// > global `~/.config/orbit/settings.json` > default `Dark`.
pub fn resolve_theme_kind(cli_theme: Option<&str>, root: &Path) -> ThemeKind {
    if let Some(raw) = cli_theme
        && let Some(kind) = ThemeKind::parse(raw)
    {
        return kind;
    }
    if let Ok(env_val) = std::env::var("ORBIT_THEME")
        && let Some(kind) = ThemeKind::parse(&env_val)
    {
        return kind;
    }
    if let Some(kind) = read_theme_from_settings(&root.join(".orbit").join("settings.json")) {
        return kind;
    }
    if let Some(global_cfg) = global_settings_path()
        && let Some(kind) = read_theme_from_settings(&global_cfg)
    {
        return kind;
    }
    ThemeKind::Dark
}

fn global_settings_path() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("ORBIT_CONFIG_DIR")
        && !dir.trim().is_empty()
    {
        return Some(PathBuf::from(dir).join("settings.json"));
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.trim().is_empty()
    {
        return Some(PathBuf::from(xdg).join("orbit").join("settings.json"));
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join("orbit")
                .join("settings.json")
        })
}

fn read_theme_from_settings(path: &Path) -> Option<ThemeKind> {
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let theme_str = val
        .get("tui")
        .and_then(|t| t.get("theme"))
        .and_then(Value::as_str)
        .or_else(|| val.get("theme").and_then(Value::as_str))?;
    ThemeKind::parse(theme_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_theme_kinds_and_cycles() {
        assert_eq!(ThemeKind::parse("dark"), Some(ThemeKind::Dark));
        assert_eq!(ThemeKind::parse("LIGHT"), Some(ThemeKind::Light));
        assert_eq!(ThemeKind::parse("terminal"), Some(ThemeKind::Terminal));
        assert_eq!(ThemeKind::parse("unknown"), None);
        assert_eq!(ThemeKind::Dark.next(), ThemeKind::Light);
        assert_eq!(ThemeKind::Light.next(), ThemeKind::Terminal);
        assert_eq!(ThemeKind::Terminal.next(), ThemeKind::Dark);
    }

    #[test]
    fn dark_and_light_have_distinct_backgrounds_and_status_colors() {
        let d = Theme::dark();
        let l = Theme::light();
        assert_ne!(d.bg, l.bg);
        assert_ne!(d.fg, l.fg);
        assert_ne!(d.bar_bg, d.bg);
        assert_ne!(l.bar_bg, l.bg);
        assert_eq!(d.state_color("blocked"), d.error);
        assert_eq!(l.state_color("running"), l.success);
    }
}
