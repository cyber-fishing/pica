//! End-to-end equivalence of compact replacements and explicit transactions.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferOffset, Selection, SelectionSet, TextEdit, Timestamp, Transaction, TransactionError,
};
use pica_editor::{
    DocumentSession, FindOptions, FindState, PreparedBulk, ReplaceError, ReplaceScope, SessionError,
};
use pica_markdown::{DialectFlags, SyntaxTree};

fn at(offset: usize) -> BufferOffset {
    BufferOffset::new(offset)
}

fn session(text: &str) -> DocumentSession {
    DocumentSession::from_bytes(text.as_bytes(), DialectFlags::gfm()).unwrap()
}

fn matches(doc: &DocumentSession, query: &str) -> FindState {
    let mut state = FindState::new();
    state
        .set_query(
            query,
            FindOptions {
                regex: true,
                case_sensitive: true,
                whole_word: false,
            },
        )
        .unwrap();
    state.search(doc.text(), doc.revision());
    state
}

#[test]
fn compact_operations_leave_the_same_panes_anchors_and_parses_as_explicit_edits() {
    let line = "cat 猫 abc cat\r\n";
    let source = line.repeat(330);
    for replacement in ["", "鸟🐦", "$1$1", "${1}x $0", "x\r\n\r\n"] {
        let mut plain = session(&source);
        let mut compact = session(&source);
        let owner = plain.attach_pane();
        assert_eq!(compact.attach_pane(), owner);
        let peer = plain.attach_pane();
        assert_eq!(compact.attach_pane(), peer);
        let pos = line.len() * 259;
        let selection = SelectionSet::new(
            Selection::new(at(pos + 3), at(pos + 1)),
            [Selection::caret(at(pos + 8)), Selection::new(at(4), at(7))],
        );
        let mut trackers = Vec::new();
        for doc in [&mut plain, &mut compact] {
            doc.pane_mut(owner)
                .unwrap()
                .set_selections(selection.clone());
            let other = doc.pane_mut(peer).unwrap();
            other.set_selections(SelectionSet::single(Selection::new(at(8), at(pos + 14))));
            other.set_marked_range(Some(at(pos + 4)..at(pos + 7)));
            trackers.push(doc.track(selection.clone()));
        }
        let rev = plain.revision();
        let found = matches(&plain, "(cat)|猫");
        let txn = found.replace_all(plain.text(), replacement).unwrap();
        let bulk = found
            .replace_batch(compact.text(), replacement, ReplaceScope::All, usize::MAX)
            .unwrap()
            .unwrap();
        assert!(bulk.write_count() < txn.edits.len() / 30);
        let ready = PreparedBulk::new(compact.syntax(), bulk);
        let reference = plain
            .commit(Some(owner), &txn, Some(rev), Timestamp::from_millis(3))
            .unwrap();
        let applied = compact.commit_bulk(Some(owner), ready, rev).unwrap();
        assert_eq!(reference, applied);
        for step in 0..=4 {
            if step > 0 {
                for doc in [&mut plain, &mut compact] {
                    if step % 2 == 1 {
                        doc.undo(Some(owner)).unwrap().unwrap();
                    } else {
                        doc.redo(Some(owner)).unwrap().unwrap();
                    }
                }
            }
            assert_eq!(plain.to_bytes(), compact.to_bytes());
            assert_eq!(plain.is_dirty(), compact.is_dirty());
            assert_eq!(plain.tracked(trackers[0]), compact.tracked(trackers[1]));
            assert_eq!(
                compact.syntax().green(),
                SyntaxTree::parse(compact.text(), DialectFlags::gfm()).green()
            );
            for pane in [owner, peer] {
                let normal = plain.pane(pane).unwrap();
                let actual = compact.pane(pane).unwrap();
                assert_eq!(actual.selections(), normal.selections());
                assert_eq!(actual.marked_range(), normal.marked_range());
            }
        }
    }
}

