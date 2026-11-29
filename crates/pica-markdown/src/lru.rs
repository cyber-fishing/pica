//! A small exact LRU with both entry and conservative byte-weight limits.

use std::collections::HashMap;
use std::hash::Hash;
use std::mem::size_of;

#[derive(Debug)]
struct Node<K, V> {
    value: V,
    weight: usize,
    previous: Option<K>,
    next: Option<K>,
}

/// Hash lookup plus a doubly linked most-recently-used list. Keys are small
/// internal identifiers, so copying them does not detach an entry's `Arc`.
#[derive(Debug)]
pub(crate) struct ByteLru<K, V> {
    entries: HashMap<K, Node<K, V>>,
    head: Option<K>,
    tail: Option<K>,
    bytes: usize,
    byte_budget: usize,
    entry_budget: usize,
}

impl<K: Copy + Eq + Hash, V> ByteLru<K, V> {
    pub fn new(byte_budget: usize, entry_budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            head: None,
            tail: None,
            bytes: 0,
            byte_budget,
            entry_budget,
        }
    }

    /// Combines out-of-entry allocations with the inline map/list storage.
    /// HashMap capacity slack and allocator bookkeeping remain outside this
    /// deterministic weight model; process RSS is the separate acceptance gate.
    pub fn weight_with_payload(payload: usize) -> usize {
        size_of::<Node<K, V>>()
            .saturating_add(size_of::<K>())
            .saturating_add(payload)
    }

    /// Returns a hit and makes it the most recently used entry.
    pub fn get(&mut self, key: K) -> Option<&V> {
        let node = self.take(key)?;
        self.push_front(key, node);
        self.entries.get(&key).map(|node| &node.value)
    }

    /// Returns a mutable hit and makes it the most recently used entry.
    pub fn get_mut(&mut self, key: K) -> Option<&mut V> {
        let node = self.take(key)?;
        self.push_front(key, node);
        self.entries.get_mut(&key).map(|node| &mut node.value)
    }

    /// Inserts or replaces an entry, then evicts from the least-recent end.
    /// An individually over-budget value is not retained.
    pub fn insert(&mut self, key: K, value: V, weight: usize) {
        self.take(key);
        if weight > self.byte_budget || self.entry_budget == 0 {
            return;
        }
        self.push_front(
            key,
            Node {
                value,
                weight,
                previous: None,
                next: None,
            },
        );
        while self.bytes > self.byte_budget || self.entries.len() > self.entry_budget {
            let Some(oldest) = self.tail else {
                break;
            };
            self.take(oldest);
        }
    }

    /// Removes an entry without changing the recency of any other entry.
    pub fn remove(&mut self, key: K) -> Option<V> {
        self.take(key).map(|node| node.value)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn take(&mut self, key: K) -> Option<Node<K, V>> {
        let node = self.entries.remove(&key)?;
        self.bytes = self.bytes.saturating_sub(node.weight);
        if let Some(previous) = node.previous {
            if let Some(previous) = self.entries.get_mut(&previous) {
                previous.next = node.next;
            }
        } else {
            self.head = node.next;
        }
        if let Some(next) = node.next {
            if let Some(next) = self.entries.get_mut(&next) {
                next.previous = node.previous;
            }
        } else {
            self.tail = node.previous;
        }
        Some(node)
    }

    fn push_front(&mut self, key: K, mut node: Node<K, V>) {
        let old_head = self.head;
        node.previous = None;
        node.next = old_head;
        if let Some(old_head) = old_head {
            if let Some(old_head) = self.entries.get_mut(&old_head) {
                old_head.previous = Some(key);
            }
        } else {
            self.tail = Some(key);
        }
        self.head = Some(key);
        self.bytes = self.bytes.saturating_add(node.weight);
        self.entries.insert(key, node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_invariants(cache: &ByteLru<usize, usize>) {
        assert!(cache.len() <= cache.entry_budget);
        assert!(cache.bytes() <= cache.byte_budget);
        assert_eq!(
            cache.bytes(),
            cache
                .entries
                .values()
                .map(|node| node.weight)
                .sum::<usize>()
        );
        assert_eq!(cache.head.is_none(), cache.tail.is_none());

        let mut forward = Vec::new();
        let mut previous = None;
        let mut at = cache.head;
        while let Some(key) = at {
            let node = &cache.entries[&key];
            assert_eq!(node.previous, previous);
            forward.push(key);
            assert!(forward.len() <= cache.entries.len());
            previous = Some(key);
            at = node.next;
        }
        assert_eq!(previous, cache.tail);
        assert_eq!(forward.len(), cache.entries.len());

        let mut next = None;
        let mut at = cache.tail;
        let mut count = 0;
        while let Some(key) = at {
            let node = &cache.entries[&key];
            assert_eq!(node.next, next);
            assert_eq!(forward[forward.len() - 1 - count], key);
            next = Some(key);
            at = node.previous;
            count += 1;
        }
        assert_eq!(next, cache.head);
    }

    #[test]
    fn a_hit_becomes_most_recent_and_replacement_does_not_duplicate_weight() {
        let mut cache = ByteLru::new(30, 3);
        cache.insert(1, "a", 10);
        cache.insert(2, "b", 10);
        cache.insert(3, "c", 10);
        assert_eq!(cache.get(1), Some(&"a"));
        cache.insert(4, "d", 10);
        assert!(cache.get(2).is_none());
        assert_eq!(cache.get(1), Some(&"a"));
        cache.insert(1, "A", 5);
        assert_eq!(cache.bytes(), 25);
        cache.insert(1, "new A", 5);
        assert_eq!(cache.bytes(), 25);
        assert_eq!(cache.len(), 3);
    }

    #[test]
    fn oversized_values_are_returned_by_the_caller_but_not_cached() {
        let mut cache = ByteLru::new(9, 4);
        cache.insert(1, "large", 10);
        assert!(cache.get(1).is_none());
        assert_eq!(cache.bytes(), 0);
        cache.insert(2, "small", 9);
        assert_eq!(cache.get(2), Some(&"small"));
    }

    #[test]
    fn the_entry_limit_also_bounds_empty_values() {
        let mut cache = ByteLru::new(usize::MAX, 2);
        for key in 0..10 {
            cache.insert(key, (), 0);
        }
        assert_eq!(cache.len(), 2);
        assert!(cache.get(7).is_none());
        assert_eq!(cache.get(9), Some(&()));
    }

    #[test]
    fn mixed_operations_preserve_the_linked_list_and_weight_invariants() {
        let mut cache = ByteLru::new(64, 5);
        for step in 0..2_000_usize {
            let key = (step * 13 + step / 7) % 12;
            match step % 5 {
                0 | 1 => {
                    let _ = cache.get(key);
                }
                2 => {
                    if let Some(value) = cache.get_mut(key) {
                        *value += 1;
                    }
                }
                _ => cache.insert(key, step, (step * 17) % 23),
            }
            assert_invariants(&cache);
        }
    }
}
