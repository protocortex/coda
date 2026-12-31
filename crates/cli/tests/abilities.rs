// SPDX-License-Identifier: Apache-2.0

mod common;

use std::fs;
use std::process::ExitCode;

use common::{cli, context, short_dir};

#[tokio::test]
async fn status_uses_user_abilities_and_ignores_project_ability_config() {
    // Arrange
    let home = short_dir();
    let project = short_dir();
    fs::write(
        home.path().join("config.toml"),
        "[abilities.inspect]\ntarget = \"review\"\npolicy = \"read-only-agent\"\n",
    )
    .unwrap();
    fs::create_dir(project.path().join(".coda")).unwrap();
    fs::write(
        project.path().join(".coda/config.toml"),
        "[abilities.inspect]\ntarget = \"implement\"\npolicy = \"requires-plan\"\n",
    )
    .unwrap();
    let mut ctx = context(home.path());
    ctx.cwd = project.path().to_path_buf();

    // Act
    let outcome = cli(&ctx, &["coda", "abilities", "status"], "").await;

    // Assert
    assert!(
        outcome.code == ExitCode::SUCCESS
            && outcome.out.contains("inspect: user config, target review"),
        "{}",
        outcome.out
    );
}

#[tokio::test]
async fn abilities_list_shows_the_catalog_when_all_abilities_are_disabled() {
    // Arrange
    let home = short_dir();
    fs::write(
        home.path().join("config.toml"),
        "[defaults.capabilities]\nplan = false\nimplement = false\nreview = false\naudit = false\nverify = false\nsearch = false\n",
    )
    .unwrap();
    let ctx = context(home.path());

    // Act
    let outcome = cli(&ctx, &["coda", "abilities", "list"], "").await;

    // Assert
    assert_eq!(outcome.code, ExitCode::SUCCESS, "{}", outcome.err);
    for name in ["plan", "implement", "review", "audit", "verify", "search"] {
        let line = outcome
            .out
            .lines()
            .find(|line| line.starts_with(name))
            .unwrap_or_else(|| panic!("missing {name} in {}", outcome.out));
        assert!(line.contains("input: task"), "{line}");
        assert!(line.contains("handler:"), "{line}");
    }
}
