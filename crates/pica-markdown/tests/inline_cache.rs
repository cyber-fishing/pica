//! The inline cache: identity- and exact-reference-aware across reparses.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod inline_support;

use std::sync::Arc;

use inline_support::{find_kind, inline_contents};
use pica_buffer::{BufferOffset, TextEdit};
use pica_markdown::{DialectFlags, InputEdit, SyntaxKind, SyntaxTree};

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
    (tree.reparse(new.as_str(), input), new)
}

#[test]
fn resolving_twice_returns_the_same_node() {
    let text = "a *b* [c](/d)\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let content = inline_contents(&tree.root()).remove(0);
    let first = tree.inline(text, &content);
    let second = tree.inline(text, &content);
    assert!(Arc::ptr_eq(first.green(), second.green()));
    assert_eq!(first.range(), content.range());
    assert!(find_kind(&first, SyntaxKind::Emphasis).is_some());
    // A clone of the tree shares the cache.
    let cloned = tree.clone().inline(text, &content);
    assert!(Arc::ptr_eq(first.green(), cloned.green()));
}

#[test]
fn resolution_keeps_the_parent_chain() {
    let text = "para *x*\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let content = inline_contents(&tree.root()).remove(0);
    let resolved = tree.inline(text, &content);
    assert_eq!(
        resolved.parent().map(|p| p.kind()),
        Some(SyntaxKind::Paragraph)
    );
    assert_eq!(resolved.index_in_parent(), content.index_in_parent());
}

#[test]
fn untouched_paragraphs_hit_the_cache_after_an_edit() {
    let text = "first *para*\n\nsecond para\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let first = tree.inline(text, &inline_contents(&tree.root())[0]);

    let (after, new_text) = edit(&tree, text, text.len() - 2, text.len() - 2, "X");
    let content = inline_contents(&after.root())[0].clone();
    assert!(Arc::ptr_eq(
        first.green(),
        tree.inline(text, &inline_contents(&tree.root())[0]).green()
    ));
    let again = after.inline(&new_text, &content);
    assert!(
        Arc::ptr_eq(first.green(), again.green()),
        "the untouched paragraph must not be resolved again"
    );
    // The edited paragraph is resolved afresh and correctly.
    let second = after.inline(&new_text, &inline_contents(&after.root())[1]);
    assert_eq!(second.range().end.get(), new_text.len() - 1);
}

#[test]
fn a_changed_definition_resolves_referencing_paragraphs_again() {
    let text = "see [a]\n\n[a]: /x\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let before = tree.inline(text, &inline_contents(&tree.root())[0]);
    assert!(find_kind(&before, SyntaxKind::Link).is_some());

    // Rename the label: `[a]` no longer resolves.
    let at = text.rfind("[a]").unwrap() + 1;
    let (renamed, new_text) = edit(&tree, text, at, at + 1, "b");
    assert_ne!(renamed.reference_epoch(), tree.reference_epoch());
    let content = inline_contents(&renamed.root())[0].clone();
    let after = renamed.inline(&new_text, &content);
    assert!(!Arc::ptr_eq(before.green(), after.green()));
    assert!(find_kind(&after, SyntaxKind::Link).is_none());

    // And back: the paragraph is a link again.
    let (restored, restored_text) = edit(&renamed, &new_text, at, at + 1, "a");
    let content = inline_contents(&restored.root())[0].clone();
    let link = restored.inline(&restored_text, &content);
    assert!(find_kind(&link, SyntaxKind::Link).is_some());
}

#[test]
fn unrelated_definitions_keep_plain_and_direct_links_cached() {
    let text = "plain *中文🙂*\r\n\r\n[direct](https://example.com)\r\n\r\n[defined]\r\n\r\n[defined]: /one\r\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let contents = inline_contents(&tree.root());
    assert_eq!(contents.len(), 3);
    let plain = tree.inline(text, &contents[0]);
    let direct = tree.inline(text, &contents[1]);
    let defined = tree.inline(text, &contents[2]);

    let at = text.rfind("/one").unwrap();
    let (after, new_text) = edit(&tree, text, at, at + 4, "/two");
    assert_ne!(after.reference_epoch(), tree.reference_epoch());
    let contents = inline_contents(&after.root());
    assert!(Arc::ptr_eq(
        plain.green(),
        after.inline(&new_text, &contents[0]).green()
    ));
    assert!(Arc::ptr_eq(
        direct.green(),
        after.inline(&new_text, &contents[1]).green()
    ));
    let changed = after.inline(&new_text, &contents[2]);
    assert!(!Arc::ptr_eq(defined.green(), changed.green()));
    assert!(find_kind(&changed, SyntaxKind::Link).is_some());
    let full = SyntaxTree::parse(new_text.as_str(), DialectFlags::pica());
    assert_eq!(after.green(), full.green());
}

