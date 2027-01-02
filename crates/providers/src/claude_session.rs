// SPDX-License-Identifier: Apache-2.0

//! A supervised Claude Code child process speaking stream-json.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use coda_config::config::ClaudeProfile;

use crate::init_check::{InitReport, LEAN_TOOLS};
use coda_protocol::events::{Event, InterruptCause, UsageWindowKind};

use crate::account::billing_of_api_key_source;
use coda_protocol::types::{ContextFill, PermissionDecision, RequestId, SessionId, TurnId};
use rustix::process::{Pid, Signal, kill_process_group};
use std::pin::pin;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tracing::warn;

use crate::claude_code::{
    Diagnostic, Message, PermissionAsk, StreamParser, control_response, map_tool,
};
use crate::emit::Emit;
use crate::gate::PermissionGate;
use crate::steer::{self, SteerHandle, SteerInbox};
use crate::tool_call::{CallInfo, ToolCalls};
use crate::tool_request::{ToolRequest, reason_from};

/// Only flags proven against a live binary. `--permission-mode` is left out on purpose:
/// the `acceptEdits` of `claude` writes `Cargo.toml` without asking, which would drop the
/// prompt coda's own accept-edits mode keeps for files that change what runs.
const CLAUDE_FLAGS: &[&str] = &[
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
];
const SETTING_SOURCES_FLAG: &str = "--setting-sources";
const STRICT_MCP_FLAG: &str = "--strict-mcp-config";
const DISABLE_SLASH_FLAG: &str = "--disable-slash-commands";
const SYSTEM_PROMPT_FLAG: &str = "--system-prompt";
const TOOLS_FLAG: &str = "--tools";
const PROJECT_SETTINGS_SOURCE: &str = "project";
/// An empty list: no user, project or local settings are read.
const NO_SETTINGS_SOURCES: &str = "";
/// The only prompt the lean profile sends; Claude Code's own is about 35k tokens.
const LEAN_SYSTEM_PROMPT: &str = "You are a coding agent working in the user's repository \
through Coda. Read files before you change them, keep changes small, and say plainly what \
you did.";
/// How `--tools` takes its list.
const TOOL_LIST_SEPARATOR: &str = ",";
/// Most stderr bytes kept to find the flag a start-up error names.
const STDERR_KEEP_BYTES: u64 = 8 * 1024;
/// Words that mark a stderr line as a complaint, in lower case.
const ERROR_MARKERS: &[&str] = &["error", "unknown option", "invalid"];
/// How long to wait for the stderr reader once the child has ended.
const STDERR_JOIN_TIMEOUT: Duration = Duration::from_millis(500);
const EFFORT_FLAG: &str = "--effort";
const RESUME_FLAG: &str = "--resume";
/// The flag that bans tools, which wins over any allow rule in the user's settings.
const DISALLOWED_TOOLS_FLAG: &str = "--disallowedTools";
/// The tools a read-only session cannot use: those that change files or run commands.
const READ_ONLY_BANNED_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit", "Bash"];
/// Status Claude Code gives a rate-limit report when the plan limit blocks the turn.
const REJECTED_STATUS: &str = "rejected";
/// Parent variables a delegated agent may inherit. Credentials such as
/// `ANTHROPIC_API_KEY` and `OPENAI_API_KEY`, and `CLAUDECODE`, are absent by design;
/// a Claude Code session gets more only through `env_passthrough`.
pub const ENV_ALLOWLIST: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "LC_CTYPE", "TERM", "TMPDIR",
    "TZ",
];
/// Set by Claude Code in the sessions it starts; passing it on would make the child
/// believe it runs inside another session, so `env_passthrough` cannot name it.
const NESTED_SESSION_VAR: &str = "CLAUDECODE";
/// The variable that makes `claude` bill API rates instead of the subscription.
const API_KEY_VAR: &str = "ANTHROPIC_API_KEY";
pub(crate) const READ_CHUNK_BYTES: usize = 16 * 1024;
/// How long a child whose output ended gets to exit on its own, so its exit code survives.
pub(crate) const EXIT_GRACE: Duration = Duration::from_millis(500);
/// How long a child gets to end an interrupted turn before its group is killed.
pub(crate) const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(2);
const INTERRUPT_REQUEST_PREFIX: &str = "coda-interrupt-";
/// How long to wait for a killed child to be reaped before giving up on its status.
pub(crate) const REAP_TIMEOUT: Duration = Duration::from_secs(5);

