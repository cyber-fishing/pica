//! Asynchronous Mermaid diagrams via `rune-mermaid` + `resvg` + optional `ZoomPan` controls.
//!
//! Supports all 17 diagram families built into `rune-mermaid` (flowcharts, sequence,
//! state, class, ER, gantt, pie, mindmap, timeline, journey, gitGraph, quadrant,
//! xychart, sankey, block, requirement, C4) with off-thread parsing, layout, and
//! HiDPI rasterization (`rune::task::spawn`), bounded source size ([`MAX_SOURCE_BYTES`]),
//! panic isolation (`catch_unwind`), bounded byte+entry LRU caching coordinated with
//! [`RichIslandMemoryBudget`], scroll-coalesced commits, and clear loading/error cards.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use pica_editor::PaneId;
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

use super::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use crate::i18n::tr;
use crate::theme::WorkbenchTheme;

/// Maximum Mermaid fence body accepted for rendering (64 KiB).
pub(crate) const MAX_SOURCE_BYTES: usize = 64 * 1024;

/// Maximum number of diagram outcomes cached in [`MermaidStore`].
const MAX_CACHE_ENTRIES: usize = 64;

/// Local decoded RGBA memory cap for cached Mermaid diagrams (32 MiB),
/// further constrained by the shared [`RichIslandMemoryBudget`].
pub(crate) const MAX_MERMAID_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Maximum concurrent background Mermaid parse/layout/raster workers.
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

/// Width quantization bucket (in points) so tiny resize jitters share cache entries.
const WIDTH_BUCKET_PT: f32 = 16.0;

/// Maximum per-window interactive Mermaid `ZoomPan` viewports retained.
const MAX_ZOOM_ENTRIES: usize = 128;

/// Process-wide shared system font database for Mermaid SVG text rasterization.
/// Initialized lazily on the first Mermaid diagram so non-Mermaid sessions pay zero cost.
static MERMAID_FONTDB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();

fn shared_mermaid_fontdb() -> Arc<usvg::fontdb::Database> {
    Arc::clone(MERMAID_FONTDB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    }))
}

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
    width_bucket: u32,
    epoch: u64,
}

impl MermaidKey {
    fn new(source: &str, theme: WorkbenchTheme, max_width: f32, epoch: u64) -> Self {
        let clamped = if max_width.is_finite() {
            max_width.clamp(240.0, 4096.0)
        } else {
            640.0
        };
        let width_bucket = (clamped / WIDTH_BUCKET_PT).round() as u32;
        Self {
            source: Arc::from(source),
            dark: theme.dark,
            width_bucket,
            epoch,
        }
    }
}

/// Cached parse/layout outcome for one Mermaid diagram key.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MermaidStatus {
    /// Background worker is parsing, laying out, and rasterizing this diagram.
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

#[derive(Clone)]
struct MermaidRaster {
    pixels: Pixels,
    size: [f32; 2],
    surface: Color,
    surface_border: Color,
    wide: bool,
    cost_bytes: usize,
}

#[derive(Clone)]
enum CacheSlot {
    Ready(Arc<MermaidRaster>),
    Failed(Arc<str>),
}

impl CacheSlot {
    fn status(&self) -> MermaidStatus {
        match self {
            Self::Ready(raster) => MermaidStatus::Ready {
                size: raster.size,
                wide: raster.wide,
            },
            Self::Failed(msg) => MermaidStatus::Failed(Arc::clone(msg)),
        }
    }

    fn cost_bytes(&self) -> usize {
        match self {
            Self::Ready(raster) => raster.cost_bytes,
            Self::Failed(_) => 0,
        }
    }
}

struct CacheEntry {
    slot: CacheSlot,
    used: u64,
}

struct RenderJob {
    key: MermaidKey,
    style: DiagramStyle,
    accent: Color,
    viewport_w: f32,
    generation: u64,
}

struct CompletedJob {
    key: MermaidKey,
    generation: u64,
    slot: CacheSlot,
}

struct MermaidInner {
    entries: HashMap<MermaidKey, CacheEntry>,
    queued: VecDeque<RenderJob>,
    queued_keys: HashSet<MermaidKey>,
    in_flight: HashSet<(u64, MermaidKey)>,
    completed: Vec<CompletedJob>,
    active_workers: usize,
    waker_notified: bool,
    clock: u64,
    epoch: u64,
    generation: u64,
    total_bytes: usize,
}

