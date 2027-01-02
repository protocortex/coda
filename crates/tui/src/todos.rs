// SPDX-License-Identifier: Apache-2.0

//! The model's todo list as the lines drawn above the prompt.

use aekit::tui::glyphs::Glyphs;
use aekit::tui::widgets::{Step, checklist};
use coda_protocol::events::{TodoItem, TodoStatus};
use ratatui::text::Line;

use crate::permission::sanitize_line;
use crate::theme::PALETTE;

/// Most item lines drawn; the rest are counted in one more line.
pub const MAX_ROWS: usize = 6;

/// The lines for `items`, one per item up to [`MAX_ROWS`] and then one that
/// counts the rest. Empty when there are no items.
#[must_use]
pub fn lines(items: &[TodoItem]) -> Vec<Line<'static>> {
    let texts: Vec<String> = items.iter().map(|item| sanitize_line(&item.text)).collect();
    let steps: Vec<(Step, &str)> = items
        .iter()
        .zip(&texts)
        .map(|(item, text)| {
            let step = match item.status {
                TodoStatus::Pending => Step::Pending,
                TodoStatus::InProgress => Step::Active,
                TodoStatus::Done => Step::Done,
            };
            (step, text.as_str())
        })
        .collect();
    checklist(&steps, MAX_ROWS, Glyphs::Narrow, &PALETTE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u32, text: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            id,
            text: text.to_owned(),
            status,
        }
    }

    fn drawn(items: &[TodoItem]) -> Vec<String> {
        lines(items).iter().map(ToString::to_string).collect()
    }

    #[test]
    fn each_item_is_one_line_marked_by_its_status() {
        let items = [
            item(1, "plan", TodoStatus::Done),
            item(2, "build", TodoStatus::InProgress),
            item(3, "ship", TodoStatus::Pending),
        ];

        assert_eq!(drawn(&items), ["✓ plan", "● build", "○ ship"]);
    }

    #[test]
    fn a_long_list_is_cut_and_the_rest_counted() {
        let items: Vec<TodoItem> = (1..=9)
            .map(|id| item(id, "step", TodoStatus::Pending))
            .collect();

        let drawn = drawn(&items);

        assert_eq!(drawn.len(), MAX_ROWS + 1);
        assert_eq!(drawn[MAX_ROWS], "... and 3 more");
    }

    #[test]
    fn control_bytes_in_an_item_never_reach_the_screen() {
        let items = [item(1, "red\u{1b}[31m\ntext", TodoStatus::Pending)];

        let drawn = drawn(&items);

        assert!(!drawn[0].chars().any(char::is_control), "{drawn:?}");
    }

    #[test]
    fn no_items_draw_nothing() {
        assert_eq!(drawn(&[]), Vec::<String>::new());
    }
}
