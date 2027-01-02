// SPDX-License-Identifier: Apache-2.0

//! `coda` and `coda tui` choose between the TUI and plain output by an injected
//! terminal check, and `coda init` writes a starter config once.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;

use coda_cli::{TuiFuture, exit};
use coda_client::Client;
use coda_config::config::{Config, Dirs};
use coda_config::timing::Timing;
use coda_store::DB_FILE_NAME;
use coda_tui::Startup;
use coda_tui::commands::UserCommands;
use common::{StopDaemon, calls, cli, context, fake_claude, home_with, short_dir};

const LAUNCH_MARKER: &str = "tui-launched";
const COMMANDS_MARKER: &str = "tui-commands";
const CACHE_MARKER: &str = "tui-cache-hint";
const NO_TERMINAL_MESSAGE: &str = "needs an interactive terminal";
const FAUX_ENABLED: &str = "[providers.faux]\nenabled = true\nscript = \"/x/script.json\"\n";

/// Stands in for the TUI: checks the daemon answers on the socket it is given
/// and leaves a note of how it was started and which commands it was given.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the launcher type gives the startup away"
)]
fn record_launch(
    socket: &Path,
    timing: Timing,
    startup: Startup,
    commands: UserCommands,
) -> TuiFuture<'_> {
    Box::pin(async move {
        Client::connect(socket, timing)
            .await
            .expect("the daemon should answer before the TUI starts");
        let run_dir = socket.parent().unwrap();
        fs::write(
            run_dir.join(COMMANDS_MARKER),
            commands.help_lines().join("\n"),
        )
        .unwrap();
        fs::write(
            run_dir.join(CACHE_MARKER),
            format!(
                "ttl={} min={}",
                startup.cache_hint.ttl.as_secs(),
                startup.cache_hint.min_tokens
            ),
        )
        .unwrap();
        fs::write(
            run_dir.join(LAUNCH_MARKER),
            format!(
                "needs_setup={} hooks_configured={} notify={:?}",
                startup.needs_setup, startup.hooks_configured, startup.notify
            ),
        )
        .unwrap();
        Ok(())
    })
}

fn launch_note(base: &Path) -> Option<String> {
    let note = Dirs::from_base(base).run_dir().join(LAUNCH_MARKER);
    fs::read_to_string(note).ok()
}

