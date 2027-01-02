// SPDX-License-Identifier: Apache-2.0

//! Where a large paste is kept, and what the prompt and the user are told.

use std::io;
use std::path::{Path, PathBuf};

/// A paste of this many bytes or more goes to a file instead of the prompt.
pub const LARGE_PASTE_BYTES: usize = 32 * 1024;
/// Where large pastes are kept, under a session's folder.
const PASTE_FOLDER: &str = ".coda/pastes";
const BYTES_PER_KIB: usize = 1024;

/// The warning shown when `count` invisible characters were taken out of a paste.
#[must_use]
pub fn invisible_warning(count: usize) -> String {
    let noun = if count == 1 {
        "character"
    } else {
        "characters"
    };
    format!("removed {count} invisible {noun} from the paste")
}

/// Writes `text` to a private file under `folder` and returns its path relative
/// to `folder`; see [`aekit::paste::save`].
///
/// # Errors
/// Returns the I/O error when the folder or the file cannot be made.
pub fn save(folder: &Path, text: &str) -> io::Result<PathBuf> {
    aekit::paste::save(folder, Path::new(PASTE_FOLDER), text)
}

/// The text that stands for a saved paste in the prompt.
#[must_use]
pub fn reference(relative: &Path, bytes: usize) -> String {
    format!(
        "[pasted text of {} KiB, saved at {}: read the whole file, in pieces if it is long]",
        bytes.div_ceil(BYTES_PER_KIB),
        relative.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_warning_counts_what_was_removed() {
        // Arrange / Act / Assert
        assert_eq!(
            invisible_warning(1),
            "removed 1 invisible character from the paste"
        );
        assert_eq!(
            invisible_warning(3),
            "removed 3 invisible characters from the paste"
        );
    }

    #[test]
    fn a_paste_is_saved_in_the_coda_folder() {
        // Arrange
        let dir = tempfile::tempdir().unwrap();

        // Act
        let saved = save(dir.path(), "alpha").unwrap();

        // Assert
        assert!(saved.starts_with(PASTE_FOLDER), "{saved:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join(saved)).unwrap(),
            "alpha"
        );
    }

    #[test]
    fn the_reference_names_the_file_and_rounds_the_size_up() {
        // Arrange / Act
        let shown = reference(Path::new(".coda/pastes/p.txt"), 33 * 1024 + 1);

        // Assert
        assert_eq!(
            shown,
            "[pasted text of 34 KiB, saved at .coda/pastes/p.txt: read the whole file, in pieces if it is long]"
        );
    }
}
