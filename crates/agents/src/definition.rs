// SPDX-License-Identifier: Apache-2.0

//! The agent, skill and command formats and their checks.
//!
//! The formats use the keys of Claude Code. A problem stops the file from
//! loading; a note says what Coda left out and the file still loads. Every
//! parse collects all the problems of a file, each naming the header field at
//! fault, so a lint can report them in one pass.

use std::fmt;
use std::str::FromStr;

use coda_config::routing::Tier;
use coda_tools::TOOL_NAMES;

use crate::compat::{
    EFFORTS_ABOVE_HIGH, HOOK_MESSAGE, ToolRef, UNUSED_KEY_NOTE, WRITE_TOOLS, body_notes,
    is_hook_key, tier_for_model, tool_ref, unknown_tool_message,
};
use crate::frontmatter;
use crate::header::{self, Header, Value};

const HEADER_FIELD: &str = "frontmatter";
const MISSING_FENCE: &str = "the file must start with a `---` line, hold a YAML header, and close it with another `---` line";
const RETIRED_FENCE: &str = "headers use `---` lines now, as Claude Code does; change the `+++` lines to `---` and the TOML to YAML (`key: value`)";
const USE_WHEN: &str = "use when";
const DO_NOT_USE: &str = "do not use";
const PLAN_MODE: &str = "plan";
const EDIT: &str = "edit";
const MULTI_EDIT: &str = "multi_edit";
const DEFAULT_TIER: Tier = Tier::Standard;
const DEFAULT_EFFORT: Effort = Effort::Medium;

/// One thing wrong with a definition file, or one thing it does not use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// The header field at fault, or `frontmatter` for the file as a whole.
    pub field: String,
    /// What is wrong, in plain words.
    pub message: String,
}

impl Issue {
    fn new(field: &str, message: impl Into<String>) -> Self {
        Self {
            field: field.to_owned(),
            message: message.into(),
        }
    }
}

/// How hard an agent should think.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    /// Every effort level, lowest first.
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];

    /// The name used in agent files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

impl fmt::Display for Effort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Effort {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        Self::ALL.into_iter().find(|e| e.as_str() == s).ok_or(())
    }
}

/// A sub-agent: a prompt, the tools it may call and the model tier it runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDef {
    pub name: String,
    /// Says when to use the agent and when not to; routing reads it.
    pub description: String,
    pub tier: Tier,
    pub effort: Effort,
    /// The only tools the agent can call. An agent without `edit`, `write` and
    /// `bash` cannot change files, because this list holds no such tool.
    pub tools: Vec<String>,
    /// The agent's system prompt.
    pub body: String,
}

/// A body of instructions loaded on request, and runnable as `/<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDef {
    pub name: String,
    pub description: String,
    /// Shown after the command name, for example `<file>`.
    pub argument_hint: Option<String>,
    /// Whether a person can run the skill as a slash command.
    pub user_invocable: bool,
    /// Whether the model can load the skill from the skill index.
    pub model_invocable: bool,
    pub body: String,
}

/// A prompt template run as a slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDef {
    pub name: String,
    pub description: String,
    /// Shown after the command name, for example `<issue>`.
    pub argument_hint: Option<String>,
    pub body: String,
}

/// A parsed definition and the notes about what it does not use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parsed<T> {
    pub(crate) def: T,
    pub(crate) notes: Vec<Issue>,
}

/// Parses an agent file. `stem` is the file name without `.md`; the `name`
/// field must equal it.
///
/// # Errors
/// Returns every [`Issue`] found: a header that is not YAML, a missing or
/// mistyped field, a tier or model Coda does not map, an unknown tool, or a
/// name that does not match the file.
pub fn parse_agent(text: &str, stem: &str) -> Result<AgentDef, Vec<Issue>> {
    read_agent(text, stem).map(|parsed| parsed.def)
}

/// Parses a skill file. A skill folder passes its folder name as `stem`.
///
/// # Errors
/// Returns every [`Issue`] found, as for [`parse_agent`].
pub fn parse_skill(text: &str, stem: &str) -> Result<SkillDef, Vec<Issue>> {
    read_skill(text, stem).map(|parsed| parsed.def)
}

