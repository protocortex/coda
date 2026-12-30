// SPDX-License-Identifier: Apache-2.0

use coda_abilities::{
    AbilityHandler, AbilityPolicy, DefinitionKind, InputKind, TaskTransform, ability,
    ability_for_definition, all,
};

#[test]
fn built_in_abilities_have_unique_names_and_complete_metadata() {
    // Arrange
    let abilities = all();

    // Act
    let names: Vec<&str> = abilities
        .iter()
        .map(coda_abilities::AbilityDefinition::name)
        .collect();

    // Assert
    assert_eq!(
        names,
        ["plan", "implement", "review", "audit", "verify", "search"]
    );
    assert!(abilities.iter().all(|item| {
        !item.description().is_empty() && item.input() == InputKind::Task && !item.name().is_empty()
    }));
}

#[test]
fn a_named_ability_returns_its_policy_transform_and_handler() {
    // Arrange
    let review = ability("review").expect("review is built in");
    let audit = ability("audit").expect("audit is built in");

    // Act
    let review_parts = (review.policy(), review.task_transform(), review.handler());
    let audit_parts = (audit.policy(), audit.task_transform(), audit.handler());

    // Assert
    assert_eq!(
        review_parts,
        (
            AbilityPolicy::ReadOnlyAgent,
            TaskTransform::ReviewTarget,
            AbilityHandler::Agent("reviewer")
        )
    );
    assert_eq!(
        audit_parts,
        (
            AbilityPolicy::CommandInPlan,
            TaskTransform::Identity,
            AbilityHandler::Command("audit")
        )
    );
}

#[test]
fn supporting_definitions_map_to_their_ability() {
    // Arrange
    let definitions = [
        (DefinitionKind::Agent, "implementer", "implement"),
        (DefinitionKind::Agent, "reviewer", "review"),
        (DefinitionKind::Skill, "audit", "audit"),
        (DefinitionKind::Command, "audit", "audit"),
        (DefinitionKind::Agent, "verifier", "verify"),
        (DefinitionKind::Agent, "explore", "search"),
    ];

    // Act
    let mapped: Vec<Option<&str>> = definitions
        .iter()
        .map(|(kind, name, _)| {
            ability_for_definition(*kind, name).map(coda_abilities::AbilityDefinition::name)
        })
        .collect();

    // Assert
    assert_eq!(
        mapped,
        definitions
            .iter()
            .map(|(_, _, ability_name)| Some(*ability_name))
            .collect::<Vec<_>>()
    );
    assert!(ability("missing").is_none());
    assert!(ability_for_definition(DefinitionKind::Command, "missing").is_none());
}
