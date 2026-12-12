
use super::*;

fn fixture() -> String {
    let block = concat!(
        "> ## 中文🙂 [label][ref]\r\n",
        ">\r\n",
        "> | Title | Value |\r\n",
        "> | --- | ---: |\r\n",
        "> | **payload** | `bar` |\r\n\r\n",
    );
    let mut source = block.repeat(140);
    source.push_str("~~~\r\n");
    source.push_str(&"x".repeat(512 * 1024));
    source.push_str("\r\n~~~\r\n\r\n[ref]: example.md\r\n");
    source
}

fn ordinary(source: &str) -> SyntaxTree {
    let dialect = DialectFlags::pica();
    let (blocks, _) = parse_blocks(source, dialect, Resume::default(), None, false);
    SyntaxTree::assemble(blocks, dialect, None, Arc::default())
}

#[test]
fn block_expansion_preserves_structure_references_and_incremental_splices() {
    let mut source = fixture();
    let tree = SyntaxTree::parse(source.as_str(), DialectFlags::pica());
    let eager = ordinary(&source);
    let stored = tree.top_level_green(0).unwrap();
    assert!(stored.expand_block(None, false).is_some());
    assert_eq!(tree.green(), eager.green());
    assert_eq!(tree.references(), eager.references());
    assert_eq!(
        crate::diagnostics(&tree, source.as_str()),
        crate::diagnostics(&eager, source.as_str())
    );
    let layout = |tree: &SyntaxTree| {
        tree.top_level_block(0)
            .unwrap()
            .descendant_tokens()
            .into_iter()
            .map(|token| (token.green(), token.range()))
            .collect::<Vec<_>>()
    };
    assert_eq!(layout(&tree), layout(&eager));
    assert_eq!(tree.first_line_ending(source.as_str()), Some("\r\n"));

    let offset = source.find("payload").unwrap();
    source.insert(offset, '新');
    let edited = tree.reparse(
        source.as_str(),
        InputEdit {
            start: BufferOffset::new(offset),
            old_end: BufferOffset::new(offset),
            new_end: BufferOffset::new(offset + '新'.len_utf8()),
        },
    );
    assert_eq!(edited.green(), ordinary(&source).green());
    assert!(Arc::ptr_eq(
        tree.top_level_green(20).unwrap(),
        edited.top_level_green(20).unwrap()
    ));
}

#[test]
fn spans_follow_incremental_blocks_without_warming_caches() {
    let mut source = fixture();
    let tree = SyntaxTree::parse(&source, DialectFlags::pica());
    let pos = source.find("payload").unwrap();
    source.insert_str(pos, "新增");
    let changed = tree.reparse(
        &source,
        InputEdit {
            start: BufferOffset::new(pos),
            old_end: BufferOffset::new(pos),
            new_end: BufferOffset::new(pos + "新增".len()),
        },
    );
    for tree in [&tree, &changed] {
        let expected: Vec<_> = tree
            .root()
            .child_nodes()
            .map(|n| (n.kind(), n.range()))
            .collect();
        for start in [0, 1, 111, expected.len(), expected.len() + 1] {
            assert_eq!(
                tree.top_level_spans_from(start).collect::<Vec<_>>(),
                &expected[start.min(expected.len())..]
            );
        }
        assert_eq!(tree.expanded_block_cache_bytes(), 0);
    }
}

#[test]
fn streaming_reads_leave_the_expansion_cache_cold_and_visible_reads_are_bounded() {
    let source = fixture();
    let tree = SyntaxTree::parse(source.as_str(), DialectFlags::pica());
    for block in tree.root().child_nodes() {
        drop(block.child_nodes().next());
    }
    assert_eq!(tree.expanded_block_cache_bytes(), 0);

    let first = tree
        .top_level_block(0)
        .unwrap()
        .child_nodes()
        .next()
        .unwrap();
    for index in 1..tree.top_level_count() {
        let block = tree.top_level_block(index).unwrap();
        drop(block.child_nodes().next());
    }
    assert!((1..=2 * 1024 * 1024).contains(&tree.expanded_block_cache_bytes()));
    let revisited = tree
        .top_level_block(0)
        .unwrap()
        .child_nodes()
        .next()
        .unwrap();
    assert_eq!(first, revisited);
}
