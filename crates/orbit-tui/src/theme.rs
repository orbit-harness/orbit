//! Centralized semantic color themes (`OrbitTheme`) and border modes for `orbit-tui`.
//!
//! All widgets must source colors exclusively from [`Theme`] (aliased as [`OrbitTheme`]).
//! Hardcoded `Color::*` literals outside `theme.rs` and `highlight.rs` are prohibited and
//! verified by static source audit tests.

use std::fs;
use std::path::{Path, PathBuf};

use orbit_core::v5::schema::LivenessState;
use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;

pub type OrbitTheme = Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeKind {
    /// Default "Obsidian Teal" (曜石青绿) 3-tier dark surface theme.
    #[default]
    Obsidian,
    /// Deep cool blue-slate (深蓝灰) 3-tier dark surface theme.
    Slate,
    /// High-contrast daylight (浅色) 3-tier light surface theme.
    Light,
    /// Transparent terminal-native (`Color::Reset`) palette following host terminal colors.
    Terminal,
}

impl ThemeKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "obsidian" | "emerald" | "teal" | "default" => Some(Self::Obsidian),
            "slate" | "dark" | "night" | "gray" | "grey" | "neutral" | "mono" => Some(Self::Slate),
            "light" | "day" => Some(Self::Light),
            "terminal" | "native" | "transparent" | "auto" => Some(Self::Terminal),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Obsidian => "obsidian",
            Self::Slate => "slate",
            Self::Light => "light",
            Self::Terminal => "terminal",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Obsidian => Self::Slate,
            Self::Slate => Self::Light,
            Self::Light => Self::Terminal,
            Self::Terminal => Self::Obsidian,
        }
    }
}

/// Controls whether shell panels render with rounded box borders (`Auto` / `Box`) or borderless (`None`).
/// `Auto` (default) renders unified `BorderType::Rounded` frames (and ASCII frames under `--ascii`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderMode {
    #[default]
    Auto,
    Box,
    None,
}

impl BorderMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "none" | "borderless" | "off" => Some(Self::None),
            "box" | "all" | "on" | "rounded" => Some(Self::Box),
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
            Self::Auto => Self::None,
            Self::None => Self::Box,
            Self::Box => Self::Auto,
        }
    }

    pub fn use_borders(self, _theme_kind: ThemeKind, ascii: bool) -> bool {
        if ascii {
            return true;
        }
        match self {
            Self::Auto | Self::Box => true,
            Self::None => false,
        }
    }
}

/// Semantic 3-tier surface & focus palette for all Orbit TUI panes, badges, diffs, markdown, and modals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub kind: ThemeKind,
    // 3-tier surface hierarchy & shell chrome tokens
    pub surface_0: Color,
    pub surface_1: Color,
    pub surface_2: Color,
    pub surface_bar: Color,
    pub border_subtle: Color,
    pub border_focus: Color,
    // Role semantic colors
    pub role_planner: Color,
    pub role_executor: Color,
    pub role_reviewer: Color,
    pub role_tracker: Color,
    // Core semantic palette fields (kept aligned with surface tokens for all sub-widgets)
    pub bg: Color,
    pub fg: Color,
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub muted: Color,
    pub border: Color,
    pub selected_bg: Color,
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
        Self::obsidian()
    }
}

impl Theme {
    /// Default "Obsidian Teal" (曜石青绿) preset with 3-tier dark surfaces and crisp emerald focus.
    pub const fn obsidian() -> Self {
        let surface_0 = Color::Rgb(11, 15, 14);
        let surface_1 = Color::Rgb(17, 23, 22);
        let surface_2 = Color::Rgb(26, 36, 33);
        let surface_bar = Color::Rgb(14, 19, 18);
        let border_subtle = Color::Rgb(34, 46, 42);
        let border_focus = Color::Rgb(62, 207, 142);
        let accent = Color::Rgb(62, 207, 142);
        Self {
            kind: ThemeKind::Obsidian,
            surface_0,
            surface_1,
            surface_2,
            surface_bar,
            border_subtle,
            border_focus,
            role_planner: Color::Rgb(86, 204, 242),
            role_executor: Color::Rgb(62, 207, 142),
            role_reviewer: Color::Rgb(183, 148, 244),
            role_tracker: Color::Rgb(99, 179, 237),
            bg: surface_0,
            fg: Color::Rgb(226, 236, 232),
            accent,
            success: Color::Rgb(62, 207, 142),
            warning: Color::Rgb(242, 188, 92),
            error: Color::Rgb(242, 139, 148),
            muted: Color::Rgb(118, 140, 134),
            border: border_subtle,
            selected_bg: surface_2,
            panel_bg: surface_1,
            subtle_bg: surface_2,
            selected_fg: Color::Rgb(245, 252, 249),
            bar_bg: surface_bar,
            bar_fg: Color::Rgb(204, 218, 213),
            surface_bg: surface_2,
            accent_fg: Color::Rgb(10, 16, 14),
            info: Color::Rgb(86, 204, 242),
            badge_protected: Color::Rgb(183, 148, 244),
            heading_h1: Color::Rgb(86, 204, 242),
            heading_h2: Color::Rgb(242, 188, 92),
            heading_h3: Color::Rgb(62, 207, 142),
            code_fg: Color::Rgb(183, 148, 244),
            code_bg: Color::Rgb(21, 29, 27),
            diff_add_fg: Color::Rgb(124, 232, 180),
            diff_add_bg: Color::Rgb(28, 66, 46),
            diff_add_line_bg: Color::Rgb(19, 41, 30),
            diff_del_fg: Color::Rgb(242, 139, 148),
            diff_del_bg: Color::Rgb(86, 34, 40),
            diff_del_line_bg: Color::Rgb(45, 22, 25),
            diff_change_line_bg: Color::Rgb(22, 34, 32),
            visual_bg: Color::Rgb(64, 58, 30),
            visual_fg: Color::Rgb(252, 240, 152),
        }
    }

