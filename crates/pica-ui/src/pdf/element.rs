//! The single direct-painted PDF canvas. No long-document element tree is
//! created: prepaint selects a handful of pages and paint clips their bitmaps.

use std::sync::Arc;

use gpui::{
    App, Bounds, ContentMask, Corners, CursorStyle, DispatchPhase, Element, ElementId, Entity,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Style, Window, fill, point, px, relative,
    size,
};

use super::cache::PdfBitmap;
use super::scrollbar::Bars;
use super::text_layer::Highlight;
use super::{PdfView, Theme};

pub(super) struct PaintPage {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) image: Option<Arc<PdfBitmap>>,
    #[allow(dead_code)]
    pub(super) error: Option<Arc<str>>,
    pub(super) highlights: Vec<Highlight>,
}

pub(super) struct PreparedFrame {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) pages: Vec<PaintPage>,
    pub(super) bars: Bars,
    pub(super) hitbox: Hitbox,
    pub(super) over_text: bool,
    pub(super) over_link: bool,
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
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.view.update(cx, |view, cx| {
            view.prepare(&self.view, bounds, hitbox, window, cx)
        })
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
        // Only a press that reaches this canvas may start a scrollbar drag:
        // a dialog or menu above it occludes the hitbox.
        let view = self.view.clone();
        let hitbox = frame.hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && hitbox.is_hovered_at(event.position, window)
            {
                view.update(cx, |view, cx| view.on_mouse_down(event, cx));
            }
        });
        // Hover tracking (the I-beam) needs every move; a drag keeps reporting
        // while the pointer leaves the pane, so releases are window-level, but
        // only while a drag is running.
        let view = self.view.clone();
        let hitbox = frame.hitbox.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                let hovered = hitbox.is_hovered_at(event.position, window);
                view.update(cx, |view, cx| view.on_mouse_move(event, hovered, cx));
            }
        });
        if self.view.read(cx).is_dragging() {
            let view = self.view.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    view.update(cx, |view, cx| view.on_mouse_up(cx));
                }
            });
        }
        if frame.over_link {
            window.set_cursor_style(CursorStyle::PointingHand, &frame.hitbox);
        } else if frame.over_text {
            window.set_cursor_style(CursorStyle::IBeam, &frame.hitbox);
        }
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
                    for highlight in &page.highlights {
                        window.paint_quad(fill(highlight.bounds, highlight.kind.color(&theme)));
                    }
                }
                paint_scrollbars(frame, &theme, window);
            },
        );
    }
}

fn paint_scrollbars(frame: &PreparedFrame, theme: &Theme, window: &mut Window) {
    for bar in [frame.bars.vertical, frame.bars.horizontal]
        .into_iter()
        .flatten()
    {
        let thumb = bar.painted_thumb();
        window.paint_quad(fill(
            Bounds::new(
                point(
                    frame.bounds.origin.x + px(thumb.x),
                    frame.bounds.origin.y + px(thumb.y),
                ),
                size(px(thumb.width), px(thumb.height)),
            ),
            theme.text_muted,
        ));
    }
}
