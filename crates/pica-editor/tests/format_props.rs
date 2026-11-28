//! Format Document is idempotent, keeps the exported AST, maps selections to
//! grapheme boundaries, and undoes in one step, on random documents.

mod format_support;

use format_support::session;
use pica_buffer::{Bias, BufferOffset, Selection, SelectionSet, Timestamp};
use pica_editor::format::format_document;
use pica_export::{AstOptions, to_pandoc};
use pica_markdown::{DialectFlags, SyntaxTree};
use proptest::prelude::*;

const LINES: &[&str] = &[
    "- a  ",
    "*   b",
    "+ 你好 ",
    "1.   c",
    "2) 🙂",
    "  -  d",
    "    - e",
    "> q  ",
    ">",
    "> > r",
    "> -   x",
    "-   > z",
    "#  H  ",
    "## 你好 🙂 ##  ",
    "#NoSpace",
    "Setext  ",
    "===  ",
    "---",
    "```",
    "~~~ js ",
    "$$",
    "    indented  ",
    "- [ ]   t",
    "- [x]  done",
    "plain 你好 🙂  text  ",
    "hard  ",
    "back\\",
    "**b** _i_ `c  ` ~~d~~",
    "`span",
    "span`  ",
    "[l](https://x.y  ) ![i](p.png)",
    "> [!NOTE] Title",
    "[ref]:   /url  ",
    "[^1]: note  ",
    "|a|b|",
    "|:-|-:|",
    "| 名前 | 🙂 |",
    "| x |",
    "a | b",
    "--|--",
    "",
    "",
    "",
    "   ",
    "\t",
    "e\u{301}👨‍👩‍👧  ",
    "<b>html</b>  ",
    "<!--",
    "-->",
    "- ",
    "1.",
    "---  ",
    "\u{a0}",
    "x\u{a0}",
];

fn document() -> impl Strategy<Value = String> {
    (
        prop::collection::vec(prop::sample::select(LINES), 0..24),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(|(lines, crlf, final_newline)| {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = lines.join(eol);
            if final_newline {
                text.push_str(eol);
            }
            text
        })
}

fn pandoc(text: &str) -> String {
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    to_pandoc(&tree, text, &AstOptions::default()).to_json()
}

fn raw_selections(session: &pica_editor::DocumentSession, raw: &[(usize, usize)]) -> SelectionSet {
    let text = session.text();
    let at = |value: usize| {
        let offset = text.clip_offset(BufferOffset::new(value % (text.len() + 1)), Bias::Left);
        if text.is_grapheme_boundary(offset) {
            offset
        } else {
            text.prev_grapheme_boundary(offset)
        }
    };
    let mut iter = raw.iter().map(|&(a, b)| Selection::new(at(a), at(b)));
    let primary = iter.next().unwrap_or_default();
    SelectionSet::new(primary, iter)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn formatting_is_idempotent_and_keeps_the_ast(text in document()) {
        let (mut session, pane) = session(&text);
        let Some(transaction) = format_document(&session, session.pane(pane).unwrap()) else {
            return Ok(());
        };
        session
            .commit(Some(pane), &transaction, None, Timestamp::from_millis(1))
            .unwrap();
        let once = session.text().to_string();
        prop_assert_eq!(pandoc(&text), pandoc(&once), "AST changed: {:?} -> {:?}", text, once);
        prop_assert!(
            format_document(&session, session.pane(pane).unwrap()).is_none(),
            "second pass edits {:?}",
            once
        );
        if text.contains("\r\n") {
            prop_assert!(!once.replace("\r\n", "").contains('\n'), "bare LF in {:?}", once);
        } else {
            prop_assert!(!once.contains('\r'), "CR in {:?}", once);
        }
    }

    #[test]
    fn selections_stay_on_grapheme_boundaries_and_undo_is_one_step(
        text in document(),
        raw in prop::collection::vec((any::<usize>(), any::<usize>()), 1..4),
    ) {
        let (mut session, pane) = session(&text);
        let selections = raw_selections(&session, &raw);
        session.pane_mut(pane).unwrap().set_selections(selections);
        let Some(transaction) = format_document(&session, session.pane(pane).unwrap()) else {
            return Ok(());
        };
        session
            .commit(Some(pane), &transaction, None, Timestamp::from_millis(1))
            .unwrap();
        let formatted = session.text().clone();
        let selections = session.pane(pane).unwrap().selections().clone();
        prop_assert!(selections.check(&formatted).is_ok());
        for selection in selections.iter() {
            prop_assert!(formatted.is_grapheme_boundary(selection.anchor));
            prop_assert!(formatted.is_grapheme_boundary(selection.head));
        }
        session.undo(Some(pane)).unwrap().unwrap();
        prop_assert_eq!(session.text().to_string(), text);
        prop_assert!(!session.can_undo());
    }
}
