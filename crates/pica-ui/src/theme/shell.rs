//! Style tokens of the workbench chrome: sidebar, tabs, fields, status bar.

use gpui::Hsla;

use super::Palette;

/// Colours and sizes of everything around the editor canvas. All lengths are
/// logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellTheme {
    /// Background of the sidebar.
    pub sidebar_background: Hsla,
    /// Background of the tab strip, find bar and status bar.
    pub chrome_background: Hsla,
    /// Hairlines between regions.
    pub border: Hsla,
    /// A row or button under the pointer.
    pub row_hover: Hsla,
    /// The active row, tab or switched-on toggle.
    pub row_active: Hsla,
    /// Background of text fields.
    pub field_background: Hsla,
    /// Background of a notice in the status bar.
    pub notice_background: Hsla,
    /// Text of a notice in the status bar.
    pub notice_text: Hsla,
    /// The unsaved-changes dot.
    pub dirty_dot: Hsla,
    /// Width of the sidebar.
    pub sidebar_width: f32,
    /// Height of the tab strip and the panel switcher.
    pub tab_height: f32,
    /// Height of the status bar.
    pub status_height: f32,
    /// Height of a list row.
    pub row_height: f32,
    /// Horizontal indent per tree or outline level.
    pub indent_step: f32,
    /// Font size of chrome text.
    pub ui_font_size: f32,
    /// Padding inside panels and bars.
    pub panel_padding: f32,
    /// Height of a text field.
    pub field_height: f32,
    /// Diameter of the unsaved-changes dot.
    pub dot_size: f32,
    /// Gap between neighbouring controls.
    pub gap: f32,
}

impl ShellTheme {
    pub(super) fn from_palette(palette: &Palette) -> Self {
        Self {
            sidebar_background: palette.paper_sunken,
            chrome_background: palette.paper_sunken,
            border: palette.ink_faint,
            row_hover: palette.ink_faint.opacity(0.45),
            row_active: palette.accent_wash,
            field_background: palette.paper,
            notice_background: palette.amber.opacity(0.2),
            notice_text: palette.ink,
            dirty_dot: palette.accent,
            sidebar_width: 260.0,
            tab_height: 34.0,
            status_height: 26.0,
            row_height: 24.0,
            indent_step: 14.0,
            ui_font_size: 13.0,
            panel_padding: 8.0,
            field_height: 28.0,
            dot_size: 7.0,
            gap: 6.0,
        }
    }
}
