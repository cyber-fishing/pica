use pica_buffer::InputEdit;
use pica_markdown::{DialectFlags, SyntaxKind};

use super::*;

#[test]
fn fold_queries_are_consistent_across_block_boundaries() {
    let text = Rope::from("# *标题🙂*\r\n\r\n> - [link][ref]\r\n\r\n[ref]: /target\r\n");
    let syntax = SyntaxTree::parse(&text, DialectFlags::pica());
    for policy in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::RawSource] {
        for reveal in [vec![], vec![BufferOffset::new(3)..BufferOffset::new(13)]] {
            let viewport = ViewportProjection::new(&text, &syntax, policy, &reveal, None);
            let all: Vec<Fold> = viewport
                .folds_in(&(BufferOffset::ZERO..text.end()))
                .collect();
            if policy == ProjectionPolicy::RawSource {
                assert!(all.is_empty());
            } else {
                assert!(!all.is_empty());
            }
            for start in 0..=text.len() {
                let at = BufferOffset::new(start);
                let expected_at = all
                    .iter()
                    .find(|fold| fold.range.start <= at && at < fold.range.end)
                    .cloned();
                assert_eq!(viewport.fold_at(at), expected_at, "fold_at({start})");
                for end in [start, (start + 5).min(text.len()), text.len()] {
                    let range = at..BufferOffset::new(end);
                    let expected_in: Vec<Fold> = all
                        .iter()
                        .filter(|fold| {
                            if range.start == range.end {
                                fold.range.start < range.start && range.start < fold.range.end
                            } else {
                                fold.range.end > range.start && fold.range.start < range.end
                            }
                        })
                        .cloned()
                        .collect();
                    assert_eq!(
                        viewport.folds_in(&range).collect::<Vec<_>>(),
                        expected_in,
                        "{range:?}",
                    );
                }
            }
        }
    }
}

#[test]
fn fold_ranges_stop_at_block_boundaries_and_empty_ranges_strictly_contain() {
    let source = "# 标题🙂\n\nplain 中文🙂\n\nparagraph *tail*\n";
    let text = Rope::from(source);
    let syntax = SyntaxTree::parse(&text, DialectFlags::pica());
    let projection =
        ViewportProjection::new(&text, &syntax, ProjectionPolicy::LiveWysiwyg, &[], None);
    let heading_end = source.find("\n\n").expect("heading break");
    let heading = BufferOffset::ZERO..BufferOffset::new(heading_end);
    let folds: Vec<_> = projection.folds_in(&heading).collect();
    assert!(!folds.is_empty());
    assert!(
        folds
            .iter()
            .all(|fold| fold.range.start < heading.end && fold.range.end > heading.start)
    );

    let mut iter = projection.folds_in(&heading);
    while iter.next().is_some() {}
    assert_eq!(iter.next(), None);
    assert_eq!(iter.next(), None);

    // "# " is two bytes, so offset 1 is strictly inside its fold; offset 0 is
    // only its start and must not match an empty range.
    let inside = BufferOffset::new(1);
    let containing: Vec<_> = projection.folds_in(&(inside..inside)).collect();
    assert!(containing.iter().any(|fold| {
        fold.range.start == BufferOffset::ZERO && fold.range.end == BufferOffset::new(2)
    }));
    let at_start = BufferOffset::ZERO;
    assert_eq!(projection.folds_in(&(at_start..at_start)).count(), 0);
}

