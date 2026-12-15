//! An escaped pipe in a table cell (`\|`) is one editing unit: no delete,
//! selection edit or typed text separates the backslash from its pipe, so a
//! cell never splits and a header row never stops being a table (#55).

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferMetadata, BufferOffset, LineEnding, Rope, Selection, SelectionSet, Timestamp, Transaction,
};
use pica_editor::commands::{backspace, delete_forward, insert_text};
use pica_editor::{DocumentSession, PaneId, PaneState, TableView};
use pica_markdown::{DialectFlags, SyntaxTree};

/// CJK and emoji around the escape, in the header and in a body row.
const DOC: &str = "| 甲\\|🙂 | c |\n|------|---|\n| 乙\\|😀 | d |\n";

fn doc(crlf: bool) -> String {
    if crlf {
        DOC.replace('\n', "\r\n")
    } else {
        DOC.to_owned()
    }
}

/// Byte offset of the `n`th `\|` of `text` (the backslash).
fn escape(text: &str, n: usize) -> usize {
    text.match_indices("\\|").nth(n).expect("escape").0
}

fn open(text: &str, selection: Selection) -> (DocumentSession, PaneId) {
    let metadata = BufferMetadata {
        has_bom: false,
        line_ending: if text.contains('\r') {
            LineEnding::Crlf
        } else {
            LineEnding::Lf
        },
    };
    let mut session = DocumentSession::new(Rope::from(text), metadata, DialectFlags::gfm());
    let pane = session.attach_pane();
    session
        .pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::single(selection));
    (session, pane)
}

fn at(offset: usize) -> BufferOffset {
    BufferOffset::new(offset)
}

/// Cells per row of the table (header, body rows), or `None` when the text
/// is no table any more.
fn shape(text: &str) -> Option<(usize, Vec<usize>)> {
    let rope = Rope::from(text);
    let tree = SyntaxTree::parse(&rope, DialectFlags::gfm());
    let table = TableView::at(&tree, BufferOffset::ZERO)?;
    let width = |row: usize| {
        (0..8)
            .take_while(|&c| table.cell_range(row, c).is_some())
            .count()
    };
    Some((width(0), (1..=table.body_row_count()).map(width).collect()))
}

/// Runs `command`, commits it, checks the result against a fresh parse and
/// that one undo restores the original; returns the new text.
fn apply(
    text: &str,
    selection: Selection,
    command: impl Fn(&DocumentSession, &PaneState) -> Option<Transaction>,
) -> String {
    let (mut session, pane) = open(text, selection);
    let transaction = command(&session, session.pane(pane).unwrap()).expect("the command applies");
    session
        .commit(Some(pane), &transaction, None, Timestamp::from_millis(1))
        .unwrap();
    let after = session.text().to_string();
    let fresh = SyntaxTree::parse(session.text(), DialectFlags::gfm());
    assert_eq!(session.syntax().green(), fresh.green(), "incremental tree");
    session.undo(Some(pane)).unwrap().unwrap();
    assert_eq!(session.text().to_string(), text, "one undo restores it");
    after
}

fn assert_same_shape(before: &str, after: &str) {
    assert_eq!(
        shape(after),
        shape(before),
        "{after:?} keeps the table shape"
    );
    assert!(!after.replace("\\|", "").contains("甲|"), "{after:?}");
}

#[test]
fn delete_before_a_visible_pipe_removes_the_escape_with_it() {
    for crlf in [false, true] {
        let text = doc(crlf);
        for n in [0, 1] {
            let slash = escape(&text, n);
            let after = apply(&text, Selection::caret(at(slash)), delete_forward);
            let mut expected = text.clone();
            expected.replace_range(slash..slash + 2, "");
            assert_eq!(after, expected, "crlf {crlf}, escape {n}");
            assert_eq!(shape(&after), shape(&text), "no new column");
        }
    }
}

#[test]
fn backspace_after_a_visible_pipe_removes_the_escape_with_it() {
    for crlf in [false, true] {
        let text = doc(crlf);
        for n in [0, 1] {
            let slash = escape(&text, n);
            let after = apply(&text, Selection::caret(at(slash + 2)), backspace);
            let mut expected = text.clone();
            expected.replace_range(slash..slash + 2, "");
            assert_eq!(after, expected, "crlf {crlf}, escape {n}");
            assert_eq!(shape(&after), shape(&text));
        }
    }
}

