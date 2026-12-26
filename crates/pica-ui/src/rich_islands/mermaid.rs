//! Asynchronous Mermaid diagrams via `rune-mermaid` + native Rune painting + optional `ZoomPan` controls.
//!
//! Supports all 17 diagram families built into `rune-mermaid` (flowcharts, sequence,
//! state, class, ER, gantt, pie, mindmap, timeline, journey, gitGraph, quadrant,
//! xychart, sankey, block, requirement, C4) with off-thread parsing, layout, and
//! scene preparation (`rune::task::spawn`), bounded source size ([`MAX_SOURCE_BYTES`]),
//! panic isolation (`catch_unwind`), bounded byte+entry LRU caching coordinated with
//! [`RichIslandMemoryBudget`], scroll-coalesced commits, and clear loading/error cards.

mod native;
mod view;
mod zoom;
mod zoom_map;
pub(crate) use native::render_mermaid_svg;
use zoom::{
    append_card_actions, attach_edit_press, diagram_a11y_label, error_fallback_card,
    loading_placeholder_card, measured_lens, zoom_toolbar,
};
pub(crate) use zoom_map::{MermaidZoomMap, collect_mermaid_block_offsets};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use pica_editor::PaneId;
use pica_workbench::render_queue::{RenderCache, Slot};
use pica_workspace::DocumentId;
use rune::{Color, Cursor, El, Tx, Waker, col, el, row, spacer, task, text};
use rune_kit::zoom_pan::ZOOM_STEP;
use rune_kit::{
    Button, ButtonVariant, Canvas, ControlSize, IconButton, IconButtonVariant, ZoomPan, glyphs,
};
use rune_mermaid::{DiagramStyle, Hover, MermaidError, try_prepare_drawing};

use super::async_store::{
    DeferredQueue, WakerSlot, island_error_shell, island_placeholder_shell, island_warning_badge,
    lock, shrink_capacity_target,
};
use super::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use crate::i18n::tr;
use crate::theme::WorkbenchTheme;

/// Maximum Mermaid fence body accepted for rendering (64 KiB).
pub(crate) const MAX_SOURCE_BYTES: usize = 64 * 1024;

/// Maximum number of diagram outcomes cached in [`MermaidStore`].
const MAX_CACHE_ENTRIES: usize = 64;

/// Local scene and bitmap memory cap for cached Mermaid diagrams (32 MiB),
/// further constrained by the shared [`RichIslandMemoryBudget`].
pub(crate) const MAX_MERMAID_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Maximum concurrent background Mermaid parse/layout workers.
const MAX_WORKERS: usize = 2;

/// Maximum queued background diagram requests before oldest unseen entries drop.
const MAX_WAITING: usize = 64;

/// Minimum height reserved for an interactive `ZoomPan` canvas viewport.
const ZOOM_VIEWPORT_MIN_HEIGHT: f32 = 220.0;

/// Maximum height of an inline zoomable diagram viewport before panning.
const ZOOM_VIEWPORT_MAX_HEIGHT: f32 = 520.0;

/// Placeholder card height while a diagram lays out on a background worker.
const LOADING_PLACEHOLDER_HEIGHT: f32 = 120.0;

/// Give Rune room to preserve explicit LR/RL directions. Fit the resulting diagram
/// to each pane separately so split panes and resizes share one layout.
const LAYOUT_WIDTH: f32 = 4096.0;

/// Maximum per-window interactive Mermaid `ZoomPan` viewports retained.
const MAX_ZOOM_ENTRIES: usize = 128;

/// Returns `true` when a fenced code block info string selects Mermaid.
#[must_use]
pub(crate) fn is_mermaid_language(info: &str) -> bool {
    info.split_whitespace()
        .next()
        .is_some_and(|token| token.eq_ignore_ascii_case("mermaid"))
}

/// Content-and-theme cache identity for a Mermaid diagram.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MermaidKey {
    source: Arc<str>,
    dark: bool,
    epoch: u64,
}

