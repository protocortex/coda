// SPDX-License-Identifier: Apache-2.0

//! Files written for Claude Code load from Coda's folders without an edit.

use std::fs;
use std::path::Path;

use coda_agents::{
    Catalog, Effort, Issue, SkillTool, Tier, parse_agent, parse_command, parse_skill, trust_project,
};
use coda_store::Store;
use tempfile::TempDir;

const SKILL: &str = "---\nname: pdf\ndescription: Fills in PDF forms.\n---\nOpen the form.\n";

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn agent(extra: &str) -> String {
    format!("---\nname: scout\ndescription: Finds code.\n{extra}---\nYou find code.\n")
}

fn fields(result: Result<impl std::fmt::Debug, Vec<Issue>>) -> Vec<String> {
    result.unwrap_err().into_iter().map(|i| i.field).collect()
}

fn notes(catalog: &Catalog) -> String {
    let lines: Vec<String> = catalog.notes().iter().map(ToString::to_string).collect();
    lines.join("\n")
}

#[test]
fn a_claude_code_agent_maps_its_tools_model_and_effort() {
    // Arrange
    let text = agent("tools: Read, Grep, Glob, Bash\nmodel: haiku\neffort: low\n");

    // Act
    let def = parse_agent(&text, "scout").unwrap();

    // Assert
    assert_eq!(def.tools, ["read", "grep", "list", "bash"]);
    assert_eq!((def.tier, def.effort), (Tier::Fast, Effort::Low));
    assert_eq!(def.body, "You find code.\n");
}

#[test]
fn each_claude_model_name_picks_a_tier() {
    for (model, tier) in [
        ("haiku", Tier::Fast),
        ("sonnet", Tier::Standard),
        ("opus", Tier::Deep),
        ("claude-opus-5-5", Tier::Deep),
        ("inherit", Tier::Standard),
    ] {
        // Act
        let def = parse_agent(&agent(&format!("model: {model}\n")), "scout").unwrap();

        // Assert
        assert_eq!(def.tier, tier, "{model}");
    }
}

#[test]
fn an_agent_that_lists_no_tools_gets_every_tool() {
    // Act
    let def = parse_agent(&agent(""), "scout").unwrap();

    // Assert
    assert_eq!(def.tools, coda_tools::TOOL_NAMES);
}

#[test]
fn a_tool_list_can_be_a_yaml_list() {
    for list in [
        "tools:\n  - Read\n  - Edit\n",
        "tools:\n- Read\n- Edit\n",
        "tools: [Read, \"Edit\"]\n",
    ] {
        // Act
        let def = parse_agent(&agent(list), "scout").unwrap();

        // Assert
        assert_eq!(def.tools, ["read", "edit"], "{list}");
    }
}

#[test]
fn a_disallowed_tool_with_a_pattern_removes_the_whole_tool() {
    // Arrange
    let text = agent("disallowedTools: Write, Bash(rm:*), Edit\n");

    // Act
    let def = parse_agent(&text, "scout").unwrap();

    // Assert
    for banned in ["bash", "edit", "multi_edit", "write"] {
        assert!(!def.tools.iter().any(|t| t == banned), "{banned}");
    }
    assert!(def.tools.iter().any(|t| t == "read"));
}

#[test]
fn a_tool_limited_to_some_uses_is_not_given_whole() {
    // Act
    let def = parse_agent(&agent("tools: Read, Bash(git log:*, ls)\n"), "scout").unwrap();

    // Assert
    assert_eq!(def.tools, ["read"]);
}

#[test]
fn an_agent_in_plan_permission_mode_cannot_change_anything() {
    // Act
    let def = parse_agent(&agent("permissionMode: plan\n"), "scout").unwrap();

    // Assert
    for banned in ["bash", "edit", "multi_edit", "write"] {
        assert!(!def.tools.iter().any(|t| t == banned), "{banned}");
    }
}

#[test]
fn an_empty_tool_list_gives_no_tools() {
    // Act
    let def = parse_agent(&agent("tools:\n"), "scout").unwrap();

    // Assert
    assert!(def.tools.is_empty(), "{:?}", def.tools);
}

#[test]
fn a_skill_folder_loads_as_a_skill_and_a_slash_command() {
    // Arrange
    let home = TempDir::new().unwrap();
    write(home.path(), "skills/pdf/SKILL.md", SKILL);

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    assert_eq!(catalog.problems(), []);
    assert_eq!(catalog.skill("pdf").unwrap().def.body, "Open the form.\n");
    let command = catalog.runnable_command("pdf").unwrap();
    assert_eq!(
        command.def.expand("w2.pdf").unwrap(),
        "Open the form.\n\n\nw2.pdf"
    );
}

