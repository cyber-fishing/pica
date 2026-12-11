//! Undo history: snapshots, revisions, dirty tracking and coalescing.

// Tests may unwrap: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use pica_buffer::{
    Bias, BufferOffset, EditSpan, HistoryConfig, InputEdit, Rope, Selection, SelectionSet,
    TextEdit, Timestamp, Transaction, TransactionError, TransactionOrigin, UndoHistory, UndoPolicy,
    transform_offset_spans,
};
use proptest::prelude::*;

fn at(value: usize) -> BufferOffset {
    BufferOffset::new(value)
}

fn ms(value: u64) -> Timestamp {
    Timestamp::from_millis(value)
}

fn history(text: &str) -> UndoHistory {
    UndoHistory::new(Rope::from(text), SelectionSet::caret(at(0)))
}

/// Types `text` at the end of the document with the given policy.
fn type_at_end(history: &mut UndoHistory, text: &str, policy: UndoPolicy, time: u64) {
    let end = history.text().end();
    let before = SelectionSet::caret(end);
    let transaction = Transaction::new(vec![TextEdit::insert(end, text)]).with_undo_policy(policy);
    history.apply(&transaction, &before, ms(time)).unwrap();
}

#[test]
fn undo_back_to_the_saved_state_is_not_dirty() {
    let mut history = history("hello");
    assert!(!history.is_dirty());
    type_at_end(&mut history, "!", UndoPolicy::Boundary, 0);
    assert!(history.is_dirty());
    history.undo().unwrap();
    assert!(!history.is_dirty());
    assert_eq!(history.text().to_string(), "hello");
    history.redo().unwrap();
    assert!(history.is_dirty());

    history.mark_saved();
    assert!(!history.is_dirty());
    history.undo().unwrap();
    assert!(history.is_dirty());
    history.redo().unwrap();
    assert!(!history.is_dirty());
}

#[test]
fn retyping_the_saved_text_is_a_new_revision() {
    let mut history = history("a");
    let saved = history.revision();
    type_at_end(&mut history, "b", UndoPolicy::Boundary, 0);
    history.undo().unwrap();
    assert_eq!(history.revision(), saved);
    type_at_end(&mut history, "b", UndoPolicy::Boundary, 10);
    assert_ne!(history.revision(), saved);
    // The redo branch is gone after a new edit.
    assert!(history.redo().is_none());
    assert_eq!(history.redo_depth(), 0);
}

#[test]
fn undo_restores_the_selection_from_before_the_edit() {
    let mut history = history("abc");
    let before = SelectionSet::single(Selection::new(at(1), at(3)));
    let transaction = Transaction::new(vec![TextEdit::delete(at(1)..at(3))]);
    history.apply(&transaction, &before, ms(0)).unwrap();
    assert_eq!(history.current().selection(), &SelectionSet::caret(at(1)));
    let restored = history.undo().unwrap();
    assert_eq!(restored.snapshot.selection(), &before);
    assert_eq!(restored.snapshot.text().to_string(), "abc");
}

#[test]
fn explicit_selection_is_used_and_validated() {
    let mut history = history("ab");
    let caret = SelectionSet::caret(at(0));
    let transaction = Transaction::new(vec![TextEdit::insert(at(0), "你")])
        .with_selection(SelectionSet::caret(at(3)))
        .with_origin(TransactionOrigin::Agent {
            client: "test-agent".into(),
        });
    history.apply(&transaction, &caret, ms(0)).unwrap();
    assert_eq!(history.current().selection(), &SelectionSet::caret(at(3)));

    let revision = history.revision();
    let bad = Transaction::new(vec![TextEdit::insert(at(0), "x")])
        .with_selection(SelectionSet::caret(at(2)));
    assert!(matches!(
        history.apply(&bad, &caret, ms(1)),
        Err(TransactionError::Selection(_))
    ));
    let overlapping = Transaction::new(vec![
        TextEdit::delete(at(0)..at(3)),
        TextEdit::delete(at(1)..at(4)),
    ]);
    assert!(matches!(
        history.apply(&overlapping, &caret, ms(2)),
        Err(TransactionError::Edit(_))
    ));
    let stale = SelectionSet::caret(at(99));
    assert!(
        history
            .apply(&Transaction::new(vec![]), &stale, ms(3))
            .is_err()
    );
    assert_eq!(history.revision(), revision);
    assert_eq!(history.text().to_string(), "你ab");
}

