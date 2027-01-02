// SPDX-License-Identifier: Apache-2.0

//! The window that says what the tmux setup changes, and asks first.

use aekit::tui::widgets::Window;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use crate::chat::wrap_rows;
use crate::theme::{self, PALETTE};
use crate::tmux::{Applied, CONFIG, Edit, Tmux, TmuxError};

const TITLE: &str = "Set up tmux";
const KEYS: [(&str, &str); 2] = [("y", "set it up"), ("Esc", "not now")];
const CONTENT_WIDTH: u16 = 84;

/// What a key did to the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Open,
    Close,
    Agreed,
}

#[derive(Debug)]
pub(crate) struct TmuxSetup {
    text: Vec<String>,
    /// The text whole, which a small screen may not have room for.
    settings: Vec<&'static str>,
}

impl TmuxSetup {
    /// # Errors
    /// Returns [`TmuxError`] when the user's tmux config cannot be read.
    pub(crate) fn new(tmux: &Tmux) -> Result<Self, TmuxError> {
        let config = tmux.short(tmux.config());
        let edit = match tmux.edit()? {
            Edit::Add(path) => {
                let path = tmux.short(&path);
                format!(
                    "• Adds one line to {path}, which loads that file. A copy of yours stays beside it."
                )
            }
            Edit::Present(path) => {
                format!("• {} loads that file already.", tmux.short(&path))
            }
            Edit::ByHand(path) => format!(
                "• Leaves {} alone, because it is a link. Coda shows you the line to add to it.",
                tmux.short(&path)
            ),
        };
        Ok(Self {
            text: vec![
                "tmux does not tell Coda about keys such as Shift+Enter. This setup:".to_owned(),
                String::new(),
                format!("• Writes the settings below to {config}."),
                "• Loads them into the running tmux. They hold for every pane until tmux stops."
                    .to_owned(),
                edit,
                String::new(),
            ],
            settings: CONFIG.lines().collect(),
        })
    }

    pub(crate) fn handle_key(key: KeyEvent) -> Outcome {
        let plain = (key.modifiers - KeyModifiers::SHIFT).is_empty();
        match key.code {
            _ if key.kind == KeyEventKind::Release || !plain => Outcome::Open,
            KeyCode::Char('y' | 'Y') => Outcome::Agreed,
            KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') => Outcome::Close,
            _ => Outcome::Open,
        }
    }

    pub(crate) fn render(&self, frame: &mut Frame, screen: Rect) {
        let width = CONTENT_WIDTH.min(screen.width.saturating_sub(Window::COLUMNS));
        let wrap = |text: &str| wrap_rows(text, usize::from(width));
        let text = self.text.iter().flat_map(|text| wrap(text)).map(Line::from);
        let settings = self.settings.iter().flat_map(|text| wrap(text));
        let lines: Vec<Line> = text
            .chain(settings.map(|row| Line::styled(row, theme::quiet())))
            .collect();
        let area = Window::new(TITLE)
            .size(
                CONTENT_WIDTH,
                u16::try_from(lines.len()).unwrap_or(u16::MAX),
            )
            .keys(&KEYS)
            .open(frame, screen, &PALETTE);
        frame.render_widget(Paragraph::new(lines), area);
    }
}

/// What to tell the user once the setup is done.
pub(crate) fn report(tmux: &Tmux, applied: &Applied) -> Vec<String> {
    let mut lines = vec![match &applied.edit {
        Edit::Add(path) => {
            let path = tmux.short(path);
            let copy = applied.backup.as_deref().map_or_else(String::new, |copy| {
                format!(" The old file is in {}.", tmux.short(copy))
            });
            format!("tmux is set up, and {path} loads the settings from now on.{copy}")
        }
        Edit::Present(_) => "tmux is set up.".to_owned(),
        Edit::ByHand(path) => format!(
            "tmux is set up until it stops. To keep the settings, add this line to {}: {}",
            tmux.short(path),
            tmux.line().unwrap_or_default()
        ),
    }];
    if applied.reattach {
        lines.push("Detach from tmux and attach again for the keys to work.".to_owned());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::screen;
    use crate::tmux::tests::Rig;

    #[test]
    fn the_window_names_the_file_it_changes_and_shows_every_setting() {
        // Arrange
        let rig = Rig::new();
        let setup = TmuxSetup::new(&rig.tmux).unwrap();

        // Act
        let shown = screen(120, 40, |frame| setup.render(frame, frame.area()));

        // Assert
        assert!(shown.contains("Adds one line to ~/.tmux.conf"), "{shown}");
        for setting in CONFIG.lines() {
            assert!(shown.contains(setting), "{setting}\n{shown}");
        }
    }

    #[test]
    fn a_linked_config_gets_the_line_to_add_by_hand() {
        // Arrange
        let rig = Rig::new();
        std::fs::write(rig.path("dotfile"), "").unwrap();
        std::os::unix::fs::symlink(rig.path("dotfile"), rig.path("home/.tmux.conf")).unwrap();

        // Act
        let applied = rig.tmux.apply().unwrap();
        let told = report(&rig.tmux, &applied).join("\n");

        // Assert
        assert!(told.contains(&rig.tmux.line().unwrap()), "{told}");
    }

    #[test]
    fn only_y_agrees_and_a_chord_does_nothing() {
        // Arrange
        let press = |code, modifiers| TmuxSetup::handle_key(KeyEvent::new(code, modifiers));

        // Act
        let outcomes = [
            press(KeyCode::Char('y'), KeyModifiers::NONE),
            press(KeyCode::Char('y'), KeyModifiers::CONTROL),
            press(KeyCode::Enter, KeyModifiers::NONE),
            press(KeyCode::Esc, KeyModifiers::NONE),
        ];

        // Assert
        let expected = [
            Outcome::Agreed,
            Outcome::Open,
            Outcome::Open,
            Outcome::Close,
        ];
        assert_eq!(outcomes, expected);
    }
}
