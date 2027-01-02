# coda

A coding agent, harness and chat interface, written in Rust.

Status: early development. See the [product roadmap](docs/roadmap.md). The previous TypeScript implementation lives in `protocortex/coda-ts`.

License: Apache-2.0. See `LICENSE` and [docs/licensing.md](docs/licensing.md).

## Account risk notice

Coda can drive the `claude` and `codex` programs you have installed. If you sign in to them with a subscription, Coda uses that subscription on your behalf.

Anthropic states its rules for Claude Code on [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) and in Help Center article [15036540](https://support.claude.com/en/articles/15036540), "Use the Claude Agent SDK with your Claude plan". Coda read both on 2026-11-08. Coda drives your installed, unmodified `claude` with flags it has tested against the real binary. You sign in to it yourself, with your own account, through Anthropic's own flow (`claude auth login`, or `coda login`, which only starts that command). Coda never sees the token that `claude auth login` produces, and it never reads or stores one. It does not offer a Claude login of its own. Coda starts `claude` with a short list of environment variables, so an API key in your shell reaches it only if you list `ANTHROPIC_API_KEY` under `env_passthrough`; Coda hands such a variable to `claude` as it is, and that session bills API rates, not your plan. When you are signed in with your plan, use through `claude -p` still counts against your plan limits, as that article says. Coda has not asked Anthropic to confirm that this use is allowed, and the terms can change.

Coda has not verified that the OpenAI terms allow this use of the `codex` binary. You must check the terms for your account yourself. A mistake can put your account at risk.

The claude_code and codex backends stay disabled until you enable them. Set `enabled = true` under `[providers.claude_code]` or `[providers.codex]` only after you have read the terms. The `anthropic`, `openai_compat` and `faux` providers use an API key or a script, not a subscription.

## Install

Install a release build into `~/.local/bin`. The script downloads the archive for your platform (Linux or macOS, x86_64 or arm64), checks it against the release `SHA256SUMS`, and installs it. It never uses `sudo`. Set `CODA_INSTALL_DIR` to install elsewhere and `CODA_VERSION` to pick another release.

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/protocortex/coda/v0.1.0/scripts/install.sh | sh
```

Or build the same tag from source:

```sh
cargo install --locked --git https://github.com/protocortex/coda --tag v0.1.0 coda-cli
```

`SHA256SUMS` comes from the same release as the archive, so it detects a corrupted download, not tampering. To tie an archive to this repository's release workflow, check its attestation with the GitHub CLI:

```sh
gh attestation verify coda-0.1.0-x86_64-unknown-linux-gnu.tar.gz -R protocortex/coda
```

## Build

You need a stable Rust toolchain. The repository pins one in `rust-toolchain.toml`.

```sh
cargo build --workspace
```

The binary is `target/debug/coda`. Put it on your `PATH` for the commands below.

## First run

Write a starter config, enable one provider in it, then restart the daemon and open the terminal UI.

Run `coda abilities list` to see the built-in ability names, descriptions, inputs and handlers. It works without a running daemon and lists definitions even when config disables an ability.

Run `coda abilities status` or type `/abilities` in the TUI to see which definitions your configuration selects and which project overrides await trust. Type `/abilities <name>` to inspect an ability's input, policy and handler.

You can also define names for built-in ability targets in your user configuration. See [user abilities](docs/config.md#user-abilities).

```sh
coda init
$EDITOR "${CODA_HOME:-$HOME/.config/coda}/config.toml"
coda daemon restart
coda
```

`coda init` writes `config.toml` with every provider section commented out. It stops with an error if the file already exists, so it does not overwrite your settings. Plain `coda` and `coda tui` start the daemon if none is running and open the terminal UI. With no provider enabled, the UI tells you to run `coda init` and edit the config. In the UI, `/` lists the commands over the prompt as you type, and Ctrl+P opens a palette that finds a command by its name or by what it does and shows its shortcut. `?` on an empty prompt opens a help window with every key and command. `/sessions` or Ctrl+R opens a session picker over the transcript. It lists the daemon's sessions with the ones that wait for you first (approval needed, then input needed, then working, then the rest, each newest first), and shows each one's first message as its title, its backend and its age. Typing narrows the list to rows that hold every word you type, Up and Down move, Enter resumes the chosen session and Esc closes the picker. The mouse wheel, Page Up and Page Down scroll the transcript, and Ctrl+Home and Ctrl+End go to its ends. A scrolled view stays where it is while new text arrives, and a button at its foot counts the new messages and leads back to them. Drag to select text, double-click for a word and triple-click for a line. Coda copies the selection when you release the button, and joins wrapped lines again. It uses `pbcopy`, `wl-copy` or `xclip` on a local session, and tmux or the terminal (OSC 52) over SSH. To use the terminal's own selection, hold its key for that while you drag (Option in iTerm2, Shift in most others), or set `mouse = false` under `[tui]`. In the UI, `/plan` makes the session read-only so the agent can only plan, and the status line shows `plan mode`. When a plan turn ends well the status line shows `plan ready`, `/plan save <path>` writes the plan to a new file (it will not overwrite one), and `/implement` leaves plan mode and sends the plan back as the next turn. `/implement` works only in plan mode. Both mode commands are refused while a turn runs. The prompt takes several lines: Alt+Enter, Ctrl+J or Shift+Enter (in a terminal that supports the kitty keyboard protocol) add a line and Enter sends. The arrow keys, Home, End, Ctrl+A, Ctrl+E, Ctrl+B, Ctrl+F, and Ctrl or Alt with the arrows or B and F move the cursor, Delete, Ctrl+W (a word), Ctrl+U (to the start of the line) and Ctrl+K (to its end) delete, and Up and Down walk through earlier prompts only while the line is empty or still shows the recalled prompt, and move between the drawn rows otherwise. Ctrl+G opens the diff of the last turn. Ctrl+O shows all of the newest long entry, an error or a group of tool calls, and cuts it again. Ctrl+S stashes the prompt, and on an empty prompt brings the newest stashed one back. Tab completes an `@path` word against the session's folder, listing the choices when several match. Hidden entries (unless the word starts with a dot), `.git`, symbolic links, names with white space or control characters, and paths outside the folder are not offered, and matching is case sensitive. A paste has its invisible characters (zero-width and direction-changing ones, for example) removed with a warning; a zero-width joiner stays between two shown characters, as in an emoji sequence or a Persian word. A paste of 32 KiB or more (counted as it came) goes to a new private file under `.coda/pastes/` in the session's folder, with its tabs kept, and the prompt holds a pointer to it, so the agent reads the file. Git ignores that folder, and the next large paste removes files older than a week. Esc clears the prompt and keeps the draft in the stash. The title row shows the folder and its git branch, the model, how full its context is, and each plan limit the provider last reported, such as `5h 38% → 63%`: 38% used, and 63% by the reset at this rate. A limit that will run out before its reset says when instead, such as `5h 75% full in 1h 00m`. The forecast appears once a twentieth of the window has passed, and only for the five hour, seven day and monthly windows, which have a known length. On a narrow screen the limits go first, then the folder. `/limits` also shows the tokens used and the share of the input that came from the cache. A window drops off when its reset time passes. `/limits` lists every window reported since the UI opened (run `coda usage` for the daemon's last report of each). The reset time is shown as time left, not a clock time. In the UI, `/resume-at-reset [on|off]` (on when you give no word) makes the daemon continue the session when a plan limit stops it. After a turn ends at the limit and the provider named a reset time, the daemon waits for that time plus five seconds, then sends `Continue where you left off`. The send carries a request id made of the session, the turn and the reset time, so the same reset never sends it twice. Waiting messages stay held by the limit until then. A message that starts a turn, a queue resume, a stop (forced or not), closing the session or `/resume-at-reset off` cancels the wait; a message that only joins the held queue does not. A reset time that has already passed is not waited for. The setting is per session, off by default, and kept in the daemon's memory, so a daemon restart clears it and any wait, and the UI does not set it again. Over the protocol, `session.resume_at_reset` takes `session_id` and `enabled` (reported as the `resume_at_reset` capability). When a session of at least 50 thousand tokens of context (`cache_hint_tokens`) has had no message for five minutes (`cache_ttl_secs`), such as one you just resumed, the line under the transcript says `cache likely expired: the next message resends about 80k tokens, Tab to compact first`, because the next message then pays full price for the whole context. The idle time counts from the last event the daemon stored for a resumed session and from your last message or turn end otherwise. On an empty prompt, Tab compacts a Claude Code session: the daemon runs Claude Code's own `/compact` on the session's saved conversation, from the session's folder, in a call of its own (the `/compact` text does nothing inside a session run with slash commands disabled, as the `project` and `lean` profiles run), and the session keeps its id. `session.compact` does the same over the protocol (reported as the `compact` capability); it refuses a running turn, a session that has not talked yet and any backend but Claude Code, and the UI then shows the hint without the Tab offer. `session.resume` also returns `updated_at`, the time of the session's last event (its creation time when it has none). A compaction is not recorded, so after a restart the hint can show again for a session you already compacted. Over the protocol, `session.set_mode` changes the mode for any client (reported as the `set_mode` capability) and the new mode applies from the next turn. Only the client that asks is told of the change. With `persist_threads = true` under `[providers.codex]`, a Codex session resumes its saved Codex thread after a daemon restart instead of starting a new thread with a text seed of the earlier turns (see `docs/config.md`). With `continue_after_restart = true` under `[daemon]` in `config.toml`, a daemon that starts after a restart cut a turn short queues a message that tells the agent to check whether its last state-changing action took effect, and starts it (see `docs/config.md`). Over the protocol, `session.create`, `session.send` and `session.cancel` take an optional `client_request_id` (reported as the `idempotent_commands` capability): a repeat of a request with the same id returns the first answer instead of doing the work again. When a turn ends in a git repository and changed files, the transcript gets a line such as `changed 3 files +12 -4 (/diff)`, and `/diff` opens a colored unified diff of that turn over the transcript. Up, Down, Page Up, Page Down, Home and End scroll it, Left and Right move sideways, `/` searches (case blind, Enter keeps the matches), `n` and `N` jump between the matches, `j`, `k`, `h`, `l`, `g`, `G`, `b` and the space bar work as in a pager, and Esc, `q` or Ctrl+C closes it. See `session.diff` below for what counts as the turn's change. Over the protocol, `session.diff` returns the files one turn changed, and the unified diff when you pass `patch` (reported as the `diff` capability). It reads the turn's checkpoints (see [Checkpoints](#checkpoints)), so the index and `HEAD` are not touched, and it leaves out a file that only came in with a pull, merge or rebase during the turn, unless the turn edited it too or committed it (a commit counts as the turn's when its author date is later than the turn's start). Edits made between two turns count toward the later turn, since nothing is snapshotted when a turn starts. It lists at most 1000 files, cuts the diff text at 512 KiB, and gives no text when more than 20000 lines changed, marking the result `truncated`.

## Built-in skills

[Customize Coda](docs/config.md#personal-defaults-and-modes) with your own system prompt and named modes. You can switch off bundled agents, skills and commands independently and [load your own Markdown definitions](docs/agents.md#bring-your-own-definitions).

Use `/audit`, `/debug`, `/research` or `/handoff` in a session, or run `coda run --command audit --args "the session store"`. These [bundled workflows](docs/agents.md#bundled-workflows) use your configured provider. List them offline with `coda agents list`.

## Terminal appearance

Assistant replies render Markdown as they stream, including tables, links and highlighted code blocks. Prompts and tool output stay literal. If a formatted row cannot fit the terminal, Coda wraps the original reply as plain text.

Type `/theme` for the next color theme, or `/theme light` for one by name: `default`, `spectrum`, `safe`, `dark`, `light`, `contrast` or `mono`. To keep one, set `theme` under `[tui]` in `config.toml`. `CODA_THEME=light coda` picks one for a single start and wins over the config. A nonempty `NO_COLOR` selects `mono`. Coda detects terminal color depth from `COLORTERM` and `TERM`.

Inside tmux, Shift+Enter reaches Coda as a plain Enter until tmux has `extended-keys` on. Coda says so on its first start there, and `/tmux` offers to fix it. It shows what it will change and waits for your `y`. It then writes `tmux.conf` in Coda's folder, loads it into the running tmux, and adds one line to your own tmux config after keeping a copy. A config that is a link, as in a dotfiles repository, stays as it is, and Coda shows you the line to add. This needs tmux 3.5 or newer. `coda tmux` prints the settings, and `tmux = false` under `[tui]` makes Coda leave tmux alone. Ctrl+J starts a new line in any terminal.

## Quickstart with the faux provider

The faux provider replays a script you write. It needs no network and no account, so it is the safest way to try Coda.

Use a new, short `CODA_HOME`. The daemon socket lives inside it, and macOS limits socket paths to 104 bytes.

```sh
export CODA_HOME="$(mktemp -d /tmp/coda.XXXXXX)"
```

Write a script with one turn, and a config that enables the faux provider.

```sh coda-test
mkdir -p "$CODA_HOME"
cat > "$CODA_HOME/script.json" <<EOF
[{"events": [
  {"type": "text_delta", "text": "hello from faux"},
  {"type": "usage", "input_tokens": 11, "output_tokens": 7},
  {"type": "stop", "reason": "end_turn"}
]}]
EOF
cat > "$CODA_HOME/config.toml" <<EOF
[providers.faux]
enabled = true
script = "$CODA_HOME/script.json"
EOF
```

Run a prompt. `coda run` starts a daemon if none is running. With the faux provider enabled it answers from the script.

```sh coda-test
coda run --prompt "say hello" --cwd "$PWD"
```

```text coda-output
hello from faux
```

Check the daemon and the token counts.

```sh coda-test
coda ping
coda usage
```

```text coda-output
pong
input tokens: 11
output tokens: 7
cache read tokens: 0
cache write tokens: 0
saved bytes: 0
```

Run the health check. It exits 0 when every check passes.

```sh coda-test
coda doctor --json | grep -q '"healthy":true'
```

A grant lets one exact command run without a prompt. It applies to the git repository you name. This block makes a new repository in a new directory, so it leaves your own working directory alone.

```sh coda-test
cd "$(mktemp -d)"
git init -q .
coda grant add --repo . "cargo test"
```

Stop the daemon when you are done.

```sh coda-test
kill "$(coda status | sed -n 's/^pid: //p')"
```

## Commands

| Command | What it does |
| --- | --- |
| `coda` | On a terminal, start the daemon if needed and open the terminal UI. Without a terminal it starts the daemon and prints its pid. |
| `coda tui` | Open the terminal UI, starting the daemon if needed. It fails with a message when there is no terminal. |
| `coda init` | Write a starter `config.toml` with every provider commented out. It does not overwrite an existing file. |
| `coda daemon` | Run the daemon in the foreground. `coda daemon restart` replaces a running one. |
| `coda tmux` | Print the tmux settings that let Coda see keys such as Shift+Enter. It changes nothing. `/tmux` in the terminal UI sets them up. |
| `coda status` | Show the daemon pid, version and uptime. It fails if no daemon runs. |
| `coda ping` | Print `pong` if a daemon answers. It fails if no daemon runs. |
| `coda run` | Run one prompt to completion. Flags: `--prompt`, `--command`, `--args`, `--cwd`, `--worktree`, `--mode`, `--max-turns`, `--token-cap`. `--worktree` runs in a new git worktree on its own branch (see [docs/config.md](docs/config.md#worktree)). Without `--prompt` or `--command` it reads the prompt from standard input. `--command <name>` runs a command file and `--args` fills its `$ARGUMENTS`; without `--args`, piped standard input does (see [docs/agents.md](docs/agents.md)). |
| `coda session list` | List stored sessions, newest first, as lines or with `--json` as an array. Flags: `--cwd`, `--limit`, `--json`. It asks a running daemon. |
| `coda session send` | Send a message to a session, from `--prompt` or else standard input, and print the turn id. With `--wait` it follows the turn and exits with the codes of `coda run`. With `--queue` a message sent while a turn runs is kept and starts when that turn ends cleanly, instead of being refused (not with `--wait`). With `--steer` the message goes into the turn that is running, so the agent reads it before it goes on, and is refused when none is. Flags: `--prompt`, `--wait`, `--queue`, `--steer`, `--json`, `--max-turns`, `--token-cap`. With `--json` and `--wait` it prints one object with `stop`, `exit_code` and `text`. |
| `coda session show` | Print a session's conversation, or with `--json` the session and its stored events. It reads the database, so it works without a daemon. |
| `coda checkpoints prune` | List the old checkpoint refs that can go and about how much space they hold, and with `--apply` remove them. Needs `[checkpoints.prune] enabled = true` to apply. Flags: `--apply`, `--json`. See [docs/config.md](docs/config.md#checkpointsprune). |
| `coda worktree clean` | List the worktrees coda made with their sizes and what cleanup would do, and with `--apply` remove the ones no longer needed. Needs `[worktree.cleanup] enabled = true` to apply. Flags: `--apply`, `--json`. Folders coda did not make are listed and never removed. See [docs/config.md](docs/config.md#worktreecleanup). |
| `coda session ship` | Commit what a session changed, from the message you give with `--message`. With `--push` it also pushes the branch to `origin` (never forced), and with `--pr` it pushes and opens a draft pull request with `gh` titled with the first line of the message; `--body` is the pull request body and should say why, and `--ready` opens it ready for review. By default it commits only what you already staged and lists those files; `--all` stages every change first. It then runs `git commit`, `git push` and `gh pr create` in the session's folder with your own git and `gh` setup, so your `gh` login applies, the commit is signed when your git is set to sign, and it has a sign-off only when a hook of yours adds one, since Coda does not pass `-s`. Coda reads no token. It does nothing until you run it, and it is refused while a turn runs, on a detached HEAD, when nothing is staged (or nothing changed with `--all`), or when `--push` or `--pr` is asked on the default branch. A pull request it opens, or that the agent of a model-API session opens with `gh pr create`, is linked to the session and shown by `coda session list`. The agent's link is taken only from a shell command line that runs `gh pr create` itself (a line with a backslash, backtick, parenthesis, brace, `<` or `#`, even inside quotes, is not read), only when it is a pull request address on the same host as the folder's `origin` remote, and a session keeps at most 20 links, whoever opened them. This is a best-effort guard and not a proof, since a command can still print an address on that host. Flags: `--message`, `--all`, `--push`, `--pr`, `--body`, `--ready`, `--json`. |
| `coda session watch` | Watch a pull request for a session. Every 2 minutes the daemon reads it with your own `gh` and wakes the session with a message when a check fails, the required checks pass, someone else comments or reviews, or the branch conflicts. Comments already there when the watch starts are not news, and news already reported is not repeated. The pull request is not checked when the watch starts, so a wrong number shows only as a stop after 8 failed reads. The watch stops when the pull request is merged or closed, after 10 wakes in a row that held only comments, after 8 reads in a row that failed, or after 1440 reads (about 48 hours). With reviews on, a watch starts at most 10 of them and tells the session when it stops reviewing. A session watches at most 5 pull requests and the daemon at most 32, and a restart of the daemon ends every watch. A model-API session can start one itself with its `watch_pr` tool, which asks for your approval like any other tool. Flags: `--pr` (a number or an https address), `--json`. |
| `coda session fork` | Start a new session from a turn of a Claude Code or Codex session. `<session>` names the session and `--turn <turn>` the last turn to keep (the latest turn that is not rolled back when omitted). The fork has the parent's backend, model, folder and mode, and shares the folder: only the conversation is copied, not the files. Nothing runs until you send to the fork, and that first send tells the backend what the earlier turns said, as text up to a size limit; after it the backend keeps the fork's conversation. A session on a model API cannot be forked yet, a session with a turn running is refused, and a turn that is rolled back cannot be a fork point. A later rewind of the parent does not change the fork, and a chain of forks is read back at most 64 ancestors. Flags: `--turn`, `--json`. |
| `coda schedule add` | Send a prompt later, from `--prompt`. Give exactly one of `--in <time>` (once, such as `90s`, `10m`, `2h` or `1d` from now), `--every <time>` (again and again, at least 60 seconds apart) and `--daily HH:MM` (each day at that time in UTC, on the days of `--weekdays mon,fri` when given). Give exactly one target: `--session <id>`, or `--cwd <dir>` with `--backend` (and `--model`, `--mode`) to make a new session for each run. The daemon sends the prompt as a queued message, so a run waits for a turn that is running. At most 50 schedules exist, a tick sends at most 5 prompts, and a schedule only runs while the daemon runs. A run that fails to send, such as into a full queue, is logged and its reason and time show in `coda schedule list` until the next run starts. A one-time schedule does not try again, and a failed run into a new session leaves no session behind. A schedule that makes a new session for each run ends after 50 runs, and a finished schedule is deleted after 7 days. A run the daemon was down for waits for the next start and runs once, not once for each missed time, and a crash that cuts a run short puts a repeating schedule back to wait for its next time and a one-time one runs again. Flags: `--prompt`, `--in`, `--every`, `--daily`, `--weekdays`, `--session`, `--cwd`, `--backend`, `--model`, `--mode`, `--json`. |
| `coda schedule list` | List every scheduled prompt with its state, next run in UTC, how often it runs, how many runs have started, where it goes and the start of its prompt, then why and when its last run failed, if it did. It shows at most 200 schedules, the live ones first. Flag: `--json`. It asks a running daemon. |
| `coda schedule remove` | Remove the scheduled prompt with the id `coda schedule list` shows. |
| `coda session rewind` | Put the files back as an earlier turn left them and roll the later turns back. `--to <turn>` names the turn, `--to base` goes back to before the first turn. Flags: `--to`, `--keep-files` (roll back the conversation only), `--keep-conversation` (restore the files only), `--json`. See [Checkpoints](#checkpoints). |
| `coda review` | Review a change and print the findings. Takes a pull request number or URL, a branch, a range such as `main...topic`, or nothing for the current branch against the default branch. Flags: `--staged`, `--instructions`, `--json`, `--backend`, `--cwd`, `--force` to review a pull request that a skip rule would skip, and `--incremental` and `--dismiss` (see the config docs), and `--post` (with `--yes` when there is no terminal) to put the findings on the pull request as a pending review and a summary comment, as your own `gh` login, after a preview you confirm. Without `--post` it posts nothing and edits nothing. See [docs/config.md](docs/config.md#coda-review). |
| `coda changelog` | Propose one entry for the `Unreleased` section of `CHANGELOG.md` from the branch diff and commit messages, and print it with a short diff. Takes a pull request number or URL, a branch, a range, or nothing for the current branch. Flags: `--staged`, `--file`, `--instructions`, `--json`, `--backend`, `--cwd`, and `--write` (with `--yes` when there is no terminal) to put the entry in the file after a preview you confirm. Without `--write` it writes nothing, and it never commits. See [docs/config.md](docs/config.md#coda-changelog). |
| `coda describe` | Draft a pull request title, summary and a note for each file, and print them. Takes a pull request number or URL, a branch, a range, or nothing for the current branch. Flags: `--staged`, `--instructions`, `--json`, `--backend`, `--cwd`, `--labels` to also suggest labels from the `[[describe.labels]]` config list that the repository has, and `--apply` (with `--yes` when there is no terminal) to put the draft in the pull request's body under a marker comment and add the suggested labels, after a preview you confirm. Without `--apply` it writes nothing. See [docs/config.md](docs/config.md#coda-describe). |
| `coda hooks install review` | Write a git pre-push hook that runs `coda review --hook`. It reviews nothing until `[review.hook] enabled = true` is set in the config. `coda hooks remove review` deletes it, and only when coda wrote it. See [docs/config.md](docs/config.md#reviewhook). |
| `coda grant add` | Allow one command in a repository permanently. Flags: `--repo`, `--cwd`, `--tool`. |
| `coda usage` | Show token usage (cache tokens included) and savings, then one `limit:` line for each plan limit window a provider reported that has not reset (taken from the stored `rate_limit` events of any session, the newest report of each window). `--session` limits the token counts to one session. It asks a running daemon, or reads the database when none runs. `--history` instead sums the tokens per day, model and project from the transcripts Claude Code (`~/.claude/projects`, or `$CLAUDE_CONFIG_DIR/projects`) and Codex (`~/.codex/sessions`, or `$CODEX_HOME/sessions`, plain or `.zst`) keep on disk, whether or not Coda ran the session. It reads them only, skips lines it does not understand and says how many, shows no money amounts, and needs no daemon. It cannot be combined with `--session`. |
| `coda doctor` | Check the socket, lock, orphaned backends, database, schema, database release, config, backends and logins (it asks each enabled backend's own binary, and an API key that would bill API rates is a warning). `--repair` removes a stale socket and kills orphaned backends. `--json` prints JSON. |
| `coda login <backend>` | Log `claude-code` or `codex` in through its own CLI. It asks, runs `claude auth login` or `codex login` in this terminal with the terminal's streams, then checks the login again; `--yes` skips the question. Bare `coda` and `coda tui` on a terminal ask the same question for each enabled backend that is logged out, before the UI opens (`coda doctor` only names the command, since it also runs from scripts). A backend that cannot be checked is named on stderr, and none is offered while `CLAUDE_CONFIG_DIR` or `CODEX_HOME` is set in your shell, since the login may be stored there out of coda's sight. Decline, or disable the backend in the config, to skip it. Coda never sees the login flow or the token and has no login of its own. |

`coda run`, `coda session send`, `coda session rewind`, `coda session fork`, `coda session ship`, `coda session watch`, `coda schedule add`, `coda grant add`, `coda tui` and bare `coda` start a daemon if none is running. `coda daemon restart` starts one too. `coda status`, `coda ping`, `coda usage`, `coda session list`, `coda session show`, `coda schedule list`, `coda schedule remove`, `coda doctor` and `coda login` do not start one.

`coda run` picks its backend from the config. It uses the faux provider if `[providers.faux]` is enabled, and the anthropic provider otherwise. Use `--backend` to choose an enabled backend and `--model` to select an ID. Run `coda models` to inspect configured API models and query enabled Claude Code and Codex installations.

Every command accepts `--force`, but it only matters in three cases. `coda review --force` reviews a pull request that a skip rule would skip, and does not touch the daemon. A command that starts a daemon (`coda run`, `coda grant add`, `coda tui`, bare `coda`) asks before it replaces a busy daemon that speaks another protocol version, and `--force` skips that question. `coda daemon restart` refuses to replace a busy daemon unless you pass `--force`.

## Exit codes

`coda run`:

| Code | Meaning |
| --- | --- |
| 0 | The turn ended. |
| 1 | The turn limit was reached. |
| 2 | The token budget was used up. |
| 3 | The context window is full. |
| 4 | The run was cancelled. |
| 5 | Any other stop, or a failed turn. This includes a conversation that could not be compacted (`compaction_failed`) and a blocking `session_start` hook that failed (`hook_blocked`), whose reason goes to standard error, and a model that kept repeating the same tool calls after a warning (`stalled`; see `[loop_guard]` in [docs/config.md](docs/config.md#loop_guard)), or a blocking `end_turn` hook that still asked for more work after the allowed continues (`guard_limit`). |
| 64 | Bad usage. |
| 70 | The run itself failed. |

`coda changelog`: 0 proposed, written, or the branch already has its entry; 64 a bad flag; 70 it failed (the file cannot be read or has no `## [Unreleased]` heading, no reachable backend, the scribe did not answer in the format twice, or the file changed while the entry was drafted).

`coda describe`: 0 drafted, or nothing to describe; 64 a bad flag; 70 it failed (no reachable backend, the describer did not answer in the format twice, `--apply` with no pull request to write to, or `--apply` could not reach it).

`coda review`: 0 reviewed, or skipped by a rule, or nothing to review; 23 with `--hook`, a finding of severity high or critical remains and `[review.hook] block_on_high` is set; 64 bad usage; 70 the review failed (no reachable backend, the run stopped early, or the reviewer did not answer in the review format twice).

`coda doctor`: 0 healthy, 20 at least one check failed, 21 only warnings, 64 bad usage, 70 the check itself failed.

`coda login`: 0 logged in, 64 bad usage, 70 left logged out or the login failed.

`coda agents lint`: 0 no problems, 22 at least one problem, 64 bad usage, 70 the lint itself failed.

## Configuration

Settings live in `config.toml` under `CODA_HOME`. Without `CODA_HOME`, Coda uses `$HOME/.config/coda`. See [docs/config.md](docs/config.md) for every key, its default and its checks.

Backends: `claude_code`, `codex`, `anthropic`, `openai_compat` and `faux`. Each is a `[providers.<name>]` section.

## Context and compaction

Each model has a context window. Coda knows it for the models it names (see [docs/config.md](docs/config.md)) and you can set it with `context_window` on a `[models.<alias>]` section. When a request reaches 80% of a known window, or the provider reports that a request is too large, Coda asks the same model to summarize the older messages, keeps the most recent ones as they are, and retries the request once. A tool call and its results are never split. The summary is stored as a `compaction` event, with its text kept apart from the event log, and a resumed session replays it. The summary is sent as a user message that says it is background data, never as a system prompt. If the summary cannot be made, the run stops as `compaction_failed` (exit code 5). If the request is still too large after compaction, it stops as `context_overflow` (exit code 3). A model with no known window is compacted only after an overflow.

## Permissions

The permission broker decides tool requests in three modes: `prompt`, `accept-edits` and `deny-all`. Always-allow grants are stored per repository and match the exact tool, working directory and command text.

For delegated sessions the broker is not authoritative for tools that Claude Code auto-allows through its own settings.

## Checkpoints

When a session's folder is inside a git repository, Coda snapshots the working tree before the first turn and after every turn, for every backend. A snapshot holds tracked and untracked files and leaves out what `.gitignore` excludes. It is a commit built from a scratch copy of the index and kept only under a private ref, `refs/coda/checkpoints/<session>/<turn>` (`base` for the snapshot before the first turn). Your index, `HEAD` and branches are never touched, and `git log`, `git branch` and `git status` do not show it. The refs are stored on the turn rows, and a failed snapshot is logged and never stops a turn. A folder that is not a repository gets none.

`coda session rewind <session> --to <turn>` restores the session's folder from a snapshot with `git restore`, `git clean` and `git reset`, so the files return to how the turn left them, files made since are removed, and ignored files stay. Your `HEAD` and branches do not move and the index ends up matching `HEAD`. Only the session's folder is touched. Before it restores, Coda saves the files as they are now under a ref of its own (`refs/coda/checkpoints/<session>/pre-rewind-<time>`, printed by the command), so work you did since the last turn can be brought back with `git restore` from that ref. Coda refuses, and changes nothing, when a turn is running, when another session with a running turn works in the same folder or one inside or above it, when `index.lock` is held, when the turn has no snapshot (or the first turn has none from before it, for `--to base`), when the turn is already rolled back, or when both `--keep-files` and `--keep-conversation` are given. If a restore fails midway, the error says the files may be partly restored and the rewind can be run again. The turns after the target are marked rolled back: they stay stored and `coda session show` marks them, and the history sent to the backend leaves them out. A model-API session builds its conversation again from the kept turns. Claude Code and Codex cannot cut a conversation back, so the next turn starts a new conversation that is told the kept turns as text, up to a size limit, and the earlier conversation is not resumed.

## Upgrades and the database

Every database migration is tied to the release that introduced it. A database written by a newer release is refused, not guessed at. Move to a newer release, not back to an older one.

## More

Self-hosting acceptance: [docs/selfhost.md](docs/selfhost.md).