#[test]
fn coalescing_merges_quick_edits_and_respects_boundaries() {
    let mut history = history("");
    for (index, letter) in ["h", "e", "l"].iter().enumerate() {
        type_at_end(
            &mut history,
            letter,
            UndoPolicy::Coalesce,
            index as u64 * 100,
        );
    }
    assert_eq!(history.undo_depth(), 1);
    // A long pause starts a new step.
    type_at_end(&mut history, "l", UndoPolicy::Coalesce, 5000);
    assert_eq!(history.undo_depth(), 2);
    // A boundary is its own step, and the next coalescing edit does not
    // merge into it.
    type_at_end(&mut history, " ", UndoPolicy::Boundary, 5050);
    type_at_end(&mut history, "o", UndoPolicy::Coalesce, 5060);
    assert_eq!(history.undo_depth(), 4);

    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "hell ");
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "hell");
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "hel");
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "");
    assert!(history.undo().is_none());
}

#[test]
fn saving_breaks_coalescing_so_undo_reaches_the_saved_text() {
    let mut history = history("");
    type_at_end(&mut history, "a", UndoPolicy::Coalesce, 0);
    history.mark_saved();
    type_at_end(&mut history, "b", UndoPolicy::Coalesce, 10);
    assert!(history.is_dirty());
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "a");
    assert!(!history.is_dirty());
}

#[test]
fn ignored_edits_fold_into_the_current_step() {
    let mut history = history("x");
    // An IME composition: the first update opens a step, later ones fold in.
    type_at_end(&mut history, "n", UndoPolicy::Boundary, 0);
    let end = history.text().end();
    let composition = Transaction::new(vec![TextEdit::replace(at(1)..end, "你")])
        .with_undo_policy(UndoPolicy::Ignore);
    history
        .apply(&composition, &SelectionSet::caret(end), ms(5))
        .unwrap();
    assert_eq!(history.text().to_string(), "x你");
    assert_eq!(history.undo_depth(), 1);
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "x");
}

#[test]
fn ignored_edit_without_an_open_step_still_keeps_the_previous_state() {
    let mut history = history("x");
    type_at_end(&mut history, "y", UndoPolicy::Ignore, 0);
    assert_eq!(history.text().to_string(), "xy");
    assert!(history.is_dirty());
    assert_eq!(history.undo_depth(), 1);
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "x");
    assert!(!history.is_dirty());

    // Redo and undo again: after a redo no step is open either.
    history.redo().unwrap();
    type_at_end(&mut history, "z", UndoPolicy::Ignore, 1);
    assert_eq!(history.text().to_string(), "xyz");
    assert_eq!(history.undo_depth(), 2);
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "xy");
}

#[test]
fn ignored_edit_after_saving_can_be_undone_to_the_saved_text() {
    let mut history = history("");
    type_at_end(&mut history, "a", UndoPolicy::Boundary, 0);
    type_at_end(&mut history, "b", UndoPolicy::Ignore, 1);
    history.mark_saved();
    type_at_end(&mut history, "c", UndoPolicy::Ignore, 2);
    assert!(history.is_dirty());
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "ab");
    assert!(!history.is_dirty());
}

#[test]
fn ignored_edit_after_undo_returns_to_the_pre_edit_text() {
    let mut history = history("a");
    type_at_end(&mut history, "b", UndoPolicy::Boundary, 0);
    history.undo().unwrap();
    type_at_end(&mut history, "c", UndoPolicy::Ignore, 1);
    assert_eq!(history.text().to_string(), "ac");
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "a");
    assert!(!history.is_dirty());
    assert!(history.undo().is_none());
}

