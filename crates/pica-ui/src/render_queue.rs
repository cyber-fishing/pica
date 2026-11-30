//! The scheduling policy shared by every async sub-renderer (Math, Mermaid,
//! local images): bounded concurrency, newest-first service, and
//! cancellation of requests that the viewport has since left behind.
//!
//! It is free of gpui. A store records requests with [`RenderQueue::push`];
//! its view starts work with [`RenderQueue::start_next`] until it returns
//! `None`, and reports each finished task with [`RenderQueue::finish`]. The
//! numbers mirror the PDF page cache (`pdf/cache.rs`): a small in-flight cap
//! and a byte budget enforced by the store's cache when a result lands.
//!
//! What it bounds:
//!
//! * running tasks per view ([`MAX_RUNNING_PER_VIEW`]) and per process
//!   ([`MAX_RUNNING_PER_PROCESS`], shared by every pane through a [`Gate`]);
//! * waiting requests ([`MAX_WAITING`]): the newest request runs first, and
//!   when the queue overflows the oldest are cancelled, because they belong
//!   to a viewport the reader has scrolled away from;
//! * results of an older epoch (a theme change) are reported as stale so the
//!   store can drop them instead of filling the new epoch's cache.
//!
//! A task that already runs cannot be interrupted (it is CPU work on the
//! background executor); its result is discarded if it turned stale.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

pub(crate) mod cache;
mod store;

pub(crate) use cache::Slot;
pub(crate) use store::RenderStore;

/// Tasks one view may run at once.
pub const MAX_RUNNING_PER_VIEW: usize = 4;
/// Tasks all views of the process may run at once.
pub const MAX_RUNNING_PER_PROCESS: usize = 8;
/// How long a view waits before asking a full process gate again.
pub const RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(20);
/// Requests one view keeps waiting before it cancels the oldest.
pub const MAX_WAITING: usize = 128;

/// A counting limit shared by the queues of every view.
#[derive(Debug)]
pub struct Gate {
    limit: usize,
    held: AtomicUsize,
}

impl Gate {
    /// A gate that admits `limit` permits at once.
    #[must_use]
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit: limit.max(1),
            held: AtomicUsize::new(0),
        })
    }

    /// The gate every view of the process shares.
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

    /// The permits currently held.
    #[must_use]
    pub fn held(&self) -> usize {
        self.held.load(Ordering::Acquire)
    }
}

