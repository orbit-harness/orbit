use std::io::{self, Stdout, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use orbit_core::OrbitError;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};
use ratatui::{Terminal, TerminalOptions, Viewport};

static KITTY_KEYBOARD_PUSHED: AtomicBool = AtomicBool::new(false);

pub type OrbitTerminal = Terminal<CrosstermBackend<Stdout>>;

pub struct TerminalGuard {
    pub terminal: OrbitTerminal,
    inline: bool,
    mouse_capture: bool,
}

impl TerminalGuard {
    pub fn enter(inline: bool) -> Result<Self, OrbitError> {
        install_panic_hook(inline);
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        let mouse_capture = !inline;
        if inline {
            execute!(stdout, EnableFocusChange, EnableBracketedPaste)?;
        } else {
            execute!(
                stdout,
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableFocusChange,
                EnableBracketedPaste
            )?;
            if supports_keyboard_enhancement().unwrap_or(false)
                && execute!(
                    stdout,
                    PushKeyboardEnhancementFlags(
                        KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                    )
                )
                .is_ok()
            {
                KITTY_KEYBOARD_PUSHED.store(true, Ordering::Release);
            }
        }
        let backend = CrosstermBackend::new(stdout);
        let terminal = if inline {
            Terminal::with_options(
                backend,
                TerminalOptions {
                    viewport: Viewport::Inline(18),
                },
            )?
        } else {
            Terminal::new(backend)?
        };
        Ok(Self {
            terminal,
            inline,
            mouse_capture,
        })
    }

    /// Toggle terminal mouse capture at runtime (allowing native drag-copy when OFF).
    pub fn set_mouse_capture(&mut self, enabled: bool) -> Result<(), OrbitError> {
        if self.inline || self.mouse_capture == enabled {
            return Ok(());
        }
        let mut stdout = io::stdout();
        if enabled {
            execute!(stdout, EnableMouseCapture)?;
        } else {
            execute!(stdout, DisableMouseCapture)?;
        }
        self.mouse_capture = enabled;
        Ok(())
    }

    /// Wrap frame rendering in CSI Mode 2026 synchronized output for flicker-free SSH rendering.
    pub fn draw_synced<F>(&mut self, render_fn: F) -> Result<(), OrbitError>
    where
        F: FnOnce(&mut ratatui::Frame),
    {
        self.draw_synced_with_clear(false, render_fn)
    }

    /// Wrap frame rendering in CSI Mode 2026 synchronized output, optionally issuing a
    /// query-free fullscreen viewport clear + back-buffer reset inside the synchronized block so
    /// tab/modal/layout transitions never leave ghost glyphs AND never trigger `CSI 6n` cursor
    /// queries (which can stall up to 2 s in terminals that withhold cursor replies).
    pub fn draw_synced_with_clear<F>(
        &mut self,
        full_clear: bool,
        render_fn: F,
    ) -> Result<(), OrbitError>
    where
        F: FnOnce(&mut ratatui::Frame),
    {
        let inline = self.inline;
        let terminal = &mut self.terminal;
        let mut out = io::stdout();
        run_synced_output(&mut out, || {
            if full_clear && !inline {
                let size = terminal.size()?;
                terminal.resize(ratatui::layout::Rect::new(0, 0, size.width, size.height))?;
            }
            terminal.draw(render_fn)?;
            Ok(())
        })?;
        Ok(())
    }