/// Parses a command file. A command without a `name` field takes `stem`.
///
/// # Errors
/// Returns every [`Issue`] found, as for [`parse_agent`].
pub fn parse_command(text: &str, stem: &str) -> Result<CommandDef, Vec<Issue>> {
    read_command(text, stem).map(|parsed| parsed.def)
}

pub(crate) fn read_agent(text: &str, stem: &str) -> Result<Parsed<AgentDef>, Vec<Issue>> {
    let (header, body) = split_header(text)?;
    let mut reading = Reading::new(header);
    let name = reading.required_text("name");
    let description = reading.required_text("description");
    let tier = reading.tier();
    let effort = reading.effort();
    let tools = reading.tools();
    if let Some(name) = &name {
        reading.check_name(name, stem);
    }
    if let Some(description) = &description {
        reading.check_description(description);
    }
    reading.note_unused_keys();
    let def = match (name, description, tier, effort) {
        (Some(name), Some(description), Some(tier), Some(effort)) => Some(AgentDef {
            name,
            description,
            tier,
            effort,
            tools,
            body: body.to_owned(),
        }),
        _ => None,
    };
    reading.finish(def)
}

pub(crate) fn read_skill(text: &str, stem: &str) -> Result<Parsed<SkillDef>, Vec<Issue>> {
    let (header, body) = split_header(text)?;
    let mut reading = Reading::new(header);
    let name = reading
        .optional_text("name")
        .unwrap_or_else(|| stem.to_owned());
    reading.check_name(&name, stem);
    let description = reading.required_text("description");
    let argument_hint = reading.optional_text("argument-hint");
    let user_invocable = reading.flag("user-invocable", true);
    let model_invocable = !reading.flag("disable-model-invocation", false);
    reading.note_body(body);
    reading.note_unused_keys();
    let def = description.map(|description| SkillDef {
        name,
        description,
        argument_hint,
        user_invocable,
        model_invocable,
        body: body.to_owned(),
    });
    reading.finish(def)
}

pub(crate) fn read_command(text: &str, stem: &str) -> Result<Parsed<CommandDef>, Vec<Issue>> {
    let (header, body) = split_header(text)?;
    let mut reading = Reading::new(header);
    let name = reading
        .optional_text("name")
        .unwrap_or_else(|| stem.to_owned());
    reading.check_name(&name, stem);
    let description = reading.optional_text("description").unwrap_or_default();
    let argument_hint = reading.optional_text("argument-hint");
    reading.note_body(body);
    reading.note_unused_keys();
    let def = CommandDef {
        name,
        description,
        argument_hint,
        body: body.to_owned(),
    };
    reading.finish(Some(def))
}

/// The header and the body. A file without a `---` header is refused, and a
/// retired `+++` header gets a message that says how to change it.
fn split_header(text: &str) -> Result<(Header, &str), Vec<Issue>> {
    let (front, body) = frontmatter::split(text).ok_or_else(|| {
        let message = if frontmatter::opens_with(text, frontmatter::RETIRED_FENCE) {
            RETIRED_FENCE
        } else {
            MISSING_FENCE
        };
        vec![Issue::new(HEADER_FIELD, message)]
    })?;
    let header = header::read(front).map_err(|message| vec![Issue::new(HEADER_FIELD, message)])?;
    Ok((header, body))
}

/// The keys of one header being read. Each reader takes its key, so whatever
/// is left at the end is a key Coda does not use.
struct Reading {
    header: Header,
    issues: Vec<Issue>,
    notes: Vec<Issue>,
}

