// SPDX-License-Identifier: Apache-2.0

//! The command palette: a window that finds any command as the user types.

use aekit::tui::widgets::Window;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::commands::Listed;
use crate::shortcuts::{Action, SHORTCUTS};
use crate::theme::{self, PALETTE};

const TITLE: &str = "Commands";
const KEYS: [(&str, &str); 2] = [("Enter", "run"), ("Esc", "close")];
const FILTER_MARK: &str = "› ";
const FILTER_HINT: &str = "Type to find a command";
const NO_MATCH: &str = "no command matches";
const CONTENT_WIDTH: u16 = 76;
/// Rows above the list: the filter and a blank one.
const FILTER_ROWS: u16 = 2;
const MAX_ROWS: u16 = 14;
const GAP: &str = "  ";

/// What choosing a row comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Choice {
    /// Runs this line as if the user typed it.
    Run(String),
    /// Writes this in the prompt, because the command needs more.
    Complete(String),
    Act(Action),
}

/// What a key did to the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Open,
    Close,
    Chosen(Choice),
}

/// A row of a list of commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) name: String,
    about: String,
    keys: &'static str,
    pub(crate) choice: Choice,
}

impl From<Listed> for Row {
    fn from(command: Listed) -> Self {
        let choice = if command.needs_argument() {
            Choice::Complete(format!("{} ", command.name))
        } else {
            Choice::Run(command.name.clone())
        };
        Self {
            name: command.name,
            about: command.about,
            keys: command.keys,
            choice,
        }
    }
}

impl Row {
    /// The row in `width` cells, its name padded to `names` cells.
    pub(crate) fn line(&self, names: usize, width: usize, selected: bool) -> Line<'static> {
        let pad = " ".repeat(names.saturating_sub(self.name.width()));
        let used = names.max(self.name.width()) + GAP.width() + self.about.width();
        let room = width.saturating_sub(used + self.keys.width());
        let mut spans = vec![
            Span::styled(
                self.name.clone(),
                theme::ink(PALETTE.hi).add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!("{pad}{GAP}")),
            Span::styled(self.about.clone(), theme::ink(PALETTE.fg)),
        ];
        if room > 0 {
            spans.push(Span::raw(" ".repeat(room)));
            spans.push(Span::styled(self.keys, theme::quiet()));
        }
        let line = Line::from(spans);
        if selected {
            line.style(theme::selected())
        } else {
            line
        }
    }
}

/// The cells of the widest name.
pub(crate) fn widest_name<'a>(rows: impl Iterator<Item = &'a Row>) -> usize {
    rows.map(|row| row.name.width()).max().unwrap_or(0)
}

/// The first row to show so that `selected` is among `room` rows.
pub(crate) fn first_row(selected: usize, room: usize) -> usize {
    (selected + 1).saturating_sub(room)
}

#[derive(Debug)]
pub(crate) struct Palette {
    rows: Vec<Row>,
    filter: String,
    /// Index into the rows the filter keeps.
    selected: usize,
}

impl Palette {
    /// Lists `commands`, and the shortcuts that no command stands for.
    pub(crate) fn new(commands: Vec<Listed>) -> Self {
        let mut rows: Vec<Row> = commands.into_iter().map(Row::from).collect();
        let covered = |keys| rows.iter().any(|row: &Row| row.keys == keys);
        let more: Vec<Row> = SHORTCUTS
            .iter()
            .filter(|shortcut| shortcut.action != Action::Palette && !covered(shortcut.keys))
            .map(|shortcut| Row {
                name: String::new(),
                about: shortcut.about.to_owned(),
                keys: shortcut.keys,
                choice: Choice::Act(shortcut.action),
            })
            .collect();
        rows.extend(more);
        Self {
            rows,
            filter: String::new(),
            selected: 0,
        }
    }

