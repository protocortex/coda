// SPDX-License-Identifier: Apache-2.0

//! A selection over drawn rows, and the text it holds.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Marks that surround a word without being part of it, as in `(src/lib.rs),`.
const OPENING: &[char] = &['(', '[', '{', '<', '"', '\'', '`'];
const CLOSING: &[char] = &[
    ')', ']', '}', '>', '"', '\'', '`', ',', '.', ';', ':', '!', '?',
];

/// A cell of the drawn text: a row counted from the oldest one, and a column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub row: usize,
    pub column: usize,
}

/// The cells between two points, both included, in reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: Point,
    pub head: Point,
}

impl Selection {
    #[must_use]
    pub fn ordered(&self) -> (Point, Point) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// The first and last selected column of `row`; the last is `usize::MAX`
    /// when the selection goes on in the next row.
    #[must_use]
    pub fn columns(&self, row: usize) -> Option<(usize, usize)> {
        let (start, end) = self.ordered();
        (start.row..=end.row).contains(&row).then(|| {
            let first = if row == start.row { start.column } else { 0 };
            let last = if row == end.row {
                end.column
            } else {
                usize::MAX
            };
            (first, last)
        })
    }
}

/// Each grapheme cluster of `text` with its first and last column.
fn cells(text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    text.graphemes(true).scan(0, |column, cluster| {
        let first = *column;
        *column += cluster.width();
        Some((first, column.saturating_sub(1).max(first), cluster))
    })
}

/// The part of `text` in the columns `first` to `last`. A wide character that
/// is half inside counts.
#[must_use]
pub fn slice(text: &str, (first, last): (usize, usize)) -> String {
    cells(text)
        .filter(|(start, end, _)| *end >= first && *start <= last)
        .map(|(_, _, cluster)| cluster)
        .collect()
}

/// The first and last column of the word at `column`, or `None` on a space.
#[must_use]
pub fn word_columns(text: &str, column: usize) -> Option<(usize, usize)> {
    let cells: Vec<_> = cells(text).collect();
    let blank = |at: usize| cells[at].2.trim().is_empty();
    let at = cells
        .iter()
        .position(|(start, end, _)| (*start..=*end).contains(&column))?;
    if blank(at) {
        return None;
    }
    let first = (0..at).rev().find(|&i| blank(i)).map_or(0, |i| i + 1);
    let last = (at..cells.len()).find(|&i| blank(i)).unwrap_or(cells.len()) - 1;
    let marks = |set: &[char], i: usize| cells[i].2.chars().all(|ch| set.contains(&ch));
    let trimmed_first = (first..at).find(|&i| !marks(OPENING, i)).unwrap_or(at);
    let trimmed_last = (at + 1..=last)
        .rev()
        .find(|&i| !marks(CLOSING, i))
        .unwrap_or(at);
    Some((cells[trimmed_first].0, cells[trimmed_last].1))
}

/// For each of `rows`, the white space that wrapping removed before it, or
/// `None` when the row starts a line of its own. `lines` is the same text
/// drawn without wrapping. A row that does not match it starts a line.
#[must_use]
pub fn joins(rows: &[String], lines: &[String]) -> Vec<Option<String>> {
    let mut next = 0;
    let mut rest = "";
    rows.iter()
        .map(|row| {
            let wanted = row.trim();
            let ahead = rest.trim_start();
            if !wanted.is_empty()
                && let Some(after) = ahead.strip_prefix(wanted)
            {
                let gap = rest[..rest.len() - ahead.len()].to_owned();
                rest = after;
                return Some(gap);
            }
            let found = lines[next..]
                .iter()
                .position(|line| line.trim_start().starts_with(wanted));
            if let Some(skipped) = found {
                rest = &lines[next + skipped].trim_start()[wanted.len()..];
                next += skipped + 1;
            }
            None
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(rows: &[&str]) -> Vec<String> {
        rows.iter().map(|&row| row.to_owned()).collect()
    }

    #[test]
    fn a_selection_made_upward_covers_the_same_cells() {
        // Arrange
        let low = Point { row: 1, column: 4 };
        let high = Point { row: 3, column: 2 };

        // Act
        let selection = Selection {
            anchor: high,
            head: low,
        };

        // Assert
        let columns: Vec<_> = (0..5).map(|row| selection.columns(row)).collect();
        assert_eq!(
            columns,
            [
                None,
                Some((4, usize::MAX)),
                Some((0, usize::MAX)),
                Some((0, 2)),
                None
            ]
        );
    }

    #[test]
    fn a_wide_character_half_inside_the_selection_is_taken() {
        // Act / Assert
        assert_eq!(slice("a\u{4e2d}b", (2, 2)), "\u{4e2d}");
        assert_eq!(slice("abc", (1, usize::MAX)), "bc");
    }

    #[test]
    fn a_word_keeps_its_path_and_leaves_the_marks_around_it() {
        // Arrange
        let text = "see (src/lib.rs:12), ok";

        // Act
        let word = word_columns(text, 8).unwrap();

        // Assert
        assert_eq!(slice(text, word), "src/lib.rs:12");
        assert_eq!(word_columns(text, 3), None);
        assert_eq!(word_columns(text, 99), None);
    }

    #[test]
    fn wrapped_rows_join_with_the_space_that_wrapping_removed() {
        // Arrange
        let rows = owned(&["one two", "three", "abcd", "efgh", "", "last"]);
        let lines = owned(&["one two three", "abcdefgh", "", "last"]);

        // Act
        let joins = joins(&rows, &lines);

        // Assert
        let expected = [None, Some(" "), None, Some(""), None, None];
        assert_eq!(joins, expected.map(|gap| gap.map(str::to_owned)));
    }

    #[test]
    fn a_row_that_matches_no_line_starts_a_line_and_later_rows_still_match() {
        // Arrange
        let rows = owned(&["| a |", "x y", "z"]);
        let lines = owned(&["|  a  |", "x y z"]);

        // Act
        let joins = joins(&rows, &lines);

        // Assert
        assert_eq!(joins, [None, None, Some(" ".to_owned())]);
    }
}
