// SPDX-License-Identifier: Apache-2.0

//! The turn loop: stream a model reply, run its tool calls behind the
//! permission gate, feed the results back, and stop for a named reason.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use coda_config::config::{DEFAULT_MAX_GUARD_CONTINUES, DEFAULT_MAX_PARALLEL_TOOLS};
use coda_config::hooks::HookEvent;
use coda_config::loop_guard::LoopGuardConfig;
use coda_protocol::events::{CALL_FROM_TEXT, CALL_REPAIRED, TodoItem};
use coda_protocol::types::{OriginalId, PermissionDecision, SessionId};
use coda_providers::gate::{AskAnswer, PermissionGate};
use coda_providers::model::{
    ModelEvent, ModelProvider, ModelRequest, ProviderError, ReasoningBlock, RequestMessage,
    RequestToolCall, StopReason, ToolSchema as ModelToolSchema, Usage,
};
use coda_providers::tool_request::{Tool as RequestTool, ToolRequest};
use coda_store::Store;
use coda_telemetry::attrs::{CODA_SESSION_ID, CODA_TOOL_NAME};
use coda_tools::ask as ask_tool;
use coda_tools::todo::{self as todo_tool, TodoList};
use coda_tools::{
    Tool, fetch as fetch_tool, git as git_tool, recall as recall_tool, skill as skill_tool,
    task as task_tool, tool_server,
};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Notify, Semaphore, oneshot};
use tokio::task::{JoinError, JoinHandle};
use tracing::{Instrument, info, info_span, warn};

use crate::budget::TokenBudget;
use crate::checks::Checks;
use crate::compact::{
    self as summary, CompactError, CompactionAck, KEEP_RECENT_MESSAGES, summary_with_todos,
};
use crate::economy::{cap_ends, compact};
use crate::hooks::HookRunner;
use crate::loop_guard::{self, LoopGuard, Verdict};
use crate::prompt::{Conversation, Message, ToolCall};
use crate::repair;
use crate::steer::SteerQueue;
use crate::task::{TaskRequest, TaskRunner};

/// What the model is told about a call that got no run slot.
const NO_SLOT: &str = "not run: no slot was free to run the call";
/// What the model is told about a call that never ran because the turn stopped.
pub(crate) const SKIPPED: &str = "not run: the turn stopped before this call";
/// Arguments assumed for a call that streamed none, as no-argument tools do.
pub(crate) const EMPTY_ARGUMENTS: &str = "{}";
/// Stored for a send that ended before the model replied, so roles keep alternating.
pub(crate) const NO_REPLY: &str = "[no reply: the turn stopped early]";
/// What the model is told when it calls `ask` in a loop that may not ask the user.
const NO_ASK: &str = "the ask tool is not available here: sub-agents cannot ask the user";
/// What the model is told when nobody can answer a question.
const NO_ONE_TO_ASK: &str = "ask is not available here: no one is at a terminal to answer";
/// What the model is told when the user answered without picking an option.
const NOT_CHOSEN: &str = "The user did not choose an option.";
/// What the model is told when a question timed out.
const NOT_ANSWERED: &str = "The user did not answer in time.";
/// What the model is told when it calls `todo` in a loop that keeps no list.
const NO_TODOS: &str = "the todo tool is not available here: sub-agents keep no todo list";
/// What the model is told when it calls `task` in a session that cannot dispatch.
const NO_TASKS: &str = "the task tool is not available here: sub-agents cannot start sub-agents";
/// What the model is told about a call whose permission prompt was cancelled.
const PROMPT_CANCELLED: &str = "not run: the turn was cancelled while asking permission";
/// What the model is told about a call whose pre-tool hook was cancelled.
const HOOK_CANCELLED: &str = "not run: the turn was cancelled while a hook ran";
/// What the model is told about a call that ran, when the turn was cancelled
/// before a blocking post-tool hook had checked its result.
const RESULT_WITHHELD: &str =
    "ran, but the result is withheld: the turn was cancelled before a hook checked it";
/// Starts the note that tells the model it is repeating a call.
const WARNING_PREFIX: &str = "warning:";
/// Starts the id of a call that was read from a reply's text.
const TEXT_CALL_ID_PREFIX: &str = "text_call_";
/// Name of the span around one model call.
pub const PROVIDER_CALL_SPAN: &str = "coda.provider.call";
/// Name of the span around one tool call.
pub const TOOL_CALL_SPAN: &str = "coda.tool.call";
/// Longest wait for the daemon to confirm that a compaction is stored.
const STORE_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest compaction error text shown to the model.
const MAX_ERROR_CHARS: usize = 200;

/// Why a send stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopCondition {
    /// The model finished its answer.
    EndTurn,
    /// The model was called the allowed number of times and still wanted tools.
    MaxTurns,
    /// The session token budget is used up.
    BudgetExhausted,
    /// The request no longer fits the model context window.
    ContextOverflow,
    /// The user cancelled.
    Cancelled,
    /// The model declined to answer.
    Refused,
    /// The provider paused the turn.
    Paused,
    /// The model hit its output limit.
    MaxTokens,
    /// The older conversation could not be summarized to make room.
    CompactionFailed,
    /// A blocking `session_start` hook failed, so the turn did not start.
    HookBlocked,
    /// The model kept repeating the same calls after being warned.
    Stalled,
    /// An `end_turn` hook still asked for more work after the allowed number
    /// of forced continues.
    GuardLimit,
}

impl StopCondition {
    /// The stable name clients see.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTurns => "max_turns",
            Self::BudgetExhausted => "budget_exhausted",
            Self::ContextOverflow => "context_overflow",
            Self::Cancelled => "cancelled",
            Self::Refused => "refused",
            Self::Paused => "paused",
            Self::MaxTokens => "max_tokens",
            Self::CompactionFailed => "compaction_failed",
            Self::HookBlocked => "hook_blocked",
            Self::Stalled => "stalled",
            Self::GuardLimit => "guard_limit",
        }
    }
}

/// What a client can show while a send runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEvent {
    /// A piece of answer text.
    Text(String),
    /// A message the user steered into the send was added to the conversation
    /// at a step boundary.
    Steered(String),
    /// A tool call finished, failed or was denied.
    ToolFinished {
        /// The tool that was called.
        tool: String,
        /// The call this answers.
        call_id: String,
        /// What the model was told.
        text: String,
        /// True when the model got an error back.
        is_error: bool,
    },
    /// The model replied; this is the assistant message added to the history.
    Assistant {
        /// The answer text.
        text: String,
        /// The calls it made.
        tool_calls: Vec<ToolCall>,
        /// The reasoning that came with the reply, kept as the model gave it.
        /// It is not part of `text`.
        reasoning: Vec<ReasoningBlock>,
    },
    /// A model call finished and used these tokens.
    Usage(Usage),
    /// The context window is full and compaction could not make room.
    ContextOverflow,
    /// The `session_start` hooks passed, so a rebuilt loop for this session is
    /// told it is resumed. Sent only where such a hook is set.
    SessionStarted,
    /// A blocking `session_start` hook failed, so the turn did not start. The
    /// reason is for the user, not the model, so it is not answer text.
    HookBlocked {
        /// Which hook failed and why.
        reason: String,
    },
    /// The older messages were summarized. The loop waits for `ack` before it
    /// retries, so the event can be stored first.
    Compaction {
        /// The summary text, which belongs in the session's originals.
        summary: String,
        /// How many of the oldest messages it replaced.
        replaced: usize,
        /// How many recent messages were kept.
        kept: usize,
        /// Answered once the event is stored.
        ack: CompactionAck,
    },
    /// An `end_turn` hook sent the model back to work: the instruction was
    /// added to the conversation as a user message and the loop goes on.
    GuardContinued {
        /// What the hook said, and the model was told.
        instruction: String,
        /// Which forced continue this is in the send, from 1.
        attempt: u32,
    },
    /// An `end_turn` hook still asked for more work after the allowed number of
    /// forced continues, so the turn ended.
    GuardStopped {
        /// The last thing the hook said.
        instruction: String,
        /// How many continues were forced.
        attempts: u32,
    },
    /// A tool call was not what the model sent: its arguments were repaired, or
    /// the call was read from the text of the reply. The call then goes on as
    /// any other.
    CallRecovered {
        /// The call, by the id it has in the conversation.
        call_id: String,
        /// The tool it calls.
        tool: String,
        /// What was done.
        how: Recovery,
    },
    /// How full the model's context was at a call, sent just before that call's
    /// [`TurnEvent::Usage`] and only when the model's window is known.
    Context {
        /// Tokens the call held in its context.
        used_tokens: u64,
        /// The most the model's context can hold.
        window_tokens: u32,
    },
    /// A marker, not an event. Whoever reads the channel answers it once every
    /// event sent before it is stored, so the sender can write after them.
    Fence(FenceAck),
    /// The model's todo list changed. It carries the whole list.
    TodoUpdated {
        /// The list after the change.
        items: Vec<TodoItem>,
    },
    /// The model failed before it said anything and the send moved to the next
    /// alias in its fallback chain. The same request is sent again, on the new model.
    ModelFallback {
        /// The alias that failed.
        from: String,
        /// The alias the send moved to.
        to: String,
        /// Why the first failed, in the provider's words.
        reason: String,
    },
    /// An event of a sub-agent's run, passed up the session's own channel so it
    /// is stored in order with the session's events: after the call that started
    /// the sub-agent and before that call's result.
    Child {
        /// The sub-agent that produced it.
        agent: String,
        /// What happened in its run.
        event: Box<TurnEvent>,
    },
}

/// Answers a [`TurnEvent::Fence`] once the events before it are stored.
#[derive(Debug, Clone)]
pub struct FenceAck(Arc<Mutex<Option<oneshot::Sender<()>>>>);

impl PartialEq for FenceAck {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FenceAck {}

impl FenceAck {
    /// A fence and the receiver that resolves when it is answered.
    #[must_use]
    pub fn channel() -> (Self, oneshot::Receiver<()>) {
        let (sender, receiver) = oneshot::channel();
        (Self(Arc::new(Mutex::new(Some(sender)))), receiver)
    }

    /// Says the earlier events are stored. Only the first answer counts.
    pub fn confirm(&self) {
        let sender = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(sender) = sender {
            // The asker may have stopped waiting.
            let _ = sender.send(());
        }
    }
}

/// How a tool call that the model did not make cleanly was recovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// Its arguments were almost valid JSON and were repaired.
    Repaired,
    /// It was read from the text of a reply that made no structured call.
    FromText,
}

impl Recovery {
    /// The stable name stored and shown.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Repaired => CALL_REPAIRED,
            Self::FromText => CALL_FROM_TEXT,
        }
    }
}

/// Why a send failed outright.
#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    /// The provider failed in a way the loop cannot recover from.
    #[error("the model provider failed: {0}")]
    Provider(#[from] ProviderError),
    /// The response stream ended without a stop event.
    #[error("the model response ended without a stop reason")]
    StreamEnded,
}

/// Shared cancel signal for one session.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    wake: Arc<Notify>,
}

impl CancelToken {
    /// Asks the running send to stop. Cancelling twice is harmless.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// Clears a cancel; call it before a send starts, never while one runs.
    pub fn reset(&self) {
        self.flag.store(false, Ordering::SeqCst);
    }

    /// Whether a cancel was requested and not reset since. Public only so the
    /// daemon's tests can observe a token; the turn loop checks it itself.
    #[doc(hidden)]
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.flag)
    }

    pub(crate) async fn cancelled(&self) {
        while !self.is_cancelled() {
            self.wake.notified().await;
        }
    }
}

/// The tools a session may call, by name.
#[derive(Default)]
pub struct ToolSet {
    tools: HashMap<&'static str, Arc<dyn Tool>>,
}

