//! `TableView`, `TableOp` / `table_rewrite` and `escape_cell_text`: exact
//! edits, the reparse contract for every operation and table shape, undo, and
//! a random-operation property test.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferOffset, Rope, SelectionSet, TextSource, Timestamp};
use pica_editor::{
    ColumnAlignment, DocumentSession, TableError, TableOp, TableView, escape_cell_text,
    table_rewrite,
};
use pica_markdown::{DialectFlags, SyntaxTree};
use proptest::prelude::*;

type Align = ColumnAlignment;

const FULL: &str = "| a | b |\n|---|:-:|\n| 1 | 2 |\n| 3 | 4 |\n";
const BARE: &str = "a | b\n--|--\n1 | 2\n3 | 4\n";
const LEAD: &str = "| a | b\n|--|--\n| 1 | 2\n| 3 | 4\n";
const TRAIL: &str = "a | b |\n--|--|\n1 | 2 |\n3 | 4 |\n";
const CJK: &str = "| 名字 | 🙂 |\n|:--|--:|\n| 你好 | 😀x |\n| é | 中 |\n";
const CRLF: &str = "| a | b |\r\n|---|---|\r\n| 1 | 2 |\r\n| 3 | 4 |\r\n";
const QUOTE: &str = "> | a | b |\n> |---|---|\n> | 1 | 2 |\n> | 3 | 4 |\n";
const LIST: &str = "- | a | b |\n  |---|---|\n  | 1 | 2 |\r\n  | 3 | 4 |\r\n";
const NO_EOL: &str = "| a | b |\n|---|---|\n| 1 | 2 |";
const BARE_NO_EOL: &str = "a | b\n--|--\n1 | 2";
const ESCAPED: &str = "| a \\| x | `c\\|d` |\n|---|---|\n| 1 | 2 |\n";
const HEADER_ONLY: &str = "| a | b |\n|---|---|\n";
const RAGGED: &str = "| a | b |\n|---|---|\n| 1 |\n| 3 | 4 | 5 |\n";
const PIPELESS_BODY: &str = "| a | b |\n|---|---|\nc | d\ne | f\n";
const INDENTED: &str = "para\n\n  | a | b |\n  |---|---|\n  | 1 | 2 |\n\nafter\n";

const SHAPES: &[&str] = &[
    FULL,
    BARE,
    LEAD,
    TRAIL,
    CJK,
    CRLF,
    QUOTE,
    LIST,
    NO_EOL,
    BARE_NO_EOL,
    ESCAPED,
    HEADER_ONLY,
    RAGGED,
    PIPELESS_BODY,
    INDENTED,
];

fn gfm() -> DialectFlags {
    DialectFlags::gfm()
}

fn off(bytes: usize) -> BufferOffset {
    BufferOffset::new(bytes)
}

/// Parses `src` and returns the view of its (first) table.
fn setup(src: &str) -> (Rope, SyntaxTree, TableView) {
    let rope = Rope::from(src);
    let syntax = SyntaxTree::parse(&rope, gfm());
    let view = (0..=src.len())
        .filter(|&i| src.is_char_boundary(i))
        .find_map(|i| TableView::at(&syntax, off(i)))
        .expect("no table in the source");
    (rope, syntax, view)
}

fn run(src: &str, op: &TableOp) -> Result<String, TableError> {
    let (rope, syntax, view) = setup(src);
    let tx = table_rewrite(&rope, &syntax, &view, op)?;
    let (after, _) = tx.apply(&rope, &SelectionSet::caret(off(0))).unwrap();
    Ok(after.to_string())
}

fn set(row: usize, column: usize, text: &str) -> TableOp {
    TableOp::SetCell {
        row,
        column,
        text: text.to_owned(),
    }
}

fn grid(rope: &Rope, view: &TableView) -> Vec<Vec<String>> {
    (0..=view.body_row_count())
        .map(|row| {
            (0..view.column_count())
                .map(|column| {
                    view.cell_range(row, column)
                        .map_or_else(String::new, |range| rope.slice(range).into_owned())
                })
                .collect()
        })
        .collect()
}

