//! Integration tests for CST self-verifying block fingerprints (`#path~4char`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferOffset, InputEdit};
use pica_markdown::{
    BlockIndex, BlockRef, BlockRefResolution, DialectFlags, FINGERPRINT_ALPHABET,
    MAX_EXCERPT_CHARS, StaleRefReason, SyntaxKind, SyntaxTree, format_path,
};

const RICH_DOC: &str = "\
---
title: Spec
---

# Overview 你好

Intro paragraph with **bold** and `code`.

> [!NOTE]
> Callout body with 🙂 emoji.

- first item
  - nested item
- second item

```rust
fn main() {}
```

| A | B |
|---|---|
| 1 | 2 |

$$
E = mc^2
$$
";

#[test]
fn rich_document_blocks_have_valid_deterministic_refs_and_match_reparse() {
    let tree = SyntaxTree::parse(RICH_DOC, DialectFlags::pica());
    let index = BlockIndex::build(&tree, RICH_DOC);
    assert!(index.blocks().len() >= 10);

    // Every fingerprint uses only the 32-char unambiguous Base32 alphabet.
    for block in index.blocks() {
        let parsed = BlockRef::parse(&block.block_ref).unwrap();
        assert_eq!(parsed.path, block.path);
        assert_eq!(parsed.fingerprint, block.fingerprint);
        assert_eq!(block.fingerprint.len(), 4);
        assert!(
            block
                .fingerprint
                .as_bytes()
                .iter()
                .all(|byte| FINGERPRINT_ALPHABET.contains(byte)),
            "unexpected char in {}",
            block.block_ref
        );
        assert!(block.excerpt.chars().count() <= MAX_EXCERPT_CHARS);
        // Every indexed block resolves to itself with Exact.
        assert_eq!(index.resolve(&parsed), BlockRefResolution::Exact(block));
    }

    // Verify top-level block kinds include Frontmatter, Heading, Paragraph, Callout, List, FencedCodeBlock, Table, MathBlock.
    let top_kinds: Vec<SyntaxKind> = index.top_level_blocks().map(|b| b.kind).collect();
    assert_eq!(
        top_kinds,
        vec![
            SyntaxKind::Frontmatter,
            SyntaxKind::Heading,
            SyntaxKind::Paragraph,
            SyntaxKind::Callout,
            SyntaxKind::List,
            SyntaxKind::FencedCodeBlock,
            SyntaxKind::Table,
            SyntaxKind::MathBlock,
        ]
    );

    // Incremental reparse produces the exact same BlockIndex as a full parse.
    let mut edited = RICH_DOC.to_owned();
    let pos = edited.find("Intro").unwrap();
    edited.replace_range(pos..pos + 5, "Updated");
    let reparsed = tree.reparse(
        edited.as_str(),
        InputEdit {
            start: BufferOffset::new(pos),
            old_end: BufferOffset::new(pos + 5),
            new_end: BufferOffset::new(pos + 7),
        },
    );
    let fresh = SyntaxTree::parse(edited.as_str(), DialectFlags::pica());
    assert_eq!(
        BlockIndex::build(&reparsed, edited.as_str()),
        BlockIndex::build(&fresh, edited.as_str())
    );
}

#[test]
fn unrelated_edits_preserve_other_block_fingerprints_and_track_moves() {
    let original =
        "# Chapter 1\n\nOpening notes.\n\n## Details\n\nCritical specification paragraph.\n";
    let tree1 = SyntaxTree::parse(original, DialectFlags::pica());
    let idx1 = BlockIndex::build(&tree1, original);

    let details_heading = idx1.by_path(&[3]).unwrap();
    let spec_para = idx1.by_path(&[4]).unwrap();
    assert_eq!(details_heading.kind, SyntaxKind::Heading);
    assert_eq!(spec_para.kind, SyntaxKind::Paragraph);

    // Human polishes the top and inserts a new block before `## Details`.
    let revised = "\
# Chapter 1 (Polished)

Opening notes expanded.

Extra context paragraph.

## Details

Critical specification paragraph.
";
    let tree2 = SyntaxTree::parse(revised, DialectFlags::pica());
    let idx2 = BlockIndex::build(&tree2, revised);

    // Heading at #1 changed content -> Stale(ContentChanged).
    let old_h1 = BlockRef::parse(&idx1.by_path(&[1]).unwrap().block_ref).unwrap();
    match idx2.resolve(&old_h1) {
        BlockRefResolution::Stale(stale) => {
            assert_eq!(stale.reason, StaleRefReason::ContentChanged);
            assert!(stale.current_excerpt.contains("Chapter 1 (Polished)"));
        }
        other => panic!("expected ContentChanged for #1, got {other:?}"),
    }

    // Both `## Details` and `Critical specification paragraph.` shifted down by 1 and auto-track!
    let old_details = BlockRef::parse(&details_heading.block_ref).unwrap();
    match idx2.resolve(&old_details) {
        BlockRefResolution::Moved { block, from_path } => {
            assert_eq!(from_path, vec![3]);
            assert_eq!(block.path, vec![4]);
        }
        other => panic!("expected Moved for Details heading, got {other:?}"),
    }

    let old_spec = BlockRef::parse(&spec_para.block_ref).unwrap();
    match idx2.resolve(&old_spec) {
        BlockRefResolution::Moved { block, from_path } => {
            assert_eq!(from_path, vec![4]);
            assert_eq!(block.path, vec![5]);
        }
        other => panic!("expected Moved for spec paragraph, got {other:?}"),
    }
}

#[test]
fn nested_list_item_tracks_reordering_and_deleted_block_reports_not_found() {
    let original = "- alpha item\n- beta item\n- gamma item\n";
    let tree1 = SyntaxTree::parse(original, DialectFlags::pica());
    let idx1 = BlockIndex::build(&tree1, original);
    let beta_item = idx1
        .blocks()
        .iter()
        .find(|b| b.kind == SyntaxKind::ListItem && b.excerpt.contains("beta"))
        .unwrap();
    assert_eq!(format_path(&beta_item.path), "1.2");

    let reordered = "- gamma item\n- alpha item\n- beta item\n";
    let tree2 = SyntaxTree::parse(reordered, DialectFlags::pica());
    let idx2 = BlockIndex::build(&tree2, reordered);
    let beta_ref = BlockRef::parse(&beta_item.block_ref).unwrap();
    match idx2.resolve(&beta_ref) {
        BlockRefResolution::Moved { block, from_path } => {
            assert_eq!(from_path, vec![1, 2]);
            assert_eq!(block.path, vec![1, 3]);
        }
        other => panic!("expected moved nested list item, got {other:?}"),
    }

    let deleted = "- alpha item\n";
    let tree3 = SyntaxTree::parse(deleted, DialectFlags::pica());
    let idx3 = BlockIndex::build(&tree3, deleted);
    match idx3.resolve(&beta_ref) {
        BlockRefResolution::Stale(stale) => {
            assert_eq!(stale.reason, StaleRefReason::NotFound);
            assert!(stale.current_ref.is_none());
        }
        other => panic!("expected Stale(NotFound), got {other:?}"),
    }
}
