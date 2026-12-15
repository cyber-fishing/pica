//! `DocumentSession`: dirty tracking, conflicts, byte-exact saving, block
//! diffs and multi-pane synchronisation.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferMetadata, BufferOffset, LineEnding, Revision, Rope, Selection, SelectionSet, TextEdit,
    Timestamp, Transaction, TransactionOrigin, UndoPolicy,
};
use pica_editor::{DocumentSession, PaneId, ProjectionPolicy, SessionError};
use pica_markdown::{DialectFlags, SyntaxTree};
use proptest::prelude::*;

const DOC: &str = "# 标题 🙂\r\n\r\nfirst paragraph\r\n\r\nsecond 段落 paragraph\r\n\r\nthird\r\n\r\n- a\r\n- b\r\n";

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis)
}

fn offset(bytes: usize) -> BufferOffset {
    BufferOffset::new(bytes)
}

fn session(text: &str) -> DocumentSession {
    DocumentSession::new(
        Rope::from(text),
        BufferMetadata::default(),
        DialectFlags::gfm(),
    )
}

fn insert(position: usize, text: &str) -> Transaction {
    Transaction::new(vec![TextEdit::insert(offset(position), text)])
}

fn assert_consistent(session: &DocumentSession) {
    let text = session.text();
    let fresh = SyntaxTree::parse(text, session.syntax().dialect());
    assert_eq!(
        session.syntax().green(),
        fresh.green(),
        "incremental != full parse"
    );
    for id in session.pane_ids() {
        let pane = session.pane(id).unwrap();
        pane.selections().check(text).unwrap();
        if let Some(range) = pane.marked_range() {
            assert!(range.start <= range.end);
            text.check_range(&range).unwrap();
        }
    }
}

#[test]
fn dirty_tracking_follows_the_saved_revision() {
    let mut s = session(DOC);
    let pane = s.attach_pane();
    assert!(!s.is_dirty() && !s.can_undo() && !s.can_redo());

    s.commit(Some(pane), &insert(2, "x"), None, at(0)).unwrap();
    assert!(s.is_dirty() && s.can_undo());
    assert!(s.undo(Some(pane)).unwrap().is_some());
    assert!(!s.is_dirty() && s.can_redo());
    assert!(s.redo(Some(pane)).unwrap().is_some());
    assert!(s.is_dirty());

    s.mark_saved();
    assert!(!s.is_dirty());
    assert_eq!(s.saved_revision(), s.revision());
    s.commit(Some(pane), &insert(0, "y"), None, at(5000))
        .unwrap();
    assert!(s.is_dirty());
    s.undo(Some(pane)).unwrap();
    assert!(!s.is_dirty());
    s.undo(Some(pane)).unwrap();
    assert!(s.is_dirty());
    assert!(s.undo(Some(pane)).unwrap().is_none());
    assert_consistent(&s);
}

#[test]
fn revision_conflict_changes_nothing() {
    let mut s = session(DOC);
    let a = s.attach_pane();
    let b = s.attach_pane();
    s.commit(Some(a), &insert(2, "q"), None, at(0)).unwrap();
    s.pane_mut(b)
        .unwrap()
        .set_selections(SelectionSet::caret(offset(10)));
    let (text, revision, depth) = (s.text().to_string(), s.revision(), s.can_undo());
    let selections: Vec<_> = s
        .pane_ids()
        .map(|id| s.pane(id).unwrap().selections().clone())
        .collect();

    let stale = Revision::new(revision.get() + 40);
    let error = s
        .commit(Some(b), &insert(0, "boom"), Some(stale), at(1))
        .unwrap_err();
    assert_eq!(
        error,
        SessionError::RevisionConflict {
            expected: stale,
            current: revision
        }
    );
    assert_eq!(s.text().to_string(), text);
    assert_eq!(s.revision(), revision);
    assert_eq!(s.can_undo(), depth);
    let after: Vec<_> = s
        .pane_ids()
        .map(|id| s.pane(id).unwrap().selections().clone())
        .collect();
    assert_eq!(after, selections);

    s.commit(Some(b), &insert(0, "ok"), Some(revision), at(2))
        .unwrap();
    assert!(s.text().to_string().starts_with("ok"));
}

