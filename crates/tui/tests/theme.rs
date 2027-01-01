// SPDX-License-Identifier: Apache-2.0

//! Switching the theme, in a process of its own because the theme is one for
//! the whole program.

use coda_tui::app::App;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;

fn ground(app: &App) -> Color {
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal.draw(|frame| app.render(frame)).unwrap();
    terminal.backend().buffer()[(0, 0)].bg
}

fn type_line(app: &mut App, line: &str) {
    for ch in line.chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
}

#[test]
fn a_named_theme_changes_the_colors_at_once() {
    // Arrange
    let mut app = App::new();
    type_line(&mut app, "/theme default");
    let dark = ground(&app);

    // Act
    type_line(&mut app, "/theme light");

    // Assert
    if std::env::var_os("NO_COLOR").is_none() {
        assert_ne!(ground(&app), dark);
    }
}
