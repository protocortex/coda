// SPDX-License-Identifier: Apache-2.0

//! The shortcuts of the terminal UI, and how a key chord is written: with the
//! symbols of the Mac keyboard on a Mac, and with the names of the keys elsewhere.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Text with the chord of Control and `$key` in it, such as `⌃K` or `Ctrl+K`.
macro_rules! ctrl {
    ($key:literal) => {
        crate::shortcuts::ctrl!("", $key, "")
    };
    ($before:literal, $key:literal, $after:literal) => {
        if cfg!(target_os = "macos") {
            concat!($before, "⌃", $key, $after)
        } else {
            concat!($before, "Ctrl+", $key, $after)
        }
    };
}
pub(crate) use ctrl;

/// What a shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Palette,
    Sessions,
    Diff,
    Details,
    Stash,
    Quit,
}

/// A letter that does something while Control is down.
pub(crate) struct Shortcut {
    letter: char,
    pub(crate) action: Action,
    /// The chord as the user reads it.
    pub(crate) keys: &'static str,
    pub(crate) about: &'static str,
}

/// Every shortcut. The keys, the palette and the help window all read this list.
pub(crate) const SHORTCUTS: [Shortcut; 6] = [
    Shortcut {
        letter: 'p',
        action: Action::Palette,
        keys: ctrl!("P"),
        about: "Find a command",
    },
    Shortcut {
        letter: 'r',
        action: Action::Sessions,
        keys: ctrl!("R"),
        about: "Go back to an earlier session",
    },
    Shortcut {
        letter: 'g',
        action: Action::Diff,
        keys: ctrl!("G"),
        about: "Show what the last turn changed",
    },
    Shortcut {
        letter: 'o',
        action: Action::Details,
        keys: ctrl!("O"),
        about: "Expand or cut the newest long entry",
    },
    Shortcut {
        letter: 's',
        action: Action::Stash,
        keys: ctrl!("S"),
        about: "Put the message aside, or bring it back",
    },
    Shortcut {
        letter: 'd',
        action: Action::Quit,
        keys: ctrl!("D"),
        about: "Quit, when the message is empty",
    },
];

/// The keys that edit the message and move the view, for the help window.
pub(crate) const MORE_KEYS: [(&str, &str); 12] = [
    ("/", "List the commands"),
    ("@", "Add a file: type part of its path, then Tab"),
    ("?", "Show this help, when the message is empty"),
    ("Enter", "Send the message"),
    ("Shift-Enter", "Start a new line"),
    ("Up, Down", "Go through earlier messages"),
    ("Esc", "Close a window, or clear the message"),
    (ctrl!("C"), "Stop the turn, or press twice to quit"),
    (
        ctrl!("", "A", ", E"),
        "Go to the start or the end of the line",
    ),
    (
        ctrl!("", "U", ", K, W"),
        "Delete to the start, to the end, or a word",
    ),
    ("PgUp, PgDn", "Move the conversation by half a screen"),
    (
        ctrl!("", "Home", ", End"),
        "Go to the first or the newest row",
    ),
];

/// The shortcut `key` stands for. Command works like Control where the
/// terminal passes it on, except for quitting.
pub(crate) fn action(key: &KeyEvent) -> Option<Action> {
    let KeyCode::Char(letter) = key.code else {
        return None;
    };
    let letter = letter.to_ascii_lowercase();
    let found = SHORTCUTS
        .iter()
        .find(|shortcut| shortcut.letter == letter)?
        .action;
    let modifiers = key.modifiers;
    let held = modifiers.contains(KeyModifiers::CONTROL)
        || (modifiers.contains(KeyModifiers::SUPER) && found != Action::Quit);
    (held && !modifiers.contains(KeyModifiers::ALT)).then_some(found)
}

/// The chord of `wanted`, for a list that shows it.
pub(crate) fn keys(wanted: Action) -> &'static str {
    SHORTCUTS
        .iter()
        .find(|shortcut| shortcut.action == wanted)
        .map_or("", |shortcut| shortcut.keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_reads_as_the_system_writes_it() {
        // Act
        let hint = ctrl!("press ", "K", " now");

        // Assert
        if cfg!(target_os = "macos") {
            assert_eq!(hint, "press ⌃K now");
        } else {
            assert_eq!(hint, "press Ctrl+K now");
        }
    }

    fn press(letter: char, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(letter), modifiers)
    }

    #[test]
    fn control_and_command_reach_the_same_shortcut() {
        // Act
        let control = action(&press('p', KeyModifiers::CONTROL));
        let command = action(&press('P', KeyModifiers::SUPER | KeyModifiers::SHIFT));

        // Assert
        assert_eq!(control, Some(Action::Palette));
        assert_eq!(command, Some(Action::Palette));
    }

    #[test]
    fn command_d_does_not_quit_and_a_plain_letter_is_no_shortcut() {
        // Act
        let command = action(&press('d', KeyModifiers::SUPER));
        let plain = action(&press('p', KeyModifiers::NONE));

        // Assert
        assert_eq!((command, plain), (None, None));
    }

    #[test]
    fn no_shortcut_takes_a_letter_that_edits_the_message() {
        // Arrange
        const EDITING: &str = "abefjkuw";

        // Act
        let taken: Vec<char> = SHORTCUTS
            .iter()
            .map(|shortcut| shortcut.letter)
            .filter(|letter| EDITING.contains(*letter))
            .collect();

        // Assert
        assert!(taken.is_empty(), "{taken:?}");
    }
}
