//! The cache of resolved inline content.
//!
//! The key is the identity of the unresolved `InlineContent` green node and
//! the reference epoch it was resolved under. An address alone could be
//! reused after a node is freed, so every entry keeps an `Arc` to its key
//! node (which keeps the address alive) and a lookup confirms it with
//! [`Arc::ptr_eq`].

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use crate::green::GreenNode;

/// The most entries kept. Reaching it evicts the oldest entry (FIFO): a
/// viewport shows a few dozen blocks, so a few thousand entries keep every
/// recently used paragraph while bounding memory.
const CAPACITY: usize = 4096;

#[derive(Debug)]
struct Entry {
    key_node: Arc<GreenNode>,
    resolved: Arc<GreenNode>,
}

#[derive(Debug, Default)]
struct State {
    entries: HashMap<(usize, u64), Entry>,
    order: VecDeque<(usize, u64)>,
}

/// A bounded, thread-safe cache shared between a tree and the trees that
/// [`crate::SyntaxTree::reparse`] derives from it.
#[derive(Debug, Default)]
pub(crate) struct InlineCache {
    state: Mutex<State>,
}

impl InlineCache {
    /// Returns the resolved node cached for `node` under `epoch`.
    pub fn get(&self, node: &Arc<GreenNode>, epoch: u64) -> Option<Arc<GreenNode>> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = state.entries.get(&(Arc::as_ptr(node) as usize, epoch))?;
        Arc::ptr_eq(&entry.key_node, node).then(|| Arc::clone(&entry.resolved))
    }

    /// Stores a result, evicting the oldest entry when full.
    ///
    /// A poisoned lock only means that a thread panicked elsewhere while it
    /// held the guard; the maps are consistent between statements, so both
    /// methods recover the state instead of propagating the panic.
    pub fn insert(&self, node: &Arc<GreenNode>, epoch: u64, resolved: &Arc<GreenNode>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (Arc::as_ptr(node) as usize, epoch);
        let entry = Entry {
            key_node: Arc::clone(node),
            resolved: Arc::clone(resolved),
        };
        if state.entries.insert(key, entry).is_none() {
            state.order.push_back(key);
        }
        while state.entries.len() > CAPACITY {
            let Some(oldest) = state.order.pop_front() else {
                break;
            };
            state.entries.remove(&oldest);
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
    fn lookups_confirm_the_identity_of_the_key() {
        let cache = InlineCache::default();
        let (key, resolved) = (node(), node());
        cache.insert(&key, 7, &resolved);
        assert!(
            cache
                .get(&key, 7)
                .is_some_and(|hit| Arc::ptr_eq(&hit, &resolved))
        );
        assert!(cache.get(&key, 8).is_none());
        assert!(cache.get(&node(), 7).is_none());
    }

    #[test]
    fn the_oldest_entries_are_evicted() {
        let cache = InlineCache::default();
        let keys: Vec<_> = (0..CAPACITY + 10).map(|_| node()).collect();
        for key in &keys {
            cache.insert(key, 0, key);
        }
        assert!(cache.get(&keys[0], 0).is_none());
        assert!(cache.get(&keys[CAPACITY + 9], 0).is_some());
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
        cache.insert(&key, 1, &resolved);
        assert!(cache.get(&key, 1).is_some());
    }
}
