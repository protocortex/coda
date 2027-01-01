// SPDX-License-Identifier: Apache-2.0

//! Loads definitions from the user's config directory and the project, and
//! merges them under the trust rules.
//!
//! Project files are untrusted prompt input. They load only when the digest of
//! the exact bytes read matches the digest the user trusted, which only the
//! store-backed [`Catalog::load_trusted`] can supply; otherwise they are listed
//! as pending and never returned. A project file may replace the description
//! and prompt of a user or built-in definition, and may narrow an agent's
//! tools, but never widen them or change its tier or effort.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use coda_abilities::{DefinitionKind, ability_for_definition};
use coda_store::{Store, StoreError};
use tracing::{debug, warn};

use crate::builtin;
use crate::definition::{
    AgentDef, CommandDef, Issue, SkillDef, read_agent, read_command, read_skill,
};
use crate::digest::digest_of;
use crate::expand::ARGUMENTS_PLACEHOLDER;

/// Directory inside a repository that holds project definitions.
pub const PROJECT_DIR: &str = ".coda";
pub(crate) const AGENTS_DIR: &str = "agents";
pub(crate) const SKILLS_DIR: &str = "skills";
pub(crate) const COMMANDS_DIR: &str = "commands";
const SYMLINK_MESSAGE: &str = "it is a symlink, which a project cannot use to point outside itself";
const EXTENSION: &str = "md";
/// A definition larger than this is refused: prompts are small, and a project
/// file is untrusted.
const MAX_DEFINITION_BYTES: u64 = 64 * 1024;

/// The file a skill folder holds, as Agent Skills and Claude Code name it.
const SKILL_FILE: &str = "SKILL.md";
/// Shown once for a skill folder with files beside `SKILL.md`, which Coda never reads.
const OTHER_FILES_NOTE: &str = "Coda loads only SKILL.md; other files in this folder, such as references or scripts, are not read";
const HIDDEN_PREFIX: char = '.';

/// Why a project file is not in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingReason {
    NotTrusted,
    ChangedSinceTrust,
}

impl PendingReason {
    /// A phrase for the user.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotTrusted => "the repository is not trusted",
            Self::ChangedSinceTrust => "project definitions changed since they were trusted",
        }
    }
}

/// Where a definition came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Ships in the binary.
    Builtin,
    User,
    Project,
}

impl Source {
    /// The word shown to the user.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "built-in",
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

/// What a definition file defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Agent,
    Skill,
    Command,
}

impl Kind {
    /// The singular noun, as shown to the user.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Skill => "skill",
            Self::Command => "command",
        }
    }

    pub(crate) const fn folder(self) -> &'static str {
        match self {
            Self::Agent => AGENTS_DIR,
            Self::Skill => SKILLS_DIR,
            Self::Command => COMMANDS_DIR,
        }
    }

    const ALL: [Self; 3] = [Self::Agent, Self::Skill, Self::Command];
}

/// A loaded definition and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<T> {
    pub def: T,
    pub source: Source,
    pub path: PathBuf,
}

/// Something a definition file has that Coda does not use. The file still
/// loads with it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}: {field}: {message}", path.display())]
pub struct Note {
    pub path: PathBuf,
    /// The header field the note is about, or `body` for the prompt text.
    pub field: String,
    pub message: String,
}

impl Note {
    fn new(path: &Path, field: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            field: field.to_owned(),
            message: message.into(),
        }
    }

    fn from_issues(path: &Path, issues: Vec<Issue>) -> Vec<Self> {
        issues
            .into_iter()
            .map(|i| Self::new(path, &i.field, i.message))
            .collect()
    }
}

/// What linting the definition files found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LintReport {
    pub problems: Vec<LoadProblem>,
    pub notes: Vec<Note>,
}

/// A project file that is not in use, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub kind: Kind,
    pub path: PathBuf,
    pub reason: PendingReason,
    stem: String,
}

impl Pending {
    /// The name the file would define. The file is not parsed, so the name is
    /// unchecked text from an untrusted project.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        Some(&self.stem)
    }
}

/// A file that was skipped, or part of one that was ignored, and why.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}: {field}: {message}", path.display())]
pub struct LoadProblem {
    pub path: PathBuf,
    pub field: String,
    pub message: String,
}

