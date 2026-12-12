//! Asynchronous Mermaid diagrams via `rune-mermaid` + native Rune painting + optional `ZoomPan` controls.
//!
//! Supports all 17 diagram families built into `rune-mermaid` (flowcharts, sequence,
//! state, class, ER, gantt, pie, mindmap, timeline, journey, gitGraph, quadrant,
//! xychart, sankey, block, requirement, C4) with off-thread parsing, layout, and
//! scene preparation (`rune::task::spawn`), bounded source size ([`MAX_SOURCE_BYTES`]),
//! panic isolation (`catch_unwind`), bounded byte+entry LRU caching coordinated with
//! [`RichIslandMemoryBudget`], scroll-coalesced commits, and clear loading/error cards.

mod native;
mod zoom;
use zoom::{measured_lens, zoom_toolbar};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use pica_editor::PaneId;
use pica_workbench::render_queue::{RenderCache, Slot};
use pica_workspace::DocumentId;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg;
use rune::{Color, Cursor, El, Pixels, Tx, Waker, col, el, row, spacer, task, text};
use rune_kit::zoom_pan::ZOOM_STEP;
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Canvas, ControlSize, IconButton, IconButtonVariant,
    ZoomPan, glyphs,
};
use rune_mermaid::{DiagramStyle, Hover, MermaidError, try_prepare_drawing};

use super::async_store::{
    DeferredQueue, WakerSlot, island_error_shell, island_placeholder_shell, island_warning_badge,
    lock, shrink_capacity_target, unpremultiply_rgba,
};
use super::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use super::svg_raster::svg_parse_options;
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

/// Maximum rasterized pixel side per diagram to prevent oversized allocations.
const MAX_RASTER_SIDE: u32 = 2048;

/// Maximum total pixels per rasterized diagram (~16 MiB RGBA ceiling).
const MAX_RASTER_PIXELS: u64 = 4_194_304;

/// Default HiDPI raster scale for crisp Mermaid diagrams on Retina/HiDPI displays.
const RASTER_SCALE: f32 = 2.0;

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
    artwork: native::Artwork,
    size: [f32; 2],
    surface: Color,
    surface_border: Color,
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
        self.queued.clear();
        self.queued_keys.clear();
        self.completed.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ZoomOwner {
    doc: DocumentId,
    pane: PaneId,
    offset: usize,
}

struct ZoomEntry {
    state: ZoomPan,
    owner: Option<ZoomOwner>,
    used: u64,
}

/// Per-window storage of [`ZoomPan`] controllers for wide Mermaid diagrams.
///
/// Kept separate from [`MermaidStore`] so each Rune window (and each split pane
/// within a window) owns independent pan/zoom viewports while sharing the
/// thread-safe asynchronous diagram cache. Entries carry document/pane ownership
/// so closing documents, detaching split panes, replacing preview tabs, or
/// editing away diagram offsets prunes unreachable state, bounded by an LRU cap.
#[derive(Default)]
pub(crate) struct MermaidZoomMap {
    states: HashMap<String, ZoomEntry>,
    clock: u64,
}

impl MermaidZoomMap {
    /// Creates an empty zoom map.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Canonical Rune element and zoom-map key for a Mermaid diagram in `(doc, pane)` at `offset`.
    #[must_use]
    pub(crate) fn diagram_key(doc: DocumentId, pane: PaneId, offset: usize) -> String {
        format!("mermaid-{doc:?}-{pane:?}-{offset}")
    }

    /// Invalidate only the block containing the changed diagram.
    pub(crate) fn interaction_epoch(
        &self,
        doc: DocumentId,
        offsets: std::ops::Range<usize>,
    ) -> u64 {
        self.states
            .values()
            .filter(|entry| {
                entry
                    .owner
                    .is_some_and(|o| o.doc == doc && offsets.contains(&o.offset))
            })
            .map(|entry| entry.used)
            .max()
            .unwrap_or_default()
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn evict_if_needed(&mut self, protect_key: &str) {
        while self.states.len() > MAX_ZOOM_ENTRIES {
            let oldest = self
                .states
                .iter()
                .filter(|(k, _)| k.as_str() != protect_key)
                .min_by_key(|(_, entry)| entry.used)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => {
                    self.states.remove(&key);
                }
                None => break,
            }
        }
    }