/// Offscreen blocks must not have their inline content resolved
/// (`docs/markdown-frontend.zh-CN.md` §5.3). The inline cache of the
/// syntax tree records every resolution, so its entry count is the
/// observable: the lazy projection adds one entry per queried block and
/// none for the rest.
#[test]
fn blocks_outside_the_queried_range_resolve_no_inline_content() {
    const PARAGRAPHS: usize = 200;
    let source: String = (0..PARAGRAPHS)
        .map(|i| format!("段落 {i} **粗体** `代码` [链接](u{i}) 🙂\r\n\r\n"))
        .collect();
    let text = Rope::from(source.as_str());
    let syntax = SyntaxTree::parse(&text, DialectFlags::pica());
    let entries = |syntax: &SyntaxTree| syntax.inline_cache_stats().entries;

    // Parsing the blocks and creating the projection resolve nothing.
    assert_eq!(entries(&syntax), 0);
    let projection =
        ViewportProjection::new(&text, &syntax, ProjectionPolicy::LiveWysiwyg, &[], None);
    assert_eq!(entries(&syntax), 0, "construction must not resolve blocks");

    // One queried block resolves exactly that block's inline content.
    let block = syntax.top_level_range(100).expect("block 100");
    let folds = projection.folds_in(&block).count();
    assert!(folds > 0, "the paragraph has delimiters and a link to fold");
    assert_eq!(entries(&syntax), 1);
    // A second query of the same block is answered from the caches.
    assert_eq!(projection.folds_in(&block).count(), folds);
    assert_eq!(entries(&syntax), 1);

    // A caret-only query inside one block resolves that block alone.
    let caret = syntax.top_level_range(150).expect("block 150").start + 3;
    drop(projection.folds_in(&(caret..caret)).collect::<Vec<_>>());
    assert_eq!(entries(&syntax), 2);

    // A range over several blocks resolves only the blocks in it that
    // have inline content. Blocks 10..=12 are paragraph, blank lines,
    // paragraph, so two of the three.
    let first = syntax.top_level_range(10).expect("block 10");
    let last = syntax.top_level_range(12).expect("block 12");
    let folds = projection.folds_in(&(first.start..last.end)).count();
    assert!(folds > 0);
    let paragraphs_in_range = (10..=12)
        .filter(|&index| syntax.top_level_kind(index) == Some(SyntaxKind::Paragraph))
        .count();
    assert_eq!(paragraphs_in_range, 2, "the fixture's shape");
    assert_eq!(
        entries(&syntax),
        2 + paragraphs_in_range,
        "the other paragraphs are still unresolved"
    );

    // `RawSource` has no folds and never resolves inline content.
    let raw_syntax = SyntaxTree::parse(&text, DialectFlags::pica());
    let raw = ViewportProjection::new(&text, &raw_syntax, ProjectionPolicy::RawSource, &[], None);
    assert_eq!(raw.folds_in(&(BufferOffset::ZERO..text.end())).count(), 0);
    assert_eq!(entries(&raw_syntax), 0);
}

#[test]
fn a_far_jump_resolves_just_its_block_and_cache_stays_bounded() {
    let source = "# Heading\n\n**bold** paragraph\n\n".repeat(MAX_CACHED_BLOCKS * 3);
    let text = Rope::from(source.as_str());
    let syntax = SyntaxTree::parse(&text, DialectFlags::pica());
    let projection =
        ViewportProjection::new(&text, &syntax, ProjectionPolicy::LiveWysiwyg, &[], None);
    assert!(projection.cache.lock().expect("cache").blocks.is_empty());
    let near_end = syntax.top_level_count() - 9;
    let range = syntax.top_level_range(near_end).expect("far block");
    drop(projection.folds_in(&range).collect::<Vec<_>>());
    {
        let cache = projection.cache.lock().expect("cache");
        assert_eq!(cache.blocks.len(), 1);
        assert!(cache.blocks.contains_key(&near_end));
    }
    for index in 0..syntax.top_level_count() {
        let range = syntax.top_level_range(index).expect("block");
        drop(projection.folds_in(&range).collect::<Vec<_>>());
    }
    let cache = projection.cache.lock().expect("cache");
    assert_eq!(cache.blocks.len(), MAX_CACHED_BLOCKS);
    assert!(cache.bytes <= CACHE_BYTES);
    assert!(!cache.blocks.contains_key(&0));
}

#[test]
fn reusing_a_cache_rebases_unchanged_blocks_and_resolves_new_references() {
    let source = "# heading\n\n[x]\n\n***other***\n\n";
    let text = Rope::from(source);
    let syntax = SyntaxTree::parse(&text, DialectFlags::pica());
    let policy = ProjectionPolicy::LiveWysiwyg;
    let previous = ViewportProjection::new(&text, &syntax, policy, &[], None);
    drop(
        previous
            .folds_in(&(BufferOffset::ZERO..text.end()))
            .collect::<Vec<_>>(),
    );
    let unchanged_offset = BufferOffset::new(source.find("***other***").expect("paragraph"));
    let old_index = syntax
        .top_level_index_at(unchanged_offset)
        .expect("old index");
    let original = Arc::clone(&previous.cache.lock().expect("cache").blocks[&old_index].block);

    let prefix = "[x]: /resolved\n\n";
    let updated_source = format!("{prefix}{source}");
    let updated_text = Rope::from(updated_source.as_str());
    let updated_syntax = syntax.reparse(
        &updated_text,
        InputEdit {
            start: BufferOffset::ZERO,
            old_end: BufferOffset::ZERO,
            new_end: BufferOffset::new(prefix.len()),
        },
    );
    let new_index = updated_syntax
        .top_level_index_at(unchanged_offset + prefix.len())
        .expect("translated index");
    let projection =
        ViewportProjection::new(&updated_text, &updated_syntax, policy, &[], Some(&previous));
    assert!(Arc::ptr_eq(
        &original,
        &projection.cache.lock().expect("cache").blocks[&new_index].block
    ));
    let fresh = ViewportProjection::new(&updated_text, &updated_syntax, policy, &[], None);
    let range = BufferOffset::ZERO..updated_text.end();
    assert_eq!(
        projection.folds_in(&range).collect::<Vec<_>>(),
        fresh.folds_in(&range).collect::<Vec<_>>()
    );
}
