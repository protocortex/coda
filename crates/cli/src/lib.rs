// SPDX-License-Identifier: Apache-2.0

//! The `coda` command line: argument parsing, daemon start-up and the commands.

mod abilities;
mod agents;
pub mod autostart;
mod changelog;
mod checkpoints_cmd;
pub mod cli;
mod context;
mod daemon_cmd;
mod describe;
mod doctor;
mod error;
pub mod exit;
mod grant;
mod hooks_cmd;
mod init;
mod login;
mod models;
mod review;
mod review_context;
mod review_issues;
mod review_memory;
mod review_post;
mod review_route;
mod run;
mod schedule_cmd;
mod session;
mod size;
mod status;
mod tui_cmd;
mod usage;
mod worktree_cmd;

use std::ffi::OsString;
use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Command, DaemonAction, DaemonArgs, GrantCommand};
pub use crate::context::{Context, Io, Wait};
pub use crate::error::CliError;
pub use crate::run::MAX_COMMAND_INPUT_BYTES;
pub use crate::tui_cmd::{TuiFuture, TuiLauncher};

/// Runs one `coda` invocation and returns its exit code. `args` starts with the
/// program name.
pub async fn run<I, T>(args: I, ctx: &Context, io: &mut Io<'_>) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(usage) => return report_usage(&usage, io),
    };
    match execute(cli, ctx, io).await {
        Ok(code) => code,
        Err(failure) => {
            // Nowhere left to report a failed write to the error stream.
            let _ = writeln!(io.err, "coda: {failure}");
            ExitCode::from(if matches!(failure, CliError::UnknownMode(_)) {
                exit::USAGE
            } else {
                exit::FAILURE
            })
        }
    }
}

fn report_usage(usage: &clap::Error, io: &mut Io<'_>) -> ExitCode {
    let text = usage.render().to_string();
    // Nowhere left to report a failed write.
    if usage.use_stderr() {
        let _ = write!(io.err, "{text}");
        ExitCode::from(exit::USAGE)
    } else {
        let _ = write!(io.out, "{text}");
        ExitCode::SUCCESS
    }
}

async fn execute(cli: Cli, ctx: &Context, io: &mut Io<'_>) -> Result<ExitCode, CliError> {
    let force = cli.force;
    let done = match cli.command {
        Some(Command::Models) => return models::list(ctx, io).await,
        Some(Command::Run(args)) => return run::run(ctx, io, force, args).await,
        Some(Command::Doctor(args)) => return doctor::run(ctx, io, args).await,
        Some(Command::Login(args)) => return login::run(ctx, io, args).await,
        Some(Command::Review(args)) => return review::run(ctx, io, force, args).await,
        Some(Command::Agents(command)) => return agents::run(ctx, io, &command),
        Some(Command::Abilities(command)) => return abilities::run(ctx, io, &command),
        Some(Command::Checkpoints(command)) => return checkpoints_cmd::run(ctx, io, command).await,
        Some(Command::Worktree(command)) => return worktree_cmd::run(ctx, io, command).await,
        Some(Command::Describe(args)) => return describe::run(ctx, io, args).await,
        Some(Command::Changelog(args)) => return changelog::run(ctx, io, args).await,
        Some(Command::Hooks(command)) => return hooks_cmd::run(ctx, io, &command),
        Some(Command::Schedule(command)) => {
            return schedule_cmd::run(ctx, io, force, command).await;
        }
        Some(Command::Session(command)) => return session::run(ctx, io, force, command).await,
        None if ctx.is_tty => tui_cmd::open(ctx, io, force).await,
        None => status::start(ctx, io, force).await,
        Some(Command::Tui) => tui_cmd::tui(ctx, io, force).await,
        Some(Command::Init) => init::run(ctx, io),
        Some(Command::Tmux) => tui_cmd::print_tmux_config(io),
        Some(Command::Daemon(DaemonArgs { action: None })) => daemon_cmd::serve(ctx).await,
        Some(Command::Daemon(DaemonArgs {
            action: Some(DaemonAction::Restart),
        })) => daemon_cmd::restart(ctx, io, force).await,
        Some(Command::Status) => status::show(ctx, io).await,
        Some(Command::Ping) => status::ping(ctx, io).await,
        Some(Command::Grant(GrantCommand::Add(args))) => grant::add(ctx, io, force, args).await,
        Some(Command::Usage(args)) => usage::show(ctx, io, args).await,
    };
    done.map(|()| ExitCode::SUCCESS)
}