    /// Reads the [`ZoomPan`] state for `diagram_key`, if one was created.
    #[must_use]
    pub(crate) fn get(&self, diagram_key: &str) -> Option<&ZoomPan> {
        self.states.get(diagram_key).map(|entry| &entry.state)
    }

    /// Returns or initializes the [`ZoomPan`] state for `diagram_key`.
    #[cfg(test)]
    pub(crate) fn get_mut(&mut self, diagram_key: &str) -> &mut ZoomPan {
        let used = self.tick();
        if !self.states.contains_key(diagram_key) {
            self.states.insert(
                diagram_key.to_owned(),
                ZoomEntry {
                    state: ZoomPan::new(),
                    owner: None,
                    used,
                },
            );
            self.evict_if_needed(diagram_key);
        } else if let Some(entry) = self.states.get_mut(diagram_key) {
            entry.used = used;
        }
        &mut self
            .states
            .entry(diagram_key.to_owned())
            .or_insert_with(|| ZoomEntry {
                state: ZoomPan::new(),
                owner: None,
                used,
            })
            .state
    }

    /// Returns or initializes the [`ZoomPan`] state owned by `(doc, pane)` at `offset`.
    pub(crate) fn get_mut_for(
        &mut self,
        doc: DocumentId,
        pane: PaneId,
        offset: usize,
    ) -> &mut ZoomPan {
        let key = Self::diagram_key(doc, pane, offset);
        let owner = ZoomOwner { doc, pane, offset };
        let used = self.tick();
        if let Some(entry) = self.states.get_mut(&key) {
            entry.owner = Some(owner);
            entry.used = used;
        } else {
            self.states.insert(
                key.clone(),
                ZoomEntry {
                    state: ZoomPan::new(),
                    owner: Some(owner),
                    used,
                },
            );
            self.evict_if_needed(&key);
        }
        &mut self
            .states
            .entry(key)
            .or_insert_with(|| ZoomEntry {
                state: ZoomPan::new(),
                owner: Some(owner),
                used,
            })
            .state
    }

    /// Returns `true` when at least one zoom entry is currently owned by `doc`.
    #[must_use]
    pub(crate) fn has_document(&self, doc: DocumentId) -> bool {
        !self.states.is_empty()
            && self
                .states
                .values()
                .any(|entry| entry.owner.is_some_and(|o| o.doc == doc))
    }

    /// Removes all zoom viewports owned by `doc` (for example on document close).
    pub(crate) fn remove_document(&mut self, doc: DocumentId) -> usize {
        if self.states.is_empty() {
            return 0;
        }
        let before = self.states.len();
        self.states
            .retain(|_, entry| entry.owner.is_none_or(|o| o.doc != doc));
        before.saturating_sub(self.states.len())
    }

    /// Removes all zoom viewports owned by `(doc, pane)` without disturbing sibling split panes.
    pub(crate) fn remove_pane(&mut self, doc: DocumentId, pane: PaneId) -> usize {
        if self.states.is_empty() {
            return 0;
        }
        let before = self.states.len();
        self.states
            .retain(|_, entry| entry.owner.is_none_or(|o| o.doc != doc || o.pane != pane));
        before.saturating_sub(self.states.len())
    }

    /// Removes zoom viewports for `doc` whose diagram start offset no longer exists in `live_offsets`.
    pub(crate) fn prune_document_offsets(
        &mut self,
        doc: DocumentId,
        live_offsets: &HashSet<usize>,
    ) -> usize {
        if self.states.is_empty() {
            return 0;
        }
        let before = self.states.len();
        self.states.retain(|_, entry| {
            entry
                .owner
                .is_none_or(|o| o.doc != doc || live_offsets.contains(&o.offset))
        });
        before.saturating_sub(self.states.len())
    }

    /// Number of stored diagram zoom viewports.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.states.len()
    }

    /// Clears all stored diagram zoom viewports.
    pub(crate) fn clear(&mut self) {
        self.states.clear();
    }
}

