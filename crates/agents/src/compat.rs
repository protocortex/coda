// SPDX-License-Identifier: Apache-2.0

//! How Claude Code names map onto Coda's. A name Coda has no equivalent for
//! is not run: the file still loads, and a note says what was left out.

use coda_config::routing::Tier;
use coda_tools::{TOOL_NAMES, task};

/// Claude Code tool names and the Coda tool that does the same job.
const TOOL_MAP: [(&str, &str); 7] = [
    ("Read", "read"),
    ("Grep", "grep"),
    ("Glob", "list"),
    ("Bash", "bash"),
    ("Edit", "edit"),
    ("MultiEdit", "multi_edit"),
    ("Write", "write"),
];

/// Claude Code tools that Coda has no tool for.
const UNAVAILABLE_TOOLS: [&str; 9] = [
    "WebSearch",
    "WebFetch",
    "Skill",
    "Agent",
    "Task",
    "TodoWrite",
    "NotebookEdit",
    "AskUserQuestion",
    "ExitPlanMode",
];
const MCP_PREFIX: &str = "mcp__";

/// The Coda tools that change files or run commands. A plan permission mode
/// removes these.
pub(crate) const WRITE_TOOLS: [&str; 4] = ["bash", "edit", "multi_edit", "write"];

/// Claude Code model families, matched by name, and the tier each runs on.
const MODEL_FAMILIES: [(&str, Tier); 5] = [
    ("haiku", Tier::Fast),
    ("sonnet", Tier::Standard),
    ("opus", Tier::Deep),
    ("fable", Tier::Deep),
    ("inherit", Tier::Standard),
];

/// Claude Code effort levels above what Coda runs. They run as the highest level Coda has.
pub(crate) const EFFORTS_ABOVE_HIGH: [&str; 2] = ["xhigh", "max"];

/// Header keys that would declare a hook. Hooks load only from the user's
/// config, so a definition file cannot start one.
const HOOK_KEYS: [&str; 7] = [
    "hook",
    "hooks",
    "pre_tool",
    "post_tool",
    "pre_tool_use",
    "post_tool_use",
    "session_start",
];
pub(crate) const HOOK_MESSAGE: &str =
    "hooks load only from the user's config, never from a definition file";
pub(crate) const UNUSED_KEY_NOTE: &str = "Coda does not use this key, so it is ignored";
const SUB_AGENT_MESSAGE: &str = "sub-agents cannot start sub-agents, so `task` cannot be given";
const SHELL_NOTE: &str = "shell text such as !`command` is not run; Coda sends the text as written";
const SUBSTITUTION_NOTE: &str =
    "`${CLAUDE_...}` substitutions are not replaced; Coda sends the text as written";
const SHELL_MARKERS: [&str; 2] = ["!`", "```!"];
const SUBSTITUTION_MARKER: &str = "${CLAUDE_";

/// What one tool name in a Claude Code file means for Coda.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolRef {
    /// A Coda tool, given whole.
    Whole(&'static str),
    /// A tool limited to some uses, such as `Bash(git log:*)`. Coda cannot
    /// limit a tool, so an allow list leaves it out and a ban removes it whole.
    Limited(&'static str),
    /// A Claude Code tool with no Coda tool. The name is as written.
    Unavailable(String),
    /// A name that neither tool set knows.
    Unknown(String),
}

/// Reads one tool entry, such as `Read` or `Bash(git log:*)`.
pub(crate) fn tool_ref(entry: &str) -> ToolRef {
    let entry = entry.trim();
    let (name, limited) = match entry.split_once('(') {
        Some((name, _)) => (name.trim(), true),
        None => (entry, false),
    };
    let coda = TOOL_MAP
        .iter()
        .find(|(claude, _)| *claude == name)
        .map(|(_, coda)| *coda)
        .or_else(|| TOOL_NAMES.iter().copied().find(|coda| *coda == name));
    match (coda, limited) {
        (Some(coda), false) => ToolRef::Whole(coda),
        (Some(coda), true) => ToolRef::Limited(coda),
        (None, _) if is_unavailable(name) => ToolRef::Unavailable(name.to_owned()),
        (None, _) => ToolRef::Unknown(name.to_owned()),
    }
}

/// The reason an unknown tool name is refused. Coda's own `task` tool gets its
/// own reason, since a sub-agent that starts sub-agents is the mistake.
pub(crate) fn unknown_tool_message(name: &str) -> String {
    if name == task::NAME {
        SUB_AGENT_MESSAGE.to_owned()
    } else {
        format!("unknown tool `{name}`")
    }
}

fn is_unavailable(name: &str) -> bool {
    UNAVAILABLE_TOOLS.contains(&name) || name.starts_with(MCP_PREFIX)
}

/// The tier a Claude Code model name runs on, or `None` for a model Coda does
/// not map.
pub(crate) fn tier_for_model(model: &str) -> Option<Tier> {
    let lower = model.to_lowercase();
    MODEL_FAMILIES
        .iter()
        .find(|(family, _)| lower.contains(family))
        .map(|(_, tier)| *tier)
}

/// Whether a header key would declare a hook.
pub(crate) fn is_hook_key(key: &str) -> bool {
    HOOK_KEYS.contains(&key)
}

/// Notes for prompt text Coda sends as written. The text is kept, so the
/// reader can see what would not run.
pub(crate) fn body_notes(body: &str) -> Vec<&'static str> {
    let mut notes = Vec::new();
    if SHELL_MARKERS.iter().any(|marker| body.contains(marker)) {
        notes.push(SHELL_NOTE);
    }
    if body.contains(SUBSTITUTION_MARKER) {
        notes.push(SUBSTITUTION_NOTE);
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claude_tool_maps_to_its_coda_tool() {
        // Act
        let tool = tool_ref("Glob");

        // Assert
        assert_eq!(tool, ToolRef::Whole("list"));
    }

    #[test]
    fn a_tool_with_a_pattern_is_limited() {
        // Act
        let tool = tool_ref("Bash(git log:*)");

        // Assert
        assert_eq!(tool, ToolRef::Limited("bash"));
    }

    #[test]
    fn coda_task_tool_is_unknown_because_sub_agents_cannot_nest() {
        // Assert
        assert_eq!(tool_ref("task"), ToolRef::Unknown("task".to_owned()));
    }

    #[test]
    fn a_claude_only_tool_is_unavailable_and_a_typo_is_unknown() {
        // Assert
        assert_eq!(
            tool_ref("WebSearch"),
            ToolRef::Unavailable("WebSearch".to_owned())
        );
        assert_eq!(tool_ref("Reed"), ToolRef::Unknown("Reed".to_owned()));
    }

    #[test]
    fn a_model_family_name_picks_its_tier() {
        // Assert
        assert_eq!(tier_for_model("claude-opus-5-5"), Some(Tier::Deep));
        assert_eq!(tier_for_model("gpt-5"), None);
    }
}