#[test]
fn undo_and_redo_report_the_changed_span() {
    let mut history = history("你好");
    let end = history.text().end();
    let edit = Transaction::new(vec![TextEdit::replace(at(3)..end, "🙂🙂")]);
    history
        .apply(&edit, &SelectionSet::caret(end), ms(0))
        .unwrap();
    let undone = history.undo().unwrap().edit;
    assert_eq!(
        undone,
        InputEdit {
            start: at(3),
            old_end: at(11),
            new_end: at(6)
        }
    );
    let redone = history.redo().unwrap().edit;
    assert_eq!(redone, undone.inverse());
}

#[test]
fn folded_edits_compose_their_hulls() {
    let mut history = history("abcdef");
    type_at_end(&mut history, "g", UndoPolicy::Coalesce, 0);
    let first = Transaction::new(vec![TextEdit::insert(at(0), "你")])
        .with_undo_policy(UndoPolicy::Coalesce);
    history
        .apply(&first, &SelectionSet::caret(at(0)), ms(10))
        .unwrap();
    let ignored =
        Transaction::new(vec![TextEdit::delete(at(4)..at(5))]).with_undo_policy(UndoPolicy::Ignore);
    history
        .apply(&ignored, &SelectionSet::caret(at(0)), ms(20))
        .unwrap();
    assert_eq!(history.undo_depth(), 1);
    let before = history.text().to_string();
    let change = history.undo().unwrap();
    assert_hull_is_valid(&before, &change.snapshot.text().to_string(), change.edit);
    assert_eq!(change.snapshot.text().to_string(), "abcdef");
    // The hull spans from the inserted "你" to the end of the typed "g".
    assert_eq!(change.edit.start, at(0));
}

/// Checks that `edit` is a valid hull of the difference between `old` and
/// `new`.
fn assert_hull_is_valid(old: &str, new: &str, edit: InputEdit) {
    let (start, old_end, new_end) = (edit.start.get(), edit.old_end.get(), edit.new_end.get());
    assert!(
        start <= old_end && old_end <= old.len(),
        "old range {edit:?}"
    );
    assert!(
        start <= new_end && new_end <= new.len(),
        "new range {edit:?}"
    );
    assert_eq!(
        &old.as_bytes()[..start],
        &new.as_bytes()[..start],
        "{edit:?}"
    );
    assert_eq!(
        &old.as_bytes()[old_end..],
        &new.as_bytes()[new_end..],
        "{edit:?}"
    );
    assert_eq!(old.len() - old_end, new.len() - new_end, "{edit:?}");
}

#[test]
fn no_op_transactions_only_move_the_selection() {
    let mut history = history("abc");
    let revision = history.revision();
    let transaction = Transaction::new(vec![TextEdit::insert(at(1), "")])
        .with_selection(SelectionSet::caret(at(2)));
    history
        .apply(&transaction, &SelectionSet::caret(at(0)), ms(0))
        .unwrap();
    assert_eq!(history.revision(), revision);
    assert_eq!(history.undo_depth(), 0);
    assert_eq!(history.current().selection(), &SelectionSet::caret(at(2)));
}

#[test]
fn history_depth_is_bounded() {
    let config = HistoryConfig {
        max_depth: 5,
        coalesce_window: Duration::ZERO,
    };
    let mut history = UndoHistory::with_config(Rope::new(), SelectionSet::default(), config);
    for step in 0..20 {
        type_at_end(&mut history, "x", UndoPolicy::Boundary, step);
    }
    assert_eq!(history.undo_depth(), 5);
    while history.undo().is_some() {}
    assert_eq!(history.text().len(), 15);
    assert!(history.is_dirty());
    assert_eq!(HistoryConfig::default().max_depth, 1000);
}