/// Collects the buffer start offsets of every Mermaid `FencedCodeBlock` in `syntax`.
#[must_use]
pub(crate) fn collect_mermaid_block_offsets(
    syntax: &pica_markdown::SyntaxTree,
    text: &pica_buffer::Rope,
) -> HashSet<usize> {
    use pica_buffer::TextSource as _;
    use pica_markdown::SyntaxKind;

    let mut offsets = HashSet::new();
    let root = syntax.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack.pop().or_else(|| blocks.next()) {
        if node.kind() == SyntaxKind::FencedCodeBlock {
            if let Some(info) = node
                .child_nodes()
                .find(|child| child.kind() == SyntaxKind::InfoString)
            {
                let raw = text.slice(info.range());
                let first_word = raw.split_whitespace().next().unwrap_or("");
                if is_mermaid_language(first_word) {
                    offsets.insert(node.range().start.get());
                }
            }
            continue;
        }
        if matches!(
            node.kind(),
            SyntaxKind::List
                | SyntaxKind::ListItem
                | SyntaxKind::BlockQuote
                | SyntaxKind::Callout
                | SyntaxKind::FootnoteDefinition
        ) {
            stack.extend(node.child_nodes());
        }
    }
    offsets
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

    /// Renders a Mermaid diagram card asynchronously: returns a lightweight loading
    /// placeholder on cache miss while a background worker parses, lays out, and
    /// prepares the diagram, or renders the cached result/error card immediately.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn render_card(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
    ) -> El {
        let viewport_w = sanitize_viewport_width(max_width);
        let trimmed = source.trim();
        match self.lookup_or_schedule(source, trimmed, theme) {
            LookupResult::Ready(diagram) => {
                let (w, h) = fitted_dimensions(diagram.size, viewport_w);
                col()
                    .key(diagram_key.to_owned())
                    .role("img")
                    .label(diagram_a11y_label(trimmed))
                    .w_full()
                    .padding(12.0)
                    .items_center()
                    .fill(diagram.surface)
                    .border(1.0, diagram.surface_border)
                    .radius(8.0)
                    .child(diagram.drawing(w, h))
            }
            LookupResult::Failed(message) => {
                error_fallback_card(diagram_key, trimmed, &message, theme)
            }
            LookupResult::Pending => loading_placeholder_card(diagram_key, trimmed, theme),
        }
    }

    /// Renders a Mermaid diagram with interactive `rune_kit::ZoomPan` zoom/pan
    /// controls whenever the diagram is wider than `max_width` (or has already
    /// been manually zoomed), falling back to a direct card otherwise.
    ///
    /// Optional `on_edit` enables click-to-edit / Source toggle, and optional
    /// `on_export_png` mounts an isolated subtree PNG export button targeting
    /// `format!("{diagram_key}-capture")`.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_zoomable_card<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
        on_edit: Option<impl Fn(&mut S, &mut Tx) + Clone + 'static>,
        on_export_png: Option<impl Fn(&mut S, &mut Tx) + Clone + 'static>,
    ) -> El {
        let viewport_w = sanitize_viewport_width(max_width);
        let trimmed = source.trim();
        match self.lookup_or_schedule(source, trimmed, theme) {
            LookupResult::Ready(diagram) => {
                let capture_key = format!("{diagram_key}-capture");
                let manual_zoom = zoom.is_some_and(|state| !state.fitted());
                if diagram.size[0] <= viewport_w + 16.0 && !manual_zoom {
                    let (w, h) = fitted_dimensions(diagram.size, viewport_w);
                    let capture_body = col()
                        .key(capture_key)
                        .w_full()
                        .padding(12.0)
                        .items_center()
                        .child(diagram.drawing(w, h));
                    if on_export_png.is_some() {
                        let kit = theme.kit();
                        let header = append_card_actions(
                            row()
                                .key(format!("{diagram_key}-header"))
                                .w_full()
                                .px(10.0)
                                .py(4.0)
                                .gap(4.0)
                                .items_center()
                                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.5))
                                .child(
                                    Badge::new("Mermaid")
                                        .variant(BadgeVariant::Subtle)
                                        .mono()
                                        .build(&kit),
                                )
                                .child(spacer()),
                            diagram_key,
                            &kit,
                            on_export_png,
                            on_edit.clone(),
                        );
                        let body = attach_edit_press(capture_body, on_edit);
                        return col()
                            .key(diagram_key.to_owned())
                            .role("img")
                            .label(diagram_a11y_label(trimmed))
                            .w_full()
                            .fill(diagram.surface)
                            .border(1.0, diagram.surface_border)
                            .radius(8.0)
                            .child(header)
                            .child(body);
                    }
                    let card = col()
                        .key(diagram_key.to_owned())
                        .role("img")
                        .label(diagram_a11y_label(trimmed))
                        .w_full()
                        .fill(diagram.surface)
                        .border(1.0, diagram.surface_border)
                        .radius(8.0)
                        .child(capture_body);
                    return attach_edit_press(card, on_edit);
                }

                let default_zoom;
                let (active_zoom, initial) = if let Some(zoom) = zoom {
                    (zoom, None)
                } else {
                    default_zoom = std::rc::Rc::new(ZoomPan::new());
                    (default_zoom.as_ref(), Some(default_zoom.clone()))
                };
                let zoom_lens = measured_lens(zoom_lens, initial);
                let viewport_h =
                    diagram.size[1].clamp(ZOOM_VIEWPORT_MIN_HEIGHT, ZOOM_VIEWPORT_MAX_HEIGHT);
                let drawing_el = diagram.drawing(diagram.size[0], diagram.size[1]);
                let canvas = Canvas::new(zoom_lens.clone(), diagram.size, drawing_el)
                    .key(format!("{diagram_key}-canvas"))
                    .label(diagram_a11y_label(trimmed))
                    .min_scale(
                        0.35_f32
                            .min((viewport_w - 24.0) / diagram.size[0])
                            .min((viewport_h - 24.0) / diagram.size[1]),
                    )
                    .max_scale(4.0)
                    .padding(12.0)
                    .build(active_zoom, [viewport_w, viewport_h]);

                let toolbar = zoom_toolbar(
                    diagram_key,
                    active_zoom,
                    theme,
                    zoom_lens,
                    on_edit,
                    on_export_png,
                );
                col()
                    .key(diagram_key.to_owned())
                    .role("region")
                    .label(diagram_a11y_label(trimmed))
                    .w_full()
                    .fill(diagram.surface)
                    .border(1.0, diagram.surface_border)
                    .radius(8.0)
                    .child(toolbar)
                    .child(el().key(capture_key).w_full().h(viewport_h).child(canvas))
            }
            LookupResult::Failed(message) => attach_edit_press(
                error_fallback_card(diagram_key, trimmed, &message, theme),
                on_edit,
            ),
            LookupResult::Pending => attach_edit_press(
                loading_placeholder_card(diagram_key, trimmed, theme),
                on_edit,
            ),
        }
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
        let model = try_prepare_drawing(&source, &job.style, Hover::Off, job.accent)
            .map_err(|err| err.to_string())?;
        let svg = model.to_svg_bare();
        if let Some(diagram) = native::prepare(&svg, job.style) {
            return Ok(diagram);
        }
        rasterize_mermaid_svg(&svg, job.style)
    }));
    match outcome {
        Ok(Ok(diagram)) => Slot::Ready(Arc::new(diagram)),
        Ok(Err(message)) => Slot::Failed(Arc::from(message)),
        Err(_) => Slot::Failed(Arc::from(MermaidError::InternalError.to_string())),
    }
}