    /// Deep cool blue-slate (深蓝灰) preset with 3-tier surface elevation.
    pub const fn slate() -> Self {
        let surface_0 = Color::Rgb(13, 16, 23);
        let surface_1 = Color::Rgb(19, 23, 33);
        let surface_2 = Color::Rgb(30, 38, 54);
        let surface_bar = Color::Rgb(15, 19, 27);
        let border_subtle = Color::Rgb(40, 49, 68);
        let border_focus = Color::Rgb(86, 182, 246);
        let accent = Color::Rgb(86, 182, 246);
        Self {
            kind: ThemeKind::Slate,
            surface_0,
            surface_1,
            surface_2,
            surface_bar,
            border_subtle,
            border_focus,
            role_planner: Color::Rgb(86, 204, 242),
            role_executor: Color::Rgb(74, 212, 146),
            role_reviewer: Color::Rgb(187, 154, 247),
            role_tracker: Color::Rgb(99, 179, 237),
            bg: surface_0,
            fg: Color::Rgb(226, 232, 240),
            accent,
            success: Color::Rgb(115, 218, 149),
            warning: Color::Rgb(240, 198, 116),
            error: Color::Rgb(247, 118, 142),
            muted: Color::Rgb(122, 133, 156),
            border: border_subtle,
            selected_bg: surface_2,
            panel_bg: surface_1,
            subtle_bg: surface_2,
            selected_fg: Color::Rgb(248, 250, 252),
            bar_bg: surface_bar,
            bar_fg: Color::Rgb(203, 213, 225),
            surface_bg: surface_2,
            accent_fg: Color::Rgb(13, 16, 23),
            info: Color::Rgb(125, 207, 255),
            badge_protected: Color::Rgb(187, 154, 247),
            heading_h1: Color::Rgb(125, 207, 255),
            heading_h2: Color::Rgb(240, 198, 116),
            heading_h3: Color::Rgb(115, 218, 149),
            code_fg: Color::Rgb(192, 165, 250),
            code_bg: Color::Rgb(25, 31, 44),
            diff_add_fg: Color::Rgb(134, 239, 172),
            diff_add_bg: Color::Rgb(28, 86, 52),
            diff_add_line_bg: Color::Rgb(19, 41, 32),
            diff_del_fg: Color::Rgb(253, 164, 175),
            diff_del_bg: Color::Rgb(96, 34, 48),
            diff_del_line_bg: Color::Rgb(46, 22, 28),
            diff_change_line_bg: Color::Rgb(26, 38, 60),
            visual_bg: Color::Rgb(62, 58, 32),
            visual_fg: Color::Rgb(254, 240, 138),
        }
    }

    /// Compatibility alias for [`Theme::slate`].
    pub const fn dark() -> Self {
        Self::slate()
    }

