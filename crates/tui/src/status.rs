// SPDX-License-Identifier: Apache-2.0

//! The state of the session in the title row: its model, context and plan limits.

use aekit::fmt::compact;
use coda_protocol::events::Event;
use coda_protocol::types::{BackendKind, ContextFill, Mode, TokenUsage};
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::text::{Line, Span};

use crate::limits::{Forecast, Limits};
use crate::theme::{self, PALETTE};

const NO_BACKEND: &str = "no backend";
const SEPARATOR: &str = "   ";
/// The folder gives way after the limits, and before the model and its context.
const PLACE_RANK: usize = 3;
/// For a backend added to the protocol after this client was built.
const UNKNOWN_BACKEND: &str = "unknown backend";
/// For a mode added to the protocol after this client was built.
const UNKNOWN_MODE: &str = "unknown";
const PLAN_MODE: &str = "plan mode";
const PLAN_READY: &str = "plan ready";
const PERCENT: u128 = 100;

/// The styled text between two separators.
pub type Part = Vec<Span<'static>>;

#[derive(Debug, Default)]
pub struct Status {
    backend: Option<BackendKind>,
    model: Option<String>,
    usage: TokenUsage,
    context: Option<ContextFill>,
    mode: Mode,
    plan_ready: bool,
    limits: Limits,
}

impl Status {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_session(&mut self, backend: BackendKind, model: Option<String>) {
        self.backend = Some(backend);
        self.model = model;
        self.usage = TokenUsage::default();
        self.context = None;
        self.mode = Mode::Default;
        self.plan_ready = false;
    }