/// Applies `op` and checks the reparse contract: a table at the same start,
/// whose grid, dimensions and alignments are exactly the model's prediction
/// (so every untouched cell is byte-identical). Returns the new source.
fn check(src: &str, op: &TableOp) -> String {
    let (rope, syntax, view) = setup(src);
    let start = view.range().start;
    let mut expected = grid(&rope, &view);
    let mut aligns = view.alignments().to_vec();
    let columns = view.column_count();
    match op {
        TableOp::SetCell { row, column, text } => {
            expected[*row][*column] = escape_cell_text(text);
        }
        TableOp::InsertRow { at } => expected.insert(*at, vec![String::new(); columns]),
        TableOp::DeleteRow { row } => {
            expected.remove(*row);
        }
        TableOp::InsertColumn { at } => {
            expected
                .iter_mut()
                .for_each(|r| r.insert(*at, String::new()));
            aligns.insert(*at, Align::None);
        }
        TableOp::DeleteColumn { column } => {
            expected.iter_mut().for_each(|r| {
                r.remove(*column);
            });
            aligns.remove(*column);
        }
        TableOp::SetAlignment { column, alignment } => aligns[*column] = *alignment,
    }
    let tx = table_rewrite(&rope, &syntax, &view, op).unwrap();
    let (after, _) = tx.apply(&rope, &SelectionSet::caret(off(0))).unwrap();
    let after_syntax = SyntaxTree::parse(&after, gfm());
    let after_view = TableView::at(&after_syntax, start)
        .unwrap_or_else(|| panic!("table lost after {op:?}:\n{after}"));
    assert_eq!(after_view.range().start, start, "{op:?}");
    assert_eq!(
        grid(&after, &after_view),
        expected,
        "{op:?} on {src:?}\n{after}"
    );
    assert_eq!(
        after_view.column_count(),
        expected.first().map_or(0, Vec::len)
    );
    assert_eq!(after_view.body_row_count() + 1, expected.len(), "{op:?}");
    assert_eq!(after_view.alignments(), aligns.as_slice(), "{op:?}");
    after.to_string()
}

/// Every operation that is valid for a table with these dimensions.
fn valid_ops(columns: usize, bodies: usize) -> Vec<TableOp> {
    let mut ops = Vec::new();
    for row in 0..=bodies {
        for column in 0..columns {
            ops.push(set(row, column, "X|y"));
            ops.push(set(row, column, ""));
        }
    }
    ops.extend((1..=bodies + 1).map(|at| TableOp::InsertRow { at }));
    ops.extend((1..=bodies).map(|row| TableOp::DeleteRow { row }));
    ops.extend((0..=columns).map(|at| TableOp::InsertColumn { at }));
    if columns > 1 {
        ops.extend((0..columns).map(|column| TableOp::DeleteColumn { column }));
    }
    for column in 0..columns {
        for alignment in [Align::None, Align::Left, Align::Center, Align::Right] {
            ops.push(TableOp::SetAlignment { column, alignment });
        }
    }
    ops
}

#[test]
fn every_op_keeps_the_reparse_contract_in_every_shape() {
    for src in SHAPES {
        let (_, _, view) = setup(src);
        for op in valid_ops(view.column_count(), view.body_row_count()) {
            check(src, &op);
        }
    }
}

#[test]
fn view_reports_cells_and_alignments_with_and_without_pipes() {
    for (src, count) in [(FULL, 2), (BARE, 2), (LEAD, 2), (TRAIL, 2), (QUOTE, 2)] {
        let (rope, _, view) = setup(src);
        assert_eq!(view.column_count(), count, "{src:?}");
        assert_eq!(view.body_row_count(), 2);
        let cells: Vec<String> = grid(&rope, &view).concat();
        assert_eq!(cells, ["a", "b", "1", "2", "3", "4"], "{src:?}");
    }
    let (_, _, view) = setup(FULL);
    assert_eq!(view.alignments(), [Align::None, Align::Center]);
    let (_, _, view) = setup(CJK);
    assert_eq!(view.alignments(), [Align::Left, Align::Right]);
    assert_eq!(view.cell_range(0, 0), Some(off(2)..off(8)));
    assert_eq!(view.cell_range(0, 2), None);
    assert_eq!(
        view.cell_range(2, 0),
        Some(off(off_of(CJK, "é"))..off(off_of(CJK, "é") + 2))
    );
}

fn off_of(src: &str, needle: &str) -> usize {
    src.rfind(needle).unwrap()
}

