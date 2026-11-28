//! The block layout cache (docs §8): shaped blocks keyed by the identity of
//! their green node, so an edit re-lays-out only the blocks it replaced.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use pica_markdown::GreenNode;

/// Everything a block's layout depends on besides the text it covers.
///
/// The green node is held by `Arc`, so its address cannot be reused by another
/// node while the entry lives, which makes pointer identity a sound key.
#[derive(Clone, Debug)]
pub struct LayoutKey {
    /// The block's green node; compared by pointer, never by content.
    pub green: Arc<GreenNode>,
    /// The wrap width in logical pixels, as raw bits.
    pub width_bits: u32,
    /// The epoch of the theme the block was laid out under.
    pub theme_epoch: u64,
    /// A digest of the block's fold state (projection and folded ranges).
    pub fold_state: u64,
    /// The reference epoch of the syntax tree: reference-style links resolve
    /// against definitions outside the block.
    pub reference_epoch: u64,
    /// The document path that relative media destinations resolve against.
    pub document_path: Arc<str>,
}

impl PartialEq for LayoutKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.green, &other.green)
            && self.width_bits == other.width_bits
            && self.theme_epoch == other.theme_epoch
            && self.fold_state == other.fold_state
            && self.reference_epoch == other.reference_epoch
            && self.document_path == other.document_path
    }
}

impl Eq for LayoutKey {}

impl Hash for LayoutKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.green).hash(state);
        self.width_bits.hash(state);
        self.theme_epoch.hash(state);
        self.fold_state.hash(state);
        self.reference_epoch.hash(state);
        self.document_path.hash(state);
    }
}

/// Hit and miss counts since the cache was created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lookups that had to lay the block out.
    pub misses: u64,
}

struct Entry<V> {
    value: Arc<V>,
    used_in: u64,
}

/// A cache of laid-out blocks that drops whatever the last frame did not use.
pub struct BlockLayoutCache<V> {
    entries: HashMap<LayoutKey, Entry<V>>,
    frame: u64,
    stats: CacheStats,
}

impl<V> Default for BlockLayoutCache<V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            frame: 0,
            stats: CacheStats::default(),
        }
    }
}

