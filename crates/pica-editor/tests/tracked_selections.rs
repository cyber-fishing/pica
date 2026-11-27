//! Tracked selections: asynchronous work inserts where the user meant even
//! when the text changed meanwhile.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferMetadata, BufferOffset, Rope, SelectionSet, TextEdit, Timestamp, Transaction,
};
use pica_editor::{DocumentSession, commands};
use pica_markdown::DialectFlags;

fn session(text: &str) -> DocumentSession {
    DocumentSession::new(
        Rope::from(text),
        BufferMetadata::default(),
        DialectFlags::gfm(),
    )
}

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis)
}

fn insert(position: usize, text: &str) -> Transaction {
    Transaction::new(vec![TextEdit::insert(BufferOffset::new(position), text)])
}

fn caret(session: &DocumentSession, id: pica_editor::TrackId) -> usize {
    session.tracked(id).unwrap().primary().head.get()
}

#[test]
fn typing_before_and_after_the_caret_moves_only_what_follows() {
    for (text, marker) in [
        ("你好🙂\r\n\r\nend", "你好🙂"),
        ("plain\r\n\r\nend", "plain"),
    ] {
        let mut session = session(text);
        let pane = session.attach_pane();
        let caret_at = marker.len();
        let id = session.track(SelectionSet::caret(BufferOffset::new(caret_at)));

        session
            .commit(Some(pane), &insert(0, "前 🙂"), None, at(1))
            .unwrap();
        let shifted = caret_at + "前 🙂".len();
        assert_eq!(caret(&session, id), shifted, "text typed before");

        let end = session.text().len();
        session
            .commit(Some(pane), &insert(end, "tail"), None, at(2))
            .unwrap();
        assert_eq!(caret(&session, id), shifted, "text typed after");

        session
            .commit(None, &insert(shifted, "X"), None, at(3))
            .unwrap();
        assert_eq!(
            caret(&session, id),
            shifted + 1,
            "typed exactly at the caret"
        );
    }
}

#[test]
fn the_embed_lands_at_the_mapped_position_and_undo_follows() {
    let mut session = session("ab\r\n\r\ncd\r\n");
    let pane = session.attach_pane();
    let id = session.track(SelectionSet::caret(BufferOffset::new(2)));
    session
        .commit(Some(pane), &insert(0, "🙂"), None, at(1))
        .unwrap();
    let revision = session.revision();
    let tracked = session.tracked(id).unwrap().clone();
    let paste = commands::paste_at(
        &session,
        session.pane(pane).unwrap(),
        &tracked,
        "![](a.png)",
    )
    .expect("paste");
    session
        .commit(Some(pane), &paste, Some(revision), at(2))
        .unwrap();
    assert!(session.text().to_string().starts_with("🙂ab"));
    assert!(session.text().to_string().contains("![](a.png)"));

    // Undo the embed, then the typing: the tracked caret stays valid.
    session.undo(Some(pane)).unwrap();
    session.undo(Some(pane)).unwrap();
    assert_eq!(caret(&session, id), 2);
    session.redo(Some(pane)).unwrap();
    assert_eq!(caret(&session, id), 2 + "🙂".len());
}

#[test]
fn untracking_and_whole_text_replacement_drop_the_selection() {
    let mut session = session("hello");
    let id = session.track(SelectionSet::caret(BufferOffset::new(2)));
    session.untrack(id);
    assert!(session.tracked(id).is_none());
    let id = session.track(SelectionSet::caret(BufferOffset::new(2)));
    session
        .replace_from_disk(Rope::from("other"), BufferMetadata::default())
        .unwrap();
    assert!(session.tracked(id).is_none());
}
