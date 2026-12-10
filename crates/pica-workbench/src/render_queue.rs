//! Shared scheduling policy and byte-budgeted LRU cache for async sub-renderers
//! (LaTeX math, Mermaid diagrams, local images, PDF rasters).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt::Display;
use std::hash::Hash;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// Tasks one view may run at once.
pub const MAX_RUNNING_PER_VIEW: usize = 4;
/// Tasks all views of the process may run at once.
pub const MAX_RUNNING_PER_PROCESS: usize = 8;
/// Delay before retrying a full process gate.
pub const RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(20);
/// Maximum waiting requests before oldest entries are cancelled.
pub const MAX_WAITING: usize = 128;

/// Process-wide concurrency gate shared across views.
#[derive(Debug)]
pub struct Gate {
    limit: usize,
    held: AtomicUsize,
}

impl Gate {
    /// Creates a gate admitting up to `limit` permits concurrently.
    #[must_use]
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit: limit.max(1),
            held: AtomicUsize::new(0),
        })
    }

    /// Returns the process-global gate.
    #[must_use]
    pub fn process() -> Arc<Self> {
        static PROCESS: OnceLock<Arc<Gate>> = OnceLock::new();
        Arc::clone(PROCESS.get_or_init(|| Self::new(MAX_RUNNING_PER_PROCESS)))
    }

    fn try_acquire(self: &Arc<Self>) -> Option<Permit> {
        if self.held.fetch_add(1, Ordering::AcqRel) < self.limit {
            return Some(Permit(Arc::clone(self)));
        }
        self.held.fetch_sub(1, Ordering::AcqRel);
        None
    }

    /// Number of permits currently held.
    #[must_use]
    pub fn held(&self) -> usize {
        self.held.load(Ordering::Acquire)
    }
}

/// RAII permit releasing a slot in [`Gate`] on drop.
#[derive(Debug)]
pub struct Permit(Arc<Gate>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.held.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One admitted render job.
#[derive(Debug)]
pub struct Job<K> {
    /// Key to render.
    pub key: K,
    /// Generation epoch when admitted; pass back to [`RenderQueue::finish`].
    pub generation: u64,
    /// Permit held for the lifetime of the background job.
    pub permit: Permit,
}

/// Bounded newest-first render queue with epoch invalidation.
#[derive(Debug)]
pub struct RenderQueue<K> {
    waiting: VecDeque<K>,
    cancelled: Vec<K>,
    running: usize,
    generation: u64,
    epoch: Option<u64>,
    retrying: bool,
    max_running: usize,
    max_waiting: usize,
    gate: Arc<Gate>,
}

impl<K> RenderQueue<K> {
    /// Creates a queue using default limits and the process gate.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(MAX_RUNNING_PER_VIEW, MAX_WAITING, Gate::process())
    }

    /// Creates a queue with explicit limits and gate.
    #[must_use]
    pub fn with_limits(max_running: usize, max_waiting: usize, gate: Arc<Gate>) -> Self {
        Self {
            waiting: VecDeque::new(),
            cancelled: Vec::new(),
            running: 0,
            generation: 0,
            epoch: None,
            retrying: false,
            max_running: max_running.max(1),
            max_waiting: max_waiting.max(1),
            gate,
        }
    }

    /// Enqueues `key` as newest; cancels oldest entries past `max_waiting`.
    pub fn push(&mut self, key: K) {
        self.waiting.push_back(key);
        while self.waiting.len() > self.max_waiting {
            self.cancelled.extend(self.waiting.pop_front());
        }
    }

    /// Updates the epoch, cancelling waiting entries and staling in-flight jobs on change.
    pub fn sync_epoch(&mut self, epoch: u64) {
        if self.epoch.replace(epoch).is_some_and(|old| old != epoch) {
            self.generation += 1;
            self.cancelled.extend(self.waiting.drain(..));
        }
    }

    /// Starts the newest waiting request if per-view and process slots allow.
    pub fn start_next(&mut self) -> Option<Job<K>> {
        self.retrying = false;
        if self.running >= self.max_running || self.waiting.is_empty() {
            return None;
        }
        let permit = self.gate.try_acquire()?;
        let key = self.waiting.pop_back()?;
        self.running += 1;
        Some(Job {
            key,
            generation: self.generation,
            permit,
        })
    }

    /// Whether work is blocked exclusively by the process gate and needs a retry timer.
    pub fn needs_retry(&mut self) -> bool {
        let blocked = !self.waiting.is_empty() && self.running == 0 && !self.retrying;
        self.retrying |= blocked;
        blocked
    }

    /// Reports job completion; returns `false` if its generation is stale.
    pub fn finish(&mut self, generation: u64) -> bool {
        self.running = self.running.saturating_sub(1);
        generation == self.generation
    }

    /// Drains cancelled keys since the last call.
    pub fn take_cancelled(&mut self) -> Vec<K> {
        std::mem::take(&mut self.cancelled)
    }

    /// Isolates this queue onto its own gate (useful in parallel tests).
    pub fn isolate_gate(&mut self) {
        self.gate = Gate::new(MAX_RUNNING_PER_PROCESS);
    }

    /// Drains all waiting keys without starting them.
    pub fn drain_waiting(&mut self) -> Vec<K> {
        self.waiting.drain(..).collect()
    }

    /// Number of waiting keys.
    #[must_use]
    pub fn waiting_len(&self) -> usize {
        self.waiting.len()
    }

    /// Number of currently running jobs.
    #[must_use]
    pub fn running_len(&self) -> usize {
        self.running
    }
}