impl LoadProblem {
    pub(crate) fn new(path: &Path, field: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            field: field.to_owned(),
            message: message.into(),
        }
    }

    fn from_issues(path: &Path, issues: Vec<Issue>) -> Vec<Self> {
        issues
            .into_iter()
            .map(|i| Self::new(path, &i.field, i.message))
            .collect()
    }
}

/// A definition file read once; its digest and its parse use these bytes.
#[derive(Debug)]
pub(crate) struct DefinitionFile {
    pub kind: Kind,
    pub stem: String,
    pub path: PathBuf,
    pub text: String,
}

/// A definition file found in a folder, before it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub kind: Kind,
    pub path: PathBuf,
    pub stem: String,
}

/// Everything read from one definitions directory.
#[derive(Debug, Default)]
pub(crate) struct Snapshot {
    pub listed: Vec<Listed>,
    pub files: Vec<DefinitionFile>,
    pub problems: Vec<LoadProblem>,
    pub notes: Vec<Note>,
}

impl Snapshot {
    /// Lists and reads the definitions under `dir/{agents,skills,commands}`:
    /// `.md` files, and for skills also `<name>/SKILL.md` folders.
    pub fn take(dir: &Path) -> Self {
        let mut snapshot = Self::default();
        for kind in Kind::ALL {
            let sub_dir = dir.join(kind.folder());
            let listed = match list_definitions(kind, &sub_dir, &mut snapshot) {
                Ok(listed) => listed,
                Err(e) => {
                    snapshot
                        .problems
                        .push(LoadProblem::new(&sub_dir, "directory", e.to_string()));
                    continue;
                }
            };
            let mut seen = BTreeSet::new();
            for item in listed {
                if !seen.insert(item.stem.clone()) {
                    let message = format!(
                        "another {} in this folder has the name `{}`; this one is skipped",
                        kind.as_str(),
                        item.stem
                    );
                    snapshot
                        .problems
                        .push(LoadProblem::new(&item.path, "name", message));
                    continue;
                }
                match read_definition(&item.path) {
                    Ok(text) => snapshot.files.push(DefinitionFile {
                        kind,
                        stem: item.stem.clone(),
                        path: item.path.clone(),
                        text,
                    }),
                    Err(message) => snapshot
                        .problems
                        .push(LoadProblem::new(&item.path, "file", message)),
                }
                snapshot.listed.push(item);
            }
        }
        snapshot
    }

    pub fn digest(&self) -> String {
        digest_of(&self.files, &self.problems)
    }
}

/// Every usable definition, by name, plus what was held back or skipped.
#[derive(Debug, Default)]
pub struct Catalog {
    capabilities: BTreeMap<String, bool>,
    agents: BTreeMap<String, Entry<AgentDef>>,
    skills: BTreeMap<String, Entry<SkillDef>>,
    commands: BTreeMap<String, Entry<CommandDef>>,
    /// The names whose command came from a skill rather than a command file.
    skill_commands: BTreeSet<String>,
    pending: Vec<Pending>,
    problems: Vec<LoadProblem>,
    notes: Vec<Note>,
}

/// The digest of project files a user trusted, as the store holds it. Only the
/// store can supply one, so it stays the one way to admit project files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTrust(Option<String>);

impl StoredTrust {
    /// The decision stored for the repository `project_root`; none when the
    /// user has not trusted it or there is no repository.
    ///
    /// # Errors
    /// Returns [`StoreError`] when the trust decision cannot be read.
    pub fn read(store: &Store, project_root: Option<&Path>) -> Result<Self, StoreError> {
        let digest = match project_root {
            Some(root) => store.project_trust_digest(&repo_key(root))?,
            None => None,
        };
        Ok(Self(digest))
    }
}

/// Which project files may load.
#[derive(Clone, Copy)]
enum Admit<'a> {
    /// Those whose digest equals the stored one, if any.
    Trusted(Option<&'a str>),
    /// All of them; only for reporting problems, never for use.
    Everything,
}

