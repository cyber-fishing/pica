//! The folds needed for layout and navigation, resolved one block at a time.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use pica_buffer::{BufferOffset, Rope};
use pica_markdown::SyntaxTree;

use super::block::FoldList;
use super::candidates::BlockCache;
use super::reveal::RevealSet;
use super::{Fold, rules};
use crate::ProjectionPolicy;

const MAX_CACHED_BLOCKS: usize = 128;
const CACHE_BYTES: usize = 2 * 1024 * 1024;

/// Buffer-coordinate fold queries shared by block presentation and navigation.
pub trait FoldSource {
    /// The fold starting at or containing `offset`, if any.
    fn fold_at(&self, offset: BufferOffset) -> Option<Fold>;

    /// Folds intersecting `range`. An empty range finds a strictly containing fold.
    fn folds_in<'a>(&'a self, range: &'a Range<BufferOffset>) -> impl Iterator<Item = Fold> + 'a;
}

/// A document snapshot that resolves folds only for blocks queried by a view.
///
/// Scroll, presentation and hit testing all operate in buffer coordinates, so
/// blocks outside the queried range never pay for inline resolution.
#[derive(Clone)]
pub struct ViewportProjection {
    text: Rope,
    syntax: SyntaxTree,
    policy: ProjectionPolicy,
    reveal: RevealSet,
    reveal_id: Arc<()>,
    cache: Arc<Mutex<Cache>>,
}

impl ViewportProjection {
    /// Creates a projection without visiting any document blocks. A compatible
    /// previous snapshot can supply cached folds for unchanged blocks.
    #[must_use]
    pub fn new(
        text: &Rope,
        syntax: &SyntaxTree,
        policy: ProjectionPolicy,
        reveal: &[Range<BufferOffset>],
        previous: Option<&Self>,
    ) -> Self {
        let cache = previous
            .filter(|previous| {
                previous.policy == policy
                    && syntax.green().text_len() as usize == text.len()
                    && previous.syntax.green().text_len() as usize == previous.text.len()
            })
            .and_then(|previous| {
                let change = syntax.changed_blocks_since(previous.syntax.id())?;
                if syntax.id() == previous.syntax.id() {
                    return Some(Arc::clone(&previous.cache));
                }
                let old = previous
                    .cache
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut carried = Cache {
                    clock: old.clock,
                    ..Cache::default()
                };
                for (&index, entry) in &old.blocks {
                    if change.old.contains(&index) {
                        continue;
                    }
                    if previous.syntax.reference_epoch() != syntax.reference_epoch()
                        && !entry
                            .block
                            .references
                            .iter()
                            .all(|reference| reference.matches(syntax.references()))
                    {
                        continue;
                    }
                    let new_index = if index < change.old.start {
                        index
                    } else {
                        index - change.old.end + change.new.end
                    };
                    carried.insert(
                        new_index,
                        CachedBlock {
                            block: Arc::clone(&entry.block),
                            bytes: entry.bytes,
                            revealed: None,
                            used: entry.used,
                        },
                    );
                }
                Some(Arc::new(Mutex::new(carried)))
            })
            .unwrap_or_default();
        let effective_reveal = if policy.is_read_only() { &[] } else { reveal };
        Self {
            text: text.clone(),
            syntax: syntax.clone(),
            policy,
            reveal: RevealSet::new(effective_reveal),
            reveal_id: Arc::new(()),
            cache,
        }
    }

    /// The projection whose folds are being queried.
    #[must_use]
    pub fn policy(&self) -> ProjectionPolicy {
        self.policy
    }

    fn index_at(&self, offset: BufferOffset) -> Option<usize> {
        if !self.policy.is_rendered() || self.syntax.green().text_len() as usize != self.text.len()
        {
            return None;
        }
        self.syntax.top_level_index_at(offset)
    }

