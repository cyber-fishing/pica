//! Cross-check compressed edits and exact positions against individual writes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    Bias, BufferOffset, BulkEditBuilder, EditError, EditSpan, InputEdit, Rope, SelectionSet,
    TextEdit, Timestamp, Transaction, TransactionError, UndoHistory, UndoPolicy,
    transform_offset_spans,
};
use proptest::prelude::*;

fn at(n: usize) -> BufferOffset {
    BufferOffset::new(n)
}

fn compare(source: &str, edits: &[TextEdit], positions: &[usize]) {
    let text = Rope::from(source);
    let mut builder = BulkEditBuilder::new(&text);
    for edit in edits {
        builder.push(edit.range.clone(), &edit.replacement).unwrap();
    }
    let edit = builder.finish().unwrap().unwrap();
    let mut expected = text.clone();
    expected.apply_edits(edits).unwrap();
    assert_eq!(edit.text().to_string(), expected.to_string());
    assert_eq!(Some(edit.hull()), InputEdit::covering(edits));
    let mut history = UndoHistory::new(text, SelectionSet::default());
    let rev = history.apply_bulk(&edit, &SelectionSet::default()).unwrap();
    let forward = EditSpan::from_batch(edits);
    let inverse = EditSpan::invert_batch(&forward);
    for i in 0..4 {
        let (change, spans) = if i % 2 == 0 {
            (history.undo().unwrap(), &inverse)
        } else {
            (history.redo().unwrap(), &forward)
        };
        let actual = change.bulk.unwrap();
        for pos in positions {
            let offset = at(*pos);
            for bias in [Bias::Left, Bias::Right] {
                assert_eq!(
                    actual.transform(offset, bias),
                    transform_offset_spans(offset, bias, spans),
                    "i={i}, offset={pos}, bias={bias:?}"
                );
            }
        }
    }
    assert_eq!(history.revision(), rev);
    assert_eq!(history.text().to_string(), expected.to_string());
}

#[test]
fn insertions_and_deletions_at_the_same_offset_cross_pages_in_both_directions() {
    let mut edits = vec![TextEdit::insert(at(1), "猫"); 1030];
    edits.extend((1..1032).map(|n| TextEdit::delete(at(n)..at(n + 1))));
    edits.push(TextEdit::replace(at(1032)..at(1033), "abcd"));
    compare(
        &"a".repeat(1034),
        &edits,
        &[
            0, 1, 2, 3, 255, 256, 257, 1025, 1031, 1032, 1033, 3090, 3091, 3092, 3096,
        ],
    );
}

#[test]
fn mixed_wide_lengths_and_unicode_survive_chunk_boundaries() {
    let source = "a猫\r\n".repeat(11_000);
    let edits = vec![
        TextEdit::insert(at(0), "📎"),
        TextEdit::replace(at(1)..at(4), "b"),
        TextEdit::replace(at(6)..at(32_400), "湖".repeat(7100)),
        TextEdit::delete(at(32_400)..at(32_404)),
        TextEdit::replace(at(33_000)..at(33_001), "b".repeat(252)),
        TextEdit::insert(at(source.len()), "🐟"),
    ];
    compare(
        &source,
        &edits,
        &(0..=source.len() + 5).step_by(17).collect::<Vec<_>>(),
    );
}

#[test]
fn invalid_edits_never_enter_a_batch_and_stale_batches_never_publish() {
    let source = Rope::from("猫珠");
    let mut builder = BulkEditBuilder::new(&source);
    builder.push(at(0)..at(0), "").unwrap();
    assert!(matches!(
        builder.push(at(1)..at(3), "bad"),
        Err(EditError::InvalidRange { .. })
    ));
    assert!(builder.push(at(3)..at(7), "bad").is_err());
    builder.push(at(0)..at(3), "a").unwrap();
    assert!(matches!(
        builder.push(at(0)..at(0), "bad"),
        Err(EditError::Overlapping { .. })
    ));
    builder.push(at(3)..at(6), "b").unwrap();
    let batch = builder.finish().unwrap().unwrap();
    assert_eq!(batch.write_count(), 1);
    assert_eq!(batch.text().to_string(), "ab");
    let mut history = UndoHistory::new(Rope::from("abc"), SelectionSet::default());
    assert_eq!(
        history.apply_bulk(&batch, &SelectionSet::default()),
        Err(TransactionError::SnapshotMismatch)
    );
    assert_eq!(history.text().to_string(), "abc");
    assert_eq!(history.undo_depth(), 0);
}

#[test]
fn ignore_composes_logical_edits_inside_a_write() {
    let text = Rope::from("xy xy xy");
    let mut builder = BulkEditBuilder::new(&text);
    for index in [0, 3, 6] {
        builder.push(at(index)..at(index + 2), "x").unwrap();
    }
    let batch = builder.finish().unwrap().unwrap();
    let mut h = UndoHistory::new(text, SelectionSet::default());
    h.apply_bulk(&batch, &SelectionSet::default()).unwrap();
    let ignore =
        Transaction::new(vec![TextEdit::insert(at(5), "!")]).with_undo_policy(UndoPolicy::Ignore);
    h.apply(&ignore, &SelectionSet::default(), Timestamp::from_millis(4))
        .unwrap();
    let change = h.undo().unwrap();
    assert_eq!(change.snapshot.text().to_string(), "xy xy xy");
    assert_eq!(
        transform_offset_spans(at(2), Bias::Right, change.edits),
        at(3)
    );
    assert!(change.bulk.is_none());
    assert_eq!(h.redo().unwrap().snapshot.text().to_string(), "x x x!");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn varying_gaps_lengths_and_bias_match_plain_spans(
        runs in prop::collection::vec((0_usize..5,0_usize..4,0_usize..5), 270..630),
        checks in prop::collection::vec(0_usize..4800, 10..45),
    ) {
        let mut last = 0;
        let mut edits = Vec::new();
        for (gap,old,new) in runs {
            let start = last + gap;
            last = start + old;
            edits.push(TextEdit::replace(at(start)..at(last), "z".repeat(new)));
        }
        compare(&"a".repeat(last + 1), &edits, &checks);
    }
}
