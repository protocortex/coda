// SPDX-License-Identifier: Apache-2.0

//! The help window: every key and command, and what the configuration adds.

use std::cell::Cell;

use aekit::tui::widgets::Window;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::chat::wrap_rows;
use crate::commands::Listed;
use crate::shortcuts::{MORE_KEYS, SHORTCUTS};
use crate::theme::{self, PALETTE};

const TITLE: &str = "Help";
const KEYS: [(&str, &str); 2] = [("↑/↓", "scroll"), ("any other key", "closes")];
const CONTENT_WIDTH: u16 = 84;
const GAP: usize = 2;

/// What a key did to the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Open,
    Close,
}

/// The fewest cells the text of a row gets beside its name.
const MIN_TEXT_WIDTH: usize = 16;

/// A line of the help before it is fitted to the window.
#[derive(Debug)]
enum Entry {
    Title(&'static str),
    Row {
        name: String,
        about: String,
        note: &'static str,
    },
    Text(String),
    Blank,
}

#[derive(Debug)]
pub(crate) struct Help {
    entries: Vec<Entry>,
    top: usize,
    /// The rows of the last draw, and the highest `top` it allows.
    page: Cell<usize>,
    last_top: Cell<usize>,
}

impl Help {
    pub(crate) fn new(commands: Vec<Listed>, setup: Vec<String>) -> Self {
        let keys = MORE_KEYS.iter().map(|(key, about)| (*key, *about));
        let chords = SHORTCUTS.iter().map(|known| (known.keys, known.about));
        let keys = keys.chain(chords).map(|(key, about)| Entry::Row {
            name: key.to_owned(),
            about: about.to_owned(),
            note: "",
        });
        let (files, built_in): (Vec<_>, Vec<_>) = commands
            .into_iter()
            .partition(|command| command.source.is_some());
        let mut entries = Vec::new();
        add_section(&mut entries, "Keys", keys);
        add_section(
            &mut entries,
            "Commands",
            built_in.into_iter().map(Entry::from),
        );
        add_section(
            &mut entries,
            "Your commands",
            files.into_iter().map(Entry::from),
        );
        add_section(&mut entries, "Setup", setup.into_iter().map(Entry::Text));
        entries.pop();
        Self {
            entries,
            top: 0,
            page: Cell::new(1),
            last_top: Cell::new(0),
        }
    }

    /// The text in rows of `width` cells, the names in a column of their own.
    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let names = self.entries.iter().map(|entry| match entry {
            Entry::Row { name, .. } => name.width(),
            _ => 0,
        });
        let column = names.max().unwrap_or(0) + GAP;
        let column = column.min(width.saturating_sub(MIN_TEXT_WIDTH));
        let bold = |color| theme::ink(color).add_modifier(Modifier::BOLD);
        let mut lines = Vec::new();
        for entry in &self.entries {
            match entry {
                Entry::Title(title) => lines.push(Line::styled(*title, bold(PALETTE.title))),
                Entry::Blank => lines.push(Line::default()),
                Entry::Text(text) => {
                    lines.extend(wrap_rows(text, width).into_iter().map(Line::from));
                }
                Entry::Row { name, about, note } => {
                    let text = if note.is_empty() {
                        about.clone()
                    } else {
                        format!("{about} ({note})")
                    };
                    let mut name = name.clone();
                    if name.width() + GAP > column {
                        lines.push(Line::styled(std::mem::take(&mut name), bold(PALETTE.hi)));
                    }
                    for row in wrap_rows(&text, width - column) {
                        let pad = " ".repeat(column - name.width());
                        let name = Span::styled(std::mem::take(&mut name), bold(PALETTE.hi));
                        lines.push(Line::from(vec![name, Span::raw(pad), Span::raw(row)]));
                    }
                }
            }
        }
        lines
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        if key.kind == KeyEventKind::Release {
            return Outcome::Open;
        }
        let top = match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.top.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.top + 1,
            KeyCode::PageUp => self.top.saturating_sub(self.page.get()),
            KeyCode::PageDown | KeyCode::Char(' ') => self.top + self.page.get(),
            KeyCode::Home => 0,
            KeyCode::End => usize::MAX,
            _ => return Outcome::Close,
        };
        self.top = top.min(self.last_top.get());
        Outcome::Open
    }

    pub(crate) fn render(&self, frame: &mut Frame, screen: Rect) {
        let width = CONTENT_WIDTH.min(screen.width.saturating_sub(Window::COLUMNS));
        let lines = self.lines(usize::from(width));
        let rows = lines.len();
        let area = Window::new(TITLE)
            .size(CONTENT_WIDTH, u16::try_from(rows).unwrap_or(u16::MAX))
            .keys(&KEYS)
            .open(frame, screen, &PALETTE);
        let page = usize::from(area.height);
        self.page.set(page.max(1));
        self.last_top.set(rows.saturating_sub(page));
        let top = self.top.min(self.last_top.get());
        let shown: Vec<Line> = lines.into_iter().skip(top).take(page).collect();
        frame.render_widget(Paragraph::new(shown), area);
    }
}