#[test]
fn view_handles_escaped_pipes_crlf_and_containers() {
    let (rope, _, view) = setup(ESCAPED);
    assert_eq!(view.column_count(), 2);
    assert_eq!(grid(&rope, &view)[0], ["a \\| x", "`c\\|d`"]);

    let (rope, _, view) = setup(CRLF);
    assert_eq!(grid(&rope, &view).concat(), ["a", "b", "1", "2", "3", "4"]);
    assert_eq!(view.range(), off(0)..off(CRLF.len()));

    let (rope, _, view) = setup(LIST);
    assert_eq!(view.range().start, off(2));
    assert_eq!(grid(&rope, &view)[2], ["3", "4"]);

    let (rope, _, view) = setup(INDENTED);
    assert_eq!(grid(&rope, &view)[1], ["1", "2"]);
}

#[test]
fn view_handles_ragged_rows_header_only_and_blank_cells() {
    let (rope, _, view) = setup(RAGGED);
    assert_eq!(view.column_count(), 2);
    assert_eq!(view.body_row_count(), 2);
    assert_eq!(view.cell_range(1, 1), None);
    assert!(view.cell_range(2, 2).is_some());
    assert_eq!(grid(&rope, &view)[1], ["1", ""]);

    let (_, _, view) = setup(HEADER_ONLY);
    assert_eq!(view.body_row_count(), 0);
    assert_eq!(view.cell_range(1, 0), None);

    let (_, _, view) = setup("|  | b |\n|---|---|\n");
    assert_eq!(view.cell_range(0, 0), Some(off(1)..off(1)));
    assert_eq!(view.cell_range(0, 1), Some(off(5)..off(6)));
}

/// The header defines the columns every `TableOp` may address (GFM §4.10), but
/// the editor still shows and reaches the extra cells of a long body row.
#[test]
fn ragged_rows_are_displayed_in_full_while_ops_follow_the_header() {
    let (rope, _, view) = setup(RAGGED);
    assert_eq!(view.column_count(), 2, "the header's cells");
    assert_eq!(view.display_column_count(), 3, "the widest row");
    assert_eq!(view.alignments().len(), view.column_count());
    assert!(
        view.cell_range(2, 2).is_some(),
        "the extra cell is reachable"
    );

    let (_, syntax, view) = setup(RAGGED);
    let past_the_header = TableOp::SetCell {
        row: 0,
        column: 2,
        text: "X|y".to_owned(),
    };
    assert_eq!(
        table_rewrite(&rope, &syntax, &view, &past_the_header).unwrap_err(),
        TableError::ColumnOutOfRange {
            column: 2,
            columns: 2
        },
        "no op may grow a header cell the delimiter row does not have"
    );

    // A header with no extra cells is unaffected: both counts agree.
    let (_, _, plain) = setup(FULL);
    assert_eq!(plain.column_count(), plain.display_column_count());
}

#[test]
fn view_new_and_at_locate_tables() {
    let (_, syntax, view) = setup(INDENTED);
    let range = view.range();
    assert!(TableView::at(&syntax, off(0)).is_none());
    assert!(TableView::at(&syntax, range.end).is_none());
    assert!(TableView::new(&syntax.root()).is_none());
    let table = TableView::new(&syntax.root().child_nodes().nth(2).unwrap()).unwrap();
    assert_eq!(table.range(), range);

    let (rope, syntax, _) = setup(NO_EOL);
    let end = rope.end();
    assert!(TableView::at(&syntax, end).is_some());
}

#[test]
fn cell_at_maps_offsets_to_cells() {
    let (_, _, view) = setup(FULL);
    // "| a | b |\n|---|:-:|\n| 1 | 2 |\n| 3 | 4 |\n"
    assert_eq!(view.cell_at(off(2)), Some((0, 0)));
    assert_eq!(view.cell_at(off(0)), Some((0, 0)));
    assert_eq!(view.cell_at(off(6)), Some((0, 1)));
    assert_eq!(view.cell_at(off(4)), Some((0, 0)));
    assert_eq!(view.cell_at(off(12)), None);
    assert_eq!(view.cell_at(off(22)), Some((1, 0)));
    assert_eq!(view.cell_at(off(26)), Some((1, 1)));
    assert_eq!(view.cell_at(off(32)), Some((2, 0)));
    assert_eq!(view.cell_at(off(FULL.len())), Some((2, 1)));
    let (_, _, quoted) = setup(QUOTE);
    assert_eq!(quoted.cell_at(off(2)), Some((0, 0)));
}

