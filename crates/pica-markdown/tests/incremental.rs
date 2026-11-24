//! The incremental-equivalence gate: after every random edit, reparsing the
//! previous tree must give exactly the tree (and reference index) of a full
//! parse of the new text.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Chunked, assert_lossless, first_difference, spec_examples};
use pica_buffer::{BufferOffset, TextEdit};
use pica_markdown::{DialectFlags, InputEdit, SyntaxTree, diagnostics};
use proptest::prelude::*;

/// Markdown fragments that documents are assembled from.
const FRAGMENTS: &[&str] = &[
    "# Heading\n",
    "## Closed ##\r\n",
    "Plain paragraph text\nwith a second line.\n",
    "\n",
    "\n\n",
    "   \n",
    "Setext\n===\n",
    "Setext two\n---\n",
    "---\n",
    "***\n",
    "> quote\n> more\nlazy\n",
    "> [!NOTE] Title\n> body\n",
    "> > nested\n",
    "- a\n- b\n\n- c\n",
    "1. one\n2) two\n",
    "- [ ] task\n- [x] done\n",
    "* outer\n  * inner\n\n    para\n",
    "```rust\nfn main() {}\n```\n",
    "~~~\nunclosed tilde\n",
    "```\n",
    "    indented code\n\n    more\n",
    "$$\nx^2\n$$\n",
    "$$\n",
    "+++\ntoml = 1\n+++\n",
    "---\ntitle: x\n---\n",
    "| a | b |\n| - | :-: |\n| 1 | 2 \\| 3 |\n",
    "[ref]: /url \"title\"\n",
    "[Ref]:\n  <dest>\n  'multi\n  line'\n",
    "[^note]: footnote text\n    continued\n",
    "<div>\nhtml\n</div>\n",
    "<!-- comment\n-->\n",
    "<custom>\n\n",
    "中文段落 🙂 e\u{301}\r\n",
    "tab\there\n",
    "\tcode with tab\n",
    "text\r",
    "\u{feff}",
];

/// Snippets that edits insert.
const SNIPPETS: &[&str] = &[
    "```",
    "~~~",
    "$$",
    "---",
    "+++",
    "===",
    "***",
    "\n",
    "\r\n",
    "\r",
    "\n\n",
    "> ",
    ">",
    "- ",
    "* ",
    "1. ",
    "2) ",
    "#",
    "# ",
    "    ",
    "\t",
    " ",
    "|",
    "| x | y |\n| - | - |\n",
    "[a]: /x\n",
    "[A]: /y\n",
    "[^n]: n\n",
    "[!TIP]",
    "[ ] ",
    "<div>",
    "-->",
    "</pre>",
    "<pre>",
    "\\",
    "a",
    "word ",
    "中",
    "🙂",
    "\u{301}",
    "\u{feff}",
];

#[derive(Clone, Debug)]
enum Op {
    Insert { at: f64, snippet: usize },
    InsertChar { at: f64, c: char },
    Delete { at: f64, len: usize },
    Replace { at: f64, len: usize, snippet: usize },
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (0.0..=1.0f64, 0..SNIPPETS.len()).prop_map(|(at, snippet)| Op::Insert { at, snippet }),
        2 => (0.0..=1.0f64, any::<char>()).prop_map(|(at, c)| Op::InsertChar { at, c }),
        3 => (0.0..=1.0f64, 1..6usize).prop_map(|(at, len)| Op::Delete { at, len }),
        1 => (0.0..=1.0f64, 6..120usize).prop_map(|(at, len)| Op::Delete { at, len }),
        2 => (0.0..=1.0f64, 0..8usize, 0..SNIPPETS.len())
            .prop_map(|(at, len, snippet)| Op::Replace { at, len, snippet }),
    ]
}

/// Returns the char boundary closest to `fraction` of `text`, counted in
/// characters.
fn boundary(text: &str, fraction: f64) -> usize {
    let chars = text.chars().count();
    // The position is a fraction of the character count by construction.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let target = ((chars as f64) * fraction).round() as usize;
    text.char_indices()
        .nth(target)
        .map_or(text.len(), |(index, _)| index)
}

/// Moves `index` forward by `chars` characters.
fn advance(text: &str, index: usize, chars: usize) -> usize {
    text[index..]
        .char_indices()
        .nth(chars)
        .map_or(text.len(), |(offset, _)| index + offset)
}

fn to_edit(text: &str, op: &Op) -> TextEdit {
    let at = |fraction| BufferOffset::new(boundary(text, fraction));
    match op {
        Op::Insert {
            at: fraction,
            snippet,
        } => TextEdit::insert(at(*fraction), SNIPPETS[*snippet]),
        Op::InsertChar { at: fraction, c } => TextEdit::insert(at(*fraction), c.to_string()),
        Op::Delete { at: fraction, len } => {
            let start = at(*fraction);
            let end = BufferOffset::new(advance(text, start.get(), *len));
            TextEdit::delete(start..end)
        }
        Op::Replace {
            at: fraction,
            len,
            snippet,
        } => {
            let start = at(*fraction);
            let end = BufferOffset::new(advance(text, start.get(), *len));
            TextEdit::replace(start..end, SNIPPETS[*snippet])
        }
    }
}

