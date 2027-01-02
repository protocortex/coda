// SPDX-License-Identifier: Apache-2.0

//! The branch a folder is on, read from the files of its repository.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

const GIT: &str = ".git";
const HEAD: &str = "HEAD";
const LINK: &str = "gitdir:";
const BRANCH: &str = "ref: refs/heads/";
/// More than any branch name or path needs, so a strange file is never read whole.
const MAX_BYTES: u64 = 8 * 1024;
const SHORT_COMMIT: usize = 7;

/// The branch `folder` is on, or the short commit when it is on none. `None`
/// outside a repository.
#[must_use]
pub fn branch(folder: &Path) -> Option<String> {
    let git = folder.ancestors().find_map(git_folder)?;
    let head = read(&git.join(HEAD))?;
    let head = head.trim();
    let name = match head.strip_prefix(BRANCH) {
        Some(branch) => branch.to_owned(),
        None => head.chars().take(SHORT_COMMIT).collect(),
    };
    (!name.is_empty()).then_some(name)
}

/// The repository folder of `folder`. In a linked worktree `.git` is a file
/// that names it.
fn git_folder(folder: &Path) -> Option<PathBuf> {
    let git = folder.join(GIT);
    if git.is_dir() {
        return Some(git);
    }
    let link = read(&git)?;
    Some(folder.join(link.strip_prefix(LINK)?.trim()))
}

fn read(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let mut text = String::new();
    let file = File::open(path).ok()?;
    file.take(MAX_BYTES).read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn folder_with_head(head: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(GIT)).unwrap();
        fs::write(dir.path().join(GIT).join(HEAD), head).unwrap();
        dir
    }

    #[test]
    fn a_folder_inside_a_repository_is_on_its_branch() {
        // Arrange
        let dir = folder_with_head("ref: refs/heads/feat/look\n");
        let inner = dir.path().join("src");
        fs::create_dir(&inner).unwrap();

        // Act
        let found = branch(&inner);

        // Assert
        assert_eq!(found.as_deref(), Some("feat/look"));
    }

    #[test]
    fn a_checkout_of_a_commit_shows_its_short_name() {
        // Arrange
        let dir = folder_with_head("0123456789abcdef\n");

        // Act
        let found = branch(dir.path());

        // Assert
        assert_eq!(found.as_deref(), Some("0123456"));
    }

    #[test]
    fn a_linked_worktree_is_on_the_branch_its_file_leads_to() {
        // Arrange
        let main = folder_with_head("ref: refs/heads/side\n");
        let worktree = tempfile::tempdir().unwrap();
        let link = format!("{LINK} {}\n", main.path().join(GIT).display());
        fs::write(worktree.path().join(GIT), link).unwrap();

        // Act
        let found = branch(worktree.path());

        // Assert
        assert_eq!(found.as_deref(), Some("side"));
    }

    #[test]
    fn a_folder_outside_a_repository_has_no_branch() {
        // Arrange
        let dir = tempfile::tempdir().unwrap();

        // Act
        let found = branch(dir.path());

        // Assert
        assert_eq!(found, None);
    }
}
