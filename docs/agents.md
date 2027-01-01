# Agents, skills and commands

Definitions are Markdown files with a YAML header between two `---` lines, the same format Claude Code uses. Everything after the closing line is the body, which is the prompt. A Claude Code skill, agent or command file loads in Coda without changes, except in the cases listed under [Move from Claude Code](#move-from-claude-code).

Coda ignores a header key it does not use and still loads the file. `coda agents lint` prints a note for each one.

## Where files live

| Kind | User | Project |
| --- | --- | --- |
| Agents | `<CODA_HOME>/agents/<name>.md` | `<repo>/.coda/agents/<name>.md` |
| Skills | `<CODA_HOME>/skills/<name>/SKILL.md` | `<repo>/.coda/skills/<name>/SKILL.md` |
| Commands | `<CODA_HOME>/commands/<name>.md` | `<repo>/.coda/commands/<name>.md` |

A file is at most 64 KiB, must be a regular file (a symlink is refused, and so is a symlinked `.coda` folder or `agents`, `skills` or `commands` subfolder), and its `name` must equal its file name without `.md`. A skill's `name` must equal its folder name. A skill can also be a single file, `skills/<name>.md`, but not both at once. Names use lowercase letters, digits and hyphens. A leading byte order mark is ignored, and CRLF line endings are accepted.

## Move from Claude Code

Copy your files into the matching folder. No conversion is needed. These commands use the default home; use your own path when you set `CODA_HOME`:

```sh
mkdir -p ~/.config/coda/skills ~/.config/coda/agents ~/.config/coda/commands
cp -R ~/.claude/skills/. ~/.config/coda/skills/
cp -R ~/.claude/agents/. ~/.config/coda/agents/
cp -R ~/.claude/commands/. ~/.config/coda/commands/
coda agents lint
```

Skills and agents that came with a plugin live in the plugin's own folder, not in the folders above. Copy them from there.

`coda agents lint` lists what needs attention. A `note:` line means the file works but Coda leaves something out. Any other line is a problem to fix. `coda agents list` shows which versions are active. Restart the TUI to refresh its slash commands.

| In a Claude Code file | What Coda does |
| --- | --- |
| `tools: Read, Grep` or a YAML list | Both forms work. `Read`, `Grep`, `Glob`, `Bash`, `Edit`, `MultiEdit` and `Write` become `read`, `grep`, `list`, `bash`, `edit`, `multi_edit` and `write`. |
| No `tools` key | The agent gets every Coda tool. |
| `WebSearch`, `WebFetch`, `mcp__...` and other tools Coda does not have | Left out, with a note. |
| `Bash(git log:*)` | Coda cannot limit a tool to some uses, so the tool is not given. A note says so. |
| `disallowedTools` | The whole tool is removed, even when the entry names only some uses. Removing `edit` also removes `multi_edit`. |
| `permissionMode: plan` | Removes `bash`, `edit`, `multi_edit` and `write`. Other modes are ignored, with a note. |
| `model` | `haiku` runs on the `fast` tier, `sonnet` and `inherit` on `standard`, `opus` and `fable` on `deep`. A full model id is matched by the same names. Any other model is a problem. |
| `effort: xhigh` or `max` | Runs as `high`, with a note. |
| `user-invocable: false` | The skill gets no slash command. |
| `disable-model-invocation: true` | The model does not see the skill. You can still run it as a slash command. |
| `` !`command` ``, `${CLAUDE_...}` | Sent as written and not run or replaced, with a note. |
| Files beside `SKILL.md` | Not read, with a note. |
| `hooks` | The file is not loaded. See [Hooks](#hooks). |

A tool name that neither Coda nor Claude Code has is a problem, because a misspelled name could otherwise open or close the wrong tool.

Older Coda files start with `+++` and hold TOML. Coda no longer reads them. Change the `+++` lines to `---`, `key = "value"` to `key: "value"`, and `argument_hint` to `argument-hint`.

A matching name replaces a bundled definition. To start with only your own definitions, [disable the bundled groups](config.md#personal-defaults-and-modes). Project definitions still require trust.

## Agent

```
---
name: reviewer
description: Reviews a diff for bugs. Use when a change needs review. Do not use when code must be written.
tier: standard
effort: high
tools: [read, grep, code_search]
---
You review diffs. Report findings only.
```

| Field | Notes |
| --- | --- |
| `name` | Required. |
| `description` | Required. Routing reads it. Say when to use the agent ("Use when ...") and when not to ("Do not use ..."). Lint prints a note when either is missing. Put quotes around text that holds a colon followed by a space. |
| `tier` | `fast`, `standard` or `deep`. `standard` when unset. Name a `tier` or a `model`, not both. A `[routing]` table in `config.toml` maps it to a model (see [config.md](config.md)). |
| `effort` | `low`, `medium` or `high`. `medium` when unset. |
| `model` | A Claude Code model name, which picks a tier. See [Move from Claude Code](#move-from-claude-code). |
| `disallowedTools` | Tools to remove from the list. |
| `tools` | The only tools the agent can call. Without this key the agent gets all of them. The tools are `bash`, `code_outline`, `code_read_range`, `code_search`, `code_symbol`, `edit`, `git_diff`, `git_status`, `grep`, `list`, `multi_edit`, `read`, `retrieve`, `write`. `git_status` and `git_diff` exist only in a session whose folder is inside a working tree. They show only the session's folder and what is below it, run `git` with fixed read-only arguments and the same cleared environment as `bash`, and run no program named in the repository's own configuration (file system monitor, external diff, text conversion filter, or a clean or smudge filter that `.gitattributes` selects). Emptying filters needs git 2.31 or later, and stopping the transport program that a partial clone runs for a missing object needs git 2.44 or later. The tools check `git --version` once and refuse to run on an older git, or one whose version cannot be read, so the protection is never silently off. A long diff is shortened and the full text stays available to `retrieve`. An agent without `edit`, `write`, `multi_edit` and `bash` cannot change files, because the list holds no such tool, not because its prompt says so. `bash` can still change files, so an agent that has it is not read-only, and each command it runs goes through the permission broker. |

## Bundled workflows

Coda includes four workflows inspired by [Amplified Engineer skills](https://github.com/AmplifiedEngineer/skills). No installation or project files are needed.

| TUI example | What the prompt asks for |
| --- | --- |
| `/audit crates/store` | Inspect a workflow read-only and rank findings with evidence and gaps |
| `/debug parser fails on empty input` | Reproduce the symptom and isolate its cause |
| `/research compare the two cache backends` | Compare alternatives using source references |
| `/handoff retry work` | Summarize progress, checks and the next action in chat |

Use `/help` or `coda agents list` to see the active definitions. From the shell, run `coda run --command debug --args "parser fails on empty input"`. The scope is optional. The command sends the instructions and arguments as a prompt to your configured backend. These prompts grant no permissions. For enforced read-only operation, use plan mode.

Each workflow ships as both a command and a skill. Model-API sessions can request the skill body on demand. User and trusted project files override each kind separately. For example, `commands/debug.md` replaces the `/debug` command and leaves the model's skill alone. `skills/debug/SKILL.md` replaces both, unless you also have a `commands/debug.md`, which keeps the command.

## Skill

Header: `name`, `description`, and the optional `argument-hint`, `user-invocable` and `disable-model-invocation`. The body is the instructions.

```
---
name: triage
description: Sorts new issues. Use when issues need labels. Do not use when code must change.
argument-hint: "[label]"
---
Read each issue and suggest one label.
```

A skill is also a slash command, `/triage`, unless its header has `user-invocable: false`. What you type after the name replaces `$ARGUMENTS`, or goes after the instructions when the body has no `$ARGUMENTS`. A command file with the same name wins over the skill, except that your skill replaces a bundled command.

A model-API session (Anthropic, OpenAI-compatible) that has any skill gets one extra tool, `skill`. The tool's description is an index with one line per skill, `- name: description`, and its only argument is the name of a skill from that index. The model sees the names and descriptions in every request and pays for nothing else. A body enters the conversation only when the model calls `skill` for it, as that call's result. The index omits all bodies. Explicit commands send their expanded prompt directly.

A tool call, not an index in the system prompt, carries the load for three reasons. The model needs a way to ask for a body, and a file read cannot be it, because the file tools are confined to the workspace and a user skill lives outside it. The one place a body is returned is also the one place the size cap and the trust check apply.

The caps are fixed, in bytes or characters: the index lists at most 4 KiB of entries, in alphabetical order, with each description cut to 200 characters on one line, and says how many skills it left out (those cannot be loaded). A body longer than 32 KiB is cut and says so. That cap is the only one: the session's compaction of long tool results (above 16 KiB) leaves a skill body alone, so the model gets the instructions whole.

The skills and agents are read again once at every send. The daemon holds the store only to read the trust decision, and reads the files after, so a large folder does not keep other users of the store waiting. The skill index and the agent list of one send come from the same read. When the skills, the agents or the trust decision changed since the session's last send, for example you ran `coda agents trust --revoke`, edited a project skill or agent, or added a skill, the session's conversation is rebuilt from its stored history with the new index and agent list before the model is called. A skill that is gone is no longer in the index and a call for it is refused, and the same holds for the first send after a daemon restart. A skill body the session already loaded stays in its history after a revoke, and only new loads are refused. A rebuild keeps the tokens the session already spent, so it does not reset the session's token budget. The same holds after the daemon drops an idle conversation to make room, which keeps the send limits too (for the 64 most recently dropped sessions, and until the session is closed), and after a daemon restart, when the spent tokens are the sum of the session's stored usage. When nothing changed, the conversation is kept as it is. A skipped definition file is logged once when a conversation is built, and again only when the number of skipped files changes. The tool needs no permission prompt: it reads only definitions already admitted for the session.

Trust decides what is offered. A user skill and a skill of a trusted project are instructions, like any text you write for the model. A skill of a project that is not trusted, or that changed since it was trusted, is not in the catalog, so it is not in the index and cannot be loaded. Skills apply to model-API sessions only. Claude Code and Codex sessions run their own tools and have their own skill systems. A sub-agent started by `task` has no `skill` tool: it gets only the tools in its agent file, and `skill` is not a tool an agent file can name.

## Command

Header: `name`, `description`, and an optional `argument-hint` such as `<issue>`. The body is the prompt template.

```
---
name: check
description: Reviews a change.
argument-hint: "<change>"
---
Review $ARGUMENTS and report problems only.
```

A command file is a slash command in the TUI and a flag of `coda run`.

- **TUI.** Type `/check the parser change`. Everything after the command word is the arguments. The expanded prompt is sent as your message. `/help` lists the built-in commands, then every command file with its hint, description and source (`user` or `project`). The command files and the trust decision are read when the TUI starts, so restart it after you add or edit a command file, run `coda agents trust`, or run `coda agents trust --revoke`. When a definition file was skipped (a typo in its frontmatter, for example), the TUI says so when it opens and in `/help`, and `coda agents lint` names the file and the field. When a project command waits for trust and has the name of one of your user commands, your command runs, and the TUI says that the project file replaces it after you run `coda agents trust` and restart (a trusted project file wins over a user file of the same name).
- **`coda run`.** `coda run --command check --args "the parser change"` runs the same prompt headless. Without `--args`, standard input is the arguments when it is not a terminal and the command's prompt has a `$ARGUMENTS`, so `git diff | coda run --command check` passes the diff on. The command is looked up first, so an unknown or pending command fails before anything is read. A command with no `$ARGUMENTS` never reads standard input, and a terminal is never read. Input over 256 KiB (`MAX_COMMAND_INPUT_BYTES`) is an error, not a cut. `--command` cannot be combined with `--prompt`, and `--args` needs `--command`. A prompt that merely starts with `/` is never read as a command, so a pasted path cannot run one by mistake. When no command has the name and some definition files were skipped, the error says so and points at `coda agents lint`.

Expansion is plain text. Every `$ARGUMENTS` in the body is replaced by the arguments, trimmed, in one pass: text in the arguments that looks like `$ARGUMENTS`, `${VAR}` or `$(cmd)` is sent as typed and is never expanded again. No shell runs and no file is included. The blank space around the finished prompt is dropped. If the body has no `$ARGUMENTS` and arguments are given, nothing is sent and the command says it takes no arguments. If nothing is left of the prompt (an empty body, or a body that is only `$ARGUMENTS` run without arguments), nothing is sent and the command says the prompt is blank.

Which commands run:

- Only your own command files and the command files of a project you trusted (`coda agents trust`) run. A project command that waits for trust is listed in `/help` as pending, with the reason, and `/name` or `--command name` refuses to run it. In the TUI the refusal and the `/help` line say to restart the UI after trusting.
- A built-in TUI command (`/sessions`, `/new`, `/resume`, `/model`, `/backend`, `/plan`, `/implement`, `/help`, `/quit`) always wins a name clash. The command file is ignored, and the TUI says so in the transcript and in `/help`. A project command file that waits for trust is reported the same way when its name is a built-in, because trusting it would not make it run.
- `coda run --command` has no TUI built-ins, so a file named like one (`new.md`) runs there and not in the TUI.
- A name must match exactly: `/Deploy`, `/deploy/` and `--command ../deploy` are not `deploy`, and none reaches the model. A first word that is a command name followed only by slashes (`/deploy/`, `/deploy//`) is refused as a mistyped command, the same as `/quit/`. A first word with more after the slash, such as `/deploy/staging` or `/build/out.log`, is a path and the line is sent as a message.
- If the command files cannot be read when the TUI starts (for example the store is unreadable), the TUI still opens with its built-ins and shows a warning.

## Hooks

Hooks load only from the user's `config.toml`, as `[[hooks]]` entries. See [docs/config.md](config.md#hooks) for the events, the payload and what a failure does. A sub-agent's tool calls run the same `pre_tool` and `post_tool` hooks as the session's. A hook key (`hook`, `hooks`, `pre_tool`, `post_tool`, `pre_tool_use`, `post_tool_use`, `session_start`) in any definition file is an error, and that file is not loaded.

## Built-in abilities

Use `coda abilities status` in the project directory or `/abilities` in the TUI to inspect the configured handlers. The output names the built-in, user or trusted project definition in use. When a project override awaits trust, it shows the active fallback. A missing handler is unavailable. The current session mode and backend still determine whether a task can run. In the TUI, `/abilities <name>` also shows the input, policy and handler for one ability.

Run `coda abilities list` to see the six built-in ability names, descriptions, inputs and handlers. The command does not need a running daemon and lists the catalog even when config disables an ability.

In the TUI, `/ability <name> <task>` runs `plan`, `implement`, `review`, `audit`, `verify` or `search`. `plan` enters read-only plan mode and sends the task. `implement` leaves plan mode and sends the approved plan with the task. The `review`, `verify` and `search` abilities run their named agents in plan mode. `review` keeps the `/review` prompt that asks the reviewer to inspect the target. `audit` resolves the `audit` command and runs its prompt in plan mode. Plan mode remains active after an audit turn.

The local code navigation tools and their fallbacks are described in [Local code search](code-intelligence.md).

The ability policy comes from the built-in catalog. User or project agent and command files can change prompt text under the existing trust rules, but they cannot change an ability's mode or permission policy. The daemon remains the authority for tool permissions.

## Built-in agents

Seven agents ship in the binary. They are ordinary agent files that are checked by the same lint as yours, and `coda agents list` shows them as `built-in`.

| Agent | Tier | Tools | Use |
| --- | --- | --- | --- |
| `explore` | `fast` | `code_outline`, `code_read_range`, `code_search`, `code_symbol`, `grep`, `read`, `retrieve` | Finds where something is and how it works. Reports `path:line` places. |
| `reviewer` | `standard` | the same read-only tools | Reviews code and replies with a JSON report of classified findings (see [The result](#the-result)). |
| `verifier` | `standard` | the same read-only tools | Checks findings that another reviewer reported against the diff and the code, and replies with a score from 0 to 10 and a one-line reason for each. `coda review` uses it (see [docs/config.md](config.md#coda-review)). |
| `scribe` | `fast` | the same read-only tools | Writes one changelog entry for a change and picks its section. `coda changelog` uses it (see [docs/config.md](config.md#coda-changelog)). |
| `describer` | `fast` | the same read-only tools | Writes a draft title, summary and per-file notes for a change, and suggests labels from a list it is given. `coda describe` uses it (see [docs/config.md](config.md#coda-describe)). |
| `implementer` | `standard` | the read-only tools, `edit` and `bash` | Makes one clear change, runs the build or tests that cover it, and reports what it changed. |
| `tester` | `fast` | `bash`, `code_read_range`, `grep`, `read`, `retrieve` | Runs the tests or checks it is given and reports passes and failures. It has no `edit` tool, but `bash` can still change files; its prompt tells it to run and report, not to change files. |

`describer`, `explore`, `reviewer`, `scribe` and `verifier` have no `bash` and no `edit`, so they cannot change anything. `tester` has no `edit` tool, but its `bash` can change files, so it is not read-only: every command it runs goes through the permission broker (see [Dispatch](#dispatch-the-task-tool)), and the user can refuse it.

To change one, write a file with the same name. A user file in `<CODA_HOME>/agents/` replaces the built-in one entirely and may give it other tools. A project file in `.coda/agents/` replaces its description and prompt once the repository is trusted, but can only narrow its tools and keeps the tier and effort of the definition below it. Asking for other tools, another tier or another effort is not an error, but the request is ignored and `coda agents lint` reports it, naming the file and the field. An untrusted project file changes nothing: the built-in or user agent runs as it is.

## Precedence and trust

Bundled definitions load first, then user files, then project files. A user file with the same name replaces the built-in definition. A project file with the same name replaces the description and prompt of the definition below it, built-in or user. For an agent, the tier and effort below it stay, and the project's `tools` list can only narrow the one below it: a tool the earlier definition lacks is ignored and reported, and so is a tier or effort that differs from the one below. A project-only agent keeps its own tier, effort and `tools`.

Project files are untrusted prompt input. Until you trust the repository they are listed as pending and are never used, and nothing from them is used.

```
coda agents list            # usable definitions and pending project files
coda agents trust           # trust the project definitions of the current repository
coda agents trust --revoke  # stop trusting them
```

The decision is stored per repository root in the Coda database, with a digest of the trusted files: the sorted relative paths and content hashes of `.coda/agents`, `.coda/skills` and `.coda/commands` (`*.md`). If any of those files is edited, added or removed afterwards, every project definition goes back to pending and `coda agents list` and `coda agents lint` say they changed since they were trusted. Review the files, then run `coda agents trust` again. The digest is taken over the same bytes that are parsed, so a file edited while Coda loads cannot slip unreviewed text in. Only the store-backed loader can admit project files; nothing else can mark a repository as trusted.

## Lint

`coda agents lint` checks the user files and the project files of the current repository, trusted or not. It reports one line per problem as `<file>: <field>: <message>` on standard error and exits 22 when there is any. It rejects an unknown tier, effort, model or tool, a hook key, a missing `name` or `description`, and a name that does not match the file. Lines that start with `note:` name what Coda leaves out, such as a header key it does not use. Notes do not change the exit code.

## Dispatch: the `task` tool

A model-API session (the Anthropic and OpenAI-compatible providers) offers the model a `task` tool with two arguments, `agent` (a name) and `prompt`. The call runs that agent as a child conversation and gives the model the child's result as the tool result (see [The result](#the-result)). The tool lists the agents it can run in its description, which is built when the conversation starts and again when the agents change (see [Skill](#skill)). Claude Code and Codex sessions do not get `task`: those backends run their own agent loops, and Coda does not start sub-agents for them.

| Rule | Detail |
| --- | --- |
| Who can run | The built-in agents, the user's agents, and a project's agents once the repository is trusted. A name that only an untrusted project file defines is refused, and the refusal names `coda agents trust`. A file in an `agents` folder that was skipped (a typo in its frontmatter, for example) also refuses the call, with the problem in the refusal, so the built-in or user agent of the same name does not run in its place. The files are read again on every call, so an edit after trusting is caught. When the store cannot give the trust decision, only the built-in agents are listed and run, and the daemon log says why; a session that already has a conversation keeps it as it is for as long as the read keeps failing. |
| Fresh context | The child sees only the prompt, and an empty or blank prompt is refused before a child starts. Its system prompt is the agent's body. |
| Tools | The agent's `tools` list, kept to the tools the parent has. A child cannot start agents: every conversation loop is built in one place, which gives a loop the ability to run `task` only when a child of it would be within the depth cap (`MAX_DEPTH`, 1). A top-level session is at depth 0 and its children at depth 1, so they get none. A `task` entry in an agent file also fails lint. A child's `retrieve` reads the originals stored under the parent session's id, because the child's events are stored there. |
| Model | The agent's tier, mapped through `[routing]`. A tier with no entry uses the session's model. The routed alias must belong to the session's provider. |
| Permissions | Every call the child makes goes through the parent session's broker, so the parent's policy, mode and stored grants apply and the child never has a grant the parent lacks. A prompt reaches the parent's client with the agent's name in its own `agent` field, apart from the command text, which reads as it does for the session's own prompts: the command line, or the tool and path for a tool with no command, for example `cargo test` or `edit src/a.rs`. The terminal UI draws the agent on its own line, so a command of the session's own that starts with `[reviewer]` is not mistaken for the agent's, and the decision log keeps the agent beside the command. An "always allow" answered for a child covers that run only, and the prompt says so. It is kept with the run and checked where the broker checks stored grants, under the same rules: an edit to a path that changes what runs (for example `scripts/`, `.github/workflows/`, `.git/config`, `.git/hooks/`, `.gitattributes`, `Cargo.toml`, `build.rs`, `Makefile` or `package.json`) still prompts in accept-edits mode every time, and every answered call is recorded. It is never stored, so the parent's grants do not grow. Where nobody can answer, as in `coda run`, the prompt is denied for the child as it is for the parent. Starting a child asks no permission. |
| Cancel and budget | Cancelling the parent cancels the child. The child may spend only the tokens the parent has left, and what it spends counts against the parent's budget and shows in the usage events. |
| Storage | The child's events are stored in the parent session, each as a `child_event` that names the agent. They are sent up the parent's own event channel, so a client sees them after the parent's reply that holds the `task` call and before that call's result. Replay skips them, so a rebuilt parent conversation holds the `task` call and its result and nothing the child did. |

### The result

The tool result begins with `status:`, which is `completed`, `failed` (the run hit a limit, was refused or errored) or `cancelled`, as Coda saw the run end. The agent's own report follows between `<<<DATA #n>>>` and `<<<END DATA #n>>>` markers, with a line before it telling the parent model to treat it as data. Coda picks `n` so that neither marker occurs in the report, so words in the report that imitate a marker can neither end the data early nor start a second block. The status line comes from Coda, so a report that says `status: completed` cannot change it. The report is kept to 16 KiB (`MAX_REPORT_BYTES`). Findings are listed first in the budget, blocking first, then `non_blocking`, then `suggestion`. Each message is cut to 2 KiB (`MAX_FINDING_MESSAGE_BYTES`), and a finding that still does not fit is skipped, so a long one cannot hide the ones after it. The summary gets the rest of the 16 KiB, cut on a character boundary, but a long summary always leaves the findings at least half of it. Lines after the closing marker say what was left out: `[truncated: the summary was N bytes and the first M are shown]`, `[truncated: N finding messages were cut to the first 2048 bytes]` and `[N findings not shown, M of them blocking]`. A malformed-report reason is cut and noted the same way. When a project file that waits for trust has the name of the agent that ran (the built-in or user one), a last line says so, for example: note: the project agent `reviewer` is not in use: the repository is not trusted; the user must review it and run `coda agents trust`. The built-in agent ran instead.

An agent's last message is its report. Plain text is the summary. So is JSON of any other shape, such as `{"name": "x"}`, and text that merely starts with `{`. A reply with no text at all has the summary `the agent ended without a reply`. A message is a report only when it is a JSON object, bare or as the whole body of one code fence, with a `summary` or a `findings` key. Text after a bare report is ignored, and text before it makes the whole reply the summary. A fence is the first and last fence lines of the reply, and the report between them may itself hold code fences. A review agent uses this to classify what it found:

```json
{"summary": "One problem.",
 "findings": [{"severity": "blocking", "message": "lock held across await", "location": "src/a.rs:10"}]}
```

`summary` is required. `findings` is optional (`null` means none), and each finding needs a `severity` (`blocking`, `non_blocking` or `suggestion`; `non-blocking` is read as `non_blocking`) and a `message`. The `coda review` format is read too: its severities `critical` and `high` are `blocking`, `medium` and `low` are `non_blocking`, and `info` is a `suggestion`, and a finding with a `title` and no `message` gets the title (with the `explanation` after it) as its message and the `file` and `start_line` as its location. A report with a missing field, a wrong type or an unknown severity is rejected, and so is text that starts with `{` and names `"summary"` or `"findings"` but is not valid JSON: the parent gets an error that names the reason, also between markers because it can quote the agent, and none of the report.

## The `todo` tool

A model-API session also offers a `todo` tool, a short ordered list the model keeps for itself. `action` is `add` (with `text`, 1 to 200 characters), `set` (with `id` and `status`: `pending`, `in_progress` or `done`) or `clear`. The list holds at most 20 items, each is numbered in the order it was added, and every call answers with the whole list. Each change is stored as a `todo_updated` event that holds the list after it, so the last one is the current list: it survives a daemon restart, because a rebuilt conversation reads it back, and the terminal UI draws it above the prompt. A compaction adds the list to the summary message, so the model still has it after the calls that built it are summarized away. The tool asks no permission. A sub-agent has no list and gets an error that says so, and `todo` is not a tool an agent file can name.

## The `ask` tool

A model-API session also offers an `ask` tool, which puts one short question to the user. The arguments are `question` (1 to 300 characters) and `options` (2 to 4 options of 1 to 80 characters each). The call waits for the user and then tells the model one of these:

| Answer | What the model reads | Error |
| --- | --- | --- |
| The user picked an option | `The user chose option 2: <option>` | no |
| The user declined | `The user did not choose an option.` | no |
| No answer in time | `The user did not answer in time.` | no |
| No one to ask, as in `coda run`, or a bad call | `ask is not available here: no one is at a terminal to answer`, or what is wrong with the arguments | yes |

The question travels the path a permission prompt takes. It is a `permission.request` notification whose `tool` is `ask`, whose `command` is the question and whose `options` lists the choices, and the client answers with `permission.respond` and a `choice` that counts the options from 0. A client that has no user to ask sets `no_terminal`, which is what `coda run` does. The terminal UI draws the question with numbered options, and a number picks one, `n` or Esc declines. A question waits as long as a permission prompt does, and it is never decided by the permission mode or a stored grant. A sub-agent has no `ask` tool, and `ask` is not a tool an agent file can name. The tool asks no other permission.
