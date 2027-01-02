// SPDX-License-Identifier: Apache-2.0

//! The session picker: the stored sessions, those that wait for the user first.

use std::cmp::Reverse;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aekit::fmt::age;
use aekit::tui::widgets::{Picker, PickerRow};
use coda_protocol::methods::{SessionAttention, SessionStatus, SessionSummary};
use coda_protocol::types::SessionId;

use crate::permission::sanitize_line;
use crate::status::backend_name;
use crate::theme::PALETTE;

const TITLE: &str = "Sessions";
const KEYS: [(&str, &str); 2] = [("Enter", "resume"), ("Esc", "close")];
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
    let elapsed = u64::try_from(now_ms.saturating_sub(then_ms)).unwrap_or(0);
    age(Duration::from_millis(elapsed))
}

/// Lists `sessions` as of `now_ms`: approvals first, then questions, then running
/// sessions, then the rest, each group newest first.
#[must_use]
pub fn sessions(sessions: &[SessionSummary], now_ms: i64) -> Picker<'static, SessionId> {
    let mut sorted: Vec<&SessionSummary> = sessions.iter().collect();
    sorted.sort_by_key(|session| (rank(session), Reverse(session.updated_at)));
    let empty = Picker::new(TITLE)
        .keys(&KEYS)
        .hint(FILTER_HINT)
        .empty(NO_MATCH);
    sorted
        .into_iter()
        .fold(empty, |picker, session| add(picker, session, now_ms))
}

/// Lower comes first.
fn rank(session: &SessionSummary) -> u8 {
    match (session.attention, session.status) {
        (SessionAttention::Approval, _) => 0,
        (SessionAttention::Input, _) => 1,
        (_, SessionStatus::Running) => 2,
        _ => 3,
    }
}

fn add(
    picker: Picker<'static, SessionId>,
    session: &SessionSummary,
    now_ms: i64,
) -> Picker<'static, SessionId> {
    let (mark, state, ink) = match (session.attention, session.status) {
        (SessionAttention::Approval, _) => (WAITING_MARK, APPROVAL, PALETTE.warn),
        (SessionAttention::Input, _) => (WAITING_MARK, INPUT, PALETTE.warn),
        (_, SessionStatus::Running) => (WORKING_MARK, WORKING, PALETTE.live),
        _ => (IDLE_MARK, IDLE, PALETTE.inactive),
    };
    let title = session
        .title
        .as_deref()
        .map_or_else(|| NO_MESSAGE.to_owned(), sanitize_line);
    let backend = backend_name(session.backend);
    let row = PickerRow::new(&title)
        .lead(&format!("{mark} {state:<STATE_WIDTH$}  "), ink)
        .tail(&format!(
            "  #{}  {backend:<BACKEND_WIDTH$}  {:>AGE_WIDTH$}",
            session.id,
            age_text(now_ms, session.updated_at)
        ));
    let more = format!(
        "{state} {backend} {} {}",
        sanitize_line(&session.cwd),
        session.id
    );
    picker.row(session.id.clone(), row, &more)
}

#[cfg(test)]
mod tests {
    use aekit::tui::widgets::PickerAction;
    use coda_protocol::types::BackendKind;
    use crossterm::event::KeyCode;
    use unicode_width::UnicodeWidthStr;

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

    fn type_text(picker: &mut Picker<SessionId>, text: &str) {
        for ch in text.chars() {
            picker.handle_key(KeyCode::Char(ch).into());
        }
    }

    /// The sessions in the order of the list, without repeats.
    fn ids(picker: &mut Picker<SessionId>) -> Vec<String> {
        const MORE_THAN_LISTED: usize = 10;
        let mut ids = Vec::new();
        for _ in 0..MORE_THAN_LISTED {
            if let PickerAction::Chosen(id) = picker.handle_key(KeyCode::Enter.into()) {
                ids.push(id.as_str().to_owned());
            }
            picker.handle_key(KeyCode::Down.into());
        }
        ids.dedup();
        ids
    }

    fn mixed() -> Picker<'static, SessionId> {
        sessions(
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
        let mut picker = mixed();

        // Assert
        assert_eq!(ids(&mut picker), ["4", "6", "3", "2", "5", "1"]);
    }

    #[test]
    fn a_long_title_is_cut_so_the_backend_and_age_stay_in_view() {
        // Arrange
        let long = "w".repeat(80);
        let wide = "\u{4e2d}".repeat(40);
        let picker = sessions(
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
        let shown = screen(110, 12, |frame| {
            picker.render(frame, frame.area(), &PALETTE);
        });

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
        let shown = screen(110, 16, |frame| {
            picker.render(frame, frame.area(), &PALETTE);
        });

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
        let shown = screen(110, 16, |frame| {
            picker.render(frame, frame.area(), &PALETTE);
        });

        // Assert
        let columns: Vec<usize> = shown
            .lines()
            .filter_map(|row| row.find("faux").map(|at| row[..at].width()))
            .collect();
        assert!(columns.len() > 1, "{shown}");
        assert!(columns.windows(2).all(|pair| pair[0] == pair[1]), "{shown}");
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
        assert_eq!(ids(&mut by_folder).len(), 6);
        assert_eq!(ids(&mut by_backend).len(), 6);
        assert_eq!(ids(&mut by_id), ["3"]);
    }

    #[test]
    fn a_title_with_control_characters_is_drawn_safely() {
        // Arrange
        let picker = sessions(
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
        let shown = screen(110, 8, |frame| picker.render(frame, frame.area(), &PALETTE));

        // Assert
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
        assert!(shown.contains("second line"), "{shown}");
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
}
