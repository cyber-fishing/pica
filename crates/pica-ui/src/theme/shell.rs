//! Style tokens of the workbench chrome: sidebar, tabs, fields, status bar,
//! and the shared controls (buttons, dialogs, menus, toasts) in
//! [`crate::components`].

use gpui::{BoxShadow, Hsla, point, px};

use super::Palette;

/// Colours and sizes of everything around the editor canvas. All lengths are
/// logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellTheme {
    /// Whether the chrome is drawn for a dark appearance.
    pub dark: bool,
    /// Primary chrome text.
    pub text: Hsla,
    /// Secondary chrome text: hints, captions, disabled labels.
    pub text_muted: Hsla,
    /// Background of the sidebar.
    pub sidebar_background: Hsla,
    /// Background of the tab strip, find bar and status bar.
    pub chrome_background: Hsla,
    /// Background of raised surfaces: menus, popovers, dialogs and toasts.
    pub surface: Hsla,
    /// The scrim behind a modal dialog.
    pub overlay: Hsla,
    /// Hairlines between regions.
    pub border: Hsla,
    /// A row or button under the pointer.
    pub row_hover: Hsla,
    /// The neutral fill for a selected list row.
    pub row_active: Hsla,
    /// The highlight for a file or folder receiving a drag.
    pub drop_target: Hsla,
    /// Background of text fields.
    pub field_background: Hsla,
    /// Background of neutral controls such as secondary buttons.
    pub control_background: Hsla,
    /// Filled primary controls: default buttons, checked switches.
    pub accent: Hsla,
    /// Text and icons drawn on [`Self::accent`].
    pub on_accent: Hsla,
    /// The ring drawn around the focused control.
    pub focus_ring: Hsla,
    /// Destructive actions and errors.
    pub danger: Hsla,
    /// Warnings.
    pub warning: Hsla,
    /// Confirmations and successful outcomes.
    pub success: Hsla,
    /// Neutral information.
    pub info: Hsla,
    /// Background of a notice in the status bar.
    pub notice_background: Hsla,
    /// Text of a notice in the status bar.
    pub notice_text: Hsla,
    /// The unsaved-changes dot.
    pub dirty_dot: Hsla,
    /// The colour of the drop shadow under raised surfaces.
    pub shadow: Hsla,
    /// Width of the sidebar.
    pub sidebar_width: f32,
    /// Height of the tab strip and the panel switcher.
    pub tab_height: f32,
    /// Height of the status bar.
    pub status_height: f32,
    /// Height of a list row.
    pub row_height: f32,
    /// Height of a row in the workspace file tree.
    pub file_row_height: f32,
    /// Corner radius of an active or hovered file-tree row.
    pub file_row_radius: f32,
    /// Horizontal indent per tree or outline level.
    pub indent_step: f32,
    /// Font size of chrome text.
    pub ui_font_size: f32,
    /// Font size of captions, hints and field errors.
    pub ui_font_size_small: f32,
    /// Font size of dialog and section titles.
    pub ui_font_size_title: f32,
    /// Font size of chrome text that sets none, such as the settings form's
    /// labels and hints. The workbench root pins it so that inherited text
    /// never follows the component layer's `rem`; 16 is the size that text
    /// had when it inherited GPUI's default `rem`.
    pub ui_font_size_inherited: f32,
    /// Padding inside panels and bars.
    pub panel_padding: f32,
    /// Height of a text field.
    pub field_height: f32,
    /// Diameter of the unsaved-changes dot.
    pub dot_size: f32,
    /// Gap between neighbouring controls.
    pub gap: f32,
    /// The smallest step of the spacing scale.
    pub space_xs: f32,
    /// A small step of the spacing scale.
    pub space_sm: f32,
    /// The middle step of the spacing scale.
    pub space_md: f32,
    /// A large step of the spacing scale.
    pub space_lg: f32,
    /// The largest step of the spacing scale.
    pub space_xl: f32,
    /// Corner radius of small parts: menu rows, tags, checkboxes.
    pub radius_sm: f32,
    /// Corner radius of controls: buttons, fields, selects.
    pub radius_md: f32,
    /// Corner radius of raised surfaces: dialogs, popovers, toasts.
    pub radius_lg: f32,
    /// Blur radius of the drop shadow under raised surfaces.
    pub shadow_blur: f32,
    /// Vertical offset of the drop shadow under raised surfaces.
    pub shadow_offset_y: f32,
    /// Width of the focus ring.
    pub focus_ring_width: f32,
    /// Width of a dialog.
    pub dialog_width: f32,
    /// Width of the activity bar at the window's left edge.
    pub activity_bar_width: f32,
    /// Glyph size for file-tree, tab and other dense inline icons.
    pub inline_icon_size: f32,
    /// Glyph size for primary toolbar actions.
    pub toolbar_icon_size: f32,
    /// Glyph size for Activity bar destinations.
    pub activity_icon_size: f32,
    /// Click target for dense inline controls, which preserve 24px rows.
    pub inline_hit_target: f32,
    /// Minimum click target for ordinary toolbar actions.
    pub toolbar_hit_target: f32,
    /// Click target for Activity bar destinations.
    pub activity_hit_target: f32,
    /// Height of a count badge.
    pub badge_height: f32,
}

