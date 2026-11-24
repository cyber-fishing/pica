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
fn reference_epoch_change_invalidates_reuse() {
    let text = Rope::from("[a]\n\nx\n");
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    let first = build(&text, &tree, None);
    let with_definition = Rope::from("[a]\n\nx\n\n[a]: /u\n");
    let edit = InputEdit {
        start: BufferOffset::new(text.len()),
        old_end: BufferOffset::new(text.len()),
        new_end: BufferOffset::new(with_definition.len()),
    };
    let tree2 = tree.reparse(&with_definition, edit);
    let second = build(&with_definition, &tree2, Some(&first));
    assert_eq!(second.shared_block_count(&first), 0);
    assert_eq!(second.fold_count(), 2);
}
