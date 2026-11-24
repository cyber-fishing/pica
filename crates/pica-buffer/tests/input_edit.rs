//! The hull of a change: covering, composition, inversion and offset mapping.

// Tests may unwrap: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    Anchor, Bias, BufferOffset, InputEdit, Rope, Selection, SelectionSet, TextEdit,
    transform_offset,
};
use proptest::prelude::*;

fn at(value: usize) -> BufferOffset {
    BufferOffset::new(value)
}

fn hull(start: usize, old_end: usize, new_end: usize) -> InputEdit {
    InputEdit {
        start: at(start),
        old_end: at(old_end),
        new_end: at(new_end),
    }
}

fn apply(text: &str, edits: &[TextEdit]) -> String {
    let mut rope = Rope::from(text);
    rope.apply_edits(edits).unwrap();
    rope.to_string()
}

/// Whether `edit` is a valid hull of the difference between `old` and `new`.
fn is_valid_hull(old: &str, new: &str, edit: InputEdit) -> bool {
    let (start, old_end, new_end) = (edit.start.get(), edit.old_end.get(), edit.new_end.get());
    start <= old_end
        && old_end <= old.len()
        && start <= new_end
        && new_end <= new.len()
        && old.as_bytes()[..start] == new.as_bytes()[..start]
        && old.as_bytes()[old_end..] == new.as_bytes()[new_end..]
}

#[test]
fn covering_spans_the_first_to_the_last_real_edit() {
    assert_eq!(InputEdit::covering(&[]), None);
    assert_eq!(InputEdit::covering(&[TextEdit::insert(at(2), "")]), None);

    let single = [TextEdit::replace(at(3)..at(6), "ab")];
    assert_eq!(InputEdit::covering(&single), Some(hull(3, 6, 5)));

    // "你好🙂" is 3 + 3 + 4 bytes. Delete "你", no-op, insert "x" before "🙂".
    let batch = [
        TextEdit::delete(at(0)..at(3)),
        TextEdit::insert(at(3), ""),
        TextEdit::insert(at(6), "x"),
    ];
    let covering = InputEdit::covering(&batch).unwrap();
    assert_eq!(covering, hull(0, 6, 4));
    let old = "你好🙂";
    assert!(is_valid_hull(old, &apply(old, &batch), covering));
}

#[test]
fn inverse_swaps_the_ends() {
    let edit = hull(2, 9, 4);
    assert_eq!(edit.inverse(), hull(2, 4, 9));
    assert_eq!(edit.inverse().inverse(), edit);
}

fn batch_strategy() -> impl Strategy<Value = Vec<(usize, usize, String)>> {
    prop::collection::vec((any::<usize>(), any::<usize>(), "[a-z你🙂]{0,3}"), 1..4)
}

/// Builds a valid sorted, non-overlapping batch for `text`.
fn batch(text: &str, raw: &[(usize, usize, String)]) -> Vec<TextEdit> {
    let valid: Vec<usize> = (0..=text.len())
        .filter(|&i| text.is_char_boundary(i))
        .collect();
    let mut ranges: Vec<(usize, usize, String)> = raw
        .iter()
        .map(|(a, b, insert)| {
            let a = valid[a % valid.len()];
            let b = valid[b % valid.len()];
            (a.min(b), a.max(b), insert.clone())
        })
        .collect();
    ranges.sort();
    let mut edits = Vec::new();
    let mut previous_end = 0;
    for (start, end, insert) in ranges {
        if start >= previous_end {
            previous_end = end;
            edits.push(TextEdit::replace(at(start)..at(end), insert));
        }
    }
    edits
}

proptest! {
    #[test]
    fn then_is_a_valid_hull_of_two_successive_batches(
        first in batch_strategy(),
        second in batch_strategy(),
    ) {
        let text = "a你b🙂c\nde";
        let first = batch(text, &first);
        let middle = apply(text, &first);
        let second = batch(&middle, &second);
        let last = apply(&middle, &second);

        let covering_first = InputEdit::covering(&first);
        let covering_second = InputEdit::covering(&second);
        if let (Some(h1), Some(h2)) = (covering_first, covering_second) {
            prop_assert!(is_valid_hull(text, &middle, h1));
            prop_assert!(is_valid_hull(&middle, &last, h2));
            let composed = h1.then(h2);
            prop_assert!(is_valid_hull(text, &last, composed), "{:?}", composed);
            prop_assert!(is_valid_hull(&last, text, composed.inverse()));
        }
    }

    #[test]
    fn input_edit_maps_offsets_like_the_equivalent_single_edit(
        start in 0usize..20,
        len in 0usize..10,
        new_len in 0usize..10,
        offset in 0usize..40,
    ) {
        let edit = TextEdit::replace(at(start)..at(start + len), "x".repeat(new_len));
        let hull = InputEdit::covering(std::slice::from_ref(&edit));
        let Some(hull) = hull else { return Ok(()); };
        for bias in [Bias::Left, Bias::Right] {
            prop_assert_eq!(
                hull.transform_offset(at(offset), bias),
                transform_offset(at(offset), bias, std::slice::from_ref(&edit))
            );
        }
    }
}

#[test]
fn then_composes_concrete_cjk_and_emoji_edits() {
    let text = "你好🙂世界";
    let first = [TextEdit::replace(at(3)..at(10), "ab")];
    let middle = apply(text, &first);
    assert_eq!(middle, "你ab世界");
    let second = [TextEdit::insert(at(0), "🙂")];
    let last = apply(&middle, &second);

    let h1 = InputEdit::covering(&first).unwrap();
    let h2 = InputEdit::covering(&second).unwrap();
    let composed = h1.then(h2);
    assert_eq!(composed, hull(0, 10, 9));
    assert!(is_valid_hull(text, &last, composed));
}

#[test]
fn anchors_and_selections_follow_a_hull() {
    let edit = hull(1, 3, 4);
    assert_eq!(
        Anchor::new(at(1), Bias::Left).transform_input_edit(edit),
        Anchor::new(at(1), Bias::Left)
    );
    assert_eq!(
        Anchor::new(at(2), Bias::Right).transform_input_edit(edit),
        Anchor::new(at(4), Bias::Right)
    );
    let batch = [TextEdit::replace(at(1)..at(3), "XYZ")];
    let selection = Selection::new(at(0), at(3));
    assert_eq!(
        selection.transform_input_edit(edit),
        selection.transform(&batch)
    );
    assert_eq!(
        selection.transform_input_edit(edit),
        Selection::new(at(0), at(4))
    );

    let set = SelectionSet::new(Selection::caret(at(2)), [Selection::new(at(3), at(5))]);
    assert_eq!(set.transform_input_edit(edit), set.transform(&batch));
}
