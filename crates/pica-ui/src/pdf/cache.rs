//! Bounded page raster cache and stale-result protection.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{Context, RenderImage};
use image::{Frame, RgbaImage};
use pica_pdf::PdfDocument;

use super::PdfView;

const MAX_CACHE_BYTES: usize = 128 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 32;
const MAX_IN_FLIGHT: usize = 8;
/// What one frame may ask for, leaving room for stale fallbacks.
pub(super) const FRAME_BUDGET_BYTES: usize = MAX_CACHE_BYTES / 4 * 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct CacheKey {
    pub(super) generation: u64,
    pub(super) page: usize,
    scale_bits: u32,
}

impl CacheKey {
    pub(super) fn new(generation: u64, page: usize, scale: f32) -> Self {
        Self {
            generation,
            page,
            scale_bits: scale.to_bits(),
        }
    }
}

pub(super) struct PdfBitmap {
    pub(super) image: Arc<RenderImage>,
    cost: usize,
}

type Cached = Result<Arc<PdfBitmap>, Arc<str>>;

struct Entry {
    value: Cached,
    used: u64,
}

/// A per-view LRU. Entries from another file generation are never returned.
pub(super) struct PdfCache {
    entries: HashMap<CacheKey, Entry>,
    in_flight: HashSet<CacheKey>,
    pinned: HashSet<CacheKey>,
    generation: u64,
    clock: u64,
}

impl PdfCache {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            in_flight: HashSet::new(),
            pinned: HashSet::new(),
            generation: 0,
            clock: 0,
        }
    }

    pub(super) fn reset(&mut self, generation: u64) {
        self.generation = generation;
        self.entries.clear();
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Marks the keys the current frame needs; eviction never removes them.
    pub(super) fn pin(&mut self, keys: impl IntoIterator<Item = CacheKey>) {
        self.pinned = keys.into_iter().collect();
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    pub(super) fn get(&mut self, key: CacheKey) -> Option<Cached> {
        if key.generation != self.generation {
            return None;
        }
        let used = self.tick();
        let entry = self.entries.get_mut(&key)?;
        entry.used = used;
        Some(entry.value.clone())
    }

    /// A previous scale of the same file generation and page can be stretched
    /// while the sharp raster is pending.
    pub(super) fn fallback(&mut self, generation: u64, page: usize) -> Option<Arc<PdfBitmap>> {
        let key = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                key.generation == generation && key.page == page && entry.value.is_ok()
            })
            .max_by_key(|(key, entry)| (entry.used, key.scale_bits))
            .map(|(key, _)| *key)?;
        match self.get(key) {
            Some(Ok(image)) => Some(image),
            _ => None,
        }
    }

    /// Starts at most eight jobs per view. A `false` result simply leaves a
    /// placeholder; the next frame can request the page again.
    pub(super) fn mark_loading(&mut self, key: CacheKey) -> bool {
        if key.generation != self.generation
            || self.entries.contains_key(&key)
            || self.in_flight.contains(&key)
            || self.in_flight.len() >= MAX_IN_FLIGHT
        {
            return false;
        }
        self.in_flight.insert(key)
    }

    pub(super) fn complete(
        &mut self,
        key: CacheKey,
        outcome: Result<PdfBitmap, String>,
        cx: &mut Context<PdfView>,
    ) {
        if self.finish(key, outcome) {
            cx.notify();
        }
    }

    /// Records a worker result and returns whether the visible cache changed.
    fn finish(&mut self, key: CacheKey, outcome: Result<PdfBitmap, String>) -> bool {
        self.in_flight.remove(&key);
        if key.generation != self.generation {
            return false;
        }
        let value = match outcome {
            Ok(bitmap) => Ok(Arc::new(bitmap)),
            Err(error) => Err(Arc::from(error)),
        };
        let used = self.tick();
        self.entries.insert(key, Entry { value, used });
        self.evict_to_budget();
        true
    }

    fn evict_to_budget(&mut self) {
        let mut bytes = self
            .entries
            .values()
            .filter_map(|entry| entry.value.as_ref().ok().map(|image| image.cost))
            .sum::<usize>();
        while self.entries.len() > MAX_CACHE_ENTRIES || bytes > MAX_CACHE_BYTES {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(key, _)| !self.pinned.contains(key))
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest)
                && let Ok(image) = removed.value
            {
                bytes = bytes.saturating_sub(image.cost);
            }
        }
    }
}