#[test]
fn exact_edits_keep_untouched_bytes() {
    let cases: &[(&str, TableOp, &str)] = &[
        (
            FULL,
            set(0, 0, "X|y"),
            "| X\\|y | b |\n|---|:-:|\n| 1 | 2 |\n| 3 | 4 |\n",
        ),
        (
            FULL,
            set(1, 1, ""),
            "| a | b |\n|---|:-:|\n| 1 |  |\n| 3 | 4 |\n",
        ),
        (
            FULL,
            TableOp::InsertRow { at: 1 },
            "| a | b |\n|---|:-:|\n| | |\n| 1 | 2 |\n| 3 | 4 |\n",
        ),
        (
            FULL,
            TableOp::InsertRow { at: 3 },
            "| a | b |\n|---|:-:|\n| 1 | 2 |\n| 3 | 4 |\n| | |\n",
        ),
        (
            FULL,
            TableOp::DeleteRow { row: 1 },
            "| a | b |\n|---|:-:|\n| 3 | 4 |\n",
        ),
        (
            FULL,
            TableOp::DeleteRow { row: 2 },
            "| a | b |\n|---|:-:|\n| 1 | 2 |\n",
        ),
        (
            FULL,
            TableOp::InsertColumn { at: 1 },
            "| a | | b |\n|---| --- |:-:|\n| 1 | | 2 |\n| 3 | | 4 |\n",
        ),
        (
            FULL,
            TableOp::InsertColumn { at: 2 },
            "| a | b | |\n|---|:-: | --- |\n| 1 | 2 | |\n| 3 | 4 | |\n",
        ),
        (
            FULL,
            TableOp::DeleteColumn { column: 0 },
            "| b |\n|:-:|\n| 2 |\n| 4 |\n",
        ),
        (
            FULL,
            TableOp::SetAlignment {
                column: 0,
                alignment: Align::Center,
            },
            "| a | b |\n|:---:|:-:|\n| 1 | 2 |\n| 3 | 4 |\n",
        ),
        (
            FULL,
            TableOp::SetAlignment {
                column: 1,
                alignment: Align::None,
            },
            "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n",
        ),
        (BARE, set(1, 0, ""), "a | b\n--|--\n| | 2\n3 | 4\n"),
        (BARE, set(1, 1, ""), "a | b\n--|--\n1 | |\n3 | 4\n"),
        (
            BARE,
            TableOp::InsertColumn { at: 0 },
            "| | a | b\n| --- | --|--\n| | 1 | 2\n| | 3 | 4\n",
        ),
        (
            BARE,
            TableOp::InsertColumn { at: 2 },
            "a | b | |\n--|-- | ---\n1 | 2 | |\n3 | 4 | |\n",
        ),
        (
            BARE,
            TableOp::DeleteColumn { column: 0 },
            "| b\n|--\n| 2\n| 4\n",
        ),
        (
            BARE,
            TableOp::DeleteColumn { column: 1 },
            "a |\n--|\n1 |\n3 |\n",
        ),
        (
            BARE,
            TableOp::InsertRow { at: 3 },
            "a | b\n--|--\n1 | 2\n3 | 4\n| | |\n",
        ),
        (
            TRAIL,
            TableOp::DeleteColumn { column: 1 },
            "a |\n--|\n1 |\n3 |\n",
        ),
        (
            LEAD,
            TableOp::DeleteColumn { column: 1 },
            "| a \n|--\n| 1 \n| 3 \n",
        ),
        (
            QUOTE,
            TableOp::InsertRow { at: 1 },
            "> | a | b |\n> |---|---|\n> | | |\n> | 1 | 2 |\n> | 3 | 4 |\n",
        ),
        (
            QUOTE,
            TableOp::InsertRow { at: 3 },
            "> | a | b |\n> |---|---|\n> | 1 | 2 |\n> | 3 | 4 |\n> | | |\n",
        ),
        (
            QUOTE,
            TableOp::DeleteRow { row: 2 },
            "> | a | b |\n> |---|---|\n> | 1 | 2 |\n",
        ),
        (
            LIST,
            TableOp::InsertRow { at: 3 },
            "- | a | b |\n  |---|---|\n  | 1 | 2 |\r\n  | 3 | 4 |\r\n  | | |\r\n",
        ),
        (
            LIST,
            TableOp::InsertRow { at: 1 },
            "- | a | b |\n  |---|---|\n  | | |\n  | 1 | 2 |\r\n  | 3 | 4 |\r\n",
        ),
        (
            LIST,
            TableOp::DeleteRow { row: 2 },
            "- | a | b |\n  |---|---|\n  | 1 | 2 |\r\n",
        ),
        (
            CRLF,
            TableOp::InsertRow { at: 2 },
            "| a | b |\r\n|---|---|\r\n| 1 | 2 |\r\n| | |\r\n| 3 | 4 |\r\n",
        ),
        (
            NO_EOL,
            TableOp::InsertRow { at: 2 },
            "| a | b |\n|---|---|\n| 1 | 2 |\n| | |",
        ),
        (
            NO_EOL,
            TableOp::DeleteRow { row: 1 },
            "| a | b |\n|---|---|",
        ),
        (
            BARE_NO_EOL,
            TableOp::InsertRow { at: 1 },
            "a | b\n--|--\n| | |\n1 | 2",
        ),
        (
            HEADER_ONLY,
            TableOp::InsertRow { at: 1 },
            "| a | b |\n|---|---|\n| | |\n",
        ),
        (
            ESCAPED,
            set(0, 1, "z"),
            "| a \\| x | z |\n|---|---|\n| 1 | 2 |\n",
        ),
        (
            ESCAPED,
            TableOp::DeleteColumn { column: 0 },
            "| `c\\|d` |\n|---|\n| 2 |\n",
        ),
        (
            CJK,
            set(1, 1, "好\n世界"),
            "| 名字 | 🙂 |\n|:--|--:|\n| 你好 | 好<br>世界 |\n| é | 中 |\n",
        ),
        (
            CJK,
            TableOp::SetAlignment {
                column: 0,
                alignment: Align::Right,
            },
            "| 名字 | 🙂 |\n|--- :|--:|\n| 你好 | 😀x |\n| é | 中 |\n",
        ),
        (
            RAGGED,
            set(1, 1, "Z"),
            "| a | b |\n|---|---|\n| 1 | Z |\n| 3 | 4 | 5 |\n",
        ),
        (
            RAGGED,
            TableOp::InsertColumn { at: 1 },
            "| a | | b |\n|---| --- |---|\n| 1 | |\n| 3 | | 4 | 5 |\n",
        ),
        (
            RAGGED,
            TableOp::InsertColumn { at: 2 },
            "| a | b | |\n|---|--- | --- |\n| 1 |\n| 3 | 4 | | 5 |\n",
        ),
        (
            RAGGED,
            TableOp::DeleteColumn { column: 0 },
            "| b |\n|---|\n|  |\n| 4 | 5 |\n",
        ),
        (
            RAGGED,
            TableOp::DeleteColumn { column: 1 },
            "| a |\n|---|\n| 1 |\n| 3 | 5 |\n",
        ),
        (
            INDENTED,
            TableOp::InsertRow { at: 2 },
            "para\n\n  | a | b |\n  |---|---|\n  | 1 | 2 |\n  | | |\n\nafter\n",
        ),
        (
            INDENTED,
            TableOp::DeleteRow { row: 1 },
            "para\n\n  | a | b |\n  |---|---|\n\nafter\n",
        ),
    ];
    for (src, op, expected) in cases {
        let got = run(src, op).unwrap();
        // CJK alignment case: the dash count is kept, so `:--` becomes `---:`.
        if matches!(op, TableOp::SetAlignment { .. }) && *src == CJK {
            assert_eq!(
                got,
                "| 名字 | 🙂 |\n|---:|--:|\n| 你好 | 😀x |\n| é | 中 |\n"
            );
        } else {
            assert_eq!(&got, expected, "{op:?} on {src:?}");
        }
        check(src, op);
    }
}

