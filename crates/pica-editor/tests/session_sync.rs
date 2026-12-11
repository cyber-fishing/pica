//! Pane synchronisation details of `DocumentSession`: IME range edges and
//! changed block ranges.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferMetadata, BufferOffset, Rope, TextEdit, TextSource, Timestamp, Transaction,
};
use pica_editor::{DocumentSession, PaneId};
use pica_markdown::{DialectFlags, SyntaxTree};
use proptest::prelude::*;

const DOC: &str = "# 标题 🙂\r\n\r\nfirst paragraph\r\n\r\nsecond 段落 paragraph\r\n\r\nthird\r\n\r\n- a\r\n- b\r\n";

const SNIPPETS: [&str; 8] = ["x", "你好", "🙂", "\r\n", "\n\n", "# ", "```\n", "- "];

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

fn boundaries(text: &Rope) -> Vec<usize> {
    let string = text.to_string();
    let mut all: Vec<usize> = string.char_indices().map(|(index, _)| index).collect();
    all.push(string.len());
    all
}

fn assert_consistent(session: &DocumentSession) {
    let fresh = SyntaxTree::parse(session.text(), session.syntax().dialect());
    assert_eq!(session.syntax().green(), fresh.green());
}

fn pane_with_marked_world() -> (DocumentSession, PaneId, PaneId, usize) {
    let mut s = session("hello world\n");
    let a = s.attach_pane();
    let b = s.attach_pane();
    s.pane_mut(b)
        .unwrap()
        .set_marked_range(Some(offset(6)..offset(11)));
    (s, a, b, 6)
}

fn marked_text(s: &DocumentSession, pane: PaneId) -> String {
    let range = s.pane(pane).unwrap().marked_range().unwrap();
    s.text().slice(range).into_owned()
}

#[test]
fn marked_range_does_not_absorb_insertions_at_its_edges() {
    let (mut s, a, b, start) = pane_with_marked_world();
    s.commit(Some(a), &insert(11, "!!"), None, at(0)).unwrap();
    assert_eq!(marked_text(&s, b), "world");
    s.commit(Some(a), &insert(start, "big "), None, at(1))
        .unwrap();
    assert_eq!(marked_text(&s, b), "world");
    assert_eq!(
        s.pane(b).unwrap().marked_range(),
        Some(offset(10)..offset(15))
    );
}

#[test]
fn marked_range_grows_inside_and_collapses_when_deleted() {
    let (mut s, a, b, start) = pane_with_marked_world();
    s.commit(Some(a), &insert(start + 2, "--"), None, at(0))
        .unwrap();
    assert_eq!(marked_text(&s, b), "wo--rld");

    let delete = Transaction::new(vec![TextEdit::delete(offset(4)..offset(13))]);
    s.commit(Some(a), &delete, None, at(1)).unwrap();
    let range = s.pane(b).unwrap().marked_range().unwrap();
    assert!(range.is_empty());
    assert_consistent(&s);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn changed_block_ranges_stay_consistent_with_untouched_blocks(
        edits in prop::collection::vec((any::<usize>(), any::<usize>(), 0..SNIPPETS.len()), 1..12),
    ) {
        let mut s = session(DOC);
        let pane = s.attach_pane();
        for (tick, (a, b, snippet)) in edits.into_iter().enumerate() {
            let count = s.syntax().top_level_count();
            let before: Vec<_> = (0..count)
                .map(|block| s.syntax().top_level_green(block).unwrap().clone())
                .collect();
            let bounds = boundaries(s.text());
            let mut points = [bounds[a % bounds.len()], bounds[b % bounds.len()]];
            points.sort();
            let transaction = Transaction::new(vec![TextEdit::replace(
                offset(points[0])..offset(points[1]),
                SNIPPETS[snippet],
            )]);
            let change = s.commit(Some(pane), &transaction, None, at(tick as u64 * 10)).unwrap();
            let new_count = s.syntax().top_level_count();
            if change.input_edit.is_some() {
                prop_assert_eq!(change.old_blocks.start, change.new_blocks.start);
                prop_assert_eq!(count - change.old_blocks.end, new_count - change.new_blocks.end);
            }
            for index in (0..change.old_blocks.start).chain(change.old_blocks.end..count) {
                let new_index = if index < change.old_blocks.start {
                    index
                } else {
                    index - change.old_blocks.end + change.new_blocks.end
                };
                prop_assert_eq!(
                    s.syntax().top_level_green(new_index).unwrap(),
                    &before[index]
                );
            }
            assert_consistent(&s);
        }
    }
}