#[test]
fn invalid_requests_leave_the_session_untouched() {
    let mut s = session(DOC);
    let pane = s.attach_pane();
    let gone = s.attach_pane();
    s.detach_pane(gone).unwrap();
    let revision = s.revision();
    assert_eq!(
        s.commit(Some(gone), &insert(0, "x"), None, at(0))
            .unwrap_err(),
        SessionError::UnknownPane(gone)
    );
    assert!(matches!(
        s.undo(Some(gone)),
        Err(SessionError::UnknownPane(_))
    ));
    let out_of_range = insert(DOC.len() + 5, "x");
    assert!(matches!(
        s.commit(Some(pane), &out_of_range, None, at(0)),
        Err(SessionError::Transaction(_))
    ));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.text().to_string(), DOC);
    assert!(!s.is_dirty());
}

#[test]
fn bytes_round_trip_keeps_untouched_regions_exact() {
    let mut original = b"\xEF\xBB\xBF".to_vec();
    original.extend_from_slice("# 标题\r\n\r\ntext 🙂 line\r\nmore\r\n\r\n- x\r\n".as_bytes());
    let mut s = DocumentSession::from_bytes(&original, DialectFlags::gfm()).unwrap();
    assert!(s.metadata().has_bom);
    assert_eq!(s.metadata().line_ending, LineEnding::Crlf);
    assert_eq!(s.to_bytes(), original);

    let marker = s.text().to_string().find("🙂").unwrap();
    s.commit(
        None,
        &Transaction::new(vec![TextEdit::replace(
            offset(marker)..offset(marker + 4),
            "猫",
        )]),
        None,
        at(0),
    )
    .unwrap();
    let mut expected = b"\xEF\xBB\xBF".to_vec();
    expected.extend_from_slice("# 标题\r\n\r\ntext 猫 line\r\nmore\r\n\r\n- x\r\n".as_bytes());
    assert_eq!(s.to_bytes(), expected);
    assert!(DocumentSession::from_bytes(b"\xFF\xFE", DialectFlags::gfm()).is_err());
}

#[test]
fn single_paragraph_edit_replaces_one_block() {
    let mut s = session(DOC);
    let pane = s.attach_pane();
    let count = s.syntax().top_level_count();
    assert!(count >= 4);
    let target = DOC.find("second").unwrap();
    let index = s.syntax().top_level_index_at(offset(target)).unwrap();

    let change = s
        .commit(Some(pane), &insert(target + 3, "XYZ"), None, at(0))
        .unwrap();
    assert_eq!(change.old_blocks, index..index + 1);
    assert_eq!(change.new_blocks, index..index + 1);
    assert_eq!(s.syntax().top_level_count(), count);
    assert!(change.input_edit.is_some());
    assert_eq!(change.origin, TransactionOrigin::User);
    assert_consistent(&s);
}

#[test]
fn block_ranges_cover_inserted_and_removed_blocks() {
    let mut s = session(DOC);
    let pane = s.attach_pane();
    let before = s.syntax().top_level_count();
    let split = DOC.find("third").unwrap();
    let change = s
        .commit(Some(pane), &insert(split, "new block\r\n\r\n"), None, at(0))
        .unwrap();
    assert!(change.new_blocks.len() > change.old_blocks.len());
    assert_eq!(
        s.syntax().top_level_count(),
        before + change.new_blocks.len() - change.old_blocks.len()
    );

    let delete = Transaction::new(vec![TextEdit::delete(offset(0)..offset(s.text().len()))]);
    let change = s.commit(Some(pane), &delete, None, at(1)).unwrap();
    assert_eq!(change.new_blocks.len(), 0);
    assert_eq!(s.syntax().top_level_count(), 0);
    assert_consistent(&s);
    s.undo(Some(pane)).unwrap();
    assert_consistent(&s);
}

