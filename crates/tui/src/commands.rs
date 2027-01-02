// SPDX-License-Identifier: Apache-2.0

//! Slash commands typed into the prompt.

use std::collections::BTreeMap;

use coda_abilities::{AbilityDefinition, all};
use coda_agents::{Catalog, CommandDef, CommandLookupError, Kind, Source};
use coda_config::config::{AbilityTarget, ModeBase, RunMode};
use coda_protocol::types::{Mode, SessionId};

const MODE_COMMAND: &str = "mode";

use crate::permission::sanitize;
use crate::shortcuts::{self, Action};

const SLASH: char = '/';
const PLAN_SAVE: &str = "save";
/// A command the UI itself runs. It wins over a command file of the same name.
#[derive(Clone, Copy)]
struct BuiltIn {
    name: &'static str,
    /// What follows the name, when something can.
    arguments: &'static str,
    about: &'static str,
    action: Option<Action>,
}

const fn built_in(name: &'static str, arguments: &'static str, about: &'static str) -> BuiltIn {
    BuiltIn {
        name,
        arguments,
        about,
        action: None,
    }
}

const fn with_keys(command: BuiltIn, action: Action) -> BuiltIn {
    BuiltIn {
        action: Some(action),
        ..command
    }
}

const COMMANDS: [BuiltIn; 17] = [
    built_in("new", "", "Start a new session with an empty context"),
    with_keys(
        built_in("sessions", "", "Go back to an earlier session"),
        Action::Sessions,
    ),
    built_in("model", "<alias>", "Change the model of this session"),
    built_in(
        "backend",
        "[name]",
        "List the backends, or start a session on one",
    ),
    with_keys(
        built_in("diff", "", "Show what the last turn changed"),
        Action::Diff,
    ),
    built_in("review", "[target]", "Review the branch, or what you name"),
    built_in(
        "plan",
        "[save <path>]",
        "Let the agent read and plan, but change nothing",
    ),
    built_in("implement", "", "Carry out the plan"),
    built_in("limits", "", "Show the tokens used and the plan limits"),
    built_in("theme", "[name]", "Change the colors"),
    built_in("tmux", "", "Let tmux pass keys such as Shift+Enter on"),
    built_in("resume", "<id>", "Open a session by its id"),
    built_in(
        "resume-at-reset",
        "[on|off]",
        "Go on by itself when a plan limit resets",
    ),
    built_in("abilities", "[name]", "Describe the abilities"),
    built_in("ability", "<name> <task>", "Run an ability"),
    built_in("help", "", "Show the keys and commands"),
    with_keys(built_in("quit", "", "Leave Coda"), Action::Quit),
];

/// Opens an argument that a command cannot run without.
const REQUIRED: char = '<';

fn is_built_in(name: &str) -> bool {
    COMMANDS.iter().any(|command| command.name == name)
}

/// A command as a list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    /// With its slash, such as `/model`.
    pub(crate) name: String,
    pub(crate) arguments: String,
    pub(crate) about: String,
    /// The chord that does the same, or nothing.
    pub(crate) keys: &'static str,
    /// Where the file of a user or project command comes from.
    pub(crate) source: Option<&'static str>,
}

impl Listed {
    /// Whether it does nothing without an argument.
    pub(crate) fn needs_argument(&self) -> bool {
        self.arguments.starts_with(REQUIRED)
    }
}

/// A command the user can type instead of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Open the session picker.
    Sessions,
    /// Start a fresh session.
    New,
    /// Reopen a session by id.
    Resume(SessionId),
    /// Switch the current session to a model alias.
    Model(String),
    /// List the backends, or start a new session on the named one.
    Backend(Option<String>),
    /// Make the session read-only, so the agent can only plan.
    Plan,
    /// Run a built-in Coda ability with its intended safeguards.
    Ability(String, String),
    /// Inspect the ability catalog or one definition.
    Abilities(Option<String>),
    /// Write the plan the agent made to a file.
    PlanSave(String),
    /// Leave plan mode and tell the agent to carry the plan out.
    Implement,
    /// Show what the last turn changed.
    Diff,
    /// Show the tokens used and the plan limits the provider last reported.
    Limits,
    /// Offer the settings Coda needs in tmux.
    Tmux,
    /// Show the next color theme, or the named one.
    Theme(Option<String>),
    /// Turn on or off continuing the session when the plan window that stopped it resets.
    ResumeAtReset(bool),
    /// Ask the reviewer agent to review a change; the text is what to review, or empty.
    Review(String),
    /// List the built-in commands and the ones from command files.
    Help,
    Quit,
}

