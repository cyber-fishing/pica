//! Stable keyed preview-host wrapper for the document scroll viewport.
//!
//! Block math (`$$ ... $$`) and Mermaid (```` ```mermaid ````) editing moved
//! from the old side/bottom docked split into the Z-axis in-app floating draft
//! editor (`crate::rich_editor` on `ActiveModalLayer::RichBlockEditor`), so
//! editing rich blocks never steals reading-column width or triggers document
//! reflow.

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use pica_workspace::DocumentId;
use rune::{El, col, row};

use crate::state::{WindowView, WorkbenchState};
use crate::theme::WorkbenchTheme;

/// Returns `0.0` because rich-block editing floats on the Z-axis overlay
/// instead of stealing horizontal width from the reading column.
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn active_docked_preview_side_width(
    _host: &WorkbenchState,
    _state: &WindowView<'_>,
    _document: &pica_editor::DocumentSession,
    _pane: &pica_editor::PaneState,
    _is_focused_pane: bool,
    _projection: ProjectionPolicy,
    _reveal: &[Range<BufferOffset>],
    _main_w: f32,
    _theme: WorkbenchTheme,
) -> f32 {
    0.0
}

/// Returns `None` because rich-block editing uses the Z-axis floating overlay.
#[allow(clippy::too_many_arguments)]
pub(super) fn detect_and_build_docked_preview(
    _host: &WorkbenchState,
    _state: &WindowView<'_>,
    _window_key: &str,
    _id: DocumentId,
    _doc_pane: Option<(
        &pica_editor::DocumentSession,
        &pica_editor::PaneState,
        pica_editor::PaneId,
    )>,
    _is_focused_pane: bool,
    _studio_preview: bool,
    _key_prefix: &str,
    _projection: ProjectionPolicy,
    _main_w: f32,
    _theme: WorkbenchTheme,
    _scale: f32,
) -> Option<(El, f32)> {
    None
}

/// Preserves the permanent keyed host around `scroll_pane` so `document-scroll`
/// keeps a stable Rune tree path across pane/mode updates.
pub(super) fn compose_with_docked_preview(
    key_prefix: &str,
    scroll_pane: El,
    preview: Option<(El, f32)>,
) -> El {
    let (right_preview, bottom_preview) = match preview {
        Some((pane, side_w)) if side_w > 0.0 => (Some(pane), None),
        Some((pane, _)) => (None, Some(pane)),
        None => (None, None),
    };
    col()
        .key(format!("{key_prefix}document-preview-host"))
        .motion(rune::Spring::NONE)
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(
            row()
                .key(format!("{key_prefix}document-preview-row"))
                .motion(rune::Spring::NONE)
                .w_full()
                .grow(1.5)
                .min_w(0.0)
                .min_h(0.0)
                .child(scroll_pane)
                .children(right_preview),
        )
        .children(bottom_preview)
}