impl<V> BlockLayoutCache<V> {
    /// Creates an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a frame; lookups until [`BlockLayoutCache::end_frame`] count as
    /// used by it.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
    }

    /// Ends the frame and evicts every entry it did not use.
    pub fn end_frame(&mut self) {
        let frame = self.frame;
        self.entries.retain(|_, entry| entry.used_in == frame);
    }

    /// Returns the layout for `key`, computing it with `layout` on a miss.
    pub fn get_or_insert_with(&mut self, key: LayoutKey, layout: impl FnOnce() -> V) -> Arc<V> {
        let frame = self.frame;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.used_in = frame;
            self.stats.hits += 1;
            return Arc::clone(&entry.value);
        }
        self.stats.misses += 1;
        let value = Arc::new(layout());
        self.entries.insert(
            key,
            Entry {
                value: Arc::clone(&value),
                used_in: frame,
            },
        );
        value
    }

    /// Like [`BlockLayoutCache::get_or_insert_with`], but an entry that
    /// `is_current` rejects is laid out again: some inputs of a layout (which
    /// formulas are revealed) are not part of the key.
    pub fn get_or_insert_checked(
        &mut self,
        key: LayoutKey,
        is_current: impl FnOnce(&V) -> bool,
        layout: impl FnOnce() -> V,
    ) -> Arc<V> {
        if self
            .entries
            .get(&key)
            .is_some_and(|entry| !is_current(&entry.value))
        {
            self.entries.remove(&key);
        }
        self.get_or_insert_with(key, layout)
    }

    /// The layout for `key` if there is one `is_current` accepts, counted as
    /// a hit and used by this frame; nothing is laid out or stored.
    pub fn get_checked(
        &mut self,
        key: &LayoutKey,
        is_current: impl FnOnce(&V) -> bool,
    ) -> Option<Arc<V>> {
        let frame = self.frame;
        let entry = self.entries.get_mut(key)?;
        if !is_current(&entry.value) {
            return None;
        }
        entry.used_in = frame;
        self.stats.hits += 1;
        Some(Arc::clone(&entry.value))
    }

    /// Drops the entries whose layout `stale` selects, so only those blocks
    /// are laid out again.
    /// Drops the entries `stale` accepts here and in `inactive` (the other
    /// projection's cache). An async result that completes while the other
    /// projection is on screen must not leave its placeholder there (#56).
    pub fn evict_waiting(
        &mut self,
        inactive: Option<&mut BlockLayoutCache<V>>,
        stale: impl Fn(&V) -> bool,
    ) {
        if let Some(inactive) = inactive {
            inactive.evict_where(&stale);
        }
        self.evict_where(stale);
    }

    fn evict_where(&mut self, stale: impl Fn(&V) -> bool) {
        self.entries.retain(|_, entry| !stale(&entry.value));
    }

    /// Every cached value, for inspection by tests and eviction checks.
    pub fn entries(&self) -> impl Iterator<Item = &V> {
        self.entries.values().map(|entry| entry.value.as_ref())
    }

    /// Drops every entry.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// The number of cached blocks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when nothing is cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The hit and miss counters.
    #[must_use]
    pub fn stats(&self) -> CacheStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_markdown::{DialectFlags, SyntaxTree};

    fn green(source: &str) -> Arc<GreenNode> {
        Arc::clone(SyntaxTree::parse(source, DialectFlags::pica()).green())
    }

    fn key(green: &Arc<GreenNode>) -> LayoutKey {
        LayoutKey {
            green: Arc::clone(green),
            width_bits: 600.0_f32.to_bits(),
            theme_epoch: 1,
            fold_state: 7,
            reference_epoch: 0,
            document_path: Arc::from("doc.md"),
        }
    }

    #[test]
    fn same_node_and_inputs_hit() {
        let node = green("# a\n");
        let mut cache = BlockLayoutCache::new();
        cache.begin_frame();
        let first = cache.get_or_insert_with(key(&node), || 1);
        let second = cache.get_or_insert_with(key(&node), || 2);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(cache.stats(), CacheStats { hits: 1, misses: 1 });
    }

    #[test]
    fn equal_content_but_another_node_misses() {
        let (a, b) = (green("# a\n"), green("# a\n"));
        let mut cache = BlockLayoutCache::new();
        cache.begin_frame();
        cache.get_or_insert_with(key(&a), || 1);
        cache.get_or_insert_with(key(&b), || 2);
        assert_eq!(cache.stats().misses, 2);
    }

    #[test]
    fn every_key_field_participates() {
        let node = green("# a\n");
        let base = key(&node);
        let variants = [
            LayoutKey {
                width_bits: 601.0_f32.to_bits(),
                ..base.clone()
            },
            LayoutKey {
                theme_epoch: 2,
                ..base.clone()
            },
            LayoutKey {
                fold_state: 8,
                ..base.clone()
            },
            LayoutKey {
                reference_epoch: 1,
                ..base.clone()
            },
            LayoutKey {
                document_path: Arc::from("renamed.md"),
                ..base.clone()
            },
        ];
        let mut cache = BlockLayoutCache::new();
        cache.begin_frame();
        cache.get_or_insert_with(base, || 0);
        for variant in variants {
            cache.get_or_insert_with(variant, || 0);
        }
        assert_eq!(cache.stats(), CacheStats { hits: 0, misses: 6 });
        assert_eq!(cache.len(), 6);
    }

    #[test]
    fn entries_unused_in_the_last_frame_are_evicted() {
        let (a, b) = (green("# a\n"), green("# b\n"));
        let mut cache = BlockLayoutCache::new();
        cache.begin_frame();
        cache.get_or_insert_with(key(&a), || 1);
        cache.get_or_insert_with(key(&b), || 2);
        cache.end_frame();
        assert_eq!(cache.len(), 2);

        cache.begin_frame();
        cache.get_or_insert_with(key(&a), || 1);
        cache.end_frame();
        assert_eq!(cache.len(), 1);

        cache.begin_frame();
        cache.get_or_insert_with(key(&b), || 2);
        assert_eq!(cache.stats().misses, 3, "b was evicted and laid out again");
    }

    #[test]
    fn a_rejected_entry_is_laid_out_again_and_stale_ones_are_evicted() {
        let (a, b) = (green("# a\n"), green("# b\n"));
        let mut cache = BlockLayoutCache::new();
        cache.begin_frame();
        cache.get_or_insert_with(key(&a), || 1);
        cache.get_or_insert_with(key(&b), || 2);
        assert_eq!(*cache.get_or_insert_checked(key(&a), |v| *v == 1, || 9), 1);
        assert_eq!(*cache.get_or_insert_checked(key(&a), |_| false, || 9), 9);
        cache.evict_waiting(None, |v| *v == 2);
        assert_eq!(cache.len(), 1);
    }

    /// A completion while the other projection is on screen: the layout that
    /// waited for it goes out of both caches, the unrelated one stays (#56).
    #[test]
    fn a_waiting_entry_is_dropped_from_the_active_and_the_inactive_cache() {
        let (waiting, other) = (
            green(
                "# a
",
            ),
            green(
                "# b
",
            ),
        );
        let mut active = BlockLayoutCache::new();
        let mut inactive = BlockLayoutCache::new();
        active.begin_frame();
        inactive.begin_frame();
        inactive.get_or_insert_with(key(&waiting), || "waiting");
        inactive.get_or_insert_with(key(&other), || "other");
        active.get_or_insert_with(key(&waiting), || "waiting");
        active.get_or_insert_with(key(&other), || "other");

        active.evict_waiting(Some(&mut inactive), |v| *v == "waiting");
        assert_eq!(inactive.len(), 1, "the inactive placeholder went");
        assert_eq!(active.len(), 1);
        assert_eq!(inactive.stats().misses, 2);
        inactive.begin_frame();
        assert_eq!(
            *inactive.get_or_insert_with(key(&other), || "laid out again"),
            "other",
            "an unrelated block still hits the cache"
        );
        assert_eq!(inactive.stats().misses, 2);
        assert_eq!(
            *inactive.get_or_insert_with(key(&waiting), || "laid out again"),
            "laid out again"
        );
    }
}
