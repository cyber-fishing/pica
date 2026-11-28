//! A bounded least-recently-used cache of typeset formulas with single-flight
//! bookkeeping: a key that is being rendered holds a [`Slot::Pending`] entry,
//! so it is never requested twice at once.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

/// What the cache knows about one formula.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot<V> {
    /// A render is in flight.
    Pending,
    /// The formula was typeset.
    Ready(V),
    /// The formula cannot be typeset; the message says why.
    Failed(Arc<str>),
}

struct Entry<V> {
    slot: Slot<V>,
    used: u64,
    /// Retained byte cost; zero for the formula-only count-bounded cache.
    cost: usize,
}

/// A bounded LRU cache. Pending entries are never evicted, so a result that
/// arrives always finds its slot. A byte budget can be added for raster images.
pub struct MathCache<K, V> {
    entries: HashMap<K, Entry<V>>,
    capacity: usize,
    max_cost: usize,
    clock: u64,
}

impl<K: Hash + Eq + Clone, V: Clone> MathCache<K, V> {
    /// Creates a cache that keeps at most `capacity` finished entries.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self::with_cost_limit(capacity, usize::MAX)
    }

    /// Creates a cache bounded by both finished entries and their byte cost.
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

    /// The slot of `key`, marking it as used.
    pub fn get(&mut self, key: &K) -> Option<Slot<V>> {
        let used = self.tick();
        let entry = self.entries.get_mut(key)?;
        entry.used = used;
        Some(entry.slot.clone())
    }

    /// Records that `key` is being rendered. Returns `false`, changing
    /// nothing, when the key already has a slot: the caller must not start a
    /// second render.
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

    /// Stores the outcome of the render of `key` and evicts the least
    /// recently used finished entries beyond the capacity.
    pub fn finish(&mut self, key: K, slot: Slot<V>) {
        self.finish_with_cost(key, slot, 0);
    }

    /// Stores an outcome with its retained byte cost, enforcing both budgets.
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

    /// Forgets a render that was cancelled or went stale, so the key can be
    /// requested again. A finished entry is left alone. Returns whether a
    /// pending slot was removed.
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

    fn finished(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| !matches!(entry.slot, Slot::Pending))
            .count()
    }

    /// The number of entries, pending ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when nothing is cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(cache: &mut MathCache<u32, u32>, key: u32) {
        assert!(cache.begin(&key));
        cache.finish(key, Slot::Ready(key * 10));
    }

    #[test]
    fn the_least_recently_used_entry_is_evicted() {
        let mut cache = MathCache::new(2);
        ready(&mut cache, 1);
        ready(&mut cache, 2);
        assert_eq!(cache.get(&1), Some(Slot::Ready(10)), "touch 1");
        ready(&mut cache, 3);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&2), None, "2 was the oldest");
        assert_eq!(cache.get(&1), Some(Slot::Ready(10)));
        assert_eq!(cache.get(&3), Some(Slot::Ready(30)));
    }

    #[test]
    fn a_key_is_started_once_until_it_finishes() {
        let mut cache: MathCache<u32, u32> = MathCache::new(4);
        assert!(cache.begin(&7));
        assert!(!cache.begin(&7), "single flight");
        assert_eq!(cache.get(&7), Some(Slot::Pending));
        cache.finish(7, Slot::Failed(Arc::from("bad")));
        assert!(!cache.begin(&7), "a failure is cached too");
        assert_eq!(cache.get(&7), Some(Slot::Failed(Arc::from("bad"))));
    }

    #[test]
    fn pending_entries_survive_eviction() {
        let mut cache: MathCache<u32, u32> = MathCache::new(1);
        assert!(cache.begin(&1));
        ready(&mut cache, 2);
        ready(&mut cache, 3);
        assert_eq!(cache.get(&1), Some(Slot::Pending));
        assert_eq!(cache.get(&2), None);
        assert_eq!(cache.get(&3), Some(Slot::Ready(30)));
        cache.finish(1, Slot::Ready(10));
        assert_eq!(cache.len(), 1, "the oldest finished entry made room");
    }

    #[test]
    fn a_forgotten_pending_key_can_start_again_but_a_finished_one_stays() {
        let mut cache: MathCache<u32, u32> = MathCache::new(4);
        assert!(cache.begin(&1));
        assert!(cache.forget_pending(&1));
        assert!(cache.begin(&1));
        cache.finish(1, Slot::Ready(10));
        assert!(!cache.forget_pending(&1));
        assert_eq!(cache.get(&1), Some(Slot::Ready(10)));
    }

    #[test]
    fn a_byte_budget_evicts_finished_entries_but_never_pending_ones() {
        let mut cache: MathCache<u32, u32> = MathCache::with_cost_limit(8, 100);
        assert!(cache.begin(&1));
        cache.finish_with_cost(2, Slot::Ready(20), 60);
        cache.finish_with_cost(3, Slot::Ready(30), 60);
        assert_eq!(cache.get(&1), Some(Slot::Pending));
        assert_eq!(cache.get(&2), None, "the oldest finished entry left");
        assert_eq!(cache.get(&3), Some(Slot::Ready(30)));
        cache.finish_with_cost(1, Slot::Ready(10), 70);
        assert_eq!(cache.get(&1), Some(Slot::Ready(10)));
        assert_eq!(cache.get(&3), None);
    }
}
