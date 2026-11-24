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
}

/// A bounded LRU cache. Pending entries are never evicted, so a result that
/// arrives always finds its slot.
pub struct MathCache<K, V> {
    entries: HashMap<K, Entry<V>>,
    capacity: usize,
    clock: u64,
}

impl<K: Hash + Eq + Clone, V: Clone> MathCache<K, V> {
    /// Creates a cache that keeps at most `capacity` finished entries.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            capacity: capacity.max(1),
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
            },
        );
        true
    }

    /// Stores the outcome of the render of `key` and evicts the least
    /// recently used finished entries beyond the capacity.
    pub fn finish(&mut self, key: K, slot: Slot<V>) {
        let used = self.tick();
        self.entries.insert(key, Entry { slot, used });
        while self.finished() > self.capacity {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| !matches!(entry.slot, Slot::Pending))
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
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
}