#[test]
fn a_command_file_wins_over_the_slash_command_of_a_skill() {
    // Arrange
    let home = TempDir::new().unwrap();
    write(home.path(), "skills/pdf/SKILL.md", SKILL);
    write(
        home.path(),
        "commands/pdf.md",
        "---\ndescription: Mine\nargument-hint: \"[file]\"\n---\nDo $ARGUMENTS\n",
    );

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    let command = &catalog.runnable_command("pdf").unwrap().def;
    assert_eq!(command.expand("x").unwrap(), "Do x");
    assert_eq!(command.argument_hint.as_deref(), Some("[file]"));
}

#[test]
fn a_skill_the_user_cannot_invoke_has_no_slash_command() {
    // Arrange
    let home = TempDir::new().unwrap();
    let text = SKILL.replace("---\nOpen", "user-invocable: false\n---\nOpen");
    write(home.path(), "skills/pdf/SKILL.md", &text);

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    assert!(catalog.skill("pdf").is_some());
    assert!(catalog.runnable_command("pdf").is_err());
}

#[test]
fn a_skill_closed_to_the_model_is_only_a_slash_command() {
    // Arrange
    let home = TempDir::new().unwrap();
    let text = SKILL.replace("---\nOpen", "disable-model-invocation: true\n---\nOpen");
    write(home.path(), "skills/pdf/SKILL.md", &text);

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    assert!(catalog.runnable_command("pdf").is_ok());
    let tool = SkillTool::from_catalog(&catalog).unwrap();
    assert!(!tool.names().contains(&"pdf"));
}

#[test]
fn settings_coda_does_not_use_are_noted_and_the_file_still_loads() {
    // Arrange
    let home = TempDir::new().unwrap();
    let text = agent("tools: Read, WebSearch\ncolor: blue\nmaxTurns: 5\n");
    write(home.path(), "agents/scout.md", &text);

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    assert_eq!(catalog.problems(), []);
    assert!(catalog.dispatchable("scout").is_ok());
    let notes = notes(&catalog);
    for expected in ["WebSearch", "maxTurns"] {
        assert!(notes.contains(expected), "{expected} not in {notes}");
    }
}

#[test]
fn shell_text_and_bundled_files_that_will_not_work_are_noted() {
    // Arrange
    let home = TempDir::new().unwrap();
    write(
        home.path(),
        "skills/pdf/SKILL.md",
        &format!("{SKILL}State: !`git status`\nRun ${{CLAUDE_SKILL_DIR}}/x.sh\n"),
    );
    write(home.path(), "skills/pdf/references/form.md", "fields");

    // Act
    let notes = notes(&Catalog::load(home.path(), None));

    // Assert
    for expected in ["!`command`", "${CLAUDE_", "other files"] {
        assert!(notes.contains(expected), "{expected} not in {notes}");
    }
}

#[test]
fn quoted_folded_and_commented_values_read_as_yaml_does() {
    for (value, expected) in [
        ("plain # a comment", "plain"),
        ("\"a \\\"b\\\"\\n\\u00e9\"  # c", "a \"b\"\n\u{e9}"),
        ("'it''s'", "it's"),
        (">-\n  one\n  two\n\n  three", "one two\nthree"),
        ("|\n  one\n    two\n", "one\n  two\n"),
        ("one\n  two", "one two"),
    ] {
        // Arrange
        let text = format!("---\nname: s\n# note\ndescription: {value}\n---\nbody");

        // Act
        let skill = parse_skill(&text, "s").unwrap();

        // Assert
        assert_eq!(skill.description, expected, "{value}");
    }
}

#[test]
fn a_header_that_could_be_read_two_ways_is_refused() {
    for header in [
        "tools: Read\ntools: Bash\n",
        "tools: *all\n",
        "tools: !custom Read\n",
        "tools: {a: b}\n",
        "tools: [Read\n",
        "tools: \"Read\n",
        "\ttools: Read\n",
        "tools: Read\n\t  edit: x\n",
        "tools: Read\njust words\n",
    ] {
        // Act
        let result = parse_agent(&agent(header), "scout");

        // Assert
        assert!(result.is_err(), "{header}");
    }
}

#[test]
fn a_command_without_a_name_takes_the_file_name() {
    // Act
    let command = parse_command("---\ndescription: Ship it\n---\nShip", "ship").unwrap();

    // Assert
    assert_eq!(command.name, "ship");
}

#[test]
fn a_skill_folder_named_with_a_dot_keeps_its_whole_name_in_the_problem() {
    // Arrange
    let home = TempDir::new().unwrap();
    write(home.path(), "skills/pdf.v2/SKILL.md", SKILL);

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    assert!(catalog.skill("pdf").is_none());
    assert!(catalog.problems()[0].message.contains("pdf.v2"));
}

