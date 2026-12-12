use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pica_pdf::PdfDocument;
use rune::{Image, ImageCache, Pixels, Waker};

use crate::async_slot::EventChannel;
use crate::rich_islands::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};

use super::{MAX_CACHE_ENTRIES, MAX_IN_FLIGHT_RASTERS, MAX_RASTER_BYTES};

/// Cache key fencing rasterised pages by document generation, zoom generation, page, and scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RasterKey {
    /// Generation incremented whenever a document reloads or changes.
    pub(crate) doc_generation: u64,
    /// Generation incremented whenever zoom/scale changes.
    pub(crate) zoom_generation: u64,
    /// Zero-based page index.
    pub(crate) page: usize,
    scale_bits: u32,
}

impl RasterKey {
    /// Builds a raster cache key.
    #[must_use]
    pub(crate) fn new(doc_generation: u64, zoom_generation: u64, page: usize, scale: f32) -> Self {
        Self {
            doc_generation,
            zoom_generation,
            page,
            scale_bits: scale.to_bits(),
        }
    }
}

struct RasterEntry {
    image: Option<Image>,
    bytes: usize,
    used: u64,
}

struct RasterMessage {
    key: RasterKey,
    evict_generation: u64,
    outcome: Result<(Image, usize), String>,
}

/// Bounded byte-budget LRU raster cache uploading `pica_pdf::RasterPage` RGBA buffers into
/// `rune::ImageCache::rgba` on background workers, with document, zoom, and eviction generation fencing.
pub(crate) struct PdfPageCache {
    image_cache: Arc<ImageCache>,
    entries: HashMap<RasterKey, RasterEntry>,
    in_flight: HashSet<RasterKey>,
    pinned: HashSet<RasterKey>,
    doc_generation: u64,
    zoom_generation: u64,
    evict_generation: u64,
    evict_fence: Arc<AtomicU64>,
    clock: u64,
    total_bytes: usize,
    max_bytes: usize,
    budget: Option<BudgetAccount>,
    rasters: EventChannel<RasterMessage>,
}

impl Default for PdfPageCache {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfPageCache {
    /// Creates a cache with the default [`MAX_RASTER_BYTES`] (64 MiB) budget.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_budget(MAX_RASTER_BYTES)
    }

    /// Creates a cache with a custom byte budget.
    #[must_use]
    pub(crate) fn with_budget(max_bytes: usize) -> Self {
        let noop_waker: Waker = Arc::new(|| {});
        Self {
            image_cache: Arc::new(ImageCache::new(noop_waker)),
            entries: HashMap::new(),
            in_flight: HashSet::new(),
            pinned: HashSet::new(),
            doc_generation: 0,
            zoom_generation: 0,
            evict_generation: 0,
            evict_fence: Arc::new(AtomicU64::new(0)),
            clock: 0,
            total_bytes: 0,
            max_bytes: max_bytes.max(1),
            budget: None,
            rasters: EventChannel::new(),
        }
    }

    /// Connects this PDF page cache to the shared process-wide [`RichIslandMemoryBudget`].
    pub(crate) fn attach_memory_budget(&mut self, budget: &RichIslandMemoryBudget) {
        let account = budget.register(CacheKind::Pdf);
        account.set_bytes(self.total_bytes);
        self.budget = Some(account);
        self.evict_to_budget();
    }