impl MermaidKey {
    fn new(source: &str, theme: WorkbenchTheme, epoch: u64) -> Self {
        Self {
            source: Arc::from(source),
            dark: theme.dark,
            epoch,
        }
    }
}

/// Cached parse/layout outcome for one Mermaid diagram key.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MermaidStatus {
    /// Background worker is parsing and laying out this diagram.
    Pending,
    /// Diagram parsed and laid out cleanly at `size` points (`wide` indicates overflow).
    Ready {
        /// Laid-out logical `[width, height]` in points.
        size: [f32; 2],
        /// Whether the natural diagram width exceeds the container width.
        wide: bool,
    },
    /// Parsing, size validation, or layout failed with a user-visible explanation.
    Failed(Arc<str>),
}

struct MermaidDiagram {
    source: Arc<str>,
    style: DiagramStyle,
    accent: Color,
    size: [f32; 2],
    surface: Color,
    cost_bytes: usize,
}

type MermaidSlot = Slot<Arc<MermaidDiagram>>;

#[cfg(test)]
fn slot_status(slot: &MermaidSlot, viewport_w: f32) -> Option<MermaidStatus> {
    match slot {
        Slot::Ready(diagram) => Some(MermaidStatus::Ready {
            size: diagram.size,
            wide: diagram.size[0] > viewport_w + 16.,
        }),
        Slot::Failed(msg) => Some(MermaidStatus::Failed(Arc::clone(msg))),
        Slot::Pending => None,
    }
}

fn slot_cost_bytes(slot: &MermaidSlot) -> usize {
    match slot {
        Slot::Ready(diagram) => diagram.cost_bytes,
        Slot::Failed(_) | Slot::Pending => 0,
    }
}

struct RenderJob {
    key: MermaidKey,
    style: DiagramStyle,
    accent: Color,
    generation: u64,
}

struct CompletedJob {
    key: MermaidKey,
    generation: u64,
    slot: MermaidSlot,
}

struct MermaidInner {
    cache: RenderCache<MermaidKey, Arc<MermaidDiagram>>,
    last_ready: HashMap<String, (bool, Arc<MermaidDiagram>)>,
    queued: VecDeque<RenderJob>,
    queued_keys: HashSet<MermaidKey>,
    in_flight: HashSet<(u64, MermaidKey)>,
    completed: DeferredQueue<CompletedJob>,
    active_workers: usize,
    epoch: u64,
    generation: u64,
}

impl MermaidInner {
    fn new() -> Self {
        Self {
            cache: RenderCache::with_cost_limit(MAX_CACHE_ENTRIES, MAX_MERMAID_CACHE_BYTES),
            last_ready: HashMap::new(),
            queued: VecDeque::new(),
            queued_keys: HashSet::new(),
            in_flight: HashSet::new(),
            completed: DeferredQueue::new(),
            active_workers: 0,
            epoch: 0,
            generation: 1,
        }
    }

    fn record(&mut self, key: MermaidKey, slot: MermaidSlot, max_bytes: usize) {
        let cost = slot_cost_bytes(&slot);
        self.cache.finish_with_cost(key, slot, cost);
        self.cache.trim_to_cost(max_bytes);
    }

    fn enqueue(&mut self, job: RenderJob) -> usize {
        if self.in_flight.contains(&(job.generation, job.key.clone()))
            || self.queued_keys.contains(&job.key)
        {
            return 0;
        }
        self.queued_keys.insert(job.key.clone());
        self.queued.push_back(job);
        while self.queued.len() > MAX_WAITING {
            if let Some(dropped) = self.queued.pop_front() {
                self.queued_keys.remove(&dropped.key);
            }
        }
        let target = self
            .queued
            .len()
            .saturating_add(self.in_flight.len())
            .min(MAX_WORKERS);
        let to_spawn = target.saturating_sub(self.active_workers);
        self.active_workers += to_spawn;
        to_spawn
    }

