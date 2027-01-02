// SPDX-License-Identifier: Apache-2.0

//! Coda inside tmux: whether tmux passes keys such as Shift+Enter on, and the
//! setup that makes it do so once the user agrees.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The tmux settings Coda ships.
pub const CONFIG: &str = include_str!("coda.tmux.conf");
/// Asks tmux for the keys a plain terminal cannot tell apart. Chords such as
/// Ctrl+C keep their usual form in this mode.
pub(crate) const ENABLE_KEYS: &str = "\x1b[>4;1m";
pub(crate) const DISABLE_KEYS: &str = "\x1b[>4;0m";

const PROGRAM: &str = "tmux";
const CONFIG_NAME: &str = "tmux.conf";
const OFFERED_NAME: &str = "tmux-offered";
const USER_CONFIG: &str = ".tmux.conf";
const XDG_USER_CONFIG: &str = "tmux/tmux.conf";
const HOME_XDG: &str = ".config";
const COMMENT: &str = "# Keys for Coda, written by its /tmux command.";
const BACKUP_SUFFIX: &str = ".before-coda";
const MAX_BACKUPS: u32 = 100;
/// The only format of these keys that Coda can read.
const FORMAT: &str = "csi-u";
const OFF: &str = "off";
const TERMINAL_KEYS_FEATURE: &str = "extkeys";

/// Why tmux is not set up.
#[derive(Debug, thiserror::Error)]
pub enum TmuxError {
    #[error("{} could not be written: {source}", path.display())]
    File {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("tmux did not load {}", .0.display())]
    Refused(PathBuf),
    #[error("{} has a character that a tmux config cannot hold in a path", .0.display())]
    Path(PathBuf),
}

/// What tmux does with keys such as Shift+Enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keys {
    /// Passes them on to a program that asks.
    Ready,
    Off,
    /// This tmux is older than 3.5, or does not answer.
    Unsupported,
}

/// What the setup does to the user's own tmux config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Adds a line to this file, which may not exist yet.
    Add(PathBuf),
    /// Nothing, because the line is there.
    Present(PathBuf),
    /// Nothing, because the file is reached through a link and belongs to
    /// something else, such as a dotfiles repository.
    ByHand(PathBuf),
}

/// What the setup did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub edit: Edit,
    /// The copy of the user's config from before the change.
    pub backup: Option<PathBuf>,
    /// The terminal sends these keys only after tmux attaches to it again.
    pub reattach: bool,
}

/// The tmux around this process, and the files its setup touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tmux {
    command: Vec<OsString>,
    home: PathBuf,
    user_configs: Vec<PathBuf>,
    config: PathBuf,
    offered: PathBuf,
}

impl Tmux {
    /// The tmux this process runs in, if any, by the environment `variable`
    /// reads. `base` is Coda's folder and `data` its data folder.
    #[must_use]
    pub fn detect(
        variable: impl Fn(&str) -> Option<OsString>,
        base: &Path,
        data: &Path,
    ) -> Option<Self> {
        let set = |name: &str| variable(name).filter(|value| !value.is_empty());
        set("TMUX")?;
        // `TMUX` also reaches a terminal that someone opened from a tmux pane.
        set("TERM_PROGRAM").filter(|name| name == PROGRAM)?;
        let home = PathBuf::from(set("HOME")?);
        let xdg = set("XDG_CONFIG_HOME").map(PathBuf::from);
        let mut user_configs = vec![home.join(USER_CONFIG)];
        user_configs.extend(xdg.map(|folder| folder.join(XDG_USER_CONFIG)));
        user_configs.push(home.join(HOME_XDG).join(XDG_USER_CONFIG));
        Some(Self {
            command: vec![PROGRAM.into()],
            home,
            user_configs,
            config: base.join(CONFIG_NAME),
            offered: data.join(OFFERED_NAME),
        })
    }

    /// Runs `command` in place of `tmux`.
    #[must_use]
    pub fn with_command(mut self, command: Vec<OsString>) -> Self {
        self.command = command;
        self
    }

    /// The file that holds [`CONFIG`] after the setup.
    #[must_use]
    pub fn config(&self) -> &Path {
        &self.config
    }

