//! The canvas element: prepaint resolves the visible frame, paint draws it.

use std::sync::Arc;

use gpui::{
    App, Bounds, DispatchPhase, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, MouseMoveEvent, MouseUpEvent, Pixels, Style, Window,
    relative,
};
use pica_buffer::BufferOffset;

use crate::canvas::geometry::Rect;
use crate::canvas::layout::BlockLayout;
use crate::canvas::paint::paint_frame;
use crate::editor::EditorView;
use crate::theme::Theme;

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
    /// Selection rectangles.
    pub selections: Vec<Rect>,
    /// IME composition rectangles, underlined when painted.
    pub marked: Vec<Rect>,
    /// Caret rectangles, one per selection.
    pub carets: Vec<Rect>,
}

/// The single element that paints a document body.
pub struct EditorCanvasElement {
    view: Entity<EditorView>,
}

impl EditorCanvasElement {
    /// Creates the canvas of `view`.
    #[must_use]
    pub fn new(view: Entity<EditorView>) -> Self {
        Self { view }
    }
}

impl IntoElement for EditorCanvasElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for EditorCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = Arc<PreparedFrame>;

    fn id(&self) -> Option<ElementId> {
        None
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
        self.view
            .update(cx, |view, cx| view.prepare(bounds, window, cx))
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
        paint_frame(frame, &theme, caret_visible, window, cx);
    }
}