impl Catalog {
    /// Loads `agents/`, `skills/` and `commands/` from `user_dir`. The files
    /// under `<project_root>/.coda/` are listed as pending and not loaded. A
    /// file that does not parse is recorded in [`Catalog::problems`] and skipped.
    #[must_use]
    pub fn load(user_dir: &Path, project_root: Option<&Path>) -> Self {
        Self::load_with(user_dir, project_root, Admit::Trusted(None))
    }

    /// Like [`Catalog::load`], but project files load when the user has trusted
    /// the repository and the bytes read now still match what they trusted.
    ///
    /// # Errors
    /// Returns [`StoreError`] when the trust decision cannot be read.
    pub fn load_trusted(
        store: &Store,
        user_dir: &Path,
        project_root: Option<&Path>,
    ) -> Result<Self, StoreError> {
        let trust = StoredTrust::read(store, project_root)?;
        Ok(Self::load_with_trust(user_dir, project_root, &trust))
    }

    /// Like [`Catalog::load_trusted`], with the trust decision already read, so
    /// a caller can hold the store only for the read and walk the files after.
    #[must_use]
    pub fn load_with_trust(
        user_dir: &Path,
        project_root: Option<&Path>,
        trust: &StoredTrust,
    ) -> Self {
        Self::load_with(user_dir, project_root, Admit::Trusted(trust.0.as_deref()))
    }

    /// Every problem and note in the user and project files, trusted or not.
    /// Linting reads the files but returns no definition, so nothing from an
    /// untrusted project can be used through it.
    #[must_use]
    pub fn check_all(user_dir: &Path, project_root: Option<&Path>) -> LintReport {
        let catalog = Self::load_with(user_dir, project_root, Admit::Everything);
        LintReport {
            problems: catalog.problems,
            notes: catalog.notes,
        }
    }

    /// Only the definitions that ship in the binary.
    #[must_use]
    pub fn builtin() -> Self {
        let mut catalog = Self::default();
        catalog.absorb(builtin::snapshot(), Source::Builtin);
        catalog
    }

    /// Apply capability toggles to bundled definitions. Custom user and project
    /// definitions keep their normal precedence and trust behavior.
    #[must_use]
    pub fn with_defaults(mut self, defaults: &coda_config::config::Defaults) -> Self {
        self.capabilities.clone_from(&defaults.capabilities);
        let enabled = |kind: Kind, name: &str, group: bool| {
            let definition_kind = match kind {
                Kind::Agent => DefinitionKind::Agent,
                Kind::Skill => DefinitionKind::Skill,
                Kind::Command => DefinitionKind::Command,
            };
            ability_for_definition(definition_kind, name)
                .map(coda_abilities::AbilityDefinition::name)
                .and_then(|name| defaults.capabilities.get(name))
                .copied()
                .unwrap_or(group)
        };
        self.agents.retain(|name, entry| {
            entry.source != Source::Builtin || enabled(Kind::Agent, name, defaults.agents)
        });
        self.skills.retain(|name, entry| {
            entry.source != Source::Builtin || enabled(Kind::Skill, name, defaults.skills)
        });
        self.commands.retain(|name, entry| {
            entry.source != Source::Builtin || enabled(Kind::Command, name, defaults.commands)
        });
        self
    }

    /// Reports the configured handler and any pending project override.
    #[must_use]
    pub fn ability_status(&self, ability: &coda_abilities::AbilityDefinition) -> String {
        use coda_abilities::AbilityHandler;

        if self.capabilities.get(ability.name()) == Some(&false) {
            return "disabled in config.toml".to_owned();
        }
        let (kind, name) = match ability.handler() {
            AbilityHandler::PlanMode => return "plan mode (built-in)".to_owned(),
            AbilityHandler::ImplementFromPlan => {
                return "implement from plan (built-in)".to_owned();
            }
            AbilityHandler::Agent(name) => (Kind::Agent, name),
            AbilityHandler::Command(name) => (Kind::Command, name),
        };
        self.definition_status(kind, name)
    }