impl MermaidInner {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            queued: VecDeque::new(),
            queued_keys: HashSet::new(),
            in_flight: HashSet::new(),
            completed: Vec::new(),
            active_workers: 0,
            waker_notified: false,
            clock: 0,
            epoch: 0,
            generation: 1,
            total_bytes: 0,
        }
    }

    fn touch_cached(&mut self, key: &MermaidKey) -> Option<CacheSlot> {
        self.clock = self.clock.saturating_add(1);
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        entry.used = clock;
        Some(entry.slot.clone())
    }

    fn record(&mut self, key: MermaidKey, slot: CacheSlot, max_bytes: usize) {
        self.clock = self.clock.saturating_add(1);
        let used = self.clock;
        let added = slot.cost_bytes();
        if let Some(prev) = self.entries.insert(key, CacheEntry { slot, used }) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.slot.cost_bytes());
        }
        self.total_bytes = self.total_bytes.saturating_add(added);
        self.evict_to_limits(MAX_CACHE_ENTRIES, max_bytes);
    }

    fn evict_to_limits(&mut self, max_entries: usize, max_bytes: usize) -> usize {
        let mut evicted_bytes = 0_usize;
        while self.entries.len() > max_entries || self.total_bytes > max_bytes {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => {
                    if let Some(removed) = self.entries.remove(&key) {
                        let cost = removed.slot.cost_bytes();
                        self.total_bytes = self.total_bytes.saturating_sub(cost);
                        evicted_bytes = evicted_bytes.saturating_add(cost);
                    }
                }
                None => break,
            }
        }
        evicted_bytes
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
        self.entries.clear();
        self.queued.clear();
        self.queued_keys.clear();
        self.completed.clear();
        self.waker_notified = false;
        self.total_bytes = 0;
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
    #[must_use]
    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.states.len()
    }

    /// Returns `true` when no diagram zoom viewports are retained.
    #[must_use]
    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.states.is_empty()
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
    let mut stack = vec![syntax.root()];
    while let Some(node) = stack.pop() {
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
        stack.extend(node.child_nodes());
    }
    offsets
}

struct MermaidShared {
    inner: Mutex<MermaidInner>,
    waker: Arc<Mutex<Option<Waker>>>,
    budget: BudgetAccount,
    ready_epoch: AtomicU64,
}