    #[must_use]
    pub fn keys(&self) -> Keys {
        let option = |name: &str| self.ask(&["show-options", "-sv", name]);
        let (Some(keys), Some(format)) = (option("extended-keys"), option("extended-keys-format"))
        else {
            return Keys::Unsupported;
        };
        if keys != OFF && format == FORMAT {
            Keys::Ready
        } else {
            Keys::Off
        }
    }

    /// Whether this is the first call, over every run of Coda. A folder that
    /// cannot be written counts as told, so the user is not told on every start.
    #[must_use]
    pub fn first_offer(&self) -> bool {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.offered)
            .is_ok()
    }

    /// The line that loads Coda's settings from the user's tmux config.
    ///
    /// # Errors
    /// Returns [`TmuxError::Path`] when the path cannot stand in such a line.
    pub fn line(&self) -> Result<String, TmuxError> {
        let path = self.config.to_str();
        path.filter(|path| !path.contains(|ch: char| ch == '\'' || ch.is_control()))
            .map(|path| format!("source-file -q '{path}'"))
            .ok_or_else(|| TmuxError::Path(self.config.clone()))
    }

    /// What [`Self::apply`] will do to the user's own config.
    ///
    /// # Errors
    /// Returns [`TmuxError`] when that file cannot be read or Coda's path
    /// cannot stand in it.
    pub fn edit(&self) -> Result<Edit, TmuxError> {
        let line = self.line()?;
        let exists = |path: &&PathBuf| path.symlink_metadata().is_ok();
        let found = self.user_configs.iter().find(exists);
        let Some(path) = found.or(self.user_configs.first()).cloned() else {
            return Ok(Edit::ByHand(PathBuf::from(USER_CONFIG)));
        };
        if found.is_none() {
            return Ok(Edit::Add(path));
        }
        let text = fs::read(&path).map_err(|source| TmuxError::File {
            path: path.clone(),
            source,
        })?;
        let text = String::from_utf8_lossy(&text);
        if text.lines().any(|found| found.trim() == line) {
            Ok(Edit::Present(path))
        } else if self.is_linked(&path) {
            Ok(Edit::ByHand(path))
        } else {
            Ok(Edit::Add(path))
        }
    }

    /// Writes Coda's settings, loads them into the running tmux server and adds
    /// the line that loads them next time.
    ///
    /// # Errors
    /// Returns [`TmuxError`] at the first step that fails. The user's config is
    /// the last one.
    pub fn apply(&self) -> Result<Applied, TmuxError> {
        let edit = self.edit()?;
        let failed = |source| TmuxError::File {
            path: self.config.clone(),
            source,
        };
        if let Some(folder) = self.config.parent() {
            fs::create_dir_all(folder).map_err(failed)?;
        }
        fs::write(&self.config, CONFIG).map_err(failed)?;
        let load = [OsStr::new("source-file"), self.config.as_os_str()];
        if self.ask(&load).is_none() || self.keys() != Keys::Ready {
            return Err(TmuxError::Refused(self.config.clone()));
        }
        let backup = match &edit {
            Edit::Add(path) => {
                let line = self.line()?;
                add_line(path, &line).map_err(|source| TmuxError::File {
                    path: path.clone(),
                    source,
                })?
            }
            Edit::Present(_) | Edit::ByHand(_) => None,
        };
        let features = self.ask(&["display-message", "-p", "#{client_termfeatures}"]);
        let reattach = features.is_some_and(|known| {
            !known
                .split(',')
                .any(|feature| feature == TERMINAL_KEYS_FEATURE)
        });
        Ok(Applied {
            edit,
            backup,
            reattach,
        })
    }

    /// `path` with the home folder as `~`.
    #[must_use]
    pub fn short(&self, path: &Path) -> String {
        path.strip_prefix(&self.home).map_or_else(
            |_| path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
    }

    /// Whether the file or a folder on the way from the home folder is a link.
    fn is_linked(&self, path: &Path) -> bool {
        let real = fs::canonicalize(path).ok();
        let expected = match path.strip_prefix(&self.home) {
            Ok(rest) => fs::canonicalize(&self.home).map(|home| home.join(rest)),
            Err(_) => Ok(path.to_path_buf()),
        };
        real.is_none() || real != expected.ok()
    }

    /// What tmux prints for `arguments`, or nothing when it fails.
    fn ask<A: AsRef<OsStr>>(&self, arguments: &[A]) -> Option<String> {
        let (program, first) = self.command.split_first()?;
        let output = Command::new(program)
            .args(first)
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        output.status.success().then_some(text)
    }
}