impl<K> Default for RenderQueue<K> {
    fn default() -> Self {
        Self::new()
    }
}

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

/// Couples single-flight [`RenderCache`] slots to a [`RenderQueue`].
pub struct RenderStore<K, V> {
    cache: RefCell<RenderCache<K, Arc<V>>>,
    queue: RefCell<RenderQueue<K>>,
}

impl<K: Hash + Eq + Clone, V> RenderStore<K, V> {
    /// Creates a store bounded by `capacity` entries and `max_cost` bytes.
    #[must_use]
    pub fn new(capacity: usize, max_cost: usize) -> Self {
        Self {
            cache: RefCell::new(RenderCache::with_cost_limit(capacity, max_cost)),
            queue: RefCell::new(RenderQueue::new()),
        }
    }

    /// Isolates the store's gate for deterministic tests.
    pub fn isolate_gate(&self) {
        self.queue.borrow_mut().isolate_gate();
    }

    /// Looks up `key`, queueing it once if not yet cached.
    pub fn lookup(&self, key: &K) -> Slot<Arc<V>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(slot) = cache.get(key) {
            return slot;
        }
        if cache.begin(key) {
            self.queue.borrow_mut().push(key.clone());
        }
        Slot::Pending
    }

    /// Synchronizes epoch, invalidating stale work on change.
    pub fn sync_epoch(&self, epoch: u64) {
        self.queue.borrow_mut().sync_epoch(epoch);
    }

    /// Takes the next job ready to run.
    pub fn start_next(&self) -> Option<Job<K>> {
        self.queue.borrow_mut().start_next()
    }

    /// Returns whether a retry timer should be scheduled for a full process gate.
    pub fn needs_retry(&self) -> bool {
        self.queue.borrow_mut().needs_retry()
    }

    /// Releases a running slot; forgets pending state when stale.
    pub fn finish_job(&self, key: &K, generation: u64) -> bool {
        let current = self.queue.borrow_mut().finish(generation);
        if !current {
            self.cache.borrow_mut().forget_pending(key);
        }
        current
    }

    /// Releases cancelled cache slots and returns their keys.
    pub fn take_cancelled(&self) -> Vec<K> {
        let cancelled = self.queue.borrow_mut().take_cancelled();
        let mut cache = self.cache.borrow_mut();
        for key in &cancelled {
            cache.forget_pending(key);
        }
        cancelled
    }

    /// Drains waiting keys without starting them.
    pub fn take_requests(&self) -> Vec<K> {
        self.queue.borrow_mut().drain_waiting()
    }

    /// Records the finished outcome of `key` with its retained byte cost.
    pub fn complete(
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

    /// Clears cached results and waiting requests.
    pub fn clear(&self) {
        self.cache.borrow_mut().clear();
        let _ = self.queue.borrow_mut().drain_waiting();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_is_lifo_and_bounds_process_concurrency() {
        let gate = Gate::new(2);
        let mut queue = RenderQueue::with_limits(4, 3, Arc::clone(&gate));
        for key in 1..=5_u32 {
            queue.push(key);
        }
        assert_eq!(queue.take_cancelled(), vec![1, 2]);
        let j1 = queue.start_next().expect("newest");
        let j2 = queue.start_next().expect("second");
        assert_eq!(j1.key, 5);
        assert_eq!(j2.key, 4);
        assert!(queue.start_next().is_none());
        drop(j1);
        assert!(queue.finish(j2.generation));
    }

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