    fn cancel_all(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.cache.clear();
        self.last_ready.clear();
        self.queued.clear();
        self.queued_keys.clear();
        self.completed.clear();
    }
}

struct MermaidShared {
    inner: Mutex<MermaidInner>,
    waker: WakerSlot,
    budget: BudgetAccount,
    ready_epoch: AtomicU64,
}

/// Asynchronous, theme-epoch-aware Mermaid diagram store shared across views.
///
/// Uses background worker threads (`rune::task::spawn`) for all `rune-mermaid`
/// parsing, layout, and scene preparation so the main UI thread never blocks
/// while scrolling through complex diagrams.
#[derive(Clone)]
pub(crate) struct MermaidStore {
    shared: Arc<MermaidShared>,
}

impl Default for MermaidStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MermaidStore {
    /// Creates an empty Mermaid store with its own standalone memory budget.
    #[must_use]
    pub(crate) fn new() -> Self {
        let budget = RichIslandMemoryBudget::default();
        Self::with_budget(&budget)
    }

    /// Creates an empty Mermaid store registered against `budget`.
    #[must_use]
    pub(crate) fn with_budget(budget: &RichIslandMemoryBudget) -> Self {
        Self {
            shared: Arc::new(MermaidShared {
                inner: Mutex::new(MermaidInner::new()),
                waker: WakerSlot::new(),
                budget: budget.register(CacheKind::Mermaid),
                ready_epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Installs or replaces the Rune host waker provided by `AppSpec::setup`.
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.shared.waker.install(waker);
    }

    /// Monotonic counter incremented whenever cached diagrams commit or clear.
    #[must_use]
    pub(crate) fn ready_epoch(&self) -> u64 {
        self.shared.ready_epoch.load(Ordering::Acquire)
    }

    /// Invalidates cached diagram outcomes when the theme or typography epoch changes.
    pub(crate) fn sync_epoch(&self, epoch: u64) {
        let changed = {
            let mut inner = lock(&self.shared.inner);
            if inner.epoch != epoch {
                inner.epoch = epoch;
                inner.cancel_all();
                self.shared.budget.set_bytes(0);
                true
            } else {
                false
            }
        };
        if changed {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Drops all cached outcomes and cancels queued work.
    pub(crate) fn clear(&self) {
        {
            let mut inner = lock(&self.shared.inner);
            inner.cancel_all();
            self.shared.budget.set_bytes(0);
        }
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Releases excess scratch queue capacity during Rune window rest without evicting live entries.
    pub(crate) fn trim_idle_capacity(&self) {
        let mut inner = lock(&self.shared.inner);
        if let Some(t) = shrink_capacity_target(inner.queued.len(), inner.queued.capacity(), 16) {
            inner.queued.shrink_to(t);
        }
        if let Some(t) =
            shrink_capacity_target(inner.queued_keys.len(), inner.queued_keys.capacity(), 16)
        {
            inner.queued_keys.shrink_to(t);
        }
        inner.completed.trim_idle_capacity(16);
    }

    /// Returns the number of cached (finished) diagram outcomes.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn cached_len(&self) -> usize {
        lock(&self.shared.inner).cache.len()
    }

    /// Returns estimated bytes currently retained by cached diagrams.
    #[must_use]
    pub(crate) fn resident_bytes(&self) -> usize {
        lock(&self.shared.inner).cache.total_cost()
    }

    /// Evicts oldest cached diagrams until resident bytes are at or below `max_bytes`.
    pub(crate) fn trim_to_bytes(&self, max_bytes: usize) -> usize {
        let evicted = {
            let mut inner = lock(&self.shared.inner);
            let evicted = inner.cache.trim_to_cost(max_bytes);
            self.shared.budget.set_bytes(inner.cache.total_cost());
            evicted
        };
        if evicted > 0 {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        evicted
    }

    /// Returns `true` when no background Mermaid jobs are queued, running, or waiting to commit.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        let inner = lock(&self.shared.inner);
        inner.queued.is_empty() && inner.in_flight.is_empty() && inner.completed.is_empty()
    }

    /// Returns `true` when background Mermaid jobs are active or ready to commit.
    #[must_use]
    pub(crate) fn has_deferred_work(&self) -> bool {
        !self.is_settled()
    }

    /// Promotes ready background Mermaid renders into the cache immediately.
    #[cfg(test)]
    pub(crate) fn poll(&self) -> bool {
        self.poll_deferred(true)
    }

    /// Promotes ready background Mermaid renders when `allow_commit` is `true`,
    /// coalescing commits while an active scroll is in flight.
    pub(crate) fn poll_deferred(&self, allow_commit: bool) -> bool {
        if !allow_commit {
            return false;
        }
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let finished = inner.completed.drain_if_allowed(true);
            if finished.is_empty() {
                return false;
            }
            let max_bytes = self.shared.budget.effective_limit(MAX_MERMAID_CACHE_BYTES);
            let mut any = false;
            for item in finished {
                if item.generation != inner.generation {
                    continue;
                }
                inner.record(item.key, item.slot, max_bytes);
                any = true;
            }
            self.shared.budget.set_bytes(inner.cache.total_cost());
            any
        };
        if changed {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Looks up the cached or in-flight status for `(source, theme, max_width)`
    /// without triggering new background work.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn cached_status(
        &self,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
    ) -> Option<MermaidStatus> {
        let mut inner = lock(&self.shared.inner);
        let key = MermaidKey::new(source.trim(), theme, inner.epoch);
        if let Some(slot) = inner.cache.get(&key)
            && let Some(status) = slot_status(&slot, sanitize_viewport_width(max_width))
        {
            return Some(status);
        }
        if inner.in_flight.contains(&(inner.generation, key.clone()))
            || inner.queued_keys.contains(&key)
            || inner
                .completed
                .items()
                .iter()
                .any(|done| done.generation == inner.generation && done.key == key)
        {
            return Some(MermaidStatus::Pending);
        }
        None
    }

    fn lookup_or_schedule(&self, raw: &str, trimmed: &str, theme: WorkbenchTheme) -> LookupResult {
        let to_spawn = {
            let mut inner = lock(&self.shared.inner);
            let key = MermaidKey::new(trimmed, theme, inner.epoch);

            if let Some(err_message) = validate_source_bounds(raw, trimmed) {
                let msg: Arc<str> = Arc::from(err_message);
                let max_bytes = self.shared.budget.effective_limit(MAX_MERMAID_CACHE_BYTES);
                inner.record(key, Slot::Failed(Arc::clone(&msg)), max_bytes);
                self.shared.budget.set_bytes(inner.cache.total_cost());
                return LookupResult::Failed(msg);
            }

            if let Some(slot) = inner.cache.get(&key) {
                match slot {
                    Slot::Ready(diagram) => return LookupResult::Ready(diagram),
                    Slot::Failed(msg) => return LookupResult::Failed(msg),
                    Slot::Pending => return LookupResult::Pending,
                }
            }

            // If a finished job is already waiting for the next poll commit, avoid re-queuing.
            if inner
                .completed
                .items()
                .iter()
                .any(|done| done.generation == inner.generation && done.key == key)
            {
                return LookupResult::Pending;
            }

            let generation = inner.generation;
            inner.enqueue(RenderJob {
                key,
                style: theme.mermaid_style(LAYOUT_WIDTH).min_scale(1.0),
                accent: theme.accent,
                generation,
            })
        };

        self.spawn_workers(to_spawn);
        LookupResult::Pending
    }

    fn spawn_workers(&self, count: usize) {
        for _ in 0..count {
            let store = self.clone();
            if task::spawn("pica-mermaid-worker", move || store.worker_loop()).is_err() {
                let mut inner = lock(&self.shared.inner);
                inner.active_workers = inner.active_workers.saturating_sub(1);
                if inner.active_workers == 0 {
                    while let Some(job) = inner.queued.pop_back() {
                        inner.queued_keys.remove(&job.key);
                        if job.generation == inner.generation {
                            let _ = inner.completed.push(CompletedJob {
                                key: job.key,
                                generation: job.generation,
                                slot: Slot::Failed(Arc::from(
                                    "could not spawn Mermaid render worker",
                                )),
                            });
                        }
                    }
                }
                let should_wake = inner.completed.take_wake_if_pending();
                drop(inner);
                if should_wake {
                    self.shared.waker.wake();
                }
            }
        }
    }

    fn worker_loop(&self) {
        loop {
            let job = {
                let mut inner = lock(&self.shared.inner);
                // Pop newest-first (LIFO) so diagrams currently in the viewport win after scrolling.
                let next = inner.queued.pop_back();
                match next {
                    Some(job) => {
                        inner.queued_keys.remove(&job.key);
                        if job.generation != inner.generation {
                            continue;
                        }
                        inner.in_flight.insert((job.generation, job.key.clone()));
                        job
                    }
                    None => {
                        inner.active_workers = inner.active_workers.saturating_sub(1);
                        return;
                    }
                }
            };

            let slot = render_diagram_off_thread(&job);

            let should_wake = {
                let mut inner = lock(&self.shared.inner);
                inner.in_flight.remove(&(job.generation, job.key.clone()));
                if job.generation == inner.generation {
                    inner.completed.push(CompletedJob {
                        key: job.key,
                        generation: job.generation,
                        slot,
                    })
                } else {
                    false
                }
            };

            if should_wake {
                self.shared.waker.wake();
            }
        }
    }
}

enum LookupResult {
    Ready(Arc<MermaidDiagram>),
    Failed(Arc<str>),
    Pending,
}

fn render_diagram_off_thread(job: &RenderJob) -> MermaidSlot {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let source = native::flowchart_breaks(&job.key.source);
        let model = try_prepare_drawing(&source, &job.style, Hover::Neighbours, job.accent)
            .map_err(|err| err.to_string())?;
        let drawing = model.draw(|_| Vec::new());
        let [w, h] = drawing.size;
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return Err("Mermaid diagram produced an empty layout".to_owned());
        }
        let norm: Arc<str> = Arc::from(source.as_ref());
        let cost_bytes = norm.len().saturating_mul(4).max(256);
        Ok(MermaidDiagram {
            source: norm,
            style: job.style,
            accent: job.accent,
            size: [w, h],
            surface: job.style.surface,
            cost_bytes,
        })
    }));
    match outcome {
        Ok(Ok(diagram)) => Slot::Ready(Arc::new(diagram)),
        Ok(Err(message)) => Slot::Failed(Arc::from(message)),
        Err(_) => Slot::Failed(Arc::from(MermaidError::InternalError.to_string())),
    }
}

fn sanitize_viewport_width(max_width: f32) -> f32 {
    if max_width.is_finite() {
        max_width.clamp(240.0, 4096.0)
    } else {
        640.0
    }
}

fn fitted_dimensions(size: [f32; 2], viewport_w: f32) -> (f32, f32) {
    let w = size[0].max(1.0);
    let h = size[1].max(1.0);
    let inner_w = (viewport_w - 24.0).max(160.0);
    if w > inner_w {
        let ratio = inner_w / w;
        (inner_w, (h * ratio).max(1.0))
    } else {
        (w, h)
    }
}

fn validate_source_bounds(raw: &str, trimmed: &str) -> Option<String> {
    if raw.len() > MAX_SOURCE_BYTES {
        return Some(format!(
            "Mermaid source is {} bytes long; maximum supported size is {MAX_SOURCE_BYTES} bytes",
            raw.len()
        ));
    }
    if trimmed.is_empty() {
        return Some(MermaidError::Empty.to_string());
    }
    None
}

#[cfg(test)]
#[path = "mermaid_tests.rs"]
mod tests;
