//! The platform text-input protocol: the only place UTF-16 positions exist.
//!
//! UTF-16 offsets are converted to buffer offsets through the rope's
//! `O(log N)` summary at this boundary and nowhere else. The composition
//! (marked) range lives in the pane's state; while it is set every structural
//! command returns `None`, so auto-pairing and Markdown shortcuts stay frozen.
//! A composition is one undo step: its first update starts a step and every
//! later update and the final commit fold into it.

use std::ops::Range;

use gpui::{Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window};
use pica_buffer::{BufferOffset, OffsetUtf16, Rope, Selection, SelectionSet, UndoPolicy};

use super::{DirtyFlags, EditorView};

fn to_utf16(text: &Rope, range: &Range<BufferOffset>) -> Range<usize> {
    text.offset_to_utf16(range.start).get()..text.offset_to_utf16(range.end).get()
}

fn to_bytes(text: &Rope, range: &Range<usize>) -> Range<BufferOffset> {
    let start = text.utf16_to_offset(OffsetUtf16::new(range.start));
    let end = text.utf16_to_offset(OffsetUtf16::new(range.end));
    start.min(end)..start.max(end)
}

/// The byte offset in `text` of a UTF-16 offset in it, clamped to its end.
fn utf16_to_byte(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (index, character) in text.char_indices() {
        if seen >= units {
            return index;
        }
        seen += character.len_utf16();
    }
    text.len()
}

impl EditorView {
    /// The composition range, if one is active.
    #[must_use]
    pub fn marked_range(&self, cx: &gpui::App) -> Option<Range<BufferOffset>> {
        self.model
            .read(cx)
            .document(self.doc)
            .and_then(|document| document.pane(self.pane))
            .and_then(|pane| pane.marked_range())
    }

    fn set_marked(&mut self, range: Option<Range<BufferOffset>>, cx: &mut Context<Self>) {
        let (doc, pane) = (self.doc, self.pane);
        self.model.update(cx, |model, _| {
            model.update_pane(doc, pane, |state| state.set_marked_range(range));
        });
        self.invalidate(DirtyFlags::LAYOUT | DirtyFlags::SELECTION, cx);
    }

    /// The range a replacement acts on: the explicit one, else the
    /// composition, else the primary selection.
    fn replacement_target(
        &self,
        explicit: Option<&Range<usize>>,
        cx: &Context<Self>,
    ) -> Option<Range<BufferOffset>> {
        let document = self.model.read(cx).document(self.doc)?;
        let text = document.text();
        explicit
            .map(|range| to_bytes(text, range))
            .or_else(|| self.marked_range(cx))
    }

    /// Replaces `target` (when given) with `new_text` and returns where the
    /// new text starts.
    fn replace(
        &mut self,
        target: Option<Range<BufferOffset>>,
        new_text: &str,
        policy: Option<UndoPolicy>,
        cx: &mut Context<Self>,
    ) -> Option<BufferOffset> {
        if let Some(range) = &target {
            self.select_range(range.clone(), cx);
        }
        let start = target.map_or_else(
            || self.selections(cx).primary().start(),
            |range| range.start,
        );
        self.type_text(new_text, policy, cx).then_some(start)
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let document = self.model.read(cx).document(self.doc)?;
        let text = document.text();
        let range = to_bytes(text, &range_utf16);
        *adjusted_range = Some(to_utf16(text, &range));
        Some(pica_buffer::TextSource::slice(text, range).into_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let document = self.model.read(cx).document(self.doc)?;
        let selection = self.selections(cx).primary();
        Some(UTF16Selection {
            range: to_utf16(document.text(), &selection.range()),
            reversed: selection.is_reversed(),
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let document = self.model.read(cx).document(self.doc)?;
        self.marked_range(cx)
            .map(|range| to_utf16(document.text(), &range))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            self.set_marked(None, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composing = self.marked_range(cx).is_some();
        let target = self.replacement_target(range_utf16.as_ref(), cx);
        let policy = composing.then_some(UndoPolicy::Ignore);
        self.replace(target, new_text, policy, cx);
        if composing {
            self.set_marked(None, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composing = self.marked_range(cx).is_some();
        let target = self.replacement_target(range_utf16.as_ref(), cx);
        let policy = if composing {
            UndoPolicy::Ignore
        } else {
            UndoPolicy::Boundary
        };
        let Some(start) = self.replace(target, new_text, Some(policy), cx) else {
            if new_text.is_empty() {
                self.set_marked(None, cx);
            }
            return;
        };
        if new_text.is_empty() {
            self.set_marked(None, cx);
            return;
        }
        self.set_marked(Some(start..start + new_text.len()), cx);
        if let Some(selected) = new_selected_range_utf16 {
            let from = start + utf16_to_byte(new_text, selected.start);
            let to = start + utf16_to_byte(new_text, selected.end);
            self.set_selections(SelectionSet::single(Selection::new(from, to)), cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let document = self.model.read(cx).document(self.doc)?;
        let range = to_bytes(document.text(), &range_utf16);
        self.caret_bounds(range.start)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let offset = self.offset_at_point(point, cx)?;
        let document = self.model.read(cx).document(self.doc)?;
        Some(document.text().offset_to_utf16(offset).get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_positions_in_a_string_count_surrogates() {
        assert_eq!(utf16_to_byte("a😀b", 0), 0);
        assert_eq!(utf16_to_byte("a😀b", 1), 1);
        assert_eq!(utf16_to_byte("a😀b", 3), 5);
        assert_eq!(utf16_to_byte("a😀b", 4), 6);
        assert_eq!(utf16_to_byte("你好", 1), 3);
        assert_eq!(utf16_to_byte("ab", 9), 2);
    }
}
