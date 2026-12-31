# Working in coda

Rules for anyone changing this repository, human or agent. CI enforces the ones marked (CI).

The global engineering principles in `~/.codex/AGENTS.md` apply alongside these repository rules. The repository rules specify local requirements where the global guidance gives defaults.

## Feature ownership

Crate directories under `crates/` use short names without the `coda-` prefix. Keep the prefix in Cargo package names and Rust imports.

### User-facing applications

- `coda-cli` owns command entry points and application wiring for run, sessions, review, describe, changelog, provider and model selection, login, configuration, grants, checkpoints, schedules, worktrees, status, usage, and doctor.
- `coda-tui` owns terminal interaction, including transcripts, Markdown, input, permissions, the session picker, diff view, status and limits, notifications, todos, and work coordination.

### Ability definitions and configuration

- `coda-agents` owns agent, skill, and command definition formats, bundled definitions, catalog loading, validation, trust, dispatch support, and result handling.
- `coda-config` owns provider settings, prompts and modes, permissions, routing, hooks, review, worktrees, telemetry, tool servers, repository maps, and other user configuration.
- `coda-abilities` owns the shared built-in catalog, including stable names, inputs, policy requirements and handler metadata. Configuration, definition loading, TUI dispatch and daemon execution remain in their respective crates. Agents, skills, commands and deterministic code can implement abilities.

### Runtime, protocol, and persistence

- `coda-client` owns client connections and subscriptions to the daemon.
- `coda-protocol` owns RPC methods, events, schemas, identifiers, and shared wire types.
- `coda-core` owns shared turn machinery, including tool permissions, budgets, compaction, history, hooks, loop guards, prompts, repair, repository maps, steering, tasks, and tool handling.
- `coda-daemon` owns session and backend lifecycle, RPC dispatch, scheduling, worktrees, checkpoints, grants, recovery, receipts, usage, and scheduled work.
- `coda-store` owns SQLite state, including events, sessions and backend threads, checkpoints, grants, queues, schedules, receipts, review memory, and migrations.

### Providers, code intelligence, and tools

- `coda-providers` owns Anthropic and OpenAI-compatible API adapters, Claude Code and Codex CLI backends, model discovery, account and limit reporting, HTTP, streaming, and provider test backends.
- `coda-index` owns local workspace walking, incremental index updates, and Tree-sitter symbol extraction. It currently includes Rust and TypeScript-family grammars.
- `coda-tools` owns tools exposed to model sessions, including read, grep, code search, edit, write, bash, git, skill, task, todo, ask, fetch, and tool-server operations.

### Review, support, and validation

- `coda-review` owns review chunking, context, diffs, guidance, issue links, rules, findings, rendering, memory, skip handling, and verification.
- `coda-telemetry` owns telemetry setup and attributes.
- `coda-testkit` owns reusable test fixtures and helpers, including backend transcript fixtures.
- `coda-selfhost` owns checks Coda runs on its own repository.
- `docs/` owns user, development, release, and roadmap documentation. `schema/` holds checked-in schemas. `scripts/` holds repository helper scripts and their tests.

### Where future work fits

- Ability system: extend the shared contract across CLI, TUI, daemon, configuration and bundled definitions. Do not make agent or skill names the ability API.
- Local code intelligence: expand `coda-index` for more languages and LSP support, then expose deterministic search through `coda-tools` and the ability layer.
- Scheduling and capacity: extend the existing scheduler in `coda-daemon` and queue and schedule persistence in `coda-store` rather than adding a parallel scheduler crate.
- Simulation and replay: begin with deterministic fixtures and replay support in `coda-testkit`. Extract a simulation crate only if the logic becomes shared runtime functionality.
- Providers and model discovery: extend `coda-providers`. Keep CLI and TUI provider selection as callers of that API.
- Usage display and rich output: extend `coda-tui` and provider and daemon reporting. Mermaid rendering belongs with TUI rendering.

Keep Coda integrated in one repository. Abilities provide the user-facing capability model while existing crates own domain work, runtime, persistence, providers, and presentation. A separate stored engine remains separate.

## Before you push

Run the checks CI runs, from the repository root:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace
bash scripts/check-spdx.sh
bash scripts/check-conflict-markers.sh
```

`cargo test --workspace` works too if you do not have nextest. See [docs/ci.md](docs/ci.md) for each job and script.

## Tests

- Write the failing test first, run it and see it fail for the reason you expect, then write the fix.
- Name a test for the behavior, as a sentence: `a_failed_edit_leaves_the_index_alone`.
- Lay a test out as `// Arrange`, `// Act`, `// Assert`. Assert one behavior.
- Never wait on the wall clock to make a test pass. Block on the event (a child exiting, a message arriving) or use a seam such as `Sleeper` or `Clock`. `std::thread::sleep` is banned by `clippy.toml` (CI). For a child process use `coda_testkit::wait::output_within`. For an event with nothing to block on, such as a file appearing, use `coda_testkit::wait::poll_until`.
- A time limit in a test is an upper bound, not a duration. Make it generous, because a loaded machine stalls for seconds.
- Keep real time only for tests that run a real subprocess.
- A flaky test is a bug. Do not retry it or add a sleep. Find the race and remove it.
- Tests never use a real model API or an API key. A live check must be opt-in and use the installed `claude` or `codex` login, as described in [docs/live-recording.md](docs/live-recording.md).
- Leave no daemon running after a test (CI checks with `scripts/check-leaked-daemons.sh`).

## Code

- Name every magic value as a constant. Do not repeat a literal.
- Write no comment unless it explains a why the code cannot show. Do not restate what the code does.
- Suppress a lint with `#[expect(..., reason = "...")]`. Every suppression needs a reason (CI), and an expectation that is no longer needed warns, so remove it. Use `allow` only where an `expect` cannot hold, such as a test helper that each test binary uses differently.
- No `unsafe` in this workspace (the workspace forbids it).
- Pin every dependency with an exact version (`=1.2.3`) in the `Cargo.toml` that declares it. `cargo deny check` must pass (CI).
- Start every new `.rs`, `.sh`, `.yml` and `.yaml` file with `SPDX-License-Identifier: Apache-2.0` in the first three lines (CI).
- Never leave a merge conflict marker in a file (CI).
- Write shell scripts for `bash` that stop on an unset variable or a failed step, and give each a test in `scripts/tests/`. Do not depend on `jq`.

## Writing

- When you finish a roadmap task, update the progress checklist in `docs/roadmap.md`. In the user update, list completed and pending tasks, put the next task first and link the roadmap commit. Mark local work as local.

- Use plain, simple English in code comments, docs, commit messages and pull request text. Give the reason for a change, not only what changed.
- Do not use em dashes or en dashes.
- Add a line under `[Unreleased]` in `CHANGELOG.md` for every change a user can see, under `Added`, `Changed` or `Fixed`. Update the docs under `docs/` and the README when you change what they describe.

## Commits and pull requests

- One logical change per pull request, with one commit. Sign it (`git commit -S -s`).
- Use a conventional commit title: `feat(daemon): ...`, `fix(cli): ...`, `test: ...`, `ci: ...`, `docs: ...`. Put `Closes #N` in the pull request body.
- Do not merge with failing checks. If main moved, rebase and run the checks again.