    /// Shows the mode the session is in. Leaving plan mode drops the ready plan.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if mode != Mode::Plan {
            self.plan_ready = false;
        }
    }

    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Shows whether a finished plan is waiting for `/implement`.
    pub fn set_plan_ready(&mut self, ready: bool) {
        self.plan_ready = ready;
    }

    /// Shows `model` while keeping the backend and the tokens used so far.
    pub fn switch_model(&mut self, model: Option<String>) {
        self.model = model;
    }

    /// Adds the tokens of a usage report to the running total and keeps how
    /// full its context was. A report that says nothing about it, such as a
    /// sub-agent's or a compaction's, leaves the meter as it was.
    pub fn apply(&mut self, event: &Event) {
        self.limits.apply(event);
        if let Event::Usage { usage, context, .. } = event {
            self.usage.cache_read_tokens = self
                .usage
                .cache_read_tokens
                .saturating_add(usage.cache_read_tokens);
            self.usage.cache_write_tokens = self
                .usage
                .cache_write_tokens
                .saturating_add(usage.cache_write_tokens);
            self.usage.input_tokens = self.usage.input_tokens.saturating_add(usage.input_tokens);
            self.usage.output_tokens = self.usage.output_tokens.saturating_add(usage.output_tokens);
            if context.is_some() {
                self.context = *context;
            }
        }
    }

    /// The tokens the last model call held in its context, when a report said.
    #[must_use]
    pub fn context_tokens(&self) -> Option<u64> {
        self.context.map(|fill| fill.used_tokens)
    }

    /// Forgets the context size, as after a compaction, until the next report.
    pub fn forget_context(&mut self) {
        self.context = None;
    }

    /// The model of the session, when the daemon named one.
    #[must_use]
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// The backend of the session, once one has started.
    #[must_use]
    pub fn backend(&self) -> Option<BackendKind> {
        self.backend
    }

    #[must_use]
    pub fn usage(&self) -> TokenUsage {
        self.usage
    }

    /// The plan limit lines `/limits` shows, one per window.
    #[must_use]
    pub fn limit_lines(&self) -> Vec<String> {
        self.limits.report(unix_now())
    }

    /// The state of the session, as much of it as `room` cells hold: `place`,
    /// the model, its context and the plan limits.
    #[must_use]
    pub fn line(&self, place: Option<Part>, room: usize) -> Line<'static> {
        self.line_at(place, room, unix_now())
    }

    fn line_at(&self, place: Option<Part>, room: usize, now: u64) -> Line<'static> {
        let quiet = |text: &str| vec![Span::styled(text.to_owned(), theme::quiet())];
        let model = match &self.model {
            Some(model) => quiet(model),
            None => quiet(self.backend.map_or(NO_BACKEND, backend_name)),
        };
        let mode = (self.mode == Mode::Plan).then(|| {
            quiet(if self.plan_ready {
                PLAN_READY
            } else {
                PLAN_MODE
            })
        });
        let limits = self.limits.forecasts(now);
        // Each part with its rank: the highest goes first when room is short.
        let mut parts: Vec<(usize, Part)> = [
            (PLACE_RANK, place),
            (0, Some(model)),
            (1, mode),
            (2, self.context.and_then(meter)),
        ]
        .into_iter()
        .filter_map(|(rank, part)| Some((rank, part?)))
        .chain(
            limits
                .iter()
                .enumerate()
                .map(|(at, forecast)| (PLACE_RANK + 1 + at, limit(forecast))),
        )
        .collect();
        loop {
            let line = joined(parts.iter().map(|(_, part)| part.clone()));
            let last = parts.iter().enumerate().max_by_key(|(_, (rank, _))| *rank);
            match last {
                Some((at, _)) if line.width() > room => parts.remove(at),
                _ => return line,
            };
        }
    }

    /// The tokens used, and the share of the input that came from the cache.
    #[must_use]
    pub fn token_line(&self) -> Option<String> {
        let usage = self.usage;
        if usage == TokenUsage::default() {
            return None;
        }
        let cached = usage.cache_read_tokens;
        // Codex counts cached tokens in its input, and the others count them apart.
        let input = match self.backend {
            Some(BackendKind::CodexAppServer | BackendKind::CodexExec) => usage.input_tokens,
            _ => usage
                .input_tokens
                .saturating_add(cached)
                .saturating_add(usage.cache_write_tokens),
        };
        let mut text = format!(
            "{} tokens in, {} out",
            compact(input),
            compact(usage.output_tokens)
        );
        if cached > 0 && input > 0 {
            let share = (u128::from(cached) * PERCENT / u128::from(input)).min(PERCENT);
            let _ = write!(text, ", {share}% of the input from the cache");
        }
        Some(text)
    }
}

fn joined(parts: impl IntoIterator<Item = Part>) -> Line<'static> {
    let spans = parts.into_iter().enumerate().flat_map(|(at, part)| {
        let separator = (at > 0).then(|| Span::styled(SEPARATOR, theme::quiet()));
        separator.into_iter().chain(part)
    });
    Line::from_iter(spans)
}

/// A plan limit, such as `5h 38% → 63%`, or when it will run out.
fn limit(forecast: &Forecast) -> Part {
    let share = |percent: u32| {
        let ink = PALETTE.usage_text_ink(f64::from(percent));
        Span::styled(format!("{percent}%"), theme::ink(ink))
    };
    let mut part = vec![
        Span::styled(format!("{} ", forecast.label), theme::quiet()),
        share(forecast.used_percent),
    ];
    if let Some(time) = &forecast.full_in {
        part.push(Span::styled(
            format!(" full in {time}"),
            theme::ink(PALETTE.error),
        ));
    } else if let Some(percent) = forecast.percent_at_reset {
        part.push(Span::styled(" → ", theme::quiet()));
        part.push(share(percent));
    }
    part
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// `Ctx 41%`; `None` when the window is zero, which has no share.
fn meter(fill: ContextFill) -> Option<Part> {
    if fill.window_tokens == 0 {
        return None;
    }
    let window = u128::from(fill.window_tokens);
    let share = (u128::from(fill.used_tokens) * PERCENT / window).min(PERCENT);
    let ink = PALETTE.usage_text_ink(u32::try_from(share).map_or(0.0, f64::from));
    Some(vec![
        Span::styled("Ctx ", theme::quiet()),
        Span::styled(format!("{share}%"), theme::ink(ink)),
    ])
}

/// The mode as the user reads it.
pub(crate) fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Default => "default",
        Mode::Plan => "plan",
        Mode::AcceptEdits => "accept-edits",
        _ => UNKNOWN_MODE,
    }
}

