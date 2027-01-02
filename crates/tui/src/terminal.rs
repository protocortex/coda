// SPDX-License-Identifier: Apache-2.0

//! Terminal setup and a guard that restores it however the UI ends.

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::style::Print;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use tracing::warn;

use crate::tmux::DISABLE_KEYS;

/// Switches a terminal into and out of full screen UI mode.
pub trait TerminalMode {
    /// # Errors
    /// Returns the I/O error of the terminal.
    fn enter(&mut self) -> io::Result<()>;

    /// Must be safe to call after a partial or failed [`Self::enter`].
    ///
    /// # Errors
    /// Returns the I/O error of the terminal.
    fn leave(&mut self) -> io::Result<()>;
}

/// Restores the terminal when dropped, including while a panic unwinds.
pub struct TerminalGuard<M: TerminalMode> {
    mode: M,
    active: bool,
}

impl<M: TerminalMode> TerminalGuard<M> {
    /// # Errors
    /// Returns the error of [`TerminalMode::enter`], after trying to restore.
    pub fn new(mut mode: M) -> io::Result<Self> {
        if let Err(error) = mode.enter() {
            // Entry may have half applied, so undo it before reporting.
            let _ = mode.leave();
            return Err(error);
        }
        Ok(Self { mode, active: true })
    }

    /// Restores the terminal now and reports a failure, unlike the silent drop.
    ///
    /// # Errors
    /// Returns the error of [`TerminalMode::leave`].
    pub fn restore(mut self) -> io::Result<()> {
        self.leave_once()
    }

    fn leave_once(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        self.mode.leave()
    }
}

impl<M: TerminalMode> Drop for TerminalGuard<M> {
    fn drop(&mut self) {
        if let Err(error) = self.leave_once() {
            warn!(%error, "could not restore the terminal");
        }
    }
}

/// Restores the real terminal through stdout, for the panic hook.
pub fn restore_stdout(key_flags: &Arc<AtomicBool>, tmux: bool) {
    // A panic is already under way, so a failure here has nowhere to go.
    let _ = AnsiMode::with_key_flags(io::stdout(), SystemRawMode, Arc::clone(key_flags))
        .with_tmux(tmux)
        .leave();
}

/// Takes button, drag and wheel reports in the form that has no column limit.
/// crossterm's own command also asks for every movement of the mouse, and each
/// of those would draw the screen again.
const ENABLE_MOUSE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";
const DISABLE_MOUSE: &str = "\x1b[?1006l\x1b[?1002l\x1b[?1000l";
const BEGIN_FRAME: &[u8] = b"\x1b[?2026h";
const END_FRAME: &[u8] = b"\x1b[?2026l";

/// Holds what is written until it is flushed, then writes it as one
/// synchronized update, which the terminal shows at once and not in parts.
pub struct FrameWriter<W: Write> {
    out: W,
    frame: Vec<u8>,
}

impl<W: Write> FrameWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            frame: Vec::new(),
        }
    }
}

impl<W: Write> Write for FrameWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.frame.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.frame.is_empty() {
            let frame = std::mem::take(&mut self.frame);
            self.out
                .write_all(&[BEGIN_FRAME, &frame, END_FRAME].concat())?;
        }
        self.out.flush()
    }
}

/// Runs `restore` before the previously installed panic hook, so the panic
/// message prints on the normal screen instead of vanishing with the alternate one.
pub fn install_panic_hook(restore: impl Fn() + Send + Sync + 'static) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
}

/// Raw mode is process wide, so it sits behind its own seam.
pub trait RawMode {
    /// # Errors
    /// Returns the I/O error of the terminal.
    fn enable(&mut self) -> io::Result<()>;

    /// # Errors
    /// Returns the I/O error of the terminal.
    fn disable(&mut self) -> io::Result<()>;
}

/// Switches the real terminal into raw mode.
pub struct SystemRawMode;

impl RawMode for SystemRawMode {
    fn enable(&mut self) -> io::Result<()> {
        enable_raw_mode()
    }

    fn disable(&mut self) -> io::Result<()> {
        disable_raw_mode()
    }
}

