//! 5-tier tactile elevation ladder combining a crisp `0.5pt` outer ring shadow
//! with calibrated ambient + key drop shadows (zero glassmorphism / `backdrop_blur`).
//!
//! Flat resting containers (`Surface`, `Raised`) intentionally emit **zero**
//! shadows (`#583`), while floating overlays (`Floating`, `Overlay`, `Toast`)
//! lift cleanly over both Light and Dark surfaces via a hairline outer ring plus
//! soft layered elevation shadows.

use rune::{Color, El, Shadow};

/// Semantic elevation tier for Pica surfaces and floating chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ElevationLevel {
    /// Base canvas / reading paper — strictly shadow-free.
    Surface,
    /// Inline resting cards / tabs — strictly shadow-free (`#583`).
    Raised,
    /// Anchored popovers, menus, and toolbars.
    Floating,
    /// Modal dialogs, Spotlight Command Palette, and Rich Object floating editors.
    Overlay,
    /// Transient toast notification cards.
    Toast,
}

/// Crisp `0.5pt` outer ring shadow that defines floating edges cleanly on both
/// Retina and 1x displays without stealing layout box space like an inner border.
#[must_use]
pub(crate) fn outer_ring_shadow(dark: bool) -> Shadow {
    let color = if dark {
        Color::WHITE.alpha(0.11)
    } else {
        Color::BLACK.alpha(0.08)
    };
    Shadow {
        x: 0.0,
        y: 0.0,
        blur: 0.0,
        spread: 0.5,
        color,
        inset: false,
    }
}

/// Returns the calibrated [`rune::Shadow`] stack for `level` in Light or Dark mode.
#[must_use]
pub(crate) fn shadows_for(level: ElevationLevel, dark: bool) -> Vec<Shadow> {
    match level {
        ElevationLevel::Surface | ElevationLevel::Raised => Vec::new(),
        ElevationLevel::Floating => vec![
            outer_ring_shadow(dark),
            Shadow {
                x: 0.0,
                y: 2.0,
                blur: 6.0,
                spread: -1.0,
                color: Color::BLACK.alpha(if dark { 0.24 } else { 0.06 }),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 8.0,
                blur: 20.0,
                spread: -4.0,
                color: Color::BLACK.alpha(if dark { 0.38 } else { 0.10 }),
                inset: false,
            },
        ],
        ElevationLevel::Overlay => vec![
            outer_ring_shadow(dark),
            Shadow {
                x: 0.0,
                y: 4.0,
                blur: 10.0,
                spread: -2.0,
                color: Color::BLACK.alpha(if dark { 0.28 } else { 0.07 }),
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 14.0,
                blur: 32.0,
                spread: -6.0,
                color: Color::BLACK.alpha(if dark { 0.46 } else { 0.14 }),
                inset: false,
            },
        ],
        ElevationLevel::Toast => vec![
            outer_ring_shadow(dark),
            Shadow {
                x: 0.0,
                y: 6.0,
                blur: 16.0,
                spread: -3.0,
                color: Color::BLACK.alpha(if dark { 0.34 } else { 0.10 }),
                inset: false,
            },
        ],
    }
}

/// Applies every shadow of `level` to `element`.
#[must_use]
pub(crate) fn apply_elevation(mut element: El, level: ElevationLevel, dark: bool) -> El {
    for shadow in shadows_for(level, dark) {
        element = element.box_shadow(shadow);
    }
    element
}
