//! Centralized semantic color themes and border modes for `orbit-tui`.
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
    Terminal,
    Gray,
    Dark,
    Light,
}

impl ThemeKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "terminal" | "native" | "transparent" | "auto" => Some(Self::Terminal),
            "gray" | "grey" | "neutral" | "mono" => Some(Self::Gray),
            "dark" | "night" | "slate" => Some(Self::Dark),
            "light" | "day" => Some(Self::Light),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Gray => "gray",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Terminal => Self::Gray,
            Self::Gray => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::Terminal,
        }
    }
}

/// Controls whether panels use surface-elevated borderless framing (`None`) or box borders (`Box`).
/// `Auto` (default) renders sleek borderless panes on `dark`/`light` themes and falls back
/// to borders on `ThemeKind::Terminal` (reset bg) and `--ascii` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderMode {
    #[default]
    Auto,
    None,
    Box,
}

impl BorderMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "none" | "borderless" | "off" => Some(Self::None),
            "box" | "all" | "on" => Some(Self::Box),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Box => "box",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Box,
            Self::Box => Self::None,
            Self::None => Self::Auto,
        }
    }

    pub fn use_borders(self, _theme_kind: ThemeKind, ascii: bool) -> bool {
        if ascii {
            return true;
        }
        match self {
            Self::Auto => false,
            Self::None => false,
            Self::Box => true,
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
    // Modern 3-step surface elevation & semantic UI tokens
    pub panel_bg: Color,
    pub subtle_bg: Color,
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
    pub diff_add_line_bg: Color,
    pub diff_del_fg: Color,
    pub diff_del_bg: Color,
    pub diff_del_line_bg: Color,
    pub diff_change_line_bg: Color,
    pub visual_bg: Color,
    pub visual_fg: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self::terminal()
    }
}

impl Theme {
    /// Refined neutral charcoal-gray palette with subtle 3-step elevation, tuned for
    /// glare-free TUI readability without blue tinting.
    pub const fn gray() -> Self {
        Self {
            kind: ThemeKind::Gray,
            bg: Color::Rgb(24, 24, 27),
            fg: Color::Rgb(228, 228, 231),
            accent: Color::Rgb(180, 194, 214),
            success: Color::Rgb(134, 212, 162),
            warning: Color::Rgb(228, 196, 128),
            error: Color::Rgb(234, 134, 146),
            muted: Color::Rgb(138, 138, 150),
            border: Color::Rgb(68, 68, 78),
            selected_bg: Color::Rgb(56, 56, 66),
            panel_bg: Color::Rgb(32, 32, 36),
            subtle_bg: Color::Rgb(42, 42, 48),
            selected_fg: Color::Rgb(250, 250, 252),
            bar_bg: Color::Rgb(20, 20, 23),
            bar_fg: Color::Rgb(208, 208, 216),
            surface_bg: Color::Rgb(37, 37, 42),
            accent_fg: Color::Rgb(20, 20, 23),
            info: Color::Rgb(152, 192, 224),
            badge_protected: Color::Rgb(192, 168, 224),
            heading_h1: Color::Rgb(236, 236, 242),
            heading_h2: Color::Rgb(212, 194, 152),
            heading_h3: Color::Rgb(162, 204, 178),
            code_fg: Color::Rgb(198, 182, 224),
            code_bg: Color::Rgb(40, 40, 46),
            diff_add_fg: Color::Rgb(148, 224, 172),
            diff_add_bg: Color::Rgb(36, 76, 52),
            diff_add_line_bg: Color::Rgb(28, 44, 34),
            diff_del_fg: Color::Rgb(240, 158, 168),
            diff_del_bg: Color::Rgb(96, 40, 48),
            diff_del_line_bg: Color::Rgb(48, 30, 34),
            diff_change_line_bg: Color::Rgb(42, 44, 52),
            visual_bg: Color::Rgb(74, 70, 48),
            visual_fg: Color::Rgb(248, 240, 176),
        }
    }

