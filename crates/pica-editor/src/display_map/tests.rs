//! Unit tests for internals the public API cannot observe.

use pica_buffer::{BufferOffset, InputEdit, Rope};
use pica_markdown::{DialectFlags, SyntaxTree};

use super::DisplayMap;
use crate::ProjectionPolicy;

fn document(blocks: usize) -> String {
    (0..blocks)
        .map(|i| format!("# Heading {i}\n\nparagraph *{i}* text\n\n"))
        .collect()
}

fn build(text: &Rope, syntax: &SyntaxTree, previous: Option<&DisplayMap>) -> DisplayMap {
    DisplayMap::build(text, syntax, ProjectionPolicy::LiveWysiwyg, &[], previous)
}

#[test]
fn untouched_blocks_share_their_candidates_after_an_edit() {
    let source = document(50);
    let before_text = Rope::from(source.as_str());
    let before = SyntaxTree::parse(&before_text, DialectFlags::pica());
    let first = build(&before_text, &before, None);

    // Edit inside the paragraph of block 3 (every "block" is a heading, blank
    // lines, a paragraph and blank lines, so the target is by text).
    let needle = "paragraph *3* text";
    let at = source.find(needle).unwrap_or(0) + "paragraph *3".len();
    let mut after_source = source.clone();
    after_source.insert_str(at, "xyz");
    let after_text = Rope::from(after_source.as_str());
    let edit = InputEdit {
        start: BufferOffset::new(at),
        old_end: BufferOffset::new(at),
        new_end: BufferOffset::new(at + 3),
    };
    let after = before.reparse(&after_text, edit);

    let reused = build(&after_text, &after, Some(&first));
    let fresh = build(&after_text, &after, None);
    let blocks = after.top_level_count();
    assert_eq!(fresh.shared_block_count(&first), 0);
    // The reparse rebuilds the edited paragraph and may rebuild a neighbour;
    // every other block must be reused.
    let shared = reused.shared_block_count(&first);
    assert!(
        shared >= blocks - 3 && shared < blocks,
        "{shared} of {blocks}"
    );

    // Behaviour is the same as a fresh build at every offset.
    for offset in 0..=after_source.len() {
        let o = BufferOffset::new(offset);
        for bias in [pica_buffer::Bias::Left, pica_buffer::Bias::Right] {
            assert_eq!(reused.to_display(o, bias), fresh.to_display(o, bias));
        }
    }
    assert_eq!(reused.fold_count(), fresh.fold_count());
}

#[test]
fn reference_changes_invalidate_only_dependent_blocks() {
    let source = "[a]\r\n\r\nplain *中文🙂*\r\n\r\n[direct](https://example.com)\r\n";
    let text = Rope::from(source);
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    let first = build(&text, &tree, None);
    let after_source = format!("{source}\r\n[a]: /u\r\n");
    let with_definition = Rope::from(after_source.as_str());
    let edit = InputEdit {
        start: BufferOffset::new(text.len()),
        old_end: BufferOffset::new(text.len()),
        new_end: BufferOffset::new(with_definition.len()),
    };
    let tree2 = tree.reparse(&with_definition, edit);
    assert_ne!(tree2.reference_epoch(), tree.reference_epoch());
    let second = build(&with_definition, &tree2, Some(&first));
    let fresh = build(&with_definition, &tree2, None);

    // The formerly unresolved reference is rebuilt; the plain paragraph and
    // direct link have no dependency on the new definition and stay shared.
    assert_eq!(second.shared_block_count(&first), 2);
    assert!(second.fold_count() > first.fold_count());
    for offset in 0..=after_source.len() {
        let offset = BufferOffset::new(offset);
        for bias in [pica_buffer::Bias::Left, pica_buffer::Bias::Right] {
            assert_eq!(
                second.to_display(offset, bias),
                fresh.to_display(offset, bias)
            );
        }
    }
    assert_eq!(second.fold_count(), fresh.fold_count());
}

#[test]
fn fold_ranges_stop_at_block_boundaries_and_empty_ranges_strictly_contain() {
    let source = "# 标题🙂\n\nplain 中文🙂\n\nparagraph *tail*\n";
    let text = Rope::from(source);
    let syntax = SyntaxTree::parse(&text, DialectFlags::pica());
    let map = build(&text, &syntax, None);
    let heading_end = source.find("\n\n").expect("heading break");
    let heading = BufferOffset::ZERO..BufferOffset::new(heading_end);
    let folds: Vec<_> = map.folds_in(&heading).collect();
    assert!(!folds.is_empty());
    assert!(
        folds
            .iter()
            .all(|fold| { fold.range.start < heading.end && fold.range.end > heading.start })
    );

    // Once the iterator reaches the range end, later empty blocks must not be
    // scanned and a subsequent next() cannot resume in a following block.
    let mut fused = map.folds_in(&heading);
    while fused.next().is_some() {}
    assert_eq!(fused.next(), None);
    assert_eq!(fused.next(), None);

    // "# " is two bytes, so offset 1 is strictly inside its fold; offset 0 is
    // only its start and must not match an empty range.
    let inside = BufferOffset::new(1);
    let containing: Vec<_> = map.folds_in(&(inside..inside)).collect();
    assert!(containing.iter().any(|fold| {
        fold.range.start == BufferOffset::ZERO && fold.range.end == BufferOffset::new(2)
    }));
    let at_start = BufferOffset::ZERO;
    assert_eq!(map.folds_in(&(at_start..at_start)).count(), 0);
}