/// [`TerminalMode`] that writes the alternate screen and cursor escapes to `W`.
pub struct AnsiMode<W: Write, R: RawMode> {
    out: W,
    raw: R,
    /// Whether the key flags are pushed. A pop takes one entry off the terminal's
    /// stack, so it goes out once per push, from whichever restore comes first.
    key_flags: Arc<AtomicBool>,
    mouse: bool,
    tmux: bool,
}

impl<W: Write, R: RawMode> AnsiMode<W, R> {
    pub fn new(out: W, raw: R) -> Self {
        Self::with_key_flags(out, raw, Arc::default())
    }

    /// Shares the record of the key flag push with another mode, such as the
    /// one a panic hook restores with.
    pub fn with_key_flags(out: W, raw: R, key_flags: Arc<AtomicBool>) -> Self {
        Self {
            out,
            raw,
            key_flags,
            mouse: false,
            tmux: false,
        }
    }

    /// Asks the terminal for mouse reports as well when `mouse` is true.
    #[must_use]
    pub fn with_mouse(mut self, mouse: bool) -> Self {
        self.mouse = mouse;
        self
    }

    /// Stops on the way out the extra keys that the UI may have asked tmux for.
    #[must_use]
    pub fn with_tmux(mut self, tmux: bool) -> Self {
        self.tmux = tmux;
        self
    }

    #[must_use]
    pub fn key_flags(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.key_flags)
    }
}

