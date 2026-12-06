//! The CommonMark 0.31.2 example corpus: losslessness in every dialect and
//! through a chunked source, and block structure against the expected HTML.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Chunked, assert_lossless, spec_examples};
use pica_markdown::{
    DialectFlags, GreenChild, GreenNode, NodeFlags, SyntaxKind, SyntaxTree, TokenKind,
};

#[test]
fn every_example_is_lossless_in_every_dialect() {
    let examples = spec_examples();
    assert_eq!(examples.len(), 652);
    for example in &examples {
        for dialect in [
            DialectFlags::commonmark(),
            DialectFlags::gfm(),
            DialectFlags::pica(),
        ] {
            let tree = SyntaxTree::parse(example.markdown.as_str(), dialect);
            assert_lossless(&tree, &example.markdown);
        }
    }
}

#[test]
fn chunked_sources_parse_identically() {
    for example in spec_examples() {
        let contiguous = SyntaxTree::parse(example.markdown.as_str(), DialectFlags::pica());
        for size in [1, 2, 3, 7] {
            let chunked = Chunked::new(&example.markdown, size);
            let tree = SyntaxTree::parse(&chunked, DialectFlags::pica());
            assert_eq!(
                tree.green(),
                contiguous.green(),
                "example {} with chunk size {size}",
                example.number
            );
            assert_eq!(tree.references(), contiguous.references());
        }
    }
}

/// The block-level HTML tags whose nesting the block parser determines.
const BLOCK_TAGS: [&str; 13] = [
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "pre",
    "blockquote",
    "ul",
    "ol",
    "li",
];

/// Extracts the sequence of block-level tags from rendered HTML.
fn html_skeleton(html: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let bytes = html.as_bytes();
    let mut index = 0;
    while let Some(found) = html[index..].find('<') {
        let start = index + found + 1;
        let closing = bytes.get(start) == Some(&b'/');
        let name_start = start + usize::from(closing);
        let name_len = bytes[name_start..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric())
            .count();
        let name = &html[name_start..name_start + name_len];
        if BLOCK_TAGS.contains(&name) {
            tags.push(format!("{}{name}", if closing { "/" } else { "" }));
        }
        index = start;
    }
    tags
}

fn heading_level(node: &GreenNode) -> usize {
    for child in node.children().iter() {
        if let Some(marker) = child.as_node()
            && marker.kind() == SyntaxKind::HeadingMarker
        {
            let marker_children = marker.children();
            let token = marker_children[0].as_token().unwrap();
            return match token.kind {
                TokenKind::HashRun => token.len as usize,
                TokenKind::EqualsRun => 1,
                _ => 2,
            };
        }
    }
    panic!("heading without marker");
}

fn is_ordered(list: &GreenNode) -> bool {
    let list_children = list.children();
    let item = list_children
        .iter()
        .filter_map(GreenChild::as_node)
        .find(|node| node.kind() == SyntaxKind::ListItem)
        .unwrap();
    let item_children = item.children();
    let marker = item_children
        .iter()
        .filter_map(GreenChild::as_node)
        .find(|node| node.kind() == SyntaxKind::ListMarker)
        .unwrap();
    let marker_children = marker.children();
    marker_children[0].as_token().unwrap().kind == TokenKind::Text
}

fn tree_skeleton(node: &GreenNode, start: usize, text: &str, tight: bool, out: &mut Vec<String>) {
    let children = |inner_tight: bool, out: &mut Vec<String>| {
        let mut offset = start;
        for child in node.children().iter() {
            if let Some(child) = child.as_node() {
                tree_skeleton(child, offset, text, inner_tight, out);
            }
            offset += child.text_len() as usize;
        }
    };
    let wrap = |tag: &str, inner_tight: bool, out: &mut Vec<String>| {
        out.push(tag.to_owned());
        children(inner_tight, out);
        out.push(format!("/{tag}"));
    };
    match node.kind() {
        SyntaxKind::Document => children(false, out),
        SyntaxKind::HtmlBlock => {
            out.extend(html_skeleton(
                &text[start..start + node.text_len() as usize],
            ));
        }
        SyntaxKind::Paragraph if tight => {}
        SyntaxKind::Paragraph => out.extend(["p".to_owned(), "/p".to_owned()]),
        SyntaxKind::Heading => {
            let tag = format!("h{}", heading_level(node));
            out.push(tag.clone());
            out.push(format!("/{tag}"));
        }
        SyntaxKind::ThematicBreak => out.push("hr".to_owned()),
        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock => {
            out.extend(["pre".to_owned(), "/pre".to_owned()]);
        }
        SyntaxKind::BlockQuote => wrap("blockquote", false, out),
        SyntaxKind::List => {
            let tight = node.flags().contains(NodeFlags::TIGHT_LIST);
            let tag = if is_ordered(node) { "ol" } else { "ul" };
            out.push(tag.to_owned());
            children(tight, out);
            out.push(format!("/{tag}"));
        }
        SyntaxKind::ListItem => wrap("li", tight, out),
        _ => {}
    }
}

#[test]
fn block_structure_matches_the_spec_html() {
    let mut checked = 0;
    let mut failures = Vec::new();
    for example in spec_examples() {
        // Inline raw HTML would be mistaken for block structure (example 148
        // ends a paragraph with a raw `</pre>`); HTML blocks are compared
        // through the tags of their own source text.
        if example.section == "Raw HTML" || example.number == 148 {
            continue;
        }
        checked += 1;
        let tree = SyntaxTree::parse(example.markdown.as_str(), DialectFlags::commonmark());
        let mut actual = Vec::new();
        tree_skeleton(tree.green(), 0, &example.markdown, false, &mut actual);
        let expected = html_skeleton(&example.html);
        if actual != expected {
            failures.push(format!(
                "example {} ({}): {:?}\n  expected {expected:?}\n  actual   {actual:?}",
                example.number, example.section, example.markdown
            ));
        }
    }
    assert!(checked > 600, "only {checked} examples checked");
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
