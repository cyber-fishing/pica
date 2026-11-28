//! The bounded cache of resolved inline content.
//!
//! Regular entries use a byte-weighted LRU. One additional oversized entry is
//! retained so repeated consumers of the same huge immutable block do not each
//! parse it again; inserting any oversized result replaces the previous one,
//! rather than retaining a generation per edit. Every entry keeps its key `Arc`
//! and confirms pointer identity. Its exact reference snapshot allows reuse
//! across unrelated reference-epoch changes; successful and failed lookups are
//! both part of that snapshot.

use std::sync::{Arc, Mutex, PoisonError};

use super::ReferenceSnapshot;
use crate::green::GreenNode;
use crate::lru::ByteLru;
use crate::refs::ReferenceIndex;

const BYTE_BUDGET: usize = 32 * 1024 * 1024;
const ENTRY_BUDGET: usize = 4096;

#[derive(Debug)]
struct Entry {
    key_node: Arc<GreenNode>,
    resolved: Arc<GreenNode>,
    references: ReferenceSnapshot,
}

#[derive(Debug)]
struct OversizedEntry {
    entry: Entry,
    weight: usize,
}

#[derive(Debug)]
struct State {
    regular: ByteLru<usize, Entry>,
    oversized: Option<OversizedEntry>,
}

/// Currently retained inline-cache storage, using the same conservative weight
/// model as eviction rather than claiming to be allocator RSS. Bytes can exceed
/// the regular budget by the weight of the single oversized slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InlineCacheStats {
    /// Number of retained inline nodes, including the oversized slot.
    pub entries: usize,
    /// Conservative heap-byte weight of those entries.
    pub bytes: usize,
}

/// A bounded, thread-safe cache shared between a tree and its reparses.
#[derive(Debug)]
pub(crate) struct InlineCache {
    state: Mutex<State>,
}

impl Default for InlineCache {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                regular: ByteLru::new(BYTE_BUDGET, ENTRY_BUDGET),
                oversized: None,
            }),
        }
    }
}

impl InlineCache {
    /// Returns a resolution only when identity and every reference value match.
    pub fn get(
        &self,
        node: &Arc<GreenNode>,
        references: &ReferenceIndex,
    ) -> Option<(Arc<GreenNode>, ReferenceSnapshot)> {
        let key = Arc::as_ptr(node) as usize;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = state.regular.get(key) {
            return (Arc::ptr_eq(&entry.key_node, node) && entry.references.matches(references))
                .then(|| (Arc::clone(&entry.resolved), entry.references.clone()));
        }
        let entry = &state.oversized.as_ref()?.entry;
        (Arc::ptr_eq(&entry.key_node, node) && entry.references.matches(references))
            .then(|| (Arc::clone(&entry.resolved), entry.references.clone()))
    }

    /// Stores a result, evicting the least recently used regular entries over
    /// budget. An oversized result occupies the single oversized slot.
    pub fn insert(
        &self,
        node: &Arc<GreenNode>,
        resolved: &Arc<GreenNode>,
        references: ReferenceSnapshot,
    ) {
        let payload = node.retained_bytes(&mut Default::default())
            + resolved.retained_bytes(&mut Default::default())
            + references.retained_bytes();
        let weight = ByteLru::<usize, Entry>::weight_with_payload(payload);
        self.insert_with_weight(node, resolved, references, weight);
    }

    fn insert_with_weight(
        &self,
        node: &Arc<GreenNode>,
        resolved: &Arc<GreenNode>,
        references: ReferenceSnapshot,
        weight: usize,
    ) {
        let key = Arc::as_ptr(node) as usize;
        let entry = Entry {
            key_node: Arc::clone(node),
            resolved: Arc::clone(resolved),
            references,
        };
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if weight > BYTE_BUDGET {
            state.regular.remove(key);
            state.oversized = Some(OversizedEntry { entry, weight });
            return;
        }
        if state
            .oversized
            .as_ref()
            .is_some_and(|current| Arc::as_ptr(&current.entry.key_node) as usize == key)
        {
            state.oversized = None;
        }
        state.regular.insert(key, entry, weight);
    }

