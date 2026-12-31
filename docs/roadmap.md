# Coda roadmap

This roadmap captures the product direction discussed for Coda. It is a working plan, not a release commitment: the stages are ordered by dependency and value, with no calendar estimates. Features marked as current are present in the repository; the rest are proposed or need further implementation.

## Product direction

Coda should be an opinionated coding harness that users can reshape. It should do as much work as possible locally and deterministically, using language tooling and algorithms for work that does not need model judgement. Models should handle the parts that cannot be resolved reliably by those methods.

The main product boundaries are:

- **Abilities are the user-facing capability layer.** A user chooses what Coda can do, such as plan, implement, review, audit, verify or search. An ability may use deterministic code, a model, an agent, a skill or a command internally. Abilities are not synonyms for agents or skills.
- **Defaults are useful and granular.** Coda ships an opinionated set of abilities and supporting definitions. Users can turn individual abilities off, replace or add their own abilities and definitions, and customize prompts, commands, modes and configuration.
- **Keep the product integrated.** Bring scheduling and capacity-management ideas, plus deterministic simulation and replay techniques, into Coda as native capabilities. Do not make Coda depend on separate products for these features. Leon remains a separate stored engine.
- **Support both hosted and local work.** Provide a common provider facade for direct APIs, OpenAI-compatible endpoints and installed agent CLIs, with local development through services such as Ollama.

## Roadmap

### Priority and delivery order

Priority describes sequence and product value, not release dates. Status records what the repository supports today. A partial item has working pieces but does not meet its exit check.

