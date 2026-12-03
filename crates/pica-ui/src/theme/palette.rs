//! The raw colour layer of the theme: named swatches without any meaning.

use gpui::{Hsla, rgb, rgba};

/// A set of raw swatches. Semantic tokens in [`Theme`](super::Theme) pick from
/// it; nothing else in the crate names a colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Whether the swatches are meant for a dark appearance. Component shades
    /// that are derived rather than named (hover, pressed) follow it.
    pub dark: bool,
    /// The page colour.
    pub paper: Hsla,
    /// A surface raised above the page (menus, dialogs, toasts).
    pub paper_raised: Hsla,
    /// A slightly sunken surface (code, tables).
    pub paper_sunken: Hsla,
    /// The workbench's sidebar surface.
    pub sidebar: Hsla,
    /// Primary text.
    pub ink: Hsla,
    /// Secondary text that must remain readable on every chrome surface.
    pub readable_muted: Hsla,
    /// Non-informational hairlines, bars and decorative washes.
    pub decorative_faint: Hsla,
    /// The accent colour (links, caret, checked boxes).
    pub accent: Hsla,
    /// A translucent accent for selections.
    pub accent_wash: Hsla,
    /// Text and icons drawn on a filled accent.
    pub on_accent: Hsla,
    /// The translucent scrim behind a modal surface.
    pub scrim: Hsla,
    /// The colour of drop shadows under raised surfaces.
    pub shadow: Hsla,
    /// Informational callouts.
    pub blue: Hsla,
    /// Success and tip callouts.
    pub green: Hsla,
    /// Warning callouts.
    pub amber: Hsla,
    /// Danger callouts.
    pub red: Hsla,
    /// Mathematical and keyword accents.
    pub purple: Hsla,
    /// Type, table and destination accents.
    pub cyan: Hsla,
}

impl Palette {
    /// The light palette.
    #[must_use]
    pub fn light() -> Self {
        Self {
            dark: false,
            paper: rgb(0xfdfcf9).into(),
            paper_raised: rgb(0xffffff).into(),
            paper_sunken: rgb(0xf0eee8).into(),
            sidebar: rgb(0xeaeeed).into(),
            ink: rgb(0x26231f).into(),
            readable_muted: rgb(0x5b5750).into(),
            decorative_faint: rgb(0xd5d1c7).into(),
            accent: rgb(0x2f6fd0).into(),
            accent_wash: rgba(0x2f6fd038).into(),
            on_accent: rgb(0xffffff).into(),
            scrim: rgba(0x26231f52).into(),
            shadow: rgba(0x26231f2e).into(),
            blue: rgb(0x2f6fd0).into(),
            green: rgb(0x2e8b57).into(),
            amber: rgb(0xc98a12).into(),
            red: rgb(0xc8453b).into(),
            purple: rgb(0x8b5cf6).into(),
            cyan: rgb(0x168a96).into(),
        }
    }

    /// The dark palette.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            dark: true,
            paper: rgb(0x1c1b19).into(),
            paper_raised: rgb(0x2d2b28).into(),
            paper_sunken: rgb(0x262522).into(),
            sidebar: rgb(0x252a2a).into(),
            ink: rgb(0xe6e2d9).into(),
            readable_muted: rgb(0xc0b9ae).into(),
            decorative_faint: rgb(0x45423c).into(),
            accent: rgb(0x6aa1f0).into(),
            accent_wash: rgba(0x6aa1f040).into(),
            on_accent: rgb(0x14130f).into(),
            scrim: rgba(0x0000008c).into(),
            shadow: rgba(0x00000080).into(),
            blue: rgb(0x6aa1f0).into(),
            green: rgb(0x58b583).into(),
            amber: rgb(0xe0aa3e).into(),
            red: rgb(0xe56b60).into(),
            purple: rgb(0xb49af5).into(),
            cyan: rgb(0x62c5d1).into(),
        }
    }
}