#[test]
fn adding_a_definition_invalidates_a_previously_failed_lookup() {
    let text = "缺 [missing]🙂\r\n\r\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let before = tree.inline(text, &inline_contents(&tree.root())[0]);
    assert!(find_kind(&before, SyntaxKind::Link).is_none());

    let (after, new_text) = edit(
        &tree,
        text,
        text.len(),
        text.len(),
        "[missing]: /present\r\n",
    );
    assert_ne!(after.reference_epoch(), tree.reference_epoch());
    let resolved = after.inline(&new_text, &inline_contents(&after.root())[0]);
    assert!(!Arc::ptr_eq(before.green(), resolved.green()));
    assert!(find_kind(&resolved, SyntaxKind::Link).is_some());
    let full = SyntaxTree::parse(new_text.as_str(), DialectFlags::pica());
    assert_eq!(after.green(), full.green());
}

#[test]
fn footnote_definition_order_is_part_of_the_snapshot() {
    let text = "[^n] 中文🙂\r\n\r\n[^z]: Z\r\n\r\n[^n]: N\r\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    assert_eq!(tree.references().footnote("n").unwrap().number, 2);
    let before = tree.inline(text, &inline_contents(&tree.root())[0]);
    let at = text.find("[^z]:").unwrap();
    let (after, new_text) = edit(&tree, text, at, at, "[^a]: A\r\n\r\n");
    assert_eq!(after.references().footnote("n").unwrap().number, 3);
    let resolved = after.inline(&new_text, &inline_contents(&after.root())[0]);
    assert!(!Arc::ptr_eq(before.green(), resolved.green()));
    assert!(find_kind(&resolved, SyntaxKind::FootnoteRef).is_some());
    let full = SyntaxTree::parse(new_text.as_str(), DialectFlags::pica());
    assert_eq!(after.green(), full.green());
}

#[test]
fn an_edit_that_keeps_the_references_keeps_the_cache() {
    let text = "see [a]\n\n[a]: /x\n\ntail\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let before = tree.inline(text, &inline_contents(&tree.root())[0]);
    let (after, new_text) = edit(&tree, text, text.len() - 2, text.len() - 2, "Z");
    assert_eq!(after.reference_epoch(), tree.reference_epoch());
    let again = after.inline(&new_text, &inline_contents(&after.root())[0]);
    assert!(Arc::ptr_eq(before.green(), again.green()));
}

#[test]
fn the_cache_stays_bounded_and_correct_under_many_paragraphs() {
    let text: String = (0..6000).map(|i| format!("p *{i}*\n\n")).collect();
    let tree = SyntaxTree::parse(text.as_str(), DialectFlags::pica());
    let contents = inline_contents(&tree.root());
    assert_eq!(contents.len(), 6000);
    for content in &contents {
        let resolved = tree.inline(text.as_str(), content);
        assert_eq!(resolved.range(), content.range());
        assert!(find_kind(&resolved, SyntaxKind::Emphasis).is_some());
    }
    // The first entries were evicted; resolving them again still works.
    let stats = tree.inline_cache_stats();
    assert!(stats.entries <= 4096, "{stats:?}");
    assert!(stats.bytes <= 32 * 1024 * 1024, "{stats:?}");
    let first = tree.inline(text.as_str(), &contents[0]);
    assert!(find_kind(&first, SyntaxKind::Emphasis).is_some());
}

#[test]
fn trees_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SyntaxTree>();
    let text = "x *y*\n";
    let tree = Arc::new(SyntaxTree::parse(text, DialectFlags::pica()));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let tree = Arc::clone(&tree);
            std::thread::spawn(move || {
                let content = inline_contents(&tree.root()).remove(0);
                tree.inline(text, &content).range()
            })
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap().end.get(), 5);
    }
}

#[test]
fn sibling_reparses_do_not_share_cached_results() {
    let text = "[foo]\n\nx\n";
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let _ = tree.inline(text, &inline_contents(&tree.root())[0]);
    let at = text.len() - 2;
    let (defined, defined_text) = edit(&tree, text, at, at + 1, "[foo]: /a");
    let (other, other_text) = edit(&tree, text, at, at + 1, "[bar]: /b");
    assert_ne!(defined.reference_epoch(), other.reference_epoch());
    let first = defined.inline(&defined_text, &inline_contents(&defined.root())[0]);
    assert!(find_kind(&first, SyntaxKind::Link).is_some());
    let second = other.inline(&other_text, &inline_contents(&other.root())[0]);
    assert!(find_kind(&second, SyntaxKind::Link).is_none());
    // An unrelated tree parsed from scratch has an epoch of its own, too.
    let fresh = SyntaxTree::parse(other_text.as_str(), DialectFlags::pica());
    assert_ne!(fresh.reference_epoch(), other.reference_epoch());
}