impl ToolSet {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The names of the tools, sorted.
    #[must_use]
    pub fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.tools.keys().copied().collect();
        names.sort_unstable();
        names
    }

    /// Adds `tool` under its own name.
    #[must_use]
    pub fn with(mut self, tool: Arc<dyn Tool>) -> Self {
        self.tools.insert(tool.name(), tool);
        self
    }

    /// Drops every tool whose name is not in `allowed`.
    #[must_use]
    pub fn only(mut self, allowed: &[String]) -> Self {
        self.tools
            .retain(|name, _| allowed.iter().any(|allowed| allowed == name));
        self
    }
}

/// Limits and identity of one session's loop.
#[derive(Debug, Clone)]
pub struct TurnConfig {
    /// The session the loop serves.
    pub session: SessionId,
    /// Working directory tools run in.
    pub cwd: PathBuf,
    /// Most model calls one send may make.
    pub max_turns: u32,
    /// Token limit for the whole session.
    pub token_limit: u64,
    /// Tool output above this many bytes is compacted.
    pub compact_threshold_bytes: usize,
}

/// A model the loop moves to when the one before it in the chain fails.
pub struct Fallback<P> {
    /// The `[models]` alias, for events and the TUI.
    pub alias: String,
    /// Serves the model.
    pub provider: P,
    /// The model's context window, when it is known.
    pub context_window: Option<u32>,
}

/// The models of one loop: the primary and the aliases that follow it.
struct Chain<P> {
    primary_alias: String,
    primary_window: Option<u32>,
    fallbacks: Vec<Fallback<P>>,
    /// 0 is the primary; `n` is `fallbacks[n - 1]`.
    active: usize,
}

/// One session's loop state.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches of one loop's state"
)]
pub struct TurnLoop<P, G> {
    provider: P,
    gate: G,
    tools: ToolSet,
    store: Arc<Mutex<Store>>,
    config: TurnConfig,
    budget: TokenBudget,
    conversation: Conversation,
    events: UnboundedSender<TurnEvent>,
    cancel: CancelToken,
    context_window: Option<u32>,
    /// Runs the sub-agents the `task` tool names; `None` where `task` is not offered.
    tasks: Option<Arc<dyn TaskRunner>>,
    /// Whether this send already tried to compact ahead of a request.
    compacted_ahead: bool,
    hooks: HookRunner,
    checks: Checks,
    /// Whether the `session_start` hooks passed for this loop.
    session_started: bool,
    /// Whether a `session_start` hook already passed for this session, in an
    /// earlier loop. Not whether the conversation has messages: a first send
    /// that a hook blocked leaves some, and the retry is still a first start.
    resumed: bool,
    guard: LoopGuard,
    /// Most continues an `end_turn` hook may force in one send.
    max_guard_continues: u32,
    /// Most read-only calls from one reply that run at the same time.
    max_parallel_tools: usize,
    /// Whether a reply that is one JSON object fitting one tool is a call.
    text_tool_calls: bool,
    chain: Option<Chain<P>>,
    /// The model's todo list; `None` where `todo` is not offered.
    todos: Option<Mutex<TodoList>>,
    /// Whether the model may put a question to the user with `ask`.
    asks: bool,
    /// Messages steered into the running send, added at its next step boundary.
    steer: SteerQueue,
}

/// How a compaction attempt ended.
enum Compacted {
    Done,
    /// Too little history to summarize.
    Nothing,
    Cancelled,
    Failed,
}

impl<P: ModelProvider, G: PermissionGate> TurnLoop<P, G> {
    /// Builds the loop; events go to `events`.
    #[must_use]
    pub fn new(
        provider: P,
        gate: G,
        tools: ToolSet,
        store: Arc<Mutex<Store>>,
        conversation: Conversation,
        config: TurnConfig,
        events: UnboundedSender<TurnEvent>,
    ) -> Self {
        let budget = TokenBudget::new(config.token_limit);
        Self {
            provider,
            gate,
            tools,
            store,
            config,
            budget,
            conversation,
            events,
            cancel: CancelToken::default(),
            context_window: None,
            tasks: None,
            compacted_ahead: false,
            hooks: HookRunner::default(),
            checks: Checks::default(),
            session_started: false,
            resumed: false,
            guard: LoopGuard::new(LoopGuardConfig::default()),
            max_guard_continues: DEFAULT_MAX_GUARD_CONTINUES,
            max_parallel_tools: DEFAULT_MAX_PARALLEL_TOOLS as usize,
            text_tool_calls: false,
            chain: None,
            todos: None,
            asks: false,
            steer: SteerQueue::default(),
        }
    }

    /// The queue a client steers messages into while a send runs. A message the
    /// send never reached stays in it, for the caller to take.
    #[must_use]
    pub fn steer_queue(&self) -> SteerQueue {
        self.steer.clone()
    }

    /// Lets the model put a question to the user with the `ask` tool. Left off
    /// for a sub-agent, which has no way to reach the user.
    #[must_use]
    pub fn with_ask(mut self) -> Self {
        self.asks = true;
        self
    }

    /// Runs an `ask` call: the question goes to the gate, which carries it to
    /// the user the way a permission prompt goes, with the same timeout.
    async fn run_ask(&self, call: &ToolCall) -> ToolOutcome {
        if !self.asks {
            return ToolOutcome::error(NO_ASK.to_owned());
        }
        let args = match parse_arguments(call).and_then(|input| {
            ask_tool::parse(&input).map_err(|error| ToolOutcome::error(error.to_string()))
        }) {
            Ok(args) => args,
            Err(refusal) => return refusal,
        };
        let answer = tokio::select! {
            answer = self.gate.ask(&args.question, &args.options) => answer,
            () = self.cancel.cancelled() => {
                info!("question cancelled");
                return ToolOutcome::error(PROMPT_CANCELLED.to_owned());
            }
        };
        let note = |text: String| ToolOutcome {
            text,
            is_error: false,
            usage: None,
            original: None,
            raw_digest: None,
        };
        match answer {
            AskAnswer::Chose(index) => match args.options.get(index) {
                Some(option) => note(format!("The user chose option {}: {option}", index + 1)),
                None => note(NOT_CHOSEN.to_owned()),
            },
            AskAnswer::Declined => note(NOT_CHOSEN.to_owned()),
            AskAnswer::TimedOut => note(NOT_ANSWERED.to_owned()),
            AskAnswer::NoTerminal | AskAnswer::Unavailable => {
                ToolOutcome::error(NO_ONE_TO_ASK.to_owned())
            }
        }
    }

    /// Lets the model keep a todo list with the `todo` tool, starting from
    /// `items`, the list a stored session had. Left off for a sub-agent.
    #[must_use]
    pub fn with_todos(mut self, items: Vec<TodoItem>) -> Self {
        self.todos = Some(Mutex::new(TodoList::from_items(items)));
        self
    }

    /// The todo list as it stands; empty where the tool is not offered.
    fn todo_items(&self) -> Vec<TodoItem> {
        self.todos.as_ref().map_or_else(Vec::new, |list| {
            list.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .items()
                .to_vec()
        })
    }

    /// Runs a `todo` call. It asks no permission: the list lives in the session.
    fn run_todo(&self, call: &ToolCall) -> ToolOutcome {
        let Some(todos) = &self.todos else {
            return ToolOutcome::error(NO_TODOS.to_owned());
        };
        let op = match parse_arguments(call).and_then(|input| {
            todo_tool::parse(&input).map_err(|error| ToolOutcome::error(error.to_string()))
        }) {
            Ok(op) => op,
            Err(refusal) => return refusal,
        };
        let mut list = todos.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = list.apply(op) {
            return ToolOutcome::error(error.to_string());
        }
        self.emit(TurnEvent::TodoUpdated {
            items: list.items().to_vec(),
        });
        ToolOutcome {
            text: list.render(),
            is_error: false,
            usage: None,
            original: None,
            raw_digest: None,
        }
    }

    /// Names the loop's own model `primary_alias` and gives the models to try, in
    /// order, when it fails with an error that another model may get past. A send
    /// moves down the chain for the rest of that send and starts again on the
    /// primary.
    #[must_use]
    pub fn with_fallbacks(
        mut self,
        primary_alias: impl Into<String>,
        fallbacks: Vec<Fallback<P>>,
    ) -> Self {
        self.chain = (!fallbacks.is_empty()).then(|| Chain {
            primary_alias: primary_alias.into(),
            primary_window: None,
            fallbacks,
            active: 0,
        });
        self
    }

    fn provider(&self) -> &P {
        match &self.chain {
            Some(chain) if chain.active > 0 => &chain.fallbacks[chain.active - 1].provider,
            _ => &self.provider,
        }
    }

    /// Goes back to the primary model for a new send.
    fn restore_primary(&mut self) {
        if let Some(chain) = &mut self.chain
            && chain.active > 0
        {
            chain.active = 0;
            self.context_window = chain.primary_window;
        }
    }

    /// Moves to the next model of the chain after `error`, and says so. Returns
    /// false when the error is not one a fallback helps with, or the chain ends.
    fn fall_back(&mut self, error: &TurnError) -> bool {
        let TurnError::Provider(error) = error else {
            return false;
        };
        let Some(chain) = &mut self.chain else {
            return false;
        };
        if !error.can_fall_back() || chain.active >= chain.fallbacks.len() {
            return false;
        }
        let from = if chain.active == 0 {
            chain.primary_window = self.context_window;
            chain.primary_alias.clone()
        } else {
            chain.fallbacks[chain.active - 1].alias.clone()
        };
        chain.active += 1;
        let next = &chain.fallbacks[chain.active - 1];
        let (to, window) = (next.alias.clone(), next.context_window);
        self.context_window = window;
        warn!(%from, %to, %error, "the model failed; moving to the next in its fallback chain");
        self.emit(TurnEvent::ModelFallback {
            from,
            to,
            reason: error.to_string(),
        });
        true
    }

    /// Lets a reply with no structured call, whose whole text is one JSON object
    /// that fits exactly one tool, count as a call to it. Off by default: only
    /// a provider known to answer this way should turn it on.
    #[must_use]
    pub fn with_text_tool_calls(mut self, on: bool) -> Self {
        self.text_tool_calls = on;
        self
    }

    /// Sets how many times an `end_turn` hook may send the model back to work
    /// in one send. With 0 the hooks are not run.
    #[must_use]
    pub fn with_max_guard_continues(mut self, max: u32) -> Self {
        self.max_guard_continues = max;
        self
    }

    /// Sets how many read-only calls from one reply may run at the same time.
    /// With 1 every call runs in turn; 0 is treated as 1.
    #[must_use]
    pub fn with_max_parallel_tools(mut self, max: usize) -> Self {
        self.max_parallel_tools = max.max(1);
        self
    }

    /// Sets when a repeating model is warned and stopped.
    #[must_use]
    pub fn with_loop_guard(mut self, config: LoopGuardConfig) -> Self {
        self.guard = LoopGuard::new(config);
        self
    }

    /// Sets the model's context window in tokens. With one, a request that
    /// nears it is compacted before it is sent; without one, only an overflow
    /// the provider reports triggers compaction.
    #[must_use]
    pub fn with_context_window(mut self, window: Option<u32>) -> Self {
        self.context_window = window;
        self
    }

    /// Lets the model call `task`, running its sub-agents with `runner`.
    #[must_use]
    pub fn with_tasks(mut self, runner: Arc<dyn TaskRunner>) -> Self {
        self.tasks = Some(runner);
        self
    }

    /// Whether the model can call `task` in this loop.
    #[must_use]
    pub fn can_dispatch(&self) -> bool {
        self.tasks.is_some()
    }