#[test]
fn staged_edits_from_a_different_document_or_older_revision_cannot_publish() {
    let mut doc = session("about a cat");
    let other = session("about a bat");
    let rev = doc.revision();
    let find = matches(&doc, "cat");
    let batch = find
        .replace_batch(doc.text(), "dog", ReplaceScope::All, 16)
        .unwrap()
        .unwrap();
    let stale = PreparedBulk::new(doc.syntax(), batch.clone());
    let mismatched = PreparedBulk::new(other.syntax(), batch);
    assert!(matches!(
        doc.commit_bulk(None, mismatched, rev),
        Err(SessionError::Transaction(
            TransactionError::SnapshotMismatch
        ))
    ));
    assert!(!doc.is_dirty());
    let tx = Transaction::new(vec![TextEdit::insert(at(0), "new ")]);
    doc.commit(None, &tx, Some(rev), Timestamp::from_millis(1))
        .unwrap();
    assert!(matches!(
        doc.commit_bulk(None, stale, rev),
        Err(SessionError::RevisionConflict { .. })
    ));
    assert_eq!(doc.text().to_string(), "new about a cat");
    doc.undo(None).unwrap().unwrap();
    assert!(doc.undo(None).unwrap().is_none());
}

#[test]
fn exact_regex_interpolation_active_scope_cancellation_and_limits() {
    let source = "cat猫 cat";
    let query = "(?P<pet>cat)(猫)?";
    let regex = regex::Regex::new(query).unwrap();
    let doc = session(source);
    let mut find = matches(&doc, query);
    find.select_next(at(4));
    for sub in [
        "$0",
        "$1x",
        "$$${pet}:$2!",
        "${1}${1}",
        "$8-$不在",
        "$",
        "猫",
    ] {
        let batch = find
            .replace_batch(doc.text(), sub, ReplaceScope::All, 4096)
            .unwrap();
        let expected = regex.replace_all(source, sub);
        assert_eq!(batch.is_none(), expected == source);
        assert_eq!(
            batch.as_ref().map_or(doc.text(), |b| b.text()).to_string(),
            expected
        );
    }
    let single = find
        .replace_batch(doc.text(), "xyz", ReplaceScope::Active, 3)
        .unwrap()
        .unwrap();
    assert_eq!(single.text().to_string(), "cat猫 xyz");
    for (template, budget) in [("$0$0", 9), ("$0$0", 12), ("123", 5), ("${pet}!", 7)] {
        assert!(matches!(
            find.replace_batch(doc.text(), template, ReplaceScope::All, budget),
            Err(ReplaceError::TooLarge)
        ));
    }
    let long = session(&"cat ".repeat(30_000));
    let stop = std::cell::Cell::new(0);
    let result = matches(&long, query).replace_batch_cancellable(
        long.text(),
        "dog",
        ReplaceScope::All,
        1_000_000,
        || {
            stop.set(stop.get() + 1);
            stop.get() == 40
        },
    );
    assert!(matches!(result, Err(ReplaceError::Cancelled)));
    assert_eq!(stop.get(), 40);
    assert!(!long.is_dirty());
}

#[test]
fn unchanged_matches_preserve_peer_selections_and_do_not_create_edits() {
    let mut doc = session("cat CAT cat");
    let rev = doc.revision();
    let peer = doc.attach_pane();
    doc.pane_mut(peer)
        .unwrap()
        .set_selections(SelectionSet::single(Selection::new(at(1), at(2))));
    let found = matches(&doc, "(?i)(cat)");
    assert!(found.replace_all(doc.text(), "$1").is_none());
    assert!(
        found
            .replace_batch(doc.text(), "$0", ReplaceScope::All, 100)
            .unwrap()
            .is_none()
    );
    let batch = found
        .replace_batch(doc.text(), "cat", ReplaceScope::All, 100)
        .unwrap()
        .unwrap();
    assert_eq!(batch.hull().start, at(4));
    assert_eq!(batch.hull().old_end, at(7));
    let ready = PreparedBulk::new(doc.syntax(), batch);
    doc.commit_bulk(None, ready, rev).unwrap();
    assert_eq!(doc.text().to_string(), "cat cat cat");
    assert_eq!(
        doc.pane(peer).unwrap().selections().primary(),
        Selection::new(at(1), at(2))
    );
    doc.undo(None).unwrap().unwrap();
    assert_eq!(doc.text().to_string(), "cat CAT cat");
    assert!(!doc.is_dirty());
}
