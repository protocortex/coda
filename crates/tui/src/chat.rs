// SPDX-License-Identifier: Apache-2.0

//! The transcript: what the user said and what the model streamed back.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::shortcuts::ctrl;
use crate::theme::{self, PALETTE};
use aekit::highlight::Kind;
use aekit::theme::Ink;
use aekit::tui::markdown;
use coda_protocol::events::{AccountBilling, Event, ToolCallStatus};
use coda_protocol::types::TurnId;
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::errors::{ErrorText, provider_error, summarize, usage_limit_text};
use crate::permission::sanitize_line;
use crate::selection::{self, Point, Selection};

type Rows = Arc<[Line<'static>]>;

/// The name over the messages of the user, and over the agent's until its backend is known.
const YOU: &str = "You";
const AGENT: &str = "Coda";
const NOTICE_MARK: &str = "·";
const WARNING_MARK: &str = "!";
const ERROR_MARK: &str = "✗";
/// A mark and the space after it.
const GUTTER: usize = 2;
const MIN_GUTTER_PANE: usize = 24;
const WARNING_PREFIX: &str = "warning: ";
const API_BILLING_WARNING: &str = "this session bills API rates, not your subscription";
const DROPPED_MARKER: &str = "[older messages dropped]";
/// Entries kept; the oldest go first.
const MAX_ENTRIES: usize = 1000;
/// Text bytes kept across all entries; the newest entry always stays.
const MAX_BYTES: usize = 1024 * 1024;
const TAB_WIDTH: usize = 4;
/// The most calls a group lists before the rest are counted.
const MAX_LISTED_CALLS: usize = 5;
/// The blank cells between the name of a tool and what it works on.
const CALL_GAP: &str = "  ";
const FAILED: &str = " (failed)";
const EXPAND_HINT: &str = ctrl!("(", "O", " to expand)");
const EXPAND_ERROR_HINT: &str = ctrl!("(", "E", " to expand)");
/// The clicks in one place that select a word and a line, and how close
/// together in time they are.
const WORD_CLICKS: u8 = 2;
const LINE_CLICKS: u8 = 3;
const MULTI_CLICK_WINDOW: Duration = Duration::from_millis(500);
/// A width no ordinary line reaches, to see a text without wrapping.
const UNWRAPPED_COLUMNS: usize = 4096;
/// The longest entry whose rows are joined again when copied: drawing it
/// unwrapped costs up to `UNWRAPPED_COLUMNS` for each of its rows.
const MAX_JOINED_ROWS: usize = 2000;
const JUMP_KEY: &str = ctrl!("End");
/// The shortest transcript the jump button may cover a row of.
const JUMP_MIN_ROWS: u16 = 3;
const DETAIL_INDENT: &str = "  ";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    User(String),
    Assistant {
        turn: TurnId,
        text: String,
    },
    Notice(String),
    /// Something the user should heed, such as a usage limit.
    Warning(String),
    /// An error as one line, with the whole text behind a key when there is more.
    Error {
        line: String,
        full: Option<String>,
        expanded: bool,
    },
    /// How a turn ended and how long it took.
    Settled(String),
    /// Tool calls that came one after the other.
    Work {
        calls: Vec<Call>,
        expanded: bool,
    },
}

/// A tool call of the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    id: String,
    tool: String,
    target: String,
    status: ToolCallStatus,
}

impl Call {
    fn failed_note(&self) -> &'static str {
        if self.status == ToolCallStatus::Failed {
            FAILED
        } else {
            ""
        }
    }
}

impl Entry {
    fn text_len(&self) -> usize {
        match self {
            Self::User(text)
            | Self::Notice(text)
            | Self::Warning(text)
            | Self::Settled(text)
            | Self::Assistant { text, .. } => text.len(),
            Self::Error { line, full, .. } => line.len() + full.as_ref().map_or(0, String::len),
            Self::Work { calls, .. } => calls
                .iter()
                .map(|call| call.id.len() + call.tool.len() + call.target.len())
                .sum(),
        }
    }

    /// The mark in front of the first row, and the color of the mark and of the text.
    fn look(&self) -> (&'static str, Ink, Ink) {
        let p = &*PALETTE;
        match self {
            Self::User(_) => ("", p.hi, p.fg),
            Self::Assistant { .. } => ("", p.live, p.fg),
            Self::Notice(_) => (NOTICE_MARK, p.inactive, p.inactive),
            Self::Warning(_) => (WARNING_MARK, p.warn, p.warn),
            Self::Error { .. } => (ERROR_MARK, p.error, p.error),
            Self::Settled(_) | Self::Work { .. } => ("", p.inactive, p.inactive),
        }
    }

    /// A small line about the session, which needs no room around it.
    fn is_aside(&self) -> bool {
        matches!(self, Self::Notice(_))
    }

    /// The rows of the entry, with its mark in a gutter of `gutter` columns.
    /// Without a gutter the mark is part of the text, except for a reply.
    fn render_rows(&self, width: usize, gutter: usize) -> Vec<Line<'static>> {
        if width == 0 {
            return Vec::new();
        }
        let (mark, mark_ink, text_ink) = self.look();
        let inner = width - gutter.min(width);
        let reply = match self {
            Self::Assistant { text, .. } => reply_lines(text, inner),
            _ => None,
        };
        let mut rows = reply.unwrap_or_else(|| {
            let text = match self {
                Self::Assistant { text, .. } => text.clone(),
                _ if gutter == 0 && !mark.is_empty() => format!("{mark} {}", self.display()),
                _ => self.display(),
            };
            wrap_rows(&text, inner)
                .into_iter()
                .map(|row| Line::from(Span::styled(row, theme::ink(text_ink))))
                .collect()
        });
        if let Self::Work { .. } = self {
            mark_failures(&mut rows);
        }
        if gutter > 0 {
            for (at, row) in rows.iter_mut().enumerate() {
                let lead = if at == 0 { mark } else { "" };
                let lead = Span::styled(format!("{lead:<gutter$}"), theme::ink(mark_ink));
                row.spans.insert(0, lead);
            }
        }
        rows
    }

    fn display(&self) -> String {
        match self {
            Self::User(text)
            | Self::Notice(text)
            | Self::Settled(text)
            | Self::Assistant { text, .. } => text.clone(),
            Self::Warning(text) => format!("{WARNING_PREFIX}{text}"),
            Self::Error {
                line,
                full,
                expanded,
            } => match (full, *expanded) {
                (None, _) => line.clone(),
                (Some(_), false) => format!("{line} {EXPAND_ERROR_HINT}"),
                (Some(full), true) => with_details(line, full.lines()),
            },
            Self::Work { calls, expanded } => work_text(calls, *expanded),
        }
    }
}