#[test]
fn set_cell_on_ragged_rows_appends_missing_cells() {
    let src = "| a | b | c |\n|---|---|---|\n| 1 |\n";
    assert_eq!(
        run(src, &set(1, 2, "z")).unwrap(),
        "| a | b | c |\n|---|---|---|\n| 1 | | z |\n"
    );
    assert_eq!(
        run(src, &set(1, 1, "y")).unwrap(),
        "| a | b | c |\n|---|---|---|\n| 1 | y |\n"
    );
    let bare = "a | b | c\n--|--|--\n1\n";
    assert_eq!(
        run(bare, &set(1, 2, "z")).unwrap(),
        "a | b | c\n--|--|--\n1 | | z\n"
    );
    check(src, &set(1, 2, "z"));
    check(bare, &set(1, 2, "z"));
    check(bare, &set(1, 2, ""));
}

#[test]
fn set_cell_guards_trailing_backslash_and_blank_cells() {
    assert_eq!(
        run("|a|b|\n|-|-|\n|1|2|\n", &set(1, 0, "x\\")).unwrap(),
        "|a|b|\n|-|-|\n|x\\ |2|\n"
    );
    check("|a|b|\n|-|-|\n|1|2|\n", &set(1, 0, "x\\"));
    let blank = "| a | b |\n|---|---|\n|  | 2 |\n";
    assert_eq!(
        run(blank, &set(1, 0, "x")).unwrap(),
        "| a | b |\n|---|---|\n| x | 2 |\n"
    );
    // Writing nothing into an empty cell changes nothing.
    assert_eq!(run(blank, &set(1, 0, "  ")).unwrap(), blank);
}

