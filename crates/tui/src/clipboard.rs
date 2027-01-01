// SPDX-License-Identifier: Apache-2.0

//! Puts text on the user's clipboard: through the desktop's own program on a
//! local session, and through the terminal otherwise.

use std::io::{self, Write};
use std::process::{Child, Command, Stdio};
use std::thread;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use tracing::warn;

const OSC52_PREFIX: &str = "\x1b]52;c;";
const OSC_END: char = '\u{7}';
/// Variables that are set when the user is on another machine than Coda.
const REMOTE_VARIABLES: [&str; 2] = ["SSH_CONNECTION", "SSH_TTY"];

const PBCOPY: Clipboard = Clipboard::Program("pbcopy", &[]);
const WAYLAND: Clipboard = Clipboard::Program("wl-copy", &[]);
const X11: Clipboard = Clipboard::Program("xclip", &["-selection", "clipboard"]);
/// By default tmux ignores a program's own clipboard sequence, and `-w` makes
/// tmux send one to the outer terminal itself.
const TMUX: Clipboard = Clipboard::Program("tmux", &["load-buffer", "-w", "-"]);

/// How copied text reaches the clipboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Clipboard {
    /// The OSC 52 sequence, which a terminal may ignore without saying so.
    #[default]
    Terminal,
    /// A program that reads the text on standard input, with its arguments.
    Program(&'static str, &'static [&'static str]),
}

/// Where the text went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Copied {
    ToProgram,
    /// Nothing tells whether the terminal took it.
    ToTerminal,
}

impl Clipboard {
    /// Picks the way for the environment `variable` reads.
    #[must_use]
    pub fn detect(variable: impl Fn(&str) -> Option<String>, macos: bool) -> Self {
        let set = |name: &str| variable(name).is_some_and(|value| !value.is_empty());
        if !REMOTE_VARIABLES.into_iter().any(set) {
            if macos {
                return PBCOPY;
            }
            if set("WAYLAND_DISPLAY") {
                return WAYLAND;
            }
            if set("DISPLAY") {
                return X11;
            }
        }
        if set("TMUX") { TMUX } else { Self::Terminal }
    }

    /// Copies `text`, asking the terminal on `out` when there is no program to run.
    ///
    /// # Errors
    /// Returns the error of writing to `out`.
    pub fn copy(self, text: &str, out: &mut impl Write) -> io::Result<Copied> {
        if let Self::Program(program, arguments) = self {
            match start(program, arguments) {
                Ok(child) => {
                    feed(child, program, text.to_owned());
                    return Ok(Copied::ToProgram);
                }
                Err(error) => warn!(%error, program, "could not start the clipboard program"),
            }
        }
        write!(out, "{OSC52_PREFIX}{}{OSC_END}", STANDARD.encode(text))?;
        out.flush()?;
        Ok(Copied::ToTerminal)
    }
}

fn start(program: &str, arguments: &[&str]) -> io::Result<Child> {
    Command::new(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// Hands `text` over on a thread, because a program that does not read would
/// otherwise stop the UI.
fn feed(mut child: Child, program: &'static str, text: String) {
    thread::spawn(move || {
        let written = child
            .stdin
            .take()
            .map_or(Ok(()), |mut input| input.write_all(text.as_bytes()));
        match written.and_then(|()| child.wait()) {
            Ok(status) if status.success() => {}
            Ok(status) => warn!(%status, program, "the clipboard program failed"),
            Err(error) => warn!(%error, program, "the clipboard program failed"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(set: &[&str], macos: bool) -> Clipboard {
        Clipboard::detect(
            |name| set.contains(&name).then(|| "value".to_owned()),
            macos,
        )
    }

    #[test]
    fn a_local_session_uses_the_program_of_its_desktop() {
        // Act / Assert
        assert_eq!(detect(&["TMUX"], true), PBCOPY);
        assert_eq!(detect(&["WAYLAND_DISPLAY", "DISPLAY"], false), WAYLAND);
        assert_eq!(detect(&["DISPLAY"], false), X11);
    }

    #[test]
    fn a_remote_session_goes_through_tmux_or_the_terminal() {
        // Act / Assert
        assert_eq!(detect(&["SSH_TTY", "TMUX"], true), TMUX);
        assert_eq!(
            detect(&["SSH_CONNECTION", "DISPLAY"], false),
            Clipboard::Terminal
        );
        assert_eq!(detect(&[], false), Clipboard::Terminal);
    }

    #[test]
    fn the_terminal_gets_the_text_encoded_in_one_sequence() {
        // Arrange
        let mut out = Vec::new();

        // Act
        let copied = Clipboard::Terminal.copy("a\u{7}b", &mut out).unwrap();

        // Assert
        assert_eq!(copied, Copied::ToTerminal);
        assert_eq!(out, b"\x1b]52;c;YQdi\x07");
    }

    #[test]
    fn a_missing_program_falls_back_to_the_terminal() {
        // Arrange
        let mut out = Vec::new();
        let missing = Clipboard::Program("coda-no-such-clipboard-program", &[]);

        // Act
        let copied = missing.copy("x", &mut out).unwrap();

        // Assert
        assert_eq!(copied, Copied::ToTerminal);
        assert_eq!(out, b"\x1b]52;c;eA==\x07");
    }
}
