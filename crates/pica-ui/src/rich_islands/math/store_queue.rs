//! Three-tier math priority queue and shared state backing [`MathStore`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use pica_workbench::render_queue::RenderCache;

use crate::rich_islands::async_store::{DeferredQueue, WakerSlot};
use crate::rich_islands::budget::BudgetAccount;

use super::extract::{MathKey, MathPriority};
use super::raster::MathRaster;
use super::*;

pub(super) struct LandedRaster {
    pub(super) key: MathKey,
    pub(super) outcome: Result<Arc<MathRaster>, Arc<str>>,
}

pub(super) struct MathInner {
    pub(super) cache: RenderCache<MathKey, Arc<MathRaster>>,
    pub(super) last_ready: HashMap<String, (u64, Arc<MathRaster>)>,
    /// LIFO newest-first queue for currently visible formulas.
    pub(super) visible_queue: VecDeque<MathKey>,
    /// FIFO queue for predictive near-viewport formulas.
    pub(super) prefetch_queue: VecDeque<MathKey>,
    /// FIFO queue for whole-document background warmup formulas.
    pub(super) warmup_queue: VecDeque<MathKey>,
    /// Highest queued priority of each waiting key (enables O(1) promotion without scanning deques).
    pub(super) queued: HashMap<MathKey, MathPriority>,
    /// Keys currently being rasterized by a worker loop.
    pub(super) in_flight: HashSet<MathKey>,
    /// Keys requested as visible by `view()` that are waiting for a UI commit once ready.
    pub(super) visible_pending: HashSet<MathKey>,
    /// Finished visible formulas awaiting `poll_deferred(true)` promotion.
    pub(super) landed_visible: DeferredQueue<LandedRaster>,
    /// Running worker loops currently draining the queues.
    pub(super) active_workers: usize,
    /// Maximum worker concurrency for this store.
    pub(super) max_workers: usize,
    /// Theme/typography epoch.
    pub(super) epoch: u64,
    /// Monotonic generation bumped on epoch change or `clear()` to discard stale jobs.
    pub(super) generation: u64,
}

impl MathInner {
    pub(super) fn queued_count(&self) -> usize {
        self.queued.len()
    }

    pub(super) fn has_high_priority_work(&self) -> bool {
        !self.visible_queue.is_empty() || !self.prefetch_queue.is_empty()
    }

    pub(super) fn worker_target(&self) -> usize {
        if self.has_high_priority_work() {
            self.max_workers
        } else {
            // Keep one thread of headroom when only low-priority background warmup is active.
            self.max_workers.saturating_sub(1).max(2)
        }
    }

    pub(super) fn enqueue(&mut self, key: MathKey, priority: MathPriority) {
        if let Some(&existing) = self.queued.get(&key) {
            if existing >= priority {
                return;
            }
            // Promote to the higher-priority tier; the lower-tier stub will be skipped on pop.
            self.queued.insert(key.clone(), priority);
            self.push_to_tier(key, priority);
            return;
        }
        if self.in_flight.contains(&key) {
            return;
        }
        self.queued.insert(key.clone(), priority);
        self.push_to_tier(key, priority);
    }

    pub(super) fn push_to_tier(&mut self, key: MathKey, priority: MathPriority) {
        match priority {
            MathPriority::Visible => {
                self.visible_queue.push_back(key);
                while self.visible_queue.len() > MAX_VISIBLE_WAITING {
                    if let Some(evicted) = self.visible_queue.pop_front()
                        && self.queued.get(&evicted) == Some(&MathPriority::Visible)
                    {
                        self.queued.remove(&evicted);
                        self.visible_pending.remove(&evicted);
                        if !self.in_flight.contains(&evicted) {
                            self.cache.forget_pending(&evicted);
                        }
                    }
                }
            }
            MathPriority::Prefetch => {
                self.prefetch_queue.push_back(key);
                while self.prefetch_queue.len() > MAX_PREFETCH_WAITING {
                    if let Some(evicted) = self.prefetch_queue.pop_front()
                        && self.queued.get(&evicted) == Some(&MathPriority::Prefetch)
                    {
                        self.queued.remove(&evicted);
                        if !self.in_flight.contains(&evicted)
                            && !self.visible_pending.contains(&evicted)
                        {
                            self.cache.forget_pending(&evicted);
                        }
                    }
                }
            }
            MathPriority::Warmup => {
                self.warmup_queue.push_back(key);
                while self.warmup_queue.len() > MAX_WARMUP_WAITING {
                    if let Some(evicted) = self.warmup_queue.pop_front()
                        && self.queued.get(&evicted) == Some(&MathPriority::Warmup)
                    {
                        self.queued.remove(&evicted);
                        if !self.in_flight.contains(&evicted)
                            && !self.visible_pending.contains(&evicted)
                        {
                            self.cache.forget_pending(&evicted);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn pop_next(&mut self) -> Option<(MathKey, u64)> {
        while let Some(key) = self.visible_queue.pop_back() {
            if self.queued.get(&key) == Some(&MathPriority::Visible) {
                self.queued.remove(&key);
                self.in_flight.insert(key.clone());
                return Some((key, self.generation));
            }
        }
        while let Some(key) = self.prefetch_queue.pop_front() {
            if self.queued.get(&key) == Some(&MathPriority::Prefetch) {
                self.queued.remove(&key);
                self.in_flight.insert(key.clone());
                return Some((key, self.generation));
            }
        }
        while let Some(key) = self.warmup_queue.pop_front() {
            if self.queued.get(&key) == Some(&MathPriority::Warmup) {
                self.queued.remove(&key);
                self.in_flight.insert(key.clone());
                return Some((key, self.generation));
            }
        }
        None
    }

    pub(super) fn workers_to_spawn(&mut self) -> usize {
        let pending = self.queued_count();
        if pending == 0 {
            return 0;
        }
        let target = self.worker_target().min(self.active_workers + pending);
        let to_spawn = target.saturating_sub(self.active_workers);
        self.active_workers += to_spawn;
        to_spawn
    }

    pub(super) fn cancel_queued_and_stale(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        for key in self.queued.drain().map(|(k, _)| k) {
            self.cache.forget_pending(&key);
        }
        for key in self.in_flight.drain() {
            self.cache.forget_pending(&key);
        }
        for item in self.landed_visible.drain_all() {
            self.cache.forget_pending(&item.key);
        }
        self.visible_queue.clear();
        self.prefetch_queue.clear();
        self.warmup_queue.clear();
        self.visible_pending.clear();
        self.last_ready.clear();
    }
}

pub(super) struct MathShared {
    pub(super) inner: Mutex<MathInner>,
    pub(super) waker: WakerSlot,
    pub(super) budget: BudgetAccount,
    pub(super) ready_epoch: AtomicU64,
}
