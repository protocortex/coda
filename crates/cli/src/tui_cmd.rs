// SPDX-License-Identifier: Apache-2.0

//! The front door: `coda` and `coda tui` open the terminal UI against the daemon.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use coda_config::timing::Timing;
use coda_tui::cache_hint::CacheHint;
use coda_tui::clipboard::Clipboard;
use coda_tui::commands::UserCommands;
use coda_tui::tmux::{self, Tmux};
use coda_tui::{Startup, TuiError};
use tracing::{info, warn};

use crate::agents::catalog_at;
use crate::autostart::ensure_daemon;
use crate::context::{Context, Io};
use crate::daemon_cmd::load_config;
use crate::error::CliError;
use crate::login;

/// The boxed future of a TUI run.
pub type TuiFuture<'a> = Pin<Box<dyn Future<Output = Result<(), TuiError>> + 'a>>;

/// Runs the TUI on the daemon socket. `Startup` says what the config needs the
/// UI to show; the commands are the slash commands from command files.
pub type TuiLauncher = for<'a> fn(&'a Path, Timing, Startup, UserCommands) -> TuiFuture<'a>;

/// Launches the real terminal UI.
pub fn real_tui(
    socket: &Path,
    timing: Timing,
    startup: Startup,
    commands: UserCommands,
) -> TuiFuture<'_> {
    Box::pin(coda_tui::run(socket, timing, startup, commands))
}

/// Starts the daemon when absent and runs the TUI against it.
///
/// # Errors
/// Returns the errors of [`ensure_daemon`] and of reading the config, or
/// [`CliError::Tui`] when the UI fails.
pub async fn open(ctx: &Context, io: &mut Io<'_>, force: bool) -> Result<(), CliError> {
    // The TUI opens its own link; keeping this one would count as an extra client.
    drop(ensure_daemon(ctx, io, force).await?);
    let config = load_config(&ctx.dirs)?;
    login::offer_logins(io, &config).await?;
    let startup = Startup {
        needs_setup: !config.providers.values().any(|p| p.enabled),
        hooks_configured: !config.hooks.is_empty(),
        notify: config.tui.notify,
        cache_hint: CacheHint {
            ttl: Duration::from_secs(config.tui.cache_ttl_secs),
            min_tokens: config.tui.cache_hint_tokens,
        },
        mouse: config.tui.mouse,
        theme: Some(config.tui.theme.as_str()),
        tmux: config.tui.tmux.then(|| tmux_around(ctx)).flatten(),
        clipboard: Clipboard::detect(|name| std::env::var(name).ok(), cfg!(target_os = "macos")),
    };
    info!(?startup, "opening the terminal UI");
    let models = crate::models::catalog(&config).await;
    let initial = crate::run::pick_backend(&config);
    let commands = file_commands(ctx)
        .with_modes(config.modes)
        .with_models(initial, models)
        .with_ability_definitions(config.abilities)
        .with_abilities(config.defaults.capabilities);
    let socket = ctx.dirs.socket_path();
    (ctx.launch_tui)(&socket, ctx.timing, startup, commands).await?;
    Ok(())
}

fn tmux_around(ctx: &Context) -> Option<Tmux> {
    let variable = |name: &str| std::env::var_os(name);
    Tmux::detect(variable, ctx.dirs.base(), &ctx.dirs.data_dir())
}

/// `coda tmux`: prints the settings Coda needs in tmux.
///
/// # Errors
/// Returns the error of writing to the output.
pub fn print_tmux_config(io: &mut Io<'_>) -> Result<(), CliError> {
    write!(io.out, "{}", tmux::CONFIG)?;
    Ok(())
}

/// The slash commands from command files. A store or catalog that cannot be
/// read must not keep the user out of the UI, so it becomes a warning there.
fn file_commands(ctx: &Context) -> UserCommands {
    match catalog_at(ctx, &ctx.cwd) {
        Ok(catalog) => {
            if !catalog.problems().is_empty() {
                warn!(
                    problems = catalog.problems().len(),
                    "some definition files were skipped; run `coda agents lint` to see why"
                );
            }
            UserCommands::from_catalog(&catalog)
        }
        Err(error) => {
            warn!(%error, "the command files could not be loaded");
            UserCommands::unavailable(format!("the command files could not be loaded: {error}"))
        }
    }
}

/// `coda tui`: the UI, or a failure when there is no terminal to draw on.
///
/// # Errors
/// Returns [`CliError::NoTerminal`] without a terminal, else the errors of [`open`].
pub async fn tui(ctx: &Context, io: &mut Io<'_>, force: bool) -> Result<(), CliError> {
    if !ctx.is_tty {
        return Err(CliError::NoTerminal);
    }
    open(ctx, io, force).await
}