pub(super) fn rasterise(
    document: &PdfDocument,
    page: usize,
    scale: f32,
) -> Result<PdfBitmap, String> {
    let raster = document
        .render_page(page, scale)
        .map_err(|error| error.to_string())?;
    let mut bytes = (*raster.pixels).clone();
    // PDF pages are rendered over opaque white. Swapping RGBA to BGRA is
    // therefore also the required premultiplied conversion for GPUI.
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let image = RgbaImage::from_raw(raster.width, raster.height, bytes)
        .ok_or_else(|| "invalid PDF raster dimensions".to_owned())?;
    let cost = image.as_raw().len();
    Ok(PdfBitmap {
        image: Arc::new(RenderImage::new(vec![Frame::new(image)])),
        cost,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(cost: usize) -> PdfBitmap {
        let image = RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        PdfBitmap {
            image: Arc::new(RenderImage::new(vec![Frame::new(image)])),
            cost,
        }
    }

    #[test]
    fn raster_jobs_are_single_flight_and_bounded() {
        let mut cache = PdfCache::new();
        cache.reset(1);
        let first = CacheKey::new(1, 0, 1.0);
        assert!(cache.mark_loading(first));
        assert!(!cache.mark_loading(first));
        for page in 1..MAX_IN_FLIGHT {
            assert!(cache.mark_loading(CacheKey::new(1, page, 1.0)));
        }
        let next = CacheKey::new(1, MAX_IN_FLIGHT, 1.0);
        assert!(!cache.mark_loading(next));
        assert!(cache.finish(first, Err("failed".to_owned())));
        assert!(cache.mark_loading(next));
        assert!(cache.get(first).is_some_and(|result| result.is_err()));
        assert!(!cache.mark_loading(first));
    }

    #[test]
    fn stale_completions_cannot_replace_the_new_file_generation() {
        let mut cache = PdfCache::new();
        let old = CacheKey::new(1, 0, 1.0);
        cache.reset(1);
        assert!(cache.mark_loading(old));
        cache.reset(2);
        let current = CacheKey::new(2, 0, 2.0);
        assert!(cache.mark_loading(current));
        assert!(!cache.finish(old, Ok(bitmap(4))));
        assert!(cache.finish(current, Ok(bitmap(4))));
        assert!(cache.get(old).is_none());
        assert!(cache.get(current).is_some_and(|result| result.is_ok()));
    }

    #[test]
    fn pinned_entries_survive_eviction_even_over_budget() {
        let mut cache = PdfCache::new();
        cache.reset(1);
        let pinned: Vec<_> = (0..4).map(|page| CacheKey::new(1, page, 1.0)).collect();
        cache.pin(pinned.iter().copied());
        for key in &pinned {
            assert!(cache.finish(*key, Ok(bitmap(MAX_CACHE_BYTES / 2))));
        }
        let stale = CacheKey::new(1, 9, 0.5);
        assert!(cache.finish(stale, Ok(bitmap(4))));
        for key in &pinned {
            assert!(cache.get(*key).is_some(), "{key:?} is needed by the frame");
        }
        assert!(cache.get(stale).is_none(), "unpinned entries go first");
    }

    #[test]
    fn lru_eviction_obeys_entry_and_byte_budgets() {
        let mut cache = PdfCache::new();
        cache.reset(1);
        for page in 0..=MAX_CACHE_ENTRIES {
            let key = CacheKey::new(1, page, 1.0);
            assert!(cache.finish(key, Ok(bitmap(4))));
        }
        assert_eq!(cache.entries.len(), MAX_CACHE_ENTRIES);
        assert!(cache.get(CacheKey::new(1, 0, 1.0)).is_none());

        cache.reset(2);
        let large = CacheKey::new(2, 0, 1.0);
        let small = CacheKey::new(2, 1, 1.0);
        assert!(cache.finish(large, Ok(bitmap(MAX_CACHE_BYTES))));
        assert!(cache.finish(small, Ok(bitmap(4))));
        assert!(cache.get(large).is_none());
        assert!(cache.get(small).is_some());
    }
}
