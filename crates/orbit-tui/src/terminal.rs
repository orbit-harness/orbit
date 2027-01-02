use std::io::{self, Stdout, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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

pub type OrbitTerminal = Terminal<CrosstermBackend<SyncFrameWriter<Stdout>>>;

struct SyncFrameInner<W: Write> {
    inner: W,
    buffering: bool,
    buf: Vec<u8>,
}

/// Best-effort stdout buffer that accumulates a full synchronized frame (`CSI ?2026h` + optional
/// `CSI 2J` resize clear + ratatui diff + `CSI ?2026l`) in memory and submits it in one
/// `write_all` + `flush` pass after `views::render` completes, eliminating the CPU gap between
/// `CSI 2J` and frame bytes even on terminals without DEC 2026 support (note: large frames may
/// still span multiple OS `write(2)` calls inside `write_all`).
pub struct SyncFrameWriter<W: Write> {
    state: Arc<Mutex<SyncFrameInner<W>>>,
}

impl<W: Write> Clone for SyncFrameWriter<W> {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

impl<W: Write> SyncFrameWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            state: Arc::new(Mutex::new(SyncFrameInner {
                inner,
                buffering: false,
                buf: Vec::with_capacity(64 * 1024),
            })),
        }
    }

    pub fn begin_frame(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.buf.clear();
        guard.buffering = true;
        guard.buf.extend_from_slice(b"\x1b[?2026h");
    }

    pub fn finish_frame(&self) -> io::Result<()> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.buffering = false;
        guard.buf.extend_from_slice(b"\x1b[?2026l");
        let payload = std::mem::take(&mut guard.buf);
        let write_res = guard.inner.write_all(&payload);
        let flush_res = guard.inner.flush();
        guard.buf = payload;
        guard.buf.clear();
        write_res?;
        flush_res
    }

    #[cfg(test)]
    fn with_inner<R>(&self, f: impl FnOnce(&W) -> R) -> R {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard.inner)
    }
}

impl<W: Write> Write for SyncFrameWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.buffering {
            guard.buf.extend_from_slice(data);
            Ok(data.len())
        } else {
            guard.inner.write(data)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.buffering {
            Ok(())
        } else {
            guard.inner.flush()
        }
    }
}

pub struct TerminalGuard {
    pub terminal: OrbitTerminal,
    frame_writer: SyncFrameWriter<Stdout>,
    inline: bool,
    mouse_capture: bool,
}

impl TerminalGuard {
    pub fn enter(inline: bool) -> Result<Self, OrbitError> {
        install_panic_hook(inline);
        enable_raw_mode()?;
        // Probe keyboard enhancement BEFORE entering alt-screen so the terminal never sits
        // on a blank alternate screen while waiting on the capability query round-trip.
        let kitty_kb = !inline && supports_keyboard_enhancement().unwrap_or(false);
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
            if kitty_kb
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
        let frame_writer = SyncFrameWriter::new(stdout);
        let backend = CrosstermBackend::new(frame_writer.clone());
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
            frame_writer,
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
        self.frame_writer.begin_frame();
        let body_res: io::Result<()> = (|| {
            if full_clear && !inline {
                let size = terminal.size()?;
                terminal.resize(ratatui::layout::Rect::new(0, 0, size.width, size.height))?;
            }
            terminal.draw(render_fn)?;
            Ok(())
        })();
        let finish_res = self.frame_writer.finish_frame();
        body_res?;
        finish_res?;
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
        let kitty_kb = !self.inline && supports_keyboard_enhancement().unwrap_or(false);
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
            if kitty_kb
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
    fn sync_frame_writer_buffers_clear_and_frame_into_single_atomic_flush() {
        struct CountingWriter {
            writes: Vec<Vec<u8>>,
            flushes: usize,
        }
        impl Write for CountingWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.writes.push(buf.to_vec());
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.flushes += 1;
                Ok(())
            }
        }

        let mut writer = SyncFrameWriter::new(CountingWriter {
            writes: Vec::new(),
            flushes: 0,
        });
        writer.begin_frame();
        writer.write_all(b"\x1b[2J").unwrap();
        writer.flush().unwrap();
        writer.write_all(b"FRAME_BODY").unwrap();
        writer.flush().unwrap();
        // Nothing must hit the underlying writer before finish_frame().
        writer.with_inner(|inner| {
            assert!(inner.writes.is_empty());
            assert_eq!(inner.flushes, 0);
        });

        writer.finish_frame().unwrap();
        writer.with_inner(|inner| {
            assert_eq!(inner.writes.len(), 1);
            assert_eq!(inner.flushes, 1);
            assert_eq!(inner.writes[0], b"\x1b[?2026h\x1b[2JFRAME_BODY\x1b[?2026l");
        });
    }

    #[test]
    fn sync_frame_writer_closes_csi_2026_on_error_and_restores_unbuffered_mode() {
        let mut writer = SyncFrameWriter::new(Vec::<u8>::new());
        writer.begin_frame();
        writer.write_all(b"\x1b[2J").unwrap();
        // Simulate caller catching a draw error and still calling finish_frame().
        writer.finish_frame().unwrap();
        writer.write_all(b"POST").unwrap();
        writer.with_inner(|out| {
            assert!(out.starts_with(b"\x1b[?2026h\x1b[2J\x1b[?2026l"));
            assert!(out.ends_with(b"POST"));
        });
    }
}
