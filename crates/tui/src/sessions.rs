// SPDX-License-Identifier: Apache-2.0

//! The daemon link: what the UI asks of it and how it relays sessions.

use std::cmp::Reverse;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coda_abilities::{AbilityHandler, TaskTransform, ability};
use coda_client::{Client, ClientError, Subscription};
use coda_config::timing::Timing;
use coda_protocol::events::{
    CALL_FROM_TEXT, CALL_RECOVERED_KIND, CALL_REPAIRED, CallRecoveredBody, EVENT_NOTIFICATION,
    Event, GUARD_CONTINUE_KIND, GUARD_LIMIT_KIND, GuardContinueBody, GuardLimitBody,
    HOOK_BLOCKED_KIND, HookBlockedBody, MODEL_FALLBACK_KIND, ModelFallbackBody, TODO_UPDATED_KIND,
    TodoItem, TodoUpdatedBody,
};
use coda_protocol::jsonrpc::Notification;
use coda_protocol::methods::{
    AGENT_RUN, AgentRunParams, DAEMON_BACKENDS, DAEMON_PING, DAEMON_STATUS, DaemonBackendsParams,
    DaemonBackendsResult, DaemonStatusParams, DaemonStatusResult, PERMISSION_RESPOND,
    PermissionRespondParams, PermissionRespondResult, PingParams, PingResult, SESSION_CANCEL,
    SESSION_COMPACT, SESSION_CREATE, SESSION_DIFF, SESSION_LIST, SESSION_RESUME,
    SESSION_RESUME_AT_RESET, SESSION_SEND, SESSION_SET_MODE, SESSION_SET_MODEL,
    SessionCancelParams, SessionCancelResult, SessionCompactParams, SessionCompactResult,
    SessionCreateParams, SessionCreateResult, SessionDiffParams, SessionDiffResult,
    SessionListParams, SessionListResult, SessionResumeAtResetParams, SessionResumeAtResetResult,
    SessionResumeParams, SessionResumeResult, SessionSendParams, SessionSendResult,
    SessionSetModeParams, SessionSetModeResult, SessionSetModelParams, SessionSetModelResult,
    SessionSummary,
};
use coda_protocol::types::{BackendKind, Mode, SessionId, SessionInfo};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tracing::{debug, warn};

use crate::app::LinkEvent;
use crate::permission::{PermissionAnswer, PermissionPrompt, sanitize_line};
use crate::status::backend_name;

/// Notification that announces a request waiting for an answer.
const PERMISSION_REQUEST_NOTIFICATION: &str = "permission.request";
/// Stored kind of the user's own message, which the event stream carries as well.
const USER_MESSAGE_KIND: &str = "user_message";
/// How often a live link is probed, since the client reports a lost link only on use.
const LINK_PROBE_INTERVAL: Duration = Duration::from_millis(250);
/// How long a switch waits for the old session to close before leaving it for the quit.
const SWITCH_CLOSE_WAIT: Duration = Duration::from_millis(500);
const FALLBACK_CWD: &str = "/";
/// Backend of sessions the UI starts itself.
const DEFAULT_BACKEND: BackendKind = BackendKind::ClaudeCode;
/// A session idle for longer than this is not reopened on start.
const MAX_RESUME_AGE: Duration = Duration::from_hours(24);
/// Newest sessions of the working directory looked at when choosing one to reopen.
const RESUME_LOOKUP_LIMIT: u32 = 10;
/// Replaying from the first event rebuilds the transcript of a reopened session.
const REPLAY_FROM_START: u64 = 0;
/// A compaction asks the model to summarize the whole conversation, so it can take minutes.
const COMPACT_WAIT: Duration = Duration::from_secs(330);
const COMPACTING: &str = "compacting the conversation, this can take a minute";

/// Said after a backend switch: the new backend starts with an empty history.
pub const TRANSCRIPT_NOT_CARRIED: &str = "the transcript is not carried over to the new session";

/// Said when the config has hooks and the session's backend runs its own tools,
/// where coda runs no hook.
pub const HOOKS_NOT_RUN: &str =
    "the hooks in config.toml do not run for this backend: it runs its own tools";

/// A request from the UI to the task that holds the daemon connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkCommand {
    /// Send a user message to the current session.
    Send(String),
    /// Cancel the running turn of the current session.
    Cancel,
    /// Cancel the running turn and kill the backend at once, for a stop that did not take.
    ForceCancel,
    /// Answer a permission request.
    Respond(PermissionAnswer),
    /// Start a fresh session and follow it.
    New,
    /// Reopen a stored session and follow it.
    Resume(SessionId),
    /// Ask the daemon for its sessions.
    ListSessions,
    /// Switch the current session to a model alias.
    SetModel(String),
    /// Invoke a named ability against the current session.
    RunAbility { name: String, task: String },
    /// Run a named agent under the daemon's plan-mode restrictions.
    RunAgent { agent: String, task: String },
    /// Compact the conversation of the current session.
    Compact,
    /// Change the mode of the current session, then send `then` when given.
    SetMode { mode: Mode, then: Option<String> },
    /// Turn on or off continuing the current session when its plan window resets.
    ResumeAtReset(bool),
    /// Read what the last turn changed and open it.
    Diff,
    /// Read how many files the last turn changed, for the line after the turn.
    TurnChanges,
    /// Show the backends the daemon offers.
    ListBackends,
    /// Start a new session on the named backend.
    SwitchBackend(String),
    /// Release the session this link created and end the link.
    Close,
}

