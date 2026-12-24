//! Asynchronous bounded [`MathStore`] with background workers and coalesced commits.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use pica_buffer::Rope;
use pica_markdown::SyntaxTree;
use pica_workbench::render_queue::{RenderCache, Slot};
use rune::{Color, Waker, task};

use crate::rich_islands::async_store::{DeferredQueue, WakerSlot, lock, shrink_capacity_target};
use crate::rich_islands::budget::{CacheKind, RichIslandMemoryBudget};
use crate::theme::WorkbenchTheme;

use super::extract::*;
use super::raster::*;
use super::store_queue::*;
use super::*;

/// Asynchronous, bounded, theme-epoch-aware cache of RaTeX formulas rasterized
/// directly via `tiny-skia` into [`rune::Pixels`].
///
/// Cheap to clone; all clones share one 3-tier priority pool, one byte-budgeted
/// LRU cache, and one lazy `Option<Waker>` installed once `AppSpec::setup` runs.
#[derive(Clone)]
pub(crate) struct MathStore {
    shared: Arc<MathShared>,
}

impl Default for MathStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MathStore {
    /// Creates an empty math store with its own standalone memory budget.
    #[must_use]
    pub(crate) fn new() -> Self {
        let budget = RichIslandMemoryBudget::default();
        Self::with_budget(&budget)
    }