/// The message `/implement` sends once the session is out of plan mode, when no plan was kept.
pub const IMPLEMENT_PROMPT: &str = "The plan is approved. Implement it now.";
/// Opens the message `/implement` sends when it has the plan to hand back.
const IMPLEMENT_WITH_PLAN: &str = "The plan below is approved. Implement it now.";

/// The message `/implement` sends: the plan the agent made, when there is one.
#[must_use]
pub fn implement_prompt(plan: Option<&str>) -> String {
    match plan {
        Some(plan) => format!("{IMPLEMENT_WITH_PLAN}\n\n{plan}"),
        None => IMPLEMENT_PROMPT.to_owned(),
    }
}

/// The message `/review` sends: it hands `target` to the `reviewer` ability through the
/// `task` tool. The reviewer cannot run commands, so the message asks for the change to
/// be put in its prompt.
#[must_use]
pub fn review_prompt(target: &str) -> String {
    let target = target.trim();
    let target = if target.is_empty() {
        "the changes on the current branch"
    } else {
        target
    };
    format!(
        "Review {target} with the task tool: call it with agent \"reviewer\". The reviewer \
         cannot run commands, so put the change in its prompt, as the output of `git diff` or \
         the names of the files to read, and say what to look at. Then report its findings to me."
    )
}

/// Why a line that starts with a slash is not a command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("unknown command {0}; type /help to list the commands")]
    Unknown(String),
    #[error("/resume needs a session id; list them with /sessions")]
    MissingSessionId,
    #[error("/ability needs a name and task, for example `/ability review check the diff`")]
    MissingAbility,
    #[error("/ability needs a task after the ability name")]
    MissingAbilityTask,
    #[error("/model needs a model alias; define aliases under [models.<alias>] in the config")]
    MissingModel,
    #[error("/plan save needs a file path")]
    MissingPlanPath,
    #[error("/plan takes no argument, or `save <path>`")]
    PlanUsage,
    #[error("/resume-at-reset takes `on` or `off`, or nothing for on")]
    ResumeAtResetUsage,
    #[error("{0} takes a single argument; remove the extra words")]
    ExtraArguments(String),
}

/// Reads `line` as a command; `Ok(None)` means it is an ordinary message.
///
/// A first word is a command name only when it is a slash followed by a name
/// without further slashes, so a prompt that opens with a path such as
/// `/usr/bin` or with `//` is a message. A path whose first segment is a command
/// name, such as `/quit/`, is a mistyped command.
///
/// # Errors
/// Returns [`CommandError`] when the line starts with a command-shaped word that names
/// no command, lacks an argument or carries extra words, so a mistyped command is
/// never sent to the model.
pub fn parse(line: &str) -> Result<Option<Command>, CommandError> {
    let mut words = line.split_whitespace();
    let Some(word) = words.next() else {
        return Ok(None);
    };
    let Some(rest) = word.strip_prefix(SLASH) else {
        return Ok(None);
    };
    let name = rest.split(SLASH).next().unwrap_or_default();
    if name.is_empty() {
        return Ok(None);
    }
    if rest.contains(SLASH) {
        return if is_built_in(name) {
            Err(CommandError::Unknown(word.to_owned()))
        } else {
            Ok(None)
        };
    }
    let command = match name {
        "sessions" => Command::Sessions,
        "new" => Command::New,
        "quit" => Command::Quit,
        "help" => Command::Help,
        "abilities" => Command::Abilities(words.next().map(str::to_owned)),
        "resume" => Command::Resume(SessionId::new(
            words.next().ok_or(CommandError::MissingSessionId)?,
        )),
        "model" => Command::Model(words.next().ok_or(CommandError::MissingModel)?.to_owned()),
        "backend" => Command::Backend(words.next().map(str::to_owned)),
        "plan" => {
            let rest = line.trim().strip_prefix(word).unwrap_or_default().trim();
            parse_plan(rest)?
        }
        "implement" => Command::Implement,
        "ability" => {
            let ability = words.next().ok_or(CommandError::MissingAbility)?.to_owned();
            let task = line.trim().strip_prefix(word).unwrap_or_default().trim();
            let Some(task) = task.strip_prefix(&ability) else {
                return Err(CommandError::MissingAbilityTask);
            };
            let task = task.trim();
            if task.is_empty() {
                return Err(CommandError::MissingAbilityTask);
            }
            Command::Ability(ability, task.to_owned())
        }
        "diff" => Command::Diff,
        "limits" => Command::Limits,
        "tmux" => Command::Tmux,
        "theme" => Command::Theme(words.next().map(str::to_owned)),
        "resume-at-reset" => match words.next() {
            None | Some("on") => Command::ResumeAtReset(true),
            Some("off") => Command::ResumeAtReset(false),
            Some(_) => return Err(CommandError::ResumeAtResetUsage),
        },
        "review" => Command::Review(
            line.trim()
                .strip_prefix(word)
                .unwrap_or_default()
                .trim()
                .to_owned(),
        ),
        _ => return Err(CommandError::Unknown(word.to_owned())),
    };
    match (&command, words.next()) {
        (
            Command::Model(_)
            | Command::Abilities(_)
            | Command::Backend(_)
            | Command::Implement
            | Command::Diff
            | Command::Limits
            | Command::Tmux
            | Command::Theme(_)
            | Command::ResumeAtReset(_),
            Some(_),
        ) => Err(CommandError::ExtraArguments(word.to_owned())),
        _ => Ok(Some(command)),
    }
}

