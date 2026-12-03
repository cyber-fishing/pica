//! The canvas element: prepaint resolves the visible frame, paint draws it.

use std::sync::Arc;

use gpui::{
    App, Bounds, DispatchPhase, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    InspectorElementId, LayoutId, MouseMoveEvent, MouseUpEvent, Pixels, Style, Window, point, px,
    relative, size,
};
use pica_buffer::BufferOffset;
use pica_editor::ScrollbarMetrics;
use pica_markdown::DiagnosticSeverity;

use crate::canvas::geometry::Rect;
use crate::canvas::layout::BlockLayout;
use crate::canvas::paint::paint_frame;
use crate::editor::EditorView;
use crate::theme::Theme;

/// Width of the scrollbar's pointer hit target.
pub(crate) const TRACK_WIDTH: f32 = 12.0;
/// Width of the painted scrollbar thumb.
pub(crate) const THUMB_WIDTH: f32 = 7.0;
/// Space between the thumb and the window edge.
pub(crate) const RIGHT_MARGIN: f32 = 1.0;
/// Space above and below the scrollbar track.
pub(crate) const VERTICAL_MARGIN: f32 = 4.0;
/// Minimum thumb length for long documents.
pub(crate) const MIN_THUMB_HEIGHT: f32 = 32.0;

/// A visible block with its layout.
#[derive(Clone)]
pub struct PlacedBlock {
    /// The top-level block index.
    pub index: usize,
    /// Top edge relative to the content area (below the top padding).
    pub top: f32,
    /// Where the block starts in the buffer.
    pub origin: BufferOffset,
    /// The shaped block.
    pub layout: Arc<BlockLayout>,
}

/// The window-space hit target and thumb of the editor's vertical scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarGeometry {
    /// The clickable and draggable track.
    pub track: Bounds<Pixels>,
    /// The proportional viewport indicator.
    pub thumb: Bounds<Pixels>,
    pub(crate) metrics: ScrollbarMetrics,
}

impl ScrollbarGeometry {
    pub(crate) fn new(
        bounds: Bounds<Pixels>,
        scroll_top: f32,
        content_height: pica_editor::Pixels,
        viewport: f32,
    ) -> Option<Self> {
        let track_height = (f32::from(bounds.size.height) - 2.0 * VERTICAL_MARGIN).max(0.0);
        let metrics = pica_editor::scrollbar_metrics(
            pica_editor::Pixels::new(scroll_top),
            content_height,
            pica_editor::Pixels::new(viewport),
            pica_editor::Pixels::new(track_height),
            pica_editor::Pixels::new(MIN_THUMB_HEIGHT),
        )?;
        let right = bounds.origin.x + bounds.size.width;
        let track = Bounds::new(
            point(
                right - px(TRACK_WIDTH),
                bounds.origin.y + px(VERTICAL_MARGIN),
            ),
            size(px(TRACK_WIDTH), px(track_height)),
        );
        let thumb = Bounds::new(
            point(
                right - px(RIGHT_MARGIN + THUMB_WIDTH),
                track.origin.y + px(metrics.thumb_offset.get()),
            ),
            size(px(THUMB_WIDTH), px(metrics.thumb_height.get())),
        );
        Some(Self {
            track,
            thumb,
            metrics,
        })
    }
}

/// One visible diagnostic segment. Multi-line spans produce one per row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DiagnosticUnderline {
    pub rect: Rect,
    pub severity: DiagnosticSeverity,
}

/// Everything painting and hit-testing need for one frame. Rectangles are
/// relative to the canvas bounds.
pub struct PreparedFrame {
    /// The canvas bounds in window coordinates.
    pub bounds: Bounds<Pixels>,
    /// Left edge of the text column.
    pub content_left: f32,
    /// Width of the text column.
    pub content_width: f32,
    /// Space above the first block.
    pub padding_top: f32,
    /// The scroll position this frame was made for.
    pub scroll_top: f32,
    /// The visible blocks.
    pub blocks: Vec<PlacedBlock>,
    /// How many leaves of the visible blocks are shaped (the rest are
    /// placeholders of a huge block laid out by window).
    pub shaped_leaves: usize,
    /// Transient rectangles for real Agent edits and review-hunk navigation.
    pub agent_decorations: Vec<Rect>,
    /// Selection rectangles.
    pub selections: Vec<Rect>,
    /// Wavy source underlines for visible diagnostics.
    pub(crate) diagnostics: Vec<DiagnosticUnderline>,
    /// IME composition rectangles, underlined when painted.
    pub marked: Vec<Rect>,
    /// Caret rectangles, one per selection.
    pub carets: Vec<Rect>,
    /// Vertical scrollbar, absent when the document fits in its viewport.
    pub scrollbar: Option<ScrollbarGeometry>,
    /// The audio and video players in view.
    pub(crate) players: Vec<crate::media::PlayerPaint>,
}

/// The single element that paints a document body.
pub struct EditorCanvasElement {
    view: Entity<EditorView>,
    scale_factor: f32,
    accessibility_nodes: Vec<crate::media::AccessibleNode>,
}

impl EditorCanvasElement {
    /// Creates the canvas of `view`.
    #[must_use]
    pub fn new(view: Entity<EditorView>) -> Self {
        Self {
            view,
            scale_factor: 1.0,
            accessibility_nodes: Vec::new(),
        }
    }
}

impl Element for EditorCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = Arc<PreparedFrame>;

    fn id(&self) -> Option<ElementId> {
        Some(("editor-canvas", self.view.entity_id()).into())
    }

    fn a11y_role(&self) -> Option<gpui::Role> {
        Some(gpui::Role::Document)
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.scale_factor = window.scale_factor();
        self.view
            .update(cx, |view, cx| view.prepare(bounds, window, cx))
    }

    fn a11y_synthetic_children(
        &mut self,
        frame: &mut Self::PrepaintState,
        builder: &mut gpui::A11ySubtreeBuilder,
    ) {
        self.accessibility_nodes = crate::media::write_player_accessibility(
            &frame.players,
            frame.bounds.origin,
            self.scale_factor,
            builder,
        );
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        frame: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        crate::media::register_player_accessibility_actions(
            &self.view,
            std::mem::take(&mut self.accessibility_nodes),
            window,
        );
        let theme = Theme::current(cx);
        let focus = self.view.read(cx).focus().clone();
        let focused = focus.is_focused(window);
        if focused {
            window.handle_input(
                &focus,
                ElementInputHandler::new(bounds, self.view.clone()),
                cx,
            );
        }
        // A drag keeps reporting while the pointer is outside the canvas, so
        // moves and releases are window-level, not hover-gated.
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |view, cx| view.on_mouse_move(event, window, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |view, cx| view.on_mouse_up(event, window, cx));
            }
        });
        let caret_visible = self.view.read(cx).caret_visible() && focused;
        let scrollbar_emphasis = self.view.read(cx).scrollbar_emphasis();
        // Newest video frames, taken now so a frame delivered since prepaint
        // is still shown; they never leave this thread.
        let frames: Vec<_> = {
            let view = self.view.read(cx);
            frame
                .players
                .iter()
                .map(|player| view.players.frame(&player.key))
                .collect()
        };
        paint_frame(
            frame,
            &theme,
            caret_visible,
            scrollbar_emphasis,
            &frames,
            window,
            cx,
        );
    }
}
