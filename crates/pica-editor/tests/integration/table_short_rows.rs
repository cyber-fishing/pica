//! Cells missing from a short table row are distinct targets: Tab,
//! Shift-Tab, Up and Down never stay in place or edit the cell before them,
//! and entering one adds it with a single undo step (#54).

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferMetadata, BufferOffset, LineEnding, Rope, SelectionSet, TextSource, Timestamp,
};
use pica_editor::commands::insert_text;
use pica_editor::{DocumentSession, PaneId, TableMove, TableNavPolicy, TableNavigation, TableView};
use pica_markdown::{DialectFlags, SyntaxTree};

use TableNavigation::{Above, Below, Next, Previous};

struct Doc {
    session: DocumentSession,
    pane: PaneId,
}

impl Doc {
    fn open(text: &str) -> Self {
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
        Self { session, pane }
    }

    fn text(&self) -> String {
        self.session.text().to_string()
    }

    fn caret(&self) -> BufferOffset {
        self.session
            .pane(self.pane)
            .unwrap()
            .selections()
            .primary()
            .head
    }

    fn put(&mut self, at: usize) {
        self.session
            .pane_mut(self.pane)
            .unwrap()
            .set_selections(SelectionSet::caret(BufferOffset::new(at)));
    }

    fn commit(&mut self, transaction: &pica_buffer::Transaction) {
        self.session
            .commit(
                Some(self.pane),
                transaction,
                None,
                Timestamp::from_millis(1),
            )
            .unwrap();
        let fresh = SyntaxTree::parse(self.session.text(), DialectFlags::gfm());
        assert_eq!(
            self.session.syntax().green(),
            fresh.green(),
            "incremental tree"
        );
    }

    /// Presses a table key the way the editor does; returns whether it
    /// changed the text.
    fn press(&mut self, key: TableNavigation) -> bool {
        let target = TableNavPolicy::resolve(
            self.session.text(),
            self.session.syntax(),
            self.caret(),
            key,
        )
        .expect("a table key in a cell");
        match target {
            TableMove::Caret(at) => {
                self.put(at.get());
                false
            }
            TableMove::Fill(transaction) => {
                self.commit(&transaction);
                true
            }
        }
    }

    /// The (row, column) of the caret.
    fn cell(&self) -> (usize, usize) {
        TableView::at(self.session.syntax(), self.caret())
            .and_then(|table| table.cell_at(self.caret()))
            .expect("in a cell")
    }

    fn type_text(&mut self, text: &str) {
        let transaction =
            insert_text(&self.session, self.session.pane(self.pane).unwrap(), text).unwrap();
        self.commit(&transaction);
    }

    fn undo(&mut self) {
        self.session.undo(Some(self.pane)).unwrap().unwrap();
    }
}

/// CJK and emoji in the cells; LF and CRLF; inside a quote too.
fn shapes() -> Vec<(String, &'static str)> {
    let plain = "| 甲 | b | 🙂 |\n|---|---|---|\n| 1 |\n| x | y | z |\n";
    let quoted = "> | 甲 | b | 🙂 |\n> |---|---|---|\n> | 1 |\n> | x | y | z |\n";
    let mut out = Vec::new();
    for src in [plain, quoted] {
        out.push((src.to_owned(), "lf"));
        out.push((src.replace('\n', "\r\n"), "crlf"));
    }
    out
}