| Priority | Feature | Status | Exit check |
| --- | --- | --- | --- |
| P0 | Built-in ability catalog and execution | Current | One catalog defines stable names, descriptions, task inputs, policy needs and handlers for plan, implement, review, audit, verify and search. The TUI uses it to validate and run abilities. The CLI lists the same definitions. |
| P1 | User-owned abilities and clear configuration | Current | Users can disable, replace or add abilities independently using built-in targets, agents or commands with matching policies. The UI and CLI show each active definition's source and trust state. |
| P1 | Deterministic code navigation and search | Current | Search and symbol lookup return local results without model interpretation, with documented fallbacks when language services are missing. |
| P1 | Provider parity and honest usage | Partial | The same configured ability can use supported API and CLI backends. Model choices and usage details reflect what each backend reports. |
| P1 | TUI workflow completion | Partial | Users can queue and steer turns, recover queued prompts, and see held queues. The UI reports session attention and fork lineage. See [#364](https://github.com/protocortex/coda/issues/364), [#365](https://github.com/protocortex/coda/issues/365), [#333](https://github.com/protocortex/coda/issues/333) and [#389](https://github.com/protocortex/coda/issues/389). |
| P1 | End-to-end workflow evidence | Partial | Offline fixtures cover ability runs, provider failures and recovery. A small sample app can be built and checked with a clear report of what passed, failed or was skipped. |
| P2 | Coda-owned scheduling and capacity | Proposed | Coda can explain why independent work started, waited, stopped or resumed, and can recover interrupted work safely. |
| P2 | Deterministic simulation and replay | Proposed | Recorded inputs can compare queue and recovery policies before those policies affect user work. |
| P3 | Advanced scheduling policies | Research | A more complex policy has measured gains over a simple queue on representative workloads. |

### Progress checklist

Update this checklist when a task finishes. Link completed work to its commit and keep the next task at the top of the pending list. The table above tracks whole features.

**Complete**

- [x] P0. Define the six built-in abilities in [one catalog](https://github.com/protocortex/coda/commit/c6098e049d267d4ecbffa8cedb971a1cd2d29c80).
- [x] P0. Use the catalog for [TUI dispatch, help and `coda abilities list`](https://github.com/protocortex/coda/commit/f1fedcdddee85a2272eeb385644d5bf2f1b0088f).
- [x] P1. Show [configured handlers and project trust](https://github.com/protocortex/coda/commit/275ce500f5a0b2715f42d4b513f838111f0636b6) in `coda abilities status` and TUI `/help`. Verify that a custom reviewer cannot edit files in plan mode.
- [x] P1. Add user ability definitions and policy checks, with named agents and commands and project trust tests. Local work, uncommitted.
- [x] P1. Return local search and symbol results with documented fallbacks for stale, empty, unavailable and unsupported indexes. Local work, uncommitted.

**Pending**

- [ ] P1. Run the same ability across supported backends and report known usage.
- [ ] P1. Finish prompt queues, session attention and fork history in the TUI.
- [ ] P1. Add offline workflow checks for failures, recovery and a sample app.
- [ ] P2. Explain scheduling decisions and recover interrupted work.
- [ ] P2. Replay recorded inputs to compare queue and recovery policies.
- [ ] P3. Measure advanced scheduling policies against a simple queue.

Keep validation active throughout delivery. The P1 end-to-end evidence work supports every earlier feature and should grow with each ability and provider path.

### Stage 1: Establish the ability system and local-first core

Make abilities explicit, discoverable, configurable and consistently executable.

- Define a built-in ability catalog with stable names, descriptions, inputs, policy requirements and execution handlers.
- Ship the core abilities: plan, implement, review, audit, verify and search. Add test, describe and documentation abilities where they have clear, repeatable behavior.
- Let users disable or replace each default independently, define their own abilities, and connect them to their own prompts, agents, skills or commands.
- Make the deterministic path the default for code navigation and search. Add LSP and Tree-sitter support for Coda's supported languages, including symbol lookup and structured search, with clear fallbacks when language services are unavailable.
- Keep all writes and delegated work behind the ability's declared permission and mode policy.

**Exit signal:** a user can inspect the available abilities, configure one without disabling unrelated abilities, and run code search locally with results that do not depend on model interpretation.

### Stage 2: Make model and CLI backends work through one orchestration layer

Keep provider-specific details behind adapters while allowing Coda to send the right task, prompt and constraints to each backend.

- Finish a consistent facade for Anthropic API credentials and OpenAI-compatible APIs.
- Support Ollama for local development and retain OpenRouter support through the OpenAI-compatible path.
- Support installed Claude Code CLI and Codex CLI as streaming backends, using the user's existing login where available.
- Discover available models from installed CLIs dynamically and show the choices in Coda.
- Give each backend the selected ability's instructions and task context without requiring users to hand-build orchestration prompts.
- Surface provider and subscription usage information when an API or CLI exposes it; label unavailable metrics as unknown rather than inventing estimates.

**Exit signal:** the same configured ability can run against supported API and CLI backends, and backend-specific model and usage information is reported accurately.

### Stage 3: Finish configurable defaults and user-owned systems

Make customization a supported product path rather than an escape hatch.

- Keep system prompts, abilities, agents, skills, commands and modes independently configurable.
- Allow users to import or author their own abilities and supporting definitions while retaining Coda's opinionated default setup for users who want it.
- Show where an active definition came from and which user or project customization replaced a default.
- Define trust and precedence rules for project-provided abilities and instructions so a repository cannot silently grant itself permissions.

**Exit signal:** users can build a custom setup from selected defaults and their own definitions, and can understand which configuration is active and why.

### Stage 4: Improve the TUI for real coding work

Keep the interface simple while making long sessions and varied outputs easier to follow.

- Continue the redesign using the clear, compact patterns discussed from Coda's current tools and AETOP.
- Render Markdown cleanly, including tables, links and syntax-highlighted code; add Mermaid diagram rendering where terminal support allows it.
- Show the active ability, backend and model, along with relevant usage limits and reset information.
- Add provider-specific usage details when available for Claude Code, Codex, direct Anthropic API, OpenAI-compatible services and OpenRouter.
- Keep status information honest when a provider does not expose a quota or usage metric.

**Exit signal:** users can tell what Coda is doing, which backend is doing it, and what usage information is known without leaving the TUI.

### Stage 5: Add scheduling, capacity management and replay

Implement these capabilities inside Coda so the user gets one integrated workflow.

- Add Coda-owned task scheduling and capacity rules for abilities that can be divided into independent work. Use explicit task requirements, available capacity and predictable queue behavior to decide what can run.
- Use deterministic simulation and replayable inputs to compare scheduling and recovery policies before they affect user work.
- Make partial completion, blocked work, retries and cancellation visible and recoverable.
- Adopt a more complex scheduling policy only when measured workloads show a clear improvement over a simple deterministic queue.
- Keep Leon as a separate stored engine and define a clear boundary if Coda later needs to integrate with it.

**Exit signal:** Coda can explain why work was scheduled or deferred, recover interrupted work safely, and show evidence that a scheduling change improves real workloads.

### Stage 6: Validate the whole workflow and ship steadily

Use practical projects and repeatable checks to confirm that the product works end to end.

- Exercise the abilities and provider paths on a standard CRUD web application, such as a React to-do app with a REST API.
- Keep offline, deterministic fixtures for planning, implementation, review, verification, provider failure and recovery.
- Report what was checked, what was skipped or blocked, and what remains uncertain; do not present incomplete work as a clean success.
- Keep release notes and documentation aligned with shipped behavior, and promote roadmap items only when their acceptance signals are met.

**Exit signal:** a new user can configure a backend, ask Coda to build and verify a small application, inspect the work in the TUI, and understand the evidence behind the result.

## Current foundation

The repository already contains pieces of this direction: configurable prompts and modes, bundled agents and skills, granular built-in capability switches, a TUI with Markdown rendering, Claude Code and Codex integrations, OpenAI-compatible provider configuration, and some provider usage reporting. These are foundations rather than proof that the corresponding roadmap stages are complete. The first major gap is a complete ability system whose behavior is defined independently of the names of its supporting agents and skills.

## Scope notes

- This roadmap records direction from the conversation; it does not imply that every item was finalized as a requirement.
- OpenRouter remains supported, but it is not the first provider integration to optimize.
- No dates or estimates are attached. Sequence work by dependencies and measured value.
- Scheduling, capacity management, simulation and replay belong in Coda's implementation; Leon remains a separate stored engine.