proptest! {
    #[test]
    fn undo_k_then_redo_k_restores_everything(
        words in prop::collection::vec("[a-z你🙂\n]{1,4}", 1..30),
        k in 0usize..40,
    ) {
        let mut history = history("");
        for (index, word) in words.iter().enumerate() {
            type_at_end(&mut history, word, UndoPolicy::Boundary, index as u64);
        }
        let snapshot = history.current().clone();
        let mut states = vec![snapshot.clone()];
        let undone = k.min(history.undo_depth());
        for _ in 0..undone {
            states.push(history.undo().unwrap().snapshot.clone());
        }
        for expected in states.iter().rev().skip(1) {
            let redone = history.redo().unwrap().snapshot;
            prop_assert_eq!(redone.text().to_string(), expected.text().to_string());
            prop_assert_eq!(redone.selection(), expected.selection());
            prop_assert_eq!(redone.revision(), expected.revision());
        }
        prop_assert_eq!(history.current(), &snapshot);
        prop_assert!(history.redo().is_none());
    }
}

#[derive(Clone, Debug)]
enum Op {
    Apply {
        policy: u8,
        from: usize,
        to: usize,
        text: String,
        gap: u64,
    },
    Undo,
    Redo,
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (0u8..3, any::<usize>(), any::<usize>(), "[a-z你🙂\n]{0,4}", 0u64..2500).prop_map(
            |(policy, from, to, text, gap)| Op::Apply { policy, from, to, text, gap }
        ),
        2 => Just(Op::Undo),
        2 => Just(Op::Redo),
    ]
}

proptest! {
    #[test]
    fn undo_and_redo_hulls_describe_the_actual_difference(
        ops in prop::collection::vec(op_strategy(), 1..60),
    ) {
        let mut history = history("a你b🙂c");
        let mut now = 0u64;
        for op in ops {
            let before = history.text().to_string();
            let change = match op {
                Op::Apply { policy, from, to, text, gap } => {
                    now += gap;
                    let boundaries: Vec<usize> = (0..=before.len())
                        .filter(|&i| before.is_char_boundary(i))
                        .collect();
                    let a = boundaries[from % boundaries.len()];
                    let b = boundaries[to % boundaries.len()];
                    let policy = match policy {
                        0 => UndoPolicy::Coalesce,
                        1 => UndoPolicy::Boundary,
                        _ => UndoPolicy::Ignore,
                    };
                    let transaction = Transaction::new(vec![TextEdit::replace(at(a.min(b))..at(a.max(b)), text)])
                        .with_undo_policy(policy);
                    history
                        .apply(&transaction, &SelectionSet::caret(at(0)), ms(now))
                        .unwrap();
                    continue;
                }
                Op::Undo => history.undo().map(|c| (c.snapshot.text().to_string(), c.edit)),
                Op::Redo => history.redo().map(|c| (c.snapshot.text().to_string(), c.edit)),
            };
            if let Some((after, edit)) = change {
                assert_hull_is_valid(&before, &after, edit);
            }
        }
    }
}

#[test]
fn marking_an_older_revision_saved_keeps_later_edits_dirty() {
    let mut history = history("a");
    type_at_end(&mut history, "b", UndoPolicy::Boundary, 0);
    let written = history.revision();
    type_at_end(&mut history, "c", UndoPolicy::Boundary, 10);
    history.mark_saved_at(written);
    assert_eq!(history.saved_revision(), written);
    assert!(
        history.is_dirty(),
        "the edit made during the write is unsaved"
    );
    history.undo().unwrap();
    assert!(!history.is_dirty(), "undo returns to the written text");
    history.mark_saved_at(pica_buffer::Revision::new(u64::MAX));
    assert_eq!(
        history.saved_revision(),
        written,
        "future revisions are ignored"
    );
}

