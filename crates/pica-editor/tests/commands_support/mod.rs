//! Compact test notation and a commit/undo harness for the command suites.
//!
//! Notation: `|` is a caret, `«…»` a selection (anchor at `«`), `⟦…⟧` the IME
//! marked range. Documents are written with `\n`; the harness can rewrite
//! them to `\r\n` and then checks that the command kept that line ending.

// Each test crate uses a different subset of the helpers; the harness asserts
// with unwrap and expect on purpose, a failure is the point.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferMetadata, BufferOffset, LineEnding, Rope, Selection, SelectionSet, Timestamp, Transaction,
};
use pica_editor::{DocumentSession, PaneId, PaneState};
use pica_markdown::{DialectFlags, SyntaxTree};

/// A session with one attached pane.
pub struct Editor {
    pub session: DocumentSession,
    pub pane: PaneId,
}

impl Editor {
    pub fn pane_state(&self) -> &PaneState {
        self.session.pane(self.pane).unwrap()
    }

    pub fn render(&self) -> String {
        render(
            &self.session.text().to_string(),
            self.pane_state().selections(),
        )
    }
}

/// Parses `notation` into text, selections and an optional marked range.
pub fn parse(notation: &str) -> (String, SelectionSet, Option<std::ops::Range<usize>>) {
    let mut text = String::new();
    let mut selections: Vec<Selection> = Vec::new();
    let mut anchor = None;
    let mut marked_start = None;
    let mut marked = None;
    for c in notation.chars() {
        let here = BufferOffset::new(text.len());
        match c {
            '|' => selections.push(Selection::caret(here)),
            '«' => anchor = Some(here),
            '»' => selections.push(Selection::new(anchor.take().unwrap(), here)),
            '⟦' => marked_start = Some(text.len()),
            '⟧' => marked = Some(marked_start.take().unwrap()..text.len()),
            other => text.push(other),
        }
    }
    let mut iter = selections.into_iter();
    let primary = iter.next().unwrap_or_default();
    (text, SelectionSet::new(primary, iter), marked)
}

/// Renders `text` with `selections` in the notation.
pub fn render(text: &str, selections: &SelectionSet) -> String {
    let mut marks: Vec<(usize, u8, char)> = Vec::new();
    for selection in selections.iter() {
        if selection.is_empty() {
            marks.push((selection.head.get(), 1, '|'));
        } else {
            marks.push((selection.start().get(), 0, '«'));
            marks.push((selection.end().get(), 2, '»'));
        }
    }
    marks.sort_by_key(|&(at, order, _)| (at, order));
    let mut out = String::new();
    let mut last = 0;
    for (at, _, mark) in marks {
        out.push_str(&text[last..at]);
        out.push(mark);
        last = at;
    }
    out.push_str(&text[last..]);
    out
}

fn to_style(notation: &str, crlf: bool) -> String {
    if crlf {
        notation.replace('\n', "\r\n")
    } else {
        notation.to_owned()
    }
}

/// Opens `notation` in a session using the dialect `dialect`.
pub fn open_with(notation: &str, crlf: bool, dialect: DialectFlags) -> Editor {
    let (text, selections, marked) = parse(&to_style(notation, crlf));
    // The document's own style is explicit so that unterminated documents
    // exercise the metadata fallback too.
    let metadata = BufferMetadata {
        has_bom: false,
        line_ending: if crlf {
            LineEnding::Crlf
        } else {
            LineEnding::Lf
        },
    };
    let mut session = DocumentSession::new(Rope::from(text), metadata, dialect);
    let pane = session.attach_pane();
    let state = session.pane_mut(pane).unwrap();
    state.set_selections(selections);
    state.set_marked_range(marked.map(|r| BufferOffset::new(r.start)..BufferOffset::new(r.end)));
    Editor { session, pane }
}

/// Opens `notation` with the editor's default dialect.
pub fn open(notation: &str, crlf: bool) -> Editor {
    open_with(notation, crlf, DialectFlags::pica())
}

/// Asserts the session invariants the commands must preserve.
pub fn assert_consistent(editor: &Editor) {
    let text = editor.session.text();
    let fresh = SyntaxTree::parse(text, editor.session.syntax().dialect());
    assert_eq!(
        editor.session.syntax().green(),
        fresh.green(),
        "incremental tree differs from a fresh parse"
    );
    editor.pane_state().selections().check(text).unwrap();
}