#[test]
fn swapping_two_trusted_skill_folders_withdraws_the_trust() {
    // Arrange
    let (home, repo, data) = (
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
    );
    let one = "---\ndescription: One\n---\n1";
    let two = "---\ndescription: Two\n---\n2";
    write(repo.path(), ".coda/skills/a/SKILL.md", one);
    write(repo.path(), ".coda/skills/b/SKILL.md", two);
    let mut store = Store::open(&data.path().join("data")).unwrap();
    trust_project(&mut store, repo.path()).unwrap();
    write(repo.path(), ".coda/skills/a/SKILL.md", two);
    write(repo.path(), ".coda/skills/b/SKILL.md", one);

    // Act
    let catalog = Catalog::load_trusted(&store, home.path(), Some(repo.path())).unwrap();

    // Assert
    assert!(catalog.skill("a").is_none());
    assert_eq!(catalog.pending()[0].name(), Some("a"));
}

#[test]
fn an_untrusted_project_skill_folder_is_pending_and_adds_no_command() {
    // Arrange
    let (home, repo) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    write(repo.path(), ".coda/skills/pdf/SKILL.md", SKILL);

    // Act
    let catalog = Catalog::load(home.path(), Some(repo.path()));

    // Assert
    assert!(catalog.skill("pdf").is_none());
    assert!(catalog.runnable_command("pdf").is_err());
    assert_eq!(catalog.pending()[0].name(), Some("pdf"));
}

#[test]
#[cfg(unix)]
fn a_symlinked_skill_folder_is_refused() {
    // Arrange
    let (home, outside) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    write(outside.path(), "pdf/SKILL.md", SKILL);
    fs::create_dir_all(home.path().join("skills")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("pdf"), home.path().join("skills/pdf")).unwrap();

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    assert!(catalog.skill("pdf").is_none());
    assert_eq!(catalog.problems().len(), 1);
}

#[test]
fn a_plain_value_with_colon_and_space_is_refused_as_yaml_refuses_it() {
    // Arrange
    let text = "---\nname: s\ndescription: fix: the bug\n---\nbody";

    // Act
    let result = parse_skill(text, "s");

    // Assert
    assert!(result.is_err());
}

#[test]
fn an_old_toml_header_is_refused_with_the_fix_named() {
    // Arrange
    let text = "+++\nname = \"scout\"\n+++\nbody\n";

    // Act
    let issues = parse_agent(text, "scout").unwrap_err();

    // Assert
    assert!(issues[0].message.contains("---"), "{issues:?}");
}

#[test]
fn a_description_without_when_to_use_is_a_note_and_the_agent_loads() {
    // Arrange
    let home = TempDir::new().unwrap();
    write(home.path(), "agents/scout.md", &agent(""));

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    assert_eq!(catalog.problems(), []);
    assert!(catalog.dispatchable("scout").is_ok());
    assert!(
        notes(&catalog).contains("when to use it and when not to"),
        "{}",
        notes(&catalog)
    );
}

#[test]
fn a_model_and_a_tier_together_are_refused() {
    // Act
    let result = parse_agent(&agent("model: haiku\ntier: deep\n"), "scout");

    // Assert
    assert!(result.is_err());
}

#[test]
fn a_model_coda_cannot_map_to_a_tier_is_refused() {
    // Act
    let result = parse_agent(&agent("model: gpt-5\n"), "scout");

    // Assert
    assert!(result.is_err());
}

#[test]
fn a_claude_file_with_hooks_is_refused_because_its_hooks_would_not_run() {
    // Arrange
    let text = agent("hooks:\n  PreToolUse:\n    - matcher: Bash\n");

    // Act
    let result = parse_agent(&text, "scout");

    // Assert
    assert_eq!(fields(result), ["hooks"]);
}

#[test]
fn the_fable_model_runs_on_the_deep_tier() {
    // Act
    let def = parse_agent(&agent("model: fable\n"), "scout").unwrap();

    // Assert
    assert_eq!(def.tier, Tier::Deep);
}

#[test]
fn a_skill_that_places_its_arguments_gets_them_once() {
    // Arrange
    let home = TempDir::new().unwrap();
    write(
        home.path(),
        "skills/pdf/SKILL.md",
        "---\nname: pdf\ndescription: Fills in forms.\n---\nOpen $ARGUMENTS now.\n",
    );

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    let command = &catalog.runnable_command("pdf").unwrap().def;
    assert_eq!(command.expand("w2.pdf").unwrap(), "Open w2.pdf now.");
}

#[test]
fn a_hidden_folder_among_the_skills_is_skipped() {
    // Arrange
    let home = TempDir::new().unwrap();
    write(home.path(), "skills/.trash/old/SKILL.md", SKILL);

    // Act
    let catalog = Catalog::load(home.path(), None);

    // Assert
    assert_eq!(catalog.problems(), []);
}
