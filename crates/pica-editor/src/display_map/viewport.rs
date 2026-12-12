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
#[path = "viewport_tests.rs"]
mod tests;