/// Adds `line` at the end of the file, after a copy of it. Returns the copy, if
/// there was a file to copy.
fn add_line(path: &Path, line: &str) -> io::Result<Option<PathBuf>> {
    let backup = match File::open(path) {
        Ok(original) => Some(copy_beside(path, original)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    file.write_all(format!("\n{COMMENT}\n{line}\n").as_bytes())?;
    Ok(backup)
}

/// Copies `original` to a new file beside `path`, over no earlier copy.
fn copy_beside(path: &Path, mut original: File) -> io::Result<PathBuf> {
    let mut text = Vec::new();
    original.read_to_end(&mut text)?;
    let permissions = original.metadata()?.permissions();
    for number in 1..=MAX_BACKUPS {
        let mut name = path.as_os_str().to_owned();
        name.push(BACKUP_SUFFIX);
        if number > 1 {
            name.push(format!("-{number}"));
        }
        let target = PathBuf::from(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut copy) => {
                copy.set_permissions(permissions)?;
                copy.write_all(&text)?;
                return Ok(target);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Stands in for tmux. It answers from files, and loading a config turns
    /// the keys on.
    const FAKE: &str = r#"
here=$1
shift
case "$*" in
  "show-options -sv extended-keys") cat "$here/keys" ;;
  "show-options -sv extended-keys-format") cat "$here/format" ;;
  "source-file "*) [ -f "$2" ] && echo on > "$here/keys" && echo csi-u > "$here/format" ;;
  "display-message "*) cat "$here/features" ;;
  *) exit 1 ;;
