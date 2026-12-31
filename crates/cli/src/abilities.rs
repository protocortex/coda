// SPDX-License-Identifier: Apache-2.0

//! Lists built-in abilities without starting the daemon.

use std::process::ExitCode;

use coda_abilities::{AbilityHandler, InputKind, all};
use coda_agents::Kind;
use coda_config::config::AbilityTarget;

use crate::cli::AbilitiesCommand;
use crate::context::{Context, Io};
use crate::error::CliError;

/// Runs one `coda abilities` subcommand.
///
/// # Errors
/// Returns an error when configuration, trust or output cannot be accessed.
pub fn run(
    ctx: &Context,
    io: &mut Io<'_>,
    command: &AbilitiesCommand,
) -> Result<ExitCode, CliError> {
    match command {
        AbilitiesCommand::List => list(io)?,
        AbilitiesCommand::Status => {
            let catalog = crate::agents::catalog_at(ctx, &ctx.cwd)?;
            let config = crate::daemon_cmd::load_config(&ctx.dirs)?;
            for ability in all() {
                let name = ability.name();
                if config.abilities.contains_key(name) {
                    continue;
                }
                writeln!(io.out, "{}: {}", name, catalog.ability_status(ability))?;
            }
            for (name, definition) in &config.abilities {
                if let Some(target) = definition.resolve() {
                    let disabled = config.defaults.capabilities.get(name) == Some(&false)
                        || matches!(target, AbilityTarget::Builtin(builtin)
                            if config.defaults.capabilities.get(builtin.name()) == Some(&false));
                    let status = if disabled {
                        "disabled in config.toml".to_owned()
                    } else {
                        match target {
                            AbilityTarget::Builtin(builtin) => catalog.ability_status(builtin),
                            AbilityTarget::Agent(agent) => {
                                catalog.definition_status(Kind::Agent, agent)
                            }
                            AbilityTarget::Command(command) => {
                                catalog.definition_status(Kind::Command, command)
                            }
                        }
                    };
                    writeln!(
                        io.out,
                        "{name}: user config, target {} ({status})",
                        definition.target
                    )?;
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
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
