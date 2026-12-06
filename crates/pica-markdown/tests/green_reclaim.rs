//! Green-tree expansion must be reclaimable: walking a tree through the
//! borrowed compatibility API must not permanently raise its retained bytes.
//!
//! Issue #405. `PackedBlock` used to pin its decoded expansion in a
//! `OnceLock<Arc<Expansion>>`, so one full walk through
//! `GreenNode::children_iter` / `children` / `child` grew the tree's retained
//! bytes by 58% and never gave them back. The Red tree never had this problem:
//! it reads the packed words directly and keeps its expansion in the bounded
//! `BlockCache`.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::Rope;
use pica_markdown::{DialectFlags, GreenChild, GreenNode, RedElement, RedNode, SyntaxTree};

/// A document whose paragraphs are long enough to be packed blocks, with CJK,
/// emoji, an astral-plane character, CRLF and a reference definition.
fn document() -> String {
    let paragraph = "中文🙂éclair **加粗** `代码` $E=mc^2$ [链接](https://example.com) \
                     ![图](img/a.png) <span>html</span> 𝔘 text\r\n\r\n";
    let mut text = String::from("[ref]: https://example.com \"标题\"\r\n\r\n");
    for index in 0..600 {
        text.push_str(paragraph);
        if index % 8 == 0 {
            text.push_str("```rust\r\nfn main() { println!(\"Hello 世界\"); }\r\n```\r\n\r\n");
            text.push_str("| a | b |\r\n|---|---|\r\n| 1 | 2 |\r\n\r\n");
        }
    }
    text
}

fn retained(tree: &SyntaxTree) -> usize {
    tree.green_memory_bytes()
}

/// Visits every node through the borrowed compatibility API.
fn walk_green(node: &GreenNode, visited: &mut usize) {
    *visited += 1;
    for child in node.children_iter() {
        if let GreenChild::Node(inner) = child {
            walk_green(&inner, visited);
        }
    }
}

/// Visits every node through the Red tree.
fn walk_red(node: &RedNode, visited: &mut usize) {
    *visited += 1;
    for child in node.children() {
        if let RedElement::Node(inner) = child {
            walk_red(&inner, visited);
        }
    }
}

#[test]
fn a_full_green_walk_does_not_grow_retained_bytes() {
    let text = document();
    let rope = Rope::from(text.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let before = retained(&tree);
    let mut visited = 0;
    walk_green(tree.green(), &mut visited);
    assert!(
        visited > 2_000,
        "the walk must reach the whole tree, got {visited}"
    );

    let after = retained(&tree);
    assert!(
        after <= before + before / 10,
        "a full Green walk grew retained bytes from {before} to {after}; \
         the expansion is pinned instead of reclaimable"
    );

    // A second walk must not grow it either.
    let mut again = 0;
    walk_green(tree.green(), &mut again);
    assert_eq!(again, visited, "the walk must be stable");
    assert!(
        retained(&tree) <= after,
        "a second walk grew retained bytes from {after} to {}",
        retained(&tree)
    );
}

#[test]
fn a_full_red_walk_does_not_grow_retained_bytes() {
    let text = document();
    let rope = Rope::from(text.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let before = retained(&tree);
    let mut visited = 0;
    walk_red(&tree.root(), &mut visited);
    assert!(
        visited > 2_000,
        "the walk must reach the whole tree, got {visited}"
    );
    assert_eq!(retained(&tree), before, "a Red walk must not grow the tree");
}

#[test]
fn the_borrowed_slice_api_still_returns_the_same_children() {
    let text = document();
    let rope = Rope::from(text.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    // `children()` and `children_iter()` must agree with the Red tree on
    // every node, whichever representation is used.
    let mut checked = 0;
    let mut stack = vec![tree.green().clone()];
    while let Some(node) = stack.pop() {
        let by_slice: Vec<_> = node
            .children()
            .iter()
            .map(|child| (child.text_len(), child.as_token().map(|token| token.kind)))
            .collect();
        let by_iter: Vec<_> = node
            .children_iter()
            .map(|child| (child.text_len(), child.as_token().map(|token| token.kind)))
            .collect();
        assert_eq!(by_slice, by_iter, "children() and children_iter() disagree");
        for child in node.children_iter() {
            if let GreenChild::Node(inner) = child {
                stack.push(inner);
            }
        }
        checked += 1;
    }
    assert!(
        checked > 2_000,
        "must check the whole tree, checked {checked}"
    );
}

#[test]
fn reclaiming_an_expansion_keeps_the_tree_structurally_equal() {
    let text = document();
    let rope = Rope::from(text.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let fresh = SyntaxTree::parse(&rope, DialectFlags::pica());

    // Force every expansion through the compatibility API, then compare with a
    // tree that was never walked: equality must not depend on what was decoded.
    let mut visited = 0;
    walk_green(tree.green(), &mut visited);

    assert_eq!(tree.green(), fresh.green(), "walking changed the tree");
    assert_eq!(tree.green_memory_bytes(), fresh.green_memory_bytes());
}

#[test]
fn an_edited_tree_reuses_untouched_subtrees_after_a_walk() {
    let text = document();
    let rope = Rope::from(text.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

    let mut visited = 0;
    walk_green(tree.green(), &mut visited);

    // Edit near the end; the first block must stay shared.
    let at = text.len() - 8;
    let edited = format!("{}{}", &text[..at], "x");
    let input = pica_markdown::InputEdit {
        start: pica_buffer::BufferOffset::new(at),
        old_end: pica_buffer::BufferOffset::new(at),
        new_end: pica_buffer::BufferOffset::new(at + 1),
    };
    let next = tree.reparse(edited.as_str(), input);

    let first_before = tree
        .green()
        .children()
        .first()
        .map(|child| child.text_len());
    let first_after = next
        .green()
        .children()
        .first()
        .map(|child| child.text_len());
    assert_eq!(
        first_before, first_after,
        "the untouched block must be reused"
    );
    assert_eq!(next.green().text_len() as usize, edited.len());
}