    pub fn stats(&self) -> InlineCacheStats {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        InlineCacheStats {
            entries: state.regular.len() + usize::from(state.oversized.is_some()),
            bytes: state.regular.bytes().saturating_add(
                state
                    .oversized
                    .as_ref()
                    .map_or(0, |oversized| oversized.weight),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::green::NodeFlags;
    use crate::syntax_kind::SyntaxKind;

    fn node() -> Arc<GreenNode> {
        GreenNode::new(SyntaxKind::InlineContent, NodeFlags::empty(), Vec::new())
    }

    #[test]
    fn lookups_confirm_identity_and_the_reference_snapshot() {
        let cache = InlineCache::default();
        let references = ReferenceIndex::default();
        let (key, resolved) = (node(), node());
        cache.insert(&key, &resolved, ReferenceSnapshot::default());
        assert!(
            cache
                .get(&key, &references)
                .is_some_and(|(hit, _)| Arc::ptr_eq(&hit, &resolved))
        );
        assert!(cache.get(&node(), &references).is_none());
    }

    #[test]
    fn the_least_recent_entries_are_evicted() {
        let cache = InlineCache::default();
        let keys: Vec<_> = (0..ENTRY_BUDGET + 10).map(|_| node()).collect();
        for key in &keys {
            cache.insert(key, key, ReferenceSnapshot::default());
        }
        let references = ReferenceIndex::default();
        assert!(cache.get(&keys[0], &references).is_none());
        assert!(cache.get(&keys[ENTRY_BUDGET + 9], &references).is_some());
        assert!(cache.stats().bytes <= BYTE_BUDGET);
        assert!(cache.stats().entries <= ENTRY_BUDGET);
    }

    #[test]
    fn one_oversized_result_is_reused_and_replaced_without_retaining_generations() {
        let cache = InlineCache::default();
        let references = ReferenceIndex::default();
        let (first, second) = (node(), node());
        cache.insert_with_weight(
            &first,
            &first,
            ReferenceSnapshot::default(),
            BYTE_BUDGET + 1,
        );
        assert!(cache.get(&first, &references).is_some());
        cache.insert_with_weight(
            &second,
            &second,
            ReferenceSnapshot::default(),
            BYTE_BUDGET + 2,
        );
        assert!(cache.get(&first, &references).is_none());
        assert!(cache.get(&second, &references).is_some());
        assert_eq!(
            cache.stats(),
            InlineCacheStats {
                entries: 1,
                bytes: BYTE_BUDGET + 2,
            }
        );

        let small: Vec<_> = (0..4).map(|_| node()).collect();
        for key in &small {
            cache.insert(key, key, ReferenceSnapshot::default());
        }
        assert!(cache.get(&second, &references).is_some());
        assert_eq!(cache.stats().entries, 5);

        // Moving a key in either direction must not leave duplicate regular
        // and oversized entries for the same identity.
        cache.insert_with_weight(&second, &second, ReferenceSnapshot::default(), 1);
        assert_eq!(cache.stats().entries, 5);
        assert!(cache.stats().bytes <= BYTE_BUDGET);
        cache.insert_with_weight(&first, &first, ReferenceSnapshot::default(), 1);
        cache.insert_with_weight(
            &first,
            &first,
            ReferenceSnapshot::default(),
            BYTE_BUDGET + 3,
        );
        assert!(cache.get(&first, &references).is_some());
        assert_eq!(cache.stats().entries, 6);
    }

    // The test provokes a poisoned lock on purpose.
    #[allow(clippy::panic)]
    #[test]
    fn a_poisoned_lock_is_recovered() {
        let cache = Arc::new(InlineCache::default());
        let poisoner = Arc::clone(&cache);
        let result = std::thread::spawn(move || {
            let _guard = poisoner.state.lock();
            panic!("poison the lock");
        })
        .join();
        assert!(result.is_err());
        let (key, resolved) = (node(), node());
        cache.insert(&key, &resolved, ReferenceSnapshot::default());
        assert!(cache.get(&key, &ReferenceIndex::default()).is_some());
    }
}
