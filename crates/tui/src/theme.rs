// SPDX-License-Identifier: Apache-2.0

use aekit::theme::{ColorDepth, Ink, Palette, Theme};
use aekit::tui::PaletteExt;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, BorderType};
use std::sync::LazyLock;

pub(crate) static PALETTE: LazyLock<Palette> = LazyLock::new(|| {
    let get = |key| std::env::var(key).ok();
    let theme = if get("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        Theme::Mono
    } else {
        get("CODA_THEME")
            .as_deref()
            .and_then(Theme::parse)
            .unwrap_or(Theme::Standard)
    };
    theme.palette(ColorDepth::detect(
        get("COLORTERM").as_deref(),
        get("TERM").as_deref(),
    ))
});

pub(crate) fn base() -> Style {
    let p = &*PALETTE;
    Style::default().fg(p.color(p.fg)).bg(p.color(p.bg))
}

/// The frame of a window over the transcript.
pub(crate) fn panel(title: &str) -> Block<'_> {
    let p = &*PALETTE;
    Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .style(base().bg(p.color(p.surface)))
        .border_style(ink(p.hi))
        .title_style(ink(p.title).add_modifier(Modifier::BOLD))
}

/// A button over the transcript.
pub(crate) fn button() -> Style {
    let p = &*PALETTE;
    Style::default().fg(p.color(p.on_hi)).bg(p.color(p.hi))
}

/// Text in one color of the palette, on whatever is behind it.
pub(crate) fn ink(ink: Ink) -> Style {
    Style::default().fg(PALETTE.color(ink))
}

/// Text that stays in the background, such as a hint.
pub(crate) fn quiet() -> Style {
    ink(PALETTE.inactive)
}