    /// Sleek low-glare slate dark palette with 3-step surface elevation.
    pub const fn dark() -> Self {
        Self {
            kind: ThemeKind::Dark,
            bg: Color::Rgb(14, 16, 22),
            fg: Color::Rgb(226, 232, 240),
            accent: Color::Rgb(86, 182, 246),
            success: Color::Rgb(115, 218, 149),
            warning: Color::Rgb(240, 198, 116),
            error: Color::Rgb(247, 118, 142),
            muted: Color::Rgb(122, 133, 156),
            border: Color::Rgb(54, 62, 82),
            selected_bg: Color::Rgb(38, 52, 78),
            panel_bg: Color::Rgb(20, 23, 31),
            subtle_bg: Color::Rgb(29, 34, 46),
            selected_fg: Color::Rgb(248, 250, 252),
            bar_bg: Color::Rgb(12, 14, 19),
            bar_fg: Color::Rgb(203, 213, 225),
            surface_bg: Color::Rgb(24, 28, 38),
            accent_fg: Color::Rgb(14, 18, 24),
            info: Color::Rgb(125, 207, 255),
            badge_protected: Color::Rgb(187, 154, 247),
            heading_h1: Color::Rgb(125, 207, 255),
            heading_h2: Color::Rgb(240, 198, 116),
            heading_h3: Color::Rgb(115, 218, 149),
            code_fg: Color::Rgb(192, 165, 250),
            code_bg: Color::Rgb(28, 33, 44),
            diff_add_fg: Color::Rgb(134, 239, 172),
            diff_add_bg: Color::Rgb(28, 86, 52),
            diff_add_line_bg: Color::Rgb(20, 44, 32),
            diff_del_fg: Color::Rgb(253, 164, 175),
            diff_del_bg: Color::Rgb(110, 34, 48),
            diff_del_line_bg: Color::Rgb(50, 22, 30),
            diff_change_line_bg: Color::Rgb(26, 38, 60),
            visual_bg: Color::Rgb(62, 58, 32),
            visual_fg: Color::Rgb(254, 240, 138),
        }
    }

    /// Clean high-contrast light palette with 3-step elevation for bright terminals.
    pub const fn light() -> Self {
        Self {
            kind: ThemeKind::Light,
            bg: Color::Rgb(236, 240, 246),
            fg: Color::Rgb(24, 30, 41),
            accent: Color::Rgb(14, 116, 194),
            success: Color::Rgb(21, 128, 61),
            warning: Color::Rgb(180, 83, 9),
            error: Color::Rgb(190, 18, 60),
            muted: Color::Rgb(100, 116, 139),
            border: Color::Rgb(203, 213, 225),
            selected_bg: Color::Rgb(215, 232, 254),
            panel_bg: Color::Rgb(250, 252, 255),
            subtle_bg: Color::Rgb(232, 238, 246),
            selected_fg: Color::Rgb(15, 23, 42),
            bar_bg: Color::Rgb(224, 230, 240),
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
            diff_add_bg: Color::Rgb(167, 243, 208),
            diff_add_line_bg: Color::Rgb(220, 252, 231),
            diff_del_fg: Color::Rgb(159, 18, 57),
            diff_del_bg: Color::Rgb(253, 164, 175),
            diff_del_line_bg: Color::Rgb(255, 228, 230),
            diff_change_line_bg: Color::Rgb(224, 242, 254),
            visual_bg: Color::Rgb(254, 243, 199),
            visual_fg: Color::Rgb(120, 53, 15),
        }
    }

    /// Terminal-native palette using `Color::Reset` + named ANSI colors so
    /// transparent or custom-themed terminals show through cleanly (default).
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
            selected_bg: Color::DarkGray,
            panel_bg: Color::Reset,
            subtle_bg: Color::Reset,
            selected_fg: Color::White,
            bar_bg: Color::Reset,
            bar_fg: Color::Reset,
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
            diff_add_line_bg: Color::Reset,
            diff_del_fg: Color::Red,
            diff_del_bg: Color::DarkGray,
            diff_del_line_bg: Color::Reset,
            diff_change_line_bg: Color::Reset,
            visual_bg: Color::Yellow,
            visual_fg: Color::Black,
        }
    }

    pub const fn from_kind(kind: ThemeKind) -> Self {
        match kind {
            ThemeKind::Terminal => Self::terminal(),
            ThemeKind::Gray => Self::gray(),
            ThemeKind::Dark => Self::dark(),
            ThemeKind::Light => Self::light(),
        }
    }

    pub fn base_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.bg)
    }

    pub fn panel_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.panel_bg)
    }

    pub fn subtle_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.subtle_bg)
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
            "blocked" => self.warning,
            "review" => self.warning,
            "running" | "working" => self.accent,
            "queued" => self.info,
            "ready" | "done" | "live" => self.success,
            "exited" | "error" | "failed" => self.error,
            "idle" | "cancelled" | "archived" | "unbound" => self.muted,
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
    ThemeKind::Terminal
}