impl Reading {
    fn new(header: Header) -> Self {
        Self {
            header,
            issues: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn fail(&mut self, field: &str, message: impl Into<String>) {
        self.issues.push(Issue::new(field, message));
    }

    fn note(&mut self, field: &str, message: impl Into<String>) {
        self.notes.push(Issue::new(field, message));
    }

    fn required_text(&mut self, key: &str) -> Option<String> {
        match self.header.take(key) {
            Some(Value::Text(text)) if !text.trim().is_empty() => Some(text),
            None | Some(Value::Empty | Value::Text(_)) => {
                self.fail(key, "is required, as text");
                None
            }
            Some(other) => {
                self.fail(key, format!("must be text, not {}", other.kind()));
                None
            }
        }
    }

    fn optional_text(&mut self, key: &str) -> Option<String> {
        match self.header.take(key) {
            None | Some(Value::Empty) => None,
            Some(Value::Text(text)) => Some(text),
            Some(other) => {
                self.fail(key, format!("must be text, not {}", other.kind()));
                None
            }
        }
    }

    fn flag(&mut self, key: &str, default: bool) -> bool {
        match self.header.take(key) {
            None | Some(Value::Empty) => default,
            Some(Value::Flag(flag)) => flag,
            Some(other) => {
                self.fail(key, format!("must be true or false, not {}", other.kind()));
                default
            }
        }
    }

    /// A list of tool entries. A comma-separated text is split outside any
    /// parentheses, so `Bash(git log:*, ls)` stays one entry.
    fn entries(&mut self, key: &str) -> Option<Vec<String>> {
        match self.header.take(key)? {
            Value::Empty => Some(Vec::new()),
            Value::Text(text) => Some(split_entries(&text)),
            Value::List(items) => Some(items),
            other => {
                self.fail(
                    key,
                    format!(
                        "must be a list or comma-separated text, not {}",
                        other.kind()
                    ),
                );
                None
            }
        }
    }

    fn tier(&mut self) -> Option<Tier> {
        let tier = self.optional_text("tier");
        let model = self.optional_text("model");
        match (tier, model) {
            (Some(_), Some(_)) => {
                self.fail("model", "name a tier or a model, not both");
                None
            }
            (Some(tier), None) => {
                let parsed = tier.parse::<Tier>();
                if parsed.is_err() {
                    let known: Vec<&str> = Tier::ALL.iter().map(|t| t.as_str()).collect();
                    self.fail(
                        "tier",
                        format!("unknown tier `{tier}`; use one of {}", known.join(", ")),
                    );
                }
                parsed.ok()
            }
            (None, Some(model)) => {
                let mapped = tier_for_model(&model);
                if mapped.is_none() {
                    self.fail(
                        "model",
                        format!(
                            "unknown model `{model}`; use haiku, sonnet, opus or inherit, or set `tier` instead"
                        ),
                    );
                }
                mapped
            }
            (None, None) => Some(DEFAULT_TIER),
        }
    }

    fn effort(&mut self) -> Option<Effort> {
        let Some(text) = self.optional_text("effort") else {
            return Some(DEFAULT_EFFORT);
        };
        if let Ok(effort) = text.parse::<Effort>() {
            return Some(effort);
        }
        if EFFORTS_ABOVE_HIGH.contains(&text.as_str()) {
            self.note(
                "effort",
                format!(
                    "Coda caps effort at {}, so `{text}` runs as {}",
                    Effort::High,
                    Effort::High
                ),
            );
            return Some(Effort::High);
        }
        let known: Vec<&str> = Effort::ALL.iter().map(|e| e.as_str()).collect();
        self.fail(
            "effort",
            format!("unknown effort `{text}`; use one of {}", known.join(", ")),
        );
        None
    }

    /// The tools the agent may call. Without a `tools` key it gets every Coda
    /// tool, as a Claude Code agent inherits every tool.
    fn tools(&mut self) -> Vec<String> {
        let mut tools = match self.entries("tools") {
            Some(entries) => entries
                .iter()
                .filter_map(|entry| self.grant(entry))
                .collect(),
            None => TOOL_NAMES.iter().map(|tool| (*tool).to_owned()).collect(),
        };
        if let Some(entries) = self.entries("disallowedTools") {
            for entry in entries {
                self.withdraw(&mut tools, &entry);
            }
        }
        if let Some(mode) = self.optional_text("permissionMode") {
            if mode == PLAN_MODE {
                tools.retain(|tool| !WRITE_TOOLS.contains(&tool.as_str()));
            } else {
                self.note(
                    "permissionMode",
                    format!("`{mode}` is not used; Coda's permission rules apply"),
                );
            }
        }
        tools
    }

    fn grant(&mut self, entry: &str) -> Option<String> {
        match tool_ref(entry) {
            ToolRef::Whole(tool) => Some(tool.to_owned()),
            ToolRef::Limited(tool) => {
                self.note(
                    "tools",
                    format!("`{entry}` limits `{tool}` to some uses, which Coda cannot do, so `{tool}` is not given"),
                );
                None
            }
            ToolRef::Unavailable(name) => {
                self.note(
                    "tools",
                    format!("`{name}` has no Coda tool, so it is not given"),
                );
                None
            }
            ToolRef::Unknown(name) => {
                self.fail("tools", unknown_tool_message(&name));
                None
            }
        }
    }

    /// Removes a tool from `tools`. An unknown name is an error, because a
    /// misspelled ban would otherwise leave the tool open.
    fn withdraw(&mut self, tools: &mut Vec<String>, entry: &str) {
        match tool_ref(entry) {
            ToolRef::Whole(tool) => remove_tool(tools, tool),
            ToolRef::Limited(tool) => {
                self.note(
                    "disallowedTools",
                    format!(
                        "`{entry}` bans only some uses of `{tool}`, so all of `{tool}` is removed"
                    ),
                );
                remove_tool(tools, tool);
            }
            ToolRef::Unavailable(name) => {
                self.note(
                    "disallowedTools",
                    format!("`{name}` has no Coda tool, so nothing is removed"),
                );
            }
            ToolRef::Unknown(name) => {
                self.fail("disallowedTools", unknown_tool_message(&name));
            }
        }
    }

    fn check_name(&mut self, name: &str, stem: &str) {
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !valid {
            self.fail("name", "use lowercase letters, digits and hyphens only");
        } else if name != stem {
            self.fail(
                "name",
                format!("`{name}` must match the file name `{stem}`"),
            );
        }
    }

    fn check_description(&mut self, description: &str) {
        let lower = description.to_lowercase();
        let says_when_not = lower.contains(DO_NOT_USE);
        // "Do not use when" also contains "use when"; it must not count for both.
        let says_when = lower.replace(DO_NOT_USE, "").contains(USE_WHEN);
        let missing = match (says_when, says_when_not) {
            (true, true) => return,
            (false, true) => "when to use it (\"Use when ...\")",
            (true, false) => "when not to use it (\"Do not use ...\")",
            (false, false) => "when to use it and when not to",
        };
        self.note(
            "description",
            format!("Coda routes by description, so it should say {missing}"),
        );
    }

    fn note_body(&mut self, body: &str) {
        for note in body_notes(body) {
            self.note("body", note);
        }
    }

    /// A hook key refuses the file, because a hook it names would silently not
    /// run. Any other key Coda does not use is a note.
    fn note_unused_keys(&mut self) {
        let header = std::mem::take(&mut self.header);
        for key in header.into_keys() {
            if is_hook_key(&key) {
                self.fail(&key, HOOK_MESSAGE);
            } else {
                self.note(&key, UNUSED_KEY_NOTE);
            }
        }
    }

    fn finish<T>(self, def: Option<T>) -> Result<Parsed<T>, Vec<Issue>> {
        match def {
            Some(def) if self.issues.is_empty() => Ok(Parsed {
                def,
                notes: self.notes,
            }),
            _ => Err(self.issues),
        }
    }
}

/// Removes `tool` from `tools`. Banning `edit` also bans `multi_edit`, which
/// makes the same kind of change.
fn remove_tool(tools: &mut Vec<String>, tool: &str) {
    tools.retain(|listed| listed != tool && !(tool == EDIT && listed == MULTI_EDIT));
}

/// Splits `Read, Bash(git log:*, ls), Edit` into its entries. A comma inside
/// parentheses does not split.
fn split_entries(text: &str) -> Vec<String> {
    let mut entries = Vec::new();
    let mut current = String::new();
    let mut depth = 0_usize;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                entries.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    entries.push(current);
    entries
        .iter()
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}
