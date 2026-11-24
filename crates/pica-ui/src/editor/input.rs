//! Mouse and scroll handling. Keyboard and IME input is a later package.

use gpui::{Context, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollWheelEvent, Window, px};
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, Selection, SelectionSet, TextSource};

use super::{DirtyFlags, EditorView};
use crate::canvas::{scroll_by, snap_to_grapheme};

impl EditorView {
    pub(crate) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle);
        let Some(offset) = self.offset_at_point(event.position, cx) else {
            return;
        };
        let selection = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return;
            };
            let text = document.text();
            let current = document.pane(self.pane).map_or_else(
                || Selection::caret(BufferOffset::ZERO),
                |pane| pane.selections().primary(),
            );
            match event.click_count {
                0 | 1 if event.modifiers.shift => Selection::new(current.anchor, offset),
                0 | 1 => Selection::caret(offset),
                2 => word_at(text, offset),
                _ => line_at(text, offset),
            }
        };
        self.drag_anchor = Some(selection.anchor);
        self.select(selection, cx);
    }

    pub(crate) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(anchor) = self.drag_anchor else {
            return;
        };
        if !event.dragging() {
            self.drag_anchor = None;
            return;
        }
        if let Some(offset) = self.offset_at_point(event.position, cx) {
            self.select(Selection::new(anchor, offset), cx);
        }
    }

    pub(crate) fn on_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag_anchor.take().is_some() {
            self.reset_blink();
            self.invalidate(DirtyFlags::CARET, cx);
        }
    }

    pub(crate) fn on_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(frame) = self.prepared.as_ref() else {
            return;
        };
        let viewport = f32::from(frame.bounds.size.height) - frame.padding_top;
        let theme = crate::theme::Theme::current(cx);
        let line = theme.base_font_size * theme.line_height_ratio;
        let delta = -f32::from(event.delta.pixel_delta(px(line)).y);
        if delta == 0.0 {
            return;
        }
        let (doc, pane) = (self.doc, self.pane);
        self.model.update(cx, |model, _| {
            model.update_pane(doc, pane, |state| {
                let anchor = scroll_by(state.heights(), state.scroll_anchor(), delta, viewport);
                state.set_scroll_anchor(anchor);
            });
        });
        self.invalidate(DirtyFlags::SCROLL, cx);
    }

    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        let selections = SelectionSet::single(selection);
        if self.selections(cx) != selections {
            self.set_selections(selections, cx);
        }
    }
}

/// The UAX #29 word (or whitespace or punctuation run) around `offset`. At the
/// seam between a word and a gap the word wins, so a double click on the right
/// half of a word's last letter selects the word. CJK ideographs are words of
/// one character each: UAX #29 has no dictionary.
fn word_at(text: &Rope, offset: BufferOffset) -> Selection {
    let offset = snap_to_grapheme(text, offset);
    let end = text.next_word_boundary(offset);
    let start = text.prev_word_boundary(end).min(offset);
    let before = text.prev_word_boundary(offset);
    let is_word = |range: Range<BufferOffset>| text.slice(range).chars().any(char::is_alphanumeric);
    if start == offset
        && offset > BufferOffset::ZERO
        && !is_word(offset..end)
        && is_word(before..offset)
    {
        return Selection::new(before, offset);
    }
    Selection::new(start, end)
}

/// The line around `offset`, without its line break.
fn line_at(text: &Rope, offset: BufferOffset) -> Selection {
    let row = text.offset_to_point(offset).row;
    match text.line_range(row) {
        Some(range) => Selection::new(range.start, range.end),
        None => Selection::caret(offset),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(source: &str, at: usize) -> String {
        let text = Rope::from(source);
        let selection = word_at(&text, BufferOffset::new(at));
        source[selection.start().get()..selection.end().get()].to_owned()
    }

    #[test]
    fn double_click_selects_the_word() {
        assert_eq!(word("hello world", 2), "hello");
        assert_eq!(word("hello world", 6), "world");
        assert_eq!(word("hello world", 11), "world");
        assert_eq!(word("hello world", 5), "hello");
    }

    #[test]
    fn double_click_handles_cjk_and_emoji() {
        assert_eq!(word("say 你好吗 now", 5), "你");
        assert_eq!(word("a 😀 b", 3), "😀");
        assert_eq!(word("x e\u{301}t", 3), "e\u{301}t");
    }

    #[test]
    fn double_click_on_whitespace_selects_the_gap() {
        assert_eq!(word("a   b", 2), "   ");
    }

    #[test]
    fn triple_click_selects_the_line() {
        let text = Rope::from("one\r\ntwo\nthree");
        let line = |at| {
            let selection = line_at(&text, BufferOffset::new(at));
            (selection.start().get(), selection.end().get())
        };
        assert_eq!(line(1), (0, 3));
        assert_eq!(line(6), (5, 8));
        assert_eq!(line(13), (9, 14));
    }
}