/// Reads an event notification's params; kinds the UI has no use for give `None`.
#[must_use]
pub fn event_from_params(params: &Value) -> Option<Event> {
    let body = params.get("body")?.as_str()?;
    serde_json::from_str(body).ok()
}

/// Reads the text of a stored user message notification; other kinds give `None`.
#[must_use]
pub fn user_message_from_params(params: &Value) -> Option<String> {
    if params.get("kind")?.as_str()? != USER_MESSAGE_KIND {
        return None;
    }
    let body: Value = serde_json::from_str(params.get("body")?.as_str()?).ok()?;
    body.get("text")?.as_str().map(str::to_owned)
}

/// Reads the reason of a stored `hook_blocked` notification as a notice for
/// the user; other kinds give `None`.
#[must_use]
pub fn hook_blocked_from_params(params: &Value) -> Option<String> {
    if params.get("kind")?.as_str()? != HOOK_BLOCKED_KIND {
        return None;
    }
    let blocked: HookBlockedBody = serde_json::from_str(params.get("body")?.as_str()?).ok()?;
    let reason = sanitize_line(&blocked.reason);
    Some(format!("The turn did not start. {reason}"))
}

/// Reads a stored `guard_continue`, `guard_limit`, `call_recovered` or `model_fallback`
/// notification as a notice that says why the turn went on or stopped, what was recovered
/// or which model took over; other kinds give `None`.
#[must_use]
pub fn turn_notice_from_params(params: &Value) -> Option<String> {
    let body = params.get("body")?.as_str()?;
    match params.get("kind")?.as_str()? {
        GUARD_CONTINUE_KIND => {
            let guard: GuardContinueBody = serde_json::from_str(body).ok()?;
            let said = sanitize_line(&guard.text);
            Some(format!(
                "An end_turn hook sent the model back to work ({}): {said}",
                guard.attempt
            ))
        }
        GUARD_LIMIT_KIND => {
            let guard: GuardLimitBody = serde_json::from_str(body).ok()?;
            let said = sanitize_line(&guard.text);
            Some(format!(
                "The turn ended: an end_turn hook still asked for more work after {} tries. {said}",
                guard.attempts
            ))
        }
        CALL_RECOVERED_KIND => {
            let call: CallRecoveredBody = serde_json::from_str(body).ok()?;
            let tool = sanitize_line(&call.tool);
            match call.how.as_str() {
                CALL_FROM_TEXT => Some(format!(
                    "Read a call to {tool} from the model's reply text."
                )),
                CALL_REPAIRED => Some(format!("Repaired the arguments of a call to {tool}.")),
                _ => None,
            }
        }
        MODEL_FALLBACK_KIND => {
            let switch: ModelFallbackBody = serde_json::from_str(body).ok()?;
            let (from, to) = (sanitize_line(&switch.from), sanitize_line(&switch.to));
            let reason = sanitize_line(&switch.reason);
            Some(format!("Switched from {from} to {to}: {reason}"))
        }
        _ => None,
    }
}

/// Reads a stored `todo_updated` notification as the model's whole todo list;
/// other kinds give `None`.
#[must_use]
pub fn todos_from_params(params: &Value) -> Option<Vec<TodoItem>> {
    if params.get("kind")?.as_str()? != TODO_UPDATED_KIND {
        return None;
    }
    let body: TodoUpdatedBody = serde_json::from_str(params.get("body")?.as_str()?).ok()?;
    Some(body.items)
}

fn backend_names(backends: &[BackendKind]) -> String {
    backends
        .iter()
        .map(|backend| backend_name(*backend))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The newest session of `sessions` that a start with `backend` may reopen:
/// the same backend and active within [`MAX_RESUME_AGE`] of `now_ms`.
/// `sessions` come newest first, which settles ties on the activity time.
fn resumable(
    sessions: Vec<SessionSummary>,
    backend: BackendKind,
    now_ms: i64,
) -> Option<SessionSummary> {
    let max_age_ms = i64::try_from(MAX_RESUME_AGE.as_millis()).unwrap_or(i64::MAX);
    sessions
        .into_iter()
        .min_by_key(|session| Reverse(session.updated_at))
        .filter(|session| {
            session.backend == backend && now_ms.saturating_sub(session.updated_at) <= max_age_ms
        })
}

fn now_ms() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

/// The two ways to begin following a session.
trait Opener {
    async fn resume(&mut self, id: &SessionId) -> Result<(), ClientError>;
    async fn create(&mut self) -> Result<(), ClientError>;
}

/// Reopens `candidate` when there is one and it opens, and otherwise starts a
/// new session. Returns the error when even that fails.
async fn open_session(
    opener: &mut impl Opener,
    candidate: Option<SessionId>,
) -> Result<Option<SessionId>, ClientError> {
    if let Some(id) = candidate {
        match opener.resume(&id).await {
            Ok(()) => return Ok(Some(id)),
            Err(error) => warn!(%error, session = %id, "could not reopen the latest session"),
        }
    }
    opener.create().await.map(|()| None)
}

/// What sessions the link starts.
#[derive(Debug, Clone)]
pub struct LinkConfig {
    pub backend: BackendKind,
    pub cwd: String,
    /// Whether the user's config has hooks, so that a session on a backend
    /// that runs none says so.
    pub hooks_configured: bool,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            backend: DEFAULT_BACKEND,
            cwd: std::env::current_dir()
                .ok()
                .and_then(|dir| dir.to_str().map(str::to_owned))
                .unwrap_or_else(|| FALLBACK_CWD.to_owned()),
            hooks_configured: false,
        }
    }
}

