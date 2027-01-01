// SPDX-License-Identifier: Apache-2.0

//! Splits a definition file into its YAML header and its markdown body.

/// The line that opens and closes the header. Claude Code uses the same line.
pub(crate) const FENCE: &str = "---";
/// The fence of the TOML headers that earlier Coda versions read.
pub(crate) const RETIRED_FENCE: &str = "+++";
const BYTE_ORDER_MARK: char = '\u{feff}';

/// Returns the header text and the body, or `None` when the file does not
/// start with a fence line or never closes it.
pub(crate) fn split(text: &str) -> Option<(&str, &str)> {
    let text = strip_byte_order_mark(text);
    let rest = strip_fence_line(text, FENCE)?;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if is_fence_line(line, FENCE) {
            return Some((&rest[..offset], &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

/// Whether the file starts with `fence` on its first line.
pub(crate) fn opens_with(text: &str, fence: &str) -> bool {
    strip_fence_line(strip_byte_order_mark(text), fence).is_some()
}

fn strip_byte_order_mark(text: &str) -> &str {
    // Editors on Windows prepend a byte order mark; it is not part of the text.
    text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text)
}

fn strip_fence_line<'a>(text: &'a str, fence: &str) -> Option<&'a str> {
    let first = text.split_inclusive('\n').next()?;
    is_fence_line(first, fence).then(|| &text[first.len()..])
}

fn is_fence_line(line: &str, fence: &str) -> bool {
    line.trim_end_matches(['\r', '\n']) == fence
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_header_from_the_body() {
        assert_eq!(split("---\na: 1\n---\nbody\n"), Some(("a: 1\n", "body\n")));
    }

    #[test]
    fn a_leading_byte_order_mark_is_stripped() {
        assert_eq!(split("\u{feff}---\na: 1\n---\nx"), Some(("a: 1\n", "x")));
    }

    #[test]
    fn an_empty_body_is_allowed() {
        assert_eq!(split("---\na: 1\n---"), Some(("a: 1\n", "")));
    }

    #[test]
    fn a_missing_open_or_close_fence_is_none() {
        assert_eq!(split("a: 1\n---\n"), None);
        assert_eq!(split("---\na: 1\n"), None);
        assert_eq!(split(""), None);
    }

    #[test]
    fn a_fence_like_line_inside_the_body_stays_in_the_body() {
        assert_eq!(split("---\n---\nx\n---\n"), Some(("", "x\n---\n")));
    }

    #[test]
    fn a_retired_toml_fence_is_recognised_but_does_not_split() {
        assert!(opens_with("+++\na = 1\n+++\n", RETIRED_FENCE));
        assert_eq!(split("+++\na = 1\n+++\n"), None);
    }
}