fn rasterize_mermaid_svg(svg: &str, style: DiagramStyle) -> Result<MermaidDiagram, String> {
    let opt = svg_parse_options();
    let tree =
        usvg::Tree::from_str(svg, &opt).map_err(|err| format!("parse Mermaid SVG: {err}"))?;
    let logical_w = tree.size().width().max(1.0);
    let logical_h = tree.size().height().max(1.0);

    let max_side_scale = (MAX_RASTER_SIDE as f32) / logical_w.max(logical_h);
    let area = (logical_w * logical_h).max(1.0);
    let area_scale = ((MAX_RASTER_PIXELS as f32) / area).sqrt();
    let scale = RASTER_SCALE.min(max_side_scale).min(area_scale).max(0.25);

    let px_w = ((logical_w * scale).ceil() as u32).clamp(1, MAX_RASTER_SIDE);
    let px_h = ((logical_h * scale).ceil() as u32).clamp(1, MAX_RASTER_SIDE);
    if u64::from(px_w) * u64::from(px_h) > MAX_RASTER_PIXELS {
        return Err(format!("Mermaid raster {px_w}x{px_h} exceeds pixel budget"));
    }

    let mut pixmap =
        Pixmap::new(px_w, px_h).ok_or_else(|| format!("allocate {px_w}x{px_h} Mermaid pixmap"))?;
    let sx = px_w as f32 / logical_w;
    let sy = px_h as f32 / logical_h;
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());

    // Unpremultiply tiny-skia premultiplied RGBA8 into straight RGBA8 expected by `rune::Pixels`.
    let src = pixmap.take();
    let cost_bytes = src.len();
    let straight = unpremultiply_rgba(src);

    let pixels = Pixels::from_rgba(px_w, px_h, straight);
    Ok(MermaidDiagram {
        artwork: native::Artwork::Raster(pixels),
        size: [logical_w, logical_h],
        surface: style.surface,
        surface_border: style.surface_border,
        cost_bytes,
    })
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