/// One admitted task; dropping it frees the slot, including when the task is
/// dropped without finishing.
#[derive(Debug)]
pub struct Permit(Arc<Gate>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.held.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A request chosen to run now.
#[derive(Debug)]
pub struct Job<K> {
    /// What to render.
    pub key: K,
    /// The epoch the job started in; hand it back to [`RenderQueue::finish`].
    pub generation: u64,
    /// Held by the task until it ends.
    pub permit: Permit,
}

/// The waiting and running requests of one view.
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
    /// A queue with the default limits, sharing the process gate.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(MAX_RUNNING_PER_VIEW, MAX_WAITING, Gate::process())
    }

    /// A queue with explicit limits and gate.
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

    /// Queues `key` as the newest request. When the queue is over its limit
    /// the oldest waiting requests are cancelled; collect them with
    /// [`RenderQueue::take_cancelled`].
    pub fn push(&mut self, key: K) {
        self.waiting.push_back(key);
        while self.waiting.len() > self.max_waiting {
            self.cancelled.extend(self.waiting.pop_front());
        }
    }

    /// Declares the epoch (for example the theme epoch) the requests belong
    /// to. A change cancels every waiting request and marks running tasks
    /// stale.
    pub fn sync_epoch(&mut self, epoch: u64) {
        if self.epoch.replace(epoch).is_some_and(|old| old != epoch) {
            self.generation += 1;
            self.cancelled.extend(self.waiting.drain(..));
        }
    }

    /// Takes the newest waiting request when a slot is free in this queue
    /// and in the process gate.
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

    /// Whether requests wait although nothing of this view runs: the process
    /// gate was full, and no task of this view will end to start them. True
    /// once per block; the caller schedules one retry.
    pub fn needs_retry(&mut self) -> bool {
        let blocked = !self.waiting.is_empty() && self.running == 0 && !self.retrying;
        self.retrying |= blocked;
        blocked
    }

    /// Reports a finished task. Returns `false` when its epoch has passed and
    /// the result must be discarded.
    pub fn finish(&mut self, generation: u64) -> bool {
        self.running = self.running.saturating_sub(1);
        generation == self.generation
    }

    /// The requests cancelled since the last call.
    pub fn take_cancelled(&mut self) -> Vec<K> {
        std::mem::take(&mut self.cancelled)
    }

    /// Test seam: gives this queue a process gate of its own, so tasks of
    /// views that run in parallel in one test binary never delay it.
    pub fn isolate_gate(&mut self) {
        self.gate = Gate::new(MAX_RUNNING_PER_PROCESS);
    }

    /// Takes every waiting request without starting it (test seam).
    pub fn drain_waiting(&mut self) -> Vec<K> {
        self.waiting.drain(..).collect()
    }

    /// Requests waiting for a slot.
    #[must_use]
    pub fn waiting_len(&self) -> usize {
        self.waiting.len()
    }

    /// Tasks started and not yet finished.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(running: usize, waiting: usize) -> RenderQueue<u32> {
        RenderQueue::with_limits(running, waiting, Gate::new(usize::MAX))
    }

    #[test]
    fn running_tasks_never_exceed_the_per_view_limit() {
        let mut queue = queue(2, 100);
        for key in 0..10 {
            queue.push(key);
        }
        let first = queue.start_next().expect("first");
        let second = queue.start_next().expect("second");
        assert!(queue.start_next().is_none(), "the third waits");
        assert_eq!(queue.running_len(), 2);
        assert!(queue.finish(first.generation));
        assert!(queue.start_next().is_some(), "a finished task frees a slot");
        drop(second);
    }

    #[test]
    fn the_newest_request_runs_first() {
        let mut queue = queue(4, 100);
        queue.push(1);
        queue.push(2);
        queue.push(3);
        assert_eq!(queue.start_next().map(|job| job.key), Some(3));
        assert_eq!(queue.start_next().map(|job| job.key), Some(2));
    }

    #[test]
    fn an_overflowing_queue_cancels_the_oldest_requests() {
        let mut queue = queue(1, 3);
        for key in 0..8 {
            queue.push(key);
        }
        assert_eq!(queue.waiting_len(), 3);
        assert_eq!(queue.take_cancelled(), vec![0, 1, 2, 3, 4]);
        assert!(queue.take_cancelled().is_empty());
        assert_eq!(queue.drain_waiting(), vec![5, 6, 7]);
    }

    #[test]
    fn an_epoch_change_cancels_waiting_requests_and_stales_running_ones() {
        let mut queue = queue(4, 100);
        queue.sync_epoch(1);
        queue.push(1);
        queue.push(2);
        let running = queue.start_next().expect("job");
        queue.sync_epoch(1);
        assert_eq!(queue.waiting_len(), 1, "the same epoch cancels nothing");
        queue.sync_epoch(2);
        assert_eq!(queue.waiting_len(), 0);
        assert_eq!(queue.take_cancelled(), vec![1]);
        assert!(!queue.finish(running.generation), "an old epoch is stale");
        assert_eq!(queue.running_len(), 0);
        queue.push(3);
        let fresh = queue.start_next().expect("job");
        assert!(queue.finish(fresh.generation));
    }

    #[test]
    fn a_view_blocked_by_a_full_gate_asks_for_one_retry() {
        let gate = Gate::new(1);
        let mut busy = RenderQueue::with_limits(4, 100, Arc::clone(&gate));
        busy.push(1);
        let held = busy.start_next().expect("takes the only permit");
        let mut blocked = RenderQueue::with_limits(4, 100, Arc::clone(&gate));
        assert!(!blocked.needs_retry(), "nothing waits yet");
        blocked.push(2);
        assert!(blocked.start_next().is_none(), "the gate is full");
        assert!(blocked.needs_retry());
        assert!(!blocked.needs_retry(), "one retry at a time");
        drop(held);
        assert!(blocked.start_next().is_some());
    }

    #[test]
    fn the_process_gate_bounds_tasks_across_views() {
        let gate = Gate::new(3);
        let mut views: Vec<RenderQueue<u32>> = (0..4)
            .map(|_| RenderQueue::with_limits(4, 100, Arc::clone(&gate)))
            .collect();
        let mut jobs = Vec::new();
        for view in &mut views {
            for key in 0..50 {
                view.push(key);
            }
            while let Some(job) = view.start_next() {
                jobs.push(job);
            }
        }
        assert_eq!(jobs.len(), 3);
        assert_eq!(gate.held(), 3);
        jobs.clear();
        assert_eq!(gate.held(), 0, "dropped permits free the gate");
    }

    #[test]
    fn a_flood_of_requests_keeps_every_count_bounded() {
        let gate = Gate::new(MAX_RUNNING_PER_PROCESS);
        let mut queue = RenderQueue::with_limits(MAX_RUNNING_PER_VIEW, MAX_WAITING, gate);
        let mut jobs = Vec::new();
        for key in 0..100_000_u32 {
            queue.push(key);
            while let Some(job) = queue.start_next() {
                jobs.push(job);
            }
            assert!(queue.waiting_len() <= MAX_WAITING);
            assert!(queue.running_len() <= MAX_RUNNING_PER_VIEW);
            assert!(queue.take_cancelled().len() <= 1);
        }
        assert_eq!(jobs.len(), MAX_RUNNING_PER_VIEW);
    }
}
