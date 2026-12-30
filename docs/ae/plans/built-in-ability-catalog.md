# Built-in ability catalog
Status: approved

## Goal

Define the six core abilities in one catalog and use that catalog for TUI validation and execution plus CLI discovery. This closes the first P0 item in `docs/roadmap.md`.

## Evidence

- `crates/coda-tui/src/app.rs` validates ability names and treats `plan` and `implement` as special cases.
- `crates/coda-tui/src/sessions.rs` maps `review`, `search` and `verify` to agents in a second match.
- `crates/coda-tui/src/commands.rs` lists slash commands in a separate static help string.
- `crates/coda-config/src/config.rs` stores ability switches as `BTreeMap<String, bool>`.
- `crates/coda-agents/src/catalog.rs` maps selected built-in definitions to ability names in another match.
- `crates/coda-cli/src/agents.rs` lists agents, skills and commands. It has no ability listing.
- `crates/coda-daemon/src/turn.rs` requires agent runs to use plan mode. The plan-mode broker constrains delegated work.

## Design

Add a small `coda-abilities` crate that owns built-in metadata and declarative handlers. Keep it independent of agent, skill and command definitions. The existing workspace already lets both `coda-cli` and `coda-tui` depend on shared library crates. `coda-agents` can depend on `coda-abilities` to replace its local definition-to-ability match without a dependency cycle.

Each definition has a stable name, a short description, one task-text input, a policy requirement, a task transformation and a handler. Use task transformations `Identity` and `ReviewTarget`. Use policy variants `PlanMode`, `RequiresPlan`, `ReadOnlyAgent` and `CommandInPlan`. Handler variants cover plan mode, implement from plan, a named agent and a named command. Map the abilities as follows.

- `plan` uses `PlanMode`, `Identity` and the plan mode handler.
- `implement` uses `RequiresPlan`, `Identity` and the implement-from-plan handler.
- `review` uses `ReadOnlyAgent`, `ReviewTarget` and the `reviewer` agent.
- `audit` uses `CommandInPlan`, `Identity` and the `audit` command.
- `verify` uses `ReadOnlyAgent`, `Identity` and the `verifier` agent.
- `search` uses `ReadOnlyAgent`, `Identity` and the `explore` agent.

`ReviewTarget` keeps `review_prompt` behavior. It uses the default phrase for an empty task and includes the given review target otherwise.

`ReadOnlyAgent` requires the session to be in plan mode. Keep the current refusal when the session is in another mode. The daemon's plan-mode broker remains the permission boundary, even if a user agent file adds write tools. `CommandInPlan` sends the resolved command prompt directly when the session is already in plan mode. Otherwise it enters plan mode and sends the prompt. The session stays in plan mode after the turn.

Keep the current config keys and permission behavior. The TUI reads handler metadata instead of maintaining a second list. `review`, `verify` and `search` keep their current agent paths and plan-mode requirement. `audit` resolves through the existing command catalog and runs under plan mode, which remains active after the turn. A pending project override does not replace a runnable bundled command. If no runnable command exists and a project definition waits for trust, preserve the existing trust refusal. If no command exists for either reason, show a clear unavailable notice. `plan` and `implement` keep their current mode transitions. Add `coda abilities list` as an offline command that prints each catalog entry's name, description, input and handler. It lists catalog definitions regardless of whether current configuration makes each ability runnable. Do not add user-defined ability files or `coda run --ability` in this change.

This first slice does not change how `[defaults.agents]`, `[defaults.commands]` or `[defaults.capabilities]` resolve conflicts. The next roadmap item will define effective availability and source reporting for abilities whose supporting definitions are disabled or replaced.

## Files and components