/// Asynchronous, theme-epoch-aware Mermaid diagram store shared across views.
///
/// Uses background worker threads (`rune::task::spawn`) for all `rune-mermaid`
/// parsing, layout, and `resvg` rasterization so the main UI thread never blocks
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
                waker: Arc::new(Mutex::new(None)),
                budget: budget.register(CacheKind::Mermaid),
                ready_epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Installs or replaces the Rune host waker provided by `AppSpec::setup`.
    pub(crate) fn install_waker(&self, waker: Waker) {
        *lock(&self.shared.waker) = Some(waker);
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

    /// Releases excess cache map capacity during Rune window rest without evicting live entries.
    pub(crate) fn trim_idle_capacity(&self) {
        let mut inner = lock(&self.shared.inner);
        let floor = (inner.entries.len().saturating_mul(2)).max(16);
        if inner.entries.capacity() > floor {
            inner.entries.shrink_to(floor);
        }
    }

    /// Returns the number of cached (finished) diagram outcomes.
    #[must_use]
    pub(crate) fn cached_len(&self) -> usize {
        lock(&self.shared.inner).entries.len()
    }

    /// Returns total decoded RGBA bytes currently retained by cached diagrams.
    #[must_use]
    pub(crate) fn resident_bytes(&self) -> usize {
        lock(&self.shared.inner).total_bytes
    }

    /// Evicts oldest cached diagrams until resident bytes are at or below `max_bytes`.
    pub(crate) fn trim_to_bytes(&self, max_bytes: usize) -> usize {
        let evicted = {
            let mut inner = lock(&self.shared.inner);
            let evicted = inner.evict_to_limits(MAX_CACHE_ENTRIES, max_bytes);
            self.shared.budget.set_bytes(inner.total_bytes);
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
            inner.waker_notified = false;
            if inner.completed.is_empty() {
                return false;
            }
            let max_bytes = self.shared.budget.effective_limit(MAX_MERMAID_CACHE_BYTES);
            let finished = std::mem::take(&mut inner.completed);
            let mut any = false;
            for item in finished {
                if item.generation != inner.generation {
                    continue;
                }
                inner.record(item.key, item.slot, max_bytes);
                any = true;
            }
            self.shared.budget.set_bytes(inner.total_bytes);
            any
        };
        if changed {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Looks up the cached or in-flight status for `(source, theme, max_width)`
    /// without triggering new background work.
    #[must_use]
    pub(crate) fn cached_status(
        &self,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
    ) -> Option<MermaidStatus> {
        let inner = lock(&self.shared.inner);
        let key = MermaidKey::new(source.trim(), theme, max_width, inner.epoch);
        if let Some(entry) = inner.entries.get(&key) {
            return Some(entry.slot.status());
        }
        if inner.in_flight.contains(&(inner.generation, key.clone()))
            || inner.queued_keys.contains(&key)
            || inner
                .completed
                .iter()
                .any(|done| done.generation == inner.generation && done.key == key)
        {
            return Some(MermaidStatus::Pending);
        }
        None
    }

    /// Renders a Mermaid diagram card asynchronously: returns a lightweight loading
    /// placeholder on cache miss while a background worker parses, lays out, and
    /// rasterizes the diagram, or renders the cached raster/error card immediately.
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
        let style = theme.mermaid_style(viewport_w);
        match self.lookup_or_schedule(source, trimmed, theme, viewport_w, style) {
            LookupResult::Ready(raster) => {
                let (w, h) = fitted_dimensions(raster.size, viewport_w);
                col()
                    .key(diagram_key.to_owned())
                    .role("img")
                    .label(diagram_a11y_label(trimmed))
                    .w_full()
                    .padding(12.0)
                    .items_center()
                    .fill(raster.surface)
                    .border(1.0, raster.surface_border)
                    .radius(8.0)
                    .child(el().w(w).h(h).pixels(&raster.pixels))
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
    #[must_use]
    pub(crate) fn render_zoomable_card<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
    ) -> El {
        self.render_zoomable_card_inner(
            diagram_key,
            source,
            theme,
            max_width,
            zoom,
            zoom_lens,
            None::<fn(&mut S, &mut Tx)>,
            None::<fn(&mut S, &mut Tx)>,
        )
    }

    /// Renders a zoomable Mermaid diagram with click-to-edit / toolbar "Edit source" support.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_zoomable_card_editable<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
        on_edit: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    ) -> El {
        self.render_zoomable_card_inner(
            diagram_key,
            source,
            theme,
            max_width,
            zoom,
            zoom_lens,
            Some(on_edit),
            None::<fn(&mut S, &mut Tx)>,
        )
    }

    /// Renders a Mermaid diagram with click-to-edit and an isolated subtree PNG export button
    /// (`Tx::capture_subtree` targeting `format!("{diagram_key}-capture")`).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_zoomable_card_with_export<S: 'static>(
        &self,
        diagram_key: &str,
        source: &str,
        theme: WorkbenchTheme,
        max_width: f32,
        zoom: Option<&ZoomPan>,
        zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
        on_edit: impl Fn(&mut S, &mut Tx) + Clone + 'static,
        on_export_png: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    ) -> El {
        self.render_zoomable_card_inner(
            diagram_key,
            source,
            theme,
            max_width,
            zoom,
            zoom_lens,
            Some(on_edit),
            Some(on_export_png),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_zoomable_card_inner<S: 'static>(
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
        // Lay out at wide natural width so dense diagrams keep legible labels inside ZoomPan.
        let natural_style = theme.mermaid_style(viewport_w.max(1200.0)).min_scale(1.0);
        match self.lookup_or_schedule(source, trimmed, theme, viewport_w, natural_style) {
            LookupResult::Ready(raster) => {
                let capture_key = format!("{diagram_key}-capture");
                let manual_zoom = zoom.is_some_and(|state| !state.fitted());
                if !raster.wide && !manual_zoom {
                    let (w, h) = fitted_dimensions(raster.size, viewport_w);
                    let capture_body = col()
                        .key(capture_key)
                        .w_full()
                        .padding(12.0)
                        .items_center()
                        .child(el().w(w).h(h).pixels(&raster.pixels));
                    if let Some(export_cb) = on_export_png {
                        let kit = theme.kit();
                        let mut header = row()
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
                            .child(spacer())
                            .child(
                                Button::new(tr("editor.export_png"))
                                    .variant(ButtonVariant::GhostMuted)
                                    .control_size(ControlSize::Small)
                                    .on_press_tx(move |s: &mut S, tx: &mut Tx| export_cb(s, tx))
                                    .build(&kit)
                                    .key(format!("{diagram_key}-export-png")),
                            );
                        if let Some(edit_cb) = on_edit.clone() {
                            header = header.child(
                                Button::new(tr("status.source"))
                                    .variant(ButtonVariant::GhostMuted)
                                    .control_size(ControlSize::Small)
                                    .on_press_tx(move |s: &mut S, tx: &mut Tx| edit_cb(s, tx))
                                    .build(&kit),
                            );
                        }
                        let body = attach_edit_press(capture_body, on_edit);
                        return col()
                            .key(diagram_key.to_owned())
                            .role("img")
                            .label(diagram_a11y_label(trimmed))
                            .w_full()
                            .fill(raster.surface)
                            .border(1.0, raster.surface_border)
                            .radius(8.0)
                            .child(header)
                            .child(body);
                    }
                    let card = col()
                        .key(diagram_key.to_owned())
                        .role("img")
                        .label(diagram_a11y_label(trimmed))
                        .w_full()
                        .fill(raster.surface)
                        .border(1.0, raster.surface_border)
                        .radius(8.0)
                        .child(capture_body);
                    return attach_edit_press(card, on_edit);
                }

                let default_zoom = ZoomPan::new();
                let active_zoom = zoom.unwrap_or(&default_zoom);
                let viewport_h =
                    raster.size[1].clamp(ZOOM_VIEWPORT_MIN_HEIGHT, ZOOM_VIEWPORT_MAX_HEIGHT);
                let drawing_el = el()
                    .w(raster.size[0])
                    .h(raster.size[1])
                    .pixels(&raster.pixels);
                let canvas = Canvas::new(zoom_lens.clone(), raster.size, drawing_el)
                    .key(format!("{diagram_key}-canvas"))
                    .label(diagram_a11y_label(trimmed))
                    .min_scale(0.35)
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
                    .fill(raster.surface)
                    .border(1.0, raster.surface_border)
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

    fn lookup_or_schedule(
        &self,
        raw: &str,
        trimmed: &str,
        theme: WorkbenchTheme,
        viewport_w: f32,
        style: DiagramStyle,
    ) -> LookupResult {
        let to_spawn = {
            let mut inner = lock(&self.shared.inner);
            let key = MermaidKey::new(trimmed, theme, viewport_w, inner.epoch);

            if let Some(err_message) = validate_source_bounds(raw, trimmed) {
                let msg: Arc<str> = Arc::from(err_message);
                let max_bytes = self.shared.budget.effective_limit(MAX_MERMAID_CACHE_BYTES);
                inner.record(key, CacheSlot::Failed(Arc::clone(&msg)), max_bytes);
                self.shared.budget.set_bytes(inner.total_bytes);
                return LookupResult::Failed(msg);
            }

            if let Some(slot) = inner.touch_cached(&key) {
                return match slot {
                    CacheSlot::Ready(raster) => LookupResult::Ready(raster),
                    CacheSlot::Failed(msg) => LookupResult::Failed(msg),
                };
            }

            // If a finished job is already waiting for the next poll commit, avoid re-queuing.
            if inner
                .completed
                .iter()
                .any(|done| done.generation == inner.generation && done.key == key)
            {
                return LookupResult::Pending;
            }

            let generation = inner.generation;
            inner.enqueue(RenderJob {
                key,
                style,
                accent: theme.accent,
                viewport_w,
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
                            inner.completed.push(CompletedJob {
                                key: job.key,
                                generation: job.generation,
                                slot: CacheSlot::Failed(Arc::from(
                                    "could not spawn Mermaid render worker",
                                )),
                            });
                        }
                    }
                }
                let should_wake = !inner.completed.is_empty() && !inner.waker_notified;
                if should_wake {
                    inner.waker_notified = true;
                }
                drop(inner);
                if should_wake {
                    self.notify_waker();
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
                    });
                    if !inner.waker_notified {
                        inner.waker_notified = true;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };

            if should_wake {
                self.notify_waker();
            }
        }
    }

    fn notify_waker(&self) {
        let wake = lock(&self.shared.waker).clone();
        if let Some(wake) = wake {
            wake();
        }
    }
}

enum LookupResult {
    Ready(Arc<MermaidRaster>),
    Failed(Arc<str>),
    Pending,
}

fn render_diagram_off_thread(job: &RenderJob) -> CacheSlot {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let model = try_prepare_drawing(&job.key.source, &job.style, Hover::Off, job.accent)?;
        let svg = model.to_svg_bare();
        Ok::<String, MermaidError>(svg)
    }));
    match outcome {
        Ok(Ok(svg)) => match rasterize_mermaid_svg(&svg, job.style, job.viewport_w) {
            Ok(raster) => CacheSlot::Ready(Arc::new(raster)),
            Err(message) => CacheSlot::Failed(Arc::from(message)),
        },
        Ok(Err(err)) => CacheSlot::Failed(Arc::from(err.to_string())),
        Err(_) => CacheSlot::Failed(Arc::from(MermaidError::InternalError.to_string())),
    }
}

