//! Capturing and restoring where an editor view was looking: its selection
//! and scroll position. Restoring tolerates a document that changed since the
//! position was captured, so the pure mapping lives in plain functions.

use gpui::{App, Context};
use pica_buffer::{Bias, BufferOffset, Rope, Selection, SelectionSet};
use pica_editor::{HeightSumTree, Pixels, ScrollAnchor};

use super::{DirtyFlags, EditorView};

/// The primary selection and the scroll anchor of a view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewPosition {
    /// The fixed end of the primary selection.
    pub anchor: BufferOffset,
    /// The moving end of the primary selection, where the caret is drawn.
    pub head: BufferOffset,
    /// The start of the block at the top of the viewport.
    pub scroll_offset: BufferOffset,
    /// Where that block's top edge sits relative to the viewport top.
    pub scroll_y: f32,
}

/// `offset` moved inside `text` and back to the start of the grapheme
/// cluster it falls in, so a caret never lands inside `\r\n` or an emoji
/// sequence.
fn snap_to_grapheme(text: &Rope, offset: BufferOffset) -> BufferOffset {
    let clipped = text.clip_offset(offset, Bias::Left);
    if text.is_grapheme_boundary(clipped) {
        clipped
    } else {
        text.prev_grapheme_boundary(clipped)
    }
}

/// The selection `position` names, with both ends moved to grapheme
/// boundaries inside `text`.
#[must_use]
pub fn restored_selection(text: &Rope, position: &ViewPosition) -> SelectionSet {
    SelectionSet::single(Selection::new(
        snap_to_grapheme(text, position.anchor),
        snap_to_grapheme(text, position.head),
    ))
}

/// The scroll anchor `position` names. The offset is moved inside `text` and
/// then to the start of the block that contains it, which is where an anchor
/// must point; a non-finite or positive vertical offset (the block's top
/// below the viewport top) is dropped, so the block starts at the top edge.
#[must_use]
pub fn restored_anchor(
    text: &Rope,
    heights: &HeightSumTree,
    position: &ViewPosition,
) -> ScrollAnchor {
    let offset = text.clip_offset(position.scroll_offset, Bias::Left);
    let Some(block) = heights.block_at_offset(offset) else {
        return ScrollAnchor::top();
    };
    let offset_y = if position.scroll_y.is_finite() {
        position.scroll_y.min(0.0)
    } else {
        0.0
    };
    ScrollAnchor {
        offset: heights.offset_of_block(block),
        viewport_offset_y: Pixels::new(offset_y),
    }
}

impl EditorView {
    /// The selection and scroll position of this view.
    #[must_use]
    pub fn view_position(&self, cx: &App) -> ViewPosition {
        let primary = self.selections(cx).primary();
        let anchor = self.scroll_anchor(cx);
        ViewPosition {
            anchor: primary.anchor,
            head: primary.head,
            scroll_offset: anchor.offset,
            scroll_y: anchor.viewport_offset_y.get(),
        }
    }

    /// Moves this view to `position`, clamped to the current document. It
    /// changes only this pane's selection and scroll, never the text.
    pub fn restore_view_position(&mut self, position: &ViewPosition, cx: &mut Context<Self>) {
        self.cancel_wheel_motion();
        let (doc, pane) = (self.doc, self.pane);
        let restored = self.model.update(cx, |model, _| {
            let text = model.document(doc)?.text().clone();
            let selections = restored_selection(&text, position);
            model.update_pane(doc, pane, |state| {
                let anchor = restored_anchor(&text, state.heights(), position);
                state.set_selections(selections);
                state.set_scroll_anchor(anchor);
            })
        });
        if restored.is_some() {
            self.goal_x = None;
            self.invalidate(DirtyFlags::SELECTION | DirtyFlags::SCROLL, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use pica_editor::{BlockHeight, HeightState};

    use super::*;

    /// Blocks of the given byte lengths, 40 px tall each.
    fn heights(lens: &[u32]) -> HeightSumTree {
        HeightSumTree::from_blocks(lens.iter().map(|&len| BlockHeight {
            len,
            height: Pixels::new(40.0),
            state: HeightState::Estimated,
            width_epoch: 0,
        }))
    }

    fn position(anchor: usize, head: usize, scroll: usize, y: f32) -> ViewPosition {
        ViewPosition {
            anchor: BufferOffset::new(anchor),
            head: BufferOffset::new(head),
            scroll_offset: BufferOffset::new(scroll),
            scroll_y: y,
        }
    }

    #[test]
    fn a_caret_inside_a_cjk_or_emoji_char_moves_to_a_boundary() {
        let text = Rope::from("你好😀x");
        let selection = restored_selection(&text, &position(4, 8, 0, 0.0)).primary();
        assert_eq!(selection.anchor.get(), 3);
        assert_eq!(selection.head.get(), 6);
    }

    #[test]
    fn a_caret_never_lands_inside_crlf_or_a_zwj_sequence() {
        let text = Rope::from("a\r\nb");
        let selection = restored_selection(&text, &position(2, 2, 0, 0.0)).primary();
        assert_eq!(selection.head.get(), 1);
        let family = "x👨\u{200d}👩\u{200d}👧y";
        let text = Rope::from(family);
        let inside = 1 + "👨".len() + 3;
        let selection = restored_selection(&text, &position(inside, inside, 0, 0.0)).primary();
        assert_eq!(selection.head.get(), 1);
        let end = restored_selection(&text, &position(1 + family.len() - 2, 0, 0, 0.0)).primary();
        assert_eq!(end.anchor.get(), 1 + family.len() - 2);
    }

    #[test]
    fn a_selection_past_a_shortened_file_clamps_to_its_end() {
        let text = Rope::from("短文\r\n");
        let selection = restored_selection(&text, &position(2, 900, 0, 0.0)).primary();
        assert_eq!(selection.anchor.get(), 0);
        assert_eq!(selection.head.get(), text.end().get());
    }

    #[test]
    fn the_scroll_offset_maps_to_the_start_of_its_block() {
        let text = Rope::from("0123456789abcdefghij0123456789");
        let tree = heights(&[10, 10, 10]);
        let anchor = restored_anchor(&text, &tree, &position(0, 0, 14, -5.0));
        assert_eq!(anchor.offset.get(), 10);
        assert_eq!(anchor.viewport_offset_y.get(), -5.0);
    }

    #[test]
    fn a_scroll_offset_past_the_end_lands_in_the_last_block() {
        let text = Rope::from("0123456789abcdefghij");
        let tree = heights(&[10, 10]);
        let anchor = restored_anchor(&text, &tree, &position(0, 0, 5000, 0.0));
        assert_eq!(anchor.offset.get(), 10);
    }

    #[test]
    fn an_empty_document_scrolls_to_the_top() {
        let anchor = restored_anchor(&Rope::from(""), &heights(&[]), &position(0, 0, 7, -2.0));
        assert_eq!(anchor, ScrollAnchor::top());
    }

    #[test]
    fn a_bad_vertical_offset_is_dropped() {
        let text = Rope::from("0123456789");
        let tree = heights(&[10]);
        assert_eq!(
            restored_anchor(&text, &tree, &position(0, 0, 0, f32::NAN)).viewport_offset_y,
            Pixels::ZERO
        );
        assert_eq!(
            restored_anchor(&text, &tree, &position(0, 0, 0, 80.0)).viewport_offset_y,
            Pixels::ZERO
        );
    }
}