    /// Installs the Rune runtime waker for both worker notifications and `ImageCache::rgba`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.image_cache = Arc::new(ImageCache::new(Arc::clone(&waker)));
        self.rasters.install_waker(waker);
    }

    /// Current document generation fence.
    #[must_use]
    pub(crate) fn doc_generation(&self) -> u64 {
        self.doc_generation
    }

    /// Current zoom/scale generation fence.
    #[must_use]
    pub(crate) fn zoom_generation(&self) -> u64 {
        self.zoom_generation
    }

    /// Current hide/eviction lifecycle fence.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn evict_generation(&self) -> u64 {
        self.evict_generation
    }

    /// Total cached RGBA bytes currently retained.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Number of cached raster entries.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Number of in-flight raster worker jobs.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }

    /// Resets the cache for a new or reloaded document, dropping all prior entries and fencing
    /// out stale in-flight workers.
    pub(crate) fn reset_document(&mut self, doc_generation: u64) {
        self.doc_generation = doc_generation;
        self.zoom_generation = 0;
        self.evict_generation = self.evict_generation.wrapping_add(1);
        self.evict_fence
            .store(self.evict_generation, Ordering::Release);
        self.entries.clear();
        self.in_flight.clear();
        self.pinned.clear();
        self.total_bytes = 0;
        if let Some(budget) = &self.budget {
            budget.set_bytes(0);
        }
    }

    /// Advances the zoom generation fence when zoom or display scale changes, discarding stale
    /// in-flight rasters while allowing existing same-document pages as temporary fallbacks.
    pub(crate) fn invalidate_zoom(&mut self) {
        self.zoom_generation = self.zoom_generation.wrapping_add(1);
        self.in_flight.clear();
        self.pinned.clear();
    }

    /// Evicts all cached rasters and advances the lifecycle fence (for example when the PDF
    /// tab becomes hidden) so stale in-flight worker completions cannot refill the cache.
    pub(crate) fn evict_all(&mut self) {
        self.evict_generation = self.evict_generation.wrapping_add(1);
        self.evict_fence
            .store(self.evict_generation, Ordering::Release);
        self.entries.clear();
        self.in_flight.clear();
        self.pinned.clear();
        self.total_bytes = 0;
        if let Some(budget) = &self.budget {
            budget.set_bytes(0);
        }
    }

    /// Marks the active frame's keys so LRU eviction never removes currently visible pages.
    pub(crate) fn pin(&mut self, keys: impl IntoIterator<Item = RasterKey>) {
        self.pinned = keys.into_iter().collect();
    }

    /// Returns the Rune [`Pixels`] handle for `page` at `scale`, falling back to the most recent
    /// raster of the same document generation while a sharper zoom raster is in flight.
    #[must_use]
    pub(crate) fn pixels_for(&self, page: usize, scale: f32) -> Option<&Pixels> {
        let exact = RasterKey::new(self.doc_generation, self.zoom_generation, page, scale);
        if let Some(image) = self.entries.get(&exact).and_then(|e| e.image.as_ref()) {
            return Some(image.pixels());
        }
        self.entries
            .iter()
            .filter(|(k, e)| {
                k.doc_generation == self.doc_generation && k.page == page && e.image.is_some()
            })
            .max_by_key(|(k, e)| (e.used, k.scale_bits))
            .and_then(|(_, e)| e.image.as_ref().map(Image::pixels))
    }

    /// Whether an exact cached entry (success or error) exists for `page` at `scale`.
    #[must_use]
    pub(crate) fn has_exact(&self, page: usize, scale: f32) -> bool {
        let key = RasterKey::new(self.doc_generation, self.zoom_generation, page, scale);
        self.entries.contains_key(&key)
    }

    /// Touches an existing entry to refresh its LRU recency.
    pub(crate) fn touch(&mut self, key: RasterKey) {
        if self.entries.contains_key(&key) {
            let used = self.tick();
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.used = used;
            }
        }
    }

    /// Spawns a background raster job via `rune::task::spawn`, uploading the rendered RGBA buffer
    /// directly into `rune::ImageCache::rgba`.
    pub(crate) fn request_page(
        &mut self,
        document: Arc<PdfDocument>,
        page: usize,
        scale: f32,
    ) -> bool {
        let key = RasterKey::new(self.doc_generation, self.zoom_generation, page, scale);
        if !self.mark_loading(key) {
            return false;
        }
        let image_cache = Arc::clone(&self.image_cache);
        let evict_generation = self.evict_generation;
        let evict_fence = Arc::clone(&self.evict_fence);
        let spawned = self
            .rasters
            .spawn_with_sender("pica-pdf-raster", move |sender| {
                if evict_fence.load(Ordering::Acquire) != evict_generation {
                    return;
                }
                let outcome = match document.render_page(page, scale) {
                    Ok(raster) => {
                        if evict_fence.load(Ordering::Acquire) != evict_generation {
                            return;
                        }
                        let cost = raster.cost();
                        let rgba: Arc<[u8]> = match Arc::try_unwrap(raster.pixels) {
                            Ok(vec) => Arc::from(vec),
                            Err(shared) => Arc::from(shared.as_slice()),
                        };
                        let image = image_cache.rgba(raster.width, raster.height, rgba);
                        Ok((image, cost))
                    }
                    Err(err) => Err(err.to_string()),
                };
                if evict_fence.load(Ordering::Acquire) != evict_generation {
                    return;
                }
                let _ = sender.send(RasterMessage {
                    key,
                    evict_generation,
                    outcome,
                });
            });
        if spawned.is_err() {
            self.in_flight.remove(&key);
            return false;
        }
        true
    }

    fn mark_loading(&mut self, key: RasterKey) -> bool {
        if key.doc_generation != self.doc_generation
            || key.zoom_generation != self.zoom_generation
            || self.entries.contains_key(&key)
            || self.in_flight.contains(&key)
            || self.in_flight.len() >= MAX_IN_FLIGHT_RASTERS
        {
            return false;
        }
        self.in_flight.insert(key)
    }

    /// Drains finished worker completions into the LRU cache; returns `true` if state changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Some(msg) = self.rasters.try_recv() {
            if self.finish_for_generation(msg.key, msg.evict_generation, msg.outcome) {
                changed = true;
            }
        }
        changed
    }

    /// Records a raster completion subject to eviction, document, and zoom generation fencing.
    pub(crate) fn finish_for_generation(
        &mut self,
        key: RasterKey,
        evict_generation: u64,
        outcome: Result<(Image, usize), String>,
    ) -> bool {
        if evict_generation != self.evict_generation {
            return false;
        }
        self.finish(key, outcome)
    }

    /// Records a raster completion subject to document/zoom generation fencing and LRU eviction.
    pub(crate) fn finish(
        &mut self,
        key: RasterKey,
        outcome: Result<(Image, usize), String>,
    ) -> bool {
        self.in_flight.remove(&key);
        if key.doc_generation != self.doc_generation || key.zoom_generation != self.zoom_generation
        {
            return false;
        }
        let used = self.tick();
        let entry = match outcome {
            Ok((image, bytes)) => RasterEntry {
                image: Some(image),
                bytes,
                used,
            },
            Err(_) => RasterEntry {
                image: None,
                bytes: 0,
                used,
            },
        };
        let added_bytes = entry.bytes;
        if let Some(prev) = self.entries.insert(key, entry) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(added_bytes);
        self.evict_to_budget();
        true
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn evict_to_budget(&mut self) {
        let effective_max = self.budget.as_ref().map_or(self.max_bytes, |account| {
            account.effective_limit(self.max_bytes)
        });
        while self.entries.len() > MAX_CACHE_ENTRIES || self.total_bytes > effective_max {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(k, _)| !self.pinned.contains(k))
                .min_by_key(|(_, entry)| entry.used)
                .map(|(k, _)| *k)
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
        if let Some(budget) = &self.budget {
            budget.set_bytes(self.total_bytes);
        }
    }
}
