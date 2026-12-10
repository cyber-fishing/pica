//! Random command sequences never break a session.

// The property asserts with unwrap and expect on purpose; a failure is the
// point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    Bias, BufferMetadata, BufferOffset, LineEnding, Rope, Selection, SelectionSet, TextSource,
    Timestamp, Transaction, transform_offset,
};
use pica_editor::commands::{
    InlineFormat, backspace, delete_forward, enter, indent, insert_link, insert_text, outdent,
    paste, set_heading_level, toggle_inline, toggle_task,
};
use pica_editor::{DocumentSession, PaneId, PaneState};
use pica_markdown::{DialectFlags, RedNode, SyntaxKind, SyntaxTree};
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
            "&#106;avascript:x",
            "a&b",
            "a(b"
        ])
        .prop_map(Op::Link),
        prop::sample::select(vec![
            "https://x.y",
            "x\r\ny\rz",
            "你好",
            "- item\n- item",
            "a\nb",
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
        Op::Task(at) => toggle_task(
            session,
            state,
            BufferOffset::new(at % (session.text().len() + 1)),
        ),
        Op::Link(url) => insert_link(session, state, url),
        Op::Paste(text) => paste(session, state, text),
    }
}

/// 300 cases by default; `PROPTEST_CASES` overrides it.
fn config() -> ProptestConfig {
    let mut config = ProptestConfig::default();
    if std::env::var("PROPTEST_CASES").is_err() {
        config.cases = 300;
    }
    config
}

/// Every node of the document, block and (resolved) inline.
fn all_nodes(text: &Rope, tree: &SyntaxTree) -> Vec<RedNode> {
    let mut pending: Vec<RedNode> = tree.root().child_nodes().collect();
    let mut out = Vec::new();
    while let Some(node) = pending.pop() {
        let node = if node.kind() == SyntaxKind::InlineContent {
            tree.inline(text, &node)
        } else {
            node
        };
        pending.extend(node.child_nodes());
        out.push(node);
    }
    out
}

fn count(nodes: &[RedNode], kind: SyntaxKind) -> usize {
    nodes.iter().filter(|node| node.kind() == kind).count()
}

fn node_kind(format: InlineFormat) -> SyntaxKind {
    match format {
        InlineFormat::Strong => SyntaxKind::Strong,
        InlineFormat::Emphasis => SyntaxKind::Emphasis,
        InlineFormat::Code => SyntaxKind::CodeSpan,
        InlineFormat::Strikethrough => SyntaxKind::Strikethrough,
        InlineFormat::Highlight => SyntaxKind::Highlight,
    }
}

/// Checks that a returned transaction produces the structure its command
/// promises, by applying it to a copy and parsing from scratch.
fn promised_structure(
    session: &DocumentSession,
    state: &PaneState,
    operation: &Op,
    transaction: &Transaction,
) -> Result<(), String> {
    let Ok((text, selections)) = transaction.apply(session.text(), state.selections()) else {
        return Err("the transaction does not apply".to_owned());
    };
    let tree = SyntaxTree::parse(&text, session.syntax().dialect());
    let nodes = all_nodes(&text, &tree);
    let before = all_nodes(session.text(), session.syntax());
    let after = selections.primary();
    let selected = state.selections().primary();
    match operation {
        Op::Toggle(format) => {
            let wrapped = transaction.edits.len() == 2
                && transaction.edits.iter().all(|edit| edit.removed_len() == 0)
                && !selected.is_empty();
            if wrapped {
                let delimiters = |range: std::ops::Range<BufferOffset>| {
                    text.slice(range).chars().all(|c| "*_~` ".contains(c))
                };
                let found = nodes.iter().any(|node| {
                    let range = node.range();
                    node.kind() == node_kind(*format)
                        && range.start < after.start()
                        && after.end() < range.end
                        && delimiters(range.start..after.start())
                        && delimiters(after.end()..range.end)
                });
                if !found {
                    return Err(format!("no {format:?} node around the selection in {text}"));
                }
            }
        }
        Op::Link(_) => {
            let found = nodes.iter().any(|node| {
                node.kind() == SyntaxKind::Link
                    && node.child_nodes().any(|child| {
                        child.kind() == SyntaxKind::LinkText
                            && child.range().start + 1 == after.start()
                            && child.range().end == after.end() + 1
                    })
                    && node
                        .child_nodes()
                        .any(|child| child.kind() == SyntaxKind::Destination)
            });
            if !found {
                return Err(format!("no link around the selection in {text}"));
            }
        }
        Op::Heading(0) => {
            let content = heading_text(session, selected.start());
            if let Some(content) = content {
                let (start, end) = (
                    transform_offset(content.start, Bias::Left, &transaction.edits),
                    transform_offset(content.end, Bias::Right, &transaction.edits),
                );
                let found = nodes.iter().any(|node| {
                    node.kind() == SyntaxKind::Paragraph
                        && node.child_nodes().any(|child| {
                            child.kind() == SyntaxKind::InlineContent
                                && child.range() == (start..end)
                        })
                });
                if !found {
                    return Err(format!("the heading text is not a paragraph in {text}"));
                }
                if count(&nodes, SyntaxKind::Heading) + 1 != count(&before, SyntaxKind::Heading)
                    && count(&nodes, SyntaxKind::Heading) != count(&before, SyntaxKind::Heading)
                {
                    return Err(format!("other headings changed in {text}"));
                }
            }
        }
        Op::Indent
            if count(&nodes, SyntaxKind::ListItem) != count(&before, SyntaxKind::ListItem) =>
        {
            return Err(format!("an indented item stopped being an item in {text}"));
        }
        _ => {}
    }
    Ok(())
}

/// The inline content range of the heading at `offset`, if any.
fn heading_text(
    session: &DocumentSession,
    offset: BufferOffset,
) -> Option<std::ops::Range<BufferOffset>> {
    let mut node = session.syntax().top_level_block_at(offset)?;
    loop {
        if node.kind() == SyntaxKind::Heading {
            return node
                .child_nodes()
                .find(|child| child.kind() == SyntaxKind::InlineContent)
                .map(|child| child.range());
        }
        let next = node
            .child_nodes()
            .find(|c| c.range().start <= offset && offset < c.range().end)?;
        node = next;
    }
}

proptest! {
    #![proptest_config(config())]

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
                let state = session.pane(pane).unwrap();
                let promised = promised_structure(&session, state, operation, &transaction);
                prop_assert!(promised.is_ok(), "{operation:?}: {promised:?}");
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