pub(crate) fn backend_name(kind: BackendKind) -> &'static str {
    match kind {
        BackendKind::ClaudeCode => "claude_code",
        BackendKind::CodexAppServer => "codex_app_server",
        BackendKind::CodexExec => "codex_exec",
        BackendKind::Anthropic => "anthropic",
        BackendKind::OpenaiCompat => "openai_compat",
        BackendKind::Faux => "faux",
        _ => UNKNOWN_BACKEND,
    }
}

#[cfg(test)]
mod tests {
    use coda_protocol::types::{SessionId, TurnId};

    use super::*;

    fn usage_event(input: u64, output: u64) -> Event {
        usage_with_context(input, output, None)
    }

    fn usage_with_context(input: u64, output: u64, context: Option<ContextFill>) -> Event {
        Event::Usage {
            session_id: SessionId::new("s-1"),
            turn_id: TurnId::new("t-1"),
            usage: TokenUsage {
                input_tokens: input,
                output_tokens: output,
                ..TokenUsage::default()
            },
            context,
        }
    }

    fn fill(used_tokens: u64, window_tokens: u32) -> ContextFill {
        ContextFill {
            used_tokens,
            window_tokens,
        }
    }

    /// The text of the line in `width` cells.
    fn draw_at(status: &Status, width: u16, now: u64) -> String {
        let line = status.line_at(None, usize::from(width), now);
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn draw(status: &Status, width: u16) -> String {
        draw_at(status, width, unix_now())
    }

    fn limit_event(bps: u32, resets_at: u64) -> Event {
        Event::RateLimit {
            session_id: SessionId::new("s-1"),
            limit: coda_protocol::events::RateLimit {
                status: "allowed".to_owned(),
                window_type: None,
                resets_at: None,
                windows: vec![coda_protocol::events::RateLimitWindow {
                    name: "five_hour".to_owned(),
                    utilization_bps: bps,
                    resets_at: Some(resets_at),
                }],
                is_using_overage: false,
                overage_status: None,
                overage_resets_at: None,
                overage_disabled_reason: None,
            },
        }
    }

    #[test]
    fn a_short_line_drops_the_limits_then_the_folder_and_keeps_the_model() {
        // Arrange
        let mut status = Status::new();
        status.set_session(BackendKind::ClaudeCode, Some("sonnet".to_owned()));
        status.apply(&limit_event(3900, 10_000));
        let text = |room| {
            let place = vec![Span::raw("orchard")];
            let line = status.line_at(Some(place), room, 10_000 - 7_200);
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        };

        // Act
        let shown = [60, 20, 10, 3].map(text);

        // Assert
        assert_eq!(
            shown,
            [
                "orchard   sonnet   5h 39% → 65%",
                "orchard   sonnet",
                "sonnet",
                ""
            ]
        );
    }

    #[test]
    fn tokens_read_as_a_sentence_once_there_are_some() {
        // Arrange
        let mut status = Status::new();
        let before = status.token_line();

        // Act
        status.apply(&usage_event(48_200, 1_264));

        // Assert
        assert_eq!(before, None);
        assert_eq!(
            status.token_line().as_deref(),
            Some("48.2K tokens in, 1.3K out")
        );
    }

    #[test]
    fn a_reported_limit_shows_its_use_and_forecast_until_it_resets() {
        // Arrange
        let mut status = Status::new();
        status.apply(&limit_event(3900, 10_000));

        // Act
        let before = draw_at(&status, 80, 10_000 - 7_200);
        let after = draw_at(&status, 80, 10_000);

        // Assert
        assert_eq!(before, "no backend   5h 39% → 65%");
        assert_eq!(after, "no backend");
    }

    #[test]
    fn a_limit_that_runs_out_before_its_reset_says_when() {
        // Arrange
        let mut status = Status::new();
        status.apply(&limit_event(7500, 10_000));

        // Act
        let shown = draw_at(&status, 80, 10_000 - 7_200);

        // Assert
        assert!(shown.ends_with("  5h 75% full in 1h 00m"), "{shown}");
    }

    #[test]
    fn codex_counts_cached_tokens_in_its_input() {
        // Arrange
        let mut usage = usage_event(200, 1);
        if let Event::Usage { usage, .. } = &mut usage {
            usage.cache_read_tokens = 150;
        }
        let shown = |backend| {
            let mut status = Status::new();
            status.set_session(backend, None);
            status.apply(&usage);
            status.token_line().unwrap()
        };

        // Act
        let (codex, claude) = (
            shown(BackendKind::CodexExec),
            shown(BackendKind::ClaudeCode),
        );

        // Assert
        assert!(codex.contains("200 tokens in, 1 out, 75%"), "{codex}");
        assert!(claude.contains("350 tokens in, 1 out, 42%"), "{claude}");
    }

    #[test]
    fn a_fresh_status_shows_placeholders() {
        // Arrange
        let status = Status::new();

        // Act
        let shown = draw(&status, 40);

        // Assert
        assert_eq!(shown.trim_end(), "no backend");
    }

    #[test]
    fn a_plan_mode_session_says_so_and_the_default_mode_says_nothing() {
        // Arrange
        let mut status = Status::new();
        status.set_session(BackendKind::ClaudeCode, Some("sonnet".to_owned()));

        // Act
        status.set_mode(Mode::Plan);
        let planning = draw(&status, 60);
        status.set_mode(Mode::Default);
        let normal = draw(&status, 60);

        // Assert
        assert_eq!(planning.trim_end(), "sonnet   plan mode");
        assert_eq!(normal.trim_end(), "sonnet");
    }

    #[test]
    fn a_plan_that_is_ready_says_so_and_leaving_plan_mode_clears_it() {
        // Arrange
        let mut status = Status::new();
        status.set_session(BackendKind::ClaudeCode, Some("sonnet".to_owned()));
        status.set_mode(Mode::Plan);

        // Act
        status.set_plan_ready(true);
        let ready = draw(&status, 60);
        status.set_mode(Mode::Default);
        let left = draw(&status, 60);

        // Assert
        assert_eq!(ready.trim_end(), "sonnet   plan ready");
        assert_eq!(left.trim_end(), "sonnet");
    }

    #[test]
    fn a_new_session_starts_in_the_default_mode_until_it_reports_another() {
        // Arrange
        let mut status = Status::new();
        status.set_mode(Mode::Plan);

        // Act
        status.set_session(BackendKind::ClaudeCode, None);

        // Assert
        assert_eq!(draw(&status, 60).trim_end(), "claude_code");
    }

    #[test]
    fn the_status_line_shows_backend_model_and_tokens() {
        // Arrange
        let mut status = Status::new();

        // Act
        status.set_session(BackendKind::ClaudeCode, Some("sonnet".to_owned()));
        status.apply(&usage_event(120, 30));

        // Assert
        assert_eq!(draw(&status, 50).trim_end(), "sonnet");
    }

    #[test]
    fn the_context_meter_shows_the_share_used_of_the_window() {
        // Arrange
        let mut status = Status::new();
        status.set_session(BackendKind::ClaudeCode, Some("sonnet".to_owned()));

        // Act
        status.apply(&usage_with_context(3, 4, Some(fill(82_000, 200_000))));

        // Assert
        assert_eq!(draw(&status, 60).trim_end(), "sonnet   Ctx 41%");
    }

    #[test]
    fn a_full_or_overfull_context_reads_one_hundred_percent() {
        // Arrange
        let mut status = Status::new();

        // Act
        status.apply(&usage_with_context(0, 0, Some(fill(250_000, 200_000))));

        // Assert
        assert!(draw(&status, 80).contains("Ctx 100%"));
    }

    #[test]
    fn the_meter_follows_the_last_report_and_a_report_without_one_leaves_it() {
        // Arrange
        let mut status = Status::new();
        status.apply(&usage_with_context(0, 0, Some(fill(20_000, 200_000))));

        // Act
        status.apply(&usage_with_context(0, 0, Some(fill(100_000, 200_000))));
        let later = draw(&status, 80);
        status.apply(&usage_event(1, 1));

        // Assert
        assert!(later.contains("Ctx 50%"), "{later}");
        assert!(draw(&status, 80).contains("Ctx 50%"));
    }

    #[test]
    fn a_nearly_full_context_does_not_read_one_hundred_percent() {
        // Arrange
        let mut status = Status::new();

        // Act
        status.apply(&usage_with_context(0, 0, Some(fill(199_900, 200_000))));

        // Assert
        assert!(draw(&status, 80).contains("Ctx 99%"));
    }

    #[test]
    fn a_new_session_starts_without_a_meter() {
        // Arrange
        let mut status = Status::new();
        status.apply(&usage_with_context(0, 0, Some(fill(20_000, 200_000))));

        // Act
        status.set_session(BackendKind::Faux, None);

        // Assert
        assert!(!draw(&status, 80).contains("Ctx"));
    }

    #[test]
    fn a_window_of_zero_shows_no_meter() {
        // Arrange
        let mut status = Status::new();

        // Act
        status.apply(&usage_with_context(0, 0, Some(fill(5, 0))));

        // Assert
        assert!(!draw(&status, 80).contains("Ctx"));
    }

    #[test]
    fn usage_reports_add_up() {
        // Arrange
        let mut status = Status::new();

        // Act
        status.apply(&usage_event(10, 1));
        status.apply(&usage_event(5, 2));

        // Assert
        assert_eq!(status.usage().input_tokens, 15);
        assert_eq!(status.usage().output_tokens, 3);
    }

    #[test]
    fn every_backend_has_a_name_and_a_missing_model_is_left_out() {
        for (kind, name) in [
            (BackendKind::ClaudeCode, "claude_code"),
            (BackendKind::CodexAppServer, "codex_app_server"),
            (BackendKind::CodexExec, "codex_exec"),
            (BackendKind::Anthropic, "anthropic"),
            (BackendKind::OpenaiCompat, "openai_compat"),
            (BackendKind::Faux, "faux"),
        ] {
            // Arrange
            let mut status = Status::new();

            // Act
            status.set_session(kind, None);

            // Assert
            assert_eq!(draw(&status, 60).trim_end(), name);
        }
    }

    #[test]
    fn other_events_leave_the_totals_alone_and_tiny_areas_do_not_panic() {
        // Arrange
        let mut status = Status::new();
        status.apply(&usage_event(1, 1));

        // Act
        status.apply(&Event::TurnInterrupted {
            session_id: SessionId::new("s-1"),
            turn_id: TurnId::new("t-1"),
            cause: None,
        });

        // Assert
        assert_eq!(status.usage().input_tokens, 1);
        for width in [0, 1, 5] {
            let _ = draw(&status, width);
        }
    }

    #[test]
    fn a_reported_context_fill_is_drawn_as_a_bar_with_its_share() {
        // Arrange
        let mut status = Status::new();

        // Act
        status.apply(&usage_with_context(1, 1, Some(fill(50_000, 200_000))));

        // Assert
        let shown = draw(&status, 90);
        assert!(shown.contains("Ctx 25%"), "{shown}");
    }
}