/// Why the adapter could not do what was asked.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// The Claude Code executable could not be started.
    #[error("could not start {}: {source}", .path.display())]
    Spawn {
        /// The binary that was tried.
        path: PathBuf,
        /// The operating system error.
        source: std::io::Error,
    },
    /// The child started without a piped standard stream.
    #[error("the Claude Code child has no {0} pipe")]
    MissingPipe(&'static str),
    /// Talking to the child failed.
    #[error("I/O with the Claude Code child failed: {0}")]
    Io(#[from] std::io::Error),
    /// A permission answer named a request that is not waiting.
    #[error("no permission request {request_id} is waiting for an answer")]
    UnknownRequest {
        /// The id that was answered.
        request_id: String,
    },
    /// The session was shut down or its process ended.
    #[error("the Claude Code session is closed")]
    Closed,
}

/// How one turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnOutcome {
    /// Claude Code reported the end of the turn.
    Completed {
        /// Whether the turn ended in an error.
        is_error: bool,
    },
    /// The process ended before the turn did.
    Crashed {
        /// Exit code, when the process had one.
        exit_code: Option<i32>,
    },
    /// The turn was cancelled and the process stopped.
    Cancelled,
}

/// What it takes to start a session.
#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub selection: crate::backend::Selection,
    /// The Claude Code executable.
    pub binary: PathBuf,
    /// Working directory of the child and base for relative tool paths.
    pub cwd: PathBuf,
    /// The coda session the events belong to.
    pub session_id: SessionId,
    /// Claude Code session id to continue with `--resume`.
    pub resume: Option<String>,
    /// The parent environment; only allowlisted names and `env_passthrough` reach the child.
    pub parent_env: Vec<(OsString, OsString)>,
    /// Names from `env_passthrough` that may reach the child as well.
    pub env_passthrough: Vec<String>,
    /// Ban the tools that change files or run commands, so the user's own allow
    /// rules cannot let the session change anything.
    pub read_only: bool,
    /// How much of Claude Code's own setup the session keeps.
    pub profile: ClaudeProfile,
}

/// Cancels a session's running or next turn; safe to call any number of times.
#[derive(Debug, Clone)]
pub struct CancelHandle(Arc<watch::Sender<bool>>);

impl CancelHandle {
    pub(crate) fn new(flag: Arc<watch::Sender<bool>>) -> Self {
        Self(flag)
    }

    /// Requests cancellation.
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }

    /// Whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }
}

/// One Claude Code process and the turns run on it.
#[derive(Debug)]
pub struct ClaudeSession {
    child: Child,
    profile: ClaudeProfile,
    /// Reads the child's stderr, which is kept only to name a flag it rejects.
    stderr: Option<JoinHandle<Vec<u8>>>,
    stdin: Option<ChildStdin>,
    init_warnings: Vec<String>,
    stdout: ChildStdout,
    parser: StreamParser,
    /// Messages parsed while a write was in flight, handled before the next read.
    backlog: VecDeque<Message>,
    /// Inputs of `can_use_tool` requests that still await an answer.
    pending: HashMap<String, Value>,
    cancel: Arc<watch::Sender<bool>>,
    steer: SteerHandle,
    steer_inbox: SteerInbox,
    session_id: SessionId,
    cwd: PathBuf,
    backend_session_id: Option<String>,
    /// The window a rejected rate-limit report named, until the turn's result.
    limit_hit: Option<(UsageWindowKind, Option<u64>)>,
    /// How full the context was, until the usage report it belongs to.
    context: Option<ContextFill>,
    tool_calls: ToolCalls,
    /// Carries the backend id to watchers the moment it is reported.
    backend_id_tx: watch::Sender<Option<String>>,
    /// Whether the session's billing was reported; it is told once.
    billing_reported: bool,
    /// Set when the last turn was interrupted and the process lives on.
    reusable: bool,
    /// Steers written to the child in the running turn.
    steers_written: u32,
    /// Interrupt requests sent, so each carries its own id.
    interrupts: u64,
    closed: bool,
}