    /// Clean high-contrast light (浅色) preset with 3-tier elevation for bright terminals.
    pub const fn light() -> Self {
        let surface_0 = Color::Rgb(248, 250, 252);
        let surface_1 = Color::Rgb(239, 243, 248);
        let surface_2 = Color::Rgb(222, 234, 248);
        let surface_bar = Color::Rgb(232, 237, 244);
        let border_subtle = Color::Rgb(203, 213, 225);
        let border_focus = Color::Rgb(14, 116, 194);
        let accent = Color::Rgb(14, 116, 194);
        Self {
            kind: ThemeKind::Light,
            surface_0,
            surface_1,
            surface_2,
            surface_bar,
            border_subtle,
            border_focus,
            role_planner: Color::Rgb(2, 132, 199),
            role_executor: Color::Rgb(21, 128, 61),
            role_reviewer: Color::Rgb(126, 34, 206),
            role_tracker: Color::Rgb(37, 99, 235),
            bg: surface_0,
            fg: Color::Rgb(24, 30, 41),
            accent,
            success: Color::Rgb(21, 128, 61),
            warning: Color::Rgb(180, 83, 9),
            error: Color::Rgb(190, 18, 60),
            muted: Color::Rgb(100, 116, 139),
            border: border_subtle,
            selected_bg: surface_2,
            panel_bg: surface_1,
            subtle_bg: surface_2,
            selected_fg: Color::Rgb(15, 23, 42),
            bar_bg: surface_bar,
            bar_fg: Color::Rgb(30, 41, 59),
            surface_bg: surface_2,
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

    /// Terminal-native transparent palette using `Color::Reset` + named ANSI colors so
    /// transparent or custom-themed terminals show through cleanly.
    pub const fn terminal() -> Self {
        Self {
            kind: ThemeKind::Terminal,
            surface_0: Color::Reset,
            surface_1: Color::Reset,
            surface_2: Color::DarkGray,
            surface_bar: Color::Reset,
            border_subtle: Color::DarkGray,
            border_focus: Color::Cyan,
            role_planner: Color::Cyan,
            role_executor: Color::Green,
            role_reviewer: Color::Magenta,
            role_tracker: Color::Blue,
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
            ThemeKind::Obsidian => Self::obsidian(),
            ThemeKind::Slate => Self::slate(),
            ThemeKind::Light => Self::light(),
            ThemeKind::Terminal => Self::terminal(),
        }
    }

    pub fn base_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_0)
    }