    /// The rows that hold every word typed, the ones it names first.
    fn visible(&self) -> Vec<&Row> {
        let wanted = self.filter.to_lowercase();
        let words: Vec<&str> = wanted.split_whitespace().collect();
        let mut rows: Vec<&Row> = self
            .rows
            .iter()
            .filter(|row| {
                let text = format!("{} {}", row.name, row.about).to_lowercase();
                words.iter().all(|word| text.contains(word))
            })
            .collect();
        let typed = wanted.trim().trim_start_matches('/');
        rows.sort_by_key(|row| !row.name.trim_start_matches('/').starts_with(typed));
        rows
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        if key.kind == KeyEventKind::Release {
            return Outcome::Open;
        }
        let held = key.modifiers - KeyModifiers::SHIFT;
        let last = self.visible().len().saturating_sub(1);
        match key.code {
            KeyCode::Esc => return Outcome::Close,
            KeyCode::Char('p') if !held.is_empty() => return Outcome::Close,
            KeyCode::Enter => {
                if let Some(row) = self.visible().get(self.selected) {
                    return Outcome::Chosen(row.choice.clone());
                }
            }
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(last),
            KeyCode::Backspace => {
                self.filter.pop();
                self.selected = 0;
            }
            KeyCode::Char(ch) if held.is_empty() => {
                self.filter.push(ch);
                self.selected = 0;
            }
            _ => {}
        }
        Outcome::Open
    }

    pub(crate) fn render(&self, frame: &mut Frame, screen: Rect) {
        let visible = self.visible();
        let wanted = u16::try_from(visible.len()).unwrap_or(MAX_ROWS);
        let area = Window::new(TITLE)
            .size(CONTENT_WIDTH, wanted.clamp(1, MAX_ROWS) + FILTER_ROWS)
            .keys(&KEYS)
            .open(frame, screen, &PALETTE);
        let filter = if self.filter.is_empty() {
            Span::styled(FILTER_HINT, theme::quiet())
        } else {
            Span::styled(self.filter.clone(), theme::ink(PALETTE.title))
        };
        let mut lines = vec![
            Line::from(vec![
                Span::styled(FILTER_MARK, theme::ink(PALETTE.hi)),
                filter,
            ]),
            Line::default(),
        ];
        if visible.is_empty() {
            lines.push(Line::styled(NO_MATCH, theme::quiet()));
        }
        let room = usize::from(area.height.saturating_sub(FILTER_ROWS)).max(1);
        let names = widest_name(self.rows.iter());
        let width = usize::from(area.width);
        let first = first_row(self.selected, room);
        for (at, row) in visible.iter().enumerate().skip(first).take(room) {
            lines.push(row.line(names, width, at == self.selected));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::UserCommands;
    use crate::test_support::screen;

    fn palette() -> Palette {
        Palette::new(UserCommands::default().listed())
    }

    fn press(palette: &mut Palette, code: KeyCode) -> Outcome {
        palette.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn typed(text: &str) -> Palette {
        let mut palette = palette();
        for ch in text.chars() {
            press(&mut palette, KeyCode::Char(ch));
        }
        palette
    }

    #[test]
    fn a_command_is_found_by_its_name_first_and_runs() {
        // Arrange
        let mut palette = typed("theme");

        // Act
        let chosen = press(&mut palette, KeyCode::Enter);

        // Assert
        assert_eq!(chosen, Outcome::Chosen(Choice::Run("/theme".to_owned())));
    }

    #[test]
    fn a_command_is_found_by_what_it_does() {
        // Arrange
        let mut palette = typed("colors");

        // Act
        let chosen = press(&mut palette, KeyCode::Enter);

        // Assert
        assert_eq!(chosen, Outcome::Chosen(Choice::Run("/theme".to_owned())));
    }

    #[test]
    fn a_command_that_needs_more_goes_to_the_prompt() {
        // Arrange
        let mut palette = typed("model");

        // Act
        let chosen = press(&mut palette, KeyCode::Enter);

        // Assert
        let completed = Choice::Complete("/model ".to_owned());
        assert_eq!(chosen, Outcome::Chosen(completed));
    }

    #[test]
    fn a_shortcut_without_a_command_has_a_row_too() {
        // Arrange
        let mut palette = typed("aside");

        // Act
        let chosen = press(&mut palette, KeyCode::Enter);

        // Assert
        assert_eq!(chosen, Outcome::Chosen(Choice::Act(Action::Stash)));
    }

    #[test]
    fn each_row_shows_its_shortcut() {
        // Arrange
        let palette = typed("earlier session");

        // Act
        let shown = screen(100, 24, |frame| palette.render(frame, frame.area()));

        // Assert
        let row = shown.lines().find(|row| row.contains("/sessions")).unwrap();
        assert!(
            row.contains(crate::shortcuts::keys(Action::Sessions)),
            "{shown}"
        );
    }

    #[test]
    fn a_tiny_screen_does_not_panic() {
        // Arrange
        let palette = palette();

        // Act / Assert
        for (width, height) in [(0, 0), (1, 1), (5, 2), (20, 3)] {
            let _ = screen(width, height, |frame| palette.render(frame, frame.area()));
        }
    }
}