impl ClaudeSession {
    /// Starts the child in its own process group with the allowlisted environment.
    ///
    /// Must be called inside a tokio runtime.
    ///
    /// # Errors
    /// Returns [`AdapterError::Spawn`] when the binary cannot be started.
    pub fn spawn(spec: SessionSpec) -> Result<Self, AdapterError> {
        let mut command = Command::new(&spec.binary);
        command.args(CLAUDE_FLAGS);
        let mut flags = profile_args(spec.profile);
        if let Some(prompt) = &spec.selection.system_prompt {
            if let Some(index) = flags.iter().position(|v| v == SYSTEM_PROMPT_FLAG) {
                flags[index + 1].clone_from(prompt);
            } else {
                flags.extend([SYSTEM_PROMPT_FLAG.to_owned(), prompt.clone()]);
            }
        }
        command.args(flags);
        if let Some(model) = &spec.selection.model {
            command.args(["--model", model.as_str()]);
        }
        if let Some(effort) = spec.selection.effort {
            command.args([EFFORT_FLAG, effort.as_str()]);
        }
        if let Some(resume) = &spec.resume {
            command.args([RESUME_FLAG, resume]);
        }
        if spec.read_only {
            command
                .arg(DISALLOWED_TOOLS_FLAG)
                .args(READ_ONLY_BANNED_TOOLS);
        }
        if spec.env_passthrough.iter().any(|name| name == API_KEY_VAR)
            && spec.parent_env.iter().any(|(name, _)| name == API_KEY_VAR)
        {
            warn!(
                session = %spec.session_id,
                "{API_KEY_VAR} is passed to claude, so this session bills API rates, not your subscription"
            );
        }
        command
            .env_clear()
            .envs(allowlisted_with(&spec.parent_env, &spec.env_passthrough))
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if spec.profile == ClaudeProfile::Full {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .kill_on_drop(true)
            .process_group(0);
        let mut child = command.spawn().map_err(|source| AdapterError::Spawn {
            path: spec.binary.clone(),
            source,
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or(AdapterError::MissingPipe("stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or(AdapterError::MissingPipe("stdout"))?;
        let stderr = child.stderr.take().map(|pipe| {
            tokio::spawn(async move {
                let mut pipe = pipe;
                let mut kept = Vec::new();
                let _ = (&mut pipe)
                    .take(STDERR_KEEP_BYTES)
                    .read_to_end(&mut kept)
                    .await;
                // The child must never block on a full pipe.
                let _ = tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await;
                kept
            })
        });
        let (steer, steer_inbox) = steer::channel();
        Ok(Self {
            profile: spec.profile,
            init_warnings: Vec::new(),
            stderr,
            child,
            stdin: Some(stdin),
            stdout,
            parser: StreamParser::new(),
            backlog: VecDeque::new(),
            pending: HashMap::new(),
            cancel: Arc::new(watch::channel(false).0),
            steer,
            steer_inbox,
            tool_calls: ToolCalls::new(spec.session_id.clone()),
            session_id: spec.session_id,
            cwd: spec.cwd,
            backend_session_id: None,
            limit_hit: None,
            billing_reported: false,
            reusable: false,
            steers_written: 0,
            interrupts: 0,
            context: None,
            backend_id_tx: watch::channel(None).0,
            closed: false,
        })
    }

    /// A handle that cancels this session from another task.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        CancelHandle(Arc::clone(&self.cancel))
    }

    /// A handle that adds a user message to the running turn from another task.
    /// Claude Code takes a message written while it works and answers it in the same turn.
    #[must_use]
    pub fn steer_handle(&self) -> SteerHandle {
        self.steer.clone()
    }

    /// The child's process id, until it has been reaped.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Whether the last turn was interrupted without stopping the process, which
    /// can take another turn. A turn that completed leaves nothing to reuse.
    pub fn is_reusable(&mut self) -> bool {
        self.reusable && !self.closed && matches!(self.child.try_wait(), Ok(None))
    }

    /// Claude Code's own session id, once it has reported one.
    #[must_use]
    pub fn session_id_from_backend(&self) -> Option<&str> {
        self.backend_session_id.as_deref()
    }

    /// Wakes when the backend reports its conversation id, even while a turn runs.
    #[must_use]
    pub fn backend_id_updates(&self) -> watch::Receiver<Option<String>> {
        self.backend_id_tx.subscribe()
    }

    /// What the session's `init` message held that its profile should have removed;
    /// empty before `init` arrives and for the `full` profile.
    #[must_use]
    pub fn init_warnings(&self) -> &[String] {
        &self.init_warnings
    }

    /// What the parser skipped so far; never carries message content.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        self.parser.diagnostics()
    }

    /// Sends one user message and drives the stream until the turn ends.
    ///
    /// Permission requests go through `gate`; every event is passed to `emit`.
    ///
    /// # Errors
    /// Returns [`AdapterError::Closed`] on a shut down session and
    /// [`AdapterError::Io`] when the child cannot be read or written.
    pub async fn run_turn<G: PermissionGate>(
        &mut self,
        turn_id: &TurnId,
        text: &str,
        gate: &G,
        emit: &mut impl Emit,
    ) -> Result<TurnOutcome, AdapterError> {
        if self.closed {
            return Err(AdapterError::Closed);
        }
        self.reusable = false;
        self.steers_written = 0;
        if *self.cancel.borrow() {
            // Nothing was sent, so there is nothing to interrupt.
            return Ok(self.ended_by_cancel(turn_id, emit).await);
        }
        self.tool_calls.clear();
        steer::clear(&mut self.steer_inbox);
        let user = user_line(text);
        // A child that already exited, for example on a rejected flag, is a crash with
        // its stderr to read, not an I/O failure.
        let written = match self.write_line(&user).await {
            Err(AdapterError::Io(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => {
                return self.crashed(turn_id, emit).await;
            }
            other => other?,
        };
        if !written {
            return self
                .interrupted(turn_id, InterruptCause::BackendLost, emit)
                .await;
        }
        let mut buffer = vec![0_u8; READ_CHUNK_BYTES];
        loop {
            while let Some(message) = self.backlog.pop_front() {
                // A sink that waits for room must not hold up a cancel. It keeps the
                // event it was given, so dropping the wait loses nothing.
                // Not a message that ends the turn or answers a permission request: a
                // cancel dropping those would log a finished turn as interrupted.
                let preemptible = !matches!(
                    message,
                    Message::Result { .. } | Message::PermissionRequest(_)
                );
                let cancel = self.cancel.subscribe();
                let handled = tokio::select! {
                    handled = self.handle(message, turn_id, gate, emit) => handled?,
                    () = cancelled(cancel), if preemptible => {
                        return self.cancel_turn(turn_id, emit).await;
                    }
                };
                if let Some(outcome) = handled {
                    return Ok(outcome);
                }
            }
            let read = tokio::select! {
                read = self.stdout.read(&mut buffer) => read?,
                () = cancelled(self.cancel.subscribe()) => {
                    return self.cancel_turn(turn_id, emit).await;
                }
                Some(text) = self.steer_inbox.recv() => {
                    self.steers_written += 1;
                    if !self.write_line(&user_line(&text)).await? {
                        return self.interrupted(turn_id, InterruptCause::Cancelled, emit).await;
                    }
                    continue;
                }
            };
            if read == 0 {
                return self.crashed(turn_id, emit).await;
            }
            gate.progress();
            self.backlog.extend(self.parser.feed(&buffer[..read]));
        }
    }

    /// Answers a waiting `can_use_tool` request.
    ///
    /// # Errors
    /// Returns [`AdapterError::UnknownRequest`], writing nothing, when no such
    /// request is waiting, and [`AdapterError::Io`] when the write fails.
    pub async fn answer_permission(
        &mut self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> Result<(), AdapterError> {
        let input =
            self.pending
                .remove(request_id)
                .ok_or_else(|| AdapterError::UnknownRequest {
                    request_id: request_id.to_owned(),
                })?;
        self.write_line(&control_response(request_id, decision, &input))
            .await?;
        Ok(())
    }

    /// Stops the whole process group and reaps the child; safe to repeat.
    ///
    /// # Errors
    /// Returns [`AdapterError::Io`] when the child cannot be reaped.
    pub async fn shutdown(&mut self) -> Result<(), AdapterError> {
        self.closed = true;
        self.stdin = None;
        self.kill_and_reap().await?;
        Ok(())
    }

    /// Kills the group, then waits a bounded time; `None` means the child was not reaped yet.
    async fn kill_and_reap(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if let Some(pid) = self.child.id() {
            kill_group(pid);
        }
        let _ = self.child.start_kill();
        match timeout(REAP_TIMEOUT, self.child.wait()).await {
            Ok(status) => status.map(Some),
            Err(_) => Ok(None),
        }
    }

    fn check_init(&mut self, report: &InitReport) {
        let found = report.unexpected(self.profile);
        // `init` may come again; log only what is new.
        if found != self.init_warnings {
            for warning in &found {
                warn!(session = %self.session_id, warning = warning.as_str(), "init check");
            }
            self.init_warnings = found;
        }
    }

    async fn handle<G: PermissionGate>(
        &mut self,
        message: Message,
        turn_id: &TurnId,
        gate: &G,
        emit: &mut impl Emit,
    ) -> Result<Option<TurnOutcome>, AdapterError> {
        match message {
            Message::Init {
                session_id,
                api_key_source,
                report,
            } => {
                self.backend_id_tx.send_replace(Some(session_id.clone()));
                self.backend_session_id = Some(session_id);
                if let Some(source) = api_key_source.filter(|_| !self.billing_reported) {
                    self.billing_reported = true;
                    emit.emit(Event::Account {
                        session_id: self.session_id.clone(),
                        billing: billing_of_api_key_source(&source),
                        plan: None,
                    })
                    .await;
                }
                self.check_init(&report);
            }
            Message::TextDelta(text) => {
                emit.emit(Event::StreamDelta {
                    session_id: self.session_id.clone(),
                    turn_id: turn_id.clone(),
                    text,
                })
                .await;
            }
            Message::Assistant { .. } => {}
            Message::Context(fill) => self.context = Some(fill),
            Message::Usage(usage) => {
                emit.emit(Event::Usage {
                    session_id: self.session_id.clone(),
                    turn_id: turn_id.clone(),
                    usage,
                    context: self.context.take(),
                })
                .await;
            }
            Message::RateLimit(limit) => {
                if limit.status == REJECTED_STATUS {
                    let window = limit
                        .window_type
                        .as_deref()
                        .map_or(UsageWindowKind::Unknown, UsageWindowKind::from_window_name);
                    self.limit_hit = Some((window, limit.resets_at));
                }
                emit.emit(Event::RateLimit {
                    session_id: self.session_id.clone(),
                    limit,
                })
                .await;
            }
            Message::ToolStarted { id, name, summary } => {
                gate.tool_started(&id);
                let info = CallInfo { name, summary };
                if let Some(event) = self.tool_calls.started(turn_id, &id, info) {
                    emit.emit(event).await;
                }
            }
            Message::ToolFinished { id, failed } => {
                gate.tool_finished(&id);
                if let Some(event) = self.tool_calls.finished(turn_id, &id, failed) {
                    emit.emit(event).await;
                }
            }
            Message::Result { is_error } => {
                if let Some((window, reset_at)) = self.limit_hit.take().filter(|_| is_error) {
                    emit.emit(Event::UsageLimit {
                        session_id: self.session_id.clone(),
                        turn_id: turn_id.clone(),
                        window,
                        reset_at,
                    })
                    .await;
                }
                emit.emit(Event::Result {
                    session_id: self.session_id.clone(),
                    turn_id: turn_id.clone(),
                    is_error,
                })
                .await;
                return Ok(Some(TurnOutcome::Completed { is_error }));
            }
            Message::PermissionRequest(ask) => return self.ask(ask, turn_id, gate, emit).await,
            Message::InvalidPermissionRequest { request_id } => {
                let line = control_response(&request_id, PermissionDecision::Deny, &Value::Null);
                if !self.write_line(&line).await? {
                    return self
                        .interrupted(turn_id, InterruptCause::BackendLost, emit)
                        .await
                        .map(Some);
                }
            }
        }
        Ok(None)
    }

    async fn ask<G: PermissionGate>(
        &mut self,
        ask: PermissionAsk,
        turn_id: &TurnId,
        gate: &G,
        emit: &mut impl Emit,
    ) -> Result<Option<TurnOutcome>, AdapterError> {
        let request = ToolRequest {
            reason: reason_from(ask.description.as_deref()),
            ..map_tool(&ask.tool_name, &ask.input, &self.cwd)
        };
        self.pending.insert(ask.request_id.clone(), ask.input);
        let mut waiting = pin!(gate.request(&request));
        let mut buffer = vec![0_u8; READ_CHUNK_BYTES];
        // The read stays in the select so a process that dies while the user is
        // deciding is seen at once, not after the answer.
        let decision = loop {
            tokio::select! {
                decision = &mut waiting => break decision,
                () = cancelled(self.cancel.subscribe()) => {
                    return self.cancel_turn(turn_id, emit).await.map(Some);
                }
                read = self.stdout.read(&mut buffer) => {
                    let read = read?;
                    if read == 0 {
                        return self.crashed(turn_id, emit).await.map(Some);
                    }
                    self.backlog.extend(self.parser.feed(&buffer[..read]));
                }
            }
        };
        let allowed = matches!(
            decision,
            PermissionDecision::AllowOnce | PermissionDecision::AllowAlways
        );
        let (session_id, request_id, tool) = (
            self.session_id.clone(),
            RequestId::new(ask.request_id.as_str()),
            request.tool.name().to_owned(),
        );
        emit.emit(if allowed {
            Event::Approve {
                session_id,
                request_id,
                tool,
            }
        } else {
            Event::Deny {
                session_id,
                request_id,
                tool,
            }
        })
        .await;
        let input = self.pending.remove(&ask.request_id).unwrap_or(Value::Null);
        let line = control_response(&ask.request_id, decision, &input);
        if !self.write_line(&line).await? {
            return self
                .interrupted(turn_id, InterruptCause::BackendLost, emit)
                .await
                .map(Some);
        }
        Ok(None)
    }

    /// Ends the running turn on the user's cancel. Claude Code is asked to interrupt
    /// and the process is kept; one that does not answer in time is killed.
    async fn cancel_turn(
        &mut self,
        turn_id: &TurnId,
        emit: &mut impl Emit,
    ) -> Result<TurnOutcome, AdapterError> {
        // Claude Code may start a queued steer once the turn is interrupted, and its
        // result would then answer the next turn.
        let kept = self.steers_written == 0
            && matches!(
                timeout(INTERRUPT_TIMEOUT, self.interrupt()).await,
                Ok(Ok(true))
            );
        if !kept {
            return self
                .interrupted(turn_id, InterruptCause::Cancelled, emit)
                .await;
        }
        self.pending.clear();
        self.limit_hit = None;
        self.context = None;
        self.reusable = true;
        Ok(self.ended_by_cancel(turn_id, emit).await)
    }

    /// Reports a cancelled turn and spends the cancel, so the next turn is not cancelled with it.
    async fn ended_by_cancel(&mut self, turn_id: &TurnId, emit: &mut impl Emit) -> TurnOutcome {
        self.cancel.send_replace(false);
        for event in self.tool_calls.fail_open(turn_id) {
            emit.emit(event).await;
        }
        emit.emit(Event::TurnInterrupted {
            session_id: self.session_id.clone(),
            turn_id: turn_id.clone(),
            cause: Some(InterruptCause::Cancelled),
        })
        .await;
        TurnOutcome::Cancelled
    }

    /// Sends the `interrupt` request and reads until the turn's `result`. `false`
    /// means the process ended or the stream broke, so it cannot be kept.
    async fn interrupt(&mut self) -> Result<bool, AdapterError> {
        if !self.backlog_ends_turn() {
            self.interrupts += 1;
            let line = interrupt_line(self.interrupts);
            self.write_unless_cancelled(&line, false).await?;
        }
        let mut buffer = vec![0_u8; READ_CHUNK_BYTES];
        // The write may have read the result while it waited, so look before reading.
        while !self.backlog_ends_turn() {
            let read = self.stdout.read(&mut buffer).await?;
            if read == 0 {
                return Ok(false);
            }
            self.backlog.extend(self.parser.feed(&buffer[..read]));
        }
        self.backlog.clear();
        Ok(true)
    }

    /// Whether the backlog holds the turn's `result`; anything else in it is dropped.
    fn backlog_ends_turn(&mut self) -> bool {
        let ended = self
            .backlog
            .iter()
            .any(|message| matches!(message, Message::Result { .. }));
        if !ended {
            self.backlog.clear();
        }
        ended
    }

    async fn interrupted(
        &mut self,
        turn_id: &TurnId,
        cause: InterruptCause,
        emit: &mut impl Emit,
    ) -> Result<TurnOutcome, AdapterError> {
        // Stop the backend before the event, which may wait for room in a full queue.
        let stopped = self.shutdown().await;
        for event in self.tool_calls.fail_open(turn_id) {
            emit.emit(event).await;
        }
        emit.emit(Event::TurnInterrupted {
            session_id: self.session_id.clone(),
            turn_id: turn_id.clone(),
            cause: Some(cause),
        })
        .await;
        stopped?;
        Ok(TurnOutcome::Cancelled)
    }

    async fn crashed(
        &mut self,
        turn_id: &TurnId,
        emit: &mut impl Emit,
    ) -> Result<TurnOutcome, AdapterError> {
        self.closed = true;
        self.stdin = None;
        let pid = self.child.id();
        // A child that closed stdout may still be running, and so may its descendants.
        let status = match timeout(EXIT_GRACE, self.child.wait()).await {
            Ok(status) => {
                if let Some(pid) = pid {
                    kill_group(pid);
                }
                Some(status?)
            }
            Err(_) => self.kill_and_reap().await?,
        };
        let exit_code = status.and_then(|status| status.code());
        let detail = self.rejected_flag_detail().await;
        for event in self.tool_calls.fail_open(turn_id) {
            emit.emit(event).await;
        }
        emit.emit(Event::BackendCrashed {
            session_id: self.session_id.clone(),
            exit_code,
            will_restart: false,
            detail,
        })
        .await;
        Ok(TurnOutcome::Crashed { exit_code })
    }

    /// Names the profile flag the child's start-up error complains about, if any.
    /// Only the flag name is used; no other stderr text leaves this method.
    async fn rejected_flag_detail(&mut self) -> Option<String> {
        let reader = self.stderr.take()?;
        let kept = timeout(STDERR_JOIN_TIMEOUT, reader).await.ok()?.ok()?;
        let text = String::from_utf8_lossy(&kept);
        let flag = profile_flag_names(self.profile)
            .into_iter()
            .find(|flag| text.lines().any(|line| is_error_about(line, flag)))?;
        Some(format!(
            "claude rejected `{flag}`, which the {} profile passes; set `profile = \"full\"` \
             under [providers.claude_code] to start without it",
            self.profile.as_str()
        ))
    }

    /// Writes one line while draining stdout, so a child blocked on its own output
    /// cannot stall the write. Returns `false` when cancellation stopped the write.
    async fn write_line(&mut self, line: &str) -> Result<bool, AdapterError> {
        self.write_unless_cancelled(line, true).await
    }

    /// `write_line`, where `abort_on_cancel` says whether a cancel stops the write.
    async fn write_unless_cancelled(
        &mut self,
        line: &str,
        abort_on_cancel: bool,
    ) -> Result<bool, AdapterError> {
        let stdin = self.stdin.as_mut().ok_or(AdapterError::Closed)?;
        let mut data = Vec::with_capacity(line.len() + 1);
        data.extend_from_slice(line.as_bytes());
        data.push(b'\n');
        let write = async {
            stdin.write_all(&data).await?;
            stdin.flush().await
        };
        tokio::pin!(write);
        let mut buffer = vec![0_u8; READ_CHUNK_BYTES];
        let mut output_open = true;
        loop {
            tokio::select! {
                result = &mut write => {
                    result?;
                    return Ok(true);
                }
                () = cancelled(self.cancel.subscribe()), if abort_on_cancel => return Ok(false),
                read = self.stdout.read(&mut buffer), if output_open => {
                    let read = read?;
                    if read == 0 {
                        output_open = false;
                    } else {
                        self.backlog.extend(self.parser.feed(&buffer[..read]));
                    }
                }
            }
        }
    }
}

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        // `kill_on_drop` only reaches the leader; descendants need the group signal.
        if let Some(pid) = self.child.id() {
            kill_group(pid);
        }
    }
}

/// The flags a profile adds to [`CLAUDE_FLAGS`], values included.
///
/// `--tools` is never given an empty list: with no tools and MCP servers still on,
/// the prompt grows by about 22k tokens, so the lean profile also sets
/// `--strict-mcp-config`.
fn profile_args(profile: ClaudeProfile) -> Vec<String> {
    let args: Vec<&str> = match profile {
        ClaudeProfile::Full => Vec::new(),
        ClaudeProfile::Project => vec![
            SETTING_SOURCES_FLAG,
            PROJECT_SETTINGS_SOURCE,
            STRICT_MCP_FLAG,
            DISABLE_SLASH_FLAG,
        ],
        ClaudeProfile::Lean => vec![
            SETTING_SOURCES_FLAG,
            NO_SETTINGS_SOURCES,
            STRICT_MCP_FLAG,
            DISABLE_SLASH_FLAG,
            SYSTEM_PROMPT_FLAG,
            LEAN_SYSTEM_PROMPT,
            TOOLS_FLAG,
        ],
    };
    let mut args: Vec<String> = args.into_iter().map(str::to_owned).collect();
    if profile == ClaudeProfile::Lean {
        args.push(LEAN_TOOLS.join(TOOL_LIST_SEPARATOR));
    }
    args
}

/// Whether a stderr line is an error that names `flag`, such as `error: unknown option
/// '--tools'` or `Error processing --setting-sources: ...`.
fn is_error_about(line: &str, flag: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    line.contains(flag) && ERROR_MARKERS.iter().any(|marker| lower.contains(marker))
}

fn profile_flag_names(profile: ClaudeProfile) -> Vec<String> {
    profile_args(profile)
        .into_iter()
        .filter(|arg| arg.starts_with("--"))
        .collect()
}

/// The parent variables a child may inherit.
pub(crate) fn allowlisted(
    parent_env: &[(OsString, OsString)],
) -> impl Iterator<Item = (&OsString, &OsString)> {
    allowlisted_with(parent_env, &[])
}

/// The allowlisted variables and those named in `passthrough`.
pub(crate) fn allowlisted_with<'a>(
    parent_env: &'a [(OsString, OsString)],
    passthrough: &'a [String],
) -> impl Iterator<Item = (&'a OsString, &'a OsString)> {
    parent_env
        .iter()
        .filter(|(name, _)| {
            ENV_ALLOWLIST.iter().any(|allowed| name == allowed)
                || (name != NESTED_SESSION_VAR
                    && passthrough
                        .iter()
                        .any(|listed| name.as_os_str() == listed.as_str()))
        })
        .map(|(name, value)| (name, value))
}

/// Sends SIGKILL to the process group led by `pid`; the group may already be gone.
pub(crate) fn kill_group(pid: u32) {
    let group = i32::try_from(pid).ok().and_then(Pid::from_raw);
    if let Some(group) = group {
        let _ = kill_process_group(group, Signal::KILL);
    }
}

fn interrupt_line(count: u64) -> String {
    json!({
        "type": "control_request",
        "request_id": format!("{INTERRUPT_REQUEST_PREFIX}{count}"),
        "request": {"subtype": "interrupt"},
    })
    .to_string()
}

fn user_line(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": text}}).to_string()
}

pub(crate) async fn cancelled(mut flag: watch::Receiver<bool>) {
    // An error means every sender is gone; the session owns one, so treat it as not cancelled.
    if flag.wait_for(|cancelled| *cancelled).await.is_err() {
        std::future::pending::<()>().await;
    }
}