#[test]
fn single_column_tables_without_pipes_stay_tables() {
    let src = "a\n:-\nb\n";
    let (_, _, view) = setup(src);
    assert_eq!(view.column_count(), 1);
    for op in valid_ops(1, 1) {
        check(src, &op);
    }
}

#[test]
fn errors_cover_every_variant() {
    let (rope, syntax, view) = setup(FULL);
    let rw = |op: &TableOp| table_rewrite(&rope, &syntax, &view, op).unwrap_err();
    assert_eq!(
        rw(&set(3, 0, "x")),
        TableError::RowOutOfRange { row: 3, rows: 3 }
    );
    assert_eq!(
        rw(&set(0, 2, "x")),
        TableError::ColumnOutOfRange {
            column: 2,
            columns: 2
        }
    );
    assert_eq!(rw(&TableOp::InsertRow { at: 0 }), TableError::HeaderRow);
    assert_eq!(
        rw(&TableOp::InsertRow { at: 4 }),
        TableError::RowOutOfRange { row: 4, rows: 3 }
    );
    assert_eq!(rw(&TableOp::DeleteRow { row: 0 }), TableError::HeaderRow);
    assert_eq!(
        rw(&TableOp::DeleteRow { row: 3 }),
        TableError::RowOutOfRange { row: 3, rows: 3 }
    );
    assert_eq!(
        rw(&TableOp::InsertColumn { at: 3 }),
        TableError::ColumnOutOfRange {
            column: 3,
            columns: 2
        }
    );
    assert_eq!(
        rw(&TableOp::DeleteColumn { column: 2 }),
        TableError::ColumnOutOfRange {
            column: 2,
            columns: 2
        }
    );
    let align = TableOp::SetAlignment {
        column: 5,
        alignment: Align::Left,
    };
    assert_eq!(
        rw(&align),
        TableError::ColumnOutOfRange {
            column: 5,
            columns: 2
        }
    );

    let one = "| a |\n|---|\n| 1 |\n";
    assert_eq!(
        run(one, &TableOp::DeleteColumn { column: 0 }),
        Err(TableError::LastColumn)
    );

    // A view from an older revision of the document is rejected.
    let edited = Rope::from("x\n\n| a | b |\n|---|---|\n");
    let edited_syntax = SyntaxTree::parse(&edited, gfm());
    assert_eq!(
        table_rewrite(
            &edited,
            &edited_syntax,
            &view,
            &TableOp::InsertRow { at: 1 }
        )
        .unwrap_err(),
        TableError::NotATable
    );
    let plain = Rope::from("just text\n");
    let plain_syntax = SyntaxTree::parse(&plain, gfm());
    assert_eq!(
        table_rewrite(&plain, &plain_syntax, &view, &TableOp::InsertRow { at: 1 }).unwrap_err(),
        TableError::NotATable
    );
    assert!(!TableError::LastColumn.to_string().is_empty());
}

#[test]
fn escape_cell_text_cases() {
    assert_eq!(escape_cell_text("a|b"), "a\\|b");
    assert_eq!(escape_cell_text("a\\|b"), "a\\|b");
    assert_eq!(escape_cell_text("||"), "\\|\\|");
    assert_eq!(escape_cell_text("  padded \t"), "padded");
    assert_eq!(escape_cell_text("l1\nl2\r\nl3\rl4"), "l1<br>l2<br>l3<br>l4");
    assert_eq!(escape_cell_text("\n a \n"), "a");
    assert_eq!(escape_cell_text("a\n\nb"), "a<br><br>b");
    assert_eq!(escape_cell_text("中|🙂\n好"), "中\\|🙂<br>好");
    assert_eq!(escape_cell_text(""), "");
}

