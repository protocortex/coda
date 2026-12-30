// SPDX-License-Identifier: Apache-2.0

//! Lists built-in abilities without starting the daemon.

use std::process::ExitCode;

use coda_abilities::{AbilityHandler, InputKind, all};

use crate::cli::AbilitiesCommand;
use crate::context::Io;
use crate::error::CliError;

/// Runs one `coda abilities` subcommand.
///
/// # Errors
/// Returns [`CliError::Output`] when output cannot be written.
pub fn run(io: &mut Io<'_>, command: &AbilitiesCommand) -> Result<ExitCode, CliError> {
    match command {
        AbilitiesCommand::List => list(io).map(|()| ExitCode::SUCCESS),
    }
}

fn list(io: &mut Io<'_>) -> Result<(), CliError> {
    for ability in all() {
        let input = match ability.input() {
            InputKind::Task => "task",
        };
        let handler = match ability.handler() {
            AbilityHandler::PlanMode => "plan mode".to_owned(),
            AbilityHandler::ImplementFromPlan => "implement from plan".to_owned(),
            AbilityHandler::Agent(name) => format!("agent {name}"),
            AbilityHandler::Command(name) => format!("command {name}"),
        };
        writeln!(
            io.out,
            "{}\t{}\tinput: {input}\thandler: {handler}",
            ability.name(),
            ability.description()
        )?;
    }
    Ok(())
}
