// SPDX-License-Identifier: Apache-2.0

//! The session picker: an overlay that lists the daemon's sessions, the ones
//! that wait for the user first, narrows them as the user types and resumes the
//! chosen one.

use std::cmp::Reverse;
use std::time::{SystemTime, UNIX_EPOCH};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use aekit::tui::widgets::Window;
use coda_protocol::methods::{SessionAttention, SessionStatus, SessionSummary};
use coda_protocol::types::SessionId;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::permission::sanitize_line;
use crate::status::backend_name;
use crate::theme::{self, PALETTE};

const TITLE: &str = "Sessions";
const KEYS: [(&str, &str); 2] = [("Enter", "resume"), ("Esc", "close")];
const FILTER_MARK: &str = "› ";
const FILTER_HINT: &str = "Type to find a session";
const WAITING_MARK: &str = "!";
const WORKING_MARK: &str = "●";
const IDLE_MARK: &str = "○";
const NO_MATCH: &str = "no session matches";
const NO_MESSAGE: &str = "(no message yet)";
const APPROVAL: &str = "approval needed";
const INPUT: &str = "input needed";
const WORKING: &str = "working";
const IDLE: &str = "idle";
/// Width of the column that names what a session waits for.
const STATE_WIDTH: usize = 15;
/// Widths that fit the longest backend name and age, so the columns line up.
const BACKEND_WIDTH: usize = 11;
const AGE_WIDTH: usize = 8;
const CLIP_MARK: &str = "...";
const CONTENT_WIDTH: u16 = 100;
/// Rows above the list: the filter and a blank one.
const FILTER_ROWS: u16 = 2;
const PAGE_ROWS: usize = 5;
const MS_PER_SECOND: i64 = 1000;
const SECONDS_PER_MINUTE: i64 = 60;
const MINUTES_PER_HOUR: i64 = 60;
const HOURS_PER_DAY: i64 = 24;