    fn folds_of(&self, index: usize, range: &Range<BufferOffset>) -> Option<Arc<FoldList>> {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let mut entry = match cache.take(index) {
            Some(entry) => entry,
            None => {
                let node = self.syntax.top_level_block(index)?;
                let (candidates, references) =
                    rules::block_candidates(&self.text, &self.syntax, &node);
                let block = BlockCache::new(candidates, references);
                CachedBlock {
                    bytes: block.retained_bytes(),
                    block: Arc::new(block),
                    revealed: None,
                    used: 0,
                }
            }
        };
        let folds = if self.reveal.touches(range.start.get(), range.end.get()) {
            let (_, folds) = match &mut entry.revealed {
                Some((id, folds)) if Arc::ptr_eq(id, &self.reveal_id) => (&*id, &*folds),
                slot => {
                    let folds = entry
                        .block
                        .folds_without_revealed(range.start.get(), &self.reveal);
                    let (id, folds) = slot.insert((Arc::clone(&self.reveal_id), Arc::new(folds)));
                    (&*id, &*folds)
                }
            };
            Arc::clone(folds)
        } else {
            Arc::clone(&entry.block.default_folds)
        };
        cache.clock = cache.clock.saturating_add(1);
        entry.used = cache.clock;
        cache.insert(index, entry);
        Some(folds)
    }
}

impl FoldSource for ViewportProjection {
    fn fold_at(&self, offset: BufferOffset) -> Option<Fold> {
        let index = self.index_at(offset)?;
        let range = self.syntax.top_level_range(index)?;
        let folds = self.folds_of(index, &range)?;
        folds
            .fold_at(offset.get() - range.start.get())
            .map(|fold| fold.to_fold(range.start.get()))
    }

    fn folds_in<'a>(&'a self, range: &'a Range<BufferOffset>) -> impl Iterator<Item = Fold> + 'a {
        let blocks = self
            .index_at(range.start)
            .into_iter()
            .flat_map(move |first| {
                (first..self.syntax.top_level_count())
                    .filter_map(|index| {
                        self.syntax
                            .top_level_range(index)
                            .map(|block| (index, block))
                    })
                    .take_while(move |(_, block)| {
                        block.start < range.end
                            || (range.start == range.end && block.start == range.start)
                    })
            });
        blocks.flat_map(move |(index, block)| {
            let folds = self.folds_of(index, &block);
            let base = block.start.get();
            let mut fold_index = folds.as_ref().map_or(0, |folds| {
                folds.first_ending_after(range.start.get().saturating_sub(base))
            });
            std::iter::from_fn(move || {
                let fold = folds.as_ref()?.get(fold_index)?.to_fold(base);
                if fold.range.start >= range.end {
                    return None;
                }
                fold_index += 1;
                Some(fold)
            })
        })
    }
}

struct CachedBlock {
    block: Arc<BlockCache>,
    revealed: Option<(Arc<()>, Arc<FoldList>)>,
    bytes: usize,
    used: u64,
}

impl CachedBlock {
    fn weight(&self) -> usize {
        self.bytes
            + self
                .revealed
                .as_ref()
                .map_or(0, |(_, folds)| folds.retained_bytes())
    }
}

#[derive(Default)]
struct Cache {
    blocks: HashMap<usize, CachedBlock>,
    // One block can exceed the budget. Keep it alive across queries within
    // that block and release it as soon as the view moves on.
    large: Option<(usize, CachedBlock)>,
    bytes: usize,
    clock: u64,
}

impl Cache {
    fn take(&mut self, index: usize) -> Option<CachedBlock> {
        if let Some((large_index, block)) = self.large.take()
            && index == large_index
        {
            return Some(block);
        }
        let block = self.blocks.remove(&index)?;
        self.bytes -= block.weight();
        Some(block)
    }

    fn insert(&mut self, index: usize, block: CachedBlock) {
        let weight = block.weight();
        if weight > CACHE_BYTES {
            self.large = Some((index, block));
            return;
        }
        while self.blocks.len() >= MAX_CACHED_BLOCKS || self.bytes + weight > CACHE_BYTES {
            let Some(oldest) = self
                .blocks
                .iter()
                .min_by_key(|(_, block)| block.used)
                .map(|(&index, _)| index)
            else {
                break;
            };
            if let Some(removed) = self.blocks.remove(&oldest) {
                self.bytes -= removed.weight();
            }
        }
        self.bytes += weight;
        self.blocks.insert(index, block);
    }
}

#[cfg(test)]
mod tests {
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
        let raw =
            ViewportProjection::new(&text, &raw_syntax, ProjectionPolicy::RawSource, &[], None);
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
}
