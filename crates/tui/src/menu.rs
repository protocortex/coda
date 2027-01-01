// SPDX-License-Identifier: Apache-2.0

//! The commands over the prompt, listed while the user types a slash and a name.

use aekit::tui::PaletteExt;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Margin, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Block, Paragraph};

use crate::commands::Listed;
use crate::palette::{Choice, Row, first_row, widest_name};
use crate::theme::{self, PALETTE};

const SLASH: char = '/';
const MAX_ROWS: u16 = 8;
/// The empty rows over and under the list.
const EDGE: u16 = 1;
/// The list takes at most one part in so many of the screen.
const SCREEN_SHARE: u16 = 3;

/// What a key did to the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The prompt takes the key.
    Ignored,
    Used,
    Chosen(Choice),
}

#[derive(Debug, Default)]
pub(crate) struct Menu {
    /// What the rows were listed for.
    typed: String,
    rows: Vec<Row>,
    selected: usize,
}

impl Menu {
    pub(crate) fn is_open(&self) -> bool {
        !self.rows.is_empty()
    }

    /// Lists the commands that start with `text`. Once the prompt holds more
    /// than a name, or the whole name of a command, there is nothing to list.
    pub(crate) fn refresh(&mut self, text: &str, commands: impl FnOnce() -> Vec<Listed>) {
        if self.typed == text {
            return;
        }
        text.clone_into(&mut self.typed);
        self.selected = 0;
        self.rows.clear();
        if !text.starts_with(SLASH) || text.contains(char::is_whitespace) {
            return;
        }
        let commands = commands();
        if commands.iter().any(|command| command.name == text) {
            return;
        }
        self.rows = commands
            .into_iter()
            .filter(|command| command.name.starts_with(text))
            .map(Row::from)
            .collect();
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        if !key.modifiers.is_empty() {
            return Outcome::Ignored;
        }
        match key.code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(self.rows.len() - 1),
            KeyCode::Enter => return Outcome::Chosen(self.rows[self.selected].choice.clone()),
            KeyCode::Tab => {
                let text = format!("{} ", self.rows[self.selected].name);
                return Outcome::Chosen(Choice::Complete(text));
            }
            _ => return Outcome::Ignored,
        }
        Outcome::Used
    }

    /// The rows it wants on a screen `height` rows high.
    pub(crate) fn rows(&self, height: u16) -> u16 {
        if !self.is_open() {
            return 0;
        }
        u16::try_from(self.rows.len())
            .unwrap_or(MAX_ROWS)
            .min(MAX_ROWS)
            .saturating_add(2 * EDGE)
            .min(height / SCREEN_SHARE)
    }

    /// Draws the list on a ground of its own, its text `inset` cells from the sides.
    pub(crate) fn render(&self, frame: &mut Frame, area: Rect, inset: u16) {
        let ground = theme::ink(PALETTE.fg).bg(PALETTE.color(PALETTE.surface));
        frame.render_widget(Block::new().style(ground), area);
        let edge = if area.height > 2 * EDGE { EDGE } else { 0 };
        let area = area.inner(Margin::new(inset, edge));
        let room = usize::from(area.height);
        let names = widest_name(self.rows.iter());
        let lines: Vec<Line> = self
            .rows
            .iter()
            .enumerate()
            .skip(first_row(self.selected, room))
            .take(room)
            .map(|(at, row)| row.line(names, usize::from(area.width), at == self.selected))
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::commands::UserCommands;

    fn menu(text: &str) -> Menu {
        let mut menu = Menu::default();
        menu.refresh(text, || UserCommands::default().listed());
        menu
    }

    fn press(menu: &mut Menu, code: KeyCode) -> Outcome {
        menu.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn a_slash_lists_the_commands_and_letters_narrow_them() {
        // Act
        let (all, some) = (menu("/"), menu("/th"));

        // Assert
        assert!(all.rows.len() > some.rows.len());
        assert_eq!(some.rows[0].name, "/theme");
    }

    #[test]
    fn a_message_a_path_or_a_whole_name_lists_nothing() {
        for text in ["", "hello", "/usr/bin", "/theme", "/model opus"] {
            // Act
            let menu = menu(text);

            // Assert
            assert!(!menu.is_open(), "{text}");
        }
    }

    #[test]
    fn enter_runs_the_selected_command_and_tab_writes_it() {
        // Arrange
        let mut menu = menu("/res");
        press(&mut menu, KeyCode::Down);

        // Act
        let run = press(&mut menu, KeyCode::Enter);
        let written = press(&mut menu, KeyCode::Tab);

        // Assert
        let name = "/resume-at-reset".to_owned();
        assert_eq!(
            written,
            Outcome::Chosen(Choice::Complete(format!("{name} ")))
        );
        assert_eq!(run, Outcome::Chosen(Choice::Run(name)));
    }

    #[test]
    fn the_list_stands_on_the_ground_of_a_window() {
        // Arrange
        let menu = menu("/re");
        let height = menu.rows(40);
        let mut terminal = Terminal::new(TestBackend::new(60, height)).unwrap();

        // Act
        terminal
            .draw(|frame| menu.render(frame, frame.area(), 2))
            .unwrap();

        // Assert
        let corner = &terminal.backend().buffer()[(0, 0)];
        assert_eq!(corner.bg, PALETTE.color(PALETTE.surface));
    }
}