/// Reads what follows `/plan`: nothing, or `save` and a path.
fn parse_plan(rest: &str) -> Result<Command, CommandError> {
    if rest.is_empty() {
        return Ok(Command::Plan);
    }
    let mut parts = rest.splitn(2, char::is_whitespace);
    if parts.next() != Some(PLAN_SAVE) {
        return Err(CommandError::PlanUsage);
    }
    match parts.next().map(str::trim).filter(|path| !path.is_empty()) {
        Some(path) => Ok(Command::PlanSave(path.to_owned())),
        None => Err(CommandError::MissingPlanPath),
    }
}

/// A command file that can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCommand {
    pub def: CommandDef,
    pub source: Source,
}

/// What typing a word that is not a built-in command comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    Mode(Mode, String),
    /// The prompt to send in place of the typed line.
    Prompt(String),
    /// The command exists but cannot run; the reason is for the user.
    Refused(String),
    /// No command file has that name.
    Unknown,
}

/// Ends the advice on a pending command, since the UI reads the command files
/// and the trust decision once, when it starts.
const RESTART_NOTE: &str = "then restart the UI";

/// The commands from command files, as the UI offers them.
///
/// Bundled, user and trusted project commands can run. A project
/// command that waits for trust is listed as pending and never runs. A command
/// whose name is a built-in is ignored, because the built-in wins. What a name
/// comes to is decided once, by [`Catalog::runnable_command`], when the UI
/// starts, so a later `coda agents trust` or `--revoke` reaches the UI only
/// after a restart.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserCommands {
    ability_status: BTreeMap<String, String>,
    pub(crate) initial: Option<coda_protocol::types::BackendKind>,
    pub(crate) abilities: BTreeMap<String, bool>,
    definitions: BTreeMap<String, coda_config::config::AbilityConfig>,
    ability_commands: BTreeMap<String, Result<CommandDef, CommandLookupError>>,
    models: Vec<String>,
    modes: BTreeMap<String, RunMode>,
    /// Each command file name that is not a built-in: the command, or why it
    /// cannot run.
    named: BTreeMap<String, Result<UserCommand, CommandLookupError>>,
    /// Commands hidden by a built-in of the same name.
    shadowed: Vec<(String, Source)>,
    /// Says that definition files were skipped, when some were.
    skipped: Option<String>,
    /// Commands a project file waiting for trust would replace.
    replaceable: Vec<(String, Source)>,
    /// Why the command files could not be read, when they could not.
    warning: Option<String>,
}

impl UserCommands {
    #[must_use]
    pub fn with_models(
        mut self,
        initial: coda_protocol::types::BackendKind,
        models: Vec<String>,
    ) -> Self {
        self.initial = Some(initial);
        self.models = models.into_iter().map(|line| sanitize(&line).0).collect();
        self
    }

    #[must_use]
    pub fn with_abilities(mut self, abilities: BTreeMap<String, bool>) -> Self {
        self.abilities = abilities;
        self
    }

    /// Adds validated ability definitions from the user configuration.
    #[must_use]
    pub fn with_ability_definitions(
        mut self,
        definitions: BTreeMap<String, coda_config::config::AbilityConfig>,
    ) -> Self {
        self.definitions = definitions;
        self
    }

