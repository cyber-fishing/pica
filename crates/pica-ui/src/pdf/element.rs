//! The single direct-painted PDF canvas. No long-document element tree is
//! created: prepaint selects a handful of pages and paint clips their bitmaps.

use std::sync::Arc;

use gpui::{
    App, Bounds, ContentMask, Corners, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Style, Window, fill, point, px, relative, size,
};

use super::cache::PdfBitmap;
use super::{PdfView, Theme};

pub(super) struct PaintPage {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) image: Option<Arc<PdfBitmap>>,
    #[allow(dead_code)]
    pub(super) error: Option<Arc<str>>,
}

pub(super) struct PreparedFrame {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) pages: Vec<PaintPage>,
    pub(super) content_height: f32,
    pub(super) scroll_top: f32,
}

/// The only document-body element of a [`PdfView`].
pub(super) struct PdfCanvasElement {
    view: Entity<PdfView>,
}

impl PdfCanvasElement {
    pub(super) fn new(view: Entity<PdfView>) -> Self {
        Self { view }
    }
}

impl Element for PdfCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = PreparedFrame;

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
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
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
            .update(cx, |view, cx| view.prepare(&self.view, bounds, window, cx))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        frame: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = Theme::current(cx);
        window.with_content_mask(
            Some(ContentMask {
                bounds: frame.bounds,
            }),
            |window| {
                window.paint_quad(fill(frame.bounds, theme.editor_background));
                for page in &frame.pages {
                    // Opaque white is also the placeholder while a sharp raster is
                    // pending, so pages never inherit a dark editor background.
                    window.paint_quad(fill(page.bounds, gpui::white()));
                    if let Some(bitmap) = &page.image {
                        let _ = window.paint_image(
                            page.bounds,
                            page.bounds,
                            Corners::default(),
                            Arc::clone(&bitmap.image),
                            0,
                            false,
                        );
                    }
                }
                paint_scrollbar(frame, &theme, window);
            },
        );
    }
}

fn paint_scrollbar(frame: &PreparedFrame, theme: &Theme, window: &mut Window) {
    let viewport = f32::from(frame.bounds.size.height);
    if viewport <= 0.0 || frame.content_height <= viewport {
        return;
    }
    let track_height = (viewport - 8.0).max(0.0);
    let thumb_height = (track_height * viewport / frame.content_height).clamp(24.0, track_height);
    let max_scroll = frame.content_height - viewport;
    let thumb_top = 4.0 + (track_height - thumb_height) * frame.scroll_top / max_scroll;
    let right = frame.bounds.origin.x + frame.bounds.size.width;
    let thumb = Bounds::new(
        point(right - px(6.0), frame.bounds.origin.y + px(thumb_top)),
        size(px(3.0), px(thumb_height)),
    );
    window.paint_quad(fill(thumb, theme.text_muted));
}