/// Connects, follows a session, and then relays between the UI and the daemon
/// until the UI hangs up or the link is lost.
pub async fn run_link(
    socket_path: PathBuf,
    timing: Timing,
    config: LinkConfig,
    mut commands: UnboundedReceiver<LinkCommand>,
    events: UnboundedSender<LinkEvent>,
) {
    let client = match Client::connect(&socket_path, timing).await {
        Ok(client) => client,
        Err(error) => {
            warn!(%error, "could not connect to the daemon");
            let _ = events.send(LinkEvent::Failed(error.to_string()));
            return;
        }
    };
    let _ = events.send(LinkEvent::Connected);
    let _ = events.send(LinkEvent::Capabilities(client.capabilities()));
    let mut link = Link::new(client, config, events);
    link.check_setup().await;
    link.start().await;
    let mut probe = tokio::time::interval(LINK_PROBE_INTERVAL);
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(LinkCommand::Close) | None => {
                    link.close_owned().await;
                    return;
                }
                Some(command) => link.handle(command).await,
            },
            notification = next_notification(&mut link.subscription) => {
                if let Some(notification) = notification {
                    link.forward(&notification);
                } else {
                    link.subscription = None;
                    link.tell(LinkEvent::Disconnected("the session stream ended".to_owned()));
                }
            }
            _ = probe.tick() => {
                if let Err(error) = link.client
                    .request::<_, PingResult>(DAEMON_PING, &PingParams {})
                    .await
                {
                    warn!(%error, "lost the link to the daemon");
                    let _ = link.events.send(LinkEvent::Disconnected(error.to_string()));
                    return;
                }
            }
        }
    }
}

async fn next_notification(subscription: &mut Option<Subscription>) -> Option<Notification> {
    match subscription {
        Some(subscription) => subscription.next().await,
        None => std::future::pending().await,
    }
}

/// Opens streams of session events.
trait Subscribe {
    async fn subscribe(
        &self,
        session: &SessionId,
        since_seq: Option<u64>,
    ) -> Result<Subscription, ClientError>;
}

impl Subscribe for Client {
    async fn subscribe(
        &self,
        session: &SessionId,
        since_seq: Option<u64>,
    ) -> Result<Subscription, ClientError> {
        Client::subscribe(self, session, since_seq).await
    }
}

/// Moves `current` to the stream of `info`, then tells the UI so it clears the
/// screen before the replay. A failed subscribe leaves the UI and the stream it
/// follows untouched, except when the session is the one already followed: the
/// daemon allows one stream per session, so that one is closed first.
async fn follow_session(
    client: &impl Subscribe,
    current: &mut Option<Subscription>,
    events: &UnboundedSender<LinkEvent>,
    info: SessionInfo,
    since_seq: Option<u64>,
) -> Result<(), ClientError> {
    if current
        .as_ref()
        .is_some_and(|stream| stream.session() == &info.id)
    {
        *current = None;
    }
    let subscription = client.subscribe(&info.id, since_seq).await?;
    *current = Some(subscription);
    // The receiver is gone only while the UI shuts down.
    let _ = events.send(LinkEvent::SessionStarted(info));
    Ok(())
}

impl Opener for Link {
    async fn resume(&mut self, id: &SessionId) -> Result<(), ClientError> {
        self.reopen(id).await
    }

    async fn create(&mut self) -> Result<(), ClientError> {
        self.start_new().await
    }
}

struct Link {
    client: Client,
    config: LinkConfig,
    subscription: Option<Subscription>,
    events: UnboundedSender<LinkEvent>,
    /// The followed session, when this link created it. A session it only
    /// reopened may have other users, so it is never closed here.
    owned: Option<SessionId>,
    /// Sessions this link created whose close was refused or timed out, such as
    /// one with a turn still running; closed again when the link ends.
    unclosed: Vec<SessionId>,
}

impl Link {
    fn new(client: Client, config: LinkConfig, events: UnboundedSender<LinkEvent>) -> Self {
        Self {
            client,
            config,
            subscription: None,
            events,
            owned: None,
            unclosed: Vec::new(),
        }
    }

