//! Structural sharing across incremental reparses: untouched top-level
//! blocks keep their `Arc` identity, the reference index keeps its epoch
//! unless its content changes, and a 10 MB document reparses by reusing
//! almost every block.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashSet;
use std::sync::Arc;

use common::first_difference;
use pica_buffer::{BufferOffset, TextEdit};
use pica_markdown::{DialectFlags, GreenNode, InputEdit, SyntaxTree};

/// Replaces `old[start..end]` with `insert`, reparses, and checks the result
/// against a full parse.
fn edit(
    tree: &SyntaxTree,
    old: &str,
    start: usize,
    end: usize,
    insert: &str,
) -> (SyntaxTree, String) {
    let new = format!("{}{insert}{}", &old[..start], &old[end..]);
    let input = InputEdit::covering(&[TextEdit::replace(
        BufferOffset::new(start)..BufferOffset::new(end),
        insert,
    )])
    .unwrap();
    let reparsed = tree.reparse(new.as_str(), input);
    let full = SyntaxTree::parse(new.as_str(), tree.dialect());
    assert!(
        reparsed.green() == full.green(),
        "{}",
        first_difference(&reparsed, &full, &new)
    );
    assert_eq!(reparsed.references(), full.references());
    (reparsed, new)
}

fn blocks(tree: &SyntaxTree) -> Vec<Arc<GreenNode>> {
    tree.green()
        .children()
        .iter()
        .filter_map(|child| child.as_node().cloned())
        .collect()
}

/// Counts the new top-level blocks that are pointer-equal to an old one.
fn reused(before: &SyntaxTree, after: &SyntaxTree) -> usize {
    let old: HashSet<*const GreenNode> = blocks(before).iter().map(Arc::as_ptr).collect();
    blocks(after)
        .iter()
        .filter(|block| old.contains(&Arc::as_ptr(block)))
        .count()
}

fn document(paragraphs: usize) -> String {
    (0..paragraphs)
        .map(|n| format!("Paragraph {n}\n\n"))
        .collect()
}

#[test]
fn untouched_blocks_keep_their_identity() {
    let text = document(20);
    let tree = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
    // Edit inside paragraph 10 (block 20 of 40).
    let offset = text.find("Paragraph 10").unwrap() + 3;
    let (after, _) = edit(&tree, &text, offset, offset + 1, "X");
    let old = blocks(&tree);
    let new = blocks(&after);
    assert_eq!(old.len(), new.len());
    for (index, (a, b)) in old.iter().zip(&new).enumerate() {
        // The edited paragraph is rebuilt with a fresh `Arc<GreenNode>`, while
        // untouched blocks keep their identity and canonical single-newline
        // `BlankLines` runs share an interned `Arc<GreenNode>`.
        let rebuilt = index == 20;
        assert_eq!(Arc::ptr_eq(a, b), !rebuilt, "block {index}");
    }
}

#[test]
fn structural_edits_reuse_the_rest_of_the_document() {
    let second = document(10).replace("Paragraph", "Section");
    let text = format!("{}```\ncode\n```\n\n{second}", document(10));
    let tree = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
    let total = blocks(&tree).len();

    // Removing the closing fence swallows everything after it; the 19 blocks
    // before the blank run survive, and the preceding canonical `BlankLines`
    // run shares its interned `Arc<GreenNode>` (20 pointer-reused blocks).
    let close = text.rfind("```").unwrap();
    let (unclosed, unclosed_text) = edit(&tree, &text, close, close + 4, "");
    assert_eq!(reused(&tree, &unclosed), 20);
    // Putting the fence back gives the original tree again.
    let (restored, restored_text) = edit(&unclosed, &unclosed_text, close, close, "```\n");
    assert_eq!(restored_text, text);
    assert_eq!(restored.green(), tree.green());

    // Edits that change a block's kind stay local. A new list keeps the
    // following blank run open, so resynchronisation waits one block more.
    let local_edits = [
        ("Section 5", "> "),
        ("Paragraph 3", "# "),
        ("\nParagraph 4", "==="),
        ("Section 2", "- "),
        ("Section 6", "    "),
    ];
    for (anchor, insert) in local_edits {
        let offset = text.find(anchor).unwrap();
        let (after, _) = edit(&tree, &text, offset, offset, insert);
        let kept = reused(&tree, &after);
        assert!(
            kept + 5 >= total,
            "{insert:?} before {anchor:?}: {kept} of {total}"
        );
    }
}