- Add `crates/coda-abilities` with the catalog types and definitions.
- Add `coda-abilities` to `crates/coda-agents/Cargo.toml`, `crates/coda-tui/Cargo.toml` and `crates/coda-cli/Cargo.toml`.
- Add the crate to the workspace and `Cargo.lock`.
- Update `crates/coda-agents/src/catalog.rs` to use the shared definition mapping.
- Update `crates/coda-tui/src/app.rs`, `commands.rs` and `sessions.rs` to validate and dispatch from the catalog.
- Update `crates/coda-cli/src/cli.rs`, `lib.rs` and a new `crates/coda-cli/src/abilities.rs` for `coda abilities list`.
- Add focused tests to `coda-abilities`, `coda-agents`, `coda-tui` and `coda-cli`.
- Add a daemon regression test that a user-defined read-only agent cannot write while an ability runs under plan mode.
- Update `README.md`, `docs/agents.md`, `docs/config.md` and `CHANGELOG.md` for the new command and ability behavior.

## Acceptance

- The catalog exposes exactly the six named built-in abilities with non-empty descriptions and explicit input, policy, task transformation and handler data.
- TUI ability parsing and execution consult the catalog. Unknown names and disabled abilities keep clear refusal messages.
- Every existing ability keeps its current behavior. `audit` runs its bundled prompt after the TUI enters plan mode.
- `review` keeps the existing `review_prompt` task transformation, including the default target when the task is empty.
- When the audit command is disabled or unavailable, `/ability audit` refuses with a clear notice. A pending project override leaves a runnable bundled command active. When no runnable command exists, an untrusted project command keeps the existing trust refusal.
- A trusted project command named `audit` can replace the prompt text but cannot change the catalog's `CommandInPlan` policy.
- A user agent definition that adds a write tool cannot make a `ReadOnlyAgent` ability write while the session is in plan mode.
- `coda abilities list` works without a running daemon and reports the same catalog entries used by the TUI.
- A CLI test disables all six abilities and confirms the catalog command still lists all six definitions.
- The CLI list describes built-in definitions. It does not claim that configuration makes every listed ability runnable.
- `coda agents list` retains its current output and purpose.
- Ability definitions select handlers and policy requirements. The daemon remains the authority for permission checks.

## Implementation segments

### Segment 1: Add the shared catalog

1. Add the crate manifest and minimal library target, add the workspace member and consumer dependencies, and update the lockfile.
2. Write catalog tests for the six names, complete metadata, unique names, lookup behavior, task transformations and definition mapping. Run `cargo test -p coda-abilities` and observe the expected failure because the catalog API does not exist yet.
3. Implement the catalog types, definitions, lookup and definition mapping. Run `cargo test -p coda-abilities` and confirm the tests pass.

### Segment 2: Wire the CLI and TUI

1. Add failing CLI tests for `coda abilities list`, including listing all definitions when config disables them. Run the tests and observe the expected failure before implementing the offline list command.
2. Add failing TUI tests for each ability handler, review task transformation, unknown names, disabled abilities, unavailable and pending audit command cases, a trusted project audit override that cannot change its policy, and audit's plan-mode state after the turn. Run the tests and observe the expected failures before implementation.
3. Add a failing daemon test for a user-defined agent that adds a write tool. Have the fake agent attempt a write, then assert the broker denies it and the target file stays unchanged before changing the policy path.
4. Replace the TUI name and handler matches and built-in ability help text with catalog-driven behavior. Use the shared mapping in `coda-agents`.
5. Update the README, agent and config docs, and changelog.
6. Run `cargo test -p coda-abilities -p coda-agents -p coda-daemon -p coda-tui -p coda-cli`, then run the checks listed in the repository `AGENTS.md`.

Segment 2 depends on Segment 1. No segment depends on work from a later segment.

## Verification

Write each focused failing test first and observe the expected failure. Run the affected package tests, then the repository CI checks before completion. Keep live provider tests opt-in. Manually run `coda abilities list` without a daemon. Start the TUI with the faux provider in a temporary `CODA_HOME`, run `/ability audit`, and confirm the status shows plan mode and the audit prompt runs. Confirm plan mode remains active after the turn. Stop the temporary daemon after the check.

## Quality gate

- Fact check: PASS. Confirmed all six mappings, review transformation, daemon policy, paths, dependencies and test order.
- Plan critique: PASS. Confirmed scope and architecture, including review transformation and audit mode outcome.
- Test review: WARN. The reviewer asked for an attempted write and unchanged-file assertion. The plan now states both checks.