    pub fn surface_0_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_0)
    }

    pub fn surface_1_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_1)
    }

    pub fn surface_2_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_2)
    }

    pub fn panel_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_1)
    }

    pub fn main_pane_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_0)
    }

    pub fn header_strip_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_1)
    }

    pub fn subtle_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_2)
    }

    pub fn surface_style(&self) -> Style {
        Style::default().fg(self.fg).bg(self.surface_2)
    }

    /// Elevated interior style for centered modal dialogs (`surface_2` on dark presets),
    /// creating clear visual separation against the dimmed `surface_bar` backdrop.
    pub fn modal_surface_style(&self) -> Style {
        let bg = match self.kind {
            ThemeKind::Obsidian | ThemeKind::Slate => self.surface_2,
            ThemeKind::Light => self.surface_0,
            ThemeKind::Terminal => self.surface_bg,
        };
        Style::default().fg(self.fg).bg(bg)
    }

    pub fn bar_style(&self) -> Style {
        Style::default().fg(self.bar_fg).bg(self.surface_bar)
    }

    pub fn pane_border_style(&self, focused: bool) -> Style {
        if focused {
            Style::default().fg(self.border_focus)
        } else {
            Style::default().fg(self.border_subtle)
        }
    }

    pub fn pane_title_style(&self, focused: bool) -> Style {
        if focused {
            Style::default()
                .fg(self.border_focus)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.muted)
        }
    }

    pub fn active_tab_capsule_style(&self) -> Style {
        Style::default()
            .fg(self.border_focus)
            .bg(self.surface_2)
            .add_modifier(Modifier::BOLD)
    }

    pub fn selected_row_style(&self) -> Style {
        Style::default()
            .fg(self.selected_fg)
            .bg(self.surface_2)
            .add_modifier(Modifier::BOLD)
    }

    pub fn accent_pill_style(&self) -> Style {
        Style::default()
            .fg(self.accent_fg)
            .bg(self.accent)
            .add_modifier(Modifier::BOLD)
    }

    pub fn soft_pill_style(&self) -> Style {
        Style::default()
            .fg(self.fg)
            .bg(self.surface_2)
            .add_modifier(Modifier::BOLD)
    }

    pub fn keycap_style(&self) -> Style {
        Style::default()
            .fg(self.accent)
            .bg(self.surface_2)
            .add_modifier(Modifier::BOLD)
    }

    pub fn role_color(&self, role: &str) -> Color {
        let base = role.split(':').next().unwrap_or(role).trim();
        match base.to_ascii_lowercase().as_str() {
            "planner" => self.role_planner,
            "executor" => self.role_executor,
            "reviewer" => self.role_reviewer,
            "tracker" => self.role_tracker,
            _ => self.accent,
        }
    }

    pub fn state_color(&self, state: &str) -> Color {
        match state.trim().to_ascii_lowercase().as_str() {
            "blocked" | "stalled" | "deferred" => self.warning,
            "review" => self.warning,
            "running" | "working" => self.accent,
            "queued" => self.info,
            "ready" | "done" | "live" => self.success,
            "crashed" | "exited" | "error" | "failed" => self.error,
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
/// > global `~/.config/orbit/settings.json` > default `Obsidian`.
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
    ThemeKind::Obsidian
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
    let val: Value = orbit_core::settings::parse_jsonc_str(&raw).ok()?;
    let theme_str = val
        .get("tui")
        .and_then(|t| t.get("theme"))
        .and_then(Value::as_str)
        .or_else(|| val.get("theme").and_then(Value::as_str))?;
    ThemeKind::parse(theme_str)
}

fn read_borders_from_settings(path: &Path) -> Option<BorderMode> {
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = orbit_core::settings::parse_jsonc_str(&raw).ok()?;
    let mode_str = val
        .get("tui")
        .and_then(|t| t.get("borders").or_else(|| t.get("border_mode")))
        .and_then(Value::as_str)?;
    BorderMode::parse(mode_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_theme_kinds_and_cycles() {
        assert_eq!(ThemeKind::default(), ThemeKind::Obsidian);
        assert_eq!(ThemeKind::parse("obsidian"), Some(ThemeKind::Obsidian));
        assert_eq!(ThemeKind::parse("slate"), Some(ThemeKind::Slate));
        assert_eq!(ThemeKind::parse("dark"), Some(ThemeKind::Slate));
        assert_eq!(ThemeKind::parse("gray"), Some(ThemeKind::Slate));
        assert_eq!(ThemeKind::parse("GREY"), Some(ThemeKind::Slate));
        assert_eq!(ThemeKind::parse("LIGHT"), Some(ThemeKind::Light));
        assert_eq!(ThemeKind::parse("terminal"), Some(ThemeKind::Terminal));
        assert_eq!(ThemeKind::parse("unknown"), None);
        assert_eq!(ThemeKind::Obsidian.next(), ThemeKind::Slate);
        assert_eq!(ThemeKind::Slate.next(), ThemeKind::Light);
        assert_eq!(ThemeKind::Light.next(), ThemeKind::Terminal);
        assert_eq!(ThemeKind::Terminal.next(), ThemeKind::Obsidian);
    }

    #[test]
    fn border_mode_auto_enables_rounded_shell_and_ascii_fallback() {
        assert!(BorderMode::Auto.use_borders(ThemeKind::Obsidian, false));
        assert!(BorderMode::Auto.use_borders(ThemeKind::Slate, false));
        assert!(BorderMode::Auto.use_borders(ThemeKind::Light, false));
        assert!(BorderMode::Auto.use_borders(ThemeKind::Terminal, false));
        assert!(BorderMode::Auto.use_borders(ThemeKind::Obsidian, true));
        assert!(BorderMode::Box.use_borders(ThemeKind::Obsidian, false));
        assert!(!BorderMode::None.use_borders(ThemeKind::Obsidian, false));
        assert!(BorderMode::None.use_borders(ThemeKind::Obsidian, true));
    }

    #[test]
    fn presets_have_distinct_3_tier_surfaces_and_role_colors() {
        let o = Theme::obsidian();
        let s = Theme::slate();
        let l = Theme::light();
        assert_eq!(o.surface_0, Color::Rgb(11, 15, 14));
        assert_eq!(o.surface_1, Color::Rgb(17, 23, 22));
        assert_eq!(o.surface_2, Color::Rgb(26, 36, 33));
        assert_eq!(o.surface_bar, Color::Rgb(14, 19, 18));
        assert_eq!(o.border_subtle, Color::Rgb(34, 46, 42));
        assert_eq!(o.border_focus, Color::Rgb(62, 207, 142));
        assert_eq!(o.role_color("planner"), Color::Rgb(86, 204, 242));
        assert_eq!(o.role_color("executor:2"), Color::Rgb(62, 207, 142));
        assert_eq!(o.role_color("reviewer"), Color::Rgb(183, 148, 244));
        assert_eq!(o.role_color("tracker"), Color::Rgb(99, 179, 237));
        assert_ne!(o.surface_0, s.surface_0);
        assert_ne!(s.surface_0, l.surface_0);
        assert_ne!(s.surface_0, s.surface_1);
        assert_ne!(s.surface_1, s.surface_2);
        assert_ne!(l.surface_0, l.surface_1);
        assert_ne!(l.surface_1, l.surface_2);
    }
}