#[test]
fn other_panes_follow_edits_and_the_committing_pane_takes_the_snapshot_selection() {
    let mut s = session(DOC);
    let a = s.attach_pane();
    let b = s.attach_pane();
    let target = DOC.find("second").unwrap();
    s.pane_mut(b)
        .unwrap()
        .set_selections(SelectionSet::caret(offset(target + 6)));
    s.pane_mut(b)
        .unwrap()
        .set_marked_range(Some(offset(target + 1)..offset(target + 4)));
    s.pane_mut(b)
        .unwrap()
        .set_projection(ProjectionPolicy::RawSource);

    let edit = insert(0, "你好🙂");
    let with_selection = edit.clone().with_selection(SelectionSet::caret(offset(6)));
    s.commit(Some(a), &with_selection, None, at(0)).unwrap();
    assert_eq!(
        s.pane(a).unwrap().selections().primary(),
        Selection::caret(offset(6))
    );
    let pane_b = s.pane(b).unwrap();
    assert_eq!(
        pane_b.selections().primary(),
        Selection::caret(offset(target + 6 + 10))
    );
    assert_eq!(
        pane_b.marked_range(),
        Some(offset(target + 11)..offset(target + 14))
    );
    assert_eq!(pane_b.projection(), ProjectionPolicy::RawSource);

    s.undo(Some(a)).unwrap();
    assert_eq!(
        s.pane(b).unwrap().selections().primary(),
        Selection::caret(offset(target + 6))
    );
    assert_eq!(
        s.pane(a).unwrap().selections().primary(),
        Selection::caret(offset(0))
    );
    assert_consistent(&s);
}

#[test]
fn no_op_commit_reports_no_edit_and_keeps_the_revision() {
    let mut s = session(DOC);
    let pane = s.attach_pane();
    let revision = s.revision();
    let change = s.commit(Some(pane), &insert(2, ""), None, at(0)).unwrap();
    assert_eq!(change.input_edit, None);
    assert_eq!(change.revision, revision);
    assert!(!s.is_dirty());
}

#[test]
fn a_split_clones_view_state_without_aliasing_future_changes() {
    let mut s = session(DOC);
    let left = s.attach_pane();
    s.pane_mut(left)
        .unwrap()
        .set_selections(SelectionSet::caret(offset(20)));
    s.pane_mut(left)
        .unwrap()
        .set_projection(ProjectionPolicy::RawSource);

    let right = s.attach_pane_from(left).unwrap();
    assert_ne!(left, right);
    assert_eq!(
        s.pane(right).unwrap().projection(),
        ProjectionPolicy::RawSource
    );
    assert_eq!(
        s.pane(right).unwrap().selections(),
        s.pane(left).unwrap().selections()
    );

    s.pane_mut(right)
        .unwrap()
        .set_selections(SelectionSet::caret(offset(2)));
    s.pane_mut(right)
        .unwrap()
        .set_projection(ProjectionPolicy::LiveWysiwyg);
    assert_eq!(
        s.pane(left).unwrap().selections().primary().head,
        offset(20)
    );
    assert_eq!(
        s.pane(left).unwrap().projection(),
        ProjectionPolicy::RawSource
    );
    assert_consistent(&s);
}

#[test]
fn agent_commit_without_a_pane_uses_its_origin() {
    let mut s = session(DOC);
    let pane = s.attach_pane();
    s.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::caret(offset(20)));
    let agent = insert(0, "note\r\n\r\n").with_origin(TransactionOrigin::Agent {
        client: "test".into(),
    });
    let change = s.commit(None, &agent, Some(s.revision()), at(0)).unwrap();
    assert_eq!(
        change.origin,
        TransactionOrigin::Agent {
            client: "test".into()
        }
    );
    assert_eq!(
        s.pane(pane).unwrap().selections().primary(),
        Selection::caret(offset(20 + 8))
    );
    assert_consistent(&s);
}

const SNIPPETS: [&str; 10] = [
    "x",
    "你好",
    "🙂",
    "\r\n",
    "\n\n",
    "# ",
    "```\n",
    "- ",
    "> ",
    "[a]: /u\n",
];

#[derive(Clone, Debug)]
enum Step {
    Commit {
        pane: usize,
        a: usize,
        b: usize,
        c: usize,
        snippet: usize,
        coalesce: bool,
    },
    Undo(usize),
    Redo(usize),
    Select(usize, usize, usize),
    Mark(usize, usize, usize),
}

