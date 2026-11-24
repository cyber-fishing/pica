//! The element that shapes and paints a [`TextField`](super::TextField).

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, PaintQuad, Pixels, ShapedLine, Style, TextRun,
    UnderlineStyle, Window, fill, point, px, relative, size,
};

use super::TextField;
use crate::theme::Theme;

/// Paints the text, selection and caret of one field and registers its input
/// handler.
pub(super) struct TextElement {
    field: Entity<TextField>,
}

impl TextElement {
    pub(super) fn new(field: Entity<TextField>) -> Self {
        Self { field }
    }
}

pub(super) struct Prepaint {
    line: ShapedLine,
    caret: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    scroll_x: Pixels,
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = Theme::current(cx);
        let field = self.field.read(cx);
        let selected = field.selected.clone();
        let caret_offset = field.caret();
        let marked = field.marked.clone();
        let style = window.text_style();
        let (text, color) = if field.content.is_empty() {
            (field.placeholder.clone(), theme.text_muted)
        } else {
            (field.content.clone(), style.color)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs: Vec<TextRun> = match marked.filter(|range| range.end <= text.len()) {
            Some(range) => [
                TextRun {
                    len: range.start,
                    ..run.clone()
                },
                TextRun {
                    len: range.end - range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: text.len() - range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect(),
            None => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);

        // Scroll just enough to keep the caret inside the box.
        let caret_x = line.x_for_index(caret_offset);
        let mut scroll_x = field.scroll_x;
        if caret_x - scroll_x > bounds.size.width - px(2.0) {
            scroll_x = caret_x - bounds.size.width + px(2.0);
        }
        if caret_x < scroll_x {
            scroll_x = caret_x;
        }
        if line.width <= bounds.size.width {
            scroll_x = px(0.0);
        }
        let left = bounds.left() - scroll_x;
        let (selection, caret) = if selected.is_empty() {
            let quad = fill(
                Bounds::new(
                    point(left + caret_x, bounds.top()),
                    size(px(theme.caret_width), bounds.size.height),
                ),
                theme.caret,
            );
            (None, Some(quad))
        } else {
            let quad = fill(
                Bounds::from_corners(
                    point(left + line.x_for_index(selected.start), bounds.top()),
                    point(left + line.x_for_index(selected.end), bounds.bottom()),
                ),
                theme.selection,
            );
            (Some(quad), None)
        };
        Prepaint {
            line,
            caret,
            selection,
            scroll_x,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.field.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.field.clone()),
            cx,
        );
        let focused = focus_handle.is_focused(window);
        let line_height = window.line_height();
        let origin = point(bounds.left() - prepaint.scroll_x, bounds.top());
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(selection) = prepaint.selection.take() {
                window.paint_quad(selection);
            }
            prepaint.line.paint(origin, line_height, window, cx).ok();
            if focused {
                if let Some(caret) = prepaint.caret.take() {
                    window.paint_quad(caret);
                }
            }
        });
        let (line, scroll_x) = (prepaint.line.clone(), prepaint.scroll_x);
        self.field.update(cx, |field, _| {
            field.last_layout = Some(line);
            field.last_bounds = Some(bounds);
            field.scroll_x = scroll_x;
        });
    }
}