fn rasterize_mermaid_svg(
    svg: &str,
    style: DiagramStyle,
    viewport_w: f32,
) -> Result<MermaidRaster, String> {
    let opt = usvg::Options {
        fontdb: shared_mermaid_fontdb(),
        ..Default::default()
    };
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
    let src = pixmap.data();
    let cost_bytes = src.len();
    let mut straight = vec![0_u8; cost_bytes];
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(straight.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = s[3];
        if a == 0 {
            *d = [0, 0, 0, 0];
        } else if a == 255 {
            *d = *s;
        } else {
            let af = u32::from(a);
            d[0] = ((u32::from(s[0]) * 255 + af / 2) / af).min(255) as u8;
            d[1] = ((u32::from(s[1]) * 255 + af / 2) / af).min(255) as u8;
            d[2] = ((u32::from(s[2]) * 255 + af / 2) / af).min(255) as u8;
            d[3] = a;
        }
    }

    let pixels = Pixels::from_rgba(px_w, px_h, straight);
    let wide = logical_w > viewport_w + 16.0;
    Ok(MermaidRaster {
        pixels,
        size: [logical_w, logical_h],
        surface: style.surface,
        surface_border: style.surface_border,
        wide,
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
            .on_press_tx(move |s: &mut S, tx: &mut Tx| cb(s, tx))
    } else {
        card
    }
}

fn loading_placeholder_card(diagram_key: &str, trimmed: &str, theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let label = diagram_a11y_label(trimmed);
    let status = tr("mermaid.rendering");
    col()
        .key(diagram_key.to_owned())
        .role("status")
        .label(format!("{label}: {status}"))
        .w_full()
        .h(LOADING_PLACEHOLDER_HEIGHT)
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .items_center()
        .justify_center()
        .fill(theme.sunken)
        .border(1.0, theme.rule)
        .radius(8.0)
        .child(
            Badge::new("Mermaid")
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(&kit),
        )
        .child(text(status).font(theme.detail).color(theme.muted))
}

fn zoom_toolbar<S: 'static>(
    diagram_key: &str,
    zoom: &ZoomPan,
    theme: WorkbenchTheme,
    zoom_lens: impl for<'a> Fn(&'a mut S) -> &'a mut ZoomPan + Clone + 'static,
    on_edit: Option<impl Fn(&mut S, &mut Tx) + 'static>,
    on_export_png: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    let kit = theme.kit();
    let pct = (zoom.scale() * 100.0).round() as u32;
    let out_lens = zoom_lens.clone();
    let fit_lens = zoom_lens.clone();
    let in_lens = zoom_lens;

    let zoom_out = IconButton::new(&glyphs::MINUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Zoom out diagram")
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            out_lens(s).zoom_by(1.0 / ZOOM_STEP, tx);
        })
        .build(&kit);

    let zoom_fit = IconButton::new(&glyphs::FIT)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Fit diagram to width")
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            fit_lens(s).fit(tx);
        })
        .build(&kit);

    let zoom_in = IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Zoom in diagram")
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            in_lens(s).zoom_by(ZOOM_STEP, tx);
        })
        .build(&kit);

    let mut bar = row()
        .key(format!("{diagram_key}-zoom-bar"))
        .w_full()
        .px(10.0)
        .py(4.0)
        .gap(4.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            Badge::new("Mermaid")
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(&kit),
        )
        .child(spacer())
        .child(
            text(format!("{pct}%"))
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(zoom_out)
        .child(zoom_fit)
        .child(zoom_in);
    if let Some(export_cb) = on_export_png {
        bar = bar.child(
            Button::new(tr("editor.export_png"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| export_cb(s, tx))
                .build(&kit)
                .key(format!("{diagram_key}-export-png")),
        );
    }
    if let Some(cb) = on_edit {
        bar = bar.child(
            Button::new(tr("status.source"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| cb(s, tx))
                .build(&kit),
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
    let kit = theme.kit();
    let heading = tr("mermaid.render_failed");
    let badge = Badge::new("Mermaid")
        .variant(BadgeVariant::Warning)
        .mono()
        .build(&kit);
    col()
        .key(format!("{diagram_key}-error"))
        .role("region")
        .label(format!("{heading}: {error_message}"))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .fill(theme.sunken)
        .border(1.0, theme.warning.alpha(0.45))
        .radius(6.0)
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
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use rune::{Cx, Env, Runtime};

    use super::*;

    fn settle_store(store: &MermaidStore) {
        let start = Instant::now();
        while !store.is_settled() {
            store.poll();
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "MermaidStore did not settle in time"
            );
            thread::sleep(Duration::from_millis(5));
        }
        store.poll();
    }

    #[test]
    fn language_detector_matches_mermaid_case_insensitively() {
        assert!(is_mermaid_language("mermaid"));
        assert!(is_mermaid_language("Mermaid title=\"Flow\""));
        assert!(is_mermaid_language("  MERMAID  "));
        assert!(!is_mermaid_language("rust"));
        assert!(!is_mermaid_language(""));
    }

    #[test]
    fn renders_multiple_mermaid_families_asynchronously_and_caches_ready_status() {
        let store = MermaidStore::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        store.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });
        let theme = WorkbenchTheme::new(false);
        let samples = [
            "flowchart TD\n  A[开始] --> B[结束 🙂]",
            "sequenceDiagram\n  Alice->>Bob: 你好\n  Bob-->>Alice: 收到",
            "stateDiagram-v2\n  [*] --> Active\n  Active --> [*]",
            "pie title Languages\n  \"Rust\" : 70\n  \"Other\" : 30",
        ];
        for (idx, src) in samples.iter().enumerate() {
            let _el = store.render_card(&format!("m-{idx}"), src, theme, 640.0);
        }
        settle_store(&store);
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        for (idx, src) in samples.iter().enumerate() {
            assert!(
                matches!(
                    store.cached_status(src, theme, 640.0),
                    Some(MermaidStatus::Ready { .. })
                ),
                "expected Ready for sample {idx}: {src}"
            );
        }
        assert_eq!(store.cached_len(), samples.len());
        assert!(store.resident_bytes() > 0);
    }

    #[test]
    fn invalid_empty_and_oversized_sources_produce_error_fallback_cards() {
        let store = MermaidStore::new();
        let theme = WorkbenchTheme::new(true);

        let _ = store.render_card("bad", "notARealDiagram\n  a --> b", theme, 640.0);
        settle_store(&store);
        assert!(matches!(
            store.cached_status("notARealDiagram\n  a --> b", theme, 640.0),
            Some(MermaidStatus::Failed(msg)) if msg.contains("unsupported")
        ));

        let _ = store.render_card("empty", "   \n  ", theme, 640.0);
        assert!(matches!(
            store.cached_status("   \n  ", theme, 640.0),
            Some(MermaidStatus::Failed(_))
        ));

        let huge = format!(
            "flowchart TD\n{}",
            "  A --> B\n".repeat(MAX_SOURCE_BYTES / 8)
        );
        assert!(huge.len() > MAX_SOURCE_BYTES);
        let _ = store.render_card("huge", &huge, theme, 640.0);
        assert!(matches!(
            store.cached_status(&huge, theme, 640.0),
            Some(MermaidStatus::Failed(msg)) if msg.contains("maximum supported size")
        ));
    }

    #[test]
    fn sync_epoch_and_clear_evict_cached_outcomes() {
        let store = MermaidStore::new();
        let theme = WorkbenchTheme::new(false);
        let src = "flowchart LR\n  A --> B";
        let _ = store.render_card("m", src, theme, 640.0);
        settle_store(&store);
        assert_eq!(store.cached_len(), 1);
        store.sync_epoch(5);
        assert_eq!(store.cached_len(), 0);
        assert_eq!(store.resident_bytes(), 0);
        let _ = store.render_card("m", src, theme, 640.0);
        settle_store(&store);
        assert_eq!(store.cached_len(), 1);
        store.clear();
        assert_eq!(store.cached_len(), 0);
        assert_eq!(store.resident_bytes(), 0);
    }

    #[test]
    fn wide_mermaid_diagram_mounts_zoom_pan_controls_in_headless_runtime() {
        struct App {
            store: MermaidStore,
            zooms: MermaidZoomMap,
            source: String,
        }
        fn view(s: &App, _cx: &mut Cx<App>) -> El {
            s.store.render_zoomable_card(
                "wide-flow",
                &s.source,
                WorkbenchTheme::new(false),
                320.0,
                s.zooms.get("wide-flow"),
                |app: &mut App| app.zooms.get_mut("wide-flow"),
            )
        }

        let wide_src = "flowchart LR\n  A[Stage One Long Title] --> B[Stage Two Long Title] --> C[Stage Three Long Title] --> D[Stage Four Long Title] --> E[Stage Five Long Title]";
        let mut rt = Runtime::new(
            App {
                store: MermaidStore::new(),
                zooms: MermaidZoomMap::new(),
                source: wide_src.to_owned(),
            },
            view,
            (400.0, 400.0),
            Env::new(false, 1.0),
        );
        // First frame enqueues off-thread work and mounts the lightweight placeholder.
        rt.frame(0.0);
        settle_store(&rt.state.store);
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|el| el.label.as_deref() == Some("Zoom in diagram")),
            "wide diagram mounts interactive ZoomPan toolbar controls once settled"
        );
    }

    #[test]
    fn complex_mermaid_batch_does_not_block_main_thread_view_pass() {
        let store = MermaidStore::new();
        let theme = WorkbenchTheme::new(false);
        let diagrams: Vec<String> = (0..12)
            .map(|i| {
                format!(
                    "flowchart TD\n  S{i}[Start {i}] --> A{i}[Parse] --> B{i}[Layout]\n  B{i} --> C{i}[Paint]\n  B{i} --> D{i}[Cache]\n  C{i} --> E{i}[Done]\n  D{i} --> E{i}"
                )
            })
            .collect();

        // Enqueueing 12 complex diagrams during a scroll frame must stay non-blocking.
        let t0 = Instant::now();
        for (idx, src) in diagrams.iter().enumerate() {
            let _ = store.render_card(&format!("batch-{idx}"), src, theme, 640.0);
        }
        let main_thread_elapsed = t0.elapsed();
        assert!(
            main_thread_elapsed < Duration::from_millis(50),
            "main-thread Mermaid scheduling took too long: {main_thread_elapsed:?}"
        );

        // Background workers complete all diagrams and populate the bounded cache.
        settle_store(&store);
        assert_eq!(store.cached_len(), diagrams.len());
    }

    #[test]
    fn clear_while_in_flight_allows_same_key_rerender_to_settle_and_wake() {
        let budget = RichIslandMemoryBudget::new(16 * 1024 * 1024);
        let store = MermaidStore::with_budget(&budget);
        let wakes = Arc::new(AtomicUsize::new(0));
        store.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        let theme = WorkbenchTheme::new(false);
        let src = "flowchart LR\n  A[Alpha] --> B[Beta] --> C[Gamma]";
        let viewport_w = sanitize_viewport_width(640.0);

        // Deterministically simulate an active generation-G worker currently in flight for `key`.
        let stale_gen = {
            let mut inner = lock(&store.shared.inner);
            let stale_gen = inner.generation;
            let key = MermaidKey::new(src.trim(), theme, viewport_w, inner.epoch);
            inner.in_flight.insert((stale_gen, key));
            stale_gen
        };

        // Calling clear() bumps generation to G+1 while leaving old (G, key) in flight.
        store.clear();
        assert_eq!(
            store.cached_status(src, theme, 640.0),
            None,
            "stale-generation in-flight job must not falsely report Pending after clear()"
        );

        // Immediately requesting the exact same source/theme/width must enqueue a G+1 job.
        let _ = store.render_card("same-key", src, theme, 640.0);
        assert_eq!(
            store.cached_status(src, theme, 640.0),
            Some(MermaidStatus::Pending)
        );

        // Wait for the real G+1 worker to complete and commit.
        let start = Instant::now();
        loop {
            store.poll();
            if matches!(
                store.cached_status(src, theme, 640.0),
                Some(MermaidStatus::Ready { .. })
            ) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "same-key rerender after clear() stuck in Pending"
            );
            thread::sleep(Duration::from_millis(2));
        }
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert_eq!(budget.snapshot().mermaid_bytes, store.resident_bytes());
        assert!(store.resident_bytes() > 0);

        // Simulate the old G worker finally draining and removing its (stale_gen, key) entry.
        {
            let mut inner = lock(&store.shared.inner);
            let key = MermaidKey::new(src.trim(), theme, viewport_w, inner.epoch);
            assert!(inner.in_flight.remove(&(stale_gen, key)));
        }
        assert!(store.is_settled());
        assert!(matches!(
            store.cached_status(src, theme, 640.0),
            Some(MermaidStatus::Ready { .. })
        ));
        assert_eq!(budget.snapshot().mermaid_bytes, store.resident_bytes());

        // Real concurrent multi-clear + same-key + changed-theme rerender stress check.
        let _ = store.render_card("c1", src, theme, 640.0);
        store.clear();
        let _ = store.render_card("c2", src, theme, 640.0);
        store.clear();
        let dark = WorkbenchTheme::new(true);
        let _ = store.render_card("c3", src, theme, 640.0);
        let _ = store.render_card("c4", src, dark, 480.0);
        settle_store(&store);
        assert!(matches!(
            store.cached_status(src, theme, 640.0),
            Some(MermaidStatus::Ready { .. })
        ));
        assert!(matches!(
            store.cached_status(src, dark, 480.0),
            Some(MermaidStatus::Ready { .. })
        ));
        assert_eq!(budget.snapshot().mermaid_bytes, store.resident_bytes());
    }

    #[test]
    fn mermaid_zoom_map_lifecycle_prunes_docs_panes_offsets_and_bounds_capacity() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("d1.md"), "# D1\n").unwrap();
        std::fs::write(dir.path().join("d2.md"), "# D2\n").unwrap();
        let mut ws = pica_workspace::WorkspaceSession::open(
            dir.path(),
            pica_workspace::WorkspaceConfig::default(),
        )
        .unwrap();
        let doc1 = ws.open_document(&ws.resolve("d1.md").unwrap()).unwrap();
        let doc2 = ws.open_document(&ws.resolve("d2.md").unwrap()).unwrap();
        let pane_a = ws.document_mut(doc1).unwrap().attach_pane();
        let pane_b = ws.document_mut(doc1).unwrap().attach_pane();
        let pane_c = ws.document_mut(doc2).unwrap().attach_pane();

        let mut zooms = MermaidZoomMap::new();

        // Same document split across two panes gets independent keys & zoom states.
        let _ = zooms.get_mut_for(doc1, pane_a, 42);
        let _ = zooms.get_mut_for(doc1, pane_b, 42);
        let _ = zooms.get_mut_for(doc2, pane_c, 100);
        assert_eq!(zooms.len(), 3);
        let k_a = MermaidZoomMap::diagram_key(doc1, pane_a, 42);
        let k_b = MermaidZoomMap::diagram_key(doc1, pane_b, 42);
        assert_ne!(k_a, k_b);
        assert!(k_a.starts_with("mermaid-"));
        assert!(zooms.get(&k_a).is_some());
        assert!(zooms.get(&k_b).is_some());

        // Closing one split pane removes only that pane's entry, preserving sibling & other docs.
        assert_eq!(zooms.remove_pane(doc1, pane_a), 1);
        assert!(zooms.get(&k_a).is_none());
        assert!(zooms.get(&k_b).is_some());
        assert_eq!(zooms.len(), 2);

        // Closing doc1 removes remaining doc1 state while leaving doc2 untouched.
        assert_eq!(zooms.remove_document(doc1), 1);
        assert!(!zooms.has_document(doc1));
        assert!(zooms.has_document(doc2));
        assert_eq!(zooms.len(), 1);

        // Offset pruning removes shifted/deleted diagram offsets for doc2.
        let _ = zooms.get_mut_for(doc2, pane_c, 250);
        assert_eq!(zooms.len(), 2);
        let live: HashSet<usize> = [250].into_iter().collect();
        assert_eq!(zooms.prune_document_offsets(doc2, &live), 1);
        assert_eq!(zooms.len(), 1);
        assert!(
            zooms
                .get(&MermaidZoomMap::diagram_key(doc2, pane_c, 250))
                .is_some()
        );

        // Capacity bound prevents unbounded retention even under synthetic churn.
        for i in 0..(MAX_ZOOM_ENTRIES + 24) {
            let _ = zooms.get_mut_for(doc2, pane_c, i + 1000);
        }
        assert!(zooms.len() <= MAX_ZOOM_ENTRIES);
    }
}
