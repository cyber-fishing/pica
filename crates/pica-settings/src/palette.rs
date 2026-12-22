//! Color numbers of the built-in palettes, the single source for the desktop
//! theme and published pages.

use crate::AccentPalette;

impl AccentPalette {
    /// The palette's `(lightness, chroma, hue)` in OKLCH for dark or light
    /// surfaces, shared by the desktop theme and published pages.
    #[must_use]
    pub const fn oklch(self, dark: bool) -> (f32, f32, f32) {
        match (self, dark) {
            (Self::Indigo, true) => (0.71, 0.115, 258.0),
            (Self::Indigo, false) => (0.49, 0.145, 258.0),
            (Self::Amber, true) => (0.79, 0.115, 70.0),
            (Self::Amber, false) => (0.52, 0.135, 60.0),
            (Self::Coral, true) => (0.73, 0.125, 26.0),
            (Self::Coral, false) => (0.52, 0.150, 24.0),
            (Self::Violet, true) => (0.73, 0.125, 294.0),
            (Self::Violet, false) => (0.49, 0.155, 292.0),
            (Self::Cyan, true) => (0.75, 0.105, 214.0),
            (Self::Cyan, false) => (0.48, 0.125, 216.0),
            (Self::Graphite, true) => (0.78, 0.014, 255.0),
            (Self::Graphite, false) => (0.36, 0.016, 255.0),
        }
    }
}

/// The `rose` color token as OKLCH `(lightness, chroma, hue)`; it is a text
/// color only, not a workbench accent choice.
#[must_use]
pub const fn rose_oklch(dark: bool) -> (f32, f32, f32) {
    if dark {
        (0.75, 0.12, 355.0)
    } else {
        (0.50, 0.15, 355.0)
    }
}
