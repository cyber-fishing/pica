//! Random command sequences never break a session.

// The property asserts with unwrap and expect on purpose; a failure is the
// point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferMetadata, BufferOffset, LineEnding, Rope, Selection, SelectionSet, Timestamp, Transaction,
};
use pica_editor::commands::{
    InlineFormat, backspace, delete_forward, enter, indent, insert_link, insert_text, outdent,
    paste, set_heading_level, toggle_inline, toggle_task,
};
use pica_editor::{DocumentSession, PaneId};
use pica_markdown::{DialectFlags, SyntaxTree};
use proptest::prelude::*;

const LINES: &[&str] = &[
    "- a",
    "* b",
    "+ 你好",
    "1. c",
    "2) 🙂",
    "  - d",
    "    - e",
    "> q",
    "> > r",
    "> - x",
    ">   - y",
    "- > z",
    "# H",
    "## 你好 🙂 ##",
    "Setext",
    "===",
    "---",
    "```",
    "~~~ js",
    "````",
    "$$",
    "    indented",
    "- [ ] t",
    "- [x] done",
    "  - [X] nested",
    "plain 你好 🙂 text",
    "**b** _i_ `c` ~~d~~",
    "[l](https://x.y) ![i](p.png)",
    "> [!NOTE] Title",
    "[ref]: /url",
    "| a | b |",
    "|---|---|",
    "",
    "",
    "   ",
    "e\u{301}👨‍👩‍👧",
    "<b>html</b>",
    "- ",
    "1.",
];

#[derive(Clone, Debug)]
enum Op {
    Insert(&'static str),
    Enter,
    Backspace,
    Delete,
    Indent,
    Outdent,
    Toggle(InlineFormat),
    Heading(u8),
    Task(usize),
    Link(&'static str),
    Paste(&'static str),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        prop::sample::select(vec![
            "a", "你", "🙂", "**", "`", "#", "- ", "> ", "```", "\n", "[ ]"
        ])
        .prop_map(Op::Insert),
        Just(Op::Enter),
        Just(Op::Enter),
        Just(Op::Backspace),
        Just(Op::Backspace),
        Just(Op::Delete),
        Just(Op::Indent),
        Just(Op::Outdent),
        prop::sample::select(vec![
            InlineFormat::Strong,
            InlineFormat::Emphasis,
            InlineFormat::Code,
            InlineFormat::Strikethrough,
        ])
        .prop_map(Op::Toggle),
        (0_u8..8).prop_map(Op::Heading),
        any::<usize>().prop_map(Op::Task),
        prop::sample::select(vec![
            "https://x.y",
            "docs/a b.md",
            "#s",
            "javascript:x",
            "a(b"
        ])
        .prop_map(Op::Link),
        prop::sample::select(vec![
            "https://x.y",
            "x\r\ny\rz",
            "你好",
            "- item\n- item",
            "```\ncode\n```",
            "",
        ])
        .prop_map(Op::Paste),
    ]
}

fn selections_from(session: &DocumentSession, raw: &[(usize, usize)]) -> SelectionSet {
    let text = session.text();
    let at = |value: usize| {
        let offset = text.clip_offset(
            BufferOffset::new(value % (text.len() + 1)),
            pica_buffer::Bias::Left,
        );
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

fn run(session: &DocumentSession, pane: PaneId, op: &Op) -> Option<Transaction> {
    let state = session.pane(pane).unwrap();
    match op {
        Op::Insert(text) => insert_text(session, state, text),
        Op::Enter => enter(session, state),
        Op::Backspace => backspace(session, state),
        Op::Delete => delete_forward(session, state),
        Op::Indent => indent(session, state),
        Op::Outdent => outdent(session, state),
        Op::Toggle(format) => toggle_inline(session, state, *format),
        Op::Heading(level) => set_heading_level(session, state, *level),
        Op::Task(at) => toggle_task(session, BufferOffset::new(at % (session.text().len() + 1))),
        Op::Link(url) => insert_link(session, state, url),
        Op::Paste(text) => paste(session, state, text),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn random_command_sequences_keep_the_session_consistent(
        lines in prop::collection::vec(prop::sample::select(LINES), 0..14),
        crlf in any::<bool>(),
        mixed in any::<bool>(),
        initial in prop::collection::vec((any::<usize>(), any::<usize>()), 1..4),
        steps in prop::collection::vec(
            (op(), prop::option::of(prop::collection::vec((any::<usize>(), any::<usize>()), 1..4))),
            1..=20,
        ),
    ) {
        let mut text = String::new();
        for (index, line) in lines.iter().enumerate() {
            text.push_str(line);
            let use_crlf = if mixed { index % 2 == 0 } else { crlf };
            text.push_str(if use_crlf { "\r\n" } else { "\n" });
        }
        let metadata = BufferMetadata {
            has_bom: false,
            line_ending: if crlf { LineEnding::Crlf } else { LineEnding::Lf },
        };
        let mut session = DocumentSession::new(Rope::from(text), metadata, DialectFlags::pica());
        let pane = session.attach_pane();
        let selections = selections_from(&session, &initial);
        session.pane_mut(pane).unwrap().set_selections(selections);
        for (index, (operation, reposition)) in steps.iter().enumerate() {
            if let Some(raw) = reposition {
                let selections = selections_from(&session, raw);
                session.pane_mut(pane).unwrap().set_selections(selections);
            }
            if let Some(transaction) = run(&session, pane, operation) {
                let result = session.commit(
                    Some(pane),
                    &transaction,
                    None,
                    Timestamp::from_millis(index as u64 * 1_000),
                );
                prop_assert!(result.is_ok(), "{operation:?} failed to commit: {result:?}");
            }
            let fresh = SyntaxTree::parse(session.text(), DialectFlags::pica());
            prop_assert_eq!(session.syntax().green(), fresh.green(), "after {:?}", operation);
            let state = session.pane(pane).unwrap();
            prop_assert!(state.selections().check(session.text()).is_ok());
            // Selections must stay on grapheme cluster boundaries.
            for selection in state.selections().iter() {
                prop_assert!(session.text().is_grapheme_boundary(selection.anchor));
                prop_assert!(session.text().is_grapheme_boundary(selection.head));
            }
        }
    }
}