    /// Uses `cancel` as this loop's cancel signal, so cancelling it stops this
    /// loop too. A sub-agent shares its parent's signal this way.
    #[must_use]
    pub fn with_cancel_token(mut self, cancel: CancelToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Runs `hooks` at session start and around tool calls.
    #[must_use]
    pub fn with_hooks(mut self, hooks: HookRunner) -> Self {
        self.hooks = hooks;
        self
    }

    /// Runs `checks` after a reply's last change to a file they cover.
    #[must_use]
    pub fn with_checks(mut self, checks: Checks) -> Self {
        self.checks = checks;
        self
    }

    /// Tells the loop whether a `session_start` hook already passed for this
    /// session in an earlier loop, so the hook is told the session is resumed.
    #[must_use]
    pub fn with_resumed(mut self, resumed: bool) -> Self {
        self.resumed = resumed;
        self
    }

    /// The handle that cancels a running send.
    #[must_use]
    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    /// The conversation so far.
    #[must_use]
    pub fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    /// Tokens this loop's model calls have used against the session limit.
    #[must_use]
    pub fn used_tokens(&self) -> u64 {
        self.budget.used()
    }

    /// Counts `used` tokens as already spent, so a loop that replaces another
    /// for the same session does not hand it a fresh budget.
    #[must_use]
    pub fn with_used_tokens(mut self, used: u64) -> Self {
        self.budget = self.budget.with_used(used);
        self
    }

    /// Adds the user's message and runs the loop until it stops.
    ///
    /// A cancel that arrived before the send started stops it, so the caller
    /// resets the token first. Whatever way the send ends, the history is left
    /// ready for the next one.
    ///
    /// # Errors
    ///
    /// Returns [`TurnError::Provider`] for a provider failure that is not a
    /// context overflow, and [`TurnError::StreamEnded`] for a truncated stream.
    pub async fn send(&mut self, text: &str) -> Result<StopCondition, TurnError> {
        self.conversation.push(Message::User(text.to_owned()));
        self.compacted_ahead = false;
        self.restore_primary();
        self.guard.reset();
        let result = match self.start_session().await {
            Some(stop) => Ok(stop),
            None => self.run().await,
        };
        if !matches!(
            self.conversation.messages().last(),
            Some(Message::Assistant { .. })
        ) {
            self.conversation.push(Message::Assistant {
                text: NO_REPLY.to_owned(),
                tool_calls: Vec::new(),
            });
        }
        result
    }

    /// Runs the `session_start` hooks once for this loop. Returns the stop
    /// when the turn must not go on. A blocked start is tried again by the
    /// next send.
    async fn start_session(&mut self) -> Option<StopCondition> {
        if self.session_started {
            return None;
        }
        let started = tokio::select! {
            started = self.hooks.session_start(&self.config.session, &self.config.cwd, self.resumed) => started,
            () = self.cancel.cancelled() => return Some(StopCondition::Cancelled),
        };
        match started {
            Ok(()) => {
                self.session_started = true;
                // Only a hook that ran makes the session started; without one,
                // a hook added later still starts the session for the first time.
                // A resumed session is stored as started already.
                if !self.resumed && self.hooks.has(HookEvent::SessionStart) {
                    self.emit(TurnEvent::SessionStarted);
                }
                None
            }
            Err(blocked) => {
                warn!(%blocked, "a session_start hook stopped the turn");
                self.emit(TurnEvent::HookBlocked {
                    reason: blocked.to_string(),
                });
                Some(StopCondition::HookBlocked)
            }
        }
    }

    async fn run(&mut self) -> Result<StopCondition, TurnError> {
        let mut continues = 0;
        for turn in 0..self.config.max_turns {
            let last_turn = turn + 1 == self.config.max_turns;
            if self.cancel.is_cancelled() {
                return Ok(StopCondition::Cancelled);
            }
            if turn > 0 {
                self.add_steered();
            }
            if let Err(exhausted) = self.budget.admit() {
                info!(%exhausted, "model call refused");
                return Ok(StopCondition::BudgetExhausted);
            }
            let reply = match self.call_model().await? {
                Streamed::Reply(reply) => reply,
                Streamed::Overflow => {
                    self.emit(TurnEvent::ContextOverflow);
                    return Ok(StopCondition::ContextOverflow);
                }
                Streamed::CompactionFailed => return Ok(StopCondition::CompactionFailed),
                Streamed::Cancelled => return Ok(StopCondition::Cancelled),
            };
            // Calls from a reply that did not stop for tools are dropped: nothing
            // would answer them, and an unanswered call poisons every later request.
            let mut stop = reply.stop;
            let mut calls = if stop == StopReason::ToolUse {
                reply.calls
            } else {
                Vec::new()
            };
            let mut text = reply.text;
            let reasoning = reply.reasoning;
            let answer = text.clone();
            self.repair_calls(&mut calls);
            if calls.is_empty()
                && stop == StopReason::EndTurn
                && let Some(call) = self.call_from_text(&text)
            {
                calls.push(call);
                stop = StopReason::ToolUse;
                text.clear();
            }
            if text.is_empty() && calls.is_empty() {
                NO_REPLY.clone_into(&mut text);
            }
            self.emit(TurnEvent::Assistant {
                text: text.clone(),
                tool_calls: calls.clone(),
                reasoning: reasoning.clone(),
            });
            if !reasoning.is_empty() {
                self.conversation.push(Message::Reasoning(reasoning));
            }
            self.conversation.push(Message::Assistant {
                text,
                tool_calls: calls.clone(),
            });
            match stop {
                StopReason::ToolUse | StopReason::EndTurn
                    if calls.is_empty() && !last_turn && !self.steer.is_empty() =>
                {
                    // The user spoke while the model was answering, so it is not done.
                }
                StopReason::ToolUse if calls.is_empty() => {
                    if let Some(stop) = self.guard_end(&answer, &mut continues, last_turn).await {
                        return Ok(stop);
                    }
                }
                StopReason::ToolUse => {
                    if let Some(stop) = self.run_tools(calls).await {
                        return Ok(stop);
                    }
                }
                StopReason::EndTurn => {
                    if let Some(stop) = self.guard_end(&answer, &mut continues, last_turn).await {
                        return Ok(stop);
                    }
                }
                StopReason::MaxTokens => return Ok(StopCondition::MaxTokens),
                StopReason::Refusal => return Ok(StopCondition::Refused),
                StopReason::Paused => return Ok(StopCondition::Paused),
            }
        }
        Ok(StopCondition::MaxTurns)
    }

    /// Adds the messages steered in since the last step to the conversation.
    fn add_steered(&mut self) {
        for text in self.steer.take() {
            self.emit(TurnEvent::Steered(text.clone()));
            self.conversation.push(Message::User(text));
        }
    }

    /// Repairs the arguments of each call that is not valid JSON, where a
    /// strict fix makes it so, and says so.
    fn repair_calls(&self, calls: &mut [ToolCall]) {
        for call in calls {
            if call.arguments.is_empty() || serde_json::from_str::<Value>(&call.arguments).is_ok() {
                continue;
            }
            if let Some(fixed) = repair::repair_arguments(&call.arguments) {
                info!(tool = %call.name, "repaired the arguments of a tool call");
                call.arguments = fixed;
                self.emit(TurnEvent::CallRecovered {
                    call_id: call.id.clone(),
                    tool: call.name.clone(),
                    how: Recovery::Repaired,
                });
            }
        }
    }

    /// The call a reply's text makes, when the provider allows it and the text
    /// is one JSON object that fits exactly one tool.
    fn call_from_text(&self, text: &str) -> Option<ToolCall> {
        if !self.text_tool_calls {
            return None;
        }
        let found = repair::text_call(text, self.conversation.prefix().tools())?;
        info!(tool = %found.name, "read a tool call from the text of a reply");
        let mut number = self.conversation.messages().len();
        let id = loop {
            let id = format!("{TEXT_CALL_ID_PREFIX}{number}");
            if !self.call_id_in_use(&id) {
                break id;
            }
            number += 1;
        };
        let call = ToolCall {
            id,
            name: found.name,
            arguments: found.arguments,
        };
        self.emit(TurnEvent::CallRecovered {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            how: Recovery::FromText,
        });
        Some(call)
    }

    fn call_id_in_use(&self, id: &str) -> bool {
        self.conversation.messages().iter().any(|message| {
            matches!(message, Message::Assistant { tool_calls, .. }
                if tool_calls.iter().any(|call| call.id == id))
        })
    }

    /// `refusal` with the input schema of the tool `call` names, so the model
    /// can correct the call.
    fn with_schema(&self, call: &ToolCall, mut refusal: ToolOutcome) -> ToolOutcome {
        let schema =
            (self.conversation.prefix().tools().iter()).find(|tool| tool.name == call.name);
        if let Some(schema) = schema {
            refusal.text = format!(
                "{}. The input schema of {} is {}",
                refusal.text, call.name, schema.input_schema
            );
        }
        refusal
    }

    /// Asks the `end_turn` hooks whether the turn may end after a reply with
    /// no tool calls. `None` means the model was sent back to work, so the
    /// loop goes on; otherwise the turn stops with the returned condition.
    async fn guard_end(
        &mut self,
        answer: &str,
        continues: &mut u32,
        last_turn: bool,
    ) -> Option<StopCondition> {
        if self.max_guard_continues == 0 || !self.hooks.has(HookEvent::EndTurn) {
            return Some(StopCondition::EndTurn);
        }
        let asked = tokio::select! {
            asked = self.hooks.end_turn(&self.config.session, &self.config.cwd, answer, *continues) => asked,
            () = self.cancel.cancelled() => return Some(StopCondition::Cancelled),
        };
        let Some(instruction) = asked else {
            return Some(StopCondition::EndTurn);
        };
        if *continues >= self.max_guard_continues {
            warn!(
                attempts = *continues,
                "an end_turn hook still asked for more work"
            );
            self.emit(TurnEvent::GuardStopped {
                instruction,
                attempts: *continues,
            });
            return Some(StopCondition::GuardLimit);
        }
        if last_turn {
            return Some(StopCondition::MaxTurns);
        }
        *continues += 1;
        info!(
            attempt = *continues,
            "an end_turn hook sent the model back to work"
        );
        self.emit(TurnEvent::GuardContinued {
            instruction: instruction.clone(),
            attempt: *continues,
        });
        self.conversation.push(Message::User(instruction));
        None
    }

    /// One model call. A request near the window is compacted first, and an
    /// overflow compacts once and retries once.
    async fn call_model(&mut self) -> Result<Streamed, TurnError> {
        let mut compacted = false;
        if self.should_compact_ahead() {
            self.compacted_ahead = true;
            match self.compact().await {
                Compacted::Done => compacted = true,
                Compacted::Cancelled => return Ok(Streamed::Cancelled),
                // The request may still fit; an overflow gets one more try.
                Compacted::Nothing | Compacted::Failed => {}
            }
        }
        loop {
            let attempt = self.stream_once().await;
            let streamed = match attempt.streamed {
                Ok(streamed) => streamed,
                // Once a reply has begun, a switch would lose what the user saw.
                Err(error) if !attempt.output_seen && self.fall_back(&error) => continue,
                Err(error) => return Err(error),
            };
            if compacted || !matches!(streamed, Streamed::Overflow) {
                return Ok(streamed);
            }
            match self.compact().await {
                Compacted::Done => compacted = true,
                Compacted::Nothing => return Ok(Streamed::Overflow),
                Compacted::Cancelled => return Ok(Streamed::Cancelled),
                Compacted::Failed => return Ok(Streamed::CompactionFailed),
            }
        }
    }

    async fn stream_once(&mut self) -> Attempt {
        let call = info_span!(
            PROVIDER_CALL_SPAN,
            { CODA_SESSION_ID } = %self.config.session,
        );
        let mut draft = Draft::default();
        let streamed = self.stream_reply(&mut draft).instrument(call).await;
        // Tokens were spent even when the stream failed or was cancelled.
        if let Some(usage) = draft.usage {
            self.budget.record(usage);
            if let Some(window_tokens) = self.context_window {
                self.emit(TurnEvent::Context {
                    used_tokens: usage.input_tokens,
                    window_tokens,
                });
            }
            self.emit(TurnEvent::Usage(usage));
        }
        Attempt {
            streamed,
            output_seen: draft.output_seen,
        }
    }

    /// Compacting ahead is tried once per send, and only when there is
    /// something new to summarize.
    fn should_compact_ahead(&self) -> bool {
        !self.compacted_ahead
            && self.context_window.is_some_and(|window| {
                summary::request_bytes(&self.conversation) >= summary::proactive_limit_bytes(window)
            })
            && summary::worth_compacting(self.conversation.messages())
    }

    /// Replaces the older messages with a summary the daemon has stored.
    async fn compact(&mut self) -> Compacted {
        let messages = self.conversation.messages();
        let Some(split) = summary::split_point(messages, KEEP_RECENT_MESSAGES) else {
            return Compacted::Nothing;
        };
        let (replaced, kept) = (split, messages.len() - split);
        let transcript = summary::render(&messages[..split]);
        let chunk = summary::chunk_bytes(self.context_window);
        let made = summary::summarize(self.provider(), &self.cancel, &transcript, chunk).await;
        let made = match made {
            Ok(made) => made,
            Err(CompactError::Cancelled) => return Compacted::Cancelled,
            Err(error) => {
                warn!(%error, "the conversation could not be summarized");
                return Compacted::Failed;
            }
        };
        for usage in made.usage {
            self.budget.record(usage);
            self.emit(TurnEvent::Usage(usage));
        }
        match self.store_compaction(&made.text, replaced, kept).await {
            Some(true) => {}
            Some(false) => {
                warn!("the compaction could not be stored; the history is unchanged");
                return Compacted::Failed;
            }
            None => return Compacted::Cancelled,
        }
        let carried = summary_with_todos(&made.text, &self.todo_items());
        self.conversation
            .replace_prefix(replaced, Message::User(carried));
        info!(
            replaced,
            kept,
            summary_chars = made.text.chars().count(),
            "conversation compacted"
        );
        Compacted::Done
    }

    /// Hands the compaction to whoever stores events and waits for the answer:
    /// `Some(stored)`, where a late answer counts as not stored, or `None`
    /// when the user cancels first.
    async fn store_compaction(&self, text: &str, replaced: usize, kept: usize) -> Option<bool> {
        let (ack, stored) = CompactionAck::channel();
        let event = TurnEvent::Compaction {
            summary: text.to_owned(),
            replaced,
            kept,
            ack,
        };
        if self.events.send(event).is_err() {
            // Nobody is watching, so nothing is stored that could disagree.
            return Some(true);
        }
        tokio::select! {
            answer = tokio::time::timeout(STORE_TIMEOUT, stored) => {
                Some(matches!(answer, Ok(Ok(true))))
            }
            () = self.cancel.cancelled() => None,
        }
    }

    fn emit(&self, event: TurnEvent) {
        // A closed receiver means nobody is watching; the loop carries on.
        let _ = self.events.send(event);
    }

    fn request(&self) -> ModelRequest {
        let prefix = self.conversation.prefix();
        ModelRequest {
            system: prefix.system().to_owned(),
            tools: prefix
                .tools()
                .iter()
                .map(|tool| ModelToolSchema {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    input_schema: tool.input_schema.clone(),
                })
                .collect(),
            messages: self
                .conversation
                .context()
                .map(|context| RequestMessage::User(context.to_owned()))
                .into_iter()
                .chain(self.conversation.messages().iter().map(request_message))
                .collect(),
        }
    }

    /// Streams one model reply, giving up as soon as the user cancels.
    async fn stream_reply(&self, draft: &mut Draft) -> Result<Streamed, TurnError> {
        let opened = tokio::select! {
            opened = self.provider().stream(self.request()) => opened,
            () = self.cancel.cancelled() => return Ok(Streamed::Cancelled),
        };
        let mut stream = match opened {
            Ok(stream) => stream,
            Err(ProviderError::ContextWindowExceeded) => return Ok(Streamed::Overflow),
            Err(error) => return Err(error.into()),
        };
        let stop = loop {
            let item = tokio::select! {
                item = stream.next() => item,
                () = self.cancel.cancelled() => return Ok(Streamed::Cancelled),
            };
            match item {
                None => return Err(TurnError::StreamEnded),
                Some(Err(ProviderError::ContextWindowExceeded)) => return Ok(Streamed::Overflow),
                Some(Err(error)) => return Err(error.into()),
                Some(Ok(event)) => {
                    if let Some(stop) = self.apply(draft, event) {
                        break stop;
                    }
                }
            }
        };
        Ok(Streamed::Reply(Reply {
            text: std::mem::take(&mut draft.text),
            reasoning: std::mem::take(&mut draft.reasoning),
            calls: std::mem::take(&mut draft.calls),
            stop,
        }))
    }

    /// Folds one stream event into `reply`; returns the stop reason when the
    /// event ends the stream.
    fn apply(&self, reply: &mut Draft, event: ModelEvent) -> Option<StopReason> {
        match event {
            ModelEvent::TextDelta { text } => {
                reply.output_seen = true;
                reply.text.push_str(&text);
                self.emit(TurnEvent::Text(text));
            }
            ModelEvent::ToolCallStart { call_id, name } => {
                reply.output_seen = true;
                reply.calls.push(ToolCall {
                    id: call_id,
                    name,
                    arguments: String::new(),
                });
            }
            ModelEvent::ToolCallArgumentsDelta { call_id, fragment } => {
                if let Some(call) = reply.calls.iter_mut().find(|call| call.id == call_id) {
                    call.arguments.push_str(&fragment);
                }
            }
            ModelEvent::Reasoning { block } => {
                reply.output_seen = true;
                reply.reasoning.push(block);
            }
            ModelEvent::Usage(usage) => reply.usage = Some(usage),
            ModelEvent::Stop { reason } => return Some(reason),
        }
        None
    }

    /// Runs the calls in order and records each result. Stops early, still
    /// answering every remaining call, when the user cancels or the budget runs out.
    async fn run_tools(&mut self, calls: Vec<ToolCall>) -> Option<StopCondition> {
        let mut stop = None;
        let last_change = calls.iter().rposition(|call| Checks::follows(&call.name));
        let mut changed: Vec<PathBuf> = Vec::new();
        let mut ready: HashMap<usize, ToolOutcome> = HashMap::new();
        for (index, call) in calls.iter().enumerate() {
            if stop.is_none() && !ready.contains_key(&index) {
                let end = self.read_only_run_end(&calls, index);
                if end - index > 1 && self.max_parallel_tools > 1 {
                    let outcomes = self.run_read_only_group(&calls[index..end]).await;
                    ready.extend((index..end).zip(outcomes));
                }
            }
            let mut outcome = if stop.is_some() {
                // A call of the group that already ran keeps its real result.
                ready
                    .remove(&index)
                    .unwrap_or_else(|| ToolOutcome::error(SKIPPED.to_owned()))
            } else {
                let outcome = match ready.remove(&index) {
                    Some(outcome) => outcome,
                    None => self.run_tool(call).await,
                };
                self.judge_repeats(call, outcome, &mut stop)
            };
            if stop.is_none() && !self.checks.is_empty() && Checks::follows(&call.name) {
                if !outcome.is_error {
                    changed.extend(self.changed_paths(call));
                }
                // One check per reply, after the last change in it, so the
                // model hears about the files as they stand together.
                if last_change == Some(index) {
                    self.add_check(&changed, &mut outcome).await;
                }
            }
            if let Some(usage) = outcome.usage {
                self.budget.record(usage);
                self.emit(TurnEvent::Usage(usage));
            }
            self.emit(TurnEvent::ToolFinished {
                tool: call.name.clone(),
                call_id: call.id.clone(),
                text: outcome.text.clone(),
                is_error: outcome.is_error,
            });
            self.conversation.push(Message::ToolResult {
                call_id: call.id.clone(),
                text: outcome.text,
                is_error: outcome.is_error,
            });
            if stop.is_none() {
                stop = self.after_tool();
            }
        }
        stop
    }

    /// Whether `call` names a tool that only reads, so it may overlap others.
    fn is_read_only(&self, call: &ToolCall) -> bool {
        self.tools
            .tools
            .get(call.name.as_str())
            .is_some_and(|tool| tool.read_only())
    }

    /// Where the run of read-only calls that starts at `start` ends.
    fn read_only_run_end(&self, calls: &[ToolCall], start: usize) -> usize {
        calls[start..]
            .iter()
            .take_while(|call| self.is_read_only(call))
            .count()
            + start
    }

    /// Runs read-only calls at the same time, at most `max_parallel_tools` at
    /// once. Permission prompts and `pre_tool` hooks come one call at a time in
    /// call order first, `post_tool` hooks one at a time in call order after.
    /// The outcomes are in call order.
    async fn run_read_only_group(&self, calls: &[ToolCall]) -> Vec<ToolOutcome> {
        let mut authorized = Vec::with_capacity(calls.len());
        for call in calls {
            if self.cancel.is_cancelled() {
                authorized.push(Err(ToolOutcome::error(PROMPT_CANCELLED.to_owned())));
                continue;
            }
            let span = self.tool_span(call);
            authorized.push(self.authorize(call).instrument(span).await);
        }
        let slots = Arc::new(Semaphore::new(self.max_parallel_tools));
        let mut running = Vec::with_capacity(calls.len());
        for item in authorized {
            running.push(match item {
                Err(refusal) => Running::Refused(refusal),
                Ok(_) if self.cancel.is_cancelled() => {
                    Running::Refused(ToolOutcome::error(PROMPT_CANCELLED.to_owned()))
                }
                Ok(work) => match Arc::clone(&slots).acquire_owned().await {
                    Ok(slot) => Running::Started(tokio::task::spawn_blocking(move || {
                        let outcome = work.run();
                        drop(slot);
                        outcome
                    })),
                    Err(_) => Running::Refused(ToolOutcome::error(NO_SLOT.to_owned())),
                },
            });
        }
        let mut outcomes = Vec::with_capacity(calls.len());
        for (call, item) in calls.iter().zip(running) {
            outcomes.push(match item {
                Running::Refused(refusal) => refusal,
                Running::Started(handle) => {
                    let outcome = Self::finished(call, handle.await);
                    self.after_tool_hooks(call, outcome)
                        .instrument(self.tool_span(call))
                        .await
                }
            });
        }
        outcomes
    }

    fn finished(call: &ToolCall, joined: Result<ToolOutcome, JoinError>) -> ToolOutcome {
        joined.unwrap_or_else(|error| {
            ToolOutcome::error(format!("the {} tool crashed: {error}", call.name))
        })
    }

    /// The files a call to a file-changing tool names.
    fn changed_paths(&self, call: &ToolCall) -> Vec<PathBuf> {
        let Ok(input) = parse_arguments(call) else {
            return Vec::new();
        };
        let tool = tool_request(&call.name, &input, &self.config.cwd).tool;
        target_paths(&tool, &input)
    }

    /// Runs the checks for `changed` and adds what they say to `outcome`. A
    /// cancel ends the check without a word.
    async fn add_check(&self, changed: &[PathBuf], outcome: &mut ToolOutcome) {
        if changed.is_empty() {
            return;
        }
        let said = tokio::select! {
            said = self.checks.run(&self.config.cwd, changed) => said,
            () = self.cancel.cancelled() => None,
        };
        if let Some(said) = said {
            outcome.text.push('\n');
            outcome.text.push_str(&said);
        }
    }

    /// Feeds a finished call to the loop guard. A warning is added to the
    /// result the model reads; a repeat after it sets `stop`.
    fn judge_repeats(
        &mut self,
        call: &ToolCall,
        mut outcome: ToolOutcome,
        stop: &mut Option<StopCondition>,
    ) -> ToolOutcome {
        let result = outcome
            .raw_digest
            .unwrap_or_else(|| loop_guard::digest(&outcome.text));
        match self
            .guard
            .record(&call.name, &call.arguments, result, outcome.is_error)
        {
            Verdict::Fine => {}
            Verdict::Warn(repeat) => {
                warn!(tool = %call.name, times = repeat.times, "the model is repeating a call");
                outcome.text = format!(
                    "{}\n{WARNING_PREFIX} {}. Try something different or finish.",
                    outcome.text,
                    repeat.describe()
                );
            }
            Verdict::Stop(repeat) => {
                warn!(tool = %call.name, times = repeat.times, "the model kept repeating a call after a warning");
                *stop = Some(self.after_tool().unwrap_or(StopCondition::Stalled));
            }
        }
        outcome
    }

    fn after_tool(&self) -> Option<StopCondition> {
        if self.cancel.is_cancelled() {
            Some(StopCondition::Cancelled)
        } else if self.budget.is_exhausted() {
            Some(StopCondition::BudgetExhausted)
        } else {
            None
        }
    }

    fn tool_span(&self, call: &ToolCall) -> tracing::Span {
        info_span!(
            TOOL_CALL_SPAN,
            { CODA_SESSION_ID } = %self.config.session,
            { CODA_TOOL_NAME } = call.name.as_str(),
        )
    }

    async fn run_tool(&self, call: &ToolCall) -> ToolOutcome {
        self.run_tool_inner(call)
            .instrument(self.tool_span(call))
            .await
    }

    /// Runs the sub-agent a `task` call names. Dispatching asks no permission:
    /// each call the sub-agent makes is decided by the session's broker.
    async fn run_task(&self, call: &ToolCall) -> ToolOutcome {
        let Some(runner) = &self.tasks else {
            return ToolOutcome::error(NO_TASKS.to_owned());
        };
        let args = match parse_arguments(call).and_then(|input| {
            task_tool::parse(&input).map_err(|error| ToolOutcome::error(error.to_string()))
        }) {
            Ok(args) => args,
            Err(refusal) => return refusal,
        };
        let done = runner
            .run(TaskRequest {
                agent: args.agent,
                prompt: args.prompt,
                budget: self.budget.remaining(),
                max_turns: self.config.max_turns,
                cancel: self.cancel.clone(),
            })
            .await;
        ToolOutcome {
            text: done.text,
            is_error: done.is_error,
            // A child that never ran spent nothing, and an empty usage event is noise.
            usage: Some(done.usage)
                .filter(|used| used.input_tokens != 0 || used.output_tokens != 0),
            original: None,
            raw_digest: None,
        }
    }

    async fn run_tool_inner(&self, call: &ToolCall) -> ToolOutcome {
        if call.name == task_tool::NAME {
            return self.run_task(call).await;
        }
        if call.name == todo_tool::NAME {
            return self.run_todo(call);
        }
        if call.name == ask_tool::NAME {
            return self.run_ask(call).await;
        }
        let work = match self.authorize(call).await {
            Ok(work) => work,
            Err(refusal) => return refusal,
        };
        let outcome = Self::finished(call, tokio::task::spawn_blocking(move || work.run()).await);
        self.after_tool_hooks(call, outcome).await
    }

    /// Checks the arguments, asks permission and runs the `pre_tool` hooks. The
    /// work to run when the call may go ahead, or the result to give the model
    /// when it may not.
    async fn authorize(&self, call: &ToolCall) -> Result<ToolWork, ToolOutcome> {
        let Some(tool) = self.tools.tools.get(call.name.as_str()) else {
            return Err(ToolOutcome::error(format!("unknown tool {}", call.name)));
        };
        let input = match parse_arguments(call) {
            Ok(input) => input,
            Err(refusal) => return Err(self.with_schema(call, refusal)),
        };
        let request = tool_request(&call.name, &input, &self.config.cwd);
        let decision = tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                info!(tool = %call.name, "permission prompt cancelled");
                return Err(ToolOutcome::error(PROMPT_CANCELLED.to_owned()));
            }
            decision = self.gate.request(&request) => decision,
        };
        if decision == PermissionDecision::Deny {
            info!(tool = %call.name, "tool call denied");
            return Err(ToolOutcome::error(format!(
                "permission to run {} was denied",
                call.name
            )));
        }
        // After the permission answer, so a hook only sees calls that would run.
        let hooked = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(ToolOutcome::error(HOOK_CANCELLED.to_owned())),
            hooked = self.hooks.pre_tool(&self.config.session, &self.config.cwd, &call.name, &input) => hooked,
        };
        if let Err(blocked) = hooked {
            info!(tool = %call.name, %blocked, "tool call blocked by a hook");
            return Err(ToolOutcome::error(blocked.to_string()));
        }
        Ok(ToolWork {
            tool: Arc::clone(tool),
            input,
            cancel: self.cancel.flag(),
            store: Arc::clone(&self.store),
            session: self.config.session.clone(),
            threshold: self.config.compact_threshold_bytes,
        })
    }

    /// Runs the `post_tool` hooks. A blocking one that fails keeps the result
    /// from the model and gives it the hook's reason as an error instead.
    async fn after_tool_hooks(&self, call: &ToolCall, outcome: ToolOutcome) -> ToolOutcome {
        let hooked = tokio::select! {
            hooked = self.hooks.post_tool(
                &self.config.session,
                &self.config.cwd,
                &call.name,
                outcome.is_error,
                &outcome.text,
            ) => hooked,
            // The tool already ran. A guard that never saw the result must not
            // let it through; with none, the result stands.
            () = self.cancel.cancelled() => {
                if self.hooks.has_blocking(HookEvent::PostTool) {
                    self.forget(outcome.original.as_ref()).await;
                    return ToolOutcome::error(RESULT_WITHHELD.to_owned());
                }
                return outcome;
            }
        };
        match hooked {
            Ok(()) => outcome,
            Err(blocked) => {
                info!(tool = %call.name, %blocked, "tool result blocked by a hook");
                self.forget(outcome.original.as_ref()).await;
                ToolOutcome::error(blocked.to_string())
            }
        }
    }

    /// Deletes the original behind a result no guard let through, so `retrieve`
    /// cannot hand the model what the hook withheld. The delete runs off the
    /// async threads, where waiting for the store lock is allowed.
    async fn forget(&self, original: Option<&OriginalId>) {
        let Some(id) = original.cloned() else {
            return;
        };
        let (store, session) = (Arc::clone(&self.store), self.config.session.clone());
        let deleted = tokio::task::spawn_blocking(move || {
            // SQLite rolls an interrupted transaction back, so a poisoned guard is safe to reuse.
            let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
            store.delete_original(&session, &id)
        })
        .await;
        match deleted {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                warn!(%error, "the original of a withheld result could not be deleted");
            }
            Err(error) => warn!(%error, "the delete of a withheld result's original crashed"),
        }
    }
}