/// The calls of a group as text, a line for each, with the targets lined up.
fn work_text(calls: &[Call], expanded: bool) -> String {
    let listed = if expanded {
        calls.len()
    } else {
        calls.len().min(MAX_LISTED_CALLS)
    };
    let shown = &calls[..listed];
    let widest = shown
        .iter()
        .map(|call| call.tool.width())
        .max()
        .unwrap_or(0);
    let mut lines: Vec<String> = shown
        .iter()
        .map(|call| {
            let pad = " ".repeat(widest - call.tool.width());
            let note = call.failed_note();
            format!("{}{pad}{CALL_GAP}{}{note}", call.tool, call.target)
        })
        .collect();
    if calls.len() > listed {
        lines.push(format!("+{} more {EXPAND_HINT}", calls.len() - listed));
    }
    lines.join("\n")
}

/// Backends spell one tool in different cases, so its name starts with a capital here.
fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map_or_default(|first| first.to_uppercase().chain(chars).collect())
}

/// Draws the note of a failed call in the color of an error.
fn mark_failures(rows: &mut [Line<'static>]) {
    for row in rows {
        let text = row_text(row);
        if let Some(call) = text.strip_suffix(FAILED) {
            *row = Line::from(vec![
                Span::styled(call.to_owned(), theme::quiet()),
                Span::styled(FAILED, theme::ink(PALETTE.error)),
            ]);
        }
    }
}

fn with_details<'a>(line: &str, details: impl Iterator<Item = &'a str>) -> String {
    let mut out = line.to_owned();
    for detail in details {
        out.push('\n');
        out.push_str(DETAIL_INDENT);
        out.push_str(detail);
    }
    out
}

/// The columns kept for the marks of a pane `width` wide. A narrow pane keeps none.
fn gutter(width: usize) -> usize {
    if width < MIN_GUTTER_PANE { 0 } else { GUTTER }
}

fn reply_lines(text: &str, width: usize) -> Option<Vec<Line<'static>>> {
    let rows = markdown::rows(text, width);
    if rows.is_empty() {
        return None;
    }
    rows.into_iter()
        .map(|row| {
            let spans = row
                .into_iter()
                .map(|(kind, part)| Span::styled(part, reply_style(kind)));
            let line = Line::from(spans.collect::<Vec<_>>());
            // A table or indented code block can be wider than a narrow pane.
            (line.width() <= width).then_some(line)
        })
        .collect()
}

fn reply_style(kind: Kind) -> Style {
    match kind {
        Kind::Heading => theme::ink(PALETTE.title).add_modifier(Modifier::BOLD),
        kind => markdown::style(kind, &PALETTE),
    }
}

/// The text of a drawn row, without its styles.
fn row_text(row: &Line) -> String {
    row.spans.iter().map(|span| span.content.as_ref()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Speaker {
    User,
    /// The agent, by the name it goes by.
    Agent(String),
}

impl Speaker {
    fn line(&self, gutter: usize) -> Line<'static> {
        let (name, ink) = match self {
            Self::User => (YOU, PALETTE.hi),
            Self::Agent(name) => (name.as_str(), PALETTE.live),
        };
        Line::from(vec![
            Span::raw(" ".repeat(gutter)),
            Span::styled(
                name.to_owned(),
                theme::ink(ink).add_modifier(Modifier::BOLD),
            ),
        ])
    }
}

/// An entry with its rows wrapped for one width, kept until either changes.
#[derive(Debug)]
struct Slot {
    entry: Entry,
    /// A blank row sets the entry apart from the one before it.
    gap: bool,
    /// Who speaks from this entry on, when that was someone else before it.
    speaker: Option<Speaker>,
    wrapped: RefCell<Option<(usize, Rows)>>,
}

impl Slot {
    fn new(entry: Entry, gap: bool, speaker: Option<Speaker>) -> Self {
        Self {
            entry,
            gap,
            speaker,
            wrapped: RefCell::new(None),
        }
    }

    fn rows(&self, width: usize, wraps: &Cell<usize>) -> Rows {
        let mut cache = self.wrapped.borrow_mut();
        match &*cache {
            Some((cached, rows)) if *cached == width => Arc::clone(rows),
            _ => {
                wraps.set(wraps.get() + 1);
                let rows: Rows = self.render_rows(width, gutter(width)).into();
                *cache = Some((width, Arc::clone(&rows)));
                rows
            }
        }
    }

    fn render_rows(&self, width: usize, gutter: usize) -> Vec<Line<'static>> {
        let gap = (self.gap && width > 0).then(Line::default);
        let name = self
            .speaker
            .as_ref()
            .filter(|_| width > 0)
            .map(|speaker| speaker.line(gutter));
        gap.into_iter()
            .chain(name)
            .chain(self.entry.render_rows(width, gutter))
            .collect()
    }

    /// How each of `rows`, which are in a pane `width` wide, joins the one
    /// before it; see [`selection::joins`].
    fn joins(&self, rows: &[String], width: usize) -> Vec<Option<String>> {
        if rows.len() > MAX_JOINED_ROWS {
            return vec![None; rows.len()];
        }
        let gutter = gutter(width);
        let text = |row: &str| selection::slice(row, (gutter, usize::MAX));
        let rows: Vec<_> = rows.iter().map(|row| text(row)).collect();
        let lines: Vec<_> = self
            .render_rows(UNWRAPPED_COLUMNS, gutter)
            .iter()
            .map(|row| text(&row_text(row)))
            .collect();
        selection::joins(&rows, &lines)
    }
}

/// Clicks on one place, close together in time.
#[derive(Debug, Clone, Copy)]
struct Clicks {
    at: Point,
    last: Instant,
    count: u8,
}

#[derive(Debug, Default)]
pub struct Chat {
    /// What the transcript opens with until its oldest messages are dropped.
    header: Rows,
    /// The name of the agent, once its backend is known.
    agent: Option<String>,
    entries: VecDeque<Slot>,
    /// Text bytes held by `entries`.
    bytes: usize,
    dropped: bool,
    /// First visible row while the user is scrolled up; `None` follows the newest row.
    top: Cell<Option<usize>>,
    /// The highest `top` of the last draw, which scrolling measures from.
    max_top: Cell<usize>,
    wraps: Cell<usize>,
    /// Entries ever added, and how many of them the user saw the end of.
    added: usize,
    seen: Cell<usize>,
    /// Where the last draw put the transcript, its first row, and the jump button.
    view: Cell<Rect>,
    first_row: Cell<usize>,
    jump: Cell<Option<Rect>>,
    selection: Option<Selection>,
    /// The width the selected rows were wrapped at; at another width they are gone.
    selection_width: u16,
    /// The left button is down after a press on the transcript.
    dragging: bool,
    clicks: Option<Clicks>,
}

impl Chat {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_user(&mut self, text: impl Into<String>) {
        self.push(Entry::User(text.into()));
        self.follow();
    }

    /// Adds a notice. Text that holds a provider's JSON error is shortened to
    /// the provider's message, with the whole text behind Ctrl+E.
    pub fn push_notice(&mut self, text: impl Into<String>) {
        let text = text.into();
        match provider_error(&text) {
            Some(error) => self.push_error(error.short.clone(), &error),
            None => self.push(Entry::Notice(text)),
        }
    }

    /// Adds an error as `line`, with all of `error` behind a key when it has more.
    fn push_error(&mut self, line: String, error: &ErrorText) {
        self.push(Entry::Error {
            line,
            full: error.expandable().then(|| error.full.clone()),
            expanded: false,
        });
    }

