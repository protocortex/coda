// SPDX-License-Identifier: Apache-2.0

use aekit::theme::{ColorDepth, Ink, Palette, Theme};
use aekit::tui::PaletteExt;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, BorderType};
use std::ops::Deref;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::permission::sanitize_line;

const NO_COLOR: &str = "NO_COLOR";
const THEME_VARIABLE: &str = "CODA_THEME";

/// The palette of each theme in [`Theme::ALL`], at the depth of this terminal.
static PALETTES: LazyLock<[Palette; Theme::ALL.len()]> = LazyLock::new(|| {
    let get = |key| std::env::var(key).ok();
    let depth = ColorDepth::detect(get("COLORTERM").as_deref(), get("TERM").as_deref());
    Theme::ALL.map(|theme| theme.palette(depth))
});

/// The place in [`Theme::ALL`] of the theme on screen.
static CURRENT: LazyLock<AtomicUsize> =
    LazyLock::new(|| AtomicUsize::new(place(forced().unwrap_or_default())));

/// The palette of the theme on screen.
pub(crate) struct Current;

pub(crate) static PALETTE: Current = Current;

impl Deref for Current {
    type Target = Palette;

    fn deref(&self) -> &Palette {
        &PALETTES[CURRENT.load(Ordering::Relaxed)]
    }
}

fn place(theme: Theme) -> usize {
    Theme::ALL
        .iter()
        .position(|known| *known == theme)
        .unwrap_or(0)
}

fn no_color() -> bool {
    std::env::var(NO_COLOR).is_ok_and(|value| !value.is_empty())
}

/// The theme the environment asks for.
fn forced() -> Option<Theme> {
    if no_color() {
        return Some(Theme::Mono);
    }
    Theme::parse(&std::env::var(THEME_VARIABLE).ok()?)
}

/// Shows the theme `name`, unless the environment asks for one.
pub(crate) fn start_with(name: &str) {
    if let Some(theme) = forced().or_else(|| Theme::parse(name)) {
        CURRENT.store(place(theme), Ordering::Relaxed);
    }
}

/// Shows the theme `name`, or the next one without a name, and returns its name.
///
/// # Errors
/// Says why when there is no such theme, or when `NO_COLOR` keeps color off.
pub(crate) fn switch(name: Option<&str>) -> Result<&'static str, String> {
    if no_color() {
        return Err(format!("{NO_COLOR} is set, so the theme stays mono"));
    }
    let theme = match name {
        Some(name) => Theme::parse(name).ok_or_else(|| {
            let names = Theme::ALL.map(Theme::name).join(", ");
            format!("unknown theme `{}`; themes: {names}", sanitize_line(name))
        })?,
        None => Theme::ALL[CURRENT.load(Ordering::Relaxed)].next(),
    };
    CURRENT.store(place(theme), Ordering::Relaxed);
    Ok(theme.name())
}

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

/// Text on the accent: a badge, or a button. Without color it is reversed.
pub(crate) fn button() -> Style {
    let p = &*PALETTE;
    if p.mono {
        return Style::default().add_modifier(Modifier::REVERSED);
    }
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

/// The row the user is on in a list. Without color it is reversed instead.
pub(crate) fn selected() -> Style {
    let p = &*PALETTE;
    if p.mono {
        return Style::default().add_modifier(Modifier::REVERSED);
    }
    Style::default().fg(p.color(p.sel_fg)).bg(p.color(p.sel_bg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_theme_is_refused_with_the_names_there_are() {
        // Act
        let refused = switch(Some("neon")).unwrap_err();

        // Assert
        assert!(
            refused.contains("mono") || refused.contains("contrast"),
            "{refused}"
        );
    }

    #[test]
    fn every_theme_of_the_config_file_exists() {
        // Arrange
        use coda_config::tui::ThemeName;
        let names = [
            ThemeName::Default,
            ThemeName::Spectrum,
            ThemeName::Safe,
            ThemeName::Dark,
            ThemeName::Light,
            ThemeName::Contrast,
            ThemeName::Mono,
        ];

        // Act
        let known = names.map(|name| Theme::parse(name.as_str()));

        // Assert
        assert_eq!(known, Theme::ALL.map(Some));
    }
}