impl From<Listed> for Entry {
    fn from(command: Listed) -> Self {
        let name = format!("{} {}", command.name, command.arguments);
        Self::Row {
            name: name.trim_end().to_owned(),
            about: command.about,
            note: command.source.unwrap_or(command.keys),
        }
    }
}

/// Adds a title, its rows and a blank one, or nothing when there are no rows.
fn add_section(entries: &mut Vec<Entry>, title: &'static str, rows: impl Iterator<Item = Entry>) {
    let mut rows = rows.peekable();
    if rows.peek().is_some() {
        entries.push(Entry::Title(title));
        entries.extend(rows);
        entries.push(Entry::Blank);
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyModifiers;

    use super::*;
    use crate::commands::UserCommands;
    use crate::test_support::screen;

    fn help() -> Help {
        Help::new(UserCommands::default().listed(), Vec::new())
    }

    fn press(help: &mut Help, code: KeyCode) -> Outcome {
        help.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn draw(help: &Help, height: u16) -> String {
        screen(100, height, |frame| help.render(frame, frame.area()))
    }

    #[test]
    fn it_lists_every_shortcut_and_every_command() {
        // Arrange
        let help = help();

        // Act
        let shown = draw(&help, 60);

        // Assert
        for known in &SHORTCUTS {
            assert!(shown.contains(known.about), "{}\n{shown}", known.about);
        }
        for command in UserCommands::default().listed() {
            assert!(shown.contains(&command.name), "{}\n{shown}", command.name);
        }
    }

    #[test]
    fn arrows_scroll_a_short_screen_to_its_end_and_any_other_key_closes() {
        // Arrange
        let mut help = help();
        let first = draw(&help, 20);

        // Act
        press(&mut help, KeyCode::End);
        let last = draw(&help, 20);
        let closed = press(&mut help, KeyCode::Char('x'));

        // Assert
        assert!(!first.contains("Leave Coda"), "{first}");
        assert!(last.contains("Leave Coda"), "{last}");
        assert_eq!(closed, Outcome::Close);
    }

    #[test]
    fn a_command_that_ships_with_coda_is_not_listed_as_yours() {
        // Arrange
        let bundled = UserCommands::from_catalog(&coda_agents::Catalog::builtin()).listed();
        let help = Help::new(bundled, Vec::new());

        // Act
        let shown = draw(&help, 70);

        // Assert
        assert!(shown.contains("/audit"), "{shown}");
        assert!(!shown.contains("Your commands"), "{shown}");
    }

    #[test]
    fn a_tiny_screen_does_not_panic() {
        // Arrange
        let help = help();

        // Act / Assert
        for (width, height) in [(0, 0), (1, 1), (5, 2), (20, 3)] {
            let _ = screen(width, height, |frame| help.render(frame, frame.area()));
        }
    }
}