    /// Expands the newest error, or folds it again.
    pub fn toggle_error(&mut self) {
        let newest = self
            .entries
            .iter_mut()
            .rev()
            .find(|slot| matches!(slot.entry, Entry::Error { full: Some(_), .. }));
        if let Some(Slot {
            entry: Entry::Error { expanded, .. },
            wrapped,
            ..
        }) = newest
        {
            *expanded = !*expanded;
            *wrapped.get_mut() = None;
            self.clear_selection();
        }
    }

    /// Draws every message again, for other colors.
    pub fn restyle(&mut self) {
        for slot in &mut self.entries {
            *slot.wrapped.get_mut() = None;
        }
    }

    /// Adds the line that says how a turn ended.
    pub fn push_settled(&mut self, line: String) {
        self.push(Entry::Settled(line));
    }

    /// Lists every call of the newest group too long to show whole, or cuts it again.
    pub fn toggle_work(&mut self) {
        let newest = self.entries.iter_mut().rev().find(|slot| {
            matches!(&slot.entry, Entry::Work { calls, .. } if calls.len() > MAX_LISTED_CALLS)
        });
        if let Some(Slot {
            entry: Entry::Work { expanded, .. },
            wrapped,
            ..
        }) = newest
        {
            *expanded = !*expanded;
            *wrapped.get_mut() = None;
            self.clear_selection();
        }
    }

    /// Shows a call that started, or how one ended.
    fn apply_call(&mut self, call: Call) {
        let known = self.entries.iter_mut().rev().find_map(|slot| {
            let Entry::Work { calls, .. } = &mut slot.entry else {
                return None;
            };
            let known = calls.iter_mut().find(|known| known.id == call.id)?;
            Some((known, slot.wrapped.get_mut()))
        });
        if let Some((known, wrapped)) = known {
            known.status = call.status;
            *wrapped = None;
            return;
        }
        if let Some(Slot {
            entry: Entry::Work { calls, .. },
            wrapped,
            ..
        }) = self.entries.back_mut()
        {
            self.bytes += call.id.len() + call.tool.len() + call.target.len();
            calls.push(call);
            *wrapped.get_mut() = None;
            self.trim();
            return;
        }
        self.push(Entry::Work {
            calls: vec![call],
            expanded: false,
        });
    }