#[test]
fn breaking_the_step_lets_undo_land_exactly_on_the_captured_text() {
    let mut history = history("a");
    type_at_end(&mut history, "b", UndoPolicy::Coalesce, 0);
    type_at_end(&mut history, "c", UndoPolicy::Coalesce, 10);
    let captured = history.revision();
    history.break_step();
    type_at_end(&mut history, "d", UndoPolicy::Coalesce, 20);
    history.mark_saved_at(captured);
    assert!(history.is_dirty());
    history.undo().unwrap();
    assert_eq!(history.text().to_string(), "abc");
    assert_eq!(history.revision(), captured);
    assert!(!history.is_dirty(), "undo returns to the written text");
}

#[test]
fn multi_edit_undo_and_redo_preserve_exact_disjoint_edit_spans() {
    let base: String = (0..100).map(|i| (b'a' + (i % 26) as u8) as char).collect();
    let mut history = history(&base);
    let tx = Transaction::new(vec![
        TextEdit::insert(at(10), "x"),
        TextEdit::insert(at(90), "y"),
    ]);
    history
        .apply(&tx, &SelectionSet::caret(at(0)), ms(0))
        .unwrap();

    // Undo reports both the covering hull (for incremental reparse) and the
    // two disjoint inverse spans (for exact coordinate mapping).
    let undone = history.undo().unwrap();
    assert_eq!(
        undone.edit,
        InputEdit {
            start: at(10),
            old_end: at(92),
            new_end: at(90),
        }
    );
    assert_eq!(
        undone.edits,
        &[
            EditSpan {
                start: at(10),
                old_end: at(11),
                new_len: 0,
            },
            EditSpan {
                start: at(91),
                old_end: at(92),
                new_len: 0,
            },
        ]
    );
    assert_eq!(
        transform_offset_spans(at(51), Bias::Left, undone.edits),
        at(50)
    );
    assert_eq!(
        transform_offset_spans(at(51), Bias::Right, undone.edits),
        at(50)
    );
    let undone_edit = undone.edit;

    // Redo restores the exact forward spans so byte 50 maps back to 51.
    let redone = history.redo().unwrap();
    assert_eq!(redone.edit, undone_edit.inverse());
    assert_eq!(
        redone.edits,
        &[
            EditSpan {
                start: at(10),
                old_end: at(10),
                new_len: 1,
            },
            EditSpan {
                start: at(90),
                old_end: at(90),
                new_len: 1,
            },
        ]
    );
    assert_eq!(
        transform_offset_spans(at(50), Bias::Right, redone.edits),
        at(51)
    );
}

#[test]
fn coalesced_disjoint_multi_edits_preserve_middle_offsets_on_undo_and_redo() {
    let base: String = "0123456789".repeat(10);
    let mut history = history(&base);
    let first = Transaction::new(vec![
        TextEdit::insert(at(10), "你"),
        TextEdit::insert(at(90), "🙂"),
    ])
    .with_undo_policy(UndoPolicy::Coalesce);
    history
        .apply(&first, &SelectionSet::caret(at(10)), ms(0))
        .unwrap();
    // Second coalesced multi-edit appends right after each first edit.
    let second = Transaction::new(vec![
        TextEdit::insert(at(13), "好"),
        TextEdit::insert(at(97), "\r\n"),
    ])
    .with_undo_policy(UndoPolicy::Coalesce);
    history
        .apply(&second, &SelectionSet::caret(at(13)), ms(100))
        .unwrap();
    assert_eq!(history.undo_depth(), 1);

    // Middle byte 50 shifted by +6 ("你好") -> 56; undo restores 50, redo restores 56.
    let undone = history.undo().unwrap();
    assert_eq!(undone.edits.len(), 2);
    assert_eq!(
        transform_offset_spans(at(56), Bias::Right, undone.edits),
        at(50)
    );
    assert_eq!(
        transform_offset_spans(at(56), Bias::Left, undone.edits),
        at(50)
    );
    let redone = history.redo().unwrap();
    assert_eq!(redone.edits.len(), 2);
    assert_eq!(
        transform_offset_spans(at(50), Bias::Right, redone.edits),
        at(56)
    );
}