#[test]
fn one_undo_restores_the_exact_text() {
    for src in [FULL, CRLF, QUOTE, LIST, NO_EOL, BARE] {
        let (rope, syntax, view) = setup(src);
        for op in [
            TableOp::InsertRow { at: 1 },
            TableOp::InsertColumn { at: 1 },
            TableOp::DeleteColumn { column: 0 },
            set(0, 0, "changed"),
        ] {
            let tx = table_rewrite(&rope, &syntax, &view, &op).unwrap();
            let mut session = DocumentSession::from_bytes(src.as_bytes(), gfm()).unwrap();
            let change = session
                .commit(None, &tx, None, Timestamp::from_millis(0))
                .unwrap();
            assert!(change.input_edit.is_some());
            assert_ne!(session.to_bytes(), src.as_bytes());
            session.undo(None).unwrap().unwrap();
            assert_eq!(session.to_bytes(), src.as_bytes(), "{op:?} on {src:?}");
        }
    }
}

// ----- property test -----

#[derive(Clone, Debug)]
struct Spec {
    cells: Vec<Vec<String>>,
    lead: bool,
    trail: bool,
    crlf: bool,
    quote: bool,
    trailing_newline: bool,
}

fn cell_text() -> impl Strategy<Value = String> {
    let fragment =
        prop::sample::select(vec!["a", "中文", "🙂", "\\|", "`c`", "x y", "`a\\|b`", "é"]);
    prop::collection::vec(fragment, 1..3).prop_map(|parts| parts.join(" "))
}

fn spec() -> impl Strategy<Value = Spec> {
    (1usize..=5, 0usize..=5)
        .prop_flat_map(|(columns, bodies)| {
            (
                prop::collection::vec(prop::collection::vec(cell_text(), columns), bodies + 1),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
                any::<bool>(),
            )
        })
        .prop_map(|(cells, lead, trail, crlf, quote, trailing_newline)| {
            let single = cells.first().is_some_and(|row| row.len() == 1);
            Spec {
                cells,
                lead: lead || (single && !trail),
                trail,
                crlf,
                quote,
                trailing_newline,
            }
        })
}

fn render(spec: &Spec) -> String {
    let eol = if spec.crlf { "\r\n" } else { "\n" };
    let prefix = if spec.quote { "> " } else { "" };
    let columns = spec.cells.first().map_or(1, Vec::len);
    let row = |cells: &[String]| {
        let mut line = String::from(prefix);
        if spec.lead {
            line.push('|');
        }
        line.push_str(
            &cells
                .iter()
                .map(|c| format!(" {c} "))
                .collect::<Vec<_>>()
                .join("|"),
        );
        if spec.trail {
            line.push('|');
        }
        line
    };
    let delimiter = row(&vec!["---".to_owned(); columns]);
    let mut lines = vec![
        row(spec.cells.first().map_or(&[][..], Vec::as_slice)),
        delimiter,
    ];
    lines.extend(spec.cells.iter().skip(1).map(|cells| row(cells)));
    let mut out = lines.join(eol);
    if spec.trailing_newline {
        out.push_str(eol);
    }
    out
}

fn text_choice() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "",
        "a|b",
        "line1\nline2",
        "  pad  ",
        "end\\",
        "中🙂",
        "x\\|y",
        "`q`",
        "- x",
        "> x",
        "# x",
        "```",
        "1. x",
        "- [ ] x",
        "C:\\\nz",
    ])
    .prop_map(str::to_owned)
}

