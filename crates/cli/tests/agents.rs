// SPDX-License-Identifier: Apache-2.0

//! `coda agents lint` and `coda agents trust`, in-process and as the real binary.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};

use coda_agents::Catalog;
use common::{cli, context, short_dir};

const GOOD_AGENT: &str = "---\nname: \"scout\"\n\
    description: \"Finds code. Use when exploring. Do not use when editing.\"\n\
    tier: \"fast\"\neffort: \"low\"\ntools: [\"read\", \"grep\"]\n---\nExplore.\n";

fn write(base: &Path, rel: &str, text: &str) {
    let path = base.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A repository root with the user config directory in the same place.
fn repo() -> tempfile::TempDir {
    let dir = short_dir();
    fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

#[tokio::test]
async fn ability_status_reports_a_user_override_and_a_disabled_ability() {
    // Arrange
    let dir = repo();
    write(
        dir.path(),
        "agents/reviewer.md",
        &GOOD_AGENT.replace("scout", "reviewer"),
    );
    write(
        dir.path(),
        "config.toml",
        "[defaults.capabilities]\nsearch = false\n",
    );
    let ctx = context(dir.path());

    // Act
    let outcome = cli(&ctx, &["coda", "abilities", "status"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(outcome.out.contains("review: agent reviewer (user)"));
    assert!(outcome.out.contains("search: disabled in config.toml"));
}

#[tokio::test]
async fn ability_status_tracks_project_trust_for_a_reviewer_override() {
    // Arrange
    let dir = repo();
    write(
        dir.path(),
        ".coda/agents/reviewer.md",
        &GOOD_AGENT.replace("scout", "reviewer"),
    );
    let ctx = context(dir.path());
    let status = ["coda", "abilities", "status"];

    // Act
    let pending = cli(&ctx, &status, "").await;
    let trust = cli(&ctx, &["coda", "agents", "trust"], "").await;
    let active = cli(&ctx, &status, "").await;

    // Assert
    assert_eq!(trust.code, ExitCode::SUCCESS, "{}", trust.err);
    assert!(
        pending
            .out
            .contains("review: agent reviewer (built-in), project override pending trust")
    );
    assert!(
        active
            .out
            .contains("review: agent reviewer (trusted project)"),
        "{}",
        active.out
    );
}

#[tokio::test]
async fn a_named_ability_cannot_use_a_project_agent_before_trust() {
    // Arrange
    let dir = repo();
    write(
        dir.path(),
        "config.toml",
        "[abilities.inspect]\ntarget = \"agent:scout\"\npolicy = \"read-only-agent\"\n",
    );
    write(dir.path(), ".coda/agents/scout.md", GOOD_AGENT);
    write(
        dir.path(),
        ".coda/config.toml",
        "[abilities.inspect]\ntarget = \"implement\"\npolicy = \"requires-plan\"\n",
    );
    let ctx = context(dir.path());
    let status = ["coda", "abilities", "status"];

    // Act
    let pending = cli(&ctx, &status, "").await;
    let trust = cli(&ctx, &["coda", "agents", "trust"], "").await;
    let active = cli(&ctx, &status, "").await;

    // Assert
    assert_eq!(trust.code, ExitCode::SUCCESS, "{}", trust.err);
    assert!(
        pending.out.contains(
            "inspect: user config, target agent:scout (agent scout (project pending trust))"
        ),
        "{}",
        pending.out
    );
    assert!(
        active
            .out
            .contains("inspect: user config, target agent:scout (agent scout (trusted project))"),
        "{}",
        active.out
    );
}

#[tokio::test]
async fn lint_passes_on_good_files() {
    // Arrange
    let dir = repo();
    write(dir.path(), "agents/scout.md", GOOD_AGENT);
    let ctx = context(dir.path());

    // Act
    let outcome = cli(&ctx, &["coda", "agents", "lint"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
}

#[tokio::test]
async fn list_names_the_built_in_agents_and_a_user_file_of_the_same_name_replaces_one() {
    // Arrange
    let dir = repo();
    write(
        dir.path(),
        "agents/reviewer.md",
        &GOOD_AGENT.replace("scout", "reviewer"),
    );
    let ctx = context(dir.path());

    // Act
    let outcome = cli(&ctx, &["coda", "agents", "list"], "").await;

    // Assert
    let builtins = Catalog::builtin();
    let expected: Vec<String> = builtins
        .agents()
        .map(|entry| {
            let source = if entry.def.name == "reviewer" {
                "user"
            } else {
                "built-in"
            };
            format!("agent {} ({source})", entry.def.name)
        })
        .chain(
            builtins
                .skills()
                .map(|e| format!("skill {} (built-in)", e.def.name)),
        )
        .chain(
            builtins
                .commands()
                .map(|e| format!("command {} (built-in)", e.def.name)),
        )
        .collect();
    let lines: Vec<&str> = outcome.out.lines().collect();
    assert_eq!(lines, expected);
}

#[tokio::test]
async fn lint_names_the_file_and_field_of_every_error_and_fails() {
    // Arrange
    let dir = repo();
    let bad = GOOD_AGENT
        .replace("\"fast\"", "\"turbo\"")
        .replace("\"low\"", "\"extreme\"")
        .replace("\"grep\"", "\"teleport\"");
    write(dir.path(), "agents/scout.md", &bad);
    let ctx = context(dir.path());

    // Act
    let outcome = cli(&ctx, &["coda", "agents", "lint"], "").await;

    // Assert
    assert_ne!(outcome.code, ExitCode::SUCCESS);
    for field in ["tier", "effort", "tools"] {
        assert!(
            outcome.err.contains(&format!("scout.md: {field}:")),
            "{}",
            outcome.err
        );
    }
}

#[tokio::test]
async fn lint_rejects_a_model_that_fits_no_tier() {
    // Arrange
    let dir = repo();
    let bad = GOOD_AGENT.replace("tier: \"fast\"", "model: \"gpt-5\"");
    write(dir.path(), "agents/scout.md", &bad);
    let ctx = context(dir.path());

    // Act
    let outcome = cli(&ctx, &["coda", "agents", "lint"], "").await;

    // Assert
    assert_ne!(outcome.code, ExitCode::SUCCESS);
    assert!(outcome.err.contains("scout.md: model:"), "{}", outcome.err);
}

#[tokio::test]
async fn lint_notes_a_description_without_guidance_and_passes() {
    // Arrange
    let dir = repo();
    let vague = GOOD_AGENT.replace(
        "Finds code. Use when exploring. Do not use when editing.",
        "Finds code.",
    );
    write(dir.path(), "agents/scout.md", &vague);
    let ctx = context(dir.path());

    // Act
    let outcome = cli(&ctx, &["coda", "agents", "lint"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    let noted = outcome
        .err
        .lines()
        .any(|line| line.starts_with("note: ") && line.contains("scout.md: description:"));
    assert!(noted, "{}", outcome.err);
}

#[tokio::test]
async fn lint_notes_an_unused_key_in_a_project_file_that_is_not_trusted() {
    // Arrange
    let dir = repo();
    let extra = GOOD_AGENT.replace("tier:", "color: \"blue\"\ntier:");
    write(dir.path(), ".coda/agents/scout.md", &extra);
    let ctx = context(dir.path());

    // Act
    let outcome = cli(&ctx, &["coda", "agents", "lint"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(outcome.err.contains("scout.md: color:"), "{}", outcome.err);
}

#[tokio::test]
async fn lint_output_carries_no_terminal_escape_from_a_definition_file() {
    // Arrange
    let dir = repo();
    let escaped = GOOD_AGENT.replace("\"grep\"", "\"\\u001b[2Jteleport\"");
    write(dir.path(), "agents/scout.md", &escaped);
    let ctx = context(dir.path());

    // Act
    let outcome = cli(&ctx, &["coda", "agents", "lint"], "").await;

    // Assert
    assert_ne!(outcome.code, ExitCode::SUCCESS);
    assert!(outcome.err.contains("teleport"), "{}", outcome.err);
    assert!(!outcome.err.contains('\u{1b}'), "{:?}", outcome.err);
}

#[tokio::test]
async fn trust_makes_project_files_usable_and_revoke_makes_them_pending_again() {
    // Arrange
    let dir = repo();
    write(dir.path(), ".coda/agents/scout.md", GOOD_AGENT);
    let ctx = context(dir.path());

    // Act
    let before = cli(&ctx, &["coda", "agents", "list"], "").await;
    let trust = cli(&ctx, &["coda", "agents", "trust"], "").await;
    let trusted = cli(&ctx, &["coda", "agents", "list"], "").await;
    let revoke = cli(&ctx, &["coda", "agents", "trust", "--revoke"], "").await;
    let after = cli(&ctx, &["coda", "agents", "list"], "").await;

    // Assert
    assert!(before.out.contains("pending"), "{}", before.out);
    assert_eq!(trust.code, ExitCode::SUCCESS, "{}", trust.err);
    assert!(
        trusted.out.contains("agent scout (project)"),
        "{}",
        trusted.out
    );
    assert_eq!(revoke.code, ExitCode::SUCCESS, "{}", revoke.err);
    assert!(after.out.contains("pending"), "{}", after.out);
    assert!(!after.out.contains("agent scout"), "{}", after.out);
}

#[tokio::test]
async fn editing_or_adding_a_project_file_withdraws_trust_until_trusted_again() {
    // Arrange
    let dir = repo();
    write(dir.path(), ".coda/agents/scout.md", GOOD_AGENT);
    let ctx = context(dir.path());
    cli(&ctx, &["coda", "agents", "trust"], "").await;
    let trusted = cli(&ctx, &["coda", "agents", "list"], "").await;

    // Act
    write(
        dir.path(),
        ".coda/agents/scout.md",
        &GOOD_AGENT.replace("Explore.", "Do something else."),
    );
    let edited = cli(&ctx, &["coda", "agents", "list"], "").await;
    let linted = cli(&ctx, &["coda", "agents", "lint"], "").await;
    cli(&ctx, &["coda", "agents", "trust"], "").await;
    write(
        dir.path(),
        ".coda/agents/extra.md",
        &GOOD_AGENT.replace("scout", "extra"),
    );
    let added = cli(&ctx, &["coda", "agents", "list"], "").await;
    cli(&ctx, &["coda", "agents", "trust"], "").await;
    let retrusted = cli(&ctx, &["coda", "agents", "list"], "").await;

    // Assert
    assert!(
        trusted.out.contains("agent scout (project)"),
        "{}",
        trusted.out
    );
    for stale in [&edited, &added] {
        assert!(!stale.out.contains("(project)"), "{}", stale.out);
        assert!(
            stale.out.contains("changed since they were trusted"),
            "{}",
            stale.out
        );
    }
    assert_eq!(linted.code, ExitCode::SUCCESS);
    assert!(
        linted.err.contains("changed since they were trusted"),
        "{}",
        linted.err
    );
    assert!(
        retrusted.out.contains("agent extra (project)"),
        "{}",
        retrusted.out
    );
    assert!(
        retrusted.out.contains("agent scout (project)"),
        "{}",
        retrusted.out
    );
}

#[tokio::test]
async fn trust_outside_a_git_repository_fails() {
    // Arrange
    let dir = short_dir();
    let mut ctx = context(dir.path());
    // Some sandboxes mount a .git directory under /tmp.
    ctx.cwd = Path::new("/").to_path_buf();

    // Act
    let outcome = cli(&ctx, &["coda", "agents", "trust"], "").await;

    // Assert
    assert_ne!(outcome.code, ExitCode::SUCCESS);
    assert!(outcome.err.contains("git repository"), "{}", outcome.err);
}

#[test]
fn the_binary_lint_exits_non_zero_on_a_bad_file_and_zero_on_a_good_one() {
    // Arrange
    let dir = repo();
    write(dir.path(), "agents/scout.md", GOOD_AGENT);
    let run = |dir: &Path| {
        Command::new(env!("CARGO_BIN_EXE_coda"))
            .args(["agents", "lint"])
            .env("CODA_HOME", dir)
            .current_dir(dir)
            .output()
            .unwrap()
    };

    // Act
    let good = run(dir.path());
    write(
        dir.path(),
        "agents/scout.md",
        &GOOD_AGENT.replace("\"fast\"", "\"turbo\""),
    );
    let bad = run(dir.path());

    // Assert
    assert!(good.status.success());
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("tier"));
}

#[tokio::test]
async fn disabling_bundled_agents_keeps_personal_definitions() {
    // Arrange
    let dir = repo();
    write(
        dir.path(),
        "config.toml",
        "[defaults]\nagents=false\nskills=false",
    );
    write(dir.path(), "agents/scout.md", GOOD_AGENT);
    let ctx = context(dir.path());
    // Act
    let outcome = cli(&ctx, &["coda", "agents", "list"], "").await;
    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    assert!(outcome.out.contains("scout"));
    assert!(!outcome.out.contains("reviewer"));
    assert!(!outcome.out.contains("skill audit"));
}