/// What a key did to the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// The key only moved or narrowed the list.
    None,
    /// The user closed the picker.
    Close,
    /// The user chose this session.
    Resume(SessionId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: SessionId,
    state: &'static str,
    /// Lower sorts first.
    rank: u8,
    updated_at: i64,
    title: String,
    backend: &'static str,
    age: String,
    /// Lower case text the filter looks in.
    haystack: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picker {
    rows: Vec<Row>,
    filter: String,
    /// Index into the rows the filter keeps.
    selected: usize,
}

/// Milliseconds since the Unix epoch now.
#[must_use]
pub fn now_ms() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

/// How long ago `then_ms` was at `now_ms`, in the largest unit that fits.
fn age_text(now_ms: i64, then_ms: i64) -> String {
    let seconds = now_ms.saturating_sub(then_ms).max(0) / MS_PER_SECOND;
    let minutes = seconds / SECONDS_PER_MINUTE;
    let hours = minutes / MINUTES_PER_HOUR;
    let days = hours / HOURS_PER_DAY;
    if days > 0 {
        format!("{days}d ago")
    } else if hours > 0 {
        format!("{hours}h ago")
    } else if minutes > 0 {
        format!("{minutes}m ago")
    } else {
        "just now".to_owned()
    }
}

/// `text` cut to at most `cells` terminal cells, ending in a mark when cut.
fn clip(text: &str, cells: usize) -> String {
    let width = |ch: char| ch.width().unwrap_or(0);
    if text.chars().map(width).sum::<usize>() <= cells {
        return text.to_owned();
    }
    let room = cells.saturating_sub(CLIP_MARK.len());
    let mut used = 0;
    let mut kept: String = text
        .chars()
        .take_while(|&ch| {
            used += width(ch);
            used <= room
        })
        .collect();
    kept.push_str(CLIP_MARK);
    kept
}

fn row(session: &SessionSummary, now_ms: i64) -> Row {
    let (state, rank) = match (session.attention, session.status) {
        (SessionAttention::Approval, _) => (APPROVAL, 0),
        (SessionAttention::Input, _) => (INPUT, 1),
        (_, SessionStatus::Running) => (WORKING, 2),
        _ => (IDLE, 3),
    };
    let title = session
        .title
        .as_deref()
        .map_or_else(|| NO_MESSAGE.to_owned(), sanitize_line);
    let backend = backend_name(session.backend);
    let cwd = sanitize_line(&session.cwd);
    let haystack = format!("{state} {title} {backend} {cwd} {}", session.id).to_lowercase();
    Row {
        id: session.id.clone(),
        state,
        rank,
        updated_at: session.updated_at,
        title,
        backend,
        age: age_text(now_ms, session.updated_at),
        haystack,
    }
}

impl Picker {
    /// Lists `sessions` as of `now_ms`: approvals first, then questions, then
    /// running sessions, then the rest, each group newest first.
    #[must_use]
    pub fn new(sessions: &[SessionSummary], now_ms: i64) -> Self {
        let mut rows: Vec<Row> = sessions.iter().map(|s| row(s, now_ms)).collect();
        rows.sort_by_key(|r| (r.rank, Reverse(r.updated_at)));
        Self {
            rows,
            filter: String::new(),
            selected: 0,
        }
    }

    /// The rows whose text holds every word typed.
    fn visible(&self) -> Vec<&Row> {
        let wanted = self.filter.to_lowercase();
        let words: Vec<&str> = wanted.split_whitespace().collect();
        self.rows
            .iter()
            .filter(|r| words.iter().all(|word| r.haystack.contains(word)))
            .collect()
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let count = self.visible().len();
        match key.code {
            KeyCode::Esc => return Action::Close,
            KeyCode::Enter => {
                if let Some(chosen) = self.visible().get(self.selected) {
                    return Action::Resume(chosen.id.clone());
                }
            }
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Char('p') if ctrl => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(count.saturating_sub(1)),
            KeyCode::Char('n') if ctrl => {
                self.selected = (self.selected + 1).min(count.saturating_sub(1));
            }
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(PAGE_ROWS),
            KeyCode::PageDown => {
                self.selected = (self.selected + PAGE_ROWS).min(count.saturating_sub(1));
            }
            KeyCode::Backspace => {
                self.filter.pop();
                self.selected = 0;
            }
            KeyCode::Char(ch) if !ctrl && !alt => {
                self.filter.push(ch);
                self.selected = 0;
            }
            _ => {}
        }
        Action::None
    }

    /// A row of the list: what it waits for, its title, and its id, backend and age.
    fn line(row: &Row, selected: bool, width: usize) -> Line<'static> {
        let (mark, state) = match row.state {
            APPROVAL | INPUT => (WAITING_MARK, PALETTE.warn),
            WORKING => (WORKING_MARK, PALETTE.live),
            _ => (IDLE_MARK, PALETTE.inactive),
        };
        let head = format!("{mark} {:<STATE_WIDTH$}  ", row.state);
        let tail = format!(
            "  #{}  {:<BACKEND_WIDTH$}  {:>AGE_WIDTH$}",
            row.id, row.backend, row.age
        );
        let room = width.saturating_sub(head.width() + tail.width());
        let title = clip(&row.title, room);
        let gap = " ".repeat(room.saturating_sub(title.width()));
        let line = Line::from(vec![
            Span::styled(head, theme::ink(state)),
            Span::styled(title, theme::ink(PALETTE.title)),
            Span::styled(gap + &tail, theme::quiet()),
        ]);
        if selected {
            line.style(theme::selected())
        } else {
            line
        }
    }

    pub fn render(&self, frame: &mut Frame, screen: Rect) {
        if screen.width == 0 || screen.height == 0 {
            return;
        }
        let visible = self.visible();
        let wanted = u16::try_from(visible.len().max(1))
            .unwrap_or(u16::MAX)
            .saturating_add(FILTER_ROWS);
        let area = Window::new(TITLE)
            .size(CONTENT_WIDTH, wanted)
            .keys(&KEYS)
            .open(frame, screen, &PALETTE);
        let room = usize::from(area.height.saturating_sub(FILTER_ROWS)).max(1);
        let first = (self.selected + 1).saturating_sub(room);
        let filter = if self.filter.is_empty() {
            Span::styled(FILTER_HINT, theme::quiet())
        } else {
            Span::styled(self.filter.clone(), theme::ink(PALETTE.title))
        };
        let mut lines = vec![
            Line::from(vec![
                Span::styled(FILTER_MARK, theme::ink(PALETTE.hi)),
                filter,
            ]),
            Line::default(),
        ];
        if visible.is_empty() {
            lines.push(Line::from(NO_MATCH));
        }
        for (at, row) in visible.iter().enumerate().skip(first).take(room) {
            lines.push(Self::line(
                row,
                at == self.selected,
                usize::from(area.width),
            ));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use coda_protocol::types::BackendKind;
    use crossterm::event::KeyEventState;

    use super::*;
    use crate::test_support::screen;

    const NOW: i64 = 10_000_000_000;

    fn summary(
        id: &str,
        title: Option<&str>,
        status: SessionStatus,
        attention: SessionAttention,
        ago_ms: i64,
    ) -> SessionSummary {
        SessionSummary {
            id: SessionId::new(id),
            backend: BackendKind::Faux,
            cwd: "/work/repo".to_owned(),
            created_at: NOW - ago_ms,
            updated_at: NOW - ago_ms,
            status,
            attention,
            title: title.map(str::to_owned),
            pull_requests: Vec::new(),
        }
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn press(code: KeyCode) -> KeyEvent {
        key(code, KeyModifiers::NONE)
    }

    fn type_text(picker: &mut Picker, text: &str) {
        for ch in text.chars() {
            assert_eq!(picker.handle_key(press(KeyCode::Char(ch))), Action::None);
        }
    }

    fn ids(picker: &Picker) -> Vec<String> {
        picker
            .visible()
            .iter()
            .map(|r| r.id.as_str().to_owned())
            .collect()
    }

    fn mixed() -> Picker {
        Picker::new(
            &[
                summary(
                    "1",
                    Some("old done"),
                    SessionStatus::Idle,
                    SessionAttention::None,
                    900_000,
                ),
                summary(
                    "2",
                    Some("running now"),
                    SessionStatus::Running,
                    SessionAttention::None,
                    5_000,
                ),
                summary(
                    "3",
                    Some("asked a question"),
                    SessionStatus::Running,
                    SessionAttention::Input,
                    60_000,
                ),
                summary(
                    "4",
                    Some("needs a yes"),
                    SessionStatus::Running,
                    SessionAttention::Approval,
                    120_000,
                ),
                summary(
                    "5",
                    None,
                    SessionStatus::Idle,
                    SessionAttention::None,
                    10_000,
                ),
                summary(
                    "6",
                    Some("older approval"),
                    SessionStatus::Idle,
                    SessionAttention::Approval,
                    300_000,
                ),
            ],
            NOW,
        )
    }

    #[test]
    fn sessions_are_ordered_by_what_they_wait_for_then_newest_first() {
        // Arrange / Act
        let picker = mixed();

        // Assert
        assert_eq!(ids(&picker), ["4", "6", "3", "2", "5", "1"]);
    }

    #[test]
    fn a_long_title_is_cut_so_the_backend_and_age_stay_in_view() {
        // Arrange
        let long = "w".repeat(80);
        let wide = "\u{4e2d}".repeat(40);
        let picker = Picker::new(
            &[
                summary(
                    "1",
                    Some(&long),
                    SessionStatus::Idle,
                    SessionAttention::None,
                    0,
                ),
                summary(
                    "2",
                    Some(&wide),
                    SessionStatus::Idle,
                    SessionAttention::None,
                    0,
                ),
            ],
            NOW,
        );

        // Act
        let shown = screen(110, 12, |frame| picker.render(frame, frame.area()));

        // Assert
        assert!(shown.contains("#1  faux         just now"), "{shown}");
        assert!(shown.contains("#2  faux         just now"), "{shown}");
        assert!(!shown.contains(&long), "{shown}");
    }

    #[test]
    fn a_row_shows_the_state_title_backend_and_age() {
        // Arrange
        let picker = mixed();

        // Act
        let shown = screen(110, 16, |frame| picker.render(frame, frame.area()));

        // Assert
        let rows: Vec<String> = shown
            .lines()
            .map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        for expected in [
            "! approval needed needs a yes #4 faux 2m ago",
            "! input needed asked a question #3 faux 1m ago",
            "● working running now #2 faux just now",
            "○ idle (no message yet) #5 faux just now",
            "○ idle old done #1 faux 15m ago",
        ] {
            assert!(
                rows.iter().any(|row| row.contains(expected)),
                "{expected}\n{shown}"
            );
        }
    }

    #[test]
    fn the_columns_line_up_under_each_other() {
        // Arrange
        let picker = mixed();

        // Act
        let shown = screen(110, 16, |frame| picker.render(frame, frame.area()));

        // Assert
        let columns: Vec<usize> = shown
            .lines()
            .filter_map(|row| row.find("faux").map(|at| row[..at].width()))
            .collect();
        assert!(columns.len() > 1, "{shown}");
        assert!(columns.windows(2).all(|pair| pair[0] == pair[1]), "{shown}");
    }

    #[test]
    fn typing_narrows_the_list_by_every_word_in_any_part_of_the_row() {
        // Arrange
        let mut picker = mixed();

        // Act
        type_text(&mut picker, "APPROVAL older");
        let by_words = ids(&picker);
        picker.handle_key(press(KeyCode::Backspace));
        picker.handle_key(press(KeyCode::Backspace));
        picker.handle_key(press(KeyCode::Backspace));
        picker.handle_key(press(KeyCode::Backspace));
        picker.handle_key(press(KeyCode::Backspace));
        picker.handle_key(press(KeyCode::Backspace));
        let after_backspace = ids(&picker);

        // Assert
        assert_eq!(by_words, ["6"]);
        assert_eq!(after_backspace, ["4", "6"]);
    }

    #[test]
    fn the_filter_matches_the_folder_the_backend_and_the_id() {
        // Arrange
        let mut by_folder = mixed();
        let mut by_backend = mixed();
        let mut by_id = mixed();

        // Act
        type_text(&mut by_folder, "/work/repo");
        type_text(&mut by_backend, "faux");
        type_text(&mut by_id, "3");

        // Assert
        assert_eq!(by_folder.visible().len(), 6);
        assert_eq!(by_backend.visible().len(), 6);
        assert_eq!(ids(&by_id), ["3"]);
    }

    #[test]
    fn enter_resumes_the_selected_row_and_the_selection_follows_the_arrows() {
        // Arrange
        let mut picker = mixed();

        // Act
        picker.handle_key(press(KeyCode::Down));
        picker.handle_key(key(KeyCode::Char('n'), KeyModifiers::CONTROL));
        picker.handle_key(press(KeyCode::Up));
        let chosen = picker.handle_key(press(KeyCode::Enter));
        for _ in 0..20 {
            picker.handle_key(press(KeyCode::Down));
        }
        let last = picker.handle_key(press(KeyCode::Enter));
        picker.handle_key(press(KeyCode::PageUp));
        picker.handle_key(key(KeyCode::Char('p'), KeyModifiers::CONTROL));
        let top = picker.handle_key(press(KeyCode::Enter));

        // Assert
        assert_eq!(chosen, Action::Resume(SessionId::new("6")));
        assert_eq!(last, Action::Resume(SessionId::new("1")));
        assert_eq!(top, Action::Resume(SessionId::new("4")));
    }

    #[test]
    fn typing_puts_the_selection_back_on_the_first_match() {
        // Arrange
        let mut picker = mixed();
        picker.handle_key(press(KeyCode::Down));
        picker.handle_key(press(KeyCode::Down));

        // Act
        type_text(&mut picker, "e");
        let chosen = picker.handle_key(press(KeyCode::Enter));

        // Assert
        assert_eq!(chosen, Action::Resume(SessionId::new(&ids(&picker)[0])));
    }

    #[test]
    fn enter_with_nothing_showing_does_nothing_and_escape_closes() {
        // Arrange
        let mut picker = mixed();
        type_text(&mut picker, "zzz");

        // Act
        let enter = picker.handle_key(press(KeyCode::Enter));
        let escape = picker.handle_key(press(KeyCode::Esc));
        let shown = screen(110, 8, |frame| picker.render(frame, frame.area()));

        // Assert
        assert_eq!(enter, Action::None);
        assert_eq!(escape, Action::Close);
        assert!(shown.contains("no session matches"), "{shown}");
    }

    #[test]
    fn releases_and_unbound_chords_change_nothing() {
        // Arrange
        let mut picker = mixed();

        // Act
        picker.handle_key(KeyEvent {
            kind: KeyEventKind::Release,
            ..press(KeyCode::Char('x'))
        });
        picker.handle_key(key(KeyCode::Char('x'), KeyModifiers::CONTROL));
        picker.handle_key(key(KeyCode::Char('x'), KeyModifiers::ALT));

        // Assert
        assert_eq!(picker.filter, "");
        assert_eq!(picker.visible().len(), 6);
    }

    #[test]
    fn a_title_with_control_characters_is_drawn_safely() {
        // Arrange
        let picker = Picker::new(
            &[summary(
                "1",
                Some("red \u{1b}[31malert\nsecond line"),
                SessionStatus::Idle,
                SessionAttention::None,
                0,
            )],
            NOW,
        );

        // Act
        let shown = screen(110, 8, |frame| picker.render(frame, frame.area()));

        // Assert
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
        assert!(shown.contains("second line"), "{shown}");
    }

    #[test]
    fn a_long_list_scrolls_to_keep_the_selection_in_view() {
        // Arrange
        let sessions: Vec<_> = (0..30)
            .map(|n| {
                summary(
                    &n.to_string(),
                    Some(&format!("task {n:02}")),
                    SessionStatus::Idle,
                    SessionAttention::None,
                    i64::from(n) * 1000,
                )
            })
            .collect();
        let mut picker = Picker::new(&sessions, NOW);
        for _ in 0..25 {
            picker.handle_key(press(KeyCode::Down));
        }

        // Act
        let shown = screen(110, 10, |frame| picker.render(frame, frame.area()));

        // Assert
        assert!(shown.contains("task 25"), "{shown}");
        assert!(!shown.contains("task 00"), "{shown}");
    }

    #[test]
    fn ages_read_in_the_largest_unit_and_never_go_negative() {
        // Arrange / Act / Assert
        assert_eq!(age_text(NOW, NOW), "just now");
        assert_eq!(age_text(NOW, NOW + 5000), "just now");
        assert_eq!(age_text(NOW, NOW - 59_000), "just now");
        assert_eq!(age_text(NOW, NOW - 60_000), "1m ago");
        assert_eq!(age_text(NOW, NOW - 3_600_000), "1h ago");
        assert_eq!(age_text(NOW, NOW - 86_400_000 * 3), "3d ago");
    }

    #[test]
    fn the_screen_behind_the_window_fades_but_stays_in_view() {
        // Arrange
        let picker = mixed();

        // Act
        let behind = crate::test_support::cell_behind(|frame| picker.render(frame, frame.area()));

        // Assert
        assert_eq!(behind.symbol(), "t");
        assert!(
            !behind.modifier.contains(ratatui::style::Modifier::BOLD),
            "{behind:?}"
        );
    }

    #[test]
    fn the_keys_are_on_the_last_row_of_the_window() {
        // Arrange
        let picker = mixed();

        // Act
        let shown = screen(110, 16, |frame| picker.render(frame, frame.area()));

        // Assert
        assert!(shown.contains("Enter resume   Esc close"), "{shown}");
    }

    #[test]
    fn a_tiny_screen_does_not_panic() {
        // Arrange
        let picker = mixed();

        // Act / Assert
        for (width, height) in [(0, 0), (1, 1), (5, 2), (20, 3)] {
            let _ = screen(width, height, |frame| picker.render(frame, frame.area()));
        }
    }
}