fn pick_op(columns: usize, bodies: usize, kind: usize, a: usize, b: usize, text: &str) -> TableOp {
    match kind % 6 {
        0 => set(a % (bodies + 1), b % columns, text),
        1 => TableOp::InsertRow {
            at: 1 + a % (bodies + 1),
        },
        2 if bodies > 0 => TableOp::DeleteRow {
            row: 1 + a % bodies,
        },
        3 => TableOp::InsertColumn {
            at: a % (columns + 1),
        },
        4 if columns > 1 => TableOp::DeleteColumn {
            column: a % columns,
        },
        5 => TableOp::SetAlignment {
            column: a % columns,
            alignment: [Align::None, Align::Left, Align::Center, Align::Right][b % 4],
        },
        _ => TableOp::InsertRow { at: 1 },
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn random_operation_sequences_keep_the_contract(
        spec in spec(),
        steps in prop::collection::vec((0usize..6, 0usize..16, 0usize..16, text_choice()), 1..7),
    ) {
        let mut src = render(&spec);
        let (_, _, initial) = setup(&src);
        prop_assert_eq!(initial.column_count(), spec.cells[0].len());
        prop_assert_eq!(initial.body_row_count(), spec.cells.len() - 1);
        for (kind, a, b, text) in steps {
            let (_, _, view) = setup(&src);
            let op = pick_op(view.column_count(), view.body_row_count(), kind, a, b, &text);
            src = check(&src, &op);
        }
    }
}

#[test]
fn deleting_the_last_cell_never_leaves_a_blank_edge_cell() {
    // Found by the property test: `| | a` minus `a` must keep a closing pipe.
    let src = "| | a\n| --- | ---";
    assert_eq!(
        run(src, &TableOp::DeleteColumn { column: 1 }).unwrap(),
        "| |\n| --- "
    );
    check(src, &TableOp::DeleteColumn { column: 1 });
}

#[test]
fn a_view_of_an_older_revision_is_stale_even_at_the_same_range() {
    // `| a | bb |` becomes `| aa | b |`: same length, same table position,
    // different cells. The old view must not be applied to the new text.
    let before = "| a | bb |\n|---|----|\n| 1 | 2 |\n";
    let after = "| aa | b |\n|---|----|\n| 1 | 2 |\n";
    assert_eq!(before.len(), after.len());
    let (_, _, view) = setup(before);
    let rope = Rope::from(after);
    let syntax = SyntaxTree::parse(&rope, gfm());
    assert_eq!(
        table_rewrite(&rope, &syntax, &view, &set(0, 1, "X")).unwrap_err(),
        TableError::StaleView
    );
    // A fresh view of the same text is accepted.
    let fresh = TableView::at(&syntax, off(0)).unwrap();
    assert!(table_rewrite(&rope, &syntax, &fresh, &set(0, 1, "X")).is_ok());
    // The view of the unchanged text is accepted too, also after a reparse
    // that left the table node untouched.
    let (rope, syntax, view) = setup(before);
    assert!(table_rewrite(&rope, &syntax, &view, &set(0, 1, "X")).is_ok());
    assert!(!TableError::StaleView.to_string().is_empty());
}

#[test]
fn setting_the_first_cell_of_a_row_without_a_leading_pipe_keeps_one_table() {
    for text in [
        "- x", "> x", "# x", "```", "~~~", "1. x", "- [ ] x", "+ x", "    x", "---",
    ] {
        for src in [PIPELESS_BODY, BARE, BARE_NO_EOL, TRAIL] {
            let (_, _, view) = setup(src);
            for row in 0..=view.body_row_count() {
                let after = check(src, &set(row, 0, text));
                let (_, _, after_view) = setup(&after);
                assert_eq!(
                    after_view.body_row_count(),
                    view.body_row_count(),
                    "{after:?}"
                );
            }
        }
    }
    assert_eq!(
        run(PIPELESS_BODY, &set(1, 0, "- x")).unwrap(),
        "| a | b |\n|---|---|\n| - x | d\ne | f\n"
    );
    // Rows that already have a leading pipe are edited in place.
    assert_eq!(
        run(FULL, &set(1, 0, "- x")).unwrap(),
        "| a | b |\n|---|:-:|\n| - x | 2 |\n| 3 | 4 |\n"
    );
}

#[test]
fn escaped_line_breaks_never_follow_an_unpaired_backslash() {
    assert_eq!(escape_cell_text("C:\\\nx"), "C:\\ <br>x");
    assert_eq!(escape_cell_text("a\\\r\nb"), "a\\ <br>b");
    assert_eq!(escape_cell_text("a\\\rb"), "a\\ <br>b");
    assert_eq!(escape_cell_text("a\\\\\nb"), "a\\\\<br>b");
    assert_eq!(escape_cell_text("a\\\\\\\nb"), "a\\\\\\ <br>b");
    assert_eq!(escape_cell_text("a\nb\\\nc"), "a<br>b\\ <br>c");
    // The result stays one cell with the break as `<br>`, not an escape.
    let src = "| a |\n|---|\n| x |\n";
    let op = set(1, 0, "C:\\\nx");
    assert_eq!(run(src, &op).unwrap(), "| a |\n|---|\n| C:\\ <br>x |\n");
    check(src, &op);
}