fn diagram_a11y_label(trimmed: &str) -> String {
    let header = trimmed
        .lines()
        .find(|line| !line.trim().is_empty() && !line.trim().starts_with("%%"))
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or("diagram");
    format!("Mermaid {header} diagram")
}

fn attach_edit_press<S: 'static>(
    card: El,
    on_edit: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    if let Some(cb) = on_edit {
        card.cursor(Cursor::Pointer)
            .on_press(move |s: &mut S, tx: &mut Tx| cb(s, tx))
    } else {
        card
    }
}

fn loading_placeholder_card(diagram_key: &str, trimmed: &str, theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let label = diagram_a11y_label(trimmed);
    let status = tr("mermaid.rendering");
    island_placeholder_shell(
        Some(diagram_key.to_owned()),
        "status",
        format!("{label}: {status}"),
        8.0,
        theme,
    )
    .h(LOADING_PLACEHOLDER_HEIGHT)
    .px(12.0)
    .py(10.0)
    .gap(6.0)
    .items_center()
    .justify_center()
    .child(
        Badge::new("Mermaid")
            .variant(BadgeVariant::Subtle)
            .mono()
            .build(&kit),
    )
    .child(text(status).font(theme.detail).color(theme.muted))
}

fn append_card_actions<S: 'static>(
    mut bar: El,
    diagram_key: &str,
    kit: &rune_kit::Kit,
    on_export_png: Option<impl Fn(&mut S, &mut Tx) + 'static>,
    on_edit: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    if let Some(export_cb) = on_export_png {
        bar = bar.child(
            Button::new(tr("editor.export_png"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| export_cb(s, tx))
                .build(kit)
                .key(format!("{diagram_key}-export-png")),
        );
    }
    if let Some(cb) = on_edit {
        bar = bar.child(
            Button::new(tr("status.source"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| cb(s, tx))
                .build(kit),
        );
    }
    bar
}

fn error_fallback_card(
    diagram_key: &str,
    source: &str,
    error_message: &str,
    theme: WorkbenchTheme,
) -> El {
    let heading = tr("mermaid.render_failed");
    let badge = island_warning_badge("Mermaid", theme);
    island_error_shell(
        Some(format!("{diagram_key}-error")),
        format!("{heading}: {error_message}"),
        theme.warning.alpha(0.45),
        6.0,
        12.0,
        10.0,
        theme,
    )
    .child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(badge)
            .child(text(heading).font(theme.ui).color(theme.ink).a11y_hidden()),
    )
    .child(
        text(error_message)
            .font(theme.detail)
            .color(theme.error)
            .wrap_anywhere(),
    )
    .child(
        col()
            .w_full()
            .px(8.0)
            .py(6.0)
            .fill(theme.paper)
            .border(1.0, theme.rule)
            .radius(4.0)
            .child(
                text(if source.is_empty() {
                    "(empty mermaid block)"
                } else {
                    source
                })
                .font(theme.source)
                .color(theme.muted)
                .wrap_anywhere(),
            ),
    )
}

#[cfg(test)]
#[path = "mermaid_tests.rs"]
mod tests;
