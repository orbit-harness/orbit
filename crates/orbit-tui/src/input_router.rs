//! Native terminal input router: `Navigation` / `TerminalPassthrough` / `CopyScrollback`
//! modes, configurable prefix (`ctrl+]` default + double-press literal), `TermModes`-driven
//! key/paste/mouse encoding, and explicit mouse routing matrix.

use orbit_vt::TermModes;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalInputMode {
    #[default]
    Navigation,
    Passthrough,
    CopyScrollback,
}

impl TerminalInputMode {
    pub fn badge(self, prefix_label: &str) -> String {
        self.badge_with_keys(prefix_label, "Enter", "Esc", false)
    }

    pub fn badge_with_keys(
        self,
        prefix_label: &str,
        focus_label: &str,
        exit_label: &str,
        ascii: bool,
    ) -> String {
        let sep = if ascii { " | " } else { " · " };
        match self {
            Self::Navigation => format!(" NAV{sep}{focus_label} "),
            Self::Passthrough => format!(" TERMINAL{sep}{prefix_label} {exit_label} "),
            Self::CopyScrollback => format!(" COPY{sep}q/Esc "),
        }
    }
}

/// Configurable escape prefix key (default `ctrl+]`, byte `0x1d`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefixKey {
    pub label: String,
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
    pub literal_byte: u8,
}

impl Default for PrefixKey {
    fn default() -> Self {
        Self::parse("ctrl+]")
    }
}

impl PrefixKey {
    /// Strict parser returning `None` for unrecognized prefix specs (used by `Keymap` validation).
    pub fn parse_strict(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().to_ascii_lowercase();
        let rest = trimmed
            .strip_prefix("ctrl+")
            .or_else(|| trimmed.strip_prefix("ctrl-"))
            .or_else(|| trimmed.strip_prefix("c-"))?;
        if rest.chars().count() != 1 {
            return None;
        }
        let ch = rest.chars().next()?;
        let byte = ctrl_char_to_byte(ch)?;
        Some(Self {
            label: format!("ctrl+{ch}"),
            code: KeyCode::Char(ch),
            modifiers: KeyModifiers::CONTROL,
            literal_byte: byte,
        })
    }

    /// Parse a setting string like `"ctrl+]"`, `"ctrl+b"`, `"ctrl+g"`, `"ctrl+a"`.
    /// Falls back cleanly to `ctrl+]` on unrecognized input.
    pub fn parse(raw: &str) -> Self {
        Self::parse_strict(raw).unwrap_or(Self {
            label: "ctrl+]".to_string(),
            code: KeyCode::Char(']'),
            modifiers: KeyModifiers::CONTROL,
            literal_byte: 0x1d,
        })
    }

    pub fn matches(&self, key: KeyEvent) -> bool {
        if !key.modifiers.contains(self.modifiers) {
            return false;
        }
        match (self.code, key.code) {
            (KeyCode::Char(expected), KeyCode::Char(got)) => {
                got.eq_ignore_ascii_case(&expected)
                    || (expected == ']' && got == '\x1d')
                    || (expected == '[' && got == '\x1b')
            }
            (a, b) => a == b,
        }
    }
}