impl<W: Write, R: RawMode> TerminalMode for AnsiMode<W, R> {
    fn enter(&mut self) -> io::Result<()> {
        self.raw.enable()?;
        execute!(
            self.out,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableFocusChange,
            Hide
        )?;
        if self.mouse {
            execute!(self.out, Print(ENABLE_MOUSE))?;
        }
        execute!(
            self.out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
        self.key_flags.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn leave(&mut self) -> io::Result<()> {
        // Always attempt both steps so one failure cannot leave the terminal raw.
        let keys = if self.key_flags.swap(false, Ordering::SeqCst) {
            execute!(self.out, PopKeyboardEnhancementFlags)
        } else {
            Ok(())
        };
        let tmux_keys = if self.tmux {
            execute!(self.out, Print(DISABLE_KEYS))
        } else {
            Ok(())
        };
        let screen = execute!(
            self.out,
            Print(DISABLE_MOUSE),
            Show,
            DisableFocusChange,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let raw = self.raw.disable();
        keys.and(tmux_keys).and(screen).and(raw)
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use super::*;

    const ENTER_ALT_SCREEN: &str = "\x1b[?1049h";
    const LEAVE_ALT_SCREEN: &str = "\x1b[?1049l";
    const HIDE_CURSOR: &str = "\x1b[?25l";
    const SHOW_CURSOR: &str = "\x1b[?25h";
    const ENABLE_PASTE: &str = "\x1b[?2004h";
    const DISABLE_PASTE: &str = "\x1b[?2004l";
    const PUSH_KEY_FLAGS: &str = "\x1b[>1u";
    const POP_KEY_FLAGS: &str = "\x1b[<1u";
    const ENABLE_FOCUS: &str = "\x1b[?1004h";
    const DISABLE_FOCUS: &str = "\x1b[?1004l";

    #[derive(Clone, Default)]
    struct Recording(Arc<Mutex<Vec<String>>>);

    impl Recording {
        fn push(&self, entry: &str) {
            self.0.lock().unwrap().push(entry.to_owned());
        }

        fn entries(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    /// Records every write and raw mode switch in one ordered log.
    struct RecordingWriter(Recording);

    impl Write for RecordingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.push(&String::from_utf8_lossy(buf));
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct RecordingRaw(Recording);

    impl RawMode for RecordingRaw {
        fn enable(&mut self) -> io::Result<()> {
            self.0.push("raw:on");
            Ok(())
        }

        fn disable(&mut self) -> io::Result<()> {
            self.0.push("raw:off");
            Ok(())
        }
    }

    fn guard(log: &Recording) -> TerminalGuard<AnsiMode<RecordingWriter, RecordingRaw>> {
        let mode = AnsiMode::new(RecordingWriter(log.clone()), RecordingRaw(log.clone()));
        TerminalGuard::new(mode).unwrap()
    }

    fn joined(log: &Recording) -> String {
        log.entries().concat()
    }

    #[test]
    fn creating_the_guard_enters_raw_mode_and_the_alternate_screen() {
        // Arrange
        let log = Recording::default();

        // Act
        let _guard = guard(&log);

        // Assert
        let entries = log.entries();
        assert_eq!(entries.first().map(String::as_str), Some("raw:on"));
        let written = joined(&log);
        assert!(written.contains(ENTER_ALT_SCREEN), "{written:?}");
        assert!(written.contains(HIDE_CURSOR), "{written:?}");
        assert!(!written.contains(LEAVE_ALT_SCREEN), "{written:?}");
    }

    #[test]
    fn the_guard_turns_bracketed_paste_on_and_restores_it_on_exit() {
        // Arrange
        let log = Recording::default();
        let guard = guard(&log);
        let entered = joined(&log);

        // Act
        guard.restore().unwrap();

        // Assert
        let written = joined(&log);
        assert!(entered.contains(ENABLE_PASTE), "{entered:?}");
        assert!(!entered.contains(DISABLE_PASTE), "{entered:?}");
        assert_eq!(written.matches(DISABLE_PASTE).count(), 1, "{written:?}");
    }

    #[test]
    fn the_guard_asks_for_disambiguated_keys_and_gives_them_back_on_exit() {
        // Arrange
        let log = Recording::default();
        let guard = guard(&log);
        let entered = joined(&log);

        // Act
        guard.restore().unwrap();

        // Assert
        let written = joined(&log);
        assert!(entered.contains(PUSH_KEY_FLAGS), "{entered:?}");
        assert!(!entered.contains(POP_KEY_FLAGS), "{entered:?}");
        assert_eq!(written.matches(POP_KEY_FLAGS).count(), 1, "{written:?}");
    }

    #[test]
    fn a_second_leave_does_not_pop_the_key_flags_again_and_a_leave_without_a_push_pops_none() {
        // Arrange
        let log = Recording::default();
        let flag = Arc::new(AtomicBool::new(false));
        let mut mode = AnsiMode::with_key_flags(
            RecordingWriter(log.clone()),
            RecordingRaw(log.clone()),
            Arc::clone(&flag),
        );
        mode.leave().unwrap();
        let before_push = joined(&log);
        mode.enter().unwrap();

        // Act
        mode.leave().unwrap();
        let hook = AnsiMode::with_key_flags(
            RecordingWriter(log.clone()),
            RecordingRaw(log.clone()),
            Arc::clone(&flag),
        )
        .leave();

        // Assert
        hook.unwrap();
        assert!(!before_push.contains(POP_KEY_FLAGS), "{before_push:?}");
        assert_eq!(joined(&log).matches(POP_KEY_FLAGS).count(), 1);
    }

    #[test]
    fn the_guard_asks_for_focus_reports_and_stops_asking_on_exit() {
        // Arrange
        let log = Recording::default();
        let guard = guard(&log);
        let entered = joined(&log);

        // Act
        guard.restore().unwrap();

        // Assert
        let written = joined(&log);
        assert!(entered.contains(ENABLE_FOCUS), "{entered:?}");
        assert!(!entered.contains(DISABLE_FOCUS), "{entered:?}");
        assert_eq!(written.matches(DISABLE_FOCUS).count(), 1, "{written:?}");
    }

    #[test]
    fn leaving_stops_the_extra_keys_only_in_tmux() {
        // Arrange
        let (outside, inside) = (Recording::default(), Recording::default());
        let mode = |log: &Recording| {
            AnsiMode::new(RecordingWriter(log.clone()), RecordingRaw(log.clone()))
        };

        // Act
        drop(TerminalGuard::new(mode(&outside)).unwrap());
        drop(TerminalGuard::new(mode(&inside).with_tmux(true)).unwrap());

        // Assert
        assert!(!joined(&outside).contains(DISABLE_KEYS));
        assert!(joined(&inside).contains(DISABLE_KEYS));
    }

    #[test]
    fn mouse_reports_are_asked_for_only_when_wanted_and_always_stopped_on_exit() {
        // Arrange
        let (without, with) = (Recording::default(), Recording::default());
        let mode = |log: &Recording| {
            AnsiMode::new(RecordingWriter(log.clone()), RecordingRaw(log.clone()))
        };

        // Act
        drop(TerminalGuard::new(mode(&without)).unwrap());
        drop(TerminalGuard::new(mode(&with).with_mouse(true)).unwrap());

        // Assert
        assert!(!joined(&without).contains(ENABLE_MOUSE));
        assert!(joined(&with).contains(ENABLE_MOUSE));
        assert!(joined(&without).contains(DISABLE_MOUSE));
        assert!(joined(&with).contains(DISABLE_MOUSE));
    }

    #[test]
    fn a_frame_reaches_the_terminal_as_one_synchronized_update() {
        // Arrange
        let mut out = Vec::new();
        let mut writer = FrameWriter::new(&mut out);

        // Act
        writer.write_all(b"one").unwrap();
        writer.write_all(b"two").unwrap();
        writer.flush().unwrap();
        writer.flush().unwrap();

        // Assert
        assert_eq!(out, b"\x1b[?2026honetwo\x1b[?2026l");
    }

    #[test]
    fn dropping_the_guard_restores_the_terminal() {
        // Arrange
        let log = Recording::default();
        let guard = guard(&log);

        // Act
        drop(guard);

        // Assert
        let written = joined(&log);
        assert!(written.ends_with("raw:off"), "{written:?}");
        assert!(written.contains(SHOW_CURSOR), "{written:?}");
        assert!(written.contains(LEAVE_ALT_SCREEN), "{written:?}");
    }

    #[test]
    fn restoring_explicitly_restores_exactly_once() {
        // Arrange
        let log = Recording::default();
        let guard = guard(&log);

        // Act
        guard.restore().unwrap();

        // Assert
        let written = joined(&log);
        assert_eq!(written.matches(LEAVE_ALT_SCREEN).count(), 1, "{written:?}");
        assert_eq!(written.matches("raw:off").count(), 1, "{written:?}");
    }

    #[test]
    fn a_panic_while_the_guard_is_alive_still_restores_the_terminal() {
        // Arrange
        let log = Recording::default();

        // Act
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let _guard = guard(&log);
            panic!("ui crashed");
        }));

        // Assert
        assert!(outcome.is_err());
        let written = joined(&log);
        assert!(written.contains(LEAVE_ALT_SCREEN), "{written:?}");
        assert!(written.ends_with("raw:off"), "{written:?}");
    }

    #[test]
    fn the_panic_hook_restores_the_terminal_before_the_previous_hook_prints() {
        // Arrange
        let log = Recording::default();
        let original = std::panic::take_hook();
        let previous_log = log.clone();
        std::panic::set_hook(Box::new(move |_| previous_log.push("previous hook")));
        let restore_log = log.clone();
        install_panic_hook(move || {
            let mut mode = AnsiMode::new(
                RecordingWriter(restore_log.clone()),
                RecordingRaw(restore_log.clone()),
            );
            mode.leave().unwrap();
        });

        // Act
        let outcome = catch_unwind(|| panic!("ui crashed"));
        std::panic::set_hook(original);

        // Assert
        assert!(outcome.is_err());
        let entries = log.entries();
        assert_eq!(entries.last().map(String::as_str), Some("previous hook"));
        let written = joined(&log);
        assert!(written.contains(LEAVE_ALT_SCREEN), "{written:?}");
        assert!(written.contains("raw:off"), "{written:?}");
    }

    struct FailingEnter(Recording);

    impl TerminalMode for FailingEnter {
        fn enter(&mut self) -> io::Result<()> {
            Err(io::Error::other("no tty"))
        }

        fn leave(&mut self) -> io::Result<()> {
            self.0.push("left");
            Ok(())
        }
    }

    #[test]
    fn a_failed_entry_restores_before_reporting_the_error() {
        // Arrange
        let log = Recording::default();

        // Act
        let result = TerminalGuard::new(FailingEnter(log.clone()));

        // Assert
        assert!(result.is_err());
        assert_eq!(log.entries(), ["left"]);
    }
}