    pub(crate) fn ability_target(&self, name: &str) -> Option<AbilityTarget<'_>> {
        let target = self.definitions.get(name).map_or_else(
            || coda_abilities::ability(name).map(AbilityTarget::Builtin),
            coda_config::config::AbilityConfig::resolve,
        )?;
        let policy = match target {
            AbilityTarget::Builtin(ability) => ability.policy(),
            _ => self.definitions.get(name)?.policy,
        };
        if coda_abilities::ability(name).is_some_and(|original| original.policy() != policy) {
            return None;
        }
        Some(target)
    }

    pub(crate) fn ability_enabled(&self, name: &str) -> bool {
        self.abilities.get(name).copied().unwrap_or(true)
            && self
                .ability_target(name)
                .is_some_and(|target| match target {
                    AbilityTarget::Builtin(target) => {
                        self.abilities.get(target.name()).copied().unwrap_or(true)
                    }
                    AbilityTarget::Agent(_) | AbilityTarget::Command(_) => true,
                })
    }

    pub(crate) fn model_lines(&self) -> impl Iterator<Item = String> + '_ {
        self.models.iter().cloned()
    }

    /// Keep an existing command file named mode usable.
    #[must_use]
    pub fn with_modes(mut self, modes: BTreeMap<String, RunMode>) -> Self {
        if !self.named.contains_key(MODE_COMMAND) {
            self.modes = modes;
        }
        self
    }

    fn resolve_mode(&self, args: &str) -> Resolved {
        let Some((name, task)) = args.trim().split_once(char::is_whitespace) else {
            return Resolved::Refused("Use /mode <name> <task>. See /help for modes.".to_owned());
        };
        let Some(custom) = self.modes.get(name) else {
            return Resolved::Refused("Unknown mode. See /help for modes.".to_owned());
        };
        let mode = match custom.base {
            ModeBase::Default => Mode::Default,
            ModeBase::Plan => Mode::Plan,
            ModeBase::AcceptEdits => Mode::AcceptEdits,
        };
        Resolved::Mode(
            mode,
            format!("{}\n\n{}", custom.instructions, task.trim_start()),
        )
    }

    /// No command files, because reading them failed for `reason`. The UI
    /// starts with its built-ins and shows `reason` as a warning.
    #[must_use]
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            warning: Some(reason.into()),
            ..Self::default()
        }
    }

    /// Takes the commands out of `catalog`.
    #[must_use]
    pub fn from_catalog(catalog: &Catalog) -> Self {
        let mut commands = Self {
            ability_status: all()
                .iter()
                .map(|ability| (ability.name().to_owned(), catalog.ability_status(ability)))
                .collect(),
            skipped: catalog.problems_hint(),
            ..Self::default()
        };
        for (kind, name) in catalog
            .agents()
            .map(|entry| (Kind::Agent, entry.def.name.as_str()))
            .chain(
                catalog
                    .commands()
                    .map(|entry| (Kind::Command, entry.def.name.as_str())),
            )
            .chain(
                catalog
                    .pending()
                    .iter()
                    .filter_map(|entry| entry.name().map(|name| (entry.kind, name))),
            )
        {
            commands.ability_status.insert(
                format!("{}:{name}", kind.as_str()),
                catalog.definition_status(kind, name),
            );
            if kind == Kind::Command {
                commands.ability_commands.insert(
                    name.to_owned(),
                    catalog
                        .runnable_command(name)
                        .map(|entry| entry.def.clone()),
                );
            }
        }
        let loaded = catalog
            .commands()
            .map(|entry| (entry.def.name.clone(), entry.source));
        let waiting: Vec<&str> = catalog
            .pending()
            .iter()
            .filter(|pending| pending.kind == Kind::Command)
            .filter_map(|pending| pending.name())
            .collect();
        commands.replaceable = waiting
            .iter()
            .filter(|name| !is_built_in(name))
            .filter_map(|name| {
                catalog
                    .command(name)
                    .map(|entry| ((*name).to_owned(), entry.source))
            })
            .collect();
        let waiting = waiting
            .into_iter()
            .map(|name| (name.to_owned(), Source::Project));
        for (name, source) in loaded.chain(waiting) {
            // Trusting a waiting file would not make it run, so it is a clash, not a wait.
            if is_built_in(&name) {
                commands.shadowed.push((name, source));
                continue;
            }
            match catalog.runnable_command(&name) {
                Ok(entry) => {
                    let command = UserCommand {
                        def: entry.def.clone(),
                        source: entry.source,
                    };
                    commands.named.insert(name, Ok(command));
                }
                Err(refused @ CommandLookupError::Pending { .. }) => {
                    commands.named.insert(name, Err(refused));
                }
                Err(CommandLookupError::Unknown { .. }) => {}
            }
        }
        commands
    }

    /// The first word of `line` when it is a command file's name followed by
    /// nothing but slashes, such as `/deploy/`. [`parse`] leaves a path alone,
    /// and so does this when something follows the slash (`/deploy/staging`),
    /// since that is a path in a message.
    #[must_use]
    pub fn mistyped(&self, line: &str) -> Option<String> {
        let word = line.split_whitespace().next()?;
        let (name, tail) = word.strip_prefix(SLASH)?.split_once(SLASH)?;
        let known = self.named.contains_key(name);
        (known && tail.chars().all(|c| c == SLASH)).then(|| word.to_owned())
    }

    /// One line per command file hidden by a built-in, for the user to read.
    #[must_use]
    pub fn clash_notices(&self) -> Vec<String> {
        self.shadowed
            .iter()
            .map(|(name, source)| {
                format!(
                    "the {} command file {SLASH}{name} is ignored: {SLASH}{name} is a built-in command",
                    source.as_str()
                )
            })
            .collect()
    }

    /// What to tell the user when the UI opens: a warning that the command
    /// files could not be read, that some definition files were skipped, each
    /// project file that waits to replace a user command, and each file a
    /// built-in hides.
    #[must_use]
    pub fn startup_notices(&self) -> Vec<String> {
        let warning = self.warning.iter().map(|text| sanitize(text).0);
        let replaceable = self.replaceable.iter().map(|(name, source)| {
            let current = if *source == Source::Builtin { "the built-in" } else { "your user" };
            let name = sanitize(name).0;
            format!(
                "a project file for {SLASH}{name} waits for trust; after `coda agents trust` and a restart it replaces {current} command {SLASH}{name}"
            )
        });
        warning
            .chain(self.model_lines())
            .chain(self.skipped.clone())
            .chain(replaceable)
            .chain(self.clash_notices())
            .collect()
    }

    /// Every command that can run: the built-in ones, then the ones from files.
    pub(crate) fn listed(&self) -> Vec<Listed> {
        let built_in = COMMANDS.iter().map(|command| Listed {
            name: format!("{SLASH}{}", command.name),
            arguments: command.arguments.to_owned(),
            about: command.about.to_owned(),
            keys: command.action.map_or("", shortcuts::keys),
            source: None,
        });
        let from_files = self.named.iter().filter_map(|(name, lookup)| {
            let command = lookup.as_ref().ok()?;
            let hint = command.def.argument_hint.as_deref().unwrap_or_default();
            Some(Listed {
                name: format!("{SLASH}{name}"),
                arguments: sanitize(hint).0,
                about: sanitize(&command.def.description).0,
                keys: "",
                source: (command.source != Source::Builtin).then(|| command.source.as_str()),
            })
        });
        built_in.chain(from_files).collect()
    }

    /// Everything the help window lists, as plain text.
    #[must_use]
    pub fn help_lines(&self) -> Vec<String> {
        let commands = self.listed().into_iter().map(|command| {
            let source = command.source.unwrap_or(Source::Builtin.as_str());
            let line = format!("{} {}", command.name, command.arguments);
            format!("{}: {} ({source})", line.trim_end(), command.about)
        });
        commands.chain(self.setup_lines()).collect()
    }

    /// What the configuration and the command files add to the help, one line for each.
    #[must_use]
    pub(crate) fn setup_lines(&self) -> Vec<String> {
        let catalog: Vec<&str> = all().iter().map(AbilityDefinition::name).collect();
        let mut lines = vec![format!("Abilities: {}", catalog.join(", "))];
        let names: std::collections::BTreeSet<_> = all()
            .iter()
            .map(|ability| ability.name().to_owned())
            .chain(self.definitions.keys().cloned())
            .collect();
        for name in names {
            if !self.ability_enabled(&name) {
                lines.push(format!("{name}: disabled in config.toml"));
            } else if let Some(status) = self.target_status(&name) {
                lines.push(format!("{name}: {status}"));
            }
        }
        if !self.models.is_empty() {
            lines.push("Choose a model in a new session with /backend provider:model".to_owned());
            lines.extend(self.model_lines());
        }
        for (name, mode) in &self.modes {
            lines.push(format!("/mode {name} <task> ({:?})", mode.base));
        }
        let waiting = self.named.iter().filter_map(|(name, lookup)| match lookup {
            Err(CommandLookupError::Pending { reason, .. }) => Some((name, reason)),
            _ => None,
        });
        for (name, reason) in waiting {
            lines.push(format!(
                "{SLASH}{}: project command, pending ({}); review the files, then run `coda agents trust`, {RESTART_NOTE}",
                sanitize(name).0,
                reason.as_str()
            ));
        }
        lines.extend(self.startup_notices());
        lines
    }

    fn target_status(&self, name: &str) -> Option<&String> {
        let key = self
            .definitions
            .get(name)
            .map_or(name, |definition| &definition.target);
        self.ability_status.get(key)
    }

    pub(crate) fn resolve_ability_command(&self, name: &str, task: &str) -> Resolved {
        match self.ability_commands.get(name) {
            Some(Ok(command)) => match command.expand(task) {
                Ok(prompt) => Resolved::Prompt(prompt),
                Err(error) => Resolved::Refused(format!("/{name}: {error}")),
            },
            Some(Err(error)) => Resolved::Refused(format!("{error}; {RESTART_NOTE}")),
            None => Resolved::Unknown,
        }
    }

    /// Describes the catalog and the configuration that selects its handlers.
    pub(crate) fn ability_lines(&self, name: Option<&str>) -> Vec<String> {
        let detailed = name.is_some();
        let names: std::collections::BTreeSet<_> = all()
            .iter()
            .map(|ability| ability.name().to_owned())
            .chain(self.definitions.keys().cloned())
            .filter(|candidate| name.is_none_or(|name| candidate == name))
            .collect();
        let definitions: Vec<_> = names
            .into_iter()
            .filter_map(|name| self.ability_target(&name).map(|target| (name, target)))
            .collect();
        if definitions.is_empty() {
            return vec![format!(
                "Unknown ability `{}`; use /abilities to list them.",
                name.unwrap_or_default()
            )];
        }
        let mut lines = vec!["Ability catalog".to_owned()];
        for (name, ability) in definitions {
            let description = match ability {
                AbilityTarget::Builtin(target) => target.description(),
                AbilityTarget::Agent(_) => "Run an agent in plan mode.",
                AbilityTarget::Command(_) => "Run a command in plan mode.",
            };
            let status = if self.ability_enabled(&name) {
                self.target_status(&name)
                    .map_or("unavailable", String::as_str)
            } else {
                "disabled in config.toml"
            };
            lines.push(format!("{name}: {description} ({status})"));
            if self.definitions.contains_key(&name) {
                lines.push(format!(
                    "Source: user config, target: {}",
                    self.definitions[&name].target
                ));
            }
            if detailed {
                let (input, policy, handler) = match ability {
                    AbilityTarget::Builtin(target) => (
                        target.input(),
                        target.policy(),
                        format!("{:?}", target.handler()),
                    ),
                    AbilityTarget::Agent(agent) => (
                        coda_abilities::InputKind::Task,
                        coda_abilities::AbilityPolicy::ReadOnlyAgent,
                        format!("Agent(\"{agent}\")"),
                    ),
                    AbilityTarget::Command(command) => (
                        coda_abilities::InputKind::Task,
                        coda_abilities::AbilityPolicy::CommandInPlan,
                        format!("Command(\"{command}\")"),
                    ),
                };
                lines.push(format!("Input: {input:?} | Policy: {policy:?}"));
                lines.push(format!("Handler: {handler}"));
                lines.push(format!("Run with /ability {name} <task>"));
            }
        }
        lines
    }

    /// Reads the typed word (with its slash) and arguments as a command file.
    #[must_use]
    pub fn resolve(&self, word: &str, args: &str) -> Resolved {
        let Some(name) = word.strip_prefix(SLASH) else {
            return Resolved::Unknown;
        };
        if name == MODE_COMMAND && !self.modes.is_empty() {
            return self.resolve_mode(args);
        }
        match self.named.get(name) {
            Some(Ok(command)) => match command.def.expand(args) {
                Ok(prompt) => Resolved::Prompt(prompt),
                Err(error) => Resolved::Refused(format!("{word}: {error}")),
            },
            Some(Err(refused)) => {
                Resolved::Refused(sanitize(&format!("{SLASH}{refused}, {RESTART_NOTE}")).0)
            }
            None => Resolved::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse_text_is_a_message_and_a_mistyped_command_is_an_error() {
        for (line, expected) in [
            ("/sessions", Ok(Some(Command::Sessions))),
            ("  /new  ", Ok(Some(Command::New))),
            ("/quit", Ok(Some(Command::Quit))),
            ("/help", Ok(Some(Command::Help))),
            (
                "/resume s-2",
                Ok(Some(Command::Resume(SessionId::new("s-2")))),
            ),
            ("what is 1/2", Ok(None)),
            ("/bogus", Err(CommandError::Unknown("/bogus".to_owned()))),
            ("/resume", Err(CommandError::MissingSessionId)),
        ] {
            // Arrange / Act
            let parsed = parse(line);

            // Assert
            assert_eq!(parsed, expected, "{line}");
        }
    }

    #[test]
    fn review_takes_the_rest_of_the_line_and_may_take_none() {
        for (line, expected) in [
            ("/review", ""),
            ("/review  main...topic  now", "main...topic  now"),
        ] {
            // Act
            let parsed = parse(line);

            // Assert
            assert_eq!(
                parsed,
                Ok(Some(Command::Review(expected.to_owned()))),
                "{line}"
            );
        }
    }

    #[test]
    fn the_abilities_command_lists_the_catalog_without_a_task() {
        // Arrange
        let line = "/abilities";

        // Act
        let result = parse(line);

        // Assert
        assert_eq!(result, Ok(Some(Command::Abilities(None))));
    }

    #[test]
    fn ability_details_show_policy_and_disabled_status() {
        // Arrange
        let commands =
            UserCommands::default().with_abilities(BTreeMap::from([("review".to_owned(), false)]));

        // Act
        let lines = commands.ability_lines(Some("review")).join("\n");

        // Assert
        assert!(
            lines.contains("disabled in config.toml") && lines.contains("ReadOnlyAgent"),
            "{lines}"
        );
    }

    #[test]
    fn an_unknown_ability_points_to_the_catalog() {
        // Arrange
        let commands = UserCommands::default();

        // Act
        let lines = commands.ability_lines(Some("missing"));

        // Assert
        assert!(lines[0].contains("/abilities"));
    }

    #[test]
    fn the_catalog_rejects_extra_arguments() {
        // Arrange
        let line = "/abilities review extra";

        // Act
        let result = parse(line);

        // Assert
        assert_eq!(
            result,
            Err(CommandError::ExtraArguments("/abilities".to_owned()))
        );
    }

    #[test]
    fn ability_command_keeps_name_and_complete_task() {
        assert_eq!(
            parse("/ability search find the parser and explain callers").unwrap(),
            Some(Command::Ability(
                "search".to_owned(),
                "find the parser and explain callers".to_owned()
            ))
        );
        assert_eq!(
            parse("/ability search").unwrap_err(),
            CommandError::MissingAbilityTask
        );
    }

    #[test]
    fn the_review_prompt_names_the_target_or_the_current_changes() {
        // Act
        let named = review_prompt("the parser change");
        let bare = review_prompt("  ");

        // Assert
        assert!(named.contains("the parser change"));
        assert!(bare.contains("the changes on the current branch"));
        for prompt in [named, bare] {
            assert!(prompt.contains("task tool"), "{prompt}");
            assert!(prompt.contains("\"reviewer\""), "{prompt}");
        }
    }

    #[test]
    fn help_lists_each_catalog_ability() {
        // Arrange
        let help = UserCommands::default().help_lines().join("\n");

        // Act
        let listed = coda_abilities::all()
            .iter()
            .all(|ability| help.contains(ability.name()));

        // Assert
        assert!(listed, "{help}");
    }

    #[test]
    fn model_and_backend_commands_take_their_argument() {
        for (line, expected) in [
            ("/model fast", Ok(Some(Command::Model("fast".to_owned())))),
            (
                "  /model   fast  extra ",
                Err(CommandError::ExtraArguments("/model".to_owned())),
            ),
            (
                "/backend faux extra",
                Err(CommandError::ExtraArguments("/backend".to_owned())),
            ),
            ("/model", Err(CommandError::MissingModel)),
            ("/model   ", Err(CommandError::MissingModel)),
            ("/backend", Ok(Some(Command::Backend(None)))),
            (
                "/backend faux",
                Ok(Some(Command::Backend(Some("faux".to_owned())))),
            ),
        ] {
            // Arrange / Act
            let parsed = parse(line);

            // Assert
            assert_eq!(parsed, expected, "{line}");
        }
    }

    #[test]
    fn resume_at_reset_takes_on_or_off_and_defaults_to_on() {
        for (line, expected) in [
            ("/resume-at-reset", Ok(Some(Command::ResumeAtReset(true)))),
            (
                "/resume-at-reset on",
                Ok(Some(Command::ResumeAtReset(true))),
            ),
            (
                "/resume-at-reset off",
                Ok(Some(Command::ResumeAtReset(false))),
            ),
            (
                "/resume-at-reset maybe",
                Err(CommandError::ResumeAtResetUsage),
            ),
            (
                "/resume-at-reset on now",
                Err(CommandError::ExtraArguments("/resume-at-reset".to_owned())),
            ),
        ] {
            // Arrange / Act
            let parsed = parse(line);

            // Assert
            assert_eq!(parsed, expected, "{line}");
        }
    }

    #[test]
    fn plan_and_implement_take_no_arguments() {
        for (line, expected) in [
            ("/plan", Ok(Some(Command::Plan))),
            ("/implement", Ok(Some(Command::Implement))),
            ("/diff", Ok(Some(Command::Diff))),
            ("/limits", Ok(Some(Command::Limits))),
            ("/tmux", Ok(Some(Command::Tmux))),
            ("/plan add a cache", Err(CommandError::PlanUsage)),
            (
                "/implement now",
                Err(CommandError::ExtraArguments("/implement".to_owned())),
            ),
        ] {
            // Arrange / Act
            let parsed = parse(line);

            // Assert
            assert_eq!(parsed, expected, "{line}");
        }
    }

    #[test]
    fn plan_save_takes_the_rest_of_the_line_as_the_path() {
        for (line, expected) in [
            (
                "/plan save plan.md",
                Ok(Some(Command::PlanSave("plan.md".to_owned()))),
            ),
            (
                "  /plan   save   notes/my plan.md  ",
                Ok(Some(Command::PlanSave("notes/my plan.md".to_owned()))),
            ),
            ("/plan save", Err(CommandError::MissingPlanPath)),
            ("/plan saved x", Err(CommandError::PlanUsage)),
        ] {
            // Arrange / Act
            let parsed = parse(line);

            // Assert
            assert_eq!(parsed, expected, "{line}");
        }
    }

    #[test]
    fn the_implement_prompt_carries_the_plan_when_there_is_one() {
        // Arrange
        let plan = "1. add the field\n2. test it";

        // Act
        let with_plan = implement_prompt(Some(plan));
        let without = implement_prompt(None);

        // Assert
        assert!(with_plan.ends_with(plan), "{with_plan}");
        assert!(with_plan.contains("Implement it now"), "{with_plan}");
        assert_eq!(without, IMPLEMENT_PROMPT);
    }

    #[test]
    fn a_prompt_that_starts_with_a_path_or_slashes_is_a_message() {
        for line in [
            "/usr/bin",
            "/usr/bin is on the path",
            "//",
            "// comment",
            "/",
            "/ alone",
            "",
            "   ",
        ] {
            // Arrange / Act
            let parsed = parse(line);

            // Assert
            assert_eq!(parsed, Ok(None), "{line:?}");
        }
    }

    #[test]
    fn a_command_name_with_a_trailing_slash_is_a_mistyped_command() {
        for line in ["/quit/", "/new/", "/model/ fast", "/backend/x"] {
            // Arrange / Act
            let parsed = parse(line);

            // Assert
            let word = line.split_whitespace().next().unwrap().to_owned();
            assert_eq!(parsed, Err(CommandError::Unknown(word)), "{line}");
        }
    }

    #[test]
    fn every_built_in_is_in_help_and_parses_as_a_command() {
        let help = UserCommands::default().help_lines().join("\n");
        for BuiltIn { name, .. } in COMMANDS {
            // Arrange / Act
            let line = if name == "ability" {
                format!("{SLASH}{name} review x")
            } else {
                format!("{SLASH}{name} x")
            };
            let parsed = parse(&line);

            // Assert
            assert!(
                help.contains(&format!("{SLASH}{name}")),
                "/help does not list {name}: {help}"
            );
            assert!(
                matches!(parsed, Ok(Some(_)))
                    || matches!(
                        parsed,
                        Err(CommandError::ExtraArguments(_)
                            | CommandError::PlanUsage
                            | CommandError::ResumeAtResetUsage)
                    ),
                "{name} is in COMMANDS but parse does not know it: {parsed:?}"
            );
        }
    }

    #[test]
    fn a_path_whose_first_segment_is_not_a_command_stays_a_message() {
        for line in ["/usr/bin", "/newton/laws", "/quitters/"] {
            // Arrange / Act
            let parsed = parse(line);

            // Assert
            assert_eq!(parsed, Ok(None), "{line}");
        }
    }
}
