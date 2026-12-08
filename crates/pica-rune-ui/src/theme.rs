//! Small, Rune-native visual tokens for the writing workbench.
//!
//! These are deliberately not a translation of Pica's GPUI shell theme. The
//! document is a continuous page, tabs are marginal navigation, and a single
//! green accent identifies keyboard focus and the active writing surface.

use rune::{Color, TextStyle, oklch, oklcha};

/// Colours and type used by the Rune workbench.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WorkbenchTheme {
    /// Window background, behind the tabs and page.
    pub canvas: Color,
    /// Uninterrupted document surface.
    pub paper: Color,
    /// Strong foreground for the title and document text.
    pub ink: Color,
    /// Readable secondary information.
    pub muted: Color,
    /// Structural rules and inactive tab boundaries.
    pub rule: Color,
    /// Subtle hover and active navigation washes.
    pub hover: Color,
    pub active_tab: Color,
    /// The one accent: keyboard focus, caret and active-tab marker.
    pub accent: Color,
    /// Selection wash, intentionally distinct from preedit.
    pub selection: Color,
    /// IME marked text and its underline.
    pub preedit: Color,
    /// Error text and the unsaved-changes close message.
    pub error: Color,
    /// Successful persistence.
    pub saved: Color,
    /// Document title; sans, not a marketing headline.
    pub title: TextStyle,
    /// Compact tab and control typography.
    pub ui: TextStyle,
    /// Small supporting copy, with enough leading to stay legible.
    pub detail: TextStyle,
    /// Raw Markdown editing; the mono face is structural, not decoration.
    pub source: TextStyle,
}

impl WorkbenchTheme {
    /// Resolves the restrained palette for the current system appearance.
    #[must_use]
    pub(crate) fn new(dark: bool) -> Self {
        if dark {
            Self {
                canvas: oklch(0.205, 0.009, 170.0),
                paper: oklch(0.229, 0.008, 170.0),
                ink: oklch(0.925, 0.009, 160.0),
                muted: oklch(0.721, 0.012, 165.0),
                rule: oklcha(0.90, 0.01, 165.0, 0.12),
                hover: oklcha(0.90, 0.01, 165.0, 0.07),
                active_tab: oklcha(0.70, 0.06, 153.0, 0.12),
                accent: oklch(0.78, 0.10, 153.0),
                selection: oklch(0.52, 0.09, 235.0).alpha(0.55),
                preedit: oklch(0.80, 0.10, 190.0),
                error: oklch(0.77, 0.12, 30.0),
                saved: oklch(0.77, 0.10, 153.0),
                title: TextStyle::new(23.0, 520.0).lh(31.0),
                ui: TextStyle::new(13.0, 480.0).lh(19.0),
                detail: TextStyle::new(12.0, 400.0).lh(18.0),
                source: TextStyle::new(15.0, 400.0).lh(26.0).mono(),
            }
        } else {
            Self {
                canvas: oklch(0.955, 0.009, 155.0),
                paper: oklch(0.981, 0.006, 155.0),
                ink: oklch(0.275, 0.017, 165.0),
                muted: oklch(0.473, 0.018, 165.0),
                rule: oklcha(0.30, 0.02, 165.0, 0.16),
                hover: oklcha(0.30, 0.02, 165.0, 0.06),
                active_tab: oklcha(0.42, 0.08, 153.0, 0.10),
                accent: oklch(0.44, 0.09, 153.0),
                selection: oklch(0.73, 0.10, 235.0).alpha(0.48),
                preedit: oklch(0.44, 0.09, 210.0),
                error: oklch(0.47, 0.13, 30.0),
                saved: oklch(0.44, 0.09, 153.0),
                title: TextStyle::new(23.0, 520.0).lh(31.0),
                ui: TextStyle::new(13.0, 480.0).lh(19.0),
                detail: TextStyle::new(12.0, 400.0).lh(18.0),
                source: TextStyle::new(15.0, 400.0).lh(26.0).mono(),
            }
        }
    }
}

/// A thin, bright keyboard focus indicator against either paper tone.
#[must_use]
pub(crate) fn focus_color(theme: WorkbenchTheme) -> Color {
    theme.accent
}
