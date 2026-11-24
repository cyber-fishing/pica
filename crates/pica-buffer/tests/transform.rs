//! Offset transformation, anchors and selections mapped through edit batches.

// Tests may unwrap: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    Anchor, Bias, BufferOffset, Rope, Selection, SelectionSet, TextEdit, transform_offset,
};
use proptest::prelude::*;

fn at(value: usize) -> BufferOffset {
    BufferOffset::new(value)
}

#[test]
fn insertion_point_follows_the_bias() {
    let edits = [TextEdit::insert(at(3), "xyz")];
    assert_eq!(transform_offset(at(3), Bias::Left, &edits), at(3));
    assert_eq!(transform_offset(at(3), Bias::Right, &edits), at(6));
    assert_eq!(transform_offset(at(2), Bias::Right, &edits), at(2));
    assert_eq!(transform_offset(at(4), Bias::Left, &edits), at(7));
}

#[test]
fn offsets_inside_a_replaced_range_collapse_to_its_ends() {
    // "0123456789": replace 2..6 with "ab". The ends map to the ends of the
    // replacement whatever the bias; only strictly interior offsets follow it.
    let edits = [TextEdit::replace(at(2)..at(6), "ab")];
    for bias in [Bias::Left, Bias::Right] {
        assert_eq!(transform_offset(at(2), bias, &edits), at(2));
        assert_eq!(transform_offset(at(6), bias, &edits), at(4));
    }
    for offset in 3..=5 {
        assert_eq!(transform_offset(at(offset), Bias::Left, &edits), at(2));
        assert_eq!(transform_offset(at(offset), Bias::Right, &edits), at(4));
    }
    assert_eq!(transform_offset(at(7), Bias::Left, &edits), at(5));
    let deletion = [TextEdit::delete(at(2)..at(6))];
    assert_eq!(transform_offset(at(4), Bias::Right, &deletion), at(2));
}

#[test]
fn touching_edits_pick_first_for_left_and_last_for_right() {
    let edits = [
        TextEdit::delete(at(1)..at(3)),
        TextEdit::insert(at(3), "XY"),
        TextEdit::replace(at(3)..at(4), "Z"),
    ];
    assert_eq!(transform_offset(at(3), Bias::Left, &edits), at(1));
    // Offset 3 is the start of the last (non-empty) edit, which maps it to
    // the start of its replacement: after the inserted "XY", before "Z".
    assert_eq!(transform_offset(at(3), Bias::Right, &edits), at(3));
    assert_eq!(transform_offset(at(5), Bias::Left, &edits), at(5));
}

#[test]
fn bias_only_decides_insertions_and_interior_offsets() {
    // Each case: edit range, replacement length, offset, expected (Left, Right).
    let cases = [
        // offset < s
        (4, 8, 3, 1, (1, 1)),
        // offset > e: shifted by n - (e - s)
        (4, 8, 3, 10, (9, 9)),
        // pure insertion at the offset
        (4, 4, 3, 4, (4, 7)),
        // non-empty range, offset == s
        (4, 8, 3, 4, (4, 4)),
        // non-empty range, offset == e
        (4, 8, 3, 8, (7, 7)),
        // strictly inside the deleted text
        (4, 8, 3, 6, (4, 7)),
        // deletion: n == 0
        (4, 8, 0, 8, (4, 4)),
        (4, 8, 0, 5, (4, 4)),
        // replacement longer than the range
        (4, 6, 5, 6, (9, 9)),
    ];
    for (start, end, new_len, offset, (left, right)) in cases {
        let edits = [TextEdit::replace(at(start)..at(end), "x".repeat(new_len))];
        assert_eq!(
            transform_offset(at(offset), Bias::Left, &edits),
            at(left),
            "left: {start}..{end} -> {new_len} bytes, offset {offset}"
        );
        assert_eq!(
            transform_offset(at(offset), Bias::Right, &edits),
            at(right),
            "right: {start}..{end} -> {new_len} bytes, offset {offset}"
        );
    }
}

#[test]
fn replacing_text_that_touches_a_selection_edge_keeps_the_selection() {
    // "abcd": another pane replaces 1..3 with "XY".
    let edits = [TextEdit::replace(at(1)..at(3), "XY")];
    assert_eq!(
        Selection::new(at(0), at(3)).transform(&edits),
        Selection::new(at(0), at(3))
    );
    assert_eq!(
        Selection::new(at(1), at(4)).transform(&edits),
        Selection::new(at(1), at(4))
    );
    assert_eq!(
        Selection::new(at(3), at(0)).transform(&edits),
        Selection::new(at(3), at(0))
    );
}

#[test]
fn anchors_keep_their_bias() {
    let edits = [TextEdit::insert(at(0), "你")];
    let left = Anchor::new(at(0), Bias::Left).transform(&edits);
    let right = Anchor::new(at(0), Bias::Right).transform(&edits);
    assert_eq!(left, Anchor::new(at(0), Bias::Left));
    assert_eq!(right, Anchor::new(at(3), Bias::Right));
}