/// Commits `transaction` and checks consistency and that a single undo
/// restores the exact original text and selections.
pub fn commit_and_check_undo(editor: &mut Editor, transaction: &Transaction) {
    let before_text = editor.session.text().to_string();
    let before_selections = editor.pane_state().selections().clone();
    editor
        .session
        .commit(
            Some(editor.pane),
            transaction,
            None,
            Timestamp::from_millis(1_000),
        )
        .expect("the transaction must commit");
    assert_consistent(editor);
    let committed = (
        editor.session.text().to_string(),
        editor.pane_state().selections().clone(),
    );
    editor.session.undo(Some(editor.pane)).unwrap().unwrap();
    assert_eq!(editor.session.text().to_string(), before_text, "undo text");
    assert_eq!(
        *editor.pane_state().selections(),
        before_selections,
        "undo selection"
    );
    editor.session.redo(Some(editor.pane)).unwrap().unwrap();
    assert_eq!(editor.session.text().to_string(), committed.0, "redo text");
}

/// Runs `command` on `notation` and returns the resulting notation (always
/// with `\n` line breaks), or `None` when the command does not apply.
pub fn run(
    notation: &str,
    crlf: bool,
    command: impl Fn(&DocumentSession, &PaneState) -> Option<Transaction>,
) -> Option<String> {
    let mut editor = open(notation, crlf);
    let transaction = command(&editor.session, editor.pane_state())?;
    commit_and_check_undo(&mut editor, &transaction);
    let out = editor.render();
    if crlf {
        assert!(
            !out.replace("\r\n", "").contains('\n'),
            "a bare LF appeared in a CRLF document: {out:?}"
        );
    } else {
        assert!(
            !out.contains('\r'),
            "a CR appeared in an LF document: {out:?}"
        );
    }
    Some(out.replace("\r\n", "\n"))
}

/// Asserts that `command` turns `input` into `expected` in LF and CRLF
/// documents.
pub fn check(
    input: &str,
    expected: &str,
    command: impl Fn(&DocumentSession, &PaneState) -> Option<Transaction>,
) {
    for crlf in [false, true] {
        let got = run(input, crlf, &command);
        assert_eq!(
            got.as_deref(),
            Some(expected),
            "input {input:?} (crlf: {crlf})"
        );
    }
}

/// Asserts that `command` does not apply to `input`.
pub fn check_none(
    input: &str,
    command: impl Fn(&DocumentSession, &PaneState) -> Option<Transaction>,
) {
    for crlf in [false, true] {
        let editor = open(input, crlf);
        assert!(
            command(&editor.session, editor.pane_state()).is_none(),
            "input {input:?} (crlf: {crlf}) should not apply"
        );
    }
}

/// Opens `notation`, runs `command`, commits the result and returns the
/// editor, or `None` when the command does not apply.
pub fn apply(
    notation: &str,
    crlf: bool,
    command: impl Fn(&DocumentSession, &PaneState) -> Option<Transaction>,
) -> Option<Editor> {
    let mut editor = open(notation, crlf);
    let transaction = command(&editor.session, editor.pane_state())?;
    commit_and_check_undo(&mut editor, &transaction);
    Some(editor)
}

/// The syntax kinds of the nodes containing `offset`, outermost first.
pub fn chain_kinds(editor: &Editor, offset: BufferOffset) -> Vec<pica_markdown::SyntaxKind> {
    let Some(top) = editor.session.syntax().top_level_block_at(offset) else {
        return Vec::new();
    };
    let mut chain = vec![top];
    while let Some(last) = chain.last() {
        let next = last
            .child_nodes()
            .find(|c| c.range().start <= offset && offset < c.range().end);
        match next {
            Some(node) => chain.push(node),
            None => break,
        }
    }
    chain.iter().map(|node| node.kind()).collect()
}

/// The HTML the parser's renderer produces for the current text.
pub fn html(editor: &Editor) -> String {
    pica_markdown::render_html(
        editor.session.syntax(),
        editor.session.text(),
        pica_markdown::HtmlOptions::default(),
    )
}
