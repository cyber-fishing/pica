//! Couples pending cache slots to the queue for in-memory renders.

use std::cell::RefCell;
use std::fmt::Display;
use std::hash::Hash;
use std::sync::Arc;

use super::cache::RenderCache;
use super::{Job, RenderQueue, Slot};

pub(crate) struct RenderStore<K, V> {
    cache: RefCell<RenderCache<K, Arc<V>>>,
    queue: RefCell<RenderQueue<K>>,
}

impl<K: Hash + Eq + Clone, V> RenderStore<K, V> {
    pub(crate) fn new(capacity: usize, max_cost: usize) -> Self {
        Self {
            cache: RefCell::new(RenderCache::with_cost_limit(capacity, max_cost)),
            queue: RefCell::new(RenderQueue::new()),
        }
    }

    pub(crate) fn isolate_gate(&self) {
        self.queue.borrow_mut().isolate_gate();
    }

    /// Returns the current slot, queueing an unknown key exactly once.
    pub(crate) fn lookup(&self, key: &K) -> Slot<Arc<V>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(slot) = cache.get(key) {
            return slot;
        }
        if cache.begin(key) {
            self.queue.borrow_mut().push(key.clone());
        }
        Slot::Pending
    }

    pub(crate) fn sync_epoch(&self, epoch: u64) {
        self.queue.borrow_mut().sync_epoch(epoch);
    }

    pub(crate) fn start_next(&self) -> Option<Job<K>> {
        self.queue.borrow_mut().start_next()
    }

    pub(crate) fn needs_retry(&self) -> bool {
        self.queue.borrow_mut().needs_retry()
    }

    /// Releases a running request and returns whether its result is current.
    /// A stale key can be requested again on the next layout.
    pub(crate) fn finish_job(&self, key: &K, generation: u64) -> bool {
        let current = self.queue.borrow_mut().finish(generation);
        if !current {
            self.cache.borrow_mut().forget_pending(key);
        }
        current
    }

    /// Releases cancelled cache slots and returns the keys to invalidate.
    pub(crate) fn take_cancelled(&self) -> Vec<K> {
        let cancelled = self.queue.borrow_mut().take_cancelled();
        let mut cache = self.cache.borrow_mut();
        for key in &cancelled {
            cache.forget_pending(key);
        }
        cancelled
    }

    pub(crate) fn take_requests(&self) -> Vec<K> {
        self.queue.borrow_mut().drain_waiting()
    }

    pub(crate) fn complete(
        &self,
        key: K,
        outcome: Result<V, impl Display>,
        cost_of: impl FnOnce(&V) -> usize,
    ) {
        let (slot, cost) = match outcome {
            Ok(value) => {
                let cost = cost_of(&value);
                (Slot::Ready(Arc::new(value)), cost)
            }
            Err(error) => (Slot::Failed(Arc::from(error.to_string())), 0),
        };
        self.cache.borrow_mut().finish_with_cost(key, slot, cost);
    }
}