fn step_strategy() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (0..4usize, any::<usize>(), any::<usize>(), any::<usize>(), 0..SNIPPETS.len(), any::<bool>())
            .prop_map(|(pane, a, b, c, snippet, coalesce)| Step::Commit { pane, a, b, c, snippet, coalesce }),
        1 => (0..4usize).prop_map(Step::Undo),
        1 => (0..4usize).prop_map(Step::Redo),
        2 => (0..3usize, any::<usize>(), any::<usize>()).prop_map(|(p, a, b)| Step::Select(p, a, b)),
        1 => (0..3usize, any::<usize>(), any::<usize>()).prop_map(|(p, a, b)| Step::Mark(p, a, b)),
    ]
}

fn boundaries(text: &Rope) -> Vec<usize> {
    let string = text.to_string();
    let mut all: Vec<usize> = string.char_indices().map(|(index, _)| index).collect();
    all.push(string.len());
    all
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn panes_stay_synchronised(
        pane_count in 2..4usize,
        steps in prop::collection::vec(step_strategy(), 1..40),
    ) {
        let mut s = session(DOC);
        let panes: Vec<PaneId> = (0..pane_count).map(|_| s.attach_pane()).collect();
        let pick = |index: usize| panes.get(index % pane_count).copied().unwrap();
        for (tick, step) in steps.into_iter().enumerate() {
            let bounds = boundaries(s.text());
            let bound = |n: usize| offset(bounds[n % bounds.len()]);
            match step {
                Step::Commit { pane, a, b, c, snippet, coalesce } => {
                    let committing = (pane < pane_count).then(|| pick(pane));
                    let mut points = [bound(a), bound(b), bound(c)];
                    points.sort();
                    let insertion = SNIPPETS[snippet];
                    let edits = if a % 3 == 0 {
                        vec![TextEdit::insert(points[0], insertion)]
                    } else {
                        vec![
                            TextEdit::replace(points[0]..points[1], insertion),
                            TextEdit::delete(points[1]..points[2]),
                        ]
                    };
                    let policy = if coalesce { UndoPolicy::Coalesce } else { UndoPolicy::Boundary };
                    let transaction = Transaction::new(edits.clone()).with_undo_policy(policy);
                    let carets: Vec<(PaneId, Option<BufferOffset>)> = panes
                        .iter()
                        .map(|&id| {
                            let set = s.pane(id).unwrap().selections();
                            (id, (set.selections().len() == 1 && set.primary().is_empty()).then(|| set.primary().head))
                        })
                        .collect();
                    s.commit(committing, &transaction, None, at(tick as u64 * 10)).unwrap();
                    if let [edit] = edits.as_slice() {
                        for (id, caret) in carets {
                            if Some(id) == committing {
                                continue;
                            }
                            if let Some(caret) = caret.filter(|&c| c > edit.range.start) {
                                let now = s.pane(id).unwrap().selections().primary().head;
                                prop_assert_eq!(now, caret + edit.replacement.len());
                            }
                        }
                    }
                }
                Step::Undo(pane) => {
                    let committing = (pane < pane_count).then(|| pick(pane));
                    s.undo(committing).unwrap();
                }
                Step::Redo(pane) => {
                    let committing = (pane < pane_count).then(|| pick(pane));
                    s.redo(committing).unwrap();
                }
                Step::Select(pane, a, b) => {
                    s.pane_mut(pick(pane)).unwrap()
                        .set_selections(SelectionSet::single(Selection::new(bound(a), bound(b))));
                }
                Step::Mark(pane, a, b) => {
                    let (lo, hi) = (bound(a).min(bound(b)), bound(a).max(bound(b)));
                    s.pane_mut(pick(pane)).unwrap().set_marked_range(Some(lo..hi));
                }
            }
            assert_consistent(&s);
        }
    }
}

