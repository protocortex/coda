// SPDX-License-Identifier: Apache-2.0

use aekit::theme::{ColorDepth, Palette, Theme};
use aekit::tui::PaletteExt;
use ratatui::style::Style;
use ratatui::widgets::Block;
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

pub(crate) fn panel(title: &str) -> Block<'_> {
    let p = &*PALETTE;
    Block::bordered()
        .title(title)
        .style(base().bg(p.color(p.panel)))
        .border_style(Style::default().fg(p.color(p.border)))
        .title_style(
            Style::default()
                .fg(p.color(p.title))
                .add_modifier(ratatui::style::Modifier::BOLD),
        )
}

pub(crate) fn status() -> Style {
    let p = &*PALETTE;
    base().fg(p.color(p.hi)).bg(p.color(p.surface))
}