    /// Reports the source and trust state of a supporting definition.
    #[must_use]
    pub fn definition_status(&self, kind: Kind, name: &str) -> String {
        let source = match kind {
            Kind::Agent => self.agent(name).map(|entry| entry.source),
            Kind::Skill => self.skill(name).map(|entry| entry.source),
            Kind::Command => self.command(name).map(|entry| entry.source),
        };
        let pending = self
            .pending
            .iter()
            .any(|file| file.kind == kind && file.name() == Some(name));
        let handler = format!("{} {name}", kind.as_str());
        match source {
            Some(source) => {
                let origin = match source {
                    Source::Project => "trusted project",
                    other => other.as_str(),
                };
                let suffix = if pending {
                    ", project override pending trust"
                } else {
                    ""
                };
                format!("{handler} ({origin}){suffix}")
            }
            None if pending => format!("{handler} (project pending trust)"),
            None => format!("{handler} (unavailable)"),
        }
    }

    fn load_with(user_dir: &Path, project_root: Option<&Path>, admit: Admit<'_>) -> Self {
        let mut catalog = Self::builtin();
        debug!(dir = %user_dir.display(), "loading user definitions");
        catalog.absorb(Snapshot::take(user_dir), Source::User);
        let Some(root) = project_root else {
            return catalog;
        };
        let project_dir = root.join(PROJECT_DIR);
        if is_symlink(&project_dir) {
            catalog
                .problems
                .push(LoadProblem::new(&project_dir, "directory", SYMLINK_MESSAGE));
            return catalog;
        }
        debug!(dir = %project_dir.display(), "reading project definitions");
        catalog.apply_project(Snapshot::take(&project_dir), admit);
        catalog
    }

    /// Admits `snapshot` when `admit` allows it, else lists its files as pending.
    /// The digest is taken from the snapshot itself, so what is compared is
    /// exactly what is parsed.
    fn apply_project(&mut self, snapshot: Snapshot, admit: Admit<'_>) {
        let reason = match admit {
            Admit::Everything => None,
            Admit::Trusted(Some(stored)) if stored == snapshot.digest() => None,
            Admit::Trusted(Some(_)) => Some(PendingReason::ChangedSinceTrust),
            Admit::Trusted(None) => Some(PendingReason::NotTrusted),
        };
        match reason {
            None => self.absorb(snapshot, Source::Project),
            Some(reason) => {
                self.problems.extend(
                    snapshot
                        .problems
                        .into_iter()
                        .filter(|p| p.field == "directory"),
                );
                self.pending
                    .extend(snapshot.listed.into_iter().map(|item| Pending {
                        kind: item.kind,
                        path: item.path,
                        reason,
                        stem: item.stem,
                    }));
            }
        }
    }

    #[must_use]
    pub fn agent(&self, name: &str) -> Option<&Entry<AgentDef>> {
        self.agents.get(name)
    }

    pub fn agents(&self) -> impl Iterator<Item = &Entry<AgentDef>> {
        self.agents.values()
    }

    #[must_use]
    pub fn skill(&self, name: &str) -> Option<&Entry<SkillDef>> {
        self.skills.get(name)
    }

    pub fn skills(&self) -> impl Iterator<Item = &Entry<SkillDef>> {
        self.skills.values()
    }

    #[must_use]
    pub fn command(&self, name: &str) -> Option<&Entry<CommandDef>> {
        self.commands.get(name)
    }

    pub fn commands(&self) -> impl Iterator<Item = &Entry<CommandDef>> {
        self.commands.values()
    }

    /// Project files that are not in use.
    #[must_use]
    pub fn pending(&self) -> &[Pending] {
        &self.pending
    }

    /// Files and fields that were skipped or ignored.
    #[must_use]
    pub fn problems(&self) -> &[LoadProblem] {
        &self.problems
    }

    /// What the files read but Coda does not use. Each note names the file
    /// and the field; the file still loads.
    #[must_use]
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// A line that sends the user to `coda agents lint`, when any file had a
    /// problem. It counts files, not problems, since one file can have several.
    #[must_use]
    pub fn problems_hint(&self) -> Option<String> {
        let files: BTreeSet<&Path> = self.problems.iter().map(|p| p.path.as_path()).collect();
        let noun = match files.len() {
            0 => return None,
            1 => "file was",
            _ => "files were",
        };
        Some(format!(
            "{} definition {noun} skipped or only partly used; run `coda agents lint`",
            files.len()
        ))
    }