    /// Forgets everything shown, for a different session.
    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// Streamed text extends the message of its turn; crashes and interruptions
    /// leave a notice; every other event has nothing to show.
    pub fn apply(&mut self, event: &Event) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        self.apply_at(event, now);
    }

    /// [`Self::apply`] with the time in seconds since the Unix epoch.
    pub fn apply_at(&mut self, event: &Event, now: u64) {
        match event {
            Event::StreamDelta { turn_id, text, .. } => match self.entries.back_mut() {
                Some(Slot {
                    entry: Entry::Assistant { turn, text: shown },
                    wrapped,
                    ..
                }) if turn == turn_id => {
                    shown.push_str(text);
                    *wrapped.get_mut() = None;
                    self.bytes += text.len();
                    self.trim();
                }
                _ => self.push(Entry::Assistant {
                    turn: turn_id.clone(),
                    text: text.clone(),
                }),
            },
            Event::BackendCrashed {
                exit_code,
                will_restart,
                detail,
                ..
            } => {
                let mut line = match exit_code {
                    Some(code) => format!("backend crashed (exit {code})"),
                    None => "backend crashed".to_owned(),
                };
                // The last line is the reason, or the provider's message in it;
                // earlier lines are usually a banner, kept behind the key.
                let error = detail
                    .as_deref()
                    .map(summarize)
                    .filter(|error| !error.short.is_empty());
                if let Some(error) = &error {
                    line.push_str(": ");
                    line.push_str(&error.short);
                }
                if *will_restart {
                    line.push_str(", restarting");
                }
                match error {
                    Some(error) => self.push_error(line, &error),
                    None => self.push(Entry::Notice(line)),
                }
            }
            Event::UsageLimit {
                window, reset_at, ..
            } => {
                let remaining = reset_at.map(|at| Duration::from_secs(at.saturating_sub(now)));
                self.push(Entry::Warning(usage_limit_text(*window, remaining)));
            }
            Event::Account {
                billing: AccountBilling::ApiKey,
                ..
            } => self.push(Entry::Warning(API_BILLING_WARNING.to_owned())),
            Event::ToolCall {
                id,
                name,
                summary,
                status,
                ..
            } => self.apply_call(Call {
                id: id.clone(),
                tool: capitalized(&sanitize_line(name)),
                target: sanitize_line(summary.as_ref().unwrap_or(name)),
                status: *status,
            }),
            Event::TurnInterrupted { .. } => {
                self.push(Entry::Notice("turn interrupted".to_owned()));
            }
            _ => {}
        }
    }

    fn push(&mut self, entry: Entry) {
        self.bytes += entry.text_len();
        let gap = self
            .entries
            .back()
            .is_some_and(|last| !(last.entry.is_aside() && entry.is_aside()));
        let speaker = self.new_speaker(&entry);
        self.entries.push_back(Slot::new(entry, gap, speaker));
        self.added += 1;
        self.trim();
    }

    /// Who `entry` is from, when the message before it is from someone else. A
    /// message of the user is always named.
    fn new_speaker(&self, entry: &Entry) -> Option<Speaker> {
        match entry {
            Entry::User(_) => return Some(Speaker::User),
            Entry::Assistant { .. } | Entry::Work { .. } => {}
            _ => return None,
        }
        let goes_on = self
            .entries
            .iter()
            .rev()
            .find_map(|slot| match slot.entry {
                Entry::Assistant { .. } | Entry::Work { .. } => Some(true),
                Entry::User(_) | Entry::Settled(_) => Some(false),
                _ => None,
            })
            .unwrap_or(false);
        let name = || self.agent.clone().unwrap_or_else(|| AGENT.to_owned());
        (!goes_on).then(|| Speaker::Agent(name()))
    }

    /// Names the agent of the messages that come from now on.
    pub fn set_agent(&mut self, name: &str) {
        self.agent = Some(name.to_owned());
    }

    fn trim(&mut self) {
        while self.entries.len() > 1 && (self.entries.len() > MAX_ENTRIES || self.bytes > MAX_BYTES)
        {
            if let Some(oldest) = self.entries.pop_front() {
                self.bytes -= oldest.entry.text_len();
                self.drop_rows(&oldest);
            }
        }
    }

    /// Keeps a scrolled view on its rows when `oldest` leaves the top.
    fn drop_rows(&mut self, oldest: &Slot) {
        self.clear_selection();
        let gone = oldest
            .wrapped
            .borrow()
            .as_ref()
            .map_or(0, |(_, rows)| rows.len());
        let before = self.leading().len() + gone;
        self.dropped = true;
        let after = self.leading().len();
        if let Some(top) = self.top.get() {
            self.top.set(Some((top + after).saturating_sub(before)));
        }
    }

    /// The rows before the first entry.
    fn leading(&self) -> Rows {
        if !self.dropped {
            return Arc::clone(&self.header);
        }
        wrap_rows(DROPPED_MARKER, usize::from(self.view.get().width))
            .into_iter()
            .map(|row| Line::styled(row, theme::quiet()))
            .collect()
    }

    /// Opens the transcript with `header`.
    pub fn set_header(&mut self, header: Vec<Line<'static>>) {
        self.header = header.into();
    }

    /// Entries ever added, which tells a caller whether it added one.
    #[must_use]
    pub fn added(&self) -> usize {
        self.added
    }

    /// Shows the newest rows, and the ones that arrive later.
    pub fn follow(&mut self) {
        self.top.set(None);
    }

    /// Half the rows of the last draw, for a page key.
    #[must_use]
    pub fn half_page(&self) -> usize {
        usize::from(self.view.get().height / 2).max(1)
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.dragging = false;
    }

    /// A press of the left button. A second one in the same place selects the
    /// word there and a third the line.
    pub fn press(&mut self, at: Position, now: Instant) {
        self.clear_selection();
        if self.jump.get().is_some_and(|button| button.contains(at)) {
            self.follow();
            return;
        }
        if !self.view.get().contains(at) {
            return;
        }
        let point = self.point(at);
        let count = match self.clicks {
            Some(clicks)
                if clicks.at == point
                    && clicks.count < LINE_CLICKS
                    && now.duration_since(clicks.last) <= MULTI_CLICK_WINDOW =>
            {
                clicks.count + 1
            }
            _ => 1,
        };
        self.clicks = Some(Clicks {
            at: point,
            last: now,
            count,
        });
        self.dragging = true;
        self.selection_width = self.view.get().width;
        self.selection = match count {
            WORD_CLICKS => self.word_at(point),
            LINE_CLICKS => self.line_at(point),
            _ => None,
        };
        if self.top.get().is_none() {
            self.top.set(Some(self.first_row.get()));
        }
    }

    /// The mouse moved with the button down. Past an edge the view scrolls.
    pub fn drag(&mut self, at: Position) {
        if !self.dragging {
            return;
        }
        let view = self.view.get();
        if at.y < view.y {
            self.scroll_up(1);
        } else if at.y >= view.bottom() {
            self.scroll_down(1);
        }
        let head = self.point(at);
        let start = self.clicks.map_or(head, |clicks| clicks.at);
        let anchor = self.selection.map_or(start, |selection| selection.anchor);
        self.selection =
            (self.selection.is_some() || head != start).then_some(Selection { anchor, head });
    }

    /// The button came up. Returns the selected text, if there is any.
    pub fn release(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.dragging) {
            return None;
        }
        if self.top.get() == Some(self.max_top.get()) {
            self.follow();
        }
        let text = self.selected_text()?;
        (!text.trim().is_empty()).then_some(text)
    }

    /// The cell of the text drawn at `at`, or the nearest one.
    fn point(&self, at: Position) -> Point {
        let view = self.view.get();
        let row =
            at.y.saturating_sub(view.y)
                .min(view.height.saturating_sub(1));
        let column =
            at.x.saturating_sub(view.x)
                .min(view.width.saturating_sub(1));
        Point {
            row: self.first_row.get() + usize::from(row),
            column: usize::from(column),
        }
    }

    /// The text of the rows of the entry that holds `row`, how they join, and
    /// the number of its first row.
    fn entry_rows(&self, row: usize) -> Option<(usize, Vec<String>, Vec<Option<String>>)> {
        let mut first = self.leading().len();
        for slot in &self.entries {
            let rows = slot.rows(usize::from(self.view.get().width), &self.wraps);
            if (first..first + rows.len()).contains(&row) {
                let texts: Vec<_> = rows.iter().map(row_text).collect();
                let joins = slot.joins(&texts, usize::from(self.view.get().width));
                return Some((first, texts, joins));
            }
            first += rows.len();
        }
        None
    }

    fn word_at(&self, point: Point) -> Option<Selection> {
        let (first, texts, _) = self.entry_rows(point.row)?;
        let (start, end) = selection::word_columns(&texts[point.row - first], point.column)?;
        Some(Selection {
            anchor: Point {
                column: start,
                ..point
            },
            head: Point {
                column: end,
                ..point
            },
        })
    }

    /// The line at `point` with all the rows it wraps to.
    fn line_at(&self, point: Point) -> Option<Selection> {
        let (first, texts, joins) = self.entry_rows(point.row)?;
        let at = point.row - first;
        let start = (0..=at).rev().find(|&row| joins[row].is_none())?;
        let end = (at + 1..texts.len())
            .find(|&row| joins[row].is_none())
            .unwrap_or(texts.len())
            - 1;
        Some(Selection {
            anchor: Point {
                row: first + start,
                column: 0,
            },
            head: Point {
                row: first + end,
                column: texts[end].width().saturating_sub(1),
            },
        })
    }

    fn selected_text(&self) -> Option<String> {
        let selection = self.selection?;
        if self.selection_width != self.view.get().width {
            return None;
        }
        let (start, end) = selection.ordered();
        let gutter = gutter(usize::from(self.selection_width));
        let mut out = String::new();
        let first_row = start.row.max(self.leading().len());
        let mut row = first_row;
        while row <= end.row {
            let Some((first, texts, joins)) = self.entry_rows(row) else {
                break;
            };
            for (at, text) in texts.iter().enumerate().skip(row - first) {
                let Some((from, to)) = selection.columns(first + at) else {
                    break;
                };
                if first + at > first_row {
                    out.push_str(joins[at].as_deref().unwrap_or("\n"));
                }
                out.push_str(selection::slice(text, (from.max(gutter), to)).trim_end());
            }
            row = first + texts.len();
        }
        Some(out)
    }

    /// Draws the button that leads back to the newest rows.
    fn render_jump(&self, frame: &mut Frame, area: Rect) {
        let label = match self.added - self.seen.get() {
            0 => format!(" Jump to latest  {JUMP_KEY} "),
            1 => format!(" 1 new message  {JUMP_KEY} "),
            count => format!(" {count} new messages  {JUMP_KEY} "),
        };
        let width = u16::try_from(label.width()).unwrap_or(u16::MAX);
        if area.height < JUMP_MIN_ROWS || area.width < width {
            return;
        }
        let button = Rect {
            x: area.x + (area.width - width) / 2,
            y: area.bottom() - 1,
            width,
            height: 1,
        };
        frame.render_widget(Paragraph::new(label).style(theme::button()), button);
        self.jump.set(Some(button));
    }

    /// Moves the view toward older rows. The first move pins the view to the
    /// rows on screen, so rows that arrive later do not shift it.
    pub fn scroll_up(&mut self, lines: usize) {
        let top = self.top.get().unwrap_or_else(|| self.max_top.get());
        self.top.set(Some(top.saturating_sub(lines)));
    }

    /// Moves toward newer rows; reaching the newest ones follows them again.
    pub fn scroll_down(&mut self, lines: usize) {
        if let Some(top) = self.top.get() {
            let top = top.saturating_add(lines);
            self.top.set((top < self.max_top.get()).then_some(top));
        }
    }

    /// Draws the newest rows that fit, or the pinned ones when scrolled up.
    pub fn render(&self, frame: &mut Frame, area: Rect) {
        let width = usize::from(area.width);
        let height = usize::from(area.height);
        self.view.set(area);
        self.jump.set(None);
        let blocks: Vec<Rows> = std::iter::once(self.leading())
            .chain(
                self.entries
                    .iter()
                    .map(|slot| slot.rows(width, &self.wraps)),
            )
            .collect();
        let total: usize = blocks.iter().map(|block| block.len()).sum();
        let max_top = total.saturating_sub(height);
        self.max_top.set(max_top);
        let top = match self.top.get() {
            Some(top) if top < max_top || (self.dragging && top == max_top) => top,
            _ => {
                self.top.set(None);
                max_top
            }
        };
        self.first_row.set(top);
        if top == max_top {
            self.seen.set(self.added);
        }
        let lines: Vec<Line> = blocks
            .iter()
            .flat_map(|block| block.iter())
            .skip(top)
            .take(height)
            .cloned()
            .collect();
        let widths: Vec<_> = lines.iter().map(Line::width).collect();
        for (row, line) in area.rows().zip(&lines) {
            frame.buffer_mut().set_style(row, line.style);
        }
        frame.render_widget(Paragraph::new(lines), area);
        self.render_selection(frame, area, &widths);
        if top < max_top {
            self.render_jump(frame, area);
        }
    }

    /// Marks the selected text of the rows on screen, which are `widths` wide.
    fn render_selection(&self, frame: &mut Frame, area: Rect, widths: &[usize]) {
        let Some(selection) = self
            .selection
            .filter(|_| self.selection_width == area.width)
        else {
            return;
        };
        for ((y, row), width) in area.rows().zip(self.first_row.get()..).zip(widths) {
            if let Some((first, last)) = selection.columns(row) {
                let end = last.saturating_add(1).min(*width);
                let to_u16 = |columns: usize| u16::try_from(columns).unwrap_or(u16::MAX);
                let selected = Rect {
                    x: y.x + to_u16(first),
                    width: to_u16(end.saturating_sub(first)),
                    ..y
                };
                frame
                    .buffer_mut()
                    .set_style(selected, Style::default().add_modifier(Modifier::REVERSED));
            }
        }
    }
}