fn apply(text: &str, edit: &TextEdit) -> String {
    let mut out = String::with_capacity(text.len() + edit.replacement.len());
    out.push_str(&text[..edit.range.start.get()]);
    out.push_str(&edit.replacement);
    out.push_str(&text[edit.range.end.get()..]);
    out
}

/// Applies `ops` one by one, checking the gate after each step.
fn check_sequence(initial: &str, ops: &[Op], dialect: DialectFlags) {
    let mut text = initial.to_owned();
    let mut tree = SyntaxTree::parse(text.as_str(), dialect);
    for (step, op) in ops.iter().enumerate() {
        let edit = to_edit(&text, op);
        let new_text = apply(&text, &edit);
        // A no-op edit has no covering hull; reparse with an empty hull at its
        // position so that path is exercised as well.
        let input = InputEdit::covering(std::slice::from_ref(&edit)).unwrap_or(InputEdit {
            start: edit.range.start,
            old_end: edit.range.end,
            new_end: edit.range.end,
        });
        let incremental = tree.reparse(new_text.as_str(), input);
        let full = SyntaxTree::parse(new_text.as_str(), dialect);
        assert!(
            incremental.green() == full.green(),
            "step {step}: {op:?}\nbefore: {text:?}\nafter:  {new_text:?}\n{}",
            first_difference(&incremental, &full, &new_text)
        );
        assert_eq!(
            incremental.references(),
            full.references(),
            "step {step}: {new_text:?}"
        );
        assert_eq!(
            diagnostics(&incremental, new_text.as_str()),
            diagnostics(&full, new_text.as_str()),
            "step {step}: diagnostics differ for {new_text:?}"
        );
        assert_eq!(
            incremental.references() == tree.references(),
            incremental.reference_epoch() == tree.reference_epoch(),
            "epoch must move exactly when the index changes"
        );
        text = new_text;
        tree = incremental;
    }
    assert_lossless(&tree, &text);
}

/// The number of cases per property: `PROPTEST_CASES` or 512.
fn case_count() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(512)
}

fn document_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(0..FRAGMENTS.len(), 1..14)
        .prop_map(|parts| parts.into_iter().map(|index| FRAGMENTS[index]).collect())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(case_count()))]

    #[test]
    fn reparse_equals_full_parse_on_fragment_documents(
        document in document_strategy(),
        ops in prop::collection::vec(op_strategy(), 1..24),
    ) {
        check_sequence(&document, &ops, DialectFlags::pica());
    }

    #[test]
    fn reparse_equals_full_parse_in_strict_commonmark(
        document in document_strategy(),
        ops in prop::collection::vec(op_strategy(), 1..12),
    ) {
        check_sequence(&document, &ops, DialectFlags::commonmark());
    }

    #[test]
    fn reparse_equals_full_parse_on_the_spec_corpus(
        picks in prop::collection::vec(0..652usize, 1..6),
        ops in prop::collection::vec(op_strategy(), 1..16),
    ) {
        let examples = spec_examples();
        let document: String = picks.iter().map(|&index| examples[index].markdown.as_str()).collect();
        check_sequence(&document, &ops, DialectFlags::pica());
    }

    #[test]
    fn lossless_on_arbitrary_text(text in "[#*_`~$\\-=+.:|<>\\[\\]()!^&;'\"\\\\ \t\r\na-z0-9中🙂\u{301}\u{feff}]{0,200}") {
        for dialect in [DialectFlags::commonmark(), DialectFlags::pica()] {
            let tree = SyntaxTree::parse(text.as_str(), dialect);
            assert_lossless(&tree, &text);
            let chunked = SyntaxTree::parse(&Chunked::new(&text, 3), dialect);
            prop_assert_eq!(chunked.green(), tree.green());
        }
    }

    #[test]
    fn lossless_on_arbitrary_unicode(text in any::<String>()) {
        let tree = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
        assert_lossless(&tree, &text);
    }
}

#[test]
fn every_single_character_deletion_of_a_mixed_document() {
    let document: String = FRAGMENTS.concat();
    let mut tree = SyntaxTree::parse(document.as_str(), DialectFlags::pica());
    for (index, c) in document.char_indices() {
        let edit =
            TextEdit::delete(BufferOffset::new(index)..BufferOffset::new(index + c.len_utf8()));
        let new_text = apply(&document, &edit);
        let input = InputEdit::covering(std::slice::from_ref(&edit)).unwrap();
        let incremental = tree.reparse(new_text.as_str(), input);
        let full = SyntaxTree::parse(new_text.as_str(), DialectFlags::pica());
        assert!(
            incremental.green() == full.green(),
            "deleting byte {index}: {new_text:?}\n{}",
            first_difference(&incremental, &full, &new_text)
        );
        assert_eq!(incremental.references(), full.references());
        // Re-insert the character to get back to the original document.
        let undo = TextEdit::insert(edit.range.start, c.to_string());
        let input = InputEdit::covering(std::slice::from_ref(&undo)).unwrap();
        tree = incremental.reparse(document.as_str(), input);
        let original = SyntaxTree::parse(document.as_str(), DialectFlags::pica());
        assert!(
            tree.green() == original.green(),
            "restoring byte {index} after {new_text:?}\n{}",
            first_difference(&tree, &original, &document)
        );
    }
}