#[test]
fn multi_edit_undo_redo_keeps_secondary_pane_between_disjoint_edits() {
    // 100 ASCII bytes plus CRLF, CJK, and emoji so offsets strictly between the
    // two disjoint edits are exercised across multi-byte and CRLF boundaries.
    let text = "0123456789abcdefghij\r\nmiddle 中文 🙂 section 0123456789abcdefghij\r\ntrailing 0123456789abcdefghij\r\n";
    let mut s = session(text);
    let pane_a = s.attach_pane();
    let pane_b = s.attach_pane();
    let pane_c = s.attach_pane();

    let middle = text.find("中文").unwrap();
    let emoji = text.find("🙂").unwrap();
    let after_emoji = emoji + "🙂".len();
    let second_edit_at = text.find("trailing").unwrap();
    assert!(10 < middle && after_emoji < second_edit_at);

    // Pane B: caret strictly between the two disjoint edits (right after "中文").
    let pane_b_caret = offset(middle + "中文".len());
    s.pane_mut(pane_b)
        .unwrap()
        .set_selections(SelectionSet::caret(pane_b_caret));

    // Pane C: reversed selection across "中文 🙂" and marked IME range.
    let pane_c_sel = Selection::new(offset(after_emoji), offset(middle));
    let pane_c_mark = offset(middle)..offset(middle + "中文".len());
    s.pane_mut(pane_c)
        .unwrap()
        .set_selections(SelectionSet::single(pane_c_sel));
    s.pane_mut(pane_c)
        .unwrap()
        .set_marked_range(Some(pane_c_mark.clone()));

    let first_insert = "前🙂\r\n";
    let second_insert = "后中";
    let shift = first_insert.len();
    let tx = Transaction::new(vec![
        TextEdit::insert(offset(10), first_insert),
        TextEdit::insert(offset(second_edit_at), second_insert),
    ])
    .with_undo_policy(UndoPolicy::Boundary);
    s.commit(Some(pane_a), &tx, None, at(10)).unwrap();
    assert_consistent(&s);

    assert_eq!(
        s.pane(pane_b).unwrap().selections().primary(),
        Selection::caret(pane_b_caret + shift)
    );
    assert_eq!(
        s.pane(pane_c).unwrap().selections().primary(),
        Selection::new(offset(after_emoji + shift), offset(middle + shift))
    );
    assert_eq!(
        s.pane(pane_c).unwrap().marked_range(),
        Some(offset(middle + shift)..offset(middle + "中文".len() + shift))
    );

    // Undo in Pane A must restore Pane B and Pane C to their exact original
    // positions instead of snapping them to the end of the covering hull.
    let undone = s.undo(Some(pane_a)).unwrap().unwrap();
    assert!(undone.input_edit.is_some());
    assert_consistent(&s);
    assert_eq!(
        s.pane(pane_b).unwrap().selections().primary(),
        Selection::caret(pane_b_caret)
    );
    assert_eq!(s.pane(pane_c).unwrap().selections().primary(), pane_c_sel);
    assert_eq!(
        s.pane(pane_c).unwrap().marked_range(),
        Some(pane_c_mark.clone())
    );

    // Redo restores the exact shifted offsets again.
    s.redo(Some(pane_a)).unwrap().unwrap();
    assert_consistent(&s);
    assert_eq!(
        s.pane(pane_b).unwrap().selections().primary(),
        Selection::caret(pane_b_caret + shift)
    );
    assert_eq!(
        s.pane(pane_c).unwrap().selections().primary(),
        Selection::new(offset(after_emoji + shift), offset(middle + shift))
    );
    assert_eq!(
        s.pane(pane_c).unwrap().marked_range(),
        Some(offset(middle + shift)..offset(middle + "中文".len() + shift))
    );

    // Undo once more and type in Pane B at its restored caret: text must land
    // immediately after "中文" in the original middle section.
    s.undo(Some(pane_a)).unwrap().unwrap();
    let caret_now = s.pane(pane_b).unwrap().selections().primary().head;
    assert_eq!(caret_now, pane_b_caret);
    s.commit(Some(pane_b), &insert(caret_now.get(), "!"), None, at(20))
        .unwrap();
    assert_consistent(&s);
    assert!(s.text().to_string().contains("middle 中文! 🙂 section"));
}
