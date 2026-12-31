// SPDX-License-Identifier: Apache-2.0

//! Built-in abilities Coda can list and run.
//!
//! # Examples
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let review = coda_abilities::ability("review")
//!     .ok_or_else(|| std::io::Error::other("unknown ability"))?;
//! assert_eq!(review.name(), "review");
//! # Ok(())
//! # }
//! ```

/// How an ability is executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbilityHandler {
    /// Changes the session to plan mode and sends its task.
    PlanMode,
    /// Leaves plan mode and sends an implementation task.
    ImplementFromPlan,
    /// Runs the named agent definition.
    Agent(&'static str),
    /// Expands and sends the named command definition.
    Command(&'static str),
}

/// The session policy an ability needs before execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AbilityPolicy {
    /// Runs as a read-only planning turn.
    PlanMode,
    /// Requires plan mode before implementation starts.
    RequiresPlan,
    /// Delegates to an agent while the session is in plan mode.
    ReadOnlyAgent,
    /// Runs a command prompt under plan mode.
    CommandInPlan,
}

/// A kind of supporting agent, skill or command definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefinitionKind {
    /// An agent definition.
    Agent,
    /// A skill definition.
    Skill,
    /// A command definition.
    Command,
}

/// The input an ability accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    /// A task or target written as text.
    Task,
}

/// How an ability turns task text into handler input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskTransform {
    /// Passes the task text through unchanged.
    Identity,
    /// Formats the task as a review target.
    ReviewTarget,
}

/// A built-in ability definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbilityDefinition {
    name: &'static str,
    description: &'static str,
    input: InputKind,
    policy: AbilityPolicy,
    task_transform: TaskTransform,
    handler: AbilityHandler,
    definitions: &'static [DefinitionRef],
}

impl AbilityDefinition {
    /// Returns the stable ability name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Returns the short user-facing description.
    #[must_use]
    pub const fn description(&self) -> &'static str {
        self.description
    }

    /// Returns the input kind.
    #[must_use]
    pub const fn input(&self) -> InputKind {
        self.input
    }

    /// Returns the required policy.
    #[must_use]
    pub const fn policy(&self) -> AbilityPolicy {
        self.policy
    }

    /// Returns the task transformation.
    #[must_use]
    pub const fn task_transform(&self) -> TaskTransform {
        self.task_transform
    }

    /// Returns the execution handler.
    #[must_use]
    pub const fn handler(&self) -> AbilityHandler {
        self.handler
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DefinitionRef {
    Agent(&'static str),
    Skill(&'static str),
    Command(&'static str),
}

const PLAN: AbilityDefinition = AbilityDefinition {
    name: "plan",
    description: "Plan a task in read-only mode.",
    input: InputKind::Task,
    policy: AbilityPolicy::PlanMode,
    task_transform: TaskTransform::Identity,
    handler: AbilityHandler::PlanMode,
    definitions: &[],
};

const IMPLEMENT: AbilityDefinition = AbilityDefinition {
    name: "implement",
    description: "Implement an approved plan.",
    input: InputKind::Task,
    policy: AbilityPolicy::RequiresPlan,
    task_transform: TaskTransform::Identity,
    handler: AbilityHandler::ImplementFromPlan,
    definitions: &[DefinitionRef::Agent("implementer")],
};

const REVIEW: AbilityDefinition = AbilityDefinition {
    name: "review",
    description: "Review a change and report findings.",
    input: InputKind::Task,
    policy: AbilityPolicy::ReadOnlyAgent,
    task_transform: TaskTransform::ReviewTarget,
    handler: AbilityHandler::Agent("reviewer"),
    definitions: &[DefinitionRef::Agent("reviewer")],
};

const AUDIT: AbilityDefinition = AbilityDefinition {
    name: "audit",
    description: "Inspect a workflow and rank findings with evidence and gaps.",
    input: InputKind::Task,
    policy: AbilityPolicy::CommandInPlan,
    task_transform: TaskTransform::Identity,
    handler: AbilityHandler::Command("audit"),
    definitions: &[
        DefinitionRef::Skill("audit"),
        DefinitionRef::Command("audit"),
    ],
};

const VERIFY: AbilityDefinition = AbilityDefinition {
    name: "verify",
    description: "Check reported findings against the code and diff.",
    input: InputKind::Task,
    policy: AbilityPolicy::ReadOnlyAgent,
    task_transform: TaskTransform::Identity,
    handler: AbilityHandler::Agent("verifier"),
    definitions: &[DefinitionRef::Agent("verifier")],
};

const SEARCH: AbilityDefinition = AbilityDefinition {
    name: "search",
    description: "Find definitions and callers without changing files.",
    input: InputKind::Task,
    policy: AbilityPolicy::ReadOnlyAgent,
    task_transform: TaskTransform::Identity,
    handler: AbilityHandler::Agent("explore"),
    definitions: &[DefinitionRef::Agent("explore")],
};

const ABILITIES: [AbilityDefinition; 6] = [PLAN, IMPLEMENT, REVIEW, AUDIT, VERIFY, SEARCH];

/// Returns every built-in ability in display order.
#[must_use]
pub const fn all() -> &'static [AbilityDefinition] {
    &ABILITIES
}

/// Finds a built-in ability by its stable name.
#[must_use]
pub fn ability(name: &str) -> Option<&'static AbilityDefinition> {
    ABILITIES.iter().find(|item| item.name == name)
}

/// Finds the ability that uses a supporting definition of the given kind and name.
#[must_use]
pub fn ability_for_definition(
    kind: DefinitionKind,
    name: &str,
) -> Option<&'static AbilityDefinition> {
    ABILITIES.iter().find(|ability| {
        ability
            .definitions
            .iter()
            .any(|definition| definition.matches(kind, name))
    })
}

impl DefinitionRef {
    fn matches(self, kind: DefinitionKind, name: &str) -> bool {
        match (self, kind) {
            (Self::Agent(candidate), DefinitionKind::Agent)
            | (Self::Skill(candidate), DefinitionKind::Skill)
            | (Self::Command(candidate), DefinitionKind::Command) => candidate == name,
            _ => false,
        }
    }
}
