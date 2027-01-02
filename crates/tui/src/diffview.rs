// SPDX-License-Identifier: Apache-2.0

//! The `/diff` overlay: what the last turn changed.

use aekit::tui::widgets::DiffView;
use coda_protocol::methods::SessionDiffResult;

use crate::permission::sanitize_line;

const CUT_NOTE: &str = "(the diff was cut because it is too large to show in full)";
const NO_PATCH_NOTE: &str = "(no diff text available)";

/// A view of `result`, which lists the changed files when there is no patch.
#[must_use]
pub fn view(result: &SessionDiffResult) -> DiffView {
    let added: u64 = result.files.iter().map(|file| file.added).sum();
    let deleted: u64 = result.files.iter().map(|file| file.deleted).sum();
    let count = result.files.len();
    let title = format!(
        "Turn changes: {count} {} +{added} -{deleted}",
        if count == 1 { "file" } else { "files" }
    );
    let view = DiffView::new(&title, &result.patch);
    if result.patch.is_empty() {
        return result
            .files
            .iter()
            .fold(view.note(NO_PATCH_NOTE), |view, file| {
                let path = sanitize_line(&file.path);
                view.note(&if file.binary {
                    format!("binary  {path}")
                } else {
                    format!("+{} -{}  {path}", file.added, file.deleted)
                })
            });
    }
    if result.truncated {
        view.note(CUT_NOTE)
    } else {
        view
    }
}

#[cfg(test)]
mod tests {
    use coda_protocol::methods::DiffFile;
    use coda_protocol::types::TurnId;

    use super::*;
    use crate::test_support::screen;
    use crate::theme::PALETTE;

    const PATCH: &str = "diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+two\n";

    fn result(patch: &str, truncated: bool) -> SessionDiffResult {
        SessionDiffResult {
            turn_id: TurnId::new("1"),
            files: vec![
                DiffFile {
                    path: "a.txt".to_owned(),
                    added: 1,
                    deleted: 1,
                    binary: false,
                },
                DiffFile {
                    path: "b.txt".to_owned(),
                    added: 4,
                    deleted: 0,
                    binary: false,
                },
            ],
            patch: patch.to_owned(),
            truncated,
        }
    }

    #[test]
    fn the_title_counts_the_files_and_the_lines() {
        // Arrange
        let open = view(&result(PATCH, false));

        // Act
        let shown = screen(100, 12, |frame| open.render(frame, frame.area(), &PALETTE));

        // Assert
        assert!(shown.contains("Turn changes: 2 files +5 -1"), "{shown}");
        assert!(shown.contains("-one"), "{shown}");
        assert!(shown.contains("+two"), "{shown}");
    }

    #[test]
    fn a_cut_diff_and_a_missing_diff_each_carry_a_note() {
        // Arrange
        let cut = view(&result(PATCH, true));
        let none = view(&result("", true));

        // Act
        let cut_shown = screen(100, 14, |frame| cut.render(frame, frame.area(), &PALETTE));
        let none_shown = screen(120, 6, |frame| none.render(frame, frame.area(), &PALETTE));

        // Assert
        assert!(
            cut_shown.contains("cut because it is too large"),
            "{cut_shown}"
        );
        assert!(none_shown.contains("no diff text"), "{none_shown}");
        assert!(none_shown.contains("+4 -0  b.txt"), "{none_shown}");
    }
}
