//! Byte-budgeted single-flight LRU cache for async sub-renderers
//! (LaTeX math, Mermaid diagrams, local images, PDF rasters).

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

/// Cache state for one render key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot<V> {
    /// A render is currently in flight.
    Pending,
    /// Render succeeded.
    Ready(V),
    /// Render failed with a human-readable diagnostic.
    Failed(Arc<str>),
}

struct Entry<V> {
    slot: Slot<V>,
    used: u64,
    cost: usize,
}

/// Single-flight LRU cache bounded by entry count and byte cost.
pub struct RenderCache<K, V> {
    entries: HashMap<K, Entry<V>>,
    capacity: usize,
    max_cost: usize,
    clock: u64,
}

impl<K: Hash + Eq + Clone, V: Clone> RenderCache<K, V> {
    /// Creates a cache bounded by `capacity` finished entries.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self::with_cost_limit(capacity, usize::MAX)
    }

    /// Creates a cache bounded by both finished entries and byte cost.
    #[must_use]
    pub fn with_cost_limit(capacity: usize, max_cost: usize) -> Self {
        Self {
            entries: HashMap::new(),
            capacity: capacity.max(1),
            max_cost,
            clock: 0,
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// Looks up `key` and marks it recently used.
    pub fn get(&mut self, key: &K) -> Option<Slot<V>> {
        let used = self.tick();
        let entry = self.entries.get_mut(key)?;
        entry.used = used;
        Some(entry.slot.clone())
    }

    /// Marks `key` pending if absent; returns `false` if already present.
    pub fn begin(&mut self, key: &K) -> bool {
        if self.entries.contains_key(key) {
            return false;
        }
        let used = self.tick();
        self.entries.insert(
            key.clone(),
            Entry {
                slot: Slot::Pending,
                used,
                cost: 0,
            },
        );
        true
    }

    /// Stores a finished slot with zero byte cost.
    pub fn finish(&mut self, key: K, slot: Slot<V>) {
        self.finish_with_cost(key, slot, 0);
    }

    /// Stores a finished slot with `cost` bytes and evicts oldest finished entries past budgets.
    pub fn finish_with_cost(&mut self, key: K, slot: Slot<V>, cost: usize) {
        let used = self.tick();
        self.entries.insert(key, Entry { slot, used, cost });
        let mut total_cost = self
            .entries
            .values()
            .fold(0_usize, |total, entry| total.saturating_add(entry.cost));
        while self.finished() > self.capacity || total_cost > self.max_cost {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| !matches!(entry.slot, Slot::Pending))
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    if let Some(removed) = self.entries.remove(&key) {
                        total_cost = total_cost.saturating_sub(removed.cost);
                    }
                }
                None => break,
            }
        }
    }

    /// Removes a pending entry after cancellation or stale completion.
    pub fn forget_pending(&mut self, key: &K) -> bool {
        if self
            .entries
            .get(key)
            .is_some_and(|entry| matches!(entry.slot, Slot::Pending))
        {
            return self.entries.remove(key).is_some();
        }
        false
    }

    /// Clears all finished and pending entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Total byte cost currently accounted across all cached entries.
    #[must_use]
    pub fn total_cost(&self) -> usize {
        self.entries
            .values()
            .fold(0_usize, |total, entry| total.saturating_add(entry.cost))
    }

    /// Evicts oldest finished entries until [`Self::total_cost`] is at or below
    /// `max_cost`, returning total bytes evicted.
    pub fn trim_to_cost(&mut self, max_cost: usize) -> usize {
        let mut total_cost = self.total_cost();
        let mut evicted = 0_usize;
        while total_cost > max_cost {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| !matches!(entry.slot, Slot::Pending))
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    if let Some(removed) = self.entries.remove(&key) {
                        total_cost = total_cost.saturating_sub(removed.cost);
                        evicted = evicted.saturating_add(removed.cost);
                    }
                }
                None => break,
            }
        }
        evicted
    }

    fn finished(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| !matches!(entry.slot, Slot::Pending))
            .count()
    }

    /// Total cached entries, including pending slots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_budget_evicts_oldest_finished_never_pending() {
        let mut cache = RenderCache::with_cost_limit(8, 100);
        assert!(cache.begin(&1));
        cache.finish_with_cost(2, Slot::Ready(20), 60);
        cache.finish_with_cost(3, Slot::Ready(30), 60);
        assert_eq!(cache.get(&1), Some(Slot::Pending));
        assert_eq!(cache.get(&2), None);
        assert_eq!(cache.get(&3), Some(Slot::Ready(30)));
    }
}