/// What one model call produced, before its stop reason arrived.
#[derive(Default)]
struct Draft {
    text: String,
    reasoning: Vec<ReasoningBlock>,
    calls: Vec<ToolCall>,
    usage: Option<Usage>,
    /// Whether the model has said anything: text, reasoning or a call.
    output_seen: bool,
}

/// How one request to the model ended.
struct Attempt {
    streamed: Result<Streamed, TurnError>,
    output_seen: bool,
}

struct Reply {
    text: String,
    reasoning: Vec<ReasoningBlock>,
    calls: Vec<ToolCall>,
    stop: StopReason,
}

enum Streamed {
    Reply(Reply),
    Overflow,
    CompactionFailed,
    Cancelled,
}

struct ToolOutcome {
    text: String,
    is_error: bool,
    /// Tokens the call spent on a model, for a call that ran a sub-agent.
    usage: Option<Usage>,
    /// Where the full output is kept, when `text` is a shrunk version of it.
    original: Option<OriginalId>,
    /// Digest of the tool's own output before it was shortened, for the loop
    /// guard; a shortened text ends in an id that differs on every call.
    raw_digest: Option<u64>,
}

impl ToolOutcome {
    fn error(text: String) -> Self {
        Self {
            text,
            is_error: true,
            usage: None,
            original: None,
            raw_digest: None,
        }
    }
}

