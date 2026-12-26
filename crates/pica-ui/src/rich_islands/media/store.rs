//! Multi-window media island cache, wanted-scope tracking, and lifecycle APIs.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

use pica_buffer::Revision;
use pica_media::MediaKind;
use pica_workspace::MediaFiles;
use rune::{Image, ImageCache, Pixels, Waker};

use crate::rich_islands::async_store::{WakerSlot, lock};
use crate::rich_islands::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use crate::rich_islands::svg_raster::RasterizedSvg;

use super::detect::*;
use super::fetch::*;
use super::player::*;
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct MediaKey {
    pub(super) document: String,
    pub(super) destination: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct WantedScope {
    pub(super) window: String,
    pub(super) document: String,
}

pub(super) struct Entry {
    pub(super) generation: u64,
    pub(super) requested_at: Revision,
    pub(super) size_pt: f32,
    pub(super) state: EntryState,
    pub(super) upgrade: Option<UpgradeState>,
    pub(super) needs_commit: bool,
    pub(super) last_used: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlayerObservedState {
    pub(super) loading: bool,
    pub(super) playing: bool,
    pub(super) failed: Option<String>,
    pub(super) natural_size: Option<(u32, u32)>,
    pub(super) duration_ms: Option<u64>,
}

impl PlayerObservedState {
    pub(super) fn capture(player: &EmbeddedPlayer) -> Self {
        Self {
            loading: player.is_loading(),
            playing: player.is_playing(),
            failed: player.failure(),
            natural_size: player.natural_size(),
            duration_ms: player
                .duration()
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        }
    }
}

pub(super) enum UpgradeState {
    Pending,
    FetchedImage {
        bytes: Arc<[u8]>,
        is_svg: bool,
    },
    DecodingImage {
        image: Image,
        source_bytes: Option<Arc<[u8]>>,
        static_fallback: bool,
    },
    RasterizingSvg,
    RasterizedSvg {
        result: Option<Result<RasterizedSvg, String>>,
    },
}

pub(super) enum EntryState {
    Pending,
    FetchedImage {
        bytes: Arc<[u8]>,
        is_svg: bool,
    },
    DecodingImage {
        image: Image,
        source_bytes: Option<Arc<[u8]>>,
        static_fallback: bool,
    },
    RasterizingSvg,
    RasterizedSvg {
        result: Option<Result<RasterizedSvg, String>>,
    },
    ImageReady {
        pixels: Pixels,
        size: [u32; 2],
        cost: usize,
        static_fallback: bool,
        #[cfg(test)]
        frame_count: usize,
    },
    PlayerReady {
        player: EmbeddedPlayer,
        observed: PlayerObservedState,
    },
    Failed {
        message: String,
        kind: Option<MediaKind>,
    },
}

impl EntryState {
    pub(super) fn stop_if_player(&self) {
        if let Self::PlayerReady { player, .. } = self {
            player.stop();
        }
    }
}

pub(super) enum FetchedOutcome {
    ImageBytes {
        bytes: Arc<[u8]>,
        is_svg: bool,
        natural_size: Option<[u32; 2]>,
    },
    Player(EmbeddedPlayer),
    Failed {
        message: String,
        kind: Option<MediaKind>,
    },
}

pub(super) struct FetchJob {
    pub(super) key: MediaKey,
    pub(super) media: MediaFiles,
    pub(super) generation: u64,
    pub(super) waker: Waker,
    pub(super) silent_audio: bool,
}

pub(super) struct SvgRasterJob {
    pub(super) key: MediaKey,
    pub(super) generation: u64,
    pub(super) bytes: Arc<[u8]>,
    pub(super) size_pt: f32,
    pub(super) scale: f32,
    pub(super) is_upgrade: bool,
    pub(super) store: MediaIslandStore,
}

pub(super) struct MediaInner {
    pub(super) slots: BTreeMap<MediaKey, Entry>,
    pub(super) wanted: BTreeMap<WantedScope, BTreeSet<MediaKey>>,
    pub(super) revisions: BTreeMap<String, Revision>,
    /// Persistent natural `[width, height]` pixel dimensions discovered from
    /// fast image headers or completed decodes (retained across scroll eviction
    /// so skeletons & virtualized row estimates keep zero layout shift).
    pub(super) dimensions: BTreeMap<MediaKey, [u32; 2]>,
    pub(super) probed_dims_docs: BTreeMap<String, Revision>,
    pub(super) dimensions_epoch: u64,
    pub(super) queued_fetches: VecDeque<FetchJob>,
    pub(super) in_flight_fetches: usize,
    pub(super) generation: u64,
    pub(super) clock: u64,
    pub(super) last_player_tick: f64,
    pub(super) pending_commit: bool,
}

pub(super) struct MediaShared {
    pub(super) inner: Mutex<MediaInner>,
    pub(super) image_cache: ImageCache,
    pub(super) waker: WakerSlot,
    pub(super) proxy_waker: Waker,
    pub(super) budget: BudgetAccount,
    pub(super) silent_audio: bool,
    pub(super) max_decoded_bytes: usize,
}

/// Multi-window-safe async cache for bounded local images and embedded audio/video players.
#[derive(Clone)]
pub(crate) struct MediaIslandStore {
    pub(super) shared: Arc<MediaShared>,
}

impl Default for MediaIslandStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaIslandStore {
    /// Creates an empty media store with its own standalone memory budget.
    #[must_use]
    pub(crate) fn new() -> Self {
        let budget = RichIslandMemoryBudget::default();
        Self::create(false, MAX_DECODED_BYTES, &budget)
    }

    /// Creates an empty media store registered against `budget`.
    #[must_use]
    pub(crate) fn with_budget(budget: &RichIslandMemoryBudget) -> Self {
        Self::create(false, MAX_DECODED_BYTES, budget)
    }

    #[cfg(test)]
    pub(crate) fn new_silent_for_test() -> Self {
        let budget = RichIslandMemoryBudget::default();
        Self::create(true, MAX_DECODED_BYTES, &budget)
    }

    #[cfg(test)]
    pub(crate) fn new_silent_with_budget_for_test(budget: &RichIslandMemoryBudget) -> Self {
        Self::create(true, MAX_DECODED_BYTES, budget)
    }

    #[cfg(test)]
    pub(crate) fn with_budget_for_test(max_decoded_bytes: usize) -> Self {
        let budget = RichIslandMemoryBudget::new(max_decoded_bytes);
        Self::create(true, max_decoded_bytes, &budget)
    }

    pub(super) fn create(
        silent_audio: bool,
        max_decoded_bytes: usize,
        budget: &RichIslandMemoryBudget,
    ) -> Self {
        let waker = WakerSlot::new();
        let proxy_waker = waker.proxy_waker();
        Self {
            shared: Arc::new(MediaShared {
                inner: Mutex::new(MediaInner {
                    slots: BTreeMap::new(),
                    wanted: BTreeMap::new(),
                    revisions: BTreeMap::new(),
                    dimensions: BTreeMap::new(),
                    probed_dims_docs: BTreeMap::new(),
                    dimensions_epoch: 0,
                    queued_fetches: VecDeque::new(),
                    in_flight_fetches: 0,
                    generation: 0,
                    clock: 0,
                    last_player_tick: 0.0,
                    pending_commit: false,
                }),
                image_cache: ImageCache::new(proxy_waker.clone()),
                waker,
                proxy_waker,
                budget: budget.register(CacheKind::Media),
                silent_audio,
                max_decoded_bytes,
            }),
        }
    }

    /// Returns total decoded RGBA bytes currently retained across ready image slots.
    #[must_use]
    pub(crate) fn resident_bytes(&self) -> usize {
        let inner = lock(&self.shared.inner);
        inner.slots.values().fold(0_usize, |acc, entry| {
            if let EntryState::ImageReady { cost, .. } = &entry.state {
                acc.saturating_add(*cost)
            } else {
                acc
            }
        })
    }

    /// Evicts oldest ready image slots (preferring un-wanted slots first) until
    /// decoded RGBA bytes are at or below `max_bytes`, returning evicted bytes.
    pub(crate) fn trim_to_bytes(&self, max_bytes: usize) -> usize {
        let (evicted, remaining) = {
            let mut inner = lock(&self.shared.inner);
            evict_ready_images_to_budget(&mut inner, max_bytes)
        };
        self.shared.budget.set_bytes(remaining);
        evicted
    }

    /// Returns the cached natural pixel dimensions `[width, height]` of an image
    /// destination in `document`, discovered from its header or prior decode.
    #[must_use]
    pub(crate) fn known_size(&self, document: &str, destination: &str) -> Option<[u32; 2]> {
        let key = MediaKey {
            document: document.to_owned(),
            destination: destination.to_owned(),
        };
        lock(&self.shared.inner).dimensions.get(&key).copied()
    }

    /// Monotonic epoch bumped whenever new image header dimensions land so
    /// virtualized row height estimates refresh offscreen image rows cleanly.
    #[must_use]
    pub(crate) fn dimensions_epoch(&self) -> u64 {
        lock(&self.shared.inner).dimensions_epoch
    }

    /// Returns `true` when header-only dimension prefetch has not yet run for
    /// `(document, revision)`, letting callers skip full-document media scans
    /// on pure scroll ticks.
    #[must_use]
    pub(crate) fn needs_dimension_prefetch(&self, document: &str, revision: Revision) -> bool {
        lock(&self.shared.inner).probed_dims_docs.get(document) != Some(&revision)
    }

    /// Fires a lightweight off-thread header-only dimension probe for every
    /// uncached image destination in `document` (reading only bounded headers,
    /// zero pixel decoding) so skeletons and virtual rows know exact sizes up front.
    pub(crate) fn prefetch_document_dimensions(
        &self,
        document: &str,
        revision: Revision,
        media: MediaFiles,
        destinations: Vec<String>,
    ) {
        let missing: Vec<String> = {
            let mut inner = lock(&self.shared.inner);
            if inner.probed_dims_docs.get(document) == Some(&revision) {
                return;
            }
            inner.probed_dims_docs.insert(document.to_owned(), revision);
            let mut seen = BTreeSet::new();
            destinations
                .into_iter()
                .filter(|dest| {
                    seen.insert(dest.clone())
                        && !inner.dimensions.contains_key(&MediaKey {
                            document: document.to_owned(),
                            destination: dest.clone(),
                        })
                })
                .collect()
        };
        if missing.is_empty() {
            return;
        }
        let store = self.clone();
        let doc_owned = document.to_owned();
        if rune::task::spawn("pica-media-dims", move || {
            let found = probe_dimensions_batch(&media, &missing);
            if found.is_empty() {
                return;
            }
            let updated = {
                let mut inner = lock(&store.shared.inner);
                let mut any = false;
                for (dest, size) in found {
                    let key = MediaKey {
                        document: doc_owned.clone(),
                        destination: dest,
                    };
                    if inner.dimensions.insert(key, size) != Some(size) {
                        any = true;
                    }
                }
                if any {
                    inner.dimensions_epoch = inner.dimensions_epoch.saturating_add(1);
                    inner.pending_commit = true;
                }
                any
            };
            if updated {
                (store.shared.proxy_waker)();
            }
        })
        .is_err()
        {
            lock(&self.shared.inner).probed_dims_docs.remove(document);
        }
    }

    /// Installs or replaces the Rune waker provided by `AppSpec::setup`.
    pub(crate) fn install_waker(&self, waker: Waker) {
        self.shared.waker.install(waker);
    }

    /// Synchronizes the media embeds wanted by `window_key` for `document` at `revision`.
    ///
    /// Slots wanted by any *other* window for the same `document` are preserved so
    /// switching one window to Raw Source never evicts another window's Live images or
    /// stops another window's audio/video players.
    pub(crate) fn sync_media(
        &self,
        window_key: &str,
        document: &str,
        revision: Revision,
        media: &MediaFiles,
        embeds: &[MediaEmbed],
        size_pt: f32,
    ) -> bool {
        let mut to_spawn = Vec::new();
        let mut changed = false;
        {
            let mut inner = lock(&self.shared.inner);
            let revised = inner.revisions.insert(document.to_owned(), revision) != Some(revision);

            // Preserve document order while keeping the largest requested decode size per destination.
            let mut ordered_keys: Vec<(MediaKey, f32)> = Vec::new();
            let mut key_positions: BTreeMap<MediaKey, usize> = BTreeMap::new();
            for embed in embeds.iter().filter(|e| e.revision == revision) {
                let key = MediaKey {
                    document: document.to_owned(),
                    destination: embed.destination.clone(),
                };
                let target_size = embed_decode_size(embed, size_pt);
                if let Some(&idx) = key_positions.get(&key) {
                    ordered_keys[idx].1 = ordered_keys[idx].1.max(target_size);
                } else {
                    key_positions.insert(key.clone(), ordered_keys.len());
                    ordered_keys.push((key, target_size));
                }
            }
            let window_keys: BTreeSet<MediaKey> =
                ordered_keys.iter().map(|(k, _)| k.clone()).collect();

            inner.wanted.insert(
                WantedScope {
                    window: window_key.to_owned(),
                    document: document.to_owned(),
                },
                window_keys,
            );

            // Retain every slot for `document` wanted by ANY active window.
            let retained_for_doc: BTreeSet<MediaKey> = inner
                .wanted
                .iter()
                .filter(|(scope, _)| scope.document == document)
                .flat_map(|(_, keys)| keys.iter().cloned())
                .collect();

            let dropped: Vec<MediaKey> = inner
                .slots
                .keys()
                .filter(|key| key.document == document && !retained_for_doc.contains(*key))
                .cloned()
                .collect();
            for key in dropped {
                if let Some(removed) = inner.slots.remove(&key) {
                    removed.state.stop_if_player();
                    changed = true;
                }
            }
            inner
                .queued_fetches
                .retain(|job| job.key.document != document || retained_for_doc.contains(&job.key));

            // Assign higher recency to earlier embeds so top-of-document visible images
            // stay preferred over off-screen trailing images when enforcing the byte budget.
            let count = ordered_keys.len() as u64;
            let base_clock = inner.clock.saturating_add(1);
            inner.clock = inner.clock.saturating_add(count.max(1));

            for (pos, (key, target_size_pt)) in ordered_keys.into_iter().enumerate() {
                let recency = base_clock.saturating_add(count.saturating_sub(pos as u64));
                let retry = revised
                    && matches!(
                        inner.slots.get(&key).map(|entry| &entry.state),
                        Some(EntryState::Failed { .. })
                    );
                let needs_sharper = inner.slots.get(&key).is_some_and(|entry| {
                    entry.size_pt + 1.0 < target_size_pt
                        && !matches!(
                            entry.state,
                            EntryState::PlayerReady { .. } | EntryState::Failed { .. }
                        )
                });
                if let Some(entry) = inner.slots.get_mut(&key) {
                    entry.last_used = recency;
                    if !retry && !needs_sharper {
                        continue;
                    }
                }
                inner.generation = inner.generation.saturating_add(1);
                let generation = inner.generation;
                if let Some(entry) = inner.slots.get_mut(&key)
                    && matches!(entry.state, EntryState::ImageReady { .. })
                    && needs_sharper
                {
                    // Keep the already-decoded image mounted with zero placeholder flash
                    // while the sharper decode finishes off-thread.
                    entry.generation = generation;
                    entry.requested_at = revision;
                    entry.size_pt = target_size_pt;
                    entry.last_used = recency;
                    entry.upgrade = Some(UpgradeState::Pending);
                } else {
                    inner.slots.insert(
                        key.clone(),
                        Entry {
                            generation,
                            requested_at: revision,
                            size_pt: target_size_pt,
                            state: EntryState::Pending,
                            upgrade: None,
                            needs_commit: false,
                            last_used: recency,
                        },
                    );
                }
                inner.queued_fetches.push_back(FetchJob {
                    key,
                    media: media.clone(),
                    generation,
                    waker: self.shared.proxy_waker.clone(),
                    silent_audio: self.shared.silent_audio,
                });
                changed = true;
            }
            drain_queued_fetches(&mut inner, &mut to_spawn);
        }
        for job in to_spawn {
            self.spawn(job);
        }
        changed
    }

    /// Retains only `visible_docs` in `window_key`'s wanted media scopes, releasing
    /// decoded images and embedded players for hidden tabs in that window without
    /// evicting documents still visible in split panes or other windows.
    pub(crate) fn retain_window_documents(
        &self,
        window_key: &str,
        visible_docs: &BTreeSet<String>,
    ) -> bool {
        let mut to_spawn = Vec::new();
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let before_wanted = inner.wanted.len();
            inner.wanted.retain(|scope, _| {
                scope.window != window_key || visible_docs.contains(&scope.document)
            });
            if inner.wanted.len() == before_wanted {
                return false;
            }
            let pruned = prune_unwanted_slots(&mut inner);
            drain_queued_fetches(&mut inner, &mut to_spawn);
            pruned
        };
        for job in to_spawn {
            self.spawn(job);
        }
        changed
    }

    /// Retries loading a failed image or audio/video slot on explicit user action.
    pub(crate) fn retry(
        &self,
        document: &str,
        destination: &str,
        revision: Revision,
        media: &MediaFiles,
        size_pt: f32,
    ) -> bool {
        let key = MediaKey {
            document: document.to_owned(),
            destination: destination.to_owned(),
        };
        let mut to_spawn = Vec::new();
        {
            let mut inner = lock(&self.shared.inner);
            inner.clock = inner.clock.saturating_add(1);
            let clock = inner.clock;
            inner.generation = inner.generation.saturating_add(1);
            let generation = inner.generation;
            if let Some(entry) = inner.slots.get(&key) {
                entry.state.stop_if_player();
            }
            inner.slots.insert(
                key.clone(),
                Entry {
                    generation,
                    requested_at: revision,
                    size_pt: size_pt.clamp(64.0, IMAGE_BOX_POINTS),
                    state: EntryState::Pending,
                    upgrade: None,
                    needs_commit: false,
                    last_used: clock,
                },
            );
            inner.queued_fetches.push_front(FetchJob {
                key,
                media: media.clone(),
                generation,
                waker: self.shared.proxy_waker.clone(),
                silent_audio: self.shared.silent_audio,
            });
            drain_queued_fetches(&mut inner, &mut to_spawn);
        }
        for job in to_spawn {
            self.spawn(job);
        }
        true
    }

    /// Releases all wanted entries for a closed window and prunes slots no remaining
    /// window still displays.
    pub(crate) fn remove_window(&self, window_key: &str) -> bool {
        let mut to_spawn = Vec::new();
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let before_wanted = inner.wanted.len();
            inner.wanted.retain(|scope, _| scope.window != window_key);
            if inner.wanted.len() == before_wanted {
                return false;
            }
            let pruned = prune_unwanted_slots(&mut inner);
            drain_queued_fetches(&mut inner, &mut to_spawn);
            pruned
        };
        for job in to_spawn {
            self.spawn(job);
        }
        changed
    }

    /// Releases all wanted entries, decoded images, and active players for a closed document.
    pub(crate) fn remove_document(&self, document: &str) -> bool {
        let mut changed = false;
        let remaining = {
            let mut inner = lock(&self.shared.inner);
            inner.wanted.retain(|scope, _| scope.document != document);
            inner.revisions.remove(document);
            inner.probed_dims_docs.remove(document);
            inner.dimensions.retain(|key, _| key.document != document);
            inner
                .queued_fetches
                .retain(|job| job.key.document != document);
            let dropped: Vec<MediaKey> = inner
                .slots
                .keys()
                .filter(|key| key.document == document)
                .cloned()
                .collect();
            for key in dropped {
                if let Some(entry) = inner.slots.remove(&key) {
                    entry.state.stop_if_player();
                    changed = true;
                }
            }
            inner.slots.values().fold(0_usize, |acc, entry| {
                if let EntryState::ImageReady { cost, .. } = &entry.state {
                    acc.saturating_add(*cost)
                } else {
                    acc
                }
            })
        };
        self.shared.budget.set_bytes(remaining);
        changed
    }

    /// Stops every active player and clears all cached slots, wanted sets, and revisions.
    pub(crate) fn clear(&self) {
        {
            let mut inner = lock(&self.shared.inner);
            for entry in inner.slots.values() {
                entry.state.stop_if_player();
            }
            inner.generation = inner.generation.saturating_add(1);
            inner.slots.clear();
            inner.wanted.clear();
            inner.revisions.clear();
            inner.dimensions.clear();
            inner.probed_dims_docs.clear();
            inner.queued_fetches.clear();
            inner.pending_commit = false;
        }
        self.shared.budget.set_bytes(0);
    }
}