    /// Creates an empty math store registered against the shared `budget`.
    #[must_use]
    pub(crate) fn with_budget(budget: &RichIslandMemoryBudget) -> Self {
        let max_workers = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(4, 8));
        Self {
            shared: Arc::new(MathShared {
                inner: Mutex::new(MathInner {
                    cache: RenderCache::with_cost_limit(CACHE_CAPACITY, MAX_CACHE_BYTES),
                    last_ready: HashMap::new(),
                    visible_queue: VecDeque::new(),
                    prefetch_queue: VecDeque::new(),
                    warmup_queue: VecDeque::new(),
                    queued: HashMap::new(),
                    in_flight: HashSet::new(),
                    visible_pending: HashSet::new(),
                    landed_visible: DeferredQueue::new(),
                    active_workers: 0,
                    max_workers,
                    epoch: 0,
                    generation: 1,
                }),
                waker: WakerSlot::new(),
                budget: budget.register(CacheKind::Math),
                ready_epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Returns total decoded RGBA bytes currently retained in the math raster cache.
    #[must_use]
    pub(crate) fn resident_bytes(&self) -> usize {
        lock(&self.shared.inner).cache.total_cost()
    }

    /// Evicts oldest cached math rasters until resident bytes are at or below `max_bytes`.
    pub(crate) fn trim_to_bytes(&self, max_bytes: usize) -> usize {
        let (evicted, _remaining) = {
            let mut inner = lock(&self.shared.inner);
            let evicted = inner.cache.trim_to_cost(max_bytes);
            let remaining = inner.cache.total_cost();
            self.shared.budget.set_bytes(remaining);
            (evicted, remaining)
        };
        if evicted > 0 {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        evicted
    }

    /// Monotonic counter incremented whenever any visible formula commits or resets.
    #[must_use]
    pub(crate) fn ready_epoch(&self) -> u64 {
        self.shared.ready_epoch.load(Ordering::Acquire)
    }

    /// Current generation counter (bumped on epoch change or `clear`).
    #[must_use]
    pub(crate) fn generation(&self) -> u64 {
        lock(&self.shared.inner).generation
    }

    /// Installs or replaces the Rune waker provided by `AppSpec::setup`.
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.shared.waker.install(waker);
    }

    /// Releases excess queue and scratch-table capacity during Rune window rest
    /// without dropping rendered formula entries.
    pub(crate) fn trim_idle_capacity(&self) {
        let mut inner = lock(&self.shared.inner);
        if let Some(t) = shrink_capacity_target(
            inner.visible_queue.len(),
            inner.visible_queue.capacity(),
            16,
        ) {
            inner.visible_queue.shrink_to(t);
        }
        if let Some(t) = shrink_capacity_target(
            inner.prefetch_queue.len(),
            inner.prefetch_queue.capacity(),
            16,
        ) {
            inner.prefetch_queue.shrink_to(t);
        }
        if let Some(t) =
            shrink_capacity_target(inner.warmup_queue.len(), inner.warmup_queue.capacity(), 16)
        {
            inner.warmup_queue.shrink_to(t);
        }
        if let Some(t) = shrink_capacity_target(inner.queued.len(), inner.queued.capacity(), 16) {
            inner.queued.shrink_to(t);
        }
        if let Some(t) =
            shrink_capacity_target(inner.in_flight.len(), inner.in_flight.capacity(), 16)
        {
            inner.in_flight.shrink_to(t);
        }
        if let Some(t) = shrink_capacity_target(
            inner.visible_pending.len(),
            inner.visible_pending.capacity(),
            16,
        ) {
            inner.visible_pending.shrink_to(t);
        }
        inner.landed_visible.trim_idle_capacity(16);
    }

    /// Synchronizes the theme/typography epoch, abandoning stale waiting and in-flight work.
    pub(crate) fn sync_epoch(&self, epoch: u64) {
        let mut inner = lock(&self.shared.inner);
        if inner.epoch == epoch {
            return;
        }
        inner.epoch = epoch;
        inner.cancel_queued_and_stale();
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Looks up `key` for a currently visible formula, scheduling or promoting
    /// direct off-thread rasterization at [`MathPriority::Visible`] on a cache miss.
    #[must_use]
    pub(crate) fn lookup(&self, key: &MathKey) -> Slot<Arc<MathRaster>> {
        let to_spawn = {
            let mut inner = lock(&self.shared.inner);
            if let Some(slot) = inner.cache.get(key) {
                match slot {
                    Slot::Ready(_) | Slot::Failed(_) => return slot,
                    Slot::Pending => {
                        // A formula already warming/prefetching just scrolled on screen:
                        // register it as visible-pending and promote it ahead of background work.
                        inner.visible_pending.insert(key.clone());
                        if inner.queued.contains_key(key) {
                            inner.enqueue(key.clone(), MathPriority::Visible);
                        }
                        inner.workers_to_spawn()
                    }
                }
            } else {
                inner.cache.begin(key);
                inner.visible_pending.insert(key.clone());
                inner.enqueue(key.clone(), MathPriority::Visible);
                inner.workers_to_spawn()
            }
        };
        self.spawn_workers(to_spawn);
        Slot::Pending
    }

    /// Stale-while-revalidate lookup keyed by a stable block `slot_key`: while
    /// a newly edited/rescaled formula rasterizes in the background, preserves
    /// the slot's last ready raster from the same theme epoch instead of flashing
    /// a gray pending placeholder.
    #[must_use]
    pub(crate) fn lookup_for_slot(&self, slot_key: &str, key: &MathKey) -> Slot<Arc<MathRaster>> {
        let slot = self.lookup(key);
        let mut inner = lock(&self.shared.inner);
        let epoch = inner.epoch;
        match &slot {
            Slot::Ready(raster) => {
                if inner.last_ready.len() >= CACHE_CAPACITY
                    && !inner.last_ready.contains_key(slot_key)
                {
                    inner.last_ready.clear();
                }
                inner
                    .last_ready
                    .insert(slot_key.to_owned(), (epoch, Arc::clone(raster)));
                slot
            }
            Slot::Pending => inner
                .last_ready
                .get(slot_key)
                .filter(|(e, _)| *e == epoch)
                .map_or(Slot::Pending, |(_, r)| Slot::Ready(Arc::clone(r))),
            Slot::Failed(_) => slot,
        }
    }

    /// Synchronous `<1ms` fast-path lookup used exclusively for the single formula
    /// actively being edited under the caret so its micro-popover updates on the very
    /// same frame with zero worker-wakeup lag.
    #[must_use]
    pub(crate) fn lookup_immediate(&self, key: &MathKey) -> Slot<Arc<MathRaster>> {
        /// Maximum LaTeX byte length eligible for synchronous active-caret rasterization.
        const IMMEDIATE_MAX_BYTES: usize = 2048;

        {
            let mut inner = lock(&self.shared.inner);
            if let Some(slot @ (Slot::Ready(_) | Slot::Failed(_))) = inner.cache.get(key) {
                return slot;
            }
        }
        if key.source.len() > IMMEDIATE_MAX_BYTES {
            return self.lookup(key);
        }
        crate::perf_monitor::whitebox::inc_sync_math_rasterize();
        let outcome = rasterize_math_direct(
            &key.source,
            key.display,
            key.font_size(),
            key.color,
            key.scale(),
        )
        .map(Arc::new)
        .map_err(|err| Arc::<str>::from(err.to_string()));

        let slot = {
            let mut inner = lock(&self.shared.inner);
            inner.visible_pending.remove(key);
            inner.queued.remove(key);
            let _ = inner.cache.begin(key);
            let (slot, inserted_cost) = match outcome {
                Ok(raster) => {
                    let cost = raster.cost;
                    let ready = Slot::Ready(raster);
                    inner
                        .cache
                        .finish_with_cost(key.clone(), ready.clone(), cost);
                    (ready, cost)
                }
                Err(msg) => {
                    let failed = Slot::Failed(msg);
                    inner.cache.finish_with_cost(key.clone(), failed.clone(), 0);
                    (failed, 0)
                }
            };
            // Respect the shared process memory budget by trimming older cached math
            // entries, while keeping the just-rasterized active-caret formula resident
            // (so cross-island enforcement can fairly evict stale entries from other caches).
            let effective_limit = self
                .shared
                .budget
                .effective_limit(MAX_CACHE_BYTES)
                .max(inserted_cost.min(MAX_CACHE_BYTES));
            inner.cache.trim_to_cost(effective_limit);
            let total_bytes = inner.cache.total_cost();
            self.shared.budget.set_bytes(total_bytes);
            slot
        };
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        slot
    }

    /// Enqueues off-screen formulas at `priority` (`Prefetch` or `Warmup`).
    /// Completions populate the cache silently without waking the UI thread.
    pub(crate) fn prefetch_batch(&self, keys: Vec<MathKey>, priority: MathPriority) {
        if keys.is_empty() {
            return;
        }
        let to_spawn = {
            let mut inner = lock(&self.shared.inner);
            for key in keys {
                if let Some(slot) = inner.cache.get(&key) {
                    if matches!(slot, Slot::Pending) && inner.queued.contains_key(&key) {
                        inner.enqueue(key, priority);
                    }
                    continue;
                }
                if inner.cache.begin(&key) {
                    if priority == MathPriority::Visible {
                        inner.visible_pending.insert(key.clone());
                    }
                    inner.enqueue(key, priority);
                }
            }
            inner.workers_to_spawn()
        };
        self.spawn_workers(to_spawn);
    }

    /// Spawns a lightweight background CST scan over `block_range` of an immutable
    /// CoW `(rope, tree)` and feeds discovered formulas into [`Self::prefetch_batch`].
    /// Set `reverse` when scrolling upward so blocks closest to the viewport edge
    /// enter the FIFO prefetch queue first. Performs zero work on the UI thread.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn schedule_cst_prefetch(
        &self,
        rope: Rope,
        tree: SyntaxTree,
        block_range: Range<usize>,
        theme: WorkbenchTheme,
        sheet: crate::layout_engine::DocumentStyleSheet,
        scale: f32,
        priority: MathPriority,
        max_keys: usize,
        reverse: bool,
    ) {
        let store = self.clone();
        let expected_gen = self.generation();
        if task::spawn("pica-math-scan", move || {
            if store.generation() != expected_gen {
                return;
            }
            let mut keys = extract_math_keys_with_sheet(
                &rope,
                &tree,
                block_range,
                theme,
                &sheet,
                scale,
                max_keys,
            );
            if reverse {
                keys.reverse();
            }
            if keys.is_empty() || store.generation() != expected_gen {
                return;
            }
            store.prefetch_batch(keys, priority);
        })
        .is_err()
        {
            // Worker pool unavailable: skip speculative prefetch; visible formulas render on demand.
        }
    }

    /// Returns `true` when `source` is already rasterized as a ready inline
    /// math widget at `(font_size, color, scale)`, without enqueueing background work.
    #[must_use]
    pub(crate) fn is_inline_sized_ready(
        &self,
        source: &str,
        display: bool,
        font_size: f32,
        color: Color,
        scale: f32,
    ) -> bool {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return false;
        }
        let key = MathKey::new(trimmed, display, font_size, color, scale);
        let mut inner = lock(&self.shared.inner);
        matches!(inner.cache.get(&key), Some(Slot::Ready(_)))
    }

    /// Promotes completed visible formulas into the cache and returns `true`
    /// when any visible slot changed.
    pub(crate) fn poll(&self) -> bool {
        self.poll_deferred(true)
    }

    /// Like [`Self::poll`], but when `allow_commit` is `false` (during an active scroll),
    /// holds finished visible promotions until scrolling settles while background workers
    /// continue rasterizing both visible and off-screen formulas at full speed.
    pub(crate) fn poll_deferred(&self, allow_commit: bool) -> bool {
        if !allow_commit {
            return false;
        }
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let landed = inner.landed_visible.drain_if_allowed(true);
            if landed.is_empty() {
                false
            } else {
                for item in landed {
                    inner.visible_pending.remove(&item.key);
                    match item.outcome {
                        Ok(raster) => {
                            let cost = raster.cost;
                            inner
                                .cache
                                .finish_with_cost(item.key, Slot::Ready(raster), cost);
                        }
                        Err(msg) => {
                            inner.cache.finish_with_cost(item.key, Slot::Failed(msg), 0);
                        }
                    }
                }
                let effective_limit = self.shared.budget.effective_limit(MAX_CACHE_BYTES);
                inner.cache.trim_to_cost(effective_limit);
                let total_bytes = inner.cache.total_cost();
                self.shared.budget.set_bytes(total_bytes);
                true
            }
        };
        if changed {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Returns `true` when finished visible rasters or failures are waiting to commit.
    #[must_use]
    pub(crate) fn has_deferred_ready(&self) -> bool {
        !lock(&self.shared.inner).landed_visible.is_empty()
    }

    /// Returns `true` when any visible formula is still in flight, queued, or waiting to commit.
    /// Pure off-screen `Prefetch`/`Warmup` work returns `false` so silent pre-warming never
    /// triggers unnecessary UI wake timers.
    #[must_use]
    pub(crate) fn has_visible_work(&self) -> bool {
        let inner = lock(&self.shared.inner);
        !inner.visible_pending.is_empty() || !inner.landed_visible.is_empty()
    }

    /// Clears all cached formulas, waiting requests, and in-flight rasters.
    pub(crate) fn clear(&self) {
        {
            let mut inner = lock(&self.shared.inner);
            inner.epoch = inner.epoch.wrapping_add(1);
            inner.cancel_queued_and_stale();
            inner.cache.clear();
            self.shared.budget.set_bytes(0);
        }
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns `true` when no queued, in-flight, or unpromoted math work remains.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        let inner = lock(&self.shared.inner);
        inner.queued.is_empty() && inner.in_flight.is_empty() && inner.landed_visible.is_empty()
    }

    fn spawn_workers(&self, count: usize) {
        for _ in 0..count {
            let store = self.clone();
            if task::spawn("pica-math-worker", move || store.worker_loop()).is_err() {
                let mut inner = lock(&self.shared.inner);
                inner.active_workers = inner.active_workers.saturating_sub(1);
            }
        }
    }

    fn worker_loop(&self) {
        struct WorkerGuard<'a> {
            store: &'a MathStore,
            active: bool,
        }
        impl Drop for WorkerGuard<'_> {
            fn drop(&mut self) {
                if !self.active {
                    return;
                }
                let to_spawn = {
                    let mut inner = lock(&self.store.shared.inner);
                    inner.active_workers = inner.active_workers.saturating_sub(1);
                    inner.workers_to_spawn()
                };
                self.store.spawn_workers(to_spawn);
            }
        }

        let mut guard = WorkerGuard {
            store: self,
            active: true,
        };

        loop {
            let job = {
                let mut inner = lock(&self.shared.inner);
                if let Some(job) = inner.pop_next() {
                    job
                } else {
                    inner.active_workers = inner.active_workers.saturating_sub(1);
                    guard.active = false;
                    return;
                }
            };
            let (key, generation) = job;
            let outcome = rasterize_math_direct(
                &key.source,
                key.display,
                key.font_size(),
                key.color,
                key.scale(),
            )
            .map(Arc::new)
            .map_err(|err| Arc::<str>::from(err.to_string()));
            self.complete_job(key, generation, outcome);
        }
    }

    fn complete_job(
        &self,
        key: MathKey,
        generation: u64,
        outcome: Result<Arc<MathRaster>, Arc<str>>,
    ) {
        let should_wake = {
            let mut inner = lock(&self.shared.inner);
            if generation != inner.generation {
                // Epoch changed or store cleared while this worker was running.
                return;
            }
            inner.in_flight.remove(&key);
            if inner.visible_pending.contains(&key) {
                inner.landed_visible.push(LandedRaster { key, outcome })
            } else {
                // Off-screen Prefetch/Warmup: silently insert directly into the LRU cache
                // with zero UI wake and zero view commit.
                match outcome {
                    Ok(raster) => {
                        let cost = raster.cost;
                        inner.cache.finish_with_cost(key, Slot::Ready(raster), cost);
                    }
                    Err(msg) => {
                        inner.cache.finish_with_cost(key, Slot::Failed(msg), 0);
                    }
                }
                let effective_limit = self.shared.budget.effective_limit(MAX_CACHE_BYTES);
                inner.cache.trim_to_cost(effective_limit);
                let total = inner.cache.total_cost();
                self.shared.budget.set_bytes(total);
                return;
            }
        };
        if should_wake {
            self.shared.waker.wake();
        }
    }
}