/// The JSON arguments of `call`; the refusal the model is told when they do not parse.
fn parse_arguments(call: &ToolCall) -> Result<Value, ToolOutcome> {
    let arguments = if call.arguments.is_empty() {
        EMPTY_ARGUMENTS
    } else {
        &call.arguments
    };
    serde_json::from_str(arguments).map_err(|error| {
        ToolOutcome::error(format!(
            "the arguments for {} are not valid JSON: {error}",
            call.name
        ))
    })
}

/// A call of a read-only group: refused before it ran, or running.
enum Running {
    Refused(ToolOutcome),
    Started(JoinHandle<ToolOutcome>),
}

/// A tool call ready to run off the async threads.
struct ToolWork {
    tool: Arc<dyn Tool>,
    input: Value,
    cancel: Arc<AtomicBool>,
    store: Arc<Mutex<Store>>,
    session: SessionId,
    threshold: usize,
}

impl ToolWork {
    fn run(self) -> ToolOutcome {
        match self.tool.call_cancellable(&self.input, &self.cancel) {
            Ok(output) => {
                let raw_digest = Some(loop_guard::digest(&output.text));
                let (text, original) = if self.tool.shrinkable() {
                    self.shrink(output.text)
                } else {
                    (output.text, None)
                };
                ToolOutcome {
                    text,
                    is_error: false,
                    usage: None,
                    original,
                    raw_digest,
                }
            }
            Err(error) => ToolOutcome::error(error.to_string()),
        }
    }

    /// Compacts oversized output and says where the original is kept. When the
    /// store cannot be used the model gets the output's head and tail plus the
    /// reason, never an unbounded blob.
    fn shrink(&self, text: String) -> (String, Option<OriginalId>) {
        if text.len() <= self.threshold {
            return (text, None);
        }
        let Ok(mut store) = self.store.lock() else {
            warn!("the store lock is poisoned, passing a capped output through");
            return (capped(&text, "the output store is unavailable"), None);
        };
        match compact(&mut store, &self.session, text.as_bytes()) {
            Ok(compacted) => (compacted.text, compacted.original),
            Err(error) => {
                warn!(%error, "compaction failed, passing a capped output through");
                let reason: String = error.to_string().chars().take(MAX_ERROR_CHARS).collect();
                (capped(&text, &format!("compaction failed: {reason}")), None)
            }
        }
    }
}

fn capped(text: &str, reason: &str) -> String {
    format!("{}\n[{reason}]", cap_ends(text))
}