#[test]
fn tab_walks_every_missing_cell_and_typing_lands_in_it() {
    for (src, name) in shapes() {
        let mut doc = Doc::open(&src);
        doc.put(src.find('1').unwrap());
        assert_eq!(doc.cell(), (1, 0));
        assert!(doc.press(Next), "{name}: the second cell is added");
        assert_eq!(doc.cell(), (1, 1), "{name}");
        doc.type_text("中");
        assert_eq!(doc.cell(), (1, 1), "{name}: typed into the new cell");
        assert!(doc.text().contains("| 1 |"), "{name}: `1` is untouched");
        assert!(doc.press(Next), "{name}: the third cell is added");
        assert_eq!(doc.cell(), (1, 2), "{name}");
        doc.type_text("😀");
        assert!(!doc.press(Next), "{name}: the next row exists");
        assert_eq!(doc.cell(), (2, 0), "{name}");
        assert!(!doc.press(Previous));
        assert_eq!(doc.cell(), (1, 2), "{name}: Shift-Tab goes back");
        assert!(!doc.press(Previous));
        assert_eq!(doc.cell(), (1, 1));
        assert!(!doc.press(Previous));
        assert_eq!(doc.cell(), (1, 0));
        // `1` itself was never edited, and the table has its three columns.
        let table = TableView::at(doc.session.syntax(), doc.caret()).unwrap();
        let cell = |row, column| {
            let range = table.cell_range(row, column).unwrap();
            doc.session.text().slice(range).into_owned()
        };
        assert_eq!(
            [cell(1, 0), cell(1, 1), cell(1, 2)],
            ["1".to_owned(), "中".to_owned(), "😀".to_owned()],
            "{name}"
        );
        assert_eq!(table.column_count(), 3);
    }
}

#[test]
fn each_added_cell_is_one_undo_step_and_untouched_bytes_stay() {
    for (src, name) in shapes() {
        let mut doc = Doc::open(&src);
        doc.put(src.find('1').unwrap());
        assert!(doc.press(Next));
        let one = doc.text();
        // Only the short row changed.
        let eol = if src.contains('\r') { "\r\n" } else { "\n" };
        let short = src.lines().nth(2).unwrap().trim_end_matches('\r');
        assert_eq!(one.replace(&doc_row(&one, 2), short), src, "{name}");
        assert!(one.ends_with(&format!("| x | y | z |{eol}")));
        assert!(doc.press(Next));
        doc.undo();
        assert_eq!(doc.text(), one, "{name}: one undo per added cell");
        doc.undo();
        assert_eq!(doc.text(), src, "{name}: back to the original");
    }
}

/// Line `n` of `text` without its line ending.
fn doc_row(text: &str, n: usize) -> String {
    text.lines()
        .nth(n)
        .unwrap()
        .trim_end_matches('\r')
        .to_owned()
}

#[test]
fn up_and_down_keep_the_column_through_a_short_row() {
    for (src, name) in shapes() {
        let mut doc = Doc::open(&src);
        doc.put(src.find('🙂').unwrap());
        assert_eq!(doc.cell(), (0, 2));
        assert!(doc.press(Below), "{name}: the short row gets column 2");
        assert_eq!(doc.cell(), (1, 2), "{name}");
        assert!(!doc.press(Above));
        assert_eq!(doc.cell(), (0, 2), "{name}: back to 🙂, not 甲");

        let mut doc = Doc::open(&src);
        doc.put(src.find('y').unwrap());
        assert!(doc.press(Above), "{name}");
        assert_eq!(doc.cell(), (1, 1), "{name}");
        assert!(!doc.press(Below));
        assert_eq!(doc.cell(), (2, 1), "{name}: back to y");
    }
}

#[test]
fn entering_a_missing_cell_by_address_keeps_columns_apart() {
    for (src, name) in shapes() {
        for column in [1, 2] {
            let doc = Doc::open(&src);
            let table = BufferOffset::new(src.find('|').unwrap());
            let Some(TableMove::Fill(transaction)) = TableNavPolicy::enter_cell(
                doc.session.text(),
                doc.session.syntax(),
                table,
                1,
                column,
            ) else {
                panic!("{name}: column {column} is missing");
            };
            let mut doc = doc;
            doc.commit(&transaction);
            assert_eq!(doc.cell(), (1, column), "{name}");
        }
        let doc = Doc::open(&src);
        let table = BufferOffset::new(src.find('|').unwrap());
        assert_eq!(
            TableNavPolicy::enter_cell(doc.session.text(), doc.session.syntax(), table, 1, 0),
            Some(TableMove::Caret(BufferOffset::new(src.find('1').unwrap()))),
            "{name}: an existing cell is a plain caret"
        );
    }
}