    /// Asks a daemon that started before `coda init` whether it has a provider.
    async fn check_setup(&self) {
        let status: Result<DaemonStatusResult, _> = self
            .client
            .request(DAEMON_STATUS, &DaemonStatusParams {})
            .await;
        match status {
            Ok(status) if !status.any_provider_enabled => self.tell(LinkEvent::SetupNeeded),
            Ok(_) => {}
            Err(error) => warn!(%error, "could not read the daemon status"),
        }
    }

    /// Lets the daemon release a session this link is done with. One that cannot
    /// be released within `wait` is remembered for [`Self::close_owned`]; a failure
    /// that persists only leaves the daemon to evict it later.
    async fn release(&mut self, session: SessionId, wait: Duration) {
        match tokio::time::timeout(wait, self.client.close_session(&session)).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                warn!(%error, session = %session, "could not close the session yet");
                self.unclosed.push(session);
            }
            Err(_) => {
                warn!(session = %session, "closing the session took too long");
                self.unclosed.push(session);
            }
        }
    }

    /// Closes every session this link created and still holds, ignoring failures.
    async fn close_owned(&mut self) {
        let sessions = self.owned.take().into_iter().chain(self.unclosed.drain(..));
        for session in sessions.collect::<Vec<_>>() {
            if let Err(error) = self.client.close_session(&session).await {
                warn!(%error, session = %session, "could not close the session");
            }
        }
    }

    fn tell(&self, event: LinkEvent) {
        // The receiver is gone only while the UI shuts down.
        let _ = self.events.send(event);
    }

    fn notice(&self, text: String) {
        self.tell(LinkEvent::Notice(text));
    }

    /// Reopens the recent session of the working directory that used the same
    /// backend, so a restarted UI continues where it stopped, or starts a new one.
    async fn start(&mut self) {
        let candidate = self.resume_candidate().await;
        match open_session(self, candidate).await {
            Ok(Some(id)) => self.notice(format!("resumed session {id}, use /new for a fresh one")),
            Ok(None) => {}
            Err(error) => self.notice(format!("could not start a session: {error}")),
        }
    }

    async fn list(
        &self,
        cwd: Option<String>,
        limit: Option<u32>,
    ) -> Result<Vec<SessionSummary>, ClientError> {
        let listed: SessionListResult = self
            .client
            .request(SESSION_LIST, &SessionListParams { cwd, limit })
            .await?;
        Ok(listed.sessions)
    }

    async fn resume_candidate(&self) -> Option<SessionId> {
        let listed = self
            .list(Some(self.config.cwd.clone()), Some(RESUME_LOOKUP_LIMIT))
            .await;
        match listed {
            Ok(sessions) => {
                resumable(sessions, self.config.backend, now_ms()).map(|session| session.id)
            }
            Err(error) => {
                warn!(%error, "could not list the stored sessions");
                None
            }
        }
    }

    async fn start_new(&mut self) -> Result<(), ClientError> {
        self.start_model(None).await
    }

    async fn start_model(&mut self, model: Option<String>) -> Result<(), ClientError> {
        let params = SessionCreateParams {
            backend: self.config.backend,
            cwd: self.config.cwd.clone(),
            model,
            mode: Mode::default(),
            client_request_id: None,
        };
        let created: SessionCreateResult = self.client.request(SESSION_CREATE, &params).await?;
        self.follow(created.session, None, true).await
    }

    async fn reopen(&mut self, id: &SessionId) -> Result<(), ClientError> {
        let params = SessionResumeParams {
            session_id: id.clone(),
        };
        let resumed: SessionResumeResult = self.client.request(SESSION_RESUME, &params).await?;
        let updated_at = resumed.updated_at;
        self.follow(resumed.session, Some(REPLAY_FROM_START), false)
            .await?;
        if let Some(at) = updated_at {
            self.tell(LinkEvent::LastActive(at));
        }
        Ok(())
    }

    /// Follows `info`, then closes the session this link created before it.
    async fn follow(
        &mut self,
        info: SessionInfo,
        since_seq: Option<u64>,
        created_here: bool,
    ) -> Result<(), ClientError> {
        let id = info.id.clone();
        let backend = info.backend;
        follow_session(
            &self.client,
            &mut self.subscription,
            &self.events,
            info,
            since_seq,
        )
        .await?;
        let keeps_owner = self.owned.as_ref() == Some(&id);
        let previous = if keeps_owner {
            None
        } else {
            std::mem::replace(&mut self.owned, created_here.then_some(id))
        };
        if let Some(previous) = previous {
            self.release(previous, SWITCH_CLOSE_WAIT).await;
        }
        if self.config.hooks_configured && !backend.is_model_backend() {
            self.notice(HOOKS_NOT_RUN.to_owned());
        }
        Ok(())
    }

    async fn handle(&mut self, command: LinkCommand) {
        let outcome = match command {
            LinkCommand::Send(text) => self.send(text).await,
            LinkCommand::Cancel => self.cancel(false).await,
            LinkCommand::ForceCancel => self.cancel(true).await,
            LinkCommand::Respond(answer) => self.respond(answer).await,
            LinkCommand::ListSessions => self
                .list(None, None)
                .await
                .map(|sessions| self.tell(LinkEvent::Sessions(sessions)))
                .map_err(|e| ("list the sessions", e)),
            LinkCommand::SetModel(alias) => self.set_model(alias).await,
            LinkCommand::RunAbility { name, task } => self.run_ability(&name, &task).await,
            LinkCommand::RunAgent { agent, task } => self.run_agent(&agent, &task).await,
            LinkCommand::Compact => self.compact().await,
            LinkCommand::SetMode { mode, then } => self.set_mode(mode, then).await,
            LinkCommand::ResumeAtReset(enabled) => self.resume_at_reset(enabled).await,
            LinkCommand::Diff => self.diff().await,
            LinkCommand::TurnChanges => {
                self.turn_changes().await;
                Ok(())
            }
            LinkCommand::ListBackends => self.list_backends().await,
            LinkCommand::SwitchBackend(name) => self.switch_backend(&name).await,
            // `run_link` ends the link on this before it gets here.
            LinkCommand::Close => Ok(()),
            LinkCommand::New => self.start_new().await.map_err(|e| ("start a session", e)),
            LinkCommand::Resume(id) => self
                .reopen(&id)
                .await
                .map_err(|e| ("reopen the session", e)),
        };
        if let Err((action, error)) = outcome {
            self.notice(format!("could not {action}: {error}"));
        }
    }

    async fn backends(&self) -> Result<Vec<BackendKind>, ClientError> {
        let listed: DaemonBackendsResult = self
            .client
            .request(DAEMON_BACKENDS, &DaemonBackendsParams {})
            .await?;
        Ok(listed.backends)
    }

    async fn list_backends(&self) -> Result<(), (&'static str, ClientError)> {
        let backends = self
            .backends()
            .await
            .map_err(|e| ("list the backends", e))?;
        self.notice(format!("backends: {}", backend_names(&backends)));
        Ok(())
    }

    /// Starts a new session on `name` when the daemon offers that backend. The
    /// old session keeps its history; the new one starts empty.
    async fn switch_backend(&mut self, name: &str) -> Result<(), (&'static str, ClientError)> {
        let backends = self
            .backends()
            .await
            .map_err(|e| ("list the backends", e))?;
        let (name, model) = name
            .split_once(':')
            .map_or((name, None), |(backend, model)| {
                (backend, Some(model.to_owned()))
            });
        let name = match name {
            "codex" => "codex_app_server",
            "claude-code" => "claude_code",
            "openai-compat" => "openai_compat",
            other => other,
        };
        let Some(chosen) = backends.iter().copied().find(|b| backend_name(*b) == name) else {
            self.notice(format!(
                "backend `{name}` is not available; choose one of: {}",
                backend_names(&backends)
            ));
            return Ok(());
        };
        let previous = std::mem::replace(&mut self.config.backend, chosen);
        if let Err(error) = self.start_model(model).await {
            self.config.backend = previous;
            return Err(("start a session on that backend", error));
        }
        self.notice(TRANSCRIPT_NOT_CARRIED.to_owned());
        Ok(())
    }

    async fn run_ability(&self, name: &str, task: &str) -> Result<(), (&'static str, ClientError)> {
        let Some(definition) = ability(name) else {
            self.notice(format!("unknown ability `{name}`"));
            return Ok(());
        };
        let AbilityHandler::Agent(agent) = definition.handler() else {
            self.notice(format!("ability `{name}` does not run an agent"));
            return Ok(());
        };
        let task = match definition.task_transform() {
            TaskTransform::Identity => task.to_owned(),
            TaskTransform::ReviewTarget => crate::commands::review_prompt(task),
        };
        self.run_agent(agent, &task).await
    }

    async fn run_agent(&self, agent: &str, task: &str) -> Result<(), (&'static str, ClientError)> {
        let Some(session_id) = self.current() else {
            self.notice("there is no session to run the ability in".to_owned());
            return Ok(());
        };
        let params = AgentRunParams {
            session_id,
            agent: agent.to_owned(),
            text: task.to_owned(),
        };
        self.client
            .request::<_, coda_protocol::methods::AgentRunResult>(AGENT_RUN, &params)
            .await
            .map(|_| ())
            .map_err(|e| ("run the ability", e))
    }

    async fn set_model(&self, alias: String) -> Result<(), (&'static str, ClientError)> {
        let Some(session_id) = self.current() else {
            self.notice("there is no session to switch".to_owned());
            return Ok(());
        };
        let params = SessionSetModelParams {
            session_id,
            model: alias,
        };
        let switched: SessionSetModelResult = self
            .client
            .request(SESSION_SET_MODEL, &params)
            .await
            .map_err(|e| ("switch the model", e))?;
        self.tell(LinkEvent::ModelSwitched(switched.session));
        Ok(())
    }

    async fn compact(&self) -> Result<(), (&'static str, ClientError)> {
        let Some(session_id) = self.current() else {
            self.notice("there is no session to compact".to_owned());
            return Ok(());
        };
        self.notice(COMPACTING.to_owned());
        let done: Result<SessionCompactResult, _> = self
            .client
            .request_within(
                COMPACT_WAIT,
                SESSION_COMPACT,
                &SessionCompactParams { session_id },
            )
            .await;
        if let Err(error) = done {
            self.tell(LinkEvent::CompactFailed);
            return Err(("compact the conversation", error));
        }
        self.tell(LinkEvent::Compacted);
        Ok(())
    }

    async fn resume_at_reset(&self, enabled: bool) -> Result<(), (&'static str, ClientError)> {
        let Some(session_id) = self.current() else {
            self.notice("there is no session to change".to_owned());
            return Ok(());
        };
        let params = SessionResumeAtResetParams {
            session_id,
            enabled,
        };
        let changed: SessionResumeAtResetResult = self
            .client
            .request(SESSION_RESUME_AT_RESET, &params)
            .await
            .map_err(|e| ("change resume at reset", e))?;
        let text = if changed.enabled {
            "resume at reset is on: after a plan limit stops a turn, the daemon continues the session when the window resets, unless you send a message or stop it first"
        } else {
            "resume at reset is off"
        };
        self.notice(text.to_owned());
        Ok(())
    }

    async fn set_mode(
        &self,
        mode: Mode,
        then: Option<String>,
    ) -> Result<(), (&'static str, ClientError)> {
        let Some(session_id) = self.current() else {
            self.notice("there is no session to change".to_owned());
            return Ok(());
        };
        let params = SessionSetModeParams { session_id, mode };
        let changed: SessionSetModeResult = self
            .client
            .request(SESSION_SET_MODE, &params)
            .await
            .map_err(|e| ("change the mode", e))?;
        let wanted_turn = then.is_some();
        let sent = match then {
            Some(text) => self.send(text).await,
            None => Ok(()),
        };
        self.tell(LinkEvent::ModeChanged {
            info: changed.session,
            started_turn: wanted_turn && sent.is_ok(),
        });
        sent
    }

    async fn read_diff(
        &self,
        patch: bool,
    ) -> Result<Option<(SessionId, SessionDiffResult)>, ClientError> {
        let Some(session_id) = self.current() else {
            return Ok(None);
        };
        let params = SessionDiffParams {
            session_id: session_id.clone(),
            turn_id: None,
            patch,
        };
        let result = self.client.request(SESSION_DIFF, &params).await?;
        Ok(Some((session_id, result)))
    }

    async fn diff(&self) -> Result<(), (&'static str, ClientError)> {
        match self
            .read_diff(true)
            .await
            .map_err(|e| ("read the diff", e))?
        {
            Some((session, diff)) => self.tell(LinkEvent::Diff { session, diff }),
            None => self.notice("there is no session to read a diff of".to_owned()),
        }
        Ok(())
    }

    /// Reads the files the turn that just ended changed. A turn that left no
    /// snapshot, or a folder that is not a repository, is the ordinary case and
    /// says nothing.
    async fn turn_changes(&self) {
        match self.read_diff(false).await {
            Ok(Some((session, changes))) if !changes.files.is_empty() => {
                self.tell(LinkEvent::TurnChanges { session, changes });
            }
            Ok(_) => {}
            Err(error) => debug!(%error, "could not read what the turn changed"),
        }
    }

    fn current(&self) -> Option<SessionId> {
        self.subscription.as_ref().map(|s| s.session().clone())
    }

    async fn send(&self, text: String) -> Result<(), (&'static str, ClientError)> {
        let Some(session_id) = self.current() else {
            self.notice("there is no session to send to".to_owned());
            return Ok(());
        };
        let params = SessionSendParams {
            session_id,
            text,
            max_turns: None,
            token_cap: None,
            mode: coda_protocol::methods::SendMode::Start,
            client_request_id: None,
        };
        self.client
            .request::<_, SessionSendResult>(SESSION_SEND, &params)
            .await
            .map(|_| ())
            .map_err(|e| ("send the message", e))
    }

    async fn cancel(&self, force: bool) -> Result<(), (&'static str, ClientError)> {
        let Some(session_id) = self.current() else {
            return Ok(());
        };
        self.client
            .request::<_, SessionCancelResult>(
                SESSION_CANCEL,
                &SessionCancelParams {
                    session_id,
                    force,
                    client_request_id: None,
                },
            )
            .await
            .map(|_| ())
            .map_err(|e| ("cancel the turn", e))
    }

    async fn respond(&self, answer: PermissionAnswer) -> Result<(), (&'static str, ClientError)> {
        let params = PermissionRespondParams {
            session_id: answer.session_id,
            request_id: answer.request_id,
            decision: answer.decision,
            choice: answer.choice,
            no_terminal: false,
        };
        let result: PermissionRespondResult = self
            .client
            .request(PERMISSION_RESPOND, &params)
            .await
            .map_err(|e| ("answer the permission request", e))?;
        if !result.accepted {
            self.notice("the permission request was no longer waiting".to_owned());
        }
        Ok(())
    }

    fn forward(&self, notification: &Notification) {
        let Some(params) = notification.params.as_ref() else {
            return;
        };
        match notification.method.as_str() {
            EVENT_NOTIFICATION => {
                if let Some(text) = user_message_from_params(params) {
                    self.tell(LinkEvent::UserMessage(text));
                } else if let Some(items) = todos_from_params(params) {
                    self.tell(LinkEvent::Todos(items));
                } else if let Some(notice) =
                    hook_blocked_from_params(params).or_else(|| turn_notice_from_params(params))
                {
                    self.tell(LinkEvent::Notice(notice));
                } else if let Some(event) = event_from_params(params) {
                    self.tell(LinkEvent::Session(event));
                }
            }
            PERMISSION_REQUEST_NOTIFICATION => {
                if let Some(prompt) = PermissionPrompt::from_params(params) {
                    self.tell(LinkEvent::Permission(prompt));
                } else {
                    warn!("dropping a malformed permission request");
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use coda_protocol::events::HookBlockedBody;
    use coda_protocol::methods::{SessionAttention, SessionStatus};
    use serde_json::json;

    use super::*;

    const NOW: i64 = 10 * 24 * 60 * 60 * 1000;
    const MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;

    fn summary(id: &str, backend: BackendKind, updated_at: i64) -> SessionSummary {
        SessionSummary {
            id: SessionId::new(id),
            backend,
            cwd: "/work".to_owned(),
            created_at: updated_at,
            updated_at,
            status: SessionStatus::Idle,
            attention: SessionAttention::None,
            title: None,
            pull_requests: Vec::new(),
        }
    }

    #[test]
    fn the_newest_recent_session_of_the_same_backend_is_resumable() {
        // Arrange
        let sessions = vec![
            summary("1", BackendKind::Faux, NOW - 5_000),
            summary("2", BackendKind::Faux, NOW - 1_000),
        ];

        // Act
        let chosen = resumable(sessions, BackendKind::Faux, NOW);

        // Assert
        assert_eq!(chosen.map(|s| s.id), Some(SessionId::new("2")));
    }

    #[test]
    fn the_listed_first_session_wins_a_tie_on_activity_time() {
        // Arrange
        let sessions = vec![
            summary("2", BackendKind::Faux, NOW - 1_000),
            summary("1", BackendKind::Faux, NOW - 1_000),
        ];

        // Act
        let chosen = resumable(sessions, BackendKind::Faux, NOW);

        // Assert
        assert_eq!(chosen.map(|s| s.id), Some(SessionId::new("2")));
    }

    #[test]
    fn a_session_of_another_backend_is_not_resumable() {
        // Arrange
        let sessions = vec![summary("1", BackendKind::Faux, NOW - 1_000)];

        // Act
        let chosen = resumable(sessions, BackendKind::ClaudeCode, NOW);

        // Assert
        assert_eq!(chosen, None);
    }

    #[test]
    fn a_session_idle_past_the_limit_is_not_resumable_but_the_limit_itself_is() {
        // Arrange
        let at_limit = vec![summary("1", BackendKind::Faux, NOW - MAX_AGE_MS)];
        let past_limit = vec![summary("1", BackendKind::Faux, NOW - MAX_AGE_MS - 1)];

        // Act
        let kept = resumable(at_limit, BackendKind::Faux, NOW);
        let dropped = resumable(past_limit, BackendKind::Faux, NOW);

        // Assert
        assert!(kept.is_some());
        assert_eq!(dropped, None);
    }

    #[derive(Default)]
    struct FakeOpener {
        resume_fails: bool,
        calls: Vec<&'static str>,
    }

    #[expect(clippy::unused_async_trait_impl, reason = "the fake never awaits")]
    impl Opener for FakeOpener {
        async fn resume(&mut self, _id: &SessionId) -> Result<(), ClientError> {
            self.calls.push("resume");
            if self.resume_fails {
                Err(ClientError::Disconnected)
            } else {
                Ok(())
            }
        }

        async fn create(&mut self) -> Result<(), ClientError> {
            self.calls.push("create");
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_candidate_that_opens_is_resumed_without_creating() {
        // Arrange
        let mut opener = FakeOpener::default();

        // Act
        let outcome = open_session(&mut opener, Some(SessionId::new("4"))).await;

        // Assert
        assert_eq!(outcome.unwrap(), Some(SessionId::new("4")));
        assert_eq!(opener.calls, ["resume"]);
    }

    #[tokio::test]
    async fn a_candidate_that_fails_to_open_falls_back_to_a_new_session() {
        // Arrange
        let mut opener = FakeOpener {
            resume_fails: true,
            ..FakeOpener::default()
        };

        // Act
        let outcome = open_session(&mut opener, Some(SessionId::new("4"))).await;

        // Assert
        assert_eq!(outcome.unwrap(), None);
        assert_eq!(opener.calls, ["resume", "create"]);
    }

    struct FailingSubscribe;

    #[expect(clippy::unused_async_trait_impl, reason = "the fake never awaits")]
    impl Subscribe for FailingSubscribe {
        async fn subscribe(
            &self,
            _session: &SessionId,
            _since_seq: Option<u64>,
        ) -> Result<Subscription, ClientError> {
            Err(ClientError::Disconnected)
        }
    }

    #[tokio::test]
    async fn a_failed_subscribe_does_not_tell_the_ui_the_session_changed() {
        // Arrange
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let mut current = None;
        let info = SessionInfo {
            id: SessionId::new("s-new"),
            backend: BackendKind::Faux,
            model: None,
            cwd: "/work".to_owned(),
            mode: Mode::default(),
        };

        // Act
        let outcome = follow_session(&FailingSubscribe, &mut current, &events, info, None).await;

        // Assert
        assert!(outcome.is_err());
        assert!(current.is_none());
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn a_hook_blocked_notification_becomes_a_one_line_notice_safe_to_draw() {
        // Arrange
        let reason = "blocked by the session_start hook `gate`: not on\nthis network\u{1b}[31m";
        // The body and kind the daemon writes, from the type it writes them with.
        let body = json!(HookBlockedBody {
            reason: reason.to_owned()
        });
        let blocked = json!({"kind": HOOK_BLOCKED_KIND, "body": body.to_string()});
        let other = json!({"kind": "result", "body": body.to_string()});
        let no_reason = json!({"kind": HOOK_BLOCKED_KIND, "body": "{}"});

        // Act
        let notice = hook_blocked_from_params(&blocked).unwrap();

        // Assert
        assert!(notice.starts_with("The turn did not start. "), "{notice}");
        assert!(notice.contains("not on this network"), "{notice}");
        assert!(!notice.chars().any(char::is_control), "{notice:?}");
        assert_eq!(hook_blocked_from_params(&other), None);
        assert_eq!(hook_blocked_from_params(&no_reason), None);
    }

    #[test]
    fn a_guard_continue_and_a_guard_limit_become_one_line_notices() {
        // Arrange
        let continued = json!({
            "kind": GUARD_CONTINUE_KIND,
            "body": json!(GuardContinueBody {
                text: "run the\ntests\u{1b}[31m".to_owned(),
                attempt: 1
            })
            .to_string()
        });
        let limit = json!({
            "kind": GUARD_LIMIT_KIND,
            "body": json!(GuardLimitBody {
                text: "still failing".to_owned(),
                attempts: 2
            })
            .to_string()
        });
        let other = json!({"kind": "result", "body": "{}"});

        // Act
        let first = turn_notice_from_params(&continued).unwrap();
        let second = turn_notice_from_params(&limit).unwrap();

        // Assert
        assert!(first.contains("back to work (1): run the tests"), "{first}");
        assert!(!first.chars().any(char::is_control), "{first:?}");
        assert!(second.contains("after 2 tries"), "{second}");
        assert!(second.contains("still failing"), "{second}");
        assert_eq!(turn_notice_from_params(&other), None);
    }

    #[test]
    fn a_recovered_call_becomes_a_notice_for_each_way_it_was_recovered() {
        // Arrange
        let notification = |how: &str| {
            json!({
                "kind": CALL_RECOVERED_KIND,
                "body": json!(CallRecoveredBody {
                    call_id: "c1".to_owned(),
                    tool: "read".to_owned(),
                    how: how.to_owned()
                })
                .to_string()
            })
        };

        // Act
        let repaired = turn_notice_from_params(&notification("repaired")).unwrap();
        let text = turn_notice_from_params(&notification("from_text")).unwrap();

        // Assert
        assert_eq!(repaired, "Repaired the arguments of a call to read.");
        assert_eq!(text, "Read a call to read from the model's reply text.");
    }

    #[test]
    fn a_model_fallback_becomes_a_notice_naming_both_aliases_and_the_reason() {
        // Arrange
        let notification = json!({
            "kind": MODEL_FALLBACK_KIND,
            "body": json!(ModelFallbackBody {
                from: "fast".to_owned(),
                to: "steady".to_owned(),
                reason: "HTTP 429\nslow down".to_owned()
            })
            .to_string()
        });

        // Act
        let notice = turn_notice_from_params(&notification).unwrap();

        // Assert
        assert_eq!(notice, "Switched from fast to steady: HTTP 429 slow down");
    }

    #[test]
    fn a_todo_update_becomes_the_whole_list_and_other_kinds_do_not() {
        // Arrange
        let items = vec![TodoItem {
            id: 1,
            text: "plan".to_owned(),
            status: coda_protocol::events::TodoStatus::Pending,
        }];
        let update = json!({
            "kind": TODO_UPDATED_KIND,
            "body": json!(TodoUpdatedBody { items: items.clone() }).to_string()
        });
        let other = json!({"kind": "result", "body": "{}"});

        // Act
        let (read, none) = (todos_from_params(&update), todos_from_params(&other));

        // Assert
        assert_eq!(read, Some(items));
        assert_eq!(none, None);
    }

    #[test]
    fn a_stored_event_notification_becomes_an_event() {
        // Arrange
        let body = json!({"type":"stream_delta","session_id":"s-1","turn_id":"t-1","text":"hi"});
        let params =
            json!({"session_id":"s-1","seq":3,"kind":"stream_delta","body":body.to_string()});

        // Act
        let event = event_from_params(&params);

        // Assert
        assert_eq!(
            event,
            Some(Event::StreamDelta {
                session_id: SessionId::new("s-1"),
                turn_id: coda_protocol::types::TurnId::new("t-1"),
                text: "hi".to_owned(),
            })
        );
    }
}