/// Splits `text` into rows no wider than `width` display columns, between words
/// where it can, measuring whole grapheme clusters so emoji sequences are never cut. A cluster wider
/// than `width` gets a row of its own so the split always makes progress.
/// Tabs become spaces and other control characters are dropped, so model
/// output can never reach the terminal as an escape sequence.
fn wrap_rows(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let line = printable(line);
        let mut row = String::new();
        let mut used = 0;
        for cluster in line.graphemes(true) {
            let columns = cluster.width();
            if used + columns > width && !row.is_empty() {
                if cluster == " " {
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                    continue;
                }
                let word = row.rfind(' ').map_or(0, |space| space + 1);
                let only_indent = row[..word].trim().is_empty();
                let rest = row.split_off(if only_indent { row.len() } else { word });
                rows.push(row.trim_end().to_owned());
                used = rest.width();
                row = rest;
            }
            row.push_str(cluster);
            used += columns;
        }
        rows.push(row);
    }
    rows
}

fn printable(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for ch in line.chars() {
        match ch {
            '\t' => out.extend(std::iter::repeat_n(' ', TAB_WIDTH)),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use coda_protocol::types::{SessionId, TurnId};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::test_support::screen;

    const WIDTH: u16 = 20;
    const HEIGHT: u16 = 4;

    fn delta(turn: &str, text: &str) -> Event {
        Event::StreamDelta {
            session_id: SessionId::new("s-1"),
            turn_id: TurnId::new(turn),
            text: text.to_owned(),
        }
    }

    fn draw(chat: &Chat, width: u16, height: u16) -> String {
        screen(width, height, |frame| chat.render(frame, frame.area()))
    }

    #[test]
    fn streamed_deltas_of_one_turn_join_into_one_message() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.apply(&delta("t-1", "Hel"));
        chat.apply(&delta("t-1", "lo"));

        // Assert
        let shown = draw(&chat, WIDTH, HEIGHT);
        assert!(shown.contains("Hello"), "{shown}");
    }

    #[test]
    fn a_new_turn_starts_a_new_message() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.apply(&delta("t-1", "first"));
        chat.apply(&delta("t-2", "second"));

        // Assert
        let rows: Vec<_> = draw(&chat, WIDTH, HEIGHT)
            .lines()
            .map(|row| row.trim_end().to_owned())
            .collect();
        assert!(rows.contains(&"first".to_owned()), "{rows:?}");
        assert!(rows.contains(&"second".to_owned()), "{rows:?}");
    }

    #[test]
    fn user_text_is_shown_before_the_reply() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.push_user("hi");
        chat.apply(&delta("t-1", "reply"));

        // Assert
        let shown = draw(&chat, WIDTH, HEIGHT);
        let user = shown.find("hi").expect(&shown);
        let reply = shown.find("reply").expect(&shown);
        assert!(user < reply, "{shown}");
    }

    #[test]
    fn a_crash_and_an_interruption_leave_a_notice() {
        for (event, expected) in [
            (
                Event::BackendCrashed {
                    session_id: SessionId::new("s-1"),
                    exit_code: Some(2),
                    will_restart: false,
                    detail: None,
                },
                "backend crashed (exit 2)",
            ),
            (
                Event::BackendCrashed {
                    session_id: SessionId::new("s-1"),
                    exit_code: Some(1),
                    will_restart: false,
                    detail: Some("banner\nno repo".to_owned()),
                },
                "backend crashed (exit 1): no repo",
            ),
            (
                Event::TurnInterrupted {
                    session_id: SessionId::new("s-1"),
                    turn_id: TurnId::new("t-1"),
                    cause: None,
                },
                "turn interrupted",
            ),
        ] {
            // Arrange
            let mut chat = Chat::new();

            // Act
            chat.apply(&event);

            // Assert
            let shown = draw(&chat, 40, HEIGHT);
            assert!(shown.contains(expected), "{shown}");
        }
    }

    const PROVIDER_ERROR: &str =
        r#"API Error: 400 {"type":"error","error":{"message":"max_tokens is too large"}}"#;

    fn crashed_with(detail: &str) -> Event {
        Event::BackendCrashed {
            session_id: SessionId::new("s-1"),
            exit_code: Some(1),
            will_restart: false,
            detail: Some(detail.to_owned()),
        }
    }

    #[test]
    fn a_crash_shows_the_providers_message_and_the_key_to_see_the_rest() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.apply(&crashed_with(&format!("banner\n{PROVIDER_ERROR}")));

        // Assert
        let shown = draw(&chat, 120, HEIGHT);
        assert!(
            shown.contains("backend crashed (exit 1): API Error: 400 max_tokens is too large"),
            "{shown}"
        );
        assert!(shown.contains(ctrl!("(", "E", " to expand)")), "{shown}");
        assert!(!shown.contains("invalid_request"), "{shown}");
        assert!(!shown.contains("banner"), "{shown}");
    }

    #[test]
    fn expanding_an_error_shows_all_of_it_and_a_second_press_folds_it_again() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&crashed_with(&format!("banner\n{PROVIDER_ERROR}")));

        // Act
        chat.toggle_error();
        let open = draw(&chat, 120, HEIGHT);
        chat.toggle_error();
        let closed = draw(&chat, 120, HEIGHT);

        // Assert
        assert!(open.contains("banner"), "{open}");
        assert!(open.contains(r#""type":"error""#), "{open}");
        assert!(!open.contains(ctrl!("(", "E", " to expand)")), "{open}");
        assert!(!closed.contains("banner"), "{closed}");
    }

    #[test]
    fn a_crash_with_a_short_plain_reason_has_nothing_to_expand() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.apply(&crashed_with("no repo"));
        chat.toggle_error();

        // Assert
        let shown = draw(&chat, 80, HEIGHT);
        assert!(
            shown.contains("backend crashed (exit 1): no repo"),
            "{shown}"
        );
        assert!(!shown.contains(ctrl!("", "E", "")), "{shown}");
    }

    #[test]
    fn a_notice_that_holds_a_providers_error_is_shortened_and_other_notices_are_not() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.push_notice(format!("cannot send the message: {PROVIDER_ERROR}"));
        chat.push_notice("line one\nline two");

        // Assert
        let shown = draw(&chat, 100, HEIGHT);
        assert!(
            shown.contains("cannot send the message: API Error: 400 max_tokens is too large"),
            "{shown}"
        );
        assert!(shown.contains("line one"), "{shown}");
        assert!(shown.contains("line two"), "{shown}");
    }

    fn usage_limit(reset_at: Option<u64>) -> Event {
        Event::UsageLimit {
            session_id: SessionId::new("s-1"),
            turn_id: TurnId::new("t-1"),
            window: coda_protocol::events::UsageWindowKind::FiveHour,
            reset_at,
        }
    }

    #[test]
    fn a_usage_limit_is_a_warning_that_says_when_the_window_resets() {
        // Arrange
        let mut chat = Chat::new();
        let now = 1_000_000;

        // Act
        chat.apply_at(&usage_limit(Some(now + 2 * 3600 + 15 * 60)), now);
        chat.apply_at(&usage_limit(None), now);

        // Assert
        let shown = draw(&chat, 100, HEIGHT);
        assert!(
            shown.contains("warning: usage limit reached: five-hour window, resets in 2h 15m"),
            "{shown}"
        );
        assert!(
            shown.contains("warning: usage limit reached: five-hour window, reset time unknown"),
            "{shown}"
        );
    }

    fn account(billing: coda_protocol::events::AccountBilling) -> Event {
        Event::Account {
            session_id: SessionId::new("s-1"),
            billing,
            plan: None,
        }
    }

    #[test]
    fn an_api_key_login_is_a_warning_and_a_subscription_says_nothing() {
        // Arrange
        use coda_protocol::events::AccountBilling;
        let mut chat = Chat::new();

        // Act
        chat.apply_at(&account(AccountBilling::Subscription), 0);
        let quiet = draw(&chat, 100, HEIGHT);
        chat.apply_at(&account(AccountBilling::ApiKey), 0);

        // Assert
        assert!(!quiet.contains("warning"), "{quiet}");
        let shown = draw(&chat, 100, HEIGHT);
        assert!(
            shown.contains("warning: this session bills API rates, not your subscription"),
            "{shown}"
        );
    }

    #[test]
    fn a_reset_time_in_the_past_says_the_window_has_reset() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.apply_at(&usage_limit(Some(10)), 1_000);

        // Assert
        let shown = draw(&chat, 100, HEIGHT);
        assert!(shown.contains("the window has reset"), "{shown}");
    }

    #[test]
    fn events_without_text_do_not_change_the_transcript() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.apply(&Event::Result {
            session_id: SessionId::new("s-1"),
            turn_id: TurnId::new("t-1"),
            is_error: false,
        });

        // Assert
        assert_eq!(draw(&chat, WIDTH, HEIGHT).trim(), "");
    }

    fn call(id: &str, tool: &str, summary: &str, status: ToolCallStatus) -> Event {
        Event::ToolCall {
            session_id: SessionId::new("s-1"),
            turn_id: TurnId::new("t-1"),
            id: id.to_owned(),
            name: tool.to_owned(),
            summary: Some(summary.to_owned()),
            status,
        }
    }

    fn shown_rows(chat: &Chat) -> Vec<String> {
        draw(chat, 60, 20)
            .lines()
            .map(|row| row.trim_end().to_owned())
            .filter(|row| !row.is_empty())
            .collect()
    }

    #[test]
    fn calls_in_a_row_line_up_under_the_name_of_the_agent() {
        // Arrange
        let mut chat = Chat::new();
        chat.set_agent("Claude");

        // Act
        chat.apply(&call("1", "Bash", "cargo test", ToolCallStatus::Started));
        chat.apply(&call("2", "Grep", "TODO", ToolCallStatus::Succeeded));
        chat.apply(&call("3", "Read", "a.rs", ToolCallStatus::Failed));
        chat.apply(&call("4", "WebFetch", "docs", ToolCallStatus::Succeeded));

        // Assert
        assert_eq!(
            shown_rows(&chat),
            [
                "  Claude",
                "  Bash      cargo test",
                "  Grep      TODO",
                "  Read      a.rs (failed)",
                "  WebFetch  docs",
            ]
        );
    }

    #[test]
    fn a_call_that_ends_keeps_its_row() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&call("1", "Bash", "ls", ToolCallStatus::Started));

        // Act
        chat.apply(&call("1", "Bash", "ls", ToolCallStatus::Succeeded));

        // Assert
        assert_eq!(shown_rows(&chat), ["  Coda", "  Bash  ls"]);
    }

    #[test]
    fn each_speaker_is_named_once_until_the_other_one_speaks() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.push_user("hi");
        chat.apply(&delta("t-1", "Hello."));
        chat.apply(&call("1", "read", "a.rs", ToolCallStatus::Succeeded));
        chat.apply(&delta("t-1", "Done."));
        chat.push_user("thanks");

        // Assert
        assert_eq!(
            shown_rows(&chat),
            [
                "  You",
                "  hi",
                "  Coda",
                "  Hello.",
                "  Read  a.rs",
                "  Done.",
                "  You",
                "  thanks",
            ]
        );
    }

    #[test]
    fn a_long_group_counts_the_rest_until_it_is_expanded() {
        // Arrange
        let mut chat = Chat::new();
        for n in 0..8 {
            let file = format!("{n}.rs");
            chat.apply(&call(&file, "Read", &file, ToolCallStatus::Succeeded));
        }

        // Act
        let cut = shown_rows(&chat);
        chat.toggle_work();
        let whole = shown_rows(&chat);

        // Assert
        assert!(cut.last().unwrap().contains("+3 more"), "{cut:?}");
        assert_eq!(whole.last().unwrap(), "  Read  7.rs");
    }

    #[test]
    fn expanding_with_no_long_group_does_nothing() {
        // Arrange
        let mut chat = Chat::new();
        chat.push_user("hi");

        // Act
        chat.toggle_work();

        // Assert
        assert_eq!(shown_rows(&chat), ["  You", "  hi"]);
    }

    #[test]
    fn long_text_wraps_and_the_latest_rows_stay_visible() {
        // Arrange
        let mut chat = Chat::new();
        let text: String = ('a'..='z').collect();

        // Act
        chat.apply(&delta("t-1", &text));

        // Assert
        let shown = draw(&chat, 10, 2);
        assert_eq!(shown, "klmnopqrst\nuvwxyz    ");
    }

    #[test]
    fn scrolling_up_reveals_older_rows_and_is_bounded() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&delta("t-1", "one\ntwo\nthree"));

        // Act
        chat.scroll_up(1);
        let one_up = draw(&chat, 10, 2);
        chat.scroll_up(1000);
        let top = draw(&chat, 10, 2);
        chat.scroll_down(1000);
        let bottom = draw(&chat, 10, 2);

        // Assert
        assert_eq!(one_up, "Coda      \none       ");
        assert_eq!(top, "Coda      \none       ");
        assert_eq!(bottom, "two       \nthree     ");
    }

    #[test]
    fn wrapping_counts_display_columns_not_chars() {
        // Arrange
        let text = "ab\u{4e2d}\u{6587}cd";

        // Act
        let rows = wrap_rows(text, 4);

        // Assert
        assert_eq!(rows, vec!["ab\u{4e2d}", "\u{6587}cd"]);
    }

    #[test]
    fn a_char_wider_than_the_width_still_makes_progress() {
        // Arrange / Act
        let rows = wrap_rows("\u{4e2d}\u{6587}", 1);

        // Assert
        assert_eq!(rows, vec!["\u{4e2d}", "\u{6587}"]);
    }

    fn assert_fits(text: &str, width: usize) {
        for row in wrap_rows(text, width) {
            assert!(row.width() <= width, "{row:?} wider than {width}");
        }
    }

    #[test]
    fn tabs_expand_to_spaces_before_wrapping() {
        // Arrange / Act
        let rows = wrap_rows("\tfn main()", 80);

        // Assert
        assert_eq!(rows, vec![format!("{}fn main()", " ".repeat(TAB_WIDTH))]);
        assert_fits("\t\t\tindented code\twith tabs", 7);
    }

    #[test]
    fn grapheme_clusters_never_exceed_the_width() {
        // Arrange
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let heart = "\u{2764}\u{fe0f}";
        let texts = [
            family.repeat(6),
            heart.repeat(9),
            format!("a{heart}{family}b"),
        ];

        // Act / Assert
        for text in &texts {
            for width in [2, 3, 5, 8] {
                assert_fits(text, width);
            }
        }
        assert_eq!(wrap_rows(&family.repeat(3), 4).len(), 2);
    }

    #[test]
    fn model_control_sequences_render_as_inert_text() {
        // Arrange
        let mut chat = Chat::new();
        let hostile = "\x1b[2J\x1b]0;pwned\x07\x1b]8;;http://x\x1b\\link\u{9b}31m\r\x08\x7f ok";

        // Act
        chat.apply(&delta("t-1", hostile));
        let mut terminal = Terminal::new(TestBackend::new(60, 4)).unwrap();
        terminal
            .draw(|frame| chat.render(frame, frame.area()))
            .unwrap();

        // Assert
        let cells = terminal.backend().buffer().content();
        assert!(
            cells
                .iter()
                .all(|cell| !cell.symbol().chars().any(char::is_control))
        );
        let shown = draw(&chat, 60, 4);
        assert!(shown.contains("ok") && shown.contains("link"), "{shown}");
    }

    #[test]
    fn old_entries_are_dropped_past_the_entry_cap_with_a_marker() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        for n in 0..MAX_ENTRIES + 5 {
            chat.push_user(format!("m{n}"));
        }

        // Assert
        assert_eq!(chat.entries.len(), MAX_ENTRIES);
        let bottom = draw(&chat, 30, 2);
        assert!(
            bottom.contains(&format!("m{}", MAX_ENTRIES + 4)),
            "{bottom}"
        );
        chat.scroll_up(usize::MAX);
        let top = draw(&chat, 30, 4);
        assert!(top.starts_with(DROPPED_MARKER), "{top}");
        assert!(top.contains("m5"), "{top}");
        assert!(!top.contains("m4 "), "{top}");
    }

    #[test]
    fn old_entries_are_dropped_past_the_byte_cap_but_the_newest_is_kept() {
        // Arrange
        let mut chat = Chat::new();
        let big = "x".repeat(MAX_BYTES / 2 + 1);

        // Act
        chat.apply(&delta("t-1", &big));
        chat.apply(&delta("t-2", &big));
        chat.apply(&delta("t-3", &big));

        // Assert
        assert_eq!(chat.entries.len(), 1);
        assert!(chat.bytes <= big.len());
    }

    #[test]
    fn redrawing_an_unchanged_transcript_does_not_wrap_again() {
        // Arrange
        let mut chat = Chat::new();
        chat.push_user("hello");
        chat.apply(&delta("t-1", "world"));
        draw(&chat, 20, 4);
        let first = chat.wraps.get();

        // Act
        draw(&chat, 20, 4);
        let unchanged = chat.wraps.get();
        chat.apply(&delta("t-1", "!"));
        draw(&chat, 20, 4);
        let one_changed = chat.wraps.get();
        draw(&chat, 10, 4);

        // Assert
        assert_eq!(first, 2);
        assert_eq!(unchanged, first);
        assert_eq!(one_changed, first + 1);
        assert_eq!(chat.wraps.get(), one_changed + 2);
    }

    #[test]
    fn a_scrolled_view_stays_put_while_new_rows_stream_in() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&delta("t-1", "a\nb\nc\nd\ne"));
        draw(&chat, 10, 2);
        chat.scroll_up(1);
        let before = draw(&chat, 10, 2);

        // Act
        chat.apply(&delta("t-1", "\nf\ng"));
        let anchored = draw(&chat, 10, 2);
        chat.scroll_down(usize::MAX);
        let bottom = draw(&chat, 10, 2);
        chat.apply(&delta("t-1", "\nh"));
        let following = draw(&chat, 10, 2);

        // Assert
        assert_eq!(before, "c         \nd         ");
        assert_eq!(anchored, before);
        assert_eq!(bottom, "f         \ng         ");
        assert_eq!(following, "g         \nh         ");
    }

    #[test]
    fn blank_lines_are_kept_and_zero_width_yields_nothing() {
        // Arrange / Act / Assert
        assert_eq!(wrap_rows("a\n\nb", 5), vec!["a", "", "b"]);
        assert_eq!(wrap_rows("abc", 0), Vec::<String>::new());
    }

    #[test]
    fn tiny_and_empty_screens_do_not_panic() {
        // Arrange
        let mut chat = Chat::new();
        let empty = draw(&chat, 1, 1);
        chat.push_user("hello wide \u{4e2d}\u{6587} world");
        chat.apply(&delta("t-1", &"x".repeat(500)));

        // Act
        let sizes = [(1, 1), (1, 5), (5, 1), (0, 0), (3, 2)];

        // Assert
        assert_eq!(empty.trim(), "");
        for (width, height) in sizes {
            let _ = draw(&chat, width, height);
        }
    }
    #[test]
    fn streamed_markdown_changes_only_the_reply() {
        // Arrange
        let mut chat = Chat::new();
        chat.push_user("**literal**");
        chat.apply(&delta("t", "**hel"));
        let _ = draw(&chat, 40, HEIGHT);

        // Act
        chat.apply(&delta("t", "lo**"));

        // Assert
        let shown = draw(&chat, 40, HEIGHT);
        assert!(shown.contains("**literal**"));
        assert!(shown.contains("hello") && !shown.contains("**hello**"));
    }

    fn pressed(chat: &mut Chat, x: u16, y: u16, times: usize) -> Option<String> {
        let now = Instant::now();
        for _ in 0..times {
            chat.press(Position::new(x, y), now);
        }
        chat.release()
    }

    #[test]
    fn a_double_click_takes_the_word_and_a_triple_click_the_whole_wrapped_line() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&delta("t-1", "alpha beta gamma delta"));
        let _ = draw(&chat, 12, 5);

        // Act
        let word = pressed(&mut chat, 7, 1, 2);
        chat.clear_selection();
        chat.clicks = None;
        let line = pressed(&mut chat, 7, 1, 3);

        // Assert
        assert_eq!(word.as_deref(), Some("beta"));
        assert_eq!(line.as_deref(), Some("alpha beta gamma delta"));
    }

    #[test]
    fn a_selection_across_messages_keeps_a_line_break_between_them() {
        // Arrange
        let mut chat = Chat::new();
        chat.push_user("hi");
        chat.apply(&delta("t-1", "alpha beta gamma"));
        let _ = draw(&chat, 12, 7);

        // Act
        chat.press(Position::new(0, 1), Instant::now());
        chat.drag(Position::new(4, 6));
        let text = chat.release();

        // Assert
        assert_eq!(text.as_deref(), Some("hi\n\nCoda\nalpha beta gamma"));
    }

    #[test]
    fn a_selection_is_gone_after_the_width_changes() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&delta("t-1", "alpha beta"));
        let _ = draw(&chat, 12, 4);
        chat.press(Position::new(0, 0), Instant::now());
        chat.drag(Position::new(4, 0));

        // Act
        let _ = draw(&chat, 8, 4);

        // Assert
        assert_eq!(chat.release(), None);
    }

    #[test]
    fn dragging_past_the_top_scrolls_and_text_that_arrives_does_not_move_the_rows() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&delta("t-1", "a\nb\nc\nd"));
        let _ = screen(10, 4, |frame| chat.render(frame, Rect::new(0, 2, 10, 2)));

        // Act
        chat.press(Position::new(0, 3), Instant::now());
        chat.drag(Position::new(0, 0));
        chat.apply(&delta("t-1", "\ne\nf"));
        let _ = screen(10, 4, |frame| chat.render(frame, Rect::new(0, 2, 10, 2)));
        let text = chat.release();

        // Assert
        assert_eq!(text.as_deref(), Some("c\nd"));
    }

    #[test]
    fn the_highlight_ends_where_the_text_of_a_row_ends() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&delta("t-1", "ab\ncd"));
        let _ = draw(&chat, 10, 2);
        chat.press(Position::new(1, 0), Instant::now());
        chat.drag(Position::new(5, 1));

        // Act
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(10, 2)).unwrap();
        terminal
            .draw(|frame| chat.render(frame, frame.area()))
            .unwrap();

        // Assert
        let cells = terminal.backend().buffer().content().iter().enumerate();
        let marked: Vec<_> = cells
            .filter(|(_, cell)| cell.modifier.contains(Modifier::REVERSED))
            .map(|(at, _)| at)
            .collect();
        assert_eq!(marked, [1, 10, 11]);
    }

    #[test]
    fn text_that_arrives_during_a_drag_at_the_newest_row_does_not_move_the_rows() {
        // Arrange
        let mut chat = Chat::new();
        chat.apply(&delta("t-1", "a\nb\nc\nd"));
        let _ = draw(&chat, 10, 2);

        // Act
        chat.press(Position::new(0, 0), Instant::now());
        let before = draw(&chat, 10, 2);
        chat.apply(&delta("t-1", "\ne\nf"));
        let during = draw(&chat, 10, 2);

        // Assert
        assert_eq!(during, before);
    }

    #[test]
    fn a_scrolled_view_stays_on_its_rows_when_the_oldest_message_is_dropped() {
        // Arrange
        let mut chat = Chat::new();
        for n in 0..MAX_ENTRIES {
            chat.apply(&delta(&format!("t-{n}"), &format!("m{n}")));
        }
        let _ = draw(&chat, 30, 2);
        chat.scroll_up(10);
        let before = draw(&chat, 30, 2);

        // Act
        chat.apply(&delta("new", "last"));
        chat.apply(&delta("newer", "last"));

        // Assert
        assert_eq!(draw(&chat, 30, 2), before);
    }

    fn rows_of(chat: &Chat, width: u16, height: u16) -> Vec<String> {
        draw(chat, width, height)
            .lines()
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    #[test]
    fn messages_are_set_apart_by_a_blank_row_and_notices_in_a_row_are_not() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.push_user("hi");
        chat.apply(&delta("t-1", "hello"));
        chat.push_notice("one");
        chat.push_notice("two");

        // Assert
        assert_eq!(
            rows_of(&chat, 40, 8),
            [
                "  You", "  hi", "", "  Coda", "  hello", "", "· one", "· two"
            ]
        );
    }

    #[test]
    fn a_wrapped_reply_lines_up_under_the_name() {
        // Arrange
        let mut chat = Chat::new();

        // Act
        chat.apply(&delta("t-1", "alpha beta gamma delta epsilon zeta"));

        // Assert
        assert_eq!(
            rows_of(&chat, 30, 3),
            ["  Coda", "  alpha beta gamma delta", "  epsilon zeta"]
        );
    }

    #[test]
    fn copied_text_leaves_out_the_marks_and_the_indent() {
        // Arrange
        let mut chat = Chat::new();
        chat.push_user("hi");
        chat.apply(&delta("t-1", "alpha beta gamma delta epsilon zeta"));
        let _ = draw(&chat, 30, 6);

        // Act
        chat.press(Position::new(0, 1), Instant::now());
        chat.drag(Position::new(29, 5));
        let copied = chat.release();

        // Assert
        assert_eq!(
            copied.as_deref(),
            Some("hi\n\nCoda\nalpha beta gamma delta epsilon zeta")
        );
    }

    #[test]
    fn plain_text_wraps_between_words() {
        assert_eq!(
            wrap_rows("the quick brown fox", 10),
            ["the quick", "brown fox"]
        );
        assert_eq!(wrap_rows("a abcdefghijkl", 6), ["a", "abcdef", "ghijkl"]);
    }
}