#[test]
fn neighbours_of_the_escape_delete_as_usual() {
    for crlf in [false, true] {
        let text = doc(crlf);
        let slash = escape(&text, 0);
        // Backspace before the backslash removes `甲`; Delete after the
        // pipe removes `🙂`.
        let after = apply(&text, Selection::caret(at(slash)), backspace);
        assert_eq!(after, text.replacen("甲", "", 1));
        let after = apply(&text, Selection::caret(at(slash + 2)), delete_forward);
        assert_eq!(after, text.replacen("🙂", "", 1));
    }
}

/// A caret between the two bytes (where no click or arrow key puts it, but
/// an API or a stale selection may) never leaves a bare pipe behind.
#[test]
fn a_caret_inside_the_escape_keeps_it_whole() {
    for crlf in [false, true] {
        let text = doc(crlf);
        for n in [0, 1] {
            let inside = Selection::caret(at(escape(&text, n) + 1));
            for after in [
                apply(&text, inside, delete_forward),
                apply(&text, inside, backspace),
                apply(&text, inside, |s, p| insert_text(s, p, "x")),
                apply(&text, inside, |s, p| insert_text(s, p, "中")),
            ] {
                assert_same_shape(&text, &after);
                assert!(after.matches("\\|").count() >= 1, "{after:?}");
            }
            let typed = apply(&text, inside, |s, p| insert_text(s, p, "中"));
            let slash = escape(&text, n);
            let mut expected = text.clone();
            expected.insert(slash, '中');
            assert_eq!(typed, expected, "typed before the escape");
        }
    }
}

#[test]
fn a_selection_ending_inside_the_escape_covers_all_of_it() {
    for crlf in [false, true] {
        let text = doc(crlf);
        for n in [0, 1] {
            let slash = escape(&text, n);
            let first = text[..slash].chars().last().unwrap().len_utf8();
            let ending = Selection::new(at(slash - first), at(slash + 1));
            let starting = Selection::new(at(slash + 1), at(slash + 2 + 4));
            let reversed = Selection::new(at(slash + 1), at(slash - first));
            for selection in [ending, starting, reversed] {
                let after = apply(&text, selection, delete_forward);
                assert_same_shape(&text, &after);
                assert_eq!(
                    after.matches("\\|").count(),
                    1,
                    "{selection:?}: only this escape went, with its pipe: {after:?}"
                );
                let replaced = apply(&text, selection, |s, p| insert_text(s, p, "🙂"));
                assert_same_shape(&text, &replaced);
            }
        }
    }
}

/// While an IME composition is active, deletion belongs to the composition.
#[test]
fn ime_composition_still_freezes_deletion() {
    let text = doc(false);
    let slash = escape(&text, 0);
    let (mut session, pane) = open(&text, Selection::caret(at(slash)));
    session
        .pane_mut(pane)
        .unwrap()
        .set_marked_range(Some(at(slash)..at(slash)));
    let state = session.pane(pane).unwrap();
    assert!(delete_forward(&session, state).is_none());
    assert!(backspace(&session, state).is_none());
}

/// Outside a table a `\|` is an ordinary escape: deleting the backslash
/// alone is fine and nothing is merged.
#[test]
fn outside_a_table_the_backslash_deletes_alone() {
    let text = "甲\\|🙂\n";
    let after = apply(text, Selection::caret(at(3)), delete_forward);
    assert_eq!(after, "甲|🙂\n");
}

#[test]
fn even_backslashes_before_pipe_stay_escaped_on_insert_and_text_escape() {
    use pica_editor::{escape_cell_insert, escape_cell_text};

    assert_eq!(escape_cell_text("a|b"), "a\\|b");
    assert_eq!(escape_cell_text("a\\|b"), "a\\|b");
    assert_eq!(escape_cell_text("a\\\\|b"), "a\\\\\\|b");
    assert_eq!(escape_cell_text("a\\\\\\|b"), "a\\\\\\|b");
    assert_eq!(escape_cell_insert("|", None), "\\|");
    assert_eq!(escape_cell_insert("|", Some('\\')), "|");
    assert_eq!(escape_cell_insert("\\\\|", None), "\\\\\\|");

    // Typing `|` right after `\\` inside a table cell inserts `\|` so the cell
    // does not split into two columns.
    let src = "| a\\\\ | b |\n| --- | --- |\n| 1 | 2 |\n";
    let pos = src.find("a\\\\").unwrap() + 3;
    let after = apply(src, Selection::caret(at(pos)), |s, p| {
        insert_text(s, p, "|")
    });
    assert_eq!(after, "| a\\\\\\| | b |\n| --- | --- |\n| 1 | 2 |\n");
    assert_eq!(shape(&after), shape(src));
}
