//! What changed since the last frame, so the cheapest repaint is chosen.

use bitflags::bitflags;

bitflags! {
    /// The reasons the canvas has to do work again (docs §8.2). Each flag
    /// names the most expensive thing it forces:
    ///
    /// - `CARET`: nothing but the caret quad; no text is touched,
    /// - `SELECTION`: rebuild the display map (folds follow the carets) and
    ///   the selection geometry; blocks whose folds did not change keep their
    ///   shaped layout,
    /// - `SCROLL`: recompute the visible blocks,
    /// - `LAYOUT`: the text or projection changed,
    /// - `THEME`: as `LAYOUT`; layouts made under the old theme never match
    ///   again, because the layout cache is keyed by the theme epoch.
    /// - `DIAGNOSTICS`: refresh source underlines, without touching the map or
    ///   shaped text,
    /// - `PLAYERS`: repaint player islands, without touching the map or shaped
    ///   text,
    /// - `DECORATIONS`: recompute transient Agent highlight rectangles from
    ///   cached visible layouts, without rebuilding the map or shaping text.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct DirtyFlags: u8 {
        /// The caret blinked or moved.
        const CARET = 1 << 0;
        /// The selection changed.
        const SELECTION = 1 << 1;
        /// The scroll position changed.
        const SCROLL = 1 << 2;
        /// The document or the projection changed.
        const LAYOUT = 1 << 3;
        /// The theme changed.
        const THEME = 1 << 4;
        /// A text or background-analysis change requires fresh diagnostics.
        const DIAGNOSTICS = 1 << 5;
        /// A player's state or video frame changed: repaint the islands with
        /// the cached layouts.
        const PLAYERS = 1 << 6;
        /// A transient Agent decoration was added, mapped, expired or cleared.
        const DECORATIONS = 1 << 7;
    }
}

impl DirtyFlags {
    /// Returns `true` when only the caret needs repainting: the previous
    /// frame's geometry is still exact.
    #[must_use]
    pub fn is_caret_only(self) -> bool {
        self.difference(Self::CARET).is_empty()
    }

    /// Returns `true` when the display map has to be rebuilt: folds depend on
    /// the document, the projection and where the selections are.
    #[must_use]
    pub fn needs_display_map(self) -> bool {
        self.intersects(Self::SELECTION | Self::LAYOUT | Self::THEME)
    }

    /// Returns `true` when the visible blocks and their geometry must be
    /// recomputed.
    #[must_use]
    pub fn needs_frame(self) -> bool {
        !self.is_caret_only()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blink_repaints_without_touching_geometry() {
        let flags = DirtyFlags::CARET;
        assert!(flags.is_caret_only());
        assert!(!flags.needs_frame());
        assert!(!flags.needs_display_map());
        assert!(DirtyFlags::empty().is_caret_only());
    }

    #[test]
    fn a_selection_change_rebuilds_the_map_but_not_layouts() {
        let flags = DirtyFlags::SELECTION | DirtyFlags::CARET;
        assert!(flags.needs_display_map() && flags.needs_frame());
    }

    #[test]
    fn scrolling_recomputes_the_frame_only() {
        let flags = DirtyFlags::SCROLL;
        assert!(flags.needs_frame());
        assert!(!flags.needs_display_map());
    }

    #[test]
    fn layout_and_theme_changes_invalidate_everything() {
        for flags in [DirtyFlags::LAYOUT, DirtyFlags::THEME] {
            assert!(flags.needs_display_map() && flags.needs_frame());
        }
    }

    #[test]
    fn diagnostics_repaint_geometry_without_rebuilding_the_map() {
        assert!(DirtyFlags::DIAGNOSTICS.needs_frame());
        assert!(!DirtyFlags::DIAGNOSTICS.needs_display_map());
        assert!(!DirtyFlags::DIAGNOSTICS.is_caret_only());
    }

    #[test]
    fn caret_with_anything_else_is_not_caret_only() {
        assert!(!(DirtyFlags::CARET | DirtyFlags::SCROLL).is_caret_only());
    }

    #[test]
    fn agent_decorations_do_not_rebuild_layout_or_the_display_map() {
        assert!(DirtyFlags::DECORATIONS.needs_frame());
        assert!(!DirtyFlags::DECORATIONS.needs_display_map());
        assert!(!DirtyFlags::DECORATIONS.contains(DirtyFlags::LAYOUT));
    }
}
