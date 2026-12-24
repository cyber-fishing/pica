//! Single-source page column & left-margin source line rail solver (#594 Phase 1).
//!
//! Solves `(viewport_w, typography, policy)` once into exact page paddings and
//! left-margin rail geometry while enforcing two mathematical invariants:
//!
//! 1. **Zero horizontal jitter**: toggling `LiveLineNumbersMode` between `Off`,
//!    `FocusHover`, and `SubtleAlways` keeps the rendered `content_x` and
//!    `content_w` strictly identical (`< 0.01pt`).
//! 2. **Narrow-split backoff**: when the left margin cannot fit the rail without
//!    squeezing `content_w < 420pt` or collapsing `left_outer_pad < 8pt`,
//!    `rail_visible` gracefully falls back to `false` (leaving `Ln / Col` in the
//!    status bar as fallback).

use pica_editor::ProjectionPolicy;
use pica_settings::{
    FONT_SIZE_MAX, FONT_SIZE_MIN, LiveLineNumbersMode, MAX_LINE_WIDTH_MAX, MAX_LINE_WIDTH_MIN,
    PAGE_MARGIN_MAX, PAGE_MARGIN_MIN, TypographySettings,
};

/// Width of the read-only left-margin source line number rail in logical points.
pub(crate) const PAGE_RAIL_WIDTH: f32 = 28.0;
/// Gap separating the right edge of the rail from the prose column's left edge.
pub(crate) const PAGE_RAIL_GAP: f32 = 8.0;
/// Minimum breathing room between the pane's left border and the rail's left edge.
pub(crate) const PAGE_RAIL_MIN_OUTER_PAD: f32 = 8.0;
/// Total side margin needed to host the rail cleanly (`8 + 28 + 8 = 44pt == PAGE_MARGIN_DEFAULT`).
pub(crate) const PAGE_RAIL_REQUIRED_SIDE: f32 =
    PAGE_RAIL_MIN_OUTER_PAD + PAGE_RAIL_WIDTH + PAGE_RAIL_GAP;
/// Minimum prose reading column width required before the left margin rail mounts.
pub(crate) const PAGE_RAIL_MIN_CONTENT_WIDTH: f32 = 420.0;

/// Single-source solved page column and left-margin source line rail metrics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResolvedPageRail {
    /// Available prose content width inside the reading column.
    pub content_w: f32,
    /// `max_w(...)` applied to the centered `document-reading-column`.
    pub outer_max_w: f32,
    /// Left padding applied to `document-reading-column` (`pl`).
    pub left_outer_pad: f32,
    /// Right padding applied to `document-reading-column` (`pr`).
    pub right_outer_pad: f32,
    /// Width of the left-margin rail slot (`0.0` when `rail_visible == false`).
    pub rail_w: f32,
    /// Gap between the rail slot and prose body (`0.0` when `rail_visible == false`).
    pub rail_gap: f32,
    /// Whether the read-only Live/Reading source line number rail is mounted.
    pub rail_visible: bool,
    /// Baseline symmetric horizontal padding before carving out the rail.
    pub original_horiz_pad: f32,
    /// Exact predicted X coordinate of the prose column's left edge inside `viewport_w`.
    pub content_x: f32,
}

impl ResolvedPageRail {
    /// Solves the document reading column and left-margin rail from viewport width,
    /// typography settings, and active projection policy.
    #[must_use]
    pub(crate) fn solve(
        viewport_w: f32,
        typography: &TypographySettings,
        policy: ProjectionPolicy,
    ) -> Self {
        let pane_w = viewport_w.max(0.0);
        let desired_margin = typography
            .page_margin
            .clamp(PAGE_MARGIN_MIN, PAGE_MARGIN_MAX);
        let max_content_w = typography
            .max_line_width
            .clamp(MAX_LINE_WIDTH_MIN, MAX_LINE_WIDTH_MAX);
        let font_size = typography.font_size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);

        // Responsive margin collapse (preserves #538 / ergonomics E1 anti-squeeze).
        let comfortable_content = (font_size * 34.0).clamp(520.0, 680.0).min(max_content_w);
        let max_pad_for_content = ((pane_w - comfortable_content) * 0.5).max(16.0);
        let horiz_pad = desired_margin.min(max_pad_for_content);
        let base_outer_max_w = max_content_w + horiz_pad * 2.0;
        let base_col_w = pane_w.min(base_outer_max_w);
        let base_col_x = ((pane_w - base_col_w) * 0.5).max(0.0);
        let content_w = (pane_w - horiz_pad * 2.0).min(max_content_w).max(160.0);
        let base_content_x = base_col_x + horiz_pad;

        let wants_rail =
            policy.is_rendered() && typography.live_line_numbers != LiveLineNumbersMode::Off;
        let rail_footprint = PAGE_RAIL_WIDTH + PAGE_RAIL_GAP;

        if wants_rail && content_w >= PAGE_RAIL_MIN_CONTENT_WIDTH {
            if horiz_pad >= PAGE_RAIL_REQUIRED_SIDE {
                // Carve the rail directly out of `horiz_pad`:
                // `left_outer_pad + rail_w + rail_gap == original_horiz_pad`.
                let left_outer_pad = horiz_pad - rail_footprint;
                return Self {
                    content_w,
                    outer_max_w: base_outer_max_w,
                    left_outer_pad,
                    right_outer_pad: horiz_pad,
                    rail_w: PAGE_RAIL_WIDTH,
                    rail_gap: PAGE_RAIL_GAP,
                    rail_visible: true,
                    original_horiz_pad: horiz_pad,
                    content_x: base_col_x + left_outer_pad + rail_footprint,
                };
            }
            // Wide viewport with a small explicit `page_margin`: symmetrically
            // widen `outer_max_w` into the unused centering gutter so the prose
            // column stays pinned at the exact same `content_x` and `content_w`
            // without triggering constrained-pane margin waste.
            let expanded_outer_max_w = max_content_w + PAGE_RAIL_REQUIRED_SIDE * 2.0;
            if pane_w >= content_w + PAGE_RAIL_REQUIRED_SIDE * 2.0 + 16.0
                && pane_w >= expanded_outer_max_w
            {
                let col_x = ((pane_w - expanded_outer_max_w) * 0.5).max(0.0);
                let left_outer_pad = PAGE_RAIL_REQUIRED_SIDE - rail_footprint;
                return Self {
                    content_w,
                    outer_max_w: expanded_outer_max_w,
                    left_outer_pad,
                    right_outer_pad: PAGE_RAIL_REQUIRED_SIDE,
                    rail_w: PAGE_RAIL_WIDTH,
                    rail_gap: PAGE_RAIL_GAP,
                    rail_visible: true,
                    original_horiz_pad: horiz_pad,
                    content_x: col_x + left_outer_pad + rail_footprint,
                };
            }
        }

        Self {
            content_w,
            outer_max_w: base_outer_max_w,
            left_outer_pad: horiz_pad,
            right_outer_pad: horiz_pad,
            rail_w: 0.0,
            rail_gap: 0.0,
            rail_visible: false,
            original_horiz_pad: horiz_pad,
            content_x: base_content_x,
        }
    }

    /// Total horizontal space occupied by the left-margin rail + gap (`0.0` when hidden).
    #[must_use]
    pub(crate) const fn rail_total(self) -> f32 {
        if self.rail_visible {
            self.rail_w + self.rail_gap
        } else {
            0.0
        }
    }
}