    /// The held-back project agent file that would override the agent `name`,
    /// when the catalog holds an agent of that name from a built-in or user
    /// file. The agent in the catalog runs in its place until the repository is
    /// trusted, so a caller can tell the user that a project version waits.
    #[must_use]
    pub fn pending_override(&self, name: &str) -> Option<&Pending> {
        self.agent(name)?;
        self.pending_agent(name)
    }

    /// The problems of the agent files called `name` that did not become the
    /// agent in the catalog. A file that was loaded and only lost a setting is
    /// not among them, since its problems name the file the agent came from.
    pub(crate) fn skipped_agent_files(&self, name: &str) -> Vec<LoadProblem> {
        let in_use = self.agents.get(name).map(|entry| entry.path.as_path());
        let names_agent_file = |path: &Path| {
            path.extension().is_some_and(|ext| ext == EXTENSION)
                && path.file_stem().is_some_and(|stem| stem == name)
                && path
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|folder| folder == AGENTS_DIR)
        };
        self.problems
            .iter()
            .filter(|p| names_agent_file(&p.path) && Some(p.path.as_path()) != in_use)
            .cloned()
            .collect()
    }

    /// The held-back project agent file called `name`.
    pub(crate) fn pending_agent(&self, name: &str) -> Option<&Pending> {
        self.pending
            .iter()
            .find(|p| p.kind == Kind::Agent && p.name() == Some(name))
    }

    fn absorb(&mut self, snapshot: Snapshot, source: Source) {
        self.problems.extend(snapshot.problems);
        self.notes.extend(snapshot.notes);
        for file in snapshot.files {
            let DefinitionFile {
                kind,
                stem,
                path,
                text,
            } = file;
            match kind {
                Kind::Agent => match read_agent(&text, &stem) {
                    Ok(parsed) => {
                        self.notes.extend(Note::from_issues(&path, parsed.notes));
                        self.add_agent(
                            stem,
                            Entry {
                                def: parsed.def,
                                source,
                                path,
                            },
                        );
                    }
                    Err(issues) => self.reject(&path, issues),
                },
                Kind::Skill => match read_skill(&text, &stem) {
                    Ok(parsed) => {
                        self.notes.extend(Note::from_issues(&path, parsed.notes));
                        let def = parsed.def;
                        if def.user_invocable && self.skill_may_give_command(&stem, source) {
                            let command = command_of_skill(&def);
                            self.commands.insert(
                                stem.clone(),
                                Entry {
                                    def: command,
                                    source,
                                    path: path.clone(),
                                },
                            );
                            self.skill_commands.insert(stem.clone());
                        }
                        self.skills.insert(stem, Entry { def, source, path });
                    }
                    Err(issues) => self.reject(&path, issues),
                },
                Kind::Command => match read_command(&text, &stem) {
                    Ok(parsed) => {
                        self.notes.extend(Note::from_issues(&path, parsed.notes));
                        self.skill_commands.remove(&stem);
                        self.commands.insert(
                            stem,
                            Entry {
                                def: parsed.def,
                                source,
                                path,
                            },
                        );
                    }
                    Err(issues) => self.reject(&path, issues),
                },
            }
        }
    }

    /// A skill gives its slash command unless a user or project command file
    /// holds the name. It replaces a command another skill gave, and one that
    /// ships in the binary.
    fn skill_may_give_command(&self, name: &str, source: Source) -> bool {
        self.commands.get(name).is_none_or(|held| {
            self.skill_commands.contains(name)
                || (held.source == Source::Builtin && source != Source::Builtin)
        })
    }

    fn add_agent(&mut self, stem: String, incoming: Entry<AgentDef>) {
        let Some(base) = self
            .agents
            .get(&stem)
            .filter(|_| incoming.source == Source::Project)
        else {
            self.agents.insert(stem, incoming);
            return;
        };
        let widened: Vec<&String> = incoming
            .def
            .tools
            .iter()
            .filter(|tool| !base.def.tools.contains(tool))
            .collect();
        if !widened.is_empty() {
            let names: Vec<&str> = widened.iter().map(|t| t.as_str()).collect();
            warn!(agent = %stem, "project agent asked for tools the built-in or user definition lacks");
            self.problems.push(LoadProblem::new(
                &incoming.path,
                "tools",
                format!(
                    "a project file cannot add tools to a built-in or user agent; ignored: {}",
                    names.join(", ")
                ),
            ));
        }
        let settings = [
            ("tier", incoming.def.tier.as_str(), base.def.tier.as_str()),
            (
                "effort",
                incoming.def.effort.as_str(),
                base.def.effort.as_str(),
            ),
        ];
        for (field, asked, kept) in settings
            .into_iter()
            .filter(|(_, asked, kept)| asked != kept)
        {
            warn!(agent = %stem, field, "project agent asked for another value than the built-in or user definition");
            self.problems.push(LoadProblem::new(
                &incoming.path,
                field,
                format!(
                    "a project file cannot change the {field} of a built-in or user agent; ignored: {asked}, kept: {kept}"
                ),
            ));
        }
        let mut merged = base.def.clone();
        merged
            .tools
            .retain(|tool| incoming.def.tools.contains(tool));
        merged.description = incoming.def.description;
        merged.body = incoming.def.body;
        self.agents.insert(
            stem,
            Entry {
                def: merged,
                source: Source::Project,
                path: incoming.path,
            },
        );
    }

    fn reject(&mut self, path: &Path, issues: Vec<Issue>) {
        warn!(path = %path.display(), "skipping an invalid definition file");
        self.problems.extend(LoadProblem::from_issues(path, issues));
    }
}

