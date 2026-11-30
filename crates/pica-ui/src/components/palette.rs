//! The frame of a command palette: a dimmed backdrop over the whole window
//! with a panel near its top. Clicking the backdrop dismisses the palette;
//! clicking the panel does not. The caller supplies the contents and decides
//! what dismissing means.

use std::{ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, Div, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, RenderOnce, ScrollHandle, Stateful,
    StatefulInteractiveElement as _, Styled as _, StyledText, Window, div, px,
};

use crate::theme::Theme;

type DismissHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Selection and scrolling for the results of a searchable palette.
#[derive(Default)]
pub(crate) struct PaletteSelection {
    index: usize,
    scroll: ScrollHandle,
}

impl PaletteSelection {
    pub(crate) fn index(&self) -> usize {
        self.index
    }

    pub(crate) fn select(&mut self, index: usize) {
        self.index = index;
    }

    pub(crate) fn reset(&mut self) {
        self.index = 0;
        self.scroll.scroll_to_item(0);
    }

    pub(crate) fn step(&mut self, len: usize, down: bool) {
        self.index = if len == 0 {
            0
        } else if down {
            (self.index + 1) % len
        } else {
            (self.index + len - 1) % len
        };
        self.scroll.scroll_to_item(self.index);
    }

    pub(crate) fn list(&self, id: &'static str, cx: &App) -> Stateful<Div> {
        let shell = Theme::current(cx).shell;
        div()
            .id(id)
            .max_h(px(shell.row_height * 9.0))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
    }
}

/// Styles matched character positions in `text`, which starts at character
/// `offset` in the full search candidate.
pub(crate) fn palette_match_text(
    text: &str,
    offset: usize,
    positions: &[usize],
    cx: &App,
) -> StyledText {
    let style = HighlightStyle {
        color: Some(Theme::current(cx).shell.accent),
        font_weight: Some(FontWeight::BOLD),
        ..HighlightStyle::default()
    };
    StyledText::new(text.to_owned()).with_highlights(
        highlight_ranges(text, offset, positions)
            .into_iter()
            .map(|range| (range, style)),
    )
}

fn highlight_ranges(text: &str, offset: usize, positions: &[usize]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (index, (byte, character)) in text.char_indices().enumerate() {
        if positions.binary_search(&(offset + index)).is_err() {
            continue;
        }
        let end = byte + character.len_utf8();
        match ranges.last_mut() {
            Some(last) if last.end == byte => last.end = end,
            _ => ranges.push(byte..end),
        }
    }
    ranges
}

/// A palette panel over a dimmed backdrop; fill it with [`ParentElement`].
#[derive(IntoElement)]
pub struct Palette {
    on_dismiss: DismissHandler,
    children: Vec<AnyElement>,
}

impl Palette {
    /// A palette whose backdrop runs `on_dismiss` when clicked.
    #[must_use]
    pub fn new(on_dismiss: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            on_dismiss: Rc::new(on_dismiss),
            children: Vec::new(),
        }
    }
}

impl ParentElement for Palette {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Palette {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let dismiss = self.on_dismiss;
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(shell.space_xl * 3.0))
            .bg(shell.overlay)
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| dismiss(window, cx))
            .child(
                div()
                    .w(px(shell.dialog_width * 1.25))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(shell.gap))
                    .p(px(shell.panel_padding))
                    .rounded(px(shell.radius_lg))
                    .border_1()
                    .border_color(shell.border)
                    .bg(shell.surface)
                    .text_size(px(shell.ui_font_size))
                    .text_color(shell.text)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(self.children),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_wraps_and_empty_results_return_to_zero() {
        let mut selection = PaletteSelection::default();
        selection.step(3, true);
        assert_eq!(selection.index(), 1);
        selection.select(2);
        selection.step(3, true);
        assert_eq!(selection.index(), 0);
        selection.step(3, false);
        assert_eq!(selection.index(), 2);
        selection.step(0, true);
        assert_eq!(selection.index(), 0);
    }

    #[test]
    fn highlight_ranges_are_byte_ranges_of_the_text_slice() {
        assert_eq!(
            highlight_ranges("插入图片或音视频…", 0, &[2, 3]),
            vec![6..12]
        );
        // The file name starts at character 2 in "课/读书笔记.md".
        assert_eq!(
            highlight_ranges("读书笔记.md", 2, &[4, 5, 8]),
            [6..12, 14..15]
        );
        assert_eq!(highlight_ranges("🙂a🙂", 0, &[0, 2]), [0..4, 5..9]);
        assert!(highlight_ranges("abc", 0, &[]).is_empty());
    }
}