    /// Cleanly suspend terminal raw mode / alt-screen, launch `$VISUAL`/`$EDITOR`/`vi`,
    /// and restore the TUI on return.
    pub fn run_external_editor(&mut self, path: &Path) -> Result<bool, OrbitError> {
        self.suspend()?;
        let editor = std::env::var("VISUAL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("EDITOR")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "vi".to_string());

        let mut parts = editor.split_whitespace();
        let program = parts.next().unwrap_or("vi");
        let mut cmd = Command::new(program);
        cmd.args(parts).arg(path);
        let status = cmd.status();

        self.resume()?;
        match status {
            Ok(s) => Ok(s.success()),
            Err(e) => Err(OrbitError::invalid(format!(
                "failed to launch editor '{editor}': {e}"
            ))),
        }
    }

    fn suspend(&mut self) -> Result<(), OrbitError> {
        disable_raw_mode()?;
        let mut stdout = io::stdout();
        if KITTY_KEYBOARD_PUSHED.swap(false, Ordering::AcqRel) {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        if self.inline {
            execute!(stdout, DisableBracketedPaste, DisableFocusChange)?;
        } else {
            execute!(
                stdout,
                DisableBracketedPaste,
                DisableMouseCapture,
                DisableFocusChange,
                LeaveAlternateScreen
            )?;
        }
        self.terminal.show_cursor()?;
        Ok(())
    }

    fn resume(&mut self) -> Result<(), OrbitError> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if self.inline {
            execute!(stdout, EnableFocusChange, EnableBracketedPaste)?;
        } else {
            execute!(
                stdout,
                EnterAlternateScreen,
                EnableFocusChange,
                EnableBracketedPaste
            )?;
            if self.mouse_capture {
                execute!(stdout, EnableMouseCapture)?;
            }
            if supports_keyboard_enhancement().unwrap_or(false)
                && execute!(
                    stdout,
                    PushKeyboardEnhancementFlags(
                        KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                    )
                )
                .is_ok()
            {
                KITTY_KEYBOARD_PUSHED.store(true, Ordering::Release);
            }
        }
        if self.inline {
            // Input polling is paused during external $EDITOR suspend/resume, so viewport-local
            // `clear()` safely resets Ratatui's back buffer and repaints the full inline cockpit.
            self.terminal.clear()?;
        } else {
            let size = self.terminal.size()?;
            self.terminal
                .resize(ratatui::layout::Rect::new(0, 0, size.width, size.height))?;
        }
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = restore_terminal_state(self.inline);
    }
}

pub fn restore_terminal_state(inline: bool) -> io::Result<()> {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    if KITTY_KEYBOARD_PUSHED.swap(false, Ordering::AcqRel) {
        let _ = execute!(stdout, PopKeyboardEnhancementFlags);
    }
    if inline {
        let _ = execute!(stdout, DisableBracketedPaste, DisableFocusChange);
    } else {
        let _ = execute!(
            stdout,
            DisableBracketedPaste,
            DisableMouseCapture,
            DisableFocusChange,
            LeaveAlternateScreen
        );
    }
    let _ = stdout.write_all(b"\x1b[?2026l");
    stdout.flush()
}

fn install_panic_hook(inline: bool) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_terminal_state(inline);
        prev(info);
    }));
}

/// Format an OSC 52 clipboard escape sequence (with `tmux` DCS passthrough when inside `$TMUX`).
pub fn format_osc52_sequence(text: &str, in_tmux: bool) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    if in_tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\")
    } else {
        format!("\x1b]52;c;{encoded}\x07")
    }
}

/// Write an OSC 52 sequence to stdout to copy `text` into the host/SSH terminal clipboard.
pub fn write_osc52(text: &str) -> io::Result<()> {
    let in_tmux = std::env::var_os("TMUX").is_some();
    let seq = format_osc52_sequence(text, in_tmux);
    let mut stdout = io::stdout();
    stdout.write_all(seq.as_bytes())?;
    stdout.flush()
}

fn begin_synced_output<W: Write>(writer: &mut W) -> io::Result<()> {
    writer.write_all(b"\x1b[?2026h")?;
    writer.flush()
}

fn end_synced_output<W: Write>(writer: &mut W) -> io::Result<()> {
    writer.write_all(b"\x1b[?2026l")?;
    writer.flush()
}

fn run_synced_output<W, T, F>(writer: &mut W, body: F) -> io::Result<T>
where
    W: Write,
    F: FnOnce() -> io::Result<T>,
{
    let begin_res = begin_synced_output(writer);
    let body_res = begin_res.and_then(|()| body());
    let end_res = end_synced_output(writer);
    let val = body_res?;
    end_res?;
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_formats_plain_and_tmux_passthrough() {
        let plain = format_osc52_sequence("hello", false);
        assert_eq!(plain, "\x1b]52;c;aGVsbG8=\x07");
        let tmux = format_osc52_sequence("hello", true);
        assert_eq!(tmux, "\x1bPtmux;\x1b\x1b]52;c;aGVsbG8=\x07\x1b\\");
    }

    #[test]
    fn synced_block_always_closes_csi_2026_on_error() {
        let mut buf: Vec<u8> = Vec::new();
        let res: io::Result<()> =
            run_synced_output(&mut buf, || Err(io::Error::other("simulated draw error")));
        assert!(res.is_err());
        assert!(
            buf.starts_with(b"\x1b[?2026h"),
            "sync start marker missing: {buf:?}"
        );
        assert!(
            buf.ends_with(b"\x1b[?2026l"),
            "sync end marker MUST be emitted even on error: {buf:?}"
        );
    }
}