esac
"#;

    pub(crate) struct Rig {
        pub(crate) dir: tempfile::TempDir,
        pub(crate) tmux: Tmux,
    }

    impl Rig {
        pub(crate) fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            for folder in ["home", "coda", "data"] {
                fs::create_dir(root.join(folder)).unwrap();
            }
            fs::write(root.join("fake.sh"), FAKE).unwrap();
            fs::write(root.join("keys"), "off\n").unwrap();
            fs::write(root.join("format"), "xterm\n").unwrap();
            fs::write(root.join("features"), "RGB,extkeys,title\n").unwrap();
            let home = root.join("home");
            let tmux = Tmux::detect(
                |name| match name {
                    "TMUX" => Some("/tmp/tmux-1/default,1,0".into()),
                    "TERM_PROGRAM" => Some("tmux".into()),
                    "HOME" => Some(home.clone().into()),
                    _ => None,
                },
                &root.join("coda"),
                &root.join("data"),
            )
            .unwrap()
            .with_command(vec!["sh".into(), root.join("fake.sh").into(), root.into()]);
            Self { dir, tmux }
        }

        pub(crate) fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.path(name)).unwrap()
        }
    }

    #[test]
    fn only_a_terminal_that_is_a_tmux_pane_counts() {
        // Arrange
        let detect = |tmux: &str, program: &str| {
            let (tmux, program) = (OsString::from(tmux), OsString::from(program));
            Tmux::detect(
                |name| match name {
                    "TMUX" => Some(tmux.clone()),
                    "TERM_PROGRAM" => Some(program.clone()),
                    _ => Some("/home/me".into()),
                },
                Path::new("/c"),
                Path::new("/d"),
            )
            .is_some()
        };

        // Act
        let found = [
            detect("/tmp/t,1,0", "tmux"),
            detect("", "tmux"),
            detect("/tmp/t,1,0", "ghostty"),
        ];

        // Assert
        assert_eq!(found, [true, false, false]);
    }

    #[test]
    fn keys_are_ready_only_when_they_are_on_in_the_format_coda_reads() {
        for (keys, format, expected) in [
            ("off", "csi-u", Keys::Off),
            ("on", "xterm", Keys::Off),
            ("on", "csi-u", Keys::Ready),
            ("always", "csi-u", Keys::Ready),
        ] {
            // Arrange
            let rig = Rig::new();
            fs::write(rig.path("keys"), keys).unwrap();
            fs::write(rig.path("format"), format).unwrap();

            // Act
            let found = rig.tmux.keys();

            // Assert
            assert_eq!(found, expected, "{keys} {format}");
        }
    }

    #[test]
    fn a_tmux_without_the_format_option_is_unsupported() {
        // Arrange
        let rig = Rig::new();
        fs::remove_file(rig.path("format")).unwrap();

        // Act
        let found = rig.tmux.keys();

        // Assert
        assert_eq!(found, Keys::Unsupported);
    }

    #[test]
    fn the_setup_adds_one_line_after_a_copy_and_a_second_run_adds_none() {
        // Arrange
        let rig = Rig::new();
        fs::write(rig.path("home/.tmux.conf"), "set -g mouse on").unwrap();

        // Act
        let first = rig.tmux.apply().unwrap();
        let second = rig.tmux.apply().unwrap();

        // Assert
        let line = rig.tmux.line().unwrap();
        let text = rig.read("home/.tmux.conf");
        assert!(text.starts_with("set -g mouse on\n"), "{text}");
        assert_eq!(text.matches(&line).count(), 1, "{text}");
        assert_eq!(rig.read("home/.tmux.conf.before-coda"), "set -g mouse on");
        assert_eq!(first.backup, Some(rig.path("home/.tmux.conf.before-coda")));
        assert_eq!(second.edit, Edit::Present(rig.path("home/.tmux.conf")));
        assert_eq!(rig.read("coda/tmux.conf"), CONFIG);
        assert_eq!(rig.tmux.keys(), Keys::Ready);
    }

    #[test]
    fn a_config_behind_a_link_stays_as_it_is() {
        // Arrange
        let rig = Rig::new();
        fs::write(rig.path("dotfile"), "set -g mouse on\n").unwrap();
        std::os::unix::fs::symlink(rig.path("dotfile"), rig.path("home/.tmux.conf")).unwrap();

        // Act
        let applied = rig.tmux.apply().unwrap();

        // Assert
        assert_eq!(applied.edit, Edit::ByHand(rig.path("home/.tmux.conf")));
        assert_eq!(rig.read("dotfile"), "set -g mouse on\n");
    }

    #[test]
    fn a_config_in_a_linked_folder_stays_as_it_is() {
        // Arrange
        let rig = Rig::new();
        fs::create_dir_all(rig.path("repo/tmux")).unwrap();
        fs::write(rig.path("repo/tmux/tmux.conf"), "").unwrap();
        std::os::unix::fs::symlink(rig.path("repo"), rig.path("home/.config")).unwrap();

        // Act
        let edit = rig.tmux.edit().unwrap();

        // Assert
        let config = rig.path("home/.config/tmux/tmux.conf");
        assert_eq!(edit, Edit::ByHand(config));
    }

    #[test]
    fn a_tmux_that_does_not_load_the_settings_leaves_the_users_config_alone() {
        // Arrange
        let rig = Rig::new();
        fs::write(rig.path("fake.sh"), "exit 1").unwrap();

        // Act
        let result = rig.tmux.apply();

        // Assert
        assert!(matches!(result, Err(TmuxError::Refused(_))), "{result:?}");
        assert!(!rig.path("home/.tmux.conf").exists());
    }

    #[test]
    fn a_terminal_that_does_not_offer_the_keys_yet_needs_a_new_attach() {
        // Arrange
        let rig = Rig::new();
        fs::write(rig.path("features"), "RGB,title\n").unwrap();

        // Act
        let applied = rig.tmux.apply().unwrap();

        // Assert
        assert!(applied.reattach);
    }

    #[test]
    fn the_offer_is_made_once() {
        // Arrange
        let rig = Rig::new();

        // Act
        let offers = [rig.tmux.first_offer(), rig.tmux.first_offer()];

        // Assert
        assert_eq!(offers, [true, false]);
    }
}
