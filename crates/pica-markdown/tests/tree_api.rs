//! Tests of the public tree API: red-tree navigation, top-level lookup, the
//! reference index and lossless edge cases.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Chunked, assert_lossless};
use pica_buffer::{BufferOffset, TextEdit};
use pica_markdown::{
    DialectFlags, InputEdit, NodeFlags, RedElement, SyntaxKind, SyntaxTree, TokenKind,
    normalize_label,
};

fn at(offset: usize) -> BufferOffset {
    BufferOffset::new(offset)
}

fn pica(text: &str) -> SyntaxTree {
    SyntaxTree::parse(text, DialectFlags::pica())
}

#[test]
fn red_nodes_know_their_ranges_and_parents() {
    let text = "> - a\n> - b\n\npara\n";
    let tree = pica(text);
    let root = tree.root();
    assert_eq!(root.kind(), SyntaxKind::Document);
    assert_eq!(root.range(), at(0)..at(text.len()));
    assert!(root.parent().is_none());

    let quote = root.child_nodes().next().unwrap();
    assert_eq!(quote.kind(), SyntaxKind::BlockQuote);
    assert_eq!(quote.range(), at(0)..at(12));
    assert_eq!(quote.parent(), Some(&root));

    // `b` sits at byte 10, inside the second item's paragraph.
    let token = root.token_at_offset(at(10)).unwrap();
    assert_eq!(token.kind(), TokenKind::Text);
    assert_eq!(token.range(), at(10)..at(11));
    let kinds: Vec<SyntaxKind> = token.parent().ancestors().map(|n| n.kind()).collect();
    assert_eq!(
        kinds,
        [
            SyntaxKind::InlineContent,
            SyntaxKind::Paragraph,
            SyntaxKind::ListItem,
            SyntaxKind::List,
            SyntaxKind::BlockQuote,
            SyntaxKind::Document,
        ]
    );
    let item = token.parent().ancestors().nth(2).unwrap();
    assert_eq!(item.index_in_parent(), 1);
    assert_eq!(item.range(), at(6)..at(12));

    // Children cover their parent exactly, in order.
    for node in [&root, &quote, &item] {
        let mut offset = node.range().start;
        for child in node.children() {
            assert_eq!(child.range().start, offset, "{node:?}");
            offset = child.range().end;
        }
        assert_eq!(offset, node.range().end, "{node:?}");
    }
}

#[test]
fn token_lookup_at_boundaries() {
    let text = "# t\n";
    let root = pica(text).root();
    let first = root.token_at_offset(at(0)).unwrap();
    assert_eq!(
        (first.kind(), first.range()),
        (TokenKind::HashRun, at(0)..at(1))
    );
    let end = root.token_at_offset(at(4)).unwrap();
    assert_eq!(
        (end.kind(), end.range()),
        (TokenKind::LineEnding, at(3)..at(4))
    );
    assert!(root.token_at_offset(at(5)).is_none());
    assert!(pica("").root().token_at_offset(at(0)).is_none());

    let tokens = root.descendant_tokens();
    assert_eq!(tokens.len(), 4);
    assert!(
        tokens
            .windows(2)
            .all(|pair| pair[0].range().end == pair[1].range().start)
    );
    let heading = root.child_nodes().next().unwrap();
    assert!(matches!(
        heading.children().nth(1),
        Some(RedElement::Token(token)) if token.kind() == TokenKind::Whitespace
    ));
}

#[test]
fn top_level_lookup() {
    let text = "# a\n\npara\nmore\n";
    let tree = pica(text);
    assert_eq!(tree.top_level_count(), 3);
    assert_eq!(tree.top_level_range(1), Some(at(4)..at(5)));
    assert_eq!(tree.top_level_range(3), None);
    assert_eq!(tree.top_level_index_at(at(0)), Some(0));
    assert_eq!(tree.top_level_index_at(at(4)), Some(1));
    assert_eq!(tree.top_level_index_at(at(12)), Some(2));
    assert_eq!(tree.top_level_index_at(at(text.len())), Some(2));
    assert_eq!(tree.top_level_index_at(at(text.len() + 1)), None);

    let block = tree.top_level_block_at(at(7)).unwrap();
    assert_eq!(block.kind(), SyntaxKind::Paragraph);
    assert_eq!(block.range(), at(5)..at(text.len()));
    assert_eq!(block.parent().map(|p| p.kind()), Some(SyntaxKind::Document));
    assert_eq!(block, tree.root().child_nodes().nth(2).unwrap());
    assert!(pica("").top_level_block_at(at(0)).is_none());
}