/// Every path the call acts on, so the permission check sees all of them.
fn target_paths(tool: &RequestTool, input: &Value) -> Vec<PathBuf> {
    if *tool == RequestTool::MultiEdit {
        let edits = input
            .get("edits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        return edits
            .chain(input.get("symbol"))
            .filter_map(|item| item.get("path").and_then(Value::as_str))
            .map(PathBuf::from)
            .collect();
    }
    let path = input.get("path").and_then(Value::as_str);
    // A listing with no path lists the workspace root.
    let path = match (tool, path) {
        (RequestTool::List, None) => Some(LIST_DEFAULT_PATH),
        (_, path) => path,
    };
    path.map(PathBuf::from).into_iter().collect()
}

/// The directory a `list` call without a path lists.
const LIST_DEFAULT_PATH: &str = ".";

fn tool_request(name: &str, input: &Value, cwd: &Path) -> ToolRequest {
    let tool = match name {
        "bash" => RequestTool::Bash,
        "edit" => RequestTool::Edit,
        "write" => RequestTool::Write,
        "multi_edit" => RequestTool::MultiEdit,
        "read" => RequestTool::Read,
        "grep" => RequestTool::Grep,
        "list" => RequestTool::List,
        "retrieve" => RequestTool::Retrieve,
        "code_search" => RequestTool::CodeSearch,
        "code_symbol" => RequestTool::CodeSymbol,
        "code_outline" => RequestTool::CodeOutline,
        "code_read_range" => RequestTool::CodeReadRange,
        skill_tool::NAME => RequestTool::Skill,
        git_tool::STATUS_NAME => RequestTool::GitStatus,
        git_tool::DIFF_NAME => RequestTool::GitDiff,
        fetch_tool::NAME => RequestTool::Fetch,
        recall_tool::NAME => RequestTool::Recall,
        other => RequestTool::Unknown(other.to_owned()),
    };
    let target_paths = target_paths(&tool, input);
    ToolRequest {
        tool,
        target_paths,
        command: command_text(name, input),
        cwd: cwd.to_owned(),
        reason: None,
    }
}

/// The argument a permission grant is matched against: the address for `fetch`,
/// as the tool will fetch it, the arguments for a tool server's tool, and the
/// command line for everything else.
fn command_text(tool: &str, input: &Value) -> Option<String> {
    if tool.contains(tool_server::SEPARATOR) {
        return Some(input.to_string());
    }
    if tool == fetch_tool::NAME {
        let raw = input.get("url").and_then(Value::as_str)?;
        return Some(fetch_tool::canonical_address(raw).unwrap_or_else(|| raw.to_owned()));
    }
    input
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn request_message(message: &Message) -> RequestMessage {
    match message {
        Message::User(text) => RequestMessage::User(text.clone()),
        Message::Reasoning(blocks) => RequestMessage::Reasoning(blocks.clone()),
        Message::Assistant { text, tool_calls } => RequestMessage::Assistant {
            text: text.clone(),
            tool_calls: tool_calls
                .iter()
                .map(|call| RequestToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                })
                .collect(),
        },
        Message::ToolResult {
            call_id,
            text,
            is_error,
        } => RequestMessage::ToolResult {
            call_id: call_id.clone(),
            text: text.clone(),
            is_error: *is_error,
        },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fetch_request_carries_the_address_so_a_grant_covers_that_address_only() {
        // Arrange
        let input = serde_json::json!({"url": "https://docs.example/page"});

        // Act
        let request = super::tool_request("fetch", &input, Path::new("/ws"));

        // Assert
        assert_eq!(request.tool, RequestTool::Fetch);
        assert_eq!(
            request.command.as_deref(),
            Some("https://docs.example/page")
        );
        assert_eq!(request.target_paths, Vec::<PathBuf>::new());
    }

    #[test]
    fn a_tool_server_request_is_unknown_to_the_policy_and_carries_its_arguments() {
        // Arrange
        let input = serde_json::json!({"text": "hi"});

        // Act
        let request = super::tool_request("srv__echo", &input, Path::new("/ws"));

        // Assert
        assert_eq!(request.tool, RequestTool::Unknown("srv__echo".to_owned()));
        assert_eq!(request.command.as_deref(), Some(r#"{"text":"hi"}"#));
    }

    #[test]
    fn a_fetch_request_names_the_address_the_parser_will_fetch() {
        // Arrange
        let input = serde_json::json!({"url": " https://DOCS.example/a\tb\n"});

        // Act
        let request = super::tool_request("fetch", &input, Path::new("/ws"));

        // Assert
        assert_eq!(request.command.as_deref(), Some("https://docs.example/ab"));
    }

    #[test]
    fn code_tools_map_to_their_own_permission_tools() {
        // Arrange
        let names = [
            ("code_search", RequestTool::CodeSearch),
            ("code_symbol", RequestTool::CodeSymbol),
            ("code_outline", RequestTool::CodeOutline),
            ("code_read_range", RequestTool::CodeReadRange),
            (skill_tool::NAME, RequestTool::Skill),
            ("write", RequestTool::Write),
            ("list", RequestTool::List),
            ("multi_edit", RequestTool::MultiEdit),
            ("git_status", RequestTool::GitStatus),
            ("git_diff", RequestTool::GitDiff),
            ("fetch", RequestTool::Fetch),
            ("recall", RequestTool::Recall),
        ];

        for (name, expected) in names {
            // Act
            let request =
                super::tool_request(name, &serde_json::json!({"path": "a.rs"}), Path::new("/ws"));

            // Assert
            assert_eq!(request.tool, expected, "{name}");
            assert_eq!(request.tool.name(), name, "{name} round-trips");
        }
    }

    #[test]
    fn a_multi_edit_call_targets_every_file_it_names() {
        // Arrange
        let edits = serde_json::json!({"edits": [
            {"path": "a.rs", "old_string": "x", "new_string": "y"},
            {"path": "src/b.rs", "old_string": "x", "new_string": "y"},
            {"path": "a.rs", "old_string": "p", "new_string": "q"},
        ]});
        let symbol = serde_json::json!({"symbol": {"path": "c.rs", "name": "f", "new_text": "t"}});

        // Act
        let many = super::tool_request("multi_edit", &edits, Path::new("/ws"));
        let one = super::tool_request("multi_edit", &symbol, Path::new("/ws"));

        // Assert
        assert_eq!(many.tool, RequestTool::MultiEdit);
        assert_eq!(
            many.target_paths,
            ["a.rs", "src/b.rs", "a.rs"].map(std::path::PathBuf::from)
        );
        assert_eq!(one.target_paths, [std::path::PathBuf::from("c.rs")]);
    }

    #[test]
    fn a_list_call_without_a_path_targets_the_workspace_root() {
        // Arrange
        let input = serde_json::json!({"pattern": "*.rs"});

        // Act
        let request = super::tool_request("list", &input, Path::new("/ws"));

        // Assert
        assert_eq!(request.target_paths, [std::path::PathBuf::from(".")]);
    }

    use std::ffi::OsString;
    use std::future::Future;
    use std::path::Path;
    use std::time::Duration;

    use coda_protocol::types::{BackendKind, Mode, PermissionDecision};
    use coda_providers::faux::{FauxProvider, Turn};
    use coda_providers::model::{
        ModelEvent, ModelRequest, ModelStream, RequestMessage, StopReason, Usage,
    };
    use coda_providers::tool_request::ToolRequest;
    use coda_store::NewSession;
    use coda_tools::bash::{BashConfig, BashTool};
    use coda_tools::{ToolError, ToolOutput};
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::prompt::{Message, Prefix, ToolSchema};

    const GOLDEN: &str = include_str!("../tests/golden/prefix.json");
    const BOUND: Duration = Duration::from_secs(10);
    const POLL: Duration = Duration::from_millis(20);
    const CONTEXT_WINDOW: u32 = 200_000;
    const SMALL_USAGE: Usage = Usage {
        input_tokens: 1,
        output_tokens: 1,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    };

    struct Fixed(PermissionDecision);

    impl PermissionGate for Fixed {
        fn request(
            &self,
            _request: &ToolRequest,
        ) -> impl Future<Output = PermissionDecision> + Send {
            std::future::ready(self.0)
        }
    }

    /// A faux provider that remembers every request it was sent.
    struct Recording {
        inner: FauxProvider,
        requests: Arc<Mutex<Vec<ModelRequest>>>,
    }

    impl ModelProvider for Recording {
        fn stream(
            &self,
            request: ModelRequest,
        ) -> impl Future<Output = Result<ModelStream, ProviderError>> + Send {
            self.requests.lock().unwrap().push(request.clone());
            self.inner.stream(request)
        }
    }

    struct Fixture {
        dir: TempDir,
        store: Arc<Mutex<Store>>,
        session: SessionId,
        requests: Arc<Mutex<Vec<ModelRequest>>>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut store = Store::open(&dir.path().join("data")).unwrap();
            let session = store
                .create_session(&NewSession {
                    backend: BackendKind::ClaudeCode,
                    model: None,
                    cwd: "/ws".to_owned(),
                    mode: Mode::default(),
                })
                .unwrap();
            std::fs::create_dir(dir.path().join("ws")).unwrap();
            Self {
                dir,
                store: Arc::new(Mutex::new(store)),
                session,
                requests: Arc::default(),
            }
        }

        fn workdir(&self) -> PathBuf {
            self.dir.path().join("ws")
        }

        fn config(&self) -> TurnConfig {
            TurnConfig {
                session: self.session.clone(),
                cwd: self.workdir(),
                max_turns: 8,
                token_limit: 1_000_000,
                compact_threshold_bytes: 1024,
            }
        }

        fn turn_loop(
            &self,
            turns: Vec<Turn>,
            gate: PermissionDecision,
            tools: ToolSet,
            config: TurnConfig,
        ) -> (TurnLoop<Recording, Fixed>, UnboundedReceiver<TurnEvent>) {
            let provider = Recording {
                inner: FauxProvider::new(turns),
                requests: Arc::clone(&self.requests),
            };
            self.build(provider, Fixed(gate), tools, config)
        }

        /// A loop that allows every tool call, with the default config.
        fn allowing(
            &self,
            turns: Vec<Turn>,
            tools: ToolSet,
        ) -> (TurnLoop<Recording, Fixed>, UnboundedReceiver<TurnEvent>) {
            self.turn_loop(turns, PermissionDecision::AllowOnce, tools, self.config())
        }

        fn build<P: ModelProvider, G: PermissionGate>(
            &self,
            provider: P,
            gate: G,
            tools: ToolSet,
            config: TurnConfig,
        ) -> (TurnLoop<P, G>, UnboundedReceiver<TurnEvent>) {
            let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
            let prefix = Prefix::new(
                "You are Coda.",
                vec![read_schema(), grep_schema()],
                "Use tabs.",
            )
            .unwrap();
            let lp = TurnLoop::new(
                provider,
                gate,
                tools,
                Arc::clone(&self.store),
                Conversation::new(prefix),
                config,
                sender,
            );
            (lp, receiver)
        }

        fn calls(&self) -> usize {
            self.requests.lock().unwrap().len()
        }

        fn request(&self, index: usize) -> ModelRequest {
            self.requests.lock().unwrap()[index].clone()
        }

        fn bash(&self, timeout: Duration) -> ToolSet {
            let config = BashConfig {
                timeout,
                max_output_bytes: 4096,
                env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))],
            };
            ToolSet::new().with(Arc::new(BashTool::new(self.workdir(), config)))
        }
    }

    fn read_schema() -> ToolSchema {
        ToolSchema {
            name: "read".into(),
            description: "Read a file.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
            }),
        }
    }

    fn grep_schema() -> ToolSchema {
        ToolSchema {
            name: "grep".into(),
            description: "Search files.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {"pattern": {"type": "string"}},
                "required": ["pattern"],
            }),
        }
    }

    fn stop_turn(text: &str, reason: StopReason, usage: Usage) -> Turn {
        Turn {
            events: vec![
                ModelEvent::TextDelta { text: text.into() },
                ModelEvent::Usage(usage),
                ModelEvent::Stop { reason },
            ],
            error: None,
        }
    }

    fn end_turn(text: &str) -> Turn {
        stop_turn(text, StopReason::EndTurn, SMALL_USAGE)
    }

    fn tool_turn(calls: &[(&str, &str, &str)], usage: Usage) -> Turn {
        let mut events = Vec::new();
        for (id, name, arguments) in calls {
            events.push(ModelEvent::ToolCallStart {
                call_id: (*id).into(),
                name: (*name).into(),
            });
            // Split the arguments in two so reassembly is exercised.
            let (head, tail) = arguments.split_at(arguments.len() / 2);
            for fragment in [head, tail] {
                events.push(ModelEvent::ToolCallArgumentsDelta {
                    call_id: (*id).into(),
                    fragment: fragment.into(),
                });
            }
        }
        events.push(ModelEvent::Usage(usage));
        events.push(ModelEvent::Stop {
            reason: StopReason::ToolUse,
        });
        Turn {
            events,
            error: None,
        }
    }

    fn tool_result(request: &ModelRequest) -> (String, bool) {
        match request.messages.last() {
            Some(RequestMessage::ToolResult { text, is_error, .. }) => (text.clone(), *is_error),
            other => panic!("expected a tool result last, got {other:?}"),
        }
    }

    /// A tool that returns fixed text, or fails when it has none.
    struct Canned(Option<String>);

    impl Tool for Canned {
        fn name(&self) -> &'static str {
            "canned"
        }

        fn call(&self, _input: &Value) -> Result<ToolOutput, ToolError> {
            self.0
                .clone()
                .map(|text| ToolOutput {
                    text,
                    truncated: false,
                })
                .ok_or(ToolError::InvalidInput {
                    tool: "canned",
                    reason: "bad field".into(),
                })
        }
    }

    fn canned(text: Option<&str>) -> ToolSet {
        ToolSet::new().with(Arc::new(Canned(text.map(str::to_owned))))
    }

    /// A tool that cuts its own output and asks the loop not to shrink it.
    struct Whole(String);

    impl Tool for Whole {
        fn name(&self) -> &'static str {
            "canned"
        }

        fn call(&self, _input: &Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput {
                text: self.0.clone(),
                truncated: false,
            })
        }

        fn shrinkable(&self) -> bool {
            false
        }
    }

    async fn poll_until(mut done: impl FnMut() -> bool) {
        tokio::time::timeout(BOUND, async {
            while !done() {
                tokio::time::sleep(POLL).await;
            }
        })
        .await
        .expect("condition not reached in time");
    }

    fn process_alive(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    async fn read_pid(path: &Path) -> String {
        poll_until(|| std::fs::read_to_string(path).is_ok_and(|s| s.ends_with('\n'))).await;
        std::fs::read_to_string(path).unwrap().trim().to_owned()
    }

    #[tokio::test]
    async fn every_stop_reason_is_reported() {
        // Arrange
        use StopCondition as S;
        let looping = || tool_turn(&[("c", "missing", "{}")], SMALL_USAGE);
        let ends = |reason| stop_turn("..", reason, SMALL_USAGE);
        let overflow = Turn {
            events: Vec::new(),
            error: Some(ProviderError::ContextWindowExceeded),
        };
        let cases = [
            ("end turn", vec![end_turn("hi")], 8, S::EndTurn, 1),
            (
                "max turns",
                vec![looping(), looping(), looping()],
                2,
                S::MaxTurns,
                2,
            ),
            ("context overflow", vec![overflow], 8, S::ContextOverflow, 1),
            ("refusal", vec![ends(StopReason::Refusal)], 8, S::Refused, 1),
            ("paused", vec![ends(StopReason::Paused)], 8, S::Paused, 1),
            (
                "output limit",
                vec![ends(StopReason::MaxTokens)],
                8,
                S::MaxTokens,
                1,
            ),
        ];

        for (name, turns, max_turns, expected, expected_calls) in cases {
            let fixture = Fixture::new();
            let mut config = fixture.config();
            config.max_turns = max_turns;
            let (mut lp, mut events) =
                fixture.turn_loop(turns, PermissionDecision::AllowOnce, ToolSet::new(), config);

            // Act
            let stop = lp.send("go").await.unwrap();

            // Assert
            assert_eq!(stop, expected, "{name}");
            assert_eq!(fixture.calls(), expected_calls, "{name}");
            let announced = events.try_recv() == Ok(TurnEvent::ContextOverflow);
            assert_eq!(announced, expected == S::ContextOverflow, "{name}");
        }
    }

    #[tokio::test]
    async fn a_limit_reached_mid_tool_loop_stops_after_the_current_call() {
        // Arrange
        let fixture = Fixture::new();
        let mut config = fixture.config();
        config.token_limit = 10;
        let at_limit = Usage {
            input_tokens: 6,
            output_tokens: 4,
            ..Usage::default()
        };
        let two_calls = tool_turn(&[("c1", "canned", "{}"), ("c2", "canned", "{}")], at_limit);
        let (mut lp, _events) = fixture.turn_loop(
            vec![two_calls, end_turn("never")],
            PermissionDecision::AllowOnce,
            canned(Some("ran")),
            config,
        );

        // Act
        let stop = lp.send("go").await.unwrap();

        // Assert
        assert_eq!(stop, StopCondition::BudgetExhausted);
        assert_eq!(fixture.calls(), 1);
        let results: Vec<_> = lp
            .conversation()
            .messages()
            .iter()
            .filter_map(|m| match m {
                Message::ToolResult {
                    call_id,
                    text,
                    is_error,
                } => Some((call_id.as_str(), text.as_str(), *is_error)),
                _ => None,
            })
            .collect();
        assert_eq!(results[0], ("c1", "ran", false));
        assert_eq!(results[1].0, "c2");
        assert!(results[1].2, "the skipped call is reported as an error");
    }

    #[tokio::test]
    async fn a_denied_tool_call_is_fed_back_and_not_run() {
        // Arrange
        let fixture = Fixture::new();
        let marker = fixture.workdir().join("ran");
        let command = json!({"command": "touch ran"}).to_string();
        let (mut lp, _events) = fixture.turn_loop(
            vec![
                tool_turn(&[("c1", "bash", &command)], SMALL_USAGE),
                end_turn("ok"),
            ],
            PermissionDecision::Deny,
            fixture.bash(BOUND),
            fixture.config(),
        );

        // Act
        let stop = lp.send("go").await.unwrap();

        // Assert
        assert_eq!(stop, StopCondition::EndTurn);
        let (text, is_error) = tool_result(&fixture.request(1));
        assert!(is_error);
        assert!(text.contains("denied"), "{text}");
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn each_tool_outcome_is_fed_back_and_the_loop_continues() {
        // Arrange
        let cases = [
            ("tool error", canned(None), "{}", "bad field", true),
            (
                "bad json",
                canned(Some("x")),
                "{not json",
                "not valid JSON",
                true,
            ),
            (
                "success",
                canned(Some("small output")),
                "{}",
                "small output",
                false,
            ),
        ];

        for (name, tools, arguments, expected, expected_error) in cases {
            let fixture = Fixture::new();
            let (mut lp, _events) = fixture.allowing(
                vec![
                    tool_turn(&[("c1", "canned", arguments)], SMALL_USAGE),
                    end_turn("ok"),
                ],
                tools,
            );

            // Act
            let stop = lp.send("go").await.unwrap();

            // Assert
            assert_eq!(stop, StopCondition::EndTurn, "{name}");
            let (text, is_error) = tool_result(&fixture.request(1));
            assert_eq!(is_error, expected_error, "{name}");
            assert!(text.contains(expected), "{name}: {text}");
        }
    }

    #[tokio::test]
    async fn an_oversized_result_is_compacted_with_a_retrieve_id_and_counted() {
        // Arrange
        let fixture = Fixture::new();
        let original: String = "a line of the log\n".repeat(400);
        let (mut lp, _events) = fixture.allowing(
            vec![
                tool_turn(&[("c1", "canned", "{}")], SMALL_USAGE),
                end_turn("ok"),
            ],
            canned(Some(&original)),
        );

        // Act
        lp.send("go").await.unwrap();

        // Assert
        let (text, is_error) = tool_result(&fixture.request(1));
        assert!(!is_error);
        assert!(text.len() < original.len());
        let id = text
            .rsplit("retrieve id ")
            .next()
            .unwrap()
            .trim_end_matches(']');
        let store = fixture.store.lock().unwrap();
        let stored = store
            .load_original(&fixture.session, &coda_protocol::types::OriginalId::new(id))
            .unwrap();
        assert_eq!(stored.as_deref(), Some(original.as_str()));
        let saved = store.saved_bytes(Some(&fixture.session)).unwrap();
        assert_eq!(saved, (original.len() - text.len()) as u64);
    }

    #[tokio::test]
    async fn the_prefix_is_identical_across_turns_and_earlier_messages_never_change() {
        // Arrange
        let fixture = Fixture::new();
        let (mut lp, _events) = fixture.allowing(
            vec![
                tool_turn(&[("c1", "canned", "{}")], SMALL_USAGE),
                end_turn("first answer"),
                end_turn("second answer"),
            ],
            canned(Some("result mentioning /tmp/x at noon")),
        );

        // Act
        lp.send("first").await.unwrap();
        let after_first = lp.conversation().messages().to_vec();
        lp.send("second").await.unwrap();

        // Assert
        assert_eq!(lp.conversation().prefix().bytes(), GOLDEN.as_bytes());
        let (first, last) = (fixture.request(0), fixture.request(2));
        assert_eq!(first.system, last.system);
        assert_eq!(first.tools, last.tools);
        assert_eq!(first.tools.len(), 2);
        assert_eq!(
            &lp.conversation().messages()[..after_first.len()],
            after_first.as_slice()
        );
        assert_eq!(last.messages.len(), after_first.len() + 1);
    }

    #[tokio::test]
    async fn cancel_during_a_tool_call_kills_the_command_and_its_grandchild() {
        // Arrange
        let fixture = Fixture::new();
        let command = json!({"command": "sleep 300 & echo $! > pid; wait"}).to_string();
        let (mut lp, _events) = fixture.allowing(
            vec![tool_turn(&[("c1", "bash", &command)], SMALL_USAGE)],
            fixture.bash(BOUND),
        );
        let cancel = lp.cancel_token();
        let task = tokio::spawn(async move { lp.send("go").await });
        let grandchild = read_pid(&fixture.workdir().join("pid")).await;
        assert!(process_alive(&grandchild));

        // Act
        cancel.cancel();
        let stop = tokio::time::timeout(BOUND, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();

        // Assert
        assert_eq!(stop, StopCondition::Cancelled);
        poll_until(|| !process_alive(&grandchild)).await;
    }

    /// Streams one text delta and then stalls on its first call; later calls
    /// answer from `inner`.
    struct Stalled {
        inner: FauxProvider,
        used: AtomicBool,
    }

    impl ModelProvider for Stalled {
        fn stream(
            &self,
            request: ModelRequest,
        ) -> impl Future<Output = Result<ModelStream, ProviderError>> + Send {
            let first = !self.used.swap(true, Ordering::SeqCst);
            async move {
                if !first {
                    return self.inner.stream(request).await;
                }
                Ok(ModelStream::spawn(4, |sender| async move {
                    let _ = sender
                        .send(Ok(ModelEvent::TextDelta { text: "par".into() }))
                        .await;
                    std::future::pending::<()>().await;
                }))
            }
        }
    }

    /// A gate whose prompt is never answered; records when it was dropped.
    struct Unanswered {
        asked: Arc<AtomicBool>,
        dropped: Arc<AtomicBool>,
    }

    struct SetOnDrop(Arc<AtomicBool>);

    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl PermissionGate for Unanswered {
        fn request(
            &self,
            _request: &ToolRequest,
        ) -> impl Future<Output = PermissionDecision> + Send {
            let guard = SetOnDrop(Arc::clone(&self.dropped));
            self.asked.store(true, Ordering::SeqCst);
            async move {
                let _guard = guard;
                std::future::pending().await
            }
        }
    }

    /// Asserts a user message starts every exchange, every call has exactly
    /// one result straight after it, and the history ends on the assistant.
    fn assert_valid_history(messages: &[Message]) {
        let mut open = false;
        let mut index = 0;
        while index < messages.len() {
            match &messages[index] {
                Message::User(_) => {
                    assert!(!open, "unexpected user message at {index}");
                    open = true;
                }
                Message::Assistant { tool_calls, .. } => {
                    assert!(open, "unexpected assistant message at {index}");
                    for call in tool_calls {
                        index += 1;
                        let found = messages.get(index);
                        assert!(
                            matches!(found, Some(Message::ToolResult { call_id, .. }) if *call_id == call.id),
                            "call {} unanswered, got {found:?}",
                            call.id
                        );
                    }
                    open = !tool_calls.is_empty();
                }
                Message::Reasoning(_) => {}
                Message::ToolResult { .. } => panic!("stray tool result at {index}"),
            }
            index += 1;
        }
        assert!(!open, "history must end on a plain assistant message");
    }

    fn with_stop(mut turn: Turn, reason: StopReason) -> Turn {
        *turn.events.last_mut().unwrap() = ModelEvent::Stop { reason };
        turn
    }

    #[tokio::test]
    async fn calls_in_a_reply_that_did_not_stop_for_tools_are_not_stored() {
        for reason in [
            StopReason::MaxTokens,
            StopReason::Refusal,
            StopReason::Paused,
            StopReason::EndTurn,
        ] {
            // Arrange
            let fixture = Fixture::new();
            let cut_off = with_stop(tool_turn(&[("c1", "canned", "{}")], SMALL_USAGE), reason);
            let (mut lp, _events) =
                fixture.allowing(vec![cut_off, end_turn("fine")], canned(Some("ran")));

            // Act
            lp.send("first").await.unwrap();
            let next = lp.send("second").await.unwrap();

            // Assert
            assert_eq!(next, StopCondition::EndTurn, "{reason:?}");
            assert_valid_history(lp.conversation().messages());
            let stored_calls = lp.conversation().messages().iter().any(
                |m| matches!(m, Message::Assistant { tool_calls, .. } if !tool_calls.is_empty()),
            );
            assert!(!stored_calls, "{reason:?}");
        }
    }

    #[tokio::test]
    async fn a_tool_use_stop_without_calls_ends_the_turn() {
        // Arrange
        let fixture = Fixture::new();
        let empty = Turn {
            events: vec![ModelEvent::Stop {
                reason: StopReason::ToolUse,
            }],
            error: None,
        };
        let (mut lp, _events) = fixture.allowing(vec![empty, end_turn("again")], ToolSet::new());

        // Act
        let stop = lp.send("go").await.unwrap();
        lp.send("more").await.unwrap();

        // Assert
        assert_eq!(stop, StopCondition::EndTurn);
        assert_eq!(fixture.calls(), 2);
        assert_valid_history(lp.conversation().messages());
    }

    #[tokio::test]
    async fn cancel_during_streaming_stops_the_send_and_the_next_send_works() {
        // Arrange
        let fixture = Fixture::new();
        let (mut lp, mut events) = fixture.build(
            Stalled {
                inner: FauxProvider::new(vec![end_turn("back")]),
                used: AtomicBool::new(false),
            },
            Fixed(PermissionDecision::AllowOnce),
            ToolSet::new(),
            fixture.config(),
        );
        let cancel = lp.cancel_token();
        let task = tokio::spawn(async move {
            let stop = lp.send("go").await;
            (lp, stop)
        });
        let first = tokio::time::timeout(BOUND, events.recv()).await.unwrap();
        assert_eq!(first, Some(TurnEvent::Text("par".into())));

        // Act
        cancel.cancel();
        let (mut lp, stop) = tokio::time::timeout(BOUND, task).await.unwrap().unwrap();
        cancel.reset();
        let next = lp.send("again").await.unwrap();

        // Assert
        assert_eq!(stop.unwrap(), StopCondition::Cancelled);
        assert_eq!(next, StopCondition::EndTurn);
        assert_valid_history(lp.conversation().messages());
    }

    #[tokio::test]
    async fn cancel_while_a_permission_prompt_is_pending_skips_the_tool() {
        // Arrange
        let fixture = Fixture::new();
        let asked = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let command = json!({"command": "touch ran"}).to_string();
        let (mut lp, _events) = fixture.build(
            Recording {
                inner: FauxProvider::new(vec![
                    tool_turn(&[("c1", "bash", &command)], SMALL_USAGE),
                    end_turn("ok"),
                ]),
                requests: Arc::clone(&fixture.requests),
            },
            Unanswered {
                asked: Arc::clone(&asked),
                dropped: Arc::clone(&dropped),
            },
            fixture.bash(BOUND),
            fixture.config(),
        );
        let cancel = lp.cancel_token();
        let task = tokio::spawn(async move {
            let stop = lp.send("go").await;
            (lp, stop)
        });
        poll_until(|| asked.load(Ordering::SeqCst)).await;

        // Act
        cancel.cancel();
        let (lp, stop) = tokio::time::timeout(BOUND, task).await.unwrap().unwrap();

        // Assert
        assert_eq!(stop.unwrap(), StopCondition::Cancelled);
        assert!(
            dropped.load(Ordering::SeqCst),
            "the pending prompt is dropped"
        );
        assert!(!fixture.workdir().join("ran").exists());
        assert_valid_history(lp.conversation().messages());
        let answered = lp.conversation().messages().iter().any(|m| {
            matches!(m, Message::ToolResult { text, is_error: true, .. } if text.contains("cancelled"))
        });
        assert!(answered);
    }

    #[tokio::test]
    async fn a_failed_send_leaves_a_history_the_next_send_can_extend() {
        // Arrange
        let fixture = Fixture::new();
        let (mut lp, _events) = fixture.allowing(
            vec![Turn {
                events: Vec::new(),
                error: Some(ProviderError::Fatal {
                    message: "down".into(),
                }),
            }],
            ToolSet::new(),
        );

        // Act
        let failed = lp.send("one").await;
        let second = lp.send("two").await;

        // Assert
        assert!(failed.is_err());
        assert!(second.is_err());
        assert_valid_history(lp.conversation().messages());
    }

    /// How long the test's store user holds the lock at most.
    const STORE_BUSY_LIMIT: Duration = Duration::from_secs(2);
    const TICK: Duration = Duration::from_millis(20);

    #[tokio::test]
    #[expect(
        clippy::disallowed_methods,
        reason = "a test thread holds the store while a real timer fires"
    )]
    async fn deleting_a_withheld_original_leaves_the_async_threads_free_while_the_store_is_busy() {
        // Arrange
        let fixture = Fixture::new();
        let (lp, _events) = fixture.allowing(Vec::new(), ToolSet::new());
        let id = {
            let mut store = fixture.store.lock().unwrap();
            store.store_original(&fixture.session, "withheld").unwrap()
        };
        let ticked = Arc::new(AtomicBool::new(false));
        let (held, is_held) = std::sync::mpsc::channel();
        // Holds the store until the runtime shows it can still fire a timer.
        let busy = {
            let (store, ticked) = (Arc::clone(&fixture.store), Arc::clone(&ticked));
            std::thread::spawn(move || {
                let _guard = store.lock().unwrap();
                held.send(()).unwrap();
                let limit = std::time::Instant::now() + STORE_BUSY_LIMIT;
                while !ticked.load(Ordering::SeqCst) && std::time::Instant::now() < limit {
                    std::thread::sleep(Duration::from_millis(1));
                }
                ticked.load(Ordering::SeqCst)
            })
        };
        is_held.recv().unwrap();
        let tick = async {
            tokio::time::sleep(TICK).await;
            ticked.store(true, Ordering::SeqCst);
        };

        // Act
        tokio::join!(lp.forget(Some(&id)), tick);
        let timer_fired_meanwhile = busy.join().unwrap();

        // Assert
        assert!(
            timer_fired_meanwhile,
            "the delete waited for the store on the runtime"
        );
        let kept = fixture
            .store
            .lock()
            .unwrap()
            .load_original(&fixture.session, &id);
        assert_eq!(kept.unwrap(), None, "the original is gone");
    }

    #[tokio::test]
    async fn a_tool_that_asks_not_to_be_shrunk_gets_a_long_output_to_the_model_whole() {
        // Arrange
        let fixture = Fixture::new();
        let long = "a line of the log\n".repeat(2000);
        assert!(long.len() > fixture.config().compact_threshold_bytes);
        let tools = ToolSet::new().with(Arc::new(Whole(long.clone())));
        let (mut lp, _events) = fixture.allowing(
            vec![
                tool_turn(&[("c1", "canned", "{}")], SMALL_USAGE),
                end_turn("ok"),
            ],
            tools,
        );

        // Act
        lp.send("go").await.unwrap();

        // Assert
        let (text, is_error) = tool_result(&fixture.request(1));
        assert!(!is_error);
        assert!(
            text == long,
            "the model got {} of {} bytes",
            text.len(),
            long.len()
        );
        let saved = fixture.store.lock().unwrap().saved_bytes(None).unwrap();
        assert_eq!(saved, 0, "nothing was compacted");
    }

    #[tokio::test]
    async fn an_unusable_store_gives_the_model_a_capped_output_and_the_reason() {
        for (name, poison, suffix) in [
            ("missing session", false, "[compaction failed:"),
            ("poisoned lock", true, "[the output store is unavailable]"),
        ] {
            // Arrange
            let fixture = Fixture::new();
            let mut config = fixture.config();
            if poison {
                let store = Arc::clone(&fixture.store);
                let _ = std::thread::spawn(move || {
                    let _held = store.lock().unwrap();
                    panic!("a tool died holding the store");
                })
                .join();
            } else {
                config.session = SessionId::new("no-such-session");
            }
            let original = "a line of the log\n".repeat(2000);
            let (mut lp, _events) = fixture.turn_loop(
                vec![
                    tool_turn(&[("c1", "canned", "{}")], SMALL_USAGE),
                    end_turn("ok"),
                ],
                PermissionDecision::AllowOnce,
                canned(Some(&original)),
                config,
            );

            // Act
            lp.send("go").await.unwrap();

            // Assert
            let (text, is_error) = tool_result(&fixture.request(1));
            assert!(!is_error, "{name}");
            assert!(text.len() < original.len() / 2, "{name}: {}", text.len());
            assert!(text.contains(suffix), "{name}: {text}");
        }
    }

    #[tokio::test]
    async fn each_model_call_reports_its_usage() {
        // Arrange
        let fixture = Fixture::new();
        let first = Usage {
            input_tokens: 11,
            output_tokens: 7,
            ..Usage::default()
        };
        let (mut lp, mut events) = fixture.allowing(
            vec![tool_turn(&[("c1", "canned", "{}")], first), end_turn("ok")],
            canned(Some("ran")),
        );

        // Act
        lp.send("go").await.unwrap();

        // Assert
        let mut usages = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let TurnEvent::Usage(usage) = event {
                usages.push(usage);
            }
        }
        assert_eq!(usages, vec![first, SMALL_USAGE]);
    }

    #[tokio::test]
    async fn a_model_call_reports_how_full_the_context_was_just_before_its_usage() {
        // Arrange
        let fixture = Fixture::new();
        let used = Usage {
            input_tokens: 4_000,
            output_tokens: 7,
            ..Usage::default()
        };
        let reply = stop_turn("ok", StopReason::EndTurn, used);
        let (lp, mut events) = fixture.allowing(vec![reply], canned(None));
        let mut lp = lp.with_context_window(Some(CONTEXT_WINDOW));

        // Act
        lp.send("go").await.unwrap();

        // Assert
        let mut seen = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                TurnEvent::Context {
                    used_tokens,
                    window_tokens,
                } => seen.push(format!("context {used_tokens} of {window_tokens}")),
                TurnEvent::Usage(_) => seen.push("usage".to_owned()),
                _ => {}
            }
        }
        assert_eq!(
            seen,
            [
                format!("context 4000 of {CONTEXT_WINDOW}"),
                "usage".to_owned()
            ]
        );
    }

    #[tokio::test]
    async fn a_loop_with_no_known_window_reports_no_context() {
        // Arrange
        let fixture = Fixture::new();
        let (mut lp, mut events) = fixture.allowing(vec![end_turn("ok")], canned(None));

        // Act
        lp.send("go").await.unwrap();

        // Assert
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, TurnEvent::Context { .. }), "{event:?}");
        }
    }

    #[tokio::test]
    async fn a_cancel_that_arrived_before_the_send_polls_stops_it() {
        // Arrange
        let fixture = Fixture::new();
        let (mut lp, _events) = fixture.allowing(vec![end_turn("never")], canned(None));
        lp.cancel_token().cancel();

        // Act
        let stop = lp.send("go").await.unwrap();

        // Assert
        assert_eq!(stop, StopCondition::Cancelled);
        assert_eq!(fixture.calls(), 0);
    }

    #[tokio::test]
    async fn usage_reported_before_a_stream_failure_is_still_emitted() {
        // Arrange
        let fixture = Fixture::new();
        let partial = Turn {
            events: vec![ModelEvent::Usage(SMALL_USAGE)],
            error: Some(ProviderError::Fatal {
                message: "dropped".into(),
            }),
        };
        let (mut lp, mut events) = fixture.allowing(vec![partial], canned(None));

        // Act
        let result = lp.send("go").await;

        // Assert
        assert!(result.is_err());
        assert_eq!(events.try_recv(), Ok(TurnEvent::Usage(SMALL_USAGE)));
    }
}