impl ShellTheme {
    pub(super) fn from_palette(palette: &Palette) -> Self {
        Self {
            dark: palette.dark,
            text: palette.ink,
            text_muted: palette.readable_muted,
            sidebar_background: palette.sidebar,
            chrome_background: palette.paper_sunken,
            surface: palette.paper_raised,
            overlay: palette.scrim,
            border: palette.decorative_faint,
            row_hover: palette.decorative_faint.opacity(0.45),
            row_active: palette.readable_muted.opacity(0.20),
            drop_target: palette.accent_wash,
            field_background: palette.paper,
            control_background: palette.paper_sunken,
            accent: palette.accent,
            on_accent: palette.on_accent,
            focus_ring: palette.accent,
            danger: palette.red,
            warning: palette.amber,
            success: palette.green,
            info: palette.blue,
            notice_background: palette.amber.opacity(0.2),
            notice_text: palette.ink,
            dirty_dot: palette.accent,
            shadow: palette.shadow,
            sidebar_width: 260.0,
            tab_height: 34.0,
            status_height: 26.0,
            row_height: 24.0,
            file_row_height: 30.0,
            file_row_radius: 9.0,
            indent_step: 14.0,
            ui_font_size: 13.0,
            ui_font_size_small: 12.0,
            ui_font_size_title: 15.0,
            ui_font_size_inherited: 16.0,
            panel_padding: 8.0,
            field_height: 28.0,
            dot_size: 7.0,
            gap: 6.0,
            space_xs: 4.0,
            space_sm: 8.0,
            space_md: 12.0,
            space_lg: 16.0,
            space_xl: 24.0,
            radius_sm: 4.0,
            radius_md: 8.0,
            radius_lg: 10.0,
            shadow_blur: 24.0,
            shadow_offset_y: 8.0,
            focus_ring_width: 2.0,
            dialog_width: 420.0,
            activity_bar_width: 44.0,
            inline_icon_size: 14.0,
            toolbar_icon_size: 18.0,
            activity_icon_size: 20.0,
            inline_hit_target: 24.0,
            toolbar_hit_target: 32.0,
            activity_hit_target: 36.0,
            badge_height: 16.0,
        }
    }

    /// The drop shadow of a raised surface.
    #[must_use]
    pub fn elevation(&self) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: self.shadow,
            offset: point(px(0.0), px(self.shadow_offset_y)),
            blur_radius: px(self.shadow_blur),
            spread_radius: px(-(self.shadow_offset_y / 2.0)),
            inset: false,
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scales_grow_monotonically() {
        for shell in [
            ShellTheme::from_palette(&Palette::light()),
            ShellTheme::from_palette(&Palette::dark()),
        ] {
            let spacing = [
                shell.space_xs,
                shell.space_sm,
                shell.space_md,
                shell.space_lg,
                shell.space_xl,
            ];
            assert!(spacing.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(shell.radius_sm < shell.radius_md && shell.radius_md < shell.radius_lg);
            assert!(
                shell.ui_font_size_small < shell.ui_font_size
                    && shell.ui_font_size < shell.ui_font_size_title
            );
            assert!(
                shell.inline_icon_size < shell.toolbar_icon_size
                    && shell.toolbar_icon_size < shell.activity_icon_size
            );
            assert!(
                shell.inline_hit_target < shell.toolbar_hit_target
                    && shell.toolbar_hit_target < shell.activity_hit_target
            );
            assert!(shell.inline_hit_target >= shell.row_height);
            assert!(shell.toolbar_hit_target >= 32.0);
            assert!(shell.activity_hit_target <= shell.activity_bar_width);
            assert_eq!(shell.elevation().len(), 1);
        }
    }

    #[test]
    fn light_and_dark_chrome_differ_in_every_surface() {
        let light = ShellTheme::from_palette(&Palette::light());
        let dark = ShellTheme::from_palette(&Palette::dark());
        assert!(!light.dark && dark.dark);
        assert_ne!(light.surface, dark.surface);
        assert_ne!(light.overlay, dark.overlay);
        assert_ne!(light.on_accent, dark.on_accent);
        assert_ne!(light.danger, dark.danger);
        // Text on the accent must stay legible: it contrasts with the accent
        // in lightness, not only in hue.
        for shell in [light, dark] {
            assert!((shell.on_accent.l - shell.accent.l).abs() > 0.3);
        }
    }
}