#[tokio::test]
async fn bare_coda_on_a_terminal_starts_the_daemon_and_runs_the_tui() {
    // Arrange
    let dir = short_dir();
    fs::write(Dirs::from_base(dir.path()).config_file(), "").unwrap();
    let _stop = StopDaemon::new(dir.path());
    let mut ctx = context(dir.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert_eq!(
        launch_note(dir.path()).as_deref(),
        Some("needs_setup=true hooks_configured=false notify=Bell"),
        "no provider is enabled in a fresh home"
    );
}

#[tokio::test]
async fn bare_coda_without_a_terminal_prints_the_status_as_before() {
    // Arrange
    let dir = short_dir();
    let _stop = StopDaemon::new(dir.path());
    let mut ctx = context(dir.path());
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(outcome.out.starts_with("daemon is running (pid "));
    assert_eq!(launch_note(dir.path()), None);
}

#[tokio::test]
async fn coda_tui_on_a_terminal_runs_the_tui() {
    // Arrange
    let dir = short_dir();
    let _stop = StopDaemon::new(dir.path());
    let mut ctx = context(dir.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda", "tui"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(launch_note(dir.path()).is_some());
}

#[tokio::test]
async fn coda_tui_without_a_terminal_fails_and_says_why() {
    // Arrange
    let dir = short_dir();
    let mut ctx = context(dir.path());
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda", "tui"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::from(exit::FAILURE));
    assert!(outcome.err.contains(NO_TERMINAL_MESSAGE), "{}", outcome.err);
    assert_eq!(launch_note(dir.path()), None);
}

fn cache_note(base: &Path) -> Option<String> {
    let note = Dirs::from_base(base).run_dir().join(CACHE_MARKER);
    fs::read_to_string(note).ok()
}

#[tokio::test]
async fn the_tui_is_told_when_to_warn_about_a_cold_cache() {
    // Arrange
    let configured = short_dir();
    fs::write(
        Dirs::from_base(configured.path()).config_file(),
        format!("[tui]\ncache_ttl_secs = 600\ncache_hint_tokens = 2000\n{FAUX_ENABLED}"),
    )
    .unwrap();
    let plain = short_dir();
    let mut notes = Vec::new();

    // Act
    for dir in [&configured, &plain] {
        let _stop = StopDaemon::new(dir.path());
        let mut ctx = context(dir.path());
        ctx.is_tty = true;
        ctx.launch_tui = record_launch;
        let outcome = cli(&ctx, &["coda"], "").await;
        assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
        notes.push(cache_note(dir.path()));
    }

    // Assert
    assert_eq!(notes[0].as_deref(), Some("ttl=600 min=2000"));
    assert_eq!(notes[1].as_deref(), Some("ttl=300 min=50000"));
}

#[tokio::test]
async fn an_enabled_provider_means_the_tui_needs_no_setup() {
    // Arrange
    let dir = short_dir();
    let _stop = StopDaemon::new(dir.path());
    fs::write(Dirs::from_base(dir.path()).config_file(), FAUX_ENABLED).unwrap();
    let mut ctx = context(dir.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda", "tui"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert_eq!(
        launch_note(dir.path()).as_deref(),
        Some("needs_setup=false hooks_configured=false notify=Bell")
    );
}

#[tokio::test]
async fn a_config_with_hooks_tells_the_tui_so() {
    // Arrange
    let dir = short_dir();
    let _stop = StopDaemon::new(dir.path());
    let hooks = "[[hooks]]\nevent = \"pre_tool\"\ncommand = [\"/bin/true\"]\n";
    fs::write(
        Dirs::from_base(dir.path()).config_file(),
        format!("{hooks}{FAUX_ENABLED}"),
    )
    .unwrap();
    let mut ctx = context(dir.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda", "tui"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert_eq!(
        launch_note(dir.path()).as_deref(),
        Some("needs_setup=false hooks_configured=true notify=Bell")
    );
}

#[tokio::test]
async fn the_tui_is_started_with_the_notification_mode_of_the_config() {
    // Arrange
    let dir = short_dir();
    let _stop = StopDaemon::new(dir.path());
    fs::write(
        Dirs::from_base(dir.path()).config_file(),
        format!("[tui]\nnotify = \"osc9\"\n{FAUX_ENABLED}"),
    )
    .unwrap();
    let mut ctx = context(dir.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda", "tui"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert_eq!(
        launch_note(dir.path()).as_deref(),
        Some("needs_setup=false hooks_configured=false notify=Osc9")
    );
}

#[tokio::test]
async fn init_writes_a_starter_config_that_parses_with_no_provider_enabled() {
    // Arrange
    let dir = short_dir();
    let ctx = context(dir.path());
    let config_file = Dirs::from_base(dir.path()).config_file();

    // Act
    let outcome = cli(&ctx, &["coda", "init"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(outcome.out.contains(&config_file.display().to_string()));
    assert!(
        outcome.out.contains("coda daemon restart"),
        "{}",
        outcome.out
    );
    let parsed = Config::load(&config_file).unwrap();
    assert_eq!(parsed.unknown_keys, Vec::<String>::new());
    assert!(parsed.config.providers.values().all(|p| !p.enabled));
    let text = fs::read_to_string(&config_file).unwrap();
    for name in ["claude_code", "codex", "anthropic", "openai_compat", "faux"] {
        assert!(text.contains(&format!("[providers.{name}]")), "{name}");
    }
}

#[tokio::test]
async fn init_refuses_to_overwrite_an_existing_config() {
    // Arrange
    let dir = short_dir();
    let ctx = context(dir.path());
    let config_file = Dirs::from_base(dir.path()).config_file();
    fs::write(&config_file, FAUX_ENABLED).unwrap();

    // Act
    let outcome = cli(&ctx, &["coda", "init"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::from(exit::FAILURE));
    assert!(outcome.err.contains("already exists"), "{}", outcome.err);
    assert_eq!(fs::read_to_string(&config_file).unwrap(), FAUX_ENABLED);
}

const CHECK_COMMAND: &str = "---\nname: \"check\"\ndescription: \"Reviews a change.\"\n\
    argument-hint: \"<change>\"\n---\nReview $ARGUMENTS.\n";
const DEPLOY_COMMAND: &str = "---\nname: \"deploy\"\ndescription: \"Ships it.\"\n---\nDeploy.\n";

fn commands_note(base: &Path) -> String {
    let note = Dirs::from_base(base).run_dir().join(COMMANDS_MARKER);
    fs::read_to_string(note).expect("the TUI was not launched")
}

/// A home that is also a repository root, so project definitions are looked for in it.
fn repo_home() -> tempfile::TempDir {
    let dir = short_dir();
    fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

fn write_file(base: &Path, rel: &str, text: &str) {
    let path = base.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[tokio::test]
async fn the_tui_is_given_the_users_command_files() {
    // Arrange
    let dir = repo_home();
    let _stop = StopDaemon::new(dir.path());
    write_file(dir.path(), "commands/check.md", CHECK_COMMAND);
    let mut ctx = context(dir.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda", "tui"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    let note = commands_note(dir.path());
    assert!(
        note.contains("/check <change>: Reviews a change. (user)"),
        "{note}"
    );
}

#[tokio::test]
async fn the_tui_starts_with_a_warning_when_the_command_files_cannot_be_loaded() {
    // Arrange
    let dir = repo_home();
    let _stop = StopDaemon::new(dir.path());
    write_file(dir.path(), "commands/check.md", CHECK_COMMAND);
    let mut ctx = context(dir.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;
    // The first start brings the daemon up, and it creates the store.
    cli(&ctx, &["coda", "tui"], "").await;
    let db = Dirs::from_base(dir.path()).data_dir().join(DB_FILE_NAME);
    fs::set_permissions(&db, fs::Permissions::from_mode(0o000)).unwrap();

    // Act
    let outcome = cli(&ctx, &["coda", "tui"], "").await;
    fs::set_permissions(&db, fs::Permissions::from_mode(0o600)).unwrap();

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    let note = commands_note(dir.path());
    assert!(note.contains("command files could not be loaded"), "{note}");
    assert!(!note.contains("/check"), "{note}");
}

#[tokio::test]
async fn a_project_command_is_pending_for_the_tui_until_the_repository_is_trusted() {
    // Arrange
    let dir = repo_home();
    let _stop = StopDaemon::new(dir.path());
    write_file(dir.path(), ".coda/commands/deploy.md", DEPLOY_COMMAND);
    let mut ctx = context(dir.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    cli(&ctx, &["coda", "tui"], "").await;
    let before = commands_note(dir.path());
    cli(&ctx, &["coda", "agents", "trust"], "").await;
    cli(&ctx, &["coda", "tui"], "").await;
    let after = commands_note(dir.path());

    // Assert
    assert!(
        before.contains("/deploy: project command, pending"),
        "{before}"
    );
    assert!(after.contains("/deploy: Ships it. (project)"), "{after}");
}

#[tokio::test]
async fn the_tui_offers_to_log_a_logged_out_backend_in_and_a_yes_runs_the_vendor_login() {
    // Arrange
    let bin = short_dir();
    let claude = fake_claude(bin.path(), 0, false);
    let home = home_with(&claude);
    let _stop = StopDaemon::new(home.path());
    let mut ctx = context(home.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda"], "y\n").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(
        outcome.out.contains("Run `claude auth login`"),
        "{}",
        outcome.out
    );
    assert!(calls(bin.path()).contains(&"auth login".to_owned()));
    assert!(launch_note(home.path()).is_some());
}

#[tokio::test]
async fn declining_the_login_offer_still_opens_the_tui() {
    // Arrange
    let bin = short_dir();
    let claude = fake_claude(bin.path(), 0, false);
    let home = home_with(&claude);
    let _stop = StopDaemon::new(home.path());
    let mut ctx = context(home.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda", "tui"], "n\n").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(!calls(bin.path()).contains(&"auth login".to_owned()));
    assert!(launch_note(home.path()).is_some());
}

#[tokio::test]
async fn a_failed_login_is_reported_and_the_tui_still_opens() {
    // Arrange
    let bin = short_dir();
    let claude = fake_claude(bin.path(), 1, false);
    let home = home_with(&claude);
    let _stop = StopDaemon::new(home.path());
    let mut ctx = context(home.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda"], "y\n").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(outcome.err.contains("exited"), "{}", outcome.err);
    assert!(launch_note(home.path()).is_some());
}

#[tokio::test]
async fn coda_tmux_prints_the_settings_and_starts_nothing() {
    // Arrange
    let home = short_dir();
    let ctx = context(home.path());

    // Act
    let outcome = cli(&ctx, &["coda", "tmux"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(
        outcome.out.contains("extended-keys-format csi-u"),
        "{}",
        outcome.out
    );
    assert!(!ctx.dirs.socket_path().exists());
}

#[tokio::test]
async fn a_logged_in_backend_gets_no_offer() {
    // Arrange
    let bin = short_dir();
    let claude = fake_claude(bin.path(), 0, true);
    let home = home_with(&claude);
    let _stop = StopDaemon::new(home.path());
    let mut ctx = context(home.path());
    ctx.is_tty = true;
    ctx.launch_tui = record_launch;

    // Act
    let outcome = cli(&ctx, &["coda"], "y\n").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(!outcome.out.contains("Run `"), "{}", outcome.out);
    assert!(!calls(bin.path()).contains(&"auth login".to_owned()));
}