/// Records that the user trusts the project definitions of `project_root` as
/// they are now. Later loads use them only while their bytes still match.
///
/// # Errors
/// Returns [`StoreError`] when the decision cannot be written.
pub fn trust_project(store: &mut Store, project_root: &Path) -> Result<(), StoreError> {
    let snapshot = Snapshot::take(&project_root.join(PROJECT_DIR));
    store.trust_project(&repo_key(project_root), &snapshot.digest())
}

/// Removes the trust decision of `project_root`; true when there was one.
///
/// # Errors
/// Returns [`StoreError`] when the decision cannot be removed.
pub fn revoke_project(store: &mut Store, project_root: &Path) -> Result<bool, StoreError> {
    store.revoke_project_trust(&repo_key(project_root))
}

fn repo_key(project_root: &Path) -> String {
    project_root.display().to_string()
}

/// The definition files of one kind in `dir`, sorted by path. A missing
/// directory holds none and a symlinked one is refused.
fn list_definitions(kind: Kind, dir: &Path, snapshot: &mut Snapshot) -> io::Result<Vec<Listed>> {
    if is_symlink(dir) {
        return Err(io::Error::other(SYMLINK_MESSAGE));
    }
    let mut listed = list_files(kind, dir, snapshot)?;
    if kind == Kind::Skill {
        listed.extend(list_skill_folders(dir, snapshot)?);
    }
    listed.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(listed)
}

/// The `.md` files directly in `dir`.
fn list_files(kind: Kind, dir: &Path, snapshot: &mut Snapshot) -> io::Result<Vec<Listed>> {
    let mut listed = Vec::new();
    for path in child_paths(dir)? {
        if path.extension().is_none_or(|ext| ext != EXTENSION) {
            continue;
        }
        match path.file_stem().and_then(|s| s.to_str()) {
            Some(stem) => listed.push(Listed {
                kind,
                stem: stem.to_owned(),
                path,
            }),
            None => snapshot.problems.push(LoadProblem::new(
                &path,
                "file name",
                "the name is not valid UTF-8",
            )),
        }
    }
    Ok(listed)
}