#[test]
fn reference_epoch_moves_only_when_definitions_change() {
    let text = "[a]: /a\n\npara\n\n[^n]: note\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let epoch = tree.reference_epoch();

    // Editing a paragraph keeps the very same index.
    let para = text.find("para").unwrap();
    let (same, same_text) = edit(&tree, text, para, para, "more ");
    assert_eq!(same.reference_epoch(), epoch);
    assert!(std::ptr::eq(same.references(), tree.references()));

    // Rewriting a definition without changing it keeps the epoch.
    let (spaced, _) = edit(&same, &same_text, 7, 7, "   ");
    assert_eq!(spaced.reference_epoch(), epoch);
    assert_eq!(spaced.references(), tree.references());

    // Changing a destination, adding a duplicate or numbering a new footnote
    // moves it.
    let (changed, changed_text) = edit(&same, &same_text, 6, 7, "b");
    assert_ne!(changed.reference_epoch(), epoch);
    assert_eq!(changed.references().link("A").unwrap().destination, "/b");
    let end = changed_text.len();
    let (duplicate, duplicate_text) = edit(&changed, &changed_text, end, end, "\n[A]: /c\n");
    assert_ne!(duplicate.reference_epoch(), changed.reference_epoch());
    assert_eq!(duplicate.references().link_definitions("a").len(), 2);
    let end = duplicate_text.len();
    let (footnote, _) = edit(&duplicate, &duplicate_text, end, end, "\n[^m]: x\n");
    assert_ne!(footnote.reference_epoch(), duplicate.reference_epoch());
    assert_eq!(footnote.references().footnote("m").unwrap().number, 2);

    // Turning a definition into a paragraph removes it.
    let (removed, _) = edit(&tree, text, 0, 1, "");
    assert_ne!(removed.reference_epoch(), epoch);
    assert!(removed.references().link("a").is_none());
}

#[test]
fn ten_megabyte_document_reuses_most_blocks() {
    let section = "# Section\n\nSome *text* with [a link][ref] and `code`.\nSecond line.\n\n\
                   - item one\n- item two\n  continued\n\n\
                   > quoted [!x]\n> more\n\n\
                   ```rust\nfn main() {}\n```\n\n\
                   | a | b |\n| - | - |\n| 1 | 2 |\n\n\
                   [ref]: /url\n\n";
    let text = section.repeat(10 * 1024 * 1024 / section.len() + 1);
    assert!(text.len() >= 10 * 1024 * 1024);
    let tree = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
    let total = tree.top_level_count();

    let mut current = (tree, text);
    for fraction in [2, 3, 5, 7, 11] {
        let (tree, text) = &current;
        let base = text.len() / fraction;
        let offset = base + text[base..].find("Second").unwrap();
        let new = format!("{}X{}", &text[..offset], &text[offset..]);
        let input =
            InputEdit::covering(&[TextEdit::insert(BufferOffset::new(offset), "X")]).unwrap();
        let reparsed = tree.reparse(new.as_str(), input);
        let kept = reused(tree, &reparsed);
        assert_eq!(reparsed.top_level_count(), total);
        assert!(kept + 3 >= total, "only {kept} of {total} blocks reused");
        assert_eq!(reparsed.reference_epoch(), tree.reference_epoch());
        current = (reparsed, new);
    }
    let (tree, text) = current;
    assert_eq!(
        tree.green(),
        SyntaxTree::parse(text.as_str(), DialectFlags::pica()).green()
    );
}