#[test]
fn reference_index_collects_nested_and_duplicate_definitions() {
    let text = "[^b]: second note\n\n\
                > [Foo]: /first 'T'\n\n\
                - [foo]: /dup\n\n\
                [^a]: x\n\n\
                [^B]: dup note\n\n\
                text\n";
    let tree = pica(text);
    let refs = tree.references();
    let foo = refs.link("FOO").unwrap();
    assert_eq!(foo.label, "FOO");
    assert_eq!(foo.destination, "/first");
    assert_eq!(foo.title.as_deref(), Some("T"));
    assert_eq!(refs.link_definitions("foo").len(), 2);
    assert_eq!(refs.duplicate_links().next().unwrap().destination, "/dup");
    assert_eq!(refs.links().count(), 1);

    let footnotes: Vec<(&str, u32, u32)> = refs
        .footnotes()
        .iter()
        .map(|f| (f.label.as_str(), f.number, f.definitions))
        .collect();
    assert_eq!(footnotes, [("B", 1, 2), ("A", 2, 1)]);
    assert_eq!(refs.footnote("a").map(|f| f.number), Some(2));

    // HAS_REFERENCES marks every ancestor of a definition.
    for index in 0..tree.top_level_count() {
        let block = tree.top_level_block(index).unwrap();
        let defines =
            block.kind() != SyntaxKind::BlankLines && block.kind() != SyntaxKind::Paragraph;
        assert_eq!(
            block.flags().contains(NodeFlags::HAS_REFERENCES),
            defines,
            "{block:?}"
        );
    }
    let list = tree
        .root()
        .child_nodes()
        .find(|node| node.kind() == SyntaxKind::List)
        .unwrap();
    let item = list.child_nodes().next().unwrap();
    assert!(item.flags().contains(NodeFlags::HAS_REFERENCES));

    let strict = SyntaxTree::parse(text, DialectFlags::commonmark());
    assert!(strict.references().footnotes().is_empty());
    // Without footnotes, `[^a]: x` is a link definition, while `second note`
    // is not a valid destination plus title, so `[^b]` is a paragraph.
    assert_eq!(strict.references().link("^a").unwrap().destination, "x");
    assert!(strict.references().link("^b").is_none());
}

#[test]
fn multi_line_titles_are_normalised() {
    let text = "> [x]: <a b> \"one\r\n>   two\"\n";
    let tree = pica(text);
    let definition = tree.references().link("x").unwrap();
    assert_eq!(definition.destination, "a b");
    assert_eq!(definition.title.as_deref(), Some("one\ntwo"));
    assert_eq!(normalize_label(" A\r\n\tb "), "A B");
}

#[test]
fn edge_cases_are_lossless() {
    let inputs = [
        "",
        "x",
        "\n",
        "\r",
        "\r\n",
        "\n\r\n\r",
        "# a\r\n- b\rc\n> d",
        "中文\n========\n一、标题\n",
        "> 🙂🙂\n- e\u{301}\u{301}\n",
        "| 表 | 🙂 |\n|---|---|\n| e\u{301} | x |",
        "\u{feff}",
        "\u{feff}\u{feff}# x",
        "\t\t\t",
        " \u{3000}\u{a0}text",
        "```\r\n🙂\r\n```",
        "[^注]: 脚注\n",
        "    \n    \n",
    ];
    for input in inputs {
        for dialect in [
            DialectFlags::commonmark(),
            DialectFlags::gfm(),
            DialectFlags::pica(),
        ] {
            let tree = SyntaxTree::parse(input, dialect);
            assert_lossless(&tree, input);
            for size in [1, 4] {
                let chunked = SyntaxTree::parse(&Chunked::new(input, size), dialect);
                assert_eq!(chunked.green(), tree.green(), "{input:?} chunk {size}");
            }
            assert_eq!(tree.dialect(), dialect);
        }
    }
}

/// Returns the depth of the deepest node, iteratively.
fn depth(root: &pica_markdown::RedNode) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(root.clone(), 1)];
    while let Some((node, level)) = stack.pop() {
        deepest = deepest.max(level);
        stack.extend(node.child_nodes().map(|child| (child, level + 1)));
    }
    deepest
}

#[test]
fn hostile_nesting_is_capped() {
    for unit in [">", "> ", "- ", "1. ", "* > ", "[^a]: "] {
        let text = format!("{}x\n{}y\n", unit.repeat(50_000), unit.repeat(3));
        let tree = pica(&text);
        assert_lossless(&tree, &text);
        assert!(depth(&tree.root()) < 250, "{unit:?}");
        let edited = tree.reparse(
            format!("z{text}").as_str(),
            InputEdit::covering(&[TextEdit::insert(at(0), "z")]).unwrap(),
        );
        let full = pica(&format!("z{text}"));
        assert_eq!(edited.green(), full.green(), "{unit:?}");
    }
    // Ordinary nesting is unaffected.
    assert_eq!(depth(&pica(&"> ".repeat(40)).root()), 42);
}

#[test]
fn byte_lineage_composes_across_utf8_and_stops_at_unknown_or_aged_out_steps() {
    let base = pica("alpha\n\nend");
    let insert = InputEdit {
        start: at(5),
        old_end: at(5),
        new_end: at(8),
    };
    let a = base.reparse("alpha字\n\nend", insert);
    let trim = InputEdit {
        start: at(1),
        old_end: at(4),
        new_end: at(1),
    };
    let b = a.reparse("aa字\n\nend", trim);
    assert_eq!(
        b.changed_bytes_since(base.id()),
        Some(InputEdit {
            start: at(1),
            old_end: at(5),
            new_end: at(5),
        })
    );
    assert_eq!(b.changed_bytes_since(a.id()), Some(trim));
    assert_eq!(b.changed_bytes_since(b.id()).unwrap().old_end, at(0));
    assert_eq!(b.changed_bytes_since(pica("alpha\n\nend").id()), None);
    assert_eq!(
        a.reparse("unrelated", insert).changed_bytes_since(a.id()),
        None
    );
    let mut tree = a.clone();
    for _ in 0..40 {
        tree = tree.reparse(
            "alpha字\n\nend",
            InputEdit {
                start: at(1),
                old_end: at(2),
                new_end: at(2),
            },
        );
    }
    assert_eq!(tree.changed_bytes_since(a.id()), None);
    assert_eq!(tree.changed_blocks_since(a.id()), None);
}