#[test]
fn selection_sets_are_sorted_merged_and_track_the_primary() {
    let set = SelectionSet::new(
        Selection::new(at(12), at(8)),
        [
            Selection::caret(at(20)),
            Selection::new(at(0), at(4)),
            Selection::new(at(6), at(10)),
            Selection::caret(at(4)),
            Selection::caret(at(20)),
        ],
    );
    assert_eq!(
        set.selections(),
        &[
            Selection::new(at(0), at(4)),
            Selection::new(at(12), at(6)),
            Selection::caret(at(20)),
        ]
    );
    assert_eq!(set.primary_index(), 1);
    assert!(set.primary().is_reversed());

    // Adjacent non-empty selections stay separate.
    let adjacent = SelectionSet::new(Selection::new(at(0), at(3)), [Selection::new(at(3), at(5))]);
    assert_eq!(adjacent.selections().len(), 2);
}

#[test]
fn selections_do_not_grow_at_their_edges_and_carets_stick_right() {
    let edits = [TextEdit::insert(at(2), "ab"), TextEdit::insert(at(5), "cd")];
    let selection = Selection::new(at(5), at(2)).transform(&edits);
    assert_eq!(selection, Selection::new(at(7), at(4)));
    assert_eq!(
        Selection::caret(at(2)).transform(&edits),
        Selection::caret(at(4))
    );

    let swallowed =
        Selection::new(at(3), at(4)).transform(&[TextEdit::replace(at(1)..at(6), "xyz")]);
    assert_eq!(swallowed, Selection::caret(at(4)));
}

#[test]
fn transformed_sets_merge_selections_that_collide() {
    let set = SelectionSet::new(Selection::caret(at(1)), [Selection::caret(at(5))]);
    let merged = set.transform(&[TextEdit::delete(at(0)..at(6))]);
    assert_eq!(merged.selections(), &[Selection::caret(at(0))]);
    assert_eq!(merged.primary(), Selection::caret(at(0)));
}

#[test]
fn clip_moves_ends_onto_valid_offsets() {
    let rope = Rope::from("a你b");
    let set = SelectionSet::new(Selection::new(at(2), at(99)), []);
    assert_eq!(set.clip(&rope).primary(), Selection::new(at(1), at(5)));
    assert!(set.check(&rope).is_err());
    assert!(set.clip(&rope).check(&rope).is_ok());
}

const ATOMS: &[&str] = &[
    "a",
    "b",
    "你",
    "🙂",
    "e\u{301}",
    "\n",
    "\r\n",
    "\r",
    "👨\u{200d}👧",
];

fn text_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(ATOMS), 0..40).prop_map(|atoms| atoms.concat())
}

fn boundaries(text: &str) -> Vec<usize> {
    (0..=text.len())
        .filter(|&i| text.is_char_boundary(i))
        .collect()
}

/// Builds a valid sorted, non-overlapping batch for `text` from raw numbers.
fn batch(text: &str, raw: &[(usize, usize, String)]) -> Vec<TextEdit> {
    let valid = boundaries(text);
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
    fn transformation_is_monotonic_and_lands_on_boundaries(
        text in text_strategy(),
        raw in prop::collection::vec((any::<usize>(), any::<usize>(), text_strategy()), 0..5),
    ) {
        let edits = batch(&text, &raw);
        let mut rope = Rope::from(text.as_str());
        rope.apply_edits(&edits).unwrap();
        let new_text = rope.to_string();

        let valid = boundaries(&text);
        let mut previous = [BufferOffset::ZERO; 2];
        for &offset in &valid {
            let left = transform_offset(at(offset), Bias::Left, &edits);
            let right = transform_offset(at(offset), Bias::Right, &edits);
            prop_assert!(left <= right);
            prop_assert!(left >= previous[0] && right >= previous[1], "not monotonic at {}", offset);
            previous = [left, right];
            prop_assert!(rope.is_char_boundary(left) && rope.is_char_boundary(right));

            let touched = edits.iter().any(|edit| edit.range.start.get() <= offset && offset <= edit.range.end.get());
            if !touched {
                // Untouched positions keep their surrounding text.
                prop_assert_eq!(left, right);
                prop_assert_eq!(text[offset..].chars().next(), new_text[left.get()..].chars().next());
                prop_assert_eq!(text[..offset].chars().last(), new_text[..left.get()].chars().last());
            }
        }
        prop_assert_eq!(transform_offset(at(text.len()), Bias::Right, &edits), rope.end());

        let set = SelectionSet::new(
            Selection::new(at(valid[raw.len() % valid.len()]), at(*valid.last().unwrap())),
            valid.iter().step_by(3).map(|&offset| Selection::caret(at(offset))),
        );
        let mapped = set.transform(&edits);
        prop_assert!(mapped.check(&rope).is_ok());
        for pair in mapped.selections().windows(2) {
            prop_assert!(pair[0].end() <= pair[1].start());
        }
    }
}
