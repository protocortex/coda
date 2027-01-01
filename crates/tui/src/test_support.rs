// SPDX-License-Identifier: Apache-2.0

//! Helpers that draw onto a `TestBackend` and read the screen back as text.

use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Cell;
use ratatui::style::Modifier;
use ratatui::widgets::Paragraph;

/// Draws with `render` on a `width` by `height` screen and returns its rows joined by newlines.
pub fn screen(width: u16, height: u16, render: impl FnOnce(&mut Frame)) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(render).unwrap();
    let buffer = terminal.backend().buffer().clone();
    buffer
        .content()
        .chunks(usize::from(width).max(1))
        .map(|row| row.iter().map(Cell::symbol).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Opens a window with `render` over a screen of bold text and returns a cell the window leaves in view.
pub fn cell_behind(render: impl FnOnce(&mut Frame)) -> Cell {
    const WIDTH: u16 = 120;
    const HEIGHT: u16 = 24;
    let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).unwrap();
    terminal
        .draw(|frame| {
            frame.render_widget(
                Paragraph::new("text behind").style(Modifier::BOLD),
                frame.area(),
            );
            render(frame);
        })
        .unwrap();
    terminal.backend().buffer()[(0, 0)].clone()
}