fn ctrl_char_to_byte(ch: char) -> Option<u8> {
    let lower = ch.to_ascii_lowercase();
    match lower {
        'a'..='z' => Some((lower as u8) - b'a' + 1),
        '@' | ' ' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRouteDecision {
    /// Not handled by terminal router; let `orbit-tui` navigation chrome handle it.
    PassToChrome,
    /// Prefix key pressed once; waiting for next key (`Esc`, `[`, double-prefix, etc.).
    PrefixArmed,
    /// Switch terminal input mode without sending PTY bytes.
    ModeChanged(TerminalInputMode),
    /// Toggle sidebar visibility (`ctrl+] b`) without leaving Passthrough.
    ToggleSidebar,
    /// Forward encoded bytes to PTY `DATA_IN`.
    SendToPty(Vec<u8>),
    /// Exit passthrough and let chrome handle a tab switch (`1`..`4`).
    ExitAndPassToChrome(KeyEvent),
    /// Copy mode scroll/navigation action.
    CopyScroll(CopyScrollAction),
    /// Passthrough blocked due to `--inline` or `--readonly`.
    BlockedNotice(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyScrollAction {
    Up(usize),
    Down(usize),
    PageUp,
    PageDown,
    Top,
    BottomAndExit,
    CopyVisible,
}

#[derive(Debug, Clone)]
pub struct InputRouter {
    pub mode: TerminalInputMode,
    pub prefix: PrefixKey,
    pub prefix_pending: bool,
}

impl Default for InputRouter {
    fn default() -> Self {
        Self::new("ctrl+]")
    }
}

impl InputRouter {
    pub fn new(prefix_spec: &str) -> Self {
        Self::from_prefix(PrefixKey::parse(prefix_spec))
    }

    pub fn from_prefix(prefix: PrefixKey) -> Self {
        Self {
            mode: TerminalInputMode::Navigation,
            prefix,
            prefix_pending: false,
        }
    }

    pub fn enter_passthrough(&mut self, inline: bool, readonly: bool) -> KeyRouteDecision {
        if inline {
            return KeyRouteDecision::BlockedNotice(
                "Terminal passthrough disabled under --inline (use full-screen `orbit tui`)",
            );
        }
        if readonly {
            return KeyRouteDecision::BlockedNotice(
                "Terminal passthrough disabled in --readonly observer mode",
            );
        }
        self.mode = TerminalInputMode::Passthrough;
        self.prefix_pending = false;
        KeyRouteDecision::ModeChanged(TerminalInputMode::Passthrough)
    }

    pub fn exit_to_navigation(&mut self) {
        self.mode = TerminalInputMode::Navigation;
        self.prefix_pending = false;
    }

    pub fn route_key(
        &mut self,
        key: KeyEvent,
        modes: TermModes,
        inline: bool,
        readonly: bool,
    ) -> KeyRouteDecision {
        self.route_key_with_keymap(
            key,
            modes,
            inline,
            readonly,
            &crate::keymap::Keymap::default(),
        )
    }

    pub fn route_key_with_keymap(
        &mut self,
        key: KeyEvent,
        modes: TermModes,
        inline: bool,
        readonly: bool,
        keymap: &crate::keymap::Keymap,
    ) -> KeyRouteDecision {
        match self.mode {
            TerminalInputMode::Navigation => {
                if self.prefix.matches(key) {
                    return self.enter_passthrough(inline, readonly);
                }
                KeyRouteDecision::PassToChrome
            }
            TerminalInputMode::Passthrough => {
                if self.prefix_pending {
                    self.prefix_pending = false;
                    if self.prefix.matches(key) {
                        return KeyRouteDecision::SendToPty(vec![self.prefix.literal_byte]);
                    }
                    if keymap.exit_terminal.matches(key) {
                        self.mode = TerminalInputMode::Navigation;
                        return KeyRouteDecision::ModeChanged(TerminalInputMode::Navigation);
                    }
                    if key.code == KeyCode::Char('[') && key.modifiers.is_empty() {
                        self.mode = TerminalInputMode::CopyScrollback;
                        return KeyRouteDecision::ModeChanged(TerminalInputMode::CopyScrollback);
                    }
                    if keymap.toggle_sidebar.matches(key) {
                        return KeyRouteDecision::ToggleSidebar;
                    }
                    if keymap.tab_match(key).is_some() {
                        self.mode = TerminalInputMode::Navigation;
                        return KeyRouteDecision::ExitAndPassToChrome(key);
                    }
                    let bytes = encode_key(key, modes);
                    if !bytes.is_empty() {
                        return KeyRouteDecision::SendToPty(bytes);
                    }
                    return KeyRouteDecision::PassToChrome;
                }
                if self.prefix.matches(key) {
                    self.prefix_pending = true;
                    return KeyRouteDecision::PrefixArmed;
                }
                let bytes = encode_key(key, modes);
                if bytes.is_empty() {
                    KeyRouteDecision::PrefixArmed
                } else {
                    KeyRouteDecision::SendToPty(bytes)
                }
            }
            TerminalInputMode::CopyScrollback => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.mode = TerminalInputMode::Navigation;
                    KeyRouteDecision::CopyScroll(CopyScrollAction::BottomAndExit)
                }
                KeyCode::Char('j') | KeyCode::Down => {
                    KeyRouteDecision::CopyScroll(CopyScrollAction::Down(1))
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    KeyRouteDecision::CopyScroll(CopyScrollAction::Up(1))
                }
                KeyCode::PageDown => KeyRouteDecision::CopyScroll(CopyScrollAction::PageDown),
                KeyCode::PageUp => KeyRouteDecision::CopyScroll(CopyScrollAction::PageUp),
                KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    KeyRouteDecision::CopyScroll(CopyScrollAction::PageDown)
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    KeyRouteDecision::CopyScroll(CopyScrollAction::PageUp)
                }
                KeyCode::Char('g') | KeyCode::Home => {
                    KeyRouteDecision::CopyScroll(CopyScrollAction::Top)
                }
                KeyCode::Char('G') | KeyCode::End => {
                    self.mode = TerminalInputMode::Navigation;
                    KeyRouteDecision::CopyScroll(CopyScrollAction::BottomAndExit)
                }
                KeyCode::Char('y') => KeyRouteDecision::CopyScroll(CopyScrollAction::CopyVisible),
                _ => KeyRouteDecision::PrefixArmed,
            },
        }
    }
}

/// Encode a `KeyEvent` into PTY bytes honoring active `TermModes` (application cursor,
/// Kitty keyboard flags for `Shift+Enter`/`Ctrl+Enter`, modifiers, and UTF-8).
pub fn encode_key(key: KeyEvent, modes: TermModes) -> Vec<u8> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    match key.code {
        KeyCode::Enter => {
            if shift || ctrl || alt {
                let mod_code = xterm_modifier_param(shift, alt, ctrl);
                if modes.kitty_keyboard_flags != 0 {
                    format!("\x1b[13;{mod_code}u").into_bytes()
                } else if shift && !ctrl && !alt {
                    // Widely supported newline fallback for multiline agent prompts (Claude/Pi/Codex)
                    // when Kitty keyboard enhancement was not negotiated by the inner TUI.
                    b"\x1b\r".to_vec()
                } else {
                    format!("\x1b[13;{mod_code}u").into_bytes()
                }
            } else {
                b"\r".to_vec()
            }
        }
        KeyCode::Tab => {
            if shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => {
            if alt {
                vec![0x1b, 0x7f]
            } else if ctrl {
                vec![0x08]
            } else {
                vec![0x7f]
            }
        }
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => encode_cursor_key('A', modes.application_cursor, shift, alt, ctrl),
        KeyCode::Down => encode_cursor_key('B', modes.application_cursor, shift, alt, ctrl),
        KeyCode::Right => encode_cursor_key('C', modes.application_cursor, shift, alt, ctrl),
        KeyCode::Left => encode_cursor_key('D', modes.application_cursor, shift, alt, ctrl),
        KeyCode::Home => encode_cursor_key('H', modes.application_cursor, shift, alt, ctrl),
        KeyCode::End => encode_cursor_key('F', modes.application_cursor, shift, alt, ctrl),
        KeyCode::Insert => encode_tilde_key(2, shift, alt, ctrl),
        KeyCode::Delete => encode_tilde_key(3, shift, alt, ctrl),
        KeyCode::PageUp => encode_tilde_key(5, shift, alt, ctrl),
        KeyCode::PageDown => encode_tilde_key(6, shift, alt, ctrl),
        KeyCode::F(n) => encode_function_key(n, shift, alt, ctrl),
        KeyCode::Char(c) => {
            let mut out = Vec::with_capacity(8);
            if ctrl {
                if let Some(byte) = ctrl_char_to_byte(c) {
                    if alt {
                        out.push(0x1b);
                    }
                    out.push(byte);
                }
            } else {
                if alt {
                    out.push(0x1b);
                }
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            out
        }
        _ => Vec::new(),
    }
}

/// Encode host `Event::Paste(String)` into PTY bytes, wrapping with bracketed paste
/// markers iff `modes.bracketed_paste` is active (stripping embedded end-markers safely).
pub fn encode_paste(text: &str, modes: TermModes) -> Vec<u8> {
    if modes.bracketed_paste {
        let sanitized = text.replace("\x1b[201~", "");
        let mut out = Vec::with_capacity(sanitized.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(sanitized.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// Encode a viewport-relative mouse event into SGR 1006 bytes when the inner TUI has
/// mouse tracking enabled (`modes.mouse_tracking()`).
pub fn encode_sgr_mouse(
    event: MouseEvent,
    rel_col: u16,
    rel_row: u16,
    modes: TermModes,
) -> Option<Vec<u8>> {
    if !modes.mouse_tracking() {
        return None;
    }
    let cx = rel_col.saturating_add(1);
    let cy = rel_row.saturating_add(1);
    let mut mod_bits = 0u8;
    if event.modifiers.contains(KeyModifiers::SHIFT) {
        mod_bits |= 4;
    }
    if event.modifiers.contains(KeyModifiers::ALT) {
        mod_bits |= 8;
    }
    if event.modifiers.contains(KeyModifiers::CONTROL) {
        mod_bits |= 16;
    }

    let (btn_code, suffix) = match event.kind {
        MouseEventKind::Down(MouseButton::Left) => (0u8, 'M'),
        MouseEventKind::Down(MouseButton::Middle) => (1u8, 'M'),
        MouseEventKind::Down(MouseButton::Right) => (2u8, 'M'),
        MouseEventKind::Up(MouseButton::Left) => (0u8, 'm'),
        MouseEventKind::Up(MouseButton::Middle) => (1u8, 'm'),
        MouseEventKind::Up(MouseButton::Right) => (2u8, 'm'),
        MouseEventKind::Drag(MouseButton::Left) if modes.mouse_drag || modes.mouse_motion => {
            (32u8, 'M')
        }
        MouseEventKind::Drag(MouseButton::Middle) if modes.mouse_drag || modes.mouse_motion => {
            (33u8, 'M')
        }
        MouseEventKind::Drag(MouseButton::Right) if modes.mouse_drag || modes.mouse_motion => {
            (34u8, 'M')
        }
        MouseEventKind::Moved if modes.mouse_motion => (35u8, 'M'),
        MouseEventKind::ScrollUp => (64u8, 'M'),
        MouseEventKind::ScrollDown => (65u8, 'M'),
        _ => return None,
    };
    let code = btn_code | mod_bits;
    Some(format!("\x1b[<{code};{cx};{cy}{suffix}").into_bytes())
}

fn xterm_modifier_param(shift: bool, alt: bool, ctrl: bool) -> u8 {
    1 + u8::from(shift) + (u8::from(alt) << 1) + (u8::from(ctrl) << 2)
}

fn encode_cursor_key(
    final_ch: char,
    app_cursor: bool,
    shift: bool,
    alt: bool,
    ctrl: bool,
) -> Vec<u8> {
    if shift || alt || ctrl {
        let m = xterm_modifier_param(shift, alt, ctrl);
        format!("\x1b[1;{m}{final_ch}").into_bytes()
    } else if app_cursor {
        format!("\x1bO{final_ch}").into_bytes()
    } else {
        format!("\x1b[{final_ch}").into_bytes()
    }
}

fn encode_tilde_key(code: u8, shift: bool, alt: bool, ctrl: bool) -> Vec<u8> {
    if shift || alt || ctrl {
        let m = xterm_modifier_param(shift, alt, ctrl);
        format!("\x1b[{code};{m}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

fn encode_function_key(n: u8, shift: bool, alt: bool, ctrl: bool) -> Vec<u8> {
    let m = xterm_modifier_param(shift, alt, ctrl);
    let has_mod = shift || alt || ctrl;
    match n {
        1 => {
            if has_mod {
                format!("\x1b[1;{m}P").into_bytes()
            } else {
                b"\x1bOP".to_vec()
            }
        }
        2 => {
            if has_mod {
                format!("\x1b[1;{m}Q").into_bytes()
            } else {
                b"\x1bOQ".to_vec()
            }
        }
        3 => {
            if has_mod {
                format!("\x1b[1;{m}R").into_bytes()
            } else {
                b"\x1bOR".to_vec()
            }
        }
        4 => {
            if has_mod {
                format!("\x1b[1;{m}S").into_bytes()
            } else {
                b"\x1bOS".to_vec()
            }
        }
        5 => encode_tilde_key(15, shift, alt, ctrl),
        6 => encode_tilde_key(17, shift, alt, ctrl),
        7 => encode_tilde_key(18, shift, alt, ctrl),
        8 => encode_tilde_key(19, shift, alt, ctrl),
        9 => encode_tilde_key(20, shift, alt, ctrl),
        10 => encode_tilde_key(21, shift, alt, ctrl),
        11 => encode_tilde_key(23, shift, alt, ctrl),
        12 => encode_tilde_key(24, shift, alt, ctrl),
        _ => Vec::new(),
    }
}