/// Resolve border mode precedence: `ORBIT_BORDERS` env > repo `.orbit/settings.json`
/// > global `~/.config/orbit/settings.json` > default `BorderMode::Auto`.
pub fn resolve_border_mode(root: &Path) -> BorderMode {
    if let Ok(env_val) = std::env::var("ORBIT_BORDERS")
        && let Some(mode) = BorderMode::parse(&env_val)
    {
        return mode;
    }
    if let Some(mode) = read_borders_from_settings(&root.join(".orbit").join("settings.json")) {
        return mode;
    }
    if let Some(global_cfg) = global_settings_path()
        && let Some(mode) = read_borders_from_settings(&global_cfg)
    {
        return mode;
    }
    BorderMode::Auto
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

fn read_borders_from_settings(path: &Path) -> Option<BorderMode> {
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let mode_str = val
        .get("tui")
        .and_then(|t| t.get("borders"))
        .and_then(Value::as_str)?;
    BorderMode::parse(mode_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_theme_kinds_and_cycles() {
        assert_eq!(ThemeKind::default(), ThemeKind::Terminal);
        assert_eq!(ThemeKind::parse("terminal"), Some(ThemeKind::Terminal));
        assert_eq!(ThemeKind::parse("gray"), Some(ThemeKind::Gray));
        assert_eq!(ThemeKind::parse("GREY"), Some(ThemeKind::Gray));
        assert_eq!(ThemeKind::parse("dark"), Some(ThemeKind::Dark));
        assert_eq!(ThemeKind::parse("LIGHT"), Some(ThemeKind::Light));
        assert_eq!(ThemeKind::parse("unknown"), None);
        assert_eq!(ThemeKind::Terminal.next(), ThemeKind::Gray);
        assert_eq!(ThemeKind::Gray.next(), ThemeKind::Dark);
        assert_eq!(ThemeKind::Dark.next(), ThemeKind::Light);
        assert_eq!(ThemeKind::Light.next(), ThemeKind::Terminal);
    }

    #[test]
    fn border_mode_auto_handles_dark_light_terminal_and_ascii() {
        assert!(!BorderMode::Auto.use_borders(ThemeKind::Terminal, false));
        assert!(!BorderMode::Auto.use_borders(ThemeKind::Gray, false));
        assert!(!BorderMode::Auto.use_borders(ThemeKind::Dark, false));
        assert!(!BorderMode::Auto.use_borders(ThemeKind::Light, false));
        assert!(BorderMode::Auto.use_borders(ThemeKind::Dark, true));
        assert!(BorderMode::Auto.use_borders(ThemeKind::Terminal, true));
        assert!(BorderMode::Box.use_borders(ThemeKind::Dark, false));
        assert!(!BorderMode::None.use_borders(ThemeKind::Terminal, false));
        assert!(BorderMode::None.use_borders(ThemeKind::Dark, true));
    }

    #[test]
    fn dark_gray_and_light_have_distinct_surface_elevation_and_status_colors() {
        let g = Theme::gray();
        let d = Theme::dark();
        let l = Theme::light();
        assert_ne!(d.bg, l.bg);
        assert_ne!(g.bg, d.bg);
        assert_ne!(g.bg, g.panel_bg);
        assert_ne!(g.panel_bg, g.subtle_bg);
        assert_ne!(d.bg, d.panel_bg);
        assert_ne!(d.panel_bg, d.subtle_bg);
        assert_ne!(l.bg, l.panel_bg);
        assert_ne!(l.panel_bg, l.subtle_bg);
        assert_eq!(d.state_color("blocked"), d.warning);
        assert_eq!(l.state_color("running"), l.accent);
        assert_eq!(d.state_color("ready"), d.success);
    }
}