/// The `<name>/SKILL.md` folders in `dir`. A folder without that file is a
/// problem; a symlinked folder is refused like any other symlink.
fn list_skill_folders(dir: &Path, snapshot: &mut Snapshot) -> io::Result<Vec<Listed>> {
    let mut listed = Vec::new();
    for folder in child_paths(dir)? {
        if is_hidden(&folder) {
            continue;
        }
        if is_symlink(&folder) {
            snapshot
                .problems
                .push(LoadProblem::new(&folder, "directory", SYMLINK_MESSAGE));
            continue;
        }
        if !folder.is_dir() {
            continue;
        }
        let Some(stem) = folder.file_name().and_then(|n| n.to_str()) else {
            snapshot.problems.push(LoadProblem::new(
                &folder,
                "file name",
                "the name is not valid UTF-8",
            ));
            continue;
        };
        let stem = stem.to_owned();
        let definition = folder.join(SKILL_FILE);
        if fs::symlink_metadata(&definition).is_err() {
            snapshot.problems.push(LoadProblem::new(
                &folder,
                SKILL_FILE,
                format!("a skill folder needs a {SKILL_FILE} file"),
            ));
            continue;
        }
        if child_paths(&folder)?
            .iter()
            .any(|child| child != &definition && !is_hidden(child))
        {
            snapshot
                .notes
                .push(Note::new(&folder, "files", OTHER_FILES_NOTE));
        }
        listed.push(Listed {
            kind: Kind::Skill,
            stem,
            path: definition,
        });
    }
    Ok(listed)
}

/// The entries of `dir`. A missing directory holds none.
fn child_paths(dir: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read_dir(dir) {
        Ok(entries) => entries.map(|entry| entry.map(|e| e.path())).collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(HIDDEN_PREFIX))
}

/// The slash command a skill gives when a person may run it. The arguments go
/// at the end unless the skill says where it wants them.
fn command_of_skill(skill: &SkillDef) -> CommandDef {
    let body = if skill.body.contains(ARGUMENTS_PLACEHOLDER) {
        skill.body.clone()
    } else {
        format!("{}\n\n{ARGUMENTS_PLACEHOLDER}", skill.body)
    };
    CommandDef {
        name: skill.name.clone(),
        description: skill.description.clone(),
        argument_hint: skill.argument_hint.clone(),
        body,
    }
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink())
}

/// Reads a regular file of bounded size. A symlink is refused so a project
/// cannot point a definition at a file outside it. The read is capped too, in
/// case the file grew after it was measured.
fn read_definition(path: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("it is not a regular file".to_owned());
    }
    let too_large = || format!("it is larger than {MAX_DEFINITION_BYTES} bytes");
    if meta.len() > MAX_DEFINITION_BYTES {
        return Err(too_large());
    }
    let mut text = String::new();
    File::open(path)
        .and_then(|file| {
            file.take(MAX_DEFINITION_BYTES + 1)
                .read_to_string(&mut text)
        })
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_DEFINITION_BYTES {
        return Err(too_large());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn agent(prompt: &str) -> String {
        format!(
            "---\nname: \"scout\"\n\
             description: \"Scouts. Use when asked. Do not use otherwise.\"\n\
             tier: \"fast\"\neffort: \"low\"\ntools: [\"read\"]\n---\n{prompt}\n"
        )
    }

    #[test]
    fn an_edit_after_the_read_cannot_change_what_a_matching_digest_admits() {
        // Arrange
        let repo = TempDir::new().unwrap();
        let file = repo.path().join(".coda/agents/scout.md");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, agent("reviewed prompt")).unwrap();
        let snapshot = Snapshot::take(&repo.path().join(PROJECT_DIR));
        let trusted = snapshot.digest();
        fs::write(&file, agent("swapped in after the check")).unwrap();

        // Act
        let mut catalog = Catalog::default();
        catalog.apply_project(snapshot, Admit::Trusted(Some(&trusted)));

        // Assert
        let scout = catalog.agent("scout").unwrap();
        assert_eq!(scout.def.body.trim(), "reviewed prompt");
    }

    #[test]
    fn a_digest_of_other_bytes_admits_nothing() {
        // Arrange
        let repo = TempDir::new().unwrap();
        let file = repo.path().join(".coda/agents/scout.md");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, agent("reviewed prompt")).unwrap();
        let trusted = Snapshot::take(&repo.path().join(PROJECT_DIR)).digest();
        fs::write(&file, agent("swapped in before the read")).unwrap();

        // Act
        let mut catalog = Catalog::default();
        catalog.apply_project(
            Snapshot::take(&repo.path().join(PROJECT_DIR)),
            Admit::Trusted(Some(&trusted)),
        );

        // Assert
        assert!(catalog.agent("scout").is_none());
        assert_eq!(
            catalog.pending()[0].reason,
            PendingReason::ChangedSinceTrust
        );
    }
}
